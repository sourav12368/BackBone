//! Handing queued messages over. The worker claims one message, opens the number, gives it to a
//! [`Sender`], and records the outcome. Both steps are system actions (decision 0046); the
//! network sits between them, never inside a database transaction.
//!
//! Two senders: [`StandIn`] records what would have been sent, and [`GraphSender`] posts to
//! Meta through the shared Graph seam. The app builds the second only for a company switched
//! to `live` that has a token; otherwise a `live` company gets a plain `live_not_available`.
use crate::phone;
use backbone_core::actions::{
    Access, Action, ActionError, AuthorityKind, Event, Scope, Tx, Validate, intake::FieldKey,
    run_system,
};
use backbone_core::db::PgPool;
use backbone_core::graph::{Graph, GraphError, Method};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::sync::Mutex;
use uuid::Uuid;

const MAX_ATTEMPTS: i16 = 3;

/// What is handed to a sender.
#[derive(Debug)]
pub struct Outgoing<'a> {
    /// Digits with country code.
    pub to: &'a str,
    /// The text, or the rendered template when `template` is set.
    pub body: &'a str,
    pub template: Option<TemplateRef<'a>>,
}

#[derive(Debug)]
pub struct TemplateRef<'a> {
    pub name: &'a str,
    pub language: &'a str,
    pub params: &'a [String],
}

/// Why a send failed, as a code that is safe to store and show.
#[derive(Debug, PartialEq, Eq)]
pub enum Failure {
    /// Try again later.
    Retry(&'static str),
    /// Never retry.
    Final(&'static str),
}

pub trait Sender {
    /// Whether this sender can send for a company switched to `live`.
    fn handles_live(&self) -> bool {
        false
    }
    /// Send one message; the provider's message id on success.
    fn send(&self, message: &Outgoing<'_>) -> impl Future<Output = Result<String, Failure>> + Send;
}

/// What the stand-in was asked to send.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Sent {
    pub to: String,
    pub body: String,
    pub template: Option<String>,
}

/// Records instead of sending. Nothing leaves the machine.
#[derive(Default)]
pub struct StandIn {
    sent: Mutex<Vec<Sent>>,
    failure: Option<Failure>,
}

impl StandIn {
    pub fn new() -> Self {
        Self::default()
    }

    /// A stand-in that fails every send, for tests of the retry path.
    pub fn failing(failure: Failure) -> Self {
        Self {
            sent: Mutex::default(),
            failure: Some(failure),
        }
    }

    pub fn sent(&self) -> Vec<Sent> {
        self.sent.lock().map(|s| s.clone()).unwrap_or_default()
    }
}

impl Sender for StandIn {
    async fn send(&self, message: &Outgoing<'_>) -> Result<String, Failure> {
        match &self.failure {
            Some(Failure::Retry(code)) => Err(Failure::Retry(code)),
            Some(Failure::Final(code)) => Err(Failure::Final(code)),
            None => {
                let mut log = self.sent.lock().map_err(|_| Failure::Retry("stand_in"))?;
                log.push(Sent {
                    to: message.to.to_owned(),
                    body: message.body.to_owned(),
                    template: message.template.as_ref().map(|t| t.name.to_owned()),
                });
                Ok(format!("stand_in.{}", Uuid::now_v7()))
            }
        }
    }
}

/// Sends through Meta's Graph API over the shared [`Graph`] seam (decision 0046). The graph
/// transport is built for one phone number (its base address ends with the phone number id),
/// so the path here is just `messages`. Nothing builds this until a token is configured.
pub struct GraphSender<'g> {
    graph: &'g dyn Graph,
}

impl<'g> GraphSender<'g> {
    pub fn new(graph: &'g dyn Graph) -> Self {
        Self { graph }
    }
}

fn payload(message: &Outgoing<'_>) -> Value {
    match &message.template {
        Some(t) => {
            let parameters: Vec<Value> = t
                .params
                .iter()
                .map(|p| json!({"type": "text", "text": p}))
                .collect();
            let mut template = json!({"name": t.name, "language": {"code": t.language}});
            if !parameters.is_empty() {
                template["components"] = json!([{"type": "body", "parameters": parameters}]);
            }
            json!({"messaging_product": "whatsapp", "to": message.to,
                   "type": "template", "template": template})
        }
        None => json!({"messaging_product": "whatsapp", "to": message.to,
                       "type": "text", "text": {"body": message.body}}),
    }
}

impl Sender for GraphSender<'_> {
    fn handles_live(&self) -> bool {
        true
    }

