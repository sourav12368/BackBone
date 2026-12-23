//! What Meta sends us: messages from contacts and status callbacks for ours. The request is
//! checked in core (decision 0043); each message or status then runs as one signed-source
//! action, so a delivery Meta repeats changes nothing.
use crate::contacts::{find_or_create, suppress_contact};
use crate::phone::Number;
use crate::settings::VERIFY_PURPOSE;
use backbone_core::actions::intake::{self, FieldKey, claim_delivery, run_signed};
use backbone_core::actions::{
    Access, Action, ActionError, AuthorityKind, Event, Scope, Tx, Validate,
};
use backbone_core::calls;
use backbone_core::db::PgPool;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use subtle::ConstantTimeEq;
use uuid::Uuid;

const TEXT_MAX: usize = 4096;

/// Words that mean "stop messaging me", matched after trimming and lower-casing.
const STOP_WORDS: [&str; 3] = ["stop", "unsubscribe", "opt out"];

/// One thing Meta told us about, already made safe to store by [`receive`].
#[derive(Deserialize, Debug, Clone)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum Item {
    Message {
        provider_id: String,
        /// The number the message came from, hashed and sealed with the field key.
        number: Number,
        /// The clear digits, used only to ask Leads for a match and never stored.
        digits: String,
        name: Option<String>,
        text: String,
    },
    Status {
        provider_id: String,
        /// `sent`, `delivered`, `read` or `failed`.
        status: String,
    },
}

#[derive(Deserialize, Debug, Clone)]
#[serde(deny_unknown_fields)]
pub struct ReceiveInput {
    /// The company's WhatsApp number id as Meta wrote it; must be the one in the settings.
    pub phone_number_id: String,
    pub item: Item,
}

impl Validate for ReceiveInput {
    fn validate(&self) -> Result<(), ActionError> {
        let ok = match &self.item {
            Item::Message {
                provider_id,
                number,
                digits,
                name,
                text,
            } => {
                number.check().is_ok()
                    && (1..=200).contains(&provider_id.len())
                    && (7..=15).contains(&digits.len())
                    && digits.bytes().all(|b| b.is_ascii_digit())
                    && name.as_ref().is_none_or(|n| {
                        n.chars().count() <= 120 && !n.chars().any(char::is_control)
                    })
                    && !text.is_empty()
                    && text.chars().count() <= TEXT_MAX
            }
            Item::Status {
                provider_id,
                status,
            } => {
                (1..=200).contains(&provider_id.len())
                    && matches!(status.as_str(), "sent" | "delivered" | "read" | "failed")
            }
        };
        if ok && (5..=30).contains(&self.phone_number_id.len()) {
            Ok(())
        } else {
            Err(ActionError::Invalid)
        }
    }
}

/// What happened to one item.
#[derive(Serialize, Debug, Clone, Copy, PartialEq, Eq)]
pub enum Stored {
    Message,
    Status,
    /// Seen before, or a status for a message of ours that is not here.
    Nothing,
}

pub struct Receive;

impl Action for Receive {
    const NAME: &'static str = "whatsapp.webhook_receive";
    const CAPABILITY: &'static str = "whatsapp.send";
    const AUTHORITY: AuthorityKind = AuthorityKind::SignedSource;
    const CHANGES_ACCESS: bool = false;
    type Input = ReceiveInput;
    type Output = Stored;

    async fn authorize(
        access: &Access,
        input: &ReceiveInput,
        tx: &mut Tx<'_>,
    ) -> Result<Scope, ActionError> {
        let source = access.signed_source().ok_or(ActionError::Denied)?;
        // The source must be the one this company's settings name, for the number named.
        sqlx::query_scalar!(
            "SELECT company_id FROM whatsapp_setting WHERE intake_source_id=$1 AND phone_number_id=$2",
            source,
            input.phone_number_id
        )
        .fetch_optional(&mut **tx)
        .await?
        .ok_or(ActionError::NotFound)?;
        Ok(access.scope)
    }

