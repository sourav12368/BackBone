//! Merging two leads that are the same person. Nothing is deleted: the merged lead stays
//! as a record pointing at the lead that carries on, and its contact log is still readable
//! through that lead.
use backbone_core::actions::{
    Access, Action, ActionError, AuthorityKind, Ctx, Event, Scope, Tx, Validate, authorize_read,
};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::contact;

#[derive(Deserialize, Debug, Clone)]
#[serde(deny_unknown_fields)]
pub struct MergeInput {
    /// The lead that carries on.
    pub keep: Uuid,
    /// The lead that is folded into it.
    pub merge: Uuid,
}

impl Validate for MergeInput {
    fn validate(&self) -> Result<(), ActionError> {
        if self.keep.is_nil() || self.merge.is_nil() || self.keep == self.merge {
            return Err(ActionError::Invalid);
        }
        Ok(())
    }
}

pub struct Merge;

impl Action for Merge {
    const NAME: &'static str = "leads.lead_merge";
    const CAPABILITY: &'static str = "leads.edit";
    const AUTHORITY: AuthorityKind = AuthorityKind::Session;
    const CHANGES_ACCESS: bool = false;
    type Input = MergeInput;
    type Output = Uuid;

    async fn authorize(
        access: &Access,
        input: &MergeInput,
        tx: &mut Tx<'_>,
    ) -> Result<Scope, ActionError> {
        let company = access.company_id(tx).await?;
        // Lock both in a fixed order so two merges of the same pair cannot deadlock.
        let ids = [input.keep.min(input.merge), input.keep.max(input.merge)];
        let rows = sqlx::query!(
            "SELECT id, owner_id, pipeline_id, status FROM leads_lead
             WHERE id = ANY($1) AND company_id=$2 ORDER BY id FOR UPDATE",
            &ids[..],
            company
        )
        .fetch_all(&mut **tx)
        .await?;
        if rows.len() != 2 {
            return Err(ActionError::NotFound);
        }
        for row in &rows {
            if !access.covers(row.owner_id, tx).await? {
                return Err(ActionError::Denied);
            }
        }
        if rows[0].pipeline_id != rows[1].pipeline_id || rows.iter().any(|r| r.status == "merged") {
            return Err(ActionError::Conflict);
        }
        Ok(access.scope)
    }

    async fn execute(
        _access: &Access,
        input: MergeInput,
        tx: &mut Tx<'_>,
    ) -> Result<(Uuid, Vec<Event>), ActionError> {
        // The lead that carries on gains any way to reach the person it did not have.
        let gone = sqlx::query!(
            "SELECT email, phone FROM leads_lead WHERE id=$1",
            input.merge
        )
        .fetch_one(&mut **tx)
        .await?;
        let kept = sqlx::query!(
            "SELECT email, phone FROM leads_lead WHERE id=$1",
            input.keep
        )
        .fetch_one(&mut **tx)
        .await?;
        let email = kept.email.or(gone.email);
        let phone = kept.phone.or(gone.phone);
        sqlx::query!(
            "UPDATE leads_lead SET email=$1, phone=$2, email_norm=$3, phone_norm=$4, updated_at=now()
             WHERE id=$5",
            email,
            phone,
            email.as_deref().and_then(contact::email),
            phone.as_deref().and_then(contact::phone),
            input.keep
        )
        .execute(&mut **tx)
        .await?;
        sqlx::query!(
            "UPDATE leads_lead SET status='merged', merged_into=$1, next_follow_up_on=NULL,
             updated_at=now() WHERE id=$2",
            input.keep,
            input.merge
        )
        .execute(&mut **tx)
        .await?;
        Ok((
            input.keep,
            vec![Event {
                kind: "lead.merged",
                subject: input.keep,
            }],
        ))
    }
}

#[derive(Serialize, Debug, Clone, PartialEq, Eq)]
pub struct HistoryRow {
    /// The lead the entry was logged on, which is a merged lead for earlier history.
    pub lead: Uuid,
    pub kind: String,
    pub note: String,
    /// `YYYY-MM-DD`
    pub happened_on: String,
}

/// The contact log of a lead and of every lead merged into it, oldest first.
pub async fn history(ctx: &Ctx<'_>, lead: Uuid) -> Result<Vec<HistoryRow>, ActionError> {
    let mut tx = ctx.pool.begin().await?;
    let access = authorize_read(ctx, "leads", "leads.view", &mut tx).await?;
    let company = access.company_id(&mut tx).await?;
    let owner = sqlx::query_scalar!(
        "SELECT owner_id FROM leads_lead WHERE id=$1 AND company_id=$2",
        lead,
        company
    )
    .fetch_optional(&mut *tx)
    .await?
    .ok_or(ActionError::NotFound)?;
    if !access.covers(owner, &mut tx).await? {
        return Err(ActionError::NotFound);
    }
    let rows = sqlx::query!(
        r#"SELECT c.lead_id, c.kind, c.note, to_char(c.happened_on,'YYYY-MM-DD') AS "day!"
           FROM leads_contact c JOIN leads_lead l ON l.id=c.lead_id
           WHERE l.company_id=$2 AND (l.id=$1 OR l.merged_into=$1)
           ORDER BY c.happened_on, c.created_at, c.id"#,
        lead,
        company
    )
    .fetch_all(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(rows
        .into_iter()
        .map(|r| HistoryRow {
            lead: r.lead_id,
            kind: r.kind,
            note: r.note,
            happened_on: r.day,
        })
        .collect())
}

#[cfg(test)]
mod tests;
