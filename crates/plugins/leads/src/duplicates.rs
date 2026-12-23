//! Duplicate detection: a lead whose normalised email or phone matches an earlier lead in
//! the same company is flagged, never blocked or merged automatically.
use backbone_core::actions::{ActionError, Ctx, Tx, authorize_read};
use serde::Serialize;
use uuid::Uuid;

/// Record a flag for each other lead of the company sharing `email` or `phone`.
/// Returns how many flags were written.
pub(crate) async fn flag(
    actor: Uuid,
    company: Uuid,
    lead: Uuid,
    email: Option<&str>,
    phone: Option<&str>,
    tx: &mut Tx<'_>,
) -> Result<u64, ActionError> {
    let mut written = 0;
    for (matched_on, found) in [
        (
            "email",
            sqlx::query_scalar!(
                "SELECT id FROM leads_lead WHERE company_id=$1 AND id<>$2 AND email_norm=$3 AND status<>'merged'",
                company,
                lead,
                email
            )
            .fetch_all(&mut **tx)
            .await?,
        ),
        (
            "phone",
            sqlx::query_scalar!(
                "SELECT id FROM leads_lead WHERE company_id=$1 AND id<>$2 AND phone_norm=$3 AND status<>'merged'",
                company,
                lead,
                phone
            )
            .fetch_all(&mut **tx)
            .await?,
        ),
    ] {
        for other in found {
            written += sqlx::query!(
                "INSERT INTO leads_duplicate (id, created_by, lead_id, other_id, matched_on)
                 VALUES ($1,$2,$3,$4,$5) ON CONFLICT DO NOTHING",
                Uuid::now_v7(),
                actor,
                lead,
                other,
                matched_on
            )
            .execute(&mut **tx)
            .await?
            .rows_affected();
        }
    }
    Ok(written)
}

#[derive(Serialize, Debug, Clone, PartialEq, Eq)]
pub struct DuplicateRow {
    /// The earlier lead this one matches.
    pub other: Uuid,
    /// `email` or `phone`
    pub matched_on: String,
}

/// Leads the given lead duplicates or is duplicated by, limited to ones whose owner the
/// caller's scope covers. A lead the caller cannot see is reported as not found.
pub async fn duplicates_of(ctx: &Ctx<'_>, lead: Uuid) -> Result<Vec<DuplicateRow>, ActionError> {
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
        r#"SELECT CASE WHEN d.lead_id=$1 THEN d.other_id ELSE d.lead_id END AS "other!",
                  d.matched_on, o.owner_id
           FROM leads_duplicate d
           JOIN leads_lead o ON o.id = CASE WHEN d.lead_id=$1 THEN d.other_id ELSE d.lead_id END
           WHERE (d.lead_id=$1 OR d.other_id=$1) AND o.company_id=$2
           ORDER BY d.created_at, d.id"#,
        lead,
        company
    )
    .fetch_all(&mut *tx)
    .await?;
    let mut out = Vec::new();
    for row in rows {
        if access.covers(row.owner_id, &mut tx).await? {
            out.push(DuplicateRow {
                other: row.other,
                matched_on: row.matched_on,
            });
        }
    }
    tx.commit().await?;
    Ok(out)
}

#[cfg(test)]
mod tests;