    async fn send(&self, message: &Outgoing<'_>) -> Result<String, Failure> {
        let body = payload(message);
        match self
            .graph
            .call(Method::Post, "messages", &[], Some(&body))
            .await
        {
            Ok(answer) => answer["messages"][0]["id"]
                .as_str()
                .map(str::to_owned)
                // Meta took the request but gave no id: do not send it twice.
                .ok_or(Failure::Final("no_message_id")),
            Err(GraphError::Network) => Err(Failure::Retry("network")),
            Err(GraphError::Status(429)) => Err(Failure::Retry("rate_limited")),
            Err(GraphError::Status(s)) if s >= 500 => Err(Failure::Retry("meta_unavailable")),
            Err(GraphError::Status(_)) => Err(Failure::Final("rejected")),
            Err(GraphError::Config) => Err(Failure::Final("not_configured")),
            Err(GraphError::Body) => Err(Failure::Final("bad_answer")),
        }
    }
}

/// What the worker needs to send for a company switched to `live`.
pub struct LiveTarget {
    pub phone_number_id: String,
    pub token: zeroize::Zeroizing<String>,
}

/// The live target of `company`, if it is switched to `live` and has a token. Always asked
/// for the company of the message being sent, so one company's token can never carry
/// another's messages. The token is opened here, in the worker, and nowhere else.
pub async fn live_target(
    pool: &PgPool,
    key: &FieldKey,
    company: Uuid,
) -> Result<Option<LiveTarget>, ActionError> {
    let row = sqlx::query!(
        r#"SELECT company_id, phone_number_id, token_sealed AS "token_sealed!"
           FROM whatsapp_setting
           WHERE company_id=$1 AND mode='live' AND token_sealed IS NOT NULL"#,
        company
    )
    .fetch_optional(pool)
    .await?;
    let Some(row) = row else { return Ok(None) };
    let clear = key
        .open(
            crate::settings::TOKEN_PURPOSE,
            row.company_id,
            &row.token_sealed,
        )
        .map_err(|_| ActionError::Storage)?;
    let token = String::from_utf8(clear.to_vec()).map_err(|_| ActionError::Storage)?;
    Ok(Some(LiveTarget {
        phone_number_id: row.phone_number_id,
        token: zeroize::Zeroizing::new(token),
    }))
}

#[derive(Deserialize, Debug, Clone, Default)]
#[serde(deny_unknown_fields)]
pub struct ClaimInput {}

impl Validate for ClaimInput {
    fn validate(&self) -> Result<(), ActionError> {
        Ok(())
    }
}

/// One message taken for sending.
#[derive(Serialize, Debug, Clone, PartialEq, Eq)]
pub struct Claimed {
    pub id: Uuid,
    pub company: Uuid,
    pub contact: Uuid,
    pub phone_sealed: Vec<u8>,
    pub body: String,
    pub template_name: Option<String>,
    pub template_language: Option<String>,
    pub params: Vec<String>,
    pub live: bool,
}

/// Take the oldest message that is ready, or none. Stuck messages whose lease ran out are
/// taken again until they have used their attempts.
pub struct Claim;

impl Action for Claim {
    const NAME: &'static str = "whatsapp.outbound_claim";
    const CAPABILITY: &'static str = "whatsapp.send";
    const AUTHORITY: AuthorityKind = AuthorityKind::System;
    const CHANGES_ACCESS: bool = false;
    type Input = ClaimInput;
    type Output = Option<Claimed>;

    async fn authorize(_: &Access, _: &ClaimInput, _: &mut Tx<'_>) -> Result<Scope, ActionError> {
        Ok(Scope::Own)
    }

