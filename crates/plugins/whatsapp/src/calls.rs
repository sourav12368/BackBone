//! The call Reports uses to send an owner digest (decision 0041). It runs in the caller's
//! transaction and queues one template message to the person's own number, and only if that
//! number opted in.
use crate::send::queue;
use backbone_core::actions::{Access, ActionError, ActionEvent, Tx, system::ACTOR as SYSTEM_ACTOR};
use backbone_core::calls::{self, CallFuture, CallOutput};
use backbone_core::marketing::{self, Channel};
use serde::Deserialize;
use serde_json::{Value, json};
use uuid::Uuid;

/// The approved template a digest goes out as: one placeholder, filled with the digest text.
pub const DIGEST_TEMPLATE: &str = "owner_digest";

/// Hand the call to core. Call once at start-up.
pub fn register() -> Result<(), ActionError> {
    calls::register("whatsapp.digest_send", digest_send)
}

#[derive(Deserialize)]
struct Input {
    person: Uuid,
    text: String,
    /// The company the digest belongs to, read by Reports from its own row. Needed when the
    /// call runs as the system, which belongs to no company; a person's call must match theirs.
    company: Uuid,
}

fn digest_send<'a, 'b>(access: &'a Access, input: Value, tx: &'a mut Tx<'b>) -> CallFuture<'a> {
    Box::pin(async move {
        let input: Input = serde_json::from_value(input).map_err(|_| ActionError::Invalid)?;
        if input.person.is_nil() {
            return Err(ActionError::Invalid);
        }
        let company = match access.company_id(tx).await {
            Ok(own) if own == input.company => own,
            Ok(_) => return Err(ActionError::Denied),
            Err(_) if access.actor == SYSTEM_ACTOR => input.company,
            Err(error) => return Err(error),
        };
        let contact = sqlx::query!(
            "SELECT id, phone_hash FROM whatsapp_contact WHERE company_id=$1 AND person_id=$2
             ORDER BY created_at LIMIT 1 FOR SHARE",
            company,
            input.person
        )
        .fetch_optional(&mut **tx)
        .await?
        .ok_or(ActionError::NotFound)?;
        let hash: [u8; 32] = contact
            .phone_hash
            .as_slice()
            .try_into()
            .map_err(|_| ActionError::Storage)?;
        if !marketing::may_contact(tx, company, Channel::Whatsapp, &hash).await? {
            return Err(ActionError::Denied);
        }
        let template = sqlx::query!(
            "SELECT id, body FROM whatsapp_template
             WHERE company_id=$1 AND name=$2 AND status='approved' AND param_count=1
             ORDER BY language LIMIT 1",
            company,
            DIGEST_TEMPLATE
        )
        .fetch_optional(&mut **tx)
        .await?
        .ok_or(ActionError::Conflict)?;
        // WhatsApp does not allow line breaks inside a template value.
        let text: String = input
            .text
            .lines()
            .map(str::trim)
            .filter(|l| !l.is_empty())
            .collect::<Vec<_>>()
            .join(" | ");
        let text: String = text
            .chars()
            .filter(|c| !c.is_control())
            .take(1000)
            .collect();
        if text.is_empty() {
            return Err(ActionError::Invalid);
        }
        let id = Uuid::now_v7();
        queue(
            tx,
            id,
            access.actor,
            company,
            contact.id,
            Some(template.id),
            &crate::templates::render(&template.body, std::slice::from_ref(&text)),
            &[text],
        )
        .await?;
        Ok(CallOutput {
            value: json!({ "queued": id }),
            events: vec![ActionEvent::empty("whatsapp.message_queued", id)],
        })
    })
}
