//! Reads and the event counting both the dashboard and the digests use (decision 0046).
//!
//! Counts come from the core `event` table alone, so they work with whichever plugins are
//! switched on and never read another plugin's tables. The app's database role cannot read
//! `event.payload`, and nothing here asks for it.
use backbone_core::actions::{Access, ActionError, Ctx, Scope, Tx, authorize_read};
use serde::Serialize;
use uuid::Uuid;

/// The only event kinds counted, each with the label key shown for it. A kind without a
/// label is never shown, so adding a line to a digest is one line here and one label.
pub const KINDS: [(&str, &str); 9] = [
    ("task.created", "reports-kind-task-created"),
    ("task.completed", "reports-kind-task-completed"),
    ("lead.created", "reports-kind-lead-created"),
    ("lead.stage_changed", "reports-kind-lead-stage-changed"),
    ("lead.contacted", "reports-kind-lead-contacted"),
    ("invoice.issued", "reports-kind-invoice-issued"),
    ("payment.received", "reports-kind-payment-received"),
    ("leave.requested", "reports-kind-leave-requested"),
    ("employee.joined", "reports-kind-employee-joined"),
];

/// The label key for a counted kind, or `None` for a kind that is not shown.
pub fn kind_label(kind: &str) -> Option<&'static str> {
    KINDS.iter().find(|(k, _)| *k == kind).map(|(_, l)| *l)
}

pub fn scope_name(scope: Scope) -> &'static str {
    match scope {
        Scope::Own => "own",
        Scope::Team => "team",
        Scope::All => "all",
    }
}

#[derive(Serialize, Debug, Clone, PartialEq, Eq)]
pub struct Count {
    pub kind: &'static str,
    pub total: i64,
}

/// Events of every listed kind created in the local days `from..=to` (`YYYY-MM-DD`, the
/// company's timezone) by the people `scope` lets `person` see, one entry per kind in
/// [`KINDS`] order, zero when nothing happened. The company is always the person's own.
pub(crate) async fn count_events(
    tx: &mut Tx<'_>,
    company: Uuid,
    person: Uuid,
    scope: Scope,
    from: &str,
    to: &str,
) -> Result<Vec<Count>, ActionError> {
    let kinds: Vec<String> = KINDS.iter().map(|(k, _)| (*k).to_owned()).collect();
    let rows = sqlx::query!(
        r#"SELECT e.kind AS "kind!", count(*) AS "total!"
           FROM event e
           JOIN person p ON p.id = e.created_by AND p.company_id = $1
           JOIN company c ON c.id = $1
           WHERE e.kind = ANY($2)
             AND e.created_at >= ($4::text::date)::timestamp AT TIME ZONE c.timezone
             AND e.created_at < (($5::text::date + 1)::timestamp AT TIME ZONE c.timezone)
             AND ($3 = 'all' OR e.created_by = $6
                  OR ($3 = 'team' AND e.created_by IN (
                      SELECT b.person_id FROM active_team_member a
                      JOIN active_team_member b USING (team_id)
                      WHERE a.person_id = $6)))
           GROUP BY e.kind"#,
        company,
        &kinds,
        scope_name(scope),
        from,
        to,
        person
    )
    .fetch_all(&mut **tx)
    .await?;
    Ok(KINDS
        .iter()
        .map(|(kind, _)| Count {
            kind,
            total: rows.iter().find(|r| r.kind == *kind).map_or(0, |r| r.total),
        })
        .collect())
}

/// Today, the first day of this week and the first day of this month in the company's
/// timezone, as `YYYY-MM-DD`.
pub(crate) struct LocalDays {
    pub today: String,
    pub week_from: String,
    pub month_from: String,
}

pub(crate) async fn local_days(tx: &mut Tx<'_>, company: Uuid) -> Result<LocalDays, ActionError> {
    let row = sqlx::query!(
        r#"SELECT to_char(d.today, 'YYYY-MM-DD') AS "today!",
                  to_char(d.today - ((extract(isodow FROM d.today)::int - c.week_start + 7) % 7),
                          'YYYY-MM-DD') AS "week_from!",
                  to_char(date_trunc('month', d.today), 'YYYY-MM-DD') AS "month_from!"
           FROM company c
           CROSS JOIN LATERAL (SELECT (now() AT TIME ZONE c.timezone)::date AS today) d
           WHERE c.id = $1"#,
        company
    )
    .fetch_optional(&mut **tx)
    .await?
    .ok_or(ActionError::Denied)?;
    Ok(LocalDays {
        today: row.today,
        week_from: row.week_from,
        month_from: row.month_from,
    })
}

