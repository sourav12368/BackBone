//! Round-robin assignment: each new lead goes to the next eligible person in turn.
use backbone_core::actions::{ActionError, Tx};
use uuid::Uuid;

/// The next person in turn for `pipeline`, remembered so the turn passes on.
///
/// Eligible people are active staff of the company who hold `leads.edit` and are not
/// switched off for it or for the plugin. They are taken in a fixed order, so two leads
/// arriving together get different owners: the pipeline row is locked until the caller's
/// transaction ends.
pub(crate) async fn next_owner(
    company: Uuid,
    pipeline: Uuid,
    tx: &mut Tx<'_>,
) -> Result<Uuid, ActionError> {
    let last = sqlx::query_scalar!(
        "SELECT last_assigned_to FROM leads_pipeline WHERE id=$1 AND company_id=$2 FOR UPDATE",
        pipeline,
        company
    )
    .fetch_optional(&mut **tx)
    .await?
    .ok_or(ActionError::NotFound)?;
    let next = sqlx::query_scalar!(
        r#"SELECT p.id AS "id!" FROM person p
           WHERE p.company_id=$1 AND p.status='active' AND p.anonymized_at IS NULL
             AND EXISTS (SELECT 1 FROM person_capability c
                         WHERE c.person_id=p.id AND c.capability='leads.edit' AND c.scope <> 'off')
             AND NOT EXISTS (SELECT 1 FROM person_capability c
                             WHERE c.person_id=p.id AND c.scope='off'
                               AND c.capability IN ('leads.edit','leads.view'))
           ORDER BY (p.id > COALESCE($2, '00000000-0000-0000-0000-000000000000'::uuid)) DESC, p.id
           LIMIT 1"#,
        company,
        last
    )
    .fetch_optional(&mut **tx)
    .await?
    .ok_or(ActionError::NotFound)?;
    sqlx::query!(
        "UPDATE leads_pipeline SET last_assigned_to=$1, updated_at=now() WHERE id=$2",
        next,
        pipeline
    )
    .execute(&mut **tx)
    .await?;
    Ok(next)
}

#[cfg(test)]
mod tests;
