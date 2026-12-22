//! Handing a lead to someone else. The follow-up date stays with the lead, so it shows up
//! in the new owner's My Work and leaves the old owner's.
use backbone_core::actions::{
    Access, Action, ActionError, AuthorityKind, Event, Scope, Tx, Validate,
};
use serde::Deserialize;
use uuid::Uuid;

#[derive(Deserialize, Debug, Clone)]
#[serde(deny_unknown_fields)]
pub struct ReassignInput {
    pub lead: Uuid,
    pub owner: Uuid,
}

impl Validate for ReassignInput {
    fn validate(&self) -> Result<(), ActionError> {
        if self.lead.is_nil() || self.owner.is_nil() {
            return Err(ActionError::Invalid);
        }
        Ok(())
    }
}

pub struct Reassign;

impl Action for Reassign {
    const NAME: &'static str = "leads.lead_reassign";
    const CAPABILITY: &'static str = "leads.edit";
    const AUTHORITY: AuthorityKind = AuthorityKind::Session;
    const CHANGES_ACCESS: bool = false;
    type Input = ReassignInput;
    type Output = ();

    async fn authorize(
        access: &Access,
        input: &ReassignInput,
        tx: &mut Tx<'_>,
    ) -> Result<Scope, ActionError> {
        let company = access.company_id(tx).await?;
        let row = sqlx::query!(
            "SELECT owner_id, status FROM leads_lead WHERE id=$1 AND company_id=$2 FOR UPDATE",
            input.lead,
            company
        )
        .fetch_optional(&mut **tx)
        .await?
        .ok_or(ActionError::NotFound)?;
        // Both the person giving it up and the one receiving it must be inside the scope.
        if !access.covers(row.owner_id, tx).await? || !access.covers(input.owner, tx).await? {
            return Err(ActionError::Denied);
        }
        // A merged lead is a record only.
        if row.status == "merged" || row.owner_id == input.owner {
            return Err(ActionError::Conflict);
        }
        Ok(access.scope)
    }

    async fn execute(
        access: &Access,
        input: ReassignInput,
        tx: &mut Tx<'_>,
    ) -> Result<((), Vec<Event>), ActionError> {
        let company = access.company_id(tx).await?;
        let active = sqlx::query_scalar!(
            r#"SELECT EXISTS(SELECT 1 FROM person
               WHERE id=$1 AND company_id=$2 AND status='active' AND anonymized_at IS NULL) AS "e!""#,
            input.owner,
            company
        )
        .fetch_one(&mut **tx)
        .await?;
        if !active {
            return Err(ActionError::Invalid);
        }
        sqlx::query!(
            "UPDATE leads_lead SET owner_id=$1, updated_at=now() WHERE id=$2",
            input.owner,
            input.lead
        )
        .execute(&mut **tx)
        .await?;
        Ok((
            (),
            vec![Event {
                kind: "lead.reassigned",
                subject: input.lead,
            }],
        ))
    }
}

#[cfg(test)]
mod tests;
