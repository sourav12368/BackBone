//! The readable documents on a staff profile.
use super::*;

#[derive(Serialize, Debug, Clone, PartialEq, Eq)]
pub struct DocumentRow {
    pub id: Uuid,
    pub name: String,
    pub kind: String,
    pub size_bytes: i64,
}

/// Documents on one profile that are ready to open, oldest first. A profile that does not
/// exist, is in another company or is outside the caller's `people.view` scope is `NotFound`.
pub async fn list_documents(ctx: &Ctx<'_>, person: Uuid) -> Result<Vec<DocumentRow>, ActionError> {
    let mut tx = ctx.pool.begin().await?;
    let access = authorize_read(ctx, "people", "people.view", &mut tx).await?;
    if fetch(&access, &mut tx, Some(person)).await?.is_empty() {
        return Err(ActionError::NotFound);
    }
    let rows = sqlx::query!(
        "SELECT d.id, d.name, d.kind, f.size_bytes FROM people_document d
         JOIN person me ON me.id = $1 AND me.company_id = d.company_id
         JOIN file_object f ON f.id = d.file_id
         WHERE d.person_id = $2 AND d.unlinked_at IS NULL AND f.state = 'ready'
         ORDER BY d.created_at, d.id LIMIT 100",
        access.actor,
        person
    )
    .fetch_all(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(rows
        .into_iter()
        .map(|r| DocumentRow {
            id: r.id,
            name: r.name,
            kind: r.kind,
            size_bytes: r.size_bytes,
        })
        .collect())
}