    async fn execute(
        access: &Access,
        input: ReceiveInput,
        tx: &mut Tx<'_>,
    ) -> Result<(Stored, Vec<Event>), ActionError> {
        let company = intake::source_company(access, tx).await?;
        match input.item {
            Item::Status {
                provider_id,
                status,
            } => {
                let delivery = format!("status:{provider_id}:{status}");
                if !claim_delivery(access, &delivery, tx).await? {
                    return Ok((Stored::Nothing, Vec::new()));
                }
                // A status never moves a message backwards.
                let rank = |s: &str| match s {
                    "sent" => 1,
                    "delivered" => 2,
                    "read" => 3,
                    _ => 4,
                };
                let updated = sqlx::query_scalar!(
                    "UPDATE whatsapp_message SET status=$3,
                            failure = CASE WHEN $3='failed' THEN 'provider_failed' ELSE failure END,
                            updated_at=now()
                     WHERE company_id=$1 AND provider_id=$2 AND direction='out'
                       AND status IN ('sent','delivered','read')
                       AND CASE status WHEN 'sent' THEN 1 WHEN 'delivered' THEN 2 ELSE 3 END < $4
                     RETURNING id",
                    company,
                    provider_id,
                    status,
                    rank(&status)
                )
                .fetch_optional(&mut **tx)
                .await?;
                Ok(match updated {
                    Some(id) => (
                        Stored::Status,
                        vec![Event {
                            kind: "whatsapp.message_status",
                            subject: id,
                        }],
                    ),
                    None => (Stored::Nothing, Vec::new()),
                })
            }
            Item::Message {
                provider_id,
                number,
                digits,
                name,
                text,
            } => {
                if !claim_delivery(access, &provider_id, tx).await? {
                    return Ok((Stored::Nothing, Vec::new()));
                }
                let contact = find_or_create(
                    &number,
                    company,
                    access.actor,
                    name.as_deref().map(str::trim).filter(|n| !n.is_empty()),
                    None,
                    tx,
                )
                .await?;
                sqlx::query!(
                    "UPDATE whatsapp_contact SET last_inbound_at=now(), updated_at=now() WHERE id=$1",
                    contact
                )
                .execute(&mut **tx)
                .await?;
                link_lead(access, contact, &digits, tx).await?;
                let id = Uuid::now_v7();
                sqlx::query!(
                    "INSERT INTO whatsapp_message
                        (id, created_by, company_id, contact_id, direction, kind, body, provider_id, status)
                     VALUES ($1,$2,$3,$4,'in','text',$5,$6,'received')",
                    id,
                    access.actor,
                    company,
                    contact,
                    text,
                    provider_id
                )
                .execute(&mut **tx)
                .await?;
                let mut events = vec![Event {
                    kind: "whatsapp.message_received",
                    subject: id,
                }];
                if STOP_WORDS.contains(&text.trim().to_lowercase().as_str()) {
                    suppress_contact(tx, access.actor, company, contact, "whatsapp_inbound")
                        .await?;
                    events.push(Event {
                        kind: "whatsapp.optout",
                        subject: contact,
                    });
                }
                Ok((Stored::Message, events))
            }
        }
    }
}

/// Match the number to a lead through Leads' own call. No lead, a Leads that is switched off
/// or a scope that does not reach the lead all mean "not linked yet", never an error.
async fn link_lead(
    access: &Access,
    contact: Uuid,
    digits: &str,
    tx: &mut Tx<'_>,
) -> Result<(), ActionError> {
    let found = calls::invoke(
        "whatsapp",
        "leads.lead_find_by_phone",
        access,
        tx,
        json!({ "phone": digits }),
    )
    .await;
    let Ok(output) = found else {
        return Ok(());
    };
    if let Some(lead) = output.value["lead"]
        .as_str()
        .and_then(|l| Uuid::parse_str(l).ok())
    {
        sqlx::query!(
            "UPDATE whatsapp_contact SET lead_id=$2, updated_at=now() WHERE id=$1",
            contact,
            lead
        )
        .execute(&mut **tx)
        .await?;
    }
    Ok(())
}

