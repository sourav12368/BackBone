//! A lead is a person outside the company, so they can ask what is held about them and ask
//! for it to be erased. `export` gives what is held; `Erase` overwrites it.
//!
//! Erasing keeps the row, so a lead's place in a pipeline, its owner, its dates and its
//! links to merged leads stay for reporting, but no name, email, phone or contact note
//! survives. Every lead merged into the erased one is erased with it, because merging copied
//! their details onto it.
use backbone_core::actions::{
    Access, Action, ActionError, AuthorityKind, Ctx, Event, Scope, Tx, Validate, authorize_read,
};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

/// What is shown in place of an erased lead's name and contact notes.
pub const ERASED_NAME: &str = "Erased lead";
pub const ERASED_NOTE: &str = "Erased";

#[derive(Deserialize, Debug, Clone)]
#[serde(deny_unknown_fields)]
pub struct EraseInput {
    pub lead: Uuid,
}

impl Validate for EraseInput {
    fn validate(&self) -> Result<(), ActionError> {
        if self.lead.is_nil() {
            return Err(ActionError::Invalid);
        }
        Ok(())
    }
}

pub struct Erase;

impl Action for Erase {
    const NAME: &'static str = "leads.lead_erase";
    const CAPABILITY: &'static str = "leads.edit";
    const AUTHORITY: AuthorityKind = AuthorityKind::Session;
    const CHANGES_ACCESS: bool = false;
    type Input = EraseInput;
    type Output = u64;

    async fn authorize(
        access: &Access,
        input: &EraseInput,
        tx: &mut Tx<'_>,
    ) -> Result<Scope, ActionError> {
        let company = access.company_id(tx).await?;
        let row = sqlx::query!(
            "SELECT owner_id, merged_into FROM leads_lead
             WHERE id=$1 AND company_id=$2 FOR UPDATE",
            input.lead,
            company
        )
        .fetch_optional(&mut **tx)
        .await?
        .ok_or(ActionError::NotFound)?;
        if !access.covers(row.owner_id, tx).await? {
            return Err(ActionError::Denied);
        }
        // The details live on the lead it was merged into: erase that one.
        if row.merged_into.is_some() {
            return Err(ActionError::Conflict);
        }
        Ok(access.scope)
    }

    /// Returns how many leads were erased, which counts the merged ones.
    async fn execute(
        access: &Access,
        input: EraseInput,
        tx: &mut Tx<'_>,
    ) -> Result<(u64, Vec<Event>), ActionError> {
        let company = access.company_id(tx).await?;
        // Every lead of the family must be inside the caller's scope.
        let owners = sqlx::query_scalar!(
            r#"WITH RECURSIVE family AS (
               SELECT id FROM leads_lead WHERE id=$1 AND company_id=$2
               UNION
               SELECT l.id FROM leads_lead l JOIN family f ON l.merged_into=f.id
               WHERE l.company_id=$2)
               SELECT l.owner_id AS "owner!" FROM leads_lead l JOIN family f USING (id)"#,
            input.lead,
            company
        )
        .fetch_all(&mut **tx)
        .await?;
        for owner in owners {
            if !access.covers(owner, tx).await? {
                return Err(ActionError::Denied);
            }
        }
        sqlx::query!(
            "WITH RECURSIVE family AS (
               SELECT id FROM leads_lead WHERE id=$1 AND company_id=$2
               UNION
               SELECT l.id FROM leads_lead l JOIN family f ON l.merged_into=f.id
               WHERE l.company_id=$2)
             UPDATE leads_contact SET note=$3, erased_at=now()
             WHERE lead_id IN (SELECT id FROM family) AND erased_at IS NULL",
            input.lead,
            company,
            ERASED_NOTE
        )
        .execute(&mut **tx)
        .await?;
        // An open lead is closed as lost: nobody is left to follow up.
        let erased = sqlx::query!(
            "WITH RECURSIVE family AS (
               SELECT id FROM leads_lead WHERE id=$1 AND company_id=$2
               UNION
               SELECT l.id FROM leads_lead l JOIN family f ON l.merged_into=f.id
               WHERE l.company_id=$2)
             UPDATE leads_lead l SET name=$3, email=NULL, phone=NULL,
                 email_norm=NULL, phone_norm=NULL, erased_at=now(), updated_at=now(),
                 stage_id=CASE WHEN l.status='open'
                     THEN COALESCE((SELECT s.id FROM leads_stage s
                                    WHERE s.pipeline_id=l.pipeline_id AND s.kind='lost'
                                    ORDER BY s.position LIMIT 1), l.stage_id)
                     ELSE l.stage_id END,
                 next_follow_up_on=NULL,
                 status=CASE WHEN l.status='open' THEN 'lost' ELSE l.status END
             WHERE l.id IN (SELECT id FROM family) AND l.erased_at IS NULL",
            input.lead,
            company,
            ERASED_NAME
        )
        .execute(&mut **tx)
        .await?
        .rows_affected();
        Ok((
            erased,
            vec![Event {
                kind: "lead.erased",
                subject: input.lead,
            }],
        ))
    }
}

