//! Handing queued messages over. The worker claims one message, opens the number, gives it to a
//! [`Sender`], and records the outcome. Both steps are system actions (decision 0046); the
//! network sits between them, never inside a database transaction.
//!
//! The only sender today is [`StandIn`], which records what would have been sent. A real Meta
//! sender arrives with the credentials; until then a company switched to `live` gets a plain
//! `live_not_available` failure instead of a message.
use crate::phone;
use backbone_core::actions::{
    Access, Action, ActionError, AuthorityKind, Event, Scope, Tx, Validate, intake::FieldKey,
    run_system,
};
use backbone_core::db::PgPool;
use serde::{Deserialize, Serialize};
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
        let row = sqlx::query!(
            r#"SELECT m.id, m.contact_id, m.body, m.template_params, c.phone_sealed,
                      t.name AS "template_name?", t.language AS "template_language?",
                      s.mode AS "mode?"
               FROM whatsapp_message m
               JOIN whatsapp_contact c ON c.id = m.contact_id
               LEFT JOIN whatsapp_template t ON t.id = m.template_id
               LEFT JOIN whatsapp_setting s ON s.company_id = m.company_id
               WHERE m.direction='out'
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