/// The caller's numbers for today, this week and this month. `scope` says whose events
/// were counted: `own`, `team` or `all`.
#[derive(Serialize, Debug, Clone, PartialEq, Eq)]
pub struct Dashboard {
    pub scope: &'static str,
    pub today: Vec<Count>,
    pub week: Vec<Count>,
    pub month: Vec<Count>,
}

/// `reports.dashboard`: the same numbers for every role; the caller's `reports.view` scope
/// decides whose events are in them.
pub async fn dashboard(ctx: &Ctx<'_>) -> Result<Dashboard, ActionError> {
    let mut tx = ctx.pool.begin().await?;
    let access = authorize_read(ctx, "reports", "reports.view", &mut tx).await?;
    let out = dashboard_for(&access, &mut tx).await?;
    tx.commit().await?;
    Ok(out)
}

async fn dashboard_for(access: &Access, tx: &mut Tx<'_>) -> Result<Dashboard, ActionError> {
    let company = access.company_id(tx).await?;
    let days = local_days(tx, company).await?;
    let widest_from = if days.week_from < days.month_from {
        &days.week_from
    } else {
        &days.month_from
    };
    let kinds: Vec<String> = KINDS.iter().map(|(k, _)| (*k).to_owned()).collect();
    let rows: Vec<(String, i64, i64, i64)> = sqlx::query_as(
        "SELECT e.kind,
                count(*) FILTER (
                    WHERE e.created_at >= ($4::text::date)::timestamp AT TIME ZONE c.timezone
                      AND e.created_at < (($4::text::date + 1)::timestamp AT TIME ZONE c.timezone)
                ),
                count(*) FILTER (
                    WHERE e.created_at >= ($5::text::date)::timestamp AT TIME ZONE c.timezone
                      AND e.created_at < (($4::text::date + 1)::timestamp AT TIME ZONE c.timezone)
                ),
                count(*) FILTER (
                    WHERE e.created_at >= ($6::text::date)::timestamp AT TIME ZONE c.timezone
                      AND e.created_at < (($4::text::date + 1)::timestamp AT TIME ZONE c.timezone)
                )
         FROM event e
         JOIN person p ON p.id = e.created_by AND p.company_id = $1
         JOIN company c ON c.id = $1
         WHERE e.kind = ANY($2)
           AND e.created_at >= ($7::text::date)::timestamp AT TIME ZONE c.timezone
           AND e.created_at < (($4::text::date + 1)::timestamp AT TIME ZONE c.timezone)
           AND ($3 = 'all' OR e.created_by = $8
                OR ($3 = 'team' AND e.created_by IN (
                    SELECT b.person_id FROM active_team_member a
                    JOIN active_team_member b USING (team_id)
                    WHERE a.person_id = $8)))
         GROUP BY e.kind",
    )
    .bind(company)
    .bind(&kinds)
    .bind(scope_name(access.scope))
    .bind(&days.today)
    .bind(&days.week_from)
    .bind(&days.month_from)
    .bind(widest_from)
    .bind(access.actor)
    .fetch_all(&mut **tx)
    .await?;
    let collect = |pick: fn(&(String, i64, i64, i64)) -> i64| {
        KINDS
            .iter()
            .map(|(kind, _)| Count {
                kind,
                total: rows.iter().find(|r| r.0 == *kind).map_or(0, pick),
            })
            .collect()
    };
    Ok(Dashboard {
        scope: scope_name(access.scope),
        today: collect(|r| r.1),
        week: collect(|r| r.2),
        month: collect(|r| r.3),
    })
}

#[derive(Serialize, Debug, Clone, PartialEq, Eq)]
pub struct ScheduleRow {
    pub id: Uuid,
    pub frequency: String,
    pub channel: String,
    /// `HH:MM`, company-local.
    pub send_at: String,
    pub enabled: bool,
}

/// The caller's own digest schedules.
pub async fn my_schedules(ctx: &Ctx<'_>) -> Result<Vec<ScheduleRow>, ActionError> {
    let mut tx = ctx.pool.begin().await?;
    let access = authorize_read(ctx, "reports", "reports.view", &mut tx).await?;
    let rows = sqlx::query!(
        r#"SELECT id, frequency, channel, to_char(send_at, 'HH24:MI') AS "send_at!", enabled
           FROM reports_digest_schedule WHERE person_id = $1
           ORDER BY frequency, channel"#,
        access.actor
    )
    .fetch_all(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(rows
        .into_iter()
        .map(|r| ScheduleRow {
            id: r.id,
            frequency: r.frequency,
            channel: r.channel,
            send_at: r.send_at,
            enabled: r.enabled,
        })
        .collect())
}
