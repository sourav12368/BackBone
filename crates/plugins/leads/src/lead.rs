//! Lead sources and capturing a lead. A lead being worked always has a next follow-up.
use crate::contact;
use crate::pipeline::clean_name;
use backbone_core::actions::{
    Access, Action, ActionError, AuthorityKind, Event, Scope, Tx, Validate,
};
use backbone_core::dates;
use serde::Deserialize;
use uuid::Uuid;

#[derive(Deserialize, Debug, Clone)]
#[serde(deny_unknown_fields)]
pub struct SourceInput {
    /// `None` creates a source; `Some` renames that one.
    pub id: Option<Uuid>,
    pub name: String,
}

impl Validate for SourceInput {
    fn validate(&self) -> Result<(), ActionError> {
        clean_name(&self.name)?;
        if self.id.is_some_and(|id| id.is_nil()) {
            return Err(ActionError::Invalid);
        }
        Ok(())
    }
}

pub struct SourceSave;

impl Action for SourceSave {
    const NAME: &'static str = "leads.source_save";
    const CAPABILITY: &'static str = "leads.edit";
    const AUTHORITY: AuthorityKind = AuthorityKind::Session;
    const CHANGES_ACCESS: bool = false;
    type Input = SourceInput;
    type Output = Uuid;

    async fn authorize(
        access: &Access,
        input: &SourceInput,
        tx: &mut Tx<'_>,
    ) -> Result<Scope, ActionError> {
        if access.scope != Scope::All {
            return Err(ActionError::Denied);
        }
        if let Some(id) = input.id {
            let company = access.company_id(tx).await?;
            sqlx::query_scalar!(
                "SELECT id FROM leads_source WHERE id=$1 AND company_id=$2 FOR UPDATE",
                id,
                company
            )
            .fetch_optional(&mut **tx)
            .await?
            .ok_or(ActionError::NotFound)?;
        }
        Ok(access.scope)
    }

    async fn execute(
        access: &Access,
        input: SourceInput,
        tx: &mut Tx<'_>,
    ) -> Result<(Uuid, Vec<Event>), ActionError> {
        let company = access.company_id(tx).await?;
        let name = clean_name(&input.name)?;
        let id = input.id.unwrap_or_else(Uuid::now_v7);
        let clash = sqlx::query_scalar!(
            r#"SELECT EXISTS(SELECT 1 FROM leads_source
               WHERE company_id=$1 AND lower(name)=lower($2) AND id<>$3) AS "e!""#,
            company,
            name,
            id
        )
        .fetch_one(&mut **tx)
        .await?;
        if clash {
            return Err(ActionError::Conflict);
        }
        if input.id.is_some() {
            sqlx::query!(
                "UPDATE leads_source SET name=$1, updated_at=now() WHERE id=$2",
                name,
                id
            )
            .execute(&mut **tx)
            .await?;
        } else {
            sqlx::query!(
                "INSERT INTO leads_source (id, created_by, company_id, name) VALUES ($1,$2,$3,$4)",
                id,
                access.actor,
                company,
                name
            )
            .execute(&mut **tx)
            .await?;
        }
        let kind = if input.id.is_some() {
            "source.updated"
        } else {
            "source.created"
        };
        Ok((id, vec![Event { kind, subject: id }]))
    }
}

#[derive(Deserialize, Debug, Clone)]
#[serde(deny_unknown_fields)]
pub struct CaptureInput {
    pub pipeline: Uuid,
    pub source: Option<Uuid>,
    pub name: String,
    pub email: Option<String>,
    pub phone: Option<String>,
    /// `YYYY-MM-DD`, today or later in the company's time zone. Required.
    pub next_follow_up_on: String,
    /// The person who will work the lead. `None` means the caller, unless `round_robin` is set.
    pub owner: Option<Uuid>,
    /// Hand the lead to the next eligible person in turn. Needs company-wide scope and no `owner`.
    #[serde(default)]
    pub round_robin: bool,
}

impl Validate for CaptureInput {
    fn validate(&self) -> Result<(), ActionError> {
        clean_name(&self.name)?;
        let email = self.email.as_deref().filter(|t| !t.trim().is_empty());
        let phone = self.phone.as_deref().filter(|t| !t.trim().is_empty());
        if email.is_some_and(|e| contact::email(e).is_none())
            || phone.is_some_and(|p| contact::phone(p).is_none())
            || (email.is_none() && phone.is_none())
        {
            return Err(ActionError::Invalid);
        }
        if dates::parse(&self.next_follow_up_on).is_none()
            || self.pipeline.is_nil()
            || self.source.is_some_and(|s| s.is_nil())
            || self.owner.is_some_and(|o| o.is_nil())
            || (self.round_robin && self.owner.is_some())
        {
            return Err(ActionError::Invalid);
        }
        Ok(())
    }
}

/// A follow-up may be today or later, never in the past, by the company's calendar.
pub(crate) async fn check_follow_up(
    access: &Access,
    text: &str,
    tx: &mut Tx<'_>,
) -> Result<(), ActionError> {
    let today = access.company_dates(tx).await?.today;
    match (dates::parse(text), dates::parse(&today)) {
        (Some(wanted), Some(now)) if wanted >= now => Ok(()),
        _ => Err(ActionError::Invalid),
    }
}

