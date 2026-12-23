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
    calls::register("leads.lead_find_by_phone", lead_find_by_phone)?;
    calls::register("leads.followup_set_automated", followup_set_automated)?;
    calls::register("leads.lead_stage_kind", lead_stage_kind)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct StageInput {
    lead: Uuid,
}

/// Whether the lead's stage is `open`, `won` or `lost`, for an automation rule's condition.
/// Needs the creator's current `leads.view` and a lead their scope covers; a lead from another
/// company reads as not found, a merged lead is a record only and conflicts.
fn lead_stage_kind<'a, 'b>(access: &'a Access, input: Value, tx: &'a mut Tx<'b>) -> CallFuture<'a> {
    Box::pin(async move {
        let input: StageInput = serde_json::from_value(input).map_err(|_| ActionError::Invalid)?;
        let access = access.narrowed_to("leads.view", tx).await?;
        let company = access.company_id(tx).await?;
        let row: Option<(Uuid, String, String)> = sqlx::query_as(
            "SELECT l.owner_id, l.status, s.kind FROM leads_lead l
             JOIN leads_stage s ON s.id = l.stage_id
             WHERE l.id=$1 AND l.company_id=$2",
        )
        .bind(input.lead)
        .bind(company)
        .fetch_optional(&mut **tx)
        .await?;
        let (owner, status, kind) = row.ok_or(ActionError::NotFound)?;
        if !access.covers(owner, tx).await? {
            return Err(ActionError::Denied);
        }
        if status == "merged" {
            return Err(ActionError::Conflict);
        }
        Ok(CallOutput {
            value: json!({ "kind": kind }),
            events: Vec::new(),
        })
    })
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct FollowUpInput {
    lead: Uuid,
    /// `YYYY-MM-DD`, today or later.
    next_follow_up_on: String,
}

/// Move one open lead's next follow-up, for an automation rule running as its creator. It
/// needs the creator's current `leads.edit` and a lead their scope covers, and writes the
/// same `followup.set` event as the screen's action. Setting the same date again changes
/// nothing, so a repeated step is harmless.
fn followup_set_automated<'a, 'b>(
    access: &'a Access,
    input: Value,
    tx: &'a mut Tx<'b>,
) -> CallFuture<'a> {
    Box::pin(async move {
        let input: FollowUpInput =
            serde_json::from_value(input).map_err(|_| ActionError::Invalid)?;
        if input.lead.is_nil() {
            return Err(ActionError::Invalid);
        }
        let access = access.narrowed_to("leads.edit", tx).await?;
        crate::lead::check_follow_up(&access, &input.next_follow_up_on, tx).await?;
        let company = access.company_id(tx).await?;
        let row: Option<(Uuid, String)> = sqlx::query_as(
            "SELECT owner_id, status FROM leads_lead WHERE id=$1 AND company_id=$2 FOR UPDATE",
        )
        .bind(input.lead)
        .bind(company)
        .fetch_optional(&mut **tx)
        .await?;
        let (owner, status) = row.ok_or(ActionError::NotFound)?;
        if !access.covers(owner, tx).await? {
            return Err(ActionError::Denied);
        }
        if status != "open" {
            return Err(ActionError::Conflict);
        }
        sqlx::query(
            "UPDATE leads_lead SET next_follow_up_on=$1::text::date, updated_at=now()
             WHERE id=$2",
        )
        .bind(&input.next_follow_up_on)
        .bind(input.lead)
        .execute(&mut **tx)
        .await?;
        Ok(CallOutput {
            value: json!({ "lead": input.lead }),
            events: vec![backbone_core::actions::ActionEvent::empty(
                "followup.set",
                input.lead,
            )],
        })
    })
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