    async fn execute(
        _: &Access,
        _: ClaimInput,
        tx: &mut Tx<'_>,
    ) -> Result<(Option<Claimed>, Vec<Event>), ActionError> {
        sqlx::query!(
            "UPDATE whatsapp_message SET status='failed', failure='timed_out', lease_until=NULL, updated_at=now()
             WHERE direction='out' AND status='sending' AND lease_until < now() AND attempts >= $1",
            MAX_ATTEMPTS
        )
        .execute(&mut **tx)
        .await?;
        // A delayed send or a retry must still meet the reply window and
        // template approval rules. Never join a contact from another company.
        sqlx::query!(
            r#"UPDATE whatsapp_message m SET status='failed', failure='no_longer_allowed',
                      lease_until=NULL, updated_at=now()
               WHERE m.direction='out'
                 AND (m.status='queued' OR (m.status='sending' AND m.lease_until < now()))
                 AND (NOT EXISTS (
                        SELECT 1 FROM whatsapp_contact c
                        WHERE c.id=m.contact_id AND c.company_id=m.company_id
                          AND (m.kind='template' OR c.last_inbound_at > clock_timestamp() - interval '24 hours'))
                      OR (m.kind='template' AND NOT EXISTS (
                        SELECT 1 FROM whatsapp_template t
                        WHERE t.id=m.template_id AND t.company_id=m.company_id AND t.status='approved')))"#
        )
        .execute(&mut **tx)
        .await?;
        // Consent is checked again at the moment of sending, not only when the message was
        // queued: a STOP or a withdrawn opt-in after queueing must stop the message (ADR 0024).
        // A template needs a live opt-in and no suppression; a free reply only needs none.
        sqlx::query!(
            r#"UPDATE whatsapp_message m SET status='failed', failure='suppressed',
                      lease_until=NULL, updated_at=now()
               FROM whatsapp_contact c
               WHERE c.id = m.contact_id AND c.company_id=m.company_id AND m.direction='out'
                 AND (m.status='queued' OR (m.status='sending' AND m.lease_until < now()))
                 AND (EXISTS (SELECT 1 FROM marketing_suppression x
                              WHERE x.company_id=m.company_id AND x.channel='whatsapp'
                                AND x.identifier_hash=c.phone_hash)
                      OR (m.kind='template' AND NOT EXISTS (
                              SELECT 1 FROM marketing_permission p
                              WHERE p.company_id=m.company_id AND p.channel='whatsapp'
                                AND p.identifier_hash=c.phone_hash AND p.withdrawn_at IS NULL)))"#
        )
        .execute(&mut **tx)
        .await?;
        let row = sqlx::query!(
            r#"SELECT m.id, m.company_id, m.contact_id, m.body, m.template_params, c.phone_sealed,
                      t.name AS "template_name?", t.language AS "template_language?",
                      s.mode AS "mode?"
               FROM whatsapp_message m
               JOIN whatsapp_contact c ON c.id = m.contact_id AND c.company_id = m.company_id
               LEFT JOIN whatsapp_template t ON t.id = m.template_id AND t.company_id = m.company_id
               LEFT JOIN whatsapp_setting s ON s.company_id = m.company_id
               WHERE m.direction='out'
                 AND ((m.kind='text' AND c.last_inbound_at > clock_timestamp() - interval '24 hours')
                   OR (m.kind='template' AND t.status='approved'))
                 AND ((m.status='queued' AND m.next_attempt <= now())
                   OR (m.status='sending' AND m.lease_until < now()))
               ORDER BY m.next_attempt NULLS FIRST, m.id
               LIMIT 1 FOR UPDATE OF m SKIP LOCKED"#
        )
        .fetch_optional(&mut **tx)
        .await?;
        let Some(row) = row else {
            return Ok((None, Vec::new()));
        };
        sqlx::query!(
            "UPDATE whatsapp_message SET status='sending', attempts=attempts+1,
                    lease_until=now() + interval '2 minutes', updated_at=now() WHERE id=$1",
            row.id
        )
        .execute(&mut **tx)
        .await?;
        let params: Vec<String> =
            serde_json::from_value(row.template_params).map_err(|_| ActionError::Storage)?;
        Ok((
            Some(Claimed {
                id: row.id,
                company: row.company_id,
                contact: row.contact_id,
                phone_sealed: row.phone_sealed,
                body: row.body,
                template_name: row.template_name,
                template_language: row.template_language,
                params,
                live: row.mode.as_deref() == Some("live"),
            }),
            Vec::new(),
        ))
    }
}

#[derive(Deserialize, Debug, Clone)]
#[serde(tag = "outcome", rename_all = "snake_case", deny_unknown_fields)]
pub enum Outcome {
    Sent { provider_id: String },
    Retry { reason: String },
    Failed { reason: String },
}

#[derive(Deserialize, Debug, Clone)]
#[serde(deny_unknown_fields)]
pub struct FinishInput {
    pub id: Uuid,
    #[serde(flatten)]
    pub outcome: Outcome,
}

fn reason_ok(reason: &str) -> bool {
    (1..=60).contains(&reason.len())
        && reason
            .bytes()
            .all(|b| b.is_ascii_lowercase() || matches!(b, b'_' | b'.'))
}

impl Validate for FinishInput {
    fn validate(&self) -> Result<(), ActionError> {
        let ok = !self.id.is_nil()
            && match &self.outcome {
                Outcome::Sent { provider_id } => {
                    (1..=200).contains(&provider_id.len())
                        && !provider_id.chars().any(char::is_control)
                }
                Outcome::Retry { reason } | Outcome::Failed { reason } => reason_ok(reason),
            };
        if ok {
            Ok(())
        } else {
            Err(ActionError::Invalid)
        }
    }
}

/// Record how a claimed message went.
pub struct Finish;

impl Action for Finish {
    const NAME: &'static str = "whatsapp.outbound_finish";
    const CAPABILITY: &'static str = "whatsapp.send";
    const AUTHORITY: AuthorityKind = AuthorityKind::System;
    const CHANGES_ACCESS: bool = false;
    type Input = FinishInput;
    type Output = ();