pub struct Capture;

impl Action for Capture {
    const NAME: &'static str = "leads.lead_capture";
    const CAPABILITY: &'static str = "leads.edit";
    const AUTHORITY: AuthorityKind = AuthorityKind::Session;
    const CHANGES_ACCESS: bool = false;
    type Input = CaptureInput;
    type Output = Uuid;

    async fn authorize(
        access: &Access,
        input: &CaptureInput,
        tx: &mut Tx<'_>,
    ) -> Result<Scope, ActionError> {
        let company = access.company_id(tx).await?;
        sqlx::query_scalar!(
            "SELECT id FROM leads_pipeline WHERE id=$1 AND company_id=$2",
            input.pipeline,
            company
        )
        .fetch_optional(&mut **tx)
        .await?
        .ok_or(ActionError::NotFound)?;
        if let Some(source) = input.source {
            sqlx::query_scalar!(
                "SELECT id FROM leads_source WHERE id=$1 AND company_id=$2",
                source,
                company
            )
            .fetch_optional(&mut **tx)
            .await?
            .ok_or(ActionError::NotFound)?;
        }
        if input.round_robin {
            // Whoever is next in turn may be outside a narrower scope.
            return if access.scope == Scope::All {
                Ok(access.scope)
            } else {
                Err(ActionError::Denied)
            };
        }
        let owner = input.owner.unwrap_or(access.actor);
        let active = sqlx::query_scalar!(
            r#"SELECT EXISTS(SELECT 1 FROM person
               WHERE id=$1 AND company_id=$2 AND status='active' AND anonymized_at IS NULL) AS "e!""#,
            owner,
            company
        )
        .fetch_one(&mut **tx)
        .await?;
        if !active {
            return Err(ActionError::NotFound);
        }
        if !access.covers(owner, tx).await? {
            return Err(ActionError::Denied);
        }
        Ok(access.scope)
    }

    async fn execute(
        access: &Access,
        input: CaptureInput,
        tx: &mut Tx<'_>,
    ) -> Result<(Uuid, Vec<Event>), ActionError> {
        let company = access.company_id(tx).await?;
        check_follow_up(access, &input.next_follow_up_on, tx).await?;
        let email = input.email.as_deref().filter(|t| !t.trim().is_empty());
        let phone = input.phone.as_deref().filter(|t| !t.trim().is_empty());
        let owner = if input.round_robin {
            crate::assign::next_owner(company, input.pipeline, tx).await?
        } else {
            input.owner.unwrap_or(access.actor)
        };
        let new = NewLead {
            company,
            pipeline: input.pipeline,
            source: input.source,
            owner,
            name: clean_name(&input.name)?,
            email,
            phone,
            next_follow_up_on: &input.next_follow_up_on,
        };
        let (id, flagged) = insert_lead(access.actor, &new, tx).await?;
        let mut events = vec![Event {
            kind: "lead.created",
            subject: id,
        }];
        if flagged {
            events.push(Event {
                kind: "lead.duplicate_flagged",
                subject: id,
            });
        }
        Ok((id, events))
    }
}

/// A lead ready to be filed. `email` and `phone` are as typed and already checked.
pub(crate) struct NewLead<'a> {
    pub company: Uuid,
    pub pipeline: Uuid,
    pub source: Option<Uuid>,
    pub owner: Uuid,
    pub name: &'a str,
    pub email: Option<&'a str>,
    pub phone: Option<&'a str>,
    pub next_follow_up_on: &'a str,
}

/// File a lead in the first stage of its pipeline and flag duplicates.
/// Returns its id and whether any duplicate was flagged.
pub(crate) async fn insert_lead(
    actor: Uuid,
    new: &NewLead<'_>,
    tx: &mut Tx<'_>,
) -> Result<(Uuid, bool), ActionError> {
    let stage = sqlx::query_scalar!(
        "SELECT id FROM leads_stage WHERE pipeline_id=$1 ORDER BY position LIMIT 1",
        new.pipeline
    )
    .fetch_one(&mut **tx)
    .await?;
    let id = Uuid::now_v7();
    let email_norm = new.email.and_then(contact::email);
    let phone_norm = new.phone.and_then(contact::phone);
    sqlx::query!(
        "INSERT INTO leads_lead (id, created_by, company_id, pipeline_id, stage_id, source_id,
            owner_id, name, email, phone, email_norm, phone_norm, next_follow_up_on)
         VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,$12,$13::text::date)",
        id,
        actor,
        new.company,
        new.pipeline,
        stage,
        new.source,
        new.owner,
        new.name,
        new.email.map(str::trim),
        new.phone.map(str::trim),
        email_norm,
        phone_norm,
        new.next_follow_up_on
    )
    .execute(&mut **tx)
    .await?;
    let flagged = crate::duplicates::flag(
        actor,
        new.company,
        id,
        email_norm.as_deref(),
        phone_norm.as_deref(),
        tx,
    )
    .await?;
    Ok((id, flagged > 0))
}

#[cfg(test)]
mod tests;