/// How many items of one delivery were stored, repeated or refused.
#[derive(Serialize, Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Report {
    pub messages: usize,
    pub statuses: usize,
    pub repeated: usize,
    pub rejected: usize,
}

/// Turn Meta's body into items. Anything that is not understood is skipped, so one odd
/// message cannot make Meta redeliver the whole batch.
fn items(key: &FieldKey, body: &Value) -> Vec<(String, Item)> {
    let mut found = Vec::new();
    for entry in body["entry"].as_array().into_iter().flatten() {
        for change in entry["changes"].as_array().into_iter().flatten() {
            let value = &change["value"];
            let Some(number_id) = value["metadata"]["phone_number_id"].as_str() else {
                continue;
            };
            let names = |wa_id: &str| {
                value["contacts"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .find(|c| c["wa_id"] == wa_id)
                    .and_then(|c| c["profile"]["name"].as_str())
                    .map(str::to_owned)
            };
            for message in value["messages"].as_array().into_iter().flatten() {
                let (Some(id), Some(from)) = (message["id"].as_str(), message["from"].as_str())
                else {
                    continue;
                };
                let Ok(number) = Number::new(key, from) else {
                    continue;
                };
                let text = match message["type"].as_str() {
                    Some("text") => message["text"]["body"].as_str().unwrap_or("").to_owned(),
                    Some(other) => format!("[{other}]"),
                    None => continue,
                };
                found.push((
                    number_id.to_owned(),
                    Item::Message {
                        provider_id: id.to_owned(),
                        number,
                        digits: crate::phone::normalise(from).unwrap_or_default(),
                        name: names(from),
                        text,
                    },
                ));
            }
            for status in value["statuses"].as_array().into_iter().flatten() {
                if let (Some(id), Some(state)) = (status["id"].as_str(), status["status"].as_str())
                {
                    found.push((
                        number_id.to_owned(),
                        Item::Status {
                            provider_id: id.to_owned(),
                            status: state.to_owned(),
                        },
                    ));
                }
            }
        }
    }
    found
}

/// Verify one webhook delivery and store what it carries. A failed signature, an unknown
/// source or a source of another kind is `Denied` and stores nothing.
pub async fn receive(
    pool: &PgPool,
    key: &FieldKey,
    source: Uuid,
    body: &[u8],
    signature: &str,
) -> Result<Report, ActionError> {
    let verified = intake::verify(pool, key, source, body, signature).await?;
    if verified.kind() != "whatsapp" {
        return Err(ActionError::Denied);
    }
    let parsed: Value = serde_json::from_slice(body).map_err(|_| ActionError::Invalid)?;
    let mut report = Report::default();
    for (phone_number_id, item) in items(key, &parsed) {
        let input = ReceiveInput {
            phone_number_id,
            item,
        };
        match run_signed::<Receive>(pool, &verified, input).await {
            Ok(Stored::Message) => report.messages += 1,
            Ok(Stored::Status) => report.statuses += 1,
            Ok(Stored::Nothing) => report.repeated += 1,
            Err(ActionError::Invalid | ActionError::NotFound) => report.rejected += 1,
            Err(other) => return Err(other),
        }
    }
    Ok(report)
}

/// Meta's address check: a GET with a mode, the token we agreed and a challenge. The answer is
/// the challenge when the token matches the one saved for this source, otherwise `Denied`.
pub async fn verify_challenge(
    pool: &PgPool,
    key: &FieldKey,
    source: Uuid,
    mode: &str,
    token: &str,
    challenge: &str,
) -> Result<String, ActionError> {
    let stored = sqlx::query_scalar!(
        "SELECT verify_token_hash FROM whatsapp_setting WHERE intake_source_id=$1",
        source
    )
    .fetch_optional(pool)
    .await?
    .flatten()
    .ok_or(ActionError::Denied)?;
    let given = key.hmac(VERIFY_PURPOSE, token.as_bytes());
    if mode != "subscribe" || !bool::from(stored.as_slice().ct_eq(&given)) {
        return Err(ActionError::Denied);
    }
    Ok(challenge.to_owned())
}
