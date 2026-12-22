//! The calls Leads offers other plugins (decision 0041). Each runs inside the caller's
//! transaction under the caller's own access, checked against the caller's current
//! `leads.view` grant, and binds every query to the caller's company.
use crate::contact;
use backbone_core::actions::{Access, ActionError, Tx};
use backbone_core::calls::{self, CallFuture, CallOutput};
use serde::Deserialize;
use serde_json::{Value, json};
use uuid::Uuid;

/// Hand the calls to core. Call once at start-up.
pub fn register() -> Result<(), ActionError> {
    calls::register("leads.lead_find_by_phone", lead_find_by_phone)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct FindInput {
    phone: String,
}

/// The newest lead of the caller's company with this phone number whom the caller's scope
/// covers, or `null`. Merged leads never match. A number that cannot be a phone number is
/// invalid, so a caller cannot tell "no such lead" from "not allowed to see it".
fn lead_find_by_phone<'a, 'b>(
    access: &'a Access,
    input: Value,
    tx: &'a mut Tx<'b>,
) -> CallFuture<'a> {
    Box::pin(async move {
        let input: FindInput = serde_json::from_value(input).map_err(|_| ActionError::Invalid)?;
        let phone = contact::phone(&input.phone).ok_or(ActionError::Invalid)?;
        let access = access.narrowed_to("leads.view", tx).await?;
        let company = access.company_id(tx).await?;
        let rows = sqlx::query!(
            "SELECT id, owner_id FROM leads_lead
             WHERE company_id=$1 AND phone_norm=$2 AND status<>'merged'
             ORDER BY created_at DESC, id",
            company,
            phone
        )
        .fetch_all(&mut **tx)
        .await?;
        let mut found: Option<Uuid> = None;
        for row in rows {
            if access.covers(row.owner_id, tx).await? {
                found = Some(row.id);
                break;
            }
        }
        Ok(CallOutput {
            value: json!({ "lead": found }),
            events: Vec::new(),
        })
    })
}

#[cfg(test)]
mod tests;