#[derive(Serialize, Debug, Clone, PartialEq, Eq)]
pub struct HeldLead {
    pub lead: Uuid,
    pub name: String,
    pub email: Option<String>,
    pub phone: Option<String>,
    pub status: String,
    /// `YYYY-MM-DD`
    pub received_on: String,
    pub merged_into: Option<Uuid>,
    pub erased: bool,
}

#[derive(Serialize, Debug, Clone, PartialEq, Eq)]
pub struct HeldContact {
    pub lead: Uuid,
    pub kind: String,
    pub note: String,
    /// `YYYY-MM-DD`
    pub happened_on: String,
}

#[derive(Serialize, Debug, Clone, PartialEq, Eq)]
pub struct Held {
    pub leads: Vec<HeldLead>,
    pub contacts: Vec<HeldContact>,
}

/// Everything held about a lead and the leads merged into it, for answering the person who
/// asks. The caller's scope must cover every owner involved.
pub async fn export(ctx: &Ctx<'_>, lead: Uuid) -> Result<Held, ActionError> {
    let mut tx = ctx.pool.begin().await?;
    let access = authorize_read(ctx, "leads", "leads.view", &mut tx).await?;
    let company = access.company_id(&mut tx).await?;
    let leads = sqlx::query!(
        r#"WITH RECURSIVE family AS (
               SELECT id FROM leads_lead WHERE id=$1 AND company_id=$2
               UNION
               SELECT l.id FROM leads_lead l JOIN family f ON l.merged_into=f.id
               WHERE l.company_id=$2)
           SELECT l.id AS "id!", l.owner_id AS "owner_id!", l.name AS "name!", l.email, l.phone,
                  l.status AS "status!",
                  to_char(l.created_at AT TIME ZONE 'UTC','YYYY-MM-DD') AS "day!",
                  l.merged_into, (l.erased_at IS NOT NULL) AS "erased!"
           FROM leads_lead l JOIN family f USING (id) ORDER BY l.created_at, l.id"#,
        lead,
        company
    )
    .fetch_all(&mut *tx)
    .await?;
    if leads.is_empty() {
        return Err(ActionError::NotFound);
    }
    let mut out = Held {
        leads: Vec::new(),
        contacts: Vec::new(),
    };
    for row in leads {
        if !access.covers(row.owner_id, &mut tx).await? {
            return Err(ActionError::NotFound);
        }
        out.leads.push(HeldLead {
            lead: row.id,
            name: row.name,
            email: row.email,
            phone: row.phone,
            status: row.status,
            received_on: row.day,
            merged_into: row.merged_into,
            erased: row.erased,
        });
    }
    let contacts = sqlx::query!(
        r#"WITH RECURSIVE family AS (
               SELECT id FROM leads_lead WHERE id=$1 AND company_id=$2
               UNION
               SELECT l.id FROM leads_lead l JOIN family f ON l.merged_into=f.id
               WHERE l.company_id=$2)
           SELECT c.lead_id, c.kind, c.note, to_char(c.happened_on,'YYYY-MM-DD') AS "day!"
           FROM leads_contact c WHERE c.lead_id IN (SELECT id FROM family)
           ORDER BY c.happened_on, c.created_at, c.id"#,
        lead,
        company
    )
    .fetch_all(&mut *tx)
    .await?;
    for row in contacts {
        out.contacts.push(HeldContact {
            lead: row.lead_id,
            kind: row.kind,
            note: row.note,
            happened_on: row.day,
        });
    }
    tx.commit().await?;
    Ok(out)
}

#[cfg(test)]
mod tests;
