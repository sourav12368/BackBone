//! Reads for emailed approval links (decision 0045). Neither read spends a link.
use super::*;
use crate::actions::approval::hash;

/// What the emailed link is about, shown to the named approver before they decide.
#[derive(Serialize, Debug, Clone, PartialEq, Eq)]
pub struct LinkView {
    pub person_name: String,
    pub leave_type: String,
    pub starts_on: String,
    pub ends_on: String,
    pub days: i32,
}

/// The request a live link points to, for the signed-in named approver, without spending it.
/// An unknown, malformed, expired or used token, someone else's link, a request that is no
/// longer pending and a requester outside the caller's `people.approve` scope are all
/// `NotFound`, so a page cannot tell them apart.
pub async fn link_view(ctx: &Ctx<'_>, token: &str) -> Result<LinkView, ActionError> {
    let digest = hash(token).map_err(|_| ActionError::NotFound)?;
    let mut tx = ctx.pool.begin().await?;
    let access = match authorize_read(ctx, "people", "people.approve", &mut tx).await {
        Ok(access) => access,
        Err(ActionError::Denied) => return Err(ActionError::NotFound),
        Err(other) => return Err(other),
    };
    let row = sqlx::query!(
        r#"SELECT r.person_id, p.name AS person_name, t.name AS leave_type,
                  r.starts_on::text AS "starts_on!", r.ends_on::text AS "ends_on!", r.days
           FROM people_approval_link l
           JOIN person me ON me.id = $2 AND me.company_id = l.company_id
           JOIN people_leave_request r ON r.id = l.request_id AND r.company_id = l.company_id
           JOIN person p ON p.id = r.person_id
           JOIN people_leave_type t ON t.id = r.leave_type_id
           WHERE l.token_hash = $1 AND l.approver_id = $2
             AND l.used_at IS NULL AND l.expires_at > clock_timestamp()
             AND r.status = 'pending'"#,
        &digest[..],
        access.actor
    )
    .fetch_optional(&mut *tx)
    .await?
    .ok_or(ActionError::NotFound)?;
    if row.person_id == access.actor || !access.covers(row.person_id, &mut tx).await? {
        return Err(ActionError::NotFound);
    }
    tx.commit().await?;
    Ok(LinkView {
        person_name: row.person_name,
        leave_type: row.leave_type,
        starts_on: row.starts_on,
        ends_on: row.ends_on,
        days: row.days,
    })
}

/// People the caller could name as the approver of a pending request: active, with an email
/// address on file, not the requester and not the caller, and holding `people.approve` over
/// the requester right now. The caller must be able to decide the request themselves. The
/// address is never read.
pub async fn approver_choices(
    ctx: &Ctx<'_>,
    request: Uuid,
) -> Result<Vec<(Uuid, String)>, ActionError> {
    let mut tx = ctx.pool.begin().await?;
    let access = authorize_read(ctx, "people", "people.approve", &mut tx).await?;
    let requester = sqlx::query_scalar!(
        "SELECT r.person_id FROM people_leave_request r
         JOIN person me ON me.id = $1 AND me.company_id = r.company_id
         WHERE r.id = $2 AND r.status = 'pending'",
        access.actor,
        request
    )
    .fetch_optional(&mut *tx)
    .await?
    .ok_or(ActionError::NotFound)?;
    if requester == access.actor || !access.covers(requester, &mut tx).await? {
        return Err(ActionError::NotFound);
    }
    let rows = sqlx::query!(
        r#"WITH grants AS (
             SELECT p.id, p.name,
               CASE WHEN EXISTS (
                   SELECT 1 FROM person_role pr JOIN role r ON r.id=pr.role_id
                   WHERE pr.person_id=p.id AND r.superadmin
               ) THEN 'all'
               WHEN EXISTS (
                   SELECT 1 FROM person_capability c WHERE c.person_id=p.id AND c.scope='off'
                   AND (c.capability='people.approve' OR c.capability='people.view')
               ) THEN 'off'
               ELSE COALESCE((
                   SELECT c.scope FROM person_capability c
                   WHERE c.person_id=p.id AND c.capability='people.approve'
                   ORDER BY CASE c.scope WHEN 'all' THEN 1 WHEN 'team' THEN 2 ELSE 3 END LIMIT 1
               ),'off') END AS scope
             FROM person p
             JOIN person me ON me.id = $1 AND me.company_id = p.company_id
             WHERE p.status = 'active' AND p.anonymized_at IS NULL AND p.email <> ''
               AND p.id <> $1 AND p.id <> $2)
           SELECT g.id, g.name AS "name!" FROM grants g
           WHERE g.scope = 'all'
              OR (g.scope = 'team' AND EXISTS (
                    SELECT 1 FROM active_team_member a JOIN active_team_member b USING (team_id)
                    WHERE a.person_id = g.id AND b.person_id = $2))
           ORDER BY g.name, g.id LIMIT $3"#,
        access.actor,
        requester,
        LIMIT
    )
    .fetch_all(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(rows.into_iter().map(|r| (r.id, r.name)).collect())
}
