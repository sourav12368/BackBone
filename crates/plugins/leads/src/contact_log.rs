//! The contact log and the follow-up date. Logging a contact does not move the follow-up:
//! the caller sets the next one with `FollowUpSet` so it is always a deliberate choice.
use crate::lead::check_follow_up;
use backbone_core::actions::{
    Access, Action, ActionError, AuthorityKind, Event, Scope, Tx, Validate,
};
use backbone_core::dates;
use serde::Deserialize;
use uuid::Uuid;

const NOTE_MAX: usize = 2000;

#[derive(Deserialize, Debug, Clone, Copy, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ContactKind {
    Call,
    Message,
    Meeting,
    Note,
}

impl ContactKind {
    fn name(self) -> &'static str {
        match self {
            Self::Call => "call",
            Self::Message => "message",
            Self::Meeting => "meeting",
            Self::Note => "note",
        }
    }
}

/// Lock an open or closed lead in the caller's company that the caller's scope covers.
async fn lock_lead(access: &Access, lead: Uuid, tx: &mut Tx<'_>) -> Result<(), ActionError> {
    let company = access.company_id(tx).await?;
    let row = sqlx::query!(
        "SELECT owner_id, status FROM leads_lead WHERE id=$1 AND company_id=$2 FOR UPDATE",
        lead,
        company
    )
    .fetch_optional(&mut **tx)
    .await?
    .ok_or(ActionError::NotFound)?;
    if !access.covers(row.owner_id, tx).await? {
        return Err(ActionError::Denied);
    }
    // A merged lead is a record only; log on the lead it was merged into.
    if row.status == "merged" {
        return Err(ActionError::Conflict);
    }
    Ok(())
}

#[derive(Deserialize, Debug, Clone)]
#[serde(deny_unknown_fields)]
pub struct LogInput {
    pub lead: Uuid,
    pub kind: ContactKind,
    pub note: String,
    /// `YYYY-MM-DD`, today or earlier. `None` means today.
    pub happened_on: Option<String>,
}

impl Validate for LogInput {
    fn validate(&self) -> Result<(), ActionError> {
        let note = self.note.trim();
        if self.lead.is_nil()
            || note.is_empty()
            || note.chars().count() > NOTE_MAX
            || self
                .happened_on
                .as_deref()
                .is_some_and(|d| dates::parse(d).is_none())
        {
            return Err(ActionError::Invalid);
        }
        Ok(())
    }
}

pub struct Log;

impl Action for Log {
    const NAME: &'static str = "leads.log_contact";
    const CAPABILITY: &'static str = "leads.edit";
    const AUTHORITY: AuthorityKind = AuthorityKind::Session;
    const CHANGES_ACCESS: bool = false;
    type Input = LogInput;
    type Output = Uuid;

    async fn authorize(
        access: &Access,
        input: &LogInput,
        tx: &mut Tx<'_>,
    ) -> Result<Scope, ActionError> {
        lock_lead(access, input.lead, tx).await?;
        Ok(access.scope)
    }

    async fn execute(
        access: &Access,
        input: LogInput,
        tx: &mut Tx<'_>,
    ) -> Result<(Uuid, Vec<Event>), ActionError> {
        let today = access.company_dates(tx).await?.today;
        let day = input.happened_on.unwrap_or(today.clone());
        // A contact cannot have happened in the future.
        if dates::parse(&day) > dates::parse(&today) {
            return Err(ActionError::Invalid);
        }
        let id = Uuid::now_v7();
        sqlx::query!(
            "INSERT INTO leads_contact (id, created_by, lead_id, kind, note, happened_on)
             VALUES ($1,$2,$3,$4,$5,$6::text::date)",
            id,
            access.actor,
            input.lead,
            input.kind.name(),
            input.note.trim(),
            day
        )
        .execute(&mut **tx)
        .await?;
        Ok((
            id,
            vec![Event {
                kind: "lead.contacted",
                subject: input.lead,
            }],
        ))
    }
}

#[derive(Deserialize, Debug, Clone)]
#[serde(deny_unknown_fields)]
pub struct FollowUpInput {
    pub lead: Uuid,
    /// `YYYY-MM-DD`, today or later.
    pub next_follow_up_on: String,
}

impl Validate for FollowUpInput {
    fn validate(&self) -> Result<(), ActionError> {
        if self.lead.is_nil() || dates::parse(&self.next_follow_up_on).is_none() {
            return Err(ActionError::Invalid);
        }
        Ok(())
    }
}

pub struct FollowUpSet;

impl Action for FollowUpSet {
    const NAME: &'static str = "leads.followup_set";
    const CAPABILITY: &'static str = "leads.edit";
    const AUTHORITY: AuthorityKind = AuthorityKind::Session;
    const CHANGES_ACCESS: bool = false;
    type Input = FollowUpInput;
    type Output = ();

    async fn authorize(
        access: &Access,
        input: &FollowUpInput,
        tx: &mut Tx<'_>,
    ) -> Result<Scope, ActionError> {
        lock_lead(access, input.lead, tx).await?;
        Ok(access.scope)
    }

    async fn execute(
        access: &Access,
        input: FollowUpInput,
        tx: &mut Tx<'_>,
    ) -> Result<((), Vec<Event>), ActionError> {
        check_follow_up(access, &input.next_follow_up_on, tx).await?;
        // A won or lost lead has no follow-up; reopen it by moving it to an open stage.
        let changed = sqlx::query!(
            "UPDATE leads_lead SET next_follow_up_on=$1::text::date, updated_at=now()
             WHERE id=$2 AND status='open'",
            input.next_follow_up_on,
            input.lead
        )
        .execute(&mut **tx)
        .await?
        .rows_affected();
        if changed == 0 {
            return Err(ActionError::Conflict);
        }
        Ok((
            (),
            vec![Event {
                kind: "followup.set",
                subject: input.lead,
            }],
        ))
    }
}

#[cfg(test)]
mod tests;
