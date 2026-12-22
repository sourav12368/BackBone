//! The caller's own lead follow-ups that are due, for My Work. Only leads the caller owns
//! are listed, whatever their scope, because this is their personal list; a lead that is
//! handed to someone else leaves the list at once.
use backbone_core::actions::{ActionError, Ctx, authorize_read};
use serde::Serialize;
use uuid::Uuid;

const LIMIT: i64 = 200;

#[derive(Serialize, Debug, Clone, PartialEq, Eq)]
pub struct FollowUp {
    pub lead: Uuid,
    pub name: String,
    /// `YYYY-MM-DD`
    pub due_on: String,
    pub overdue: bool,
}

/// Open leads the caller owns whose follow-up is due within `days` days from today in the
/// company's time zone (0 is today only), overdue ones first.
pub async fn due(ctx: &Ctx<'_>, days: i32) -> Result<Vec<FollowUp>, ActionError> {
    if !(0..=31).contains(&days) {
        return Err(ActionError::Invalid);
    }
    let mut tx = ctx.pool.begin().await?;
    let access = authorize_read(ctx, "leads", "leads.view", &mut tx).await?;
    let company = access.company_id(&mut tx).await?;
    let rows = sqlx::query!(
        r#"WITH today AS (
               SELECT (now() AT TIME ZONE timezone)::date AS d FROM company WHERE id=$2
           )
           SELECT l.id AS "lead!", l.name AS "name!",
                  to_char(l.next_follow_up_on, 'YYYY-MM-DD') AS "due_on!",
                  (l.next_follow_up_on < t.d) AS "overdue!"
           FROM leads_lead l, today t
           WHERE l.company_id=$2 AND l.owner_id=$1 AND l.status='open'
             AND l.next_follow_up_on <= t.d + $3::int
           ORDER BY l.next_follow_up_on, l.id
           LIMIT $4"#,
        access.actor,
        company,
        days,
        LIMIT
    )
    .fetch_all(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(rows
        .into_iter()
        .map(|r| FollowUp {
            lead: r.lead,
            name: r.name,
            due_on: r.due_on,
            overdue: r.overdue,
        })
        .collect())
}

#[cfg(test)]
mod tests;
