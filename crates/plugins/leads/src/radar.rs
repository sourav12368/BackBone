//! Radar: open leads going cold, so nothing waits unseen.
use backbone_core::actions::{ActionError, Ctx, Scope, authorize_read};
use serde::Serialize;
use uuid::Uuid;

/// A lead with no contact for this many days counts as cold.
pub const COLD_AFTER_DAYS: i32 = 14;
const LIMIT: i64 = 200;

#[derive(Serialize, Debug, Clone, PartialEq, Eq)]
pub struct RadarRow {
    pub lead: Uuid,
    pub owner: Uuid,
    pub name: String,
    /// `YYYY-MM-DD`
    pub next_follow_up_on: String,
    /// `YYYY-MM-DD`, the last contact, or the day the lead came in when there is none.
    pub last_touch_on: String,
    /// The follow-up date has passed.
    pub overdue: bool,
    /// No contact for [`COLD_AFTER_DAYS`] days.
    pub cold: bool,
}

/// Open leads the caller may see that are overdue or cold, longest-waiting follow-up first.
///
/// `own` sees leads they own, `team` adds leads owned by someone who shares a team with
/// them, `all` sees every lead of the company.
pub async fn radar(ctx: &Ctx<'_>) -> Result<Vec<RadarRow>, ActionError> {
    let mut tx = ctx.pool.begin().await?;
    let access = authorize_read(ctx, "leads", "leads.view", &mut tx).await?;
    let company = access.company_id(&mut tx).await?;
    let scope = match access.scope {
        Scope::Own => "own",
        Scope::Team => "team",
        Scope::All => "all",
    };
    let rows = sqlx::query!(
        r#"WITH today AS (
               SELECT (now() AT TIME ZONE timezone)::date AS d FROM company WHERE id=$2
           ), seen AS (
               SELECT l.id, l.owner_id, l.name, l.next_follow_up_on AS "next!",
                      GREATEST(COALESCE((SELECT max(c.happened_on) FROM leads_contact c
                                         WHERE c.lead_id=l.id), l.created_at::date),
                               l.created_at::date) AS last_touch
               FROM leads_lead l
               WHERE l.company_id=$2 AND l.status='open'
                 AND ($3='all' OR l.owner_id=$1
                      OR ($3='team' AND EXISTS (
                          SELECT 1 FROM active_team_member a JOIN active_team_member b USING (team_id)
                          WHERE a.person_id=$1 AND b.person_id=l.owner_id)))
           )
           SELECT s.id AS "lead!", s.owner_id AS "owner!", s.name AS "name!",
                  to_char(s."next!", 'YYYY-MM-DD') AS "next_follow_up_on!",
                  to_char(s.last_touch, 'YYYY-MM-DD') AS "last_touch_on!",
                  (s."next!" < t.d) AS "overdue!",
                  (s.last_touch <= t.d - $4::int) AS "cold!"
           FROM seen s, today t
           WHERE s."next!" < t.d OR s.last_touch <= t.d - $4::int
           ORDER BY s."next!", s.id
           LIMIT $5"#,
        access.actor,
        company,
        scope,
        COLD_AFTER_DAYS,
        LIMIT
    )
    .fetch_all(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(rows
        .into_iter()
        .map(|r| RadarRow {
            lead: r.lead,
            owner: r.owner,
            name: r.name,
            next_follow_up_on: r.next_follow_up_on,
            last_touch_on: r.last_touch_on,
            overdue: r.overdue,
            cold: r.cold,
        })
        .collect())
}

#[cfg(test)]
mod tests;