    async fn authorize(_: &Access, _: &FinishInput, _: &mut Tx<'_>) -> Result<Scope, ActionError> {
        Ok(Scope::Own)
    }

    async fn execute(
        _: &Access,
        input: FinishInput,
        tx: &mut Tx<'_>,
    ) -> Result<((), Vec<Event>), ActionError> {
        let attempts = sqlx::query_scalar!(
            "SELECT attempts FROM whatsapp_message WHERE id=$1 AND direction='out' AND status='sending' FOR UPDATE",
            input.id
        )
        .fetch_optional(&mut **tx)
        .await?
        .ok_or(ActionError::NotFound)?;
        let mut events = Vec::new();
        match input.outcome {
            Outcome::Sent { provider_id } => {
                sqlx::query!(
                    "UPDATE whatsapp_message SET status='sent', provider_id=$2, failure=NULL,
                            lease_until=NULL, updated_at=now() WHERE id=$1",
                    input.id,
                    provider_id
                )
                .execute(&mut **tx)
                .await?;
                events.push(Event {
                    kind: "whatsapp.message_sent",
                    subject: input.id,
                });
            }
            Outcome::Retry { reason } if attempts < MAX_ATTEMPTS => {
                sqlx::query!(
                    "UPDATE whatsapp_message SET status='queued', failure=$2, lease_until=NULL,
                            next_attempt=now() + make_interval(mins => $3::int), updated_at=now()
                     WHERE id=$1",
                    input.id,
                    reason,
                    i32::from(attempts)
                )
                .execute(&mut **tx)
                .await?;
            }
            Outcome::Retry { reason } | Outcome::Failed { reason } => {
                sqlx::query!(
                    "UPDATE whatsapp_message SET status='failed', failure=$2, lease_until=NULL,
                            updated_at=now() WHERE id=$1",
                    input.id,
                    reason
                )
                .execute(&mut **tx)
                .await?;
            }
        }
        Ok(((), events))
    }
}

/// Take one queued message and send it. True when a message was handled, so a caller loops
/// until false. A sender that panics or hangs leaves the message `sending` until its lease runs
/// out, then it is taken again.
pub async fn deliver_once<S: Sender>(
    pool: &PgPool,
    key: &FieldKey,
    sender: &S,
) -> Result<bool, ActionError> {
    let Some(claimed) = run_system::<Claim>(pool, ClaimInput {}).await? else {
        return Ok(false);
    };
    let outcome = send_claimed(key, sender, &claimed).await;
    run_system::<Finish>(
        pool,
        FinishInput {
            id: claimed.id,
            outcome,
        },
    )
    .await?;
    Ok(true)
}

/// Take the next message that is ready, if any. Pair with [`send_and_finish`], choosing the
/// sender for `claimed.company`.
pub async fn claim_next(pool: &PgPool) -> Result<Option<Claimed>, ActionError> {
    run_system::<Claim>(pool, ClaimInput {}).await
}

/// Send one claimed message and record the outcome. `graph` is the Graph transport of the
/// message's own company when it is live with a token; without one the stand-in is used,
/// which sends nothing.
pub async fn send_and_finish(
    pool: &PgPool,
    key: &FieldKey,
    stand_in: &StandIn,
    graph: Option<&dyn Graph>,
    claimed: &Claimed,
) -> Result<(), ActionError> {
    let outcome = match graph {
        Some(graph) => send_claimed(key, &GraphSender::new(graph), claimed).await,
        None => send_claimed(key, stand_in, claimed).await,
    };
    run_system::<Finish>(
        pool,
        FinishInput {
            id: claimed.id,
            outcome,
        },
    )
    .await?;
    Ok(())
}

async fn send_claimed<S: Sender>(key: &FieldKey, sender: &S, claimed: &Claimed) -> Outcome {
    if claimed.live && !sender.handles_live() {
        return Outcome::Failed {
            reason: "live_not_available".into(),
        };
    }
    let Ok(to) = phone::open(key, claimed.contact, &claimed.phone_sealed) else {
        return Outcome::Failed {
            reason: "number_unreadable".into(),
        };
    };
    let template = match (&claimed.template_name, &claimed.template_language) {
        (Some(name), Some(language)) => Some(TemplateRef {
            name,
            language,
            params: &claimed.params,
        }),
        _ => None,
    };
    let message = Outgoing {
        to: to.as_str(),
        body: &claimed.body,
        template,
    };
    match sender.send(&message).await {
        Ok(provider_id) => Outcome::Sent { provider_id },
        Err(Failure::Retry(code)) => Outcome::Retry {
            reason: code.into(),
        },
        Err(Failure::Final(code)) => Outcome::Failed {
            reason: code.into(),
        },
    }
}
