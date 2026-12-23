//! Moving a lead between stages. A lead that stays open must say when it is next followed
//! up; only closing it as won or lost lets the follow-up go.
use crate::lead::check_follow_up;
use backbone_core::actions::{
    Access, Action, ActionError, AuthorityKind, Event, Scope, Tx, Validate,
};
use backbone_core::dates;
use serde::Deserialize;
use uuid::Uuid;

#[derive(Deserialize, Debug, Clone)]
#[serde(deny_unknown_fields)]
pub struct MoveInput {
    pub lead: Uuid,
    pub stage: Uuid,
    /// `YYYY-MM-DD`. Required when the stage keeps the lead open; must be left out when
    /// the stage closes it.
    pub next_follow_up_on: Option<String>,
}

impl Validate for MoveInput {
    fn validate(&self) -> Result<(), ActionError> {
        if self.lead.is_nil()
            || self.stage.is_nil()
            || self
                .next_follow_up_on
                .as_deref()
                .is_some_and(|d| dates::parse(d).is_none())
        {
            return Err(ActionError::Invalid);
        }
        Ok(())
    }
}

pub struct Move;

impl Action for Move {
    const NAME: &'static str = "leads.stage_move";
    const CAPABILITY: &'static str = "leads.edit";
    const AUTHORITY: AuthorityKind = AuthorityKind::Session;
    const CHANGES_ACCESS: bool = false;
    type Input = MoveInput;
    /// The status the lead has afterwards: `open`, `won` or `lost`.
    type Output = String;

    async fn authorize(
        access: &Access,
        input: &MoveInput,
        tx: &mut Tx<'_>,
    ) -> Result<Scope, ActionError> {
        let company = access.company_id(tx).await?;
        // Lock the lead in the caller's company only; another company's lead is not found.
        let lead = sqlx::query!(
            "SELECT owner_id, status FROM leads_lead WHERE id=$1 AND company_id=$2 FOR UPDATE",
            input.lead,
            company
        )
        .fetch_optional(&mut **tx)
        .await?
        .ok_or(ActionError::NotFound)?;
        if !access.covers(lead.owner_id, tx).await? {
            return Err(ActionError::Denied);
        }
        // A merged lead is a record only; its work carries on in the lead it was merged into.
        if lead.status == "merged" {
            return Err(ActionError::Conflict);
        }
        Ok(access.scope)
    }

    async fn execute(
        access: &Access,
        input: MoveInput,
        tx: &mut Tx<'_>,
    ) -> Result<(String, Vec<Event>), ActionError> {
        // The stage must belong to the lead's own pipeline.
        let kind = sqlx::query_scalar!(
            "SELECT s.kind FROM leads_stage s JOIN leads_lead l ON l.pipeline_id=s.pipeline_id
             WHERE s.id=$1 AND l.id=$2",
            input.stage,
            input.lead
        )
        .fetch_optional(&mut **tx)
        .await?
        .ok_or(ActionError::NotFound)?;
        let follow_up = if kind == "open" {
            let date = input.next_follow_up_on.ok_or(ActionError::Invalid)?;
            check_follow_up(access, &date, tx).await?;
            Some(date)
        } else if input.next_follow_up_on.is_some() {
            return Err(ActionError::Invalid);
        } else {
            None
        };
        sqlx::query!(
            "UPDATE leads_lead SET stage_id=$1, status=$2, next_follow_up_on=$3::text::date,
             updated_at=now() WHERE id=$4",
            input.stage,
            kind,
            follow_up,
            input.lead
        )
        .execute(&mut **tx)
        .await?;
        Ok((
            kind,
            vec![Event {
                kind: "lead.stage_changed",
                subject: input.lead,
            }],
        ))
    }
}

#[cfg(test)]
mod tests;
