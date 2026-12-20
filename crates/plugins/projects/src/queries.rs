//! Reads. Every query resolves the caller's scope first and filters in SQL.
use crate::actions::board::Column;
use backbone_core::actions::{Access, ActionError, Ctx, Scope, Tx, authorize_read};
use backbone_core::dates;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

const LIMIT: i64 = 200;

#[derive(Deserialize, Debug, Clone, Default)]
#[serde(deny_unknown_fields)]
pub struct TaskFilter {
    pub project: Option<Uuid>,
    pub assignee: Option<Uuid>,
    pub status: Option<Column>,
    /// Only tasks due before today in the company's timezone and not done.
    #[serde(default)]
    pub overdue: bool,
    /// `YYYY-MM-DD`, first due day to include.
    pub due_from: Option<String>,
    /// `YYYY-MM-DD`, last due day to include.
    pub due_to: Option<String>,
}

#[derive(Serialize, Debug, Clone, PartialEq, Eq)]
pub struct TaskRow {
    pub id: Uuid,
    pub project: Uuid,
    pub title: String,
    pub assignee: Uuid,
    /// `YYYY-MM-DD`
    pub due_on: String,
    pub status: String,
    pub overdue: bool,
}

fn status_name(column: Column) -> &'static str {
    match column {
        Column::Todo => "todo",
        Column::Doing => "doing",
        Column::Done => "done",
    }
}

/// Tasks the caller may see, earliest due first, at most 200.
///
/// `own` sees tasks on projects they belong to. `team` adds tasks on projects owned by,
/// or assigned to, someone who shares a team with them. `all` sees every task.
pub async fn list_tasks(ctx: &Ctx<'_>, filter: TaskFilter) -> Result<Vec<TaskRow>, ActionError> {
    let mut tx = ctx.pool.begin().await?;
    let access = authorize_read(ctx, "projects", "projects.view", &mut tx).await?;
    let rows = fetch(&access, &mut tx, filter, LIMIT).await?;
    tx.commit().await?;
    Ok(rows)
}

/// Runs inside the caller's authorising transaction, so every read sees one snapshot.
async fn fetch(
    access: &Access,
    tx: &mut Tx<'_>,
    filter: TaskFilter,
    limit: i64,
) -> Result<Vec<TaskRow>, ActionError> {
    for day in [&filter.due_from, &filter.due_to].into_iter().flatten() {
        dates::parse(day).ok_or(ActionError::Invalid)?;
    }
    let scope = match access.scope {
        Scope::Own => "own",
        Scope::Team => "team",
        Scope::All => "all",
    };
    let rows = sqlx::query!(
        r#"SELECT t.id, t.project_id, t.title, t.assignee_id, t.due_on::text AS "due_on!", t.status,
                  (t.status <> 'done' AND t.due_on < (now() AT TIME ZONE c.timezone)::date) AS "overdue!"
           FROM projects_task t
           JOIN person me ON me.id = $1
           JOIN company c ON c.id = me.company_id
           JOIN projects_project p ON p.id = t.project_id AND p.company_id = c.id
           WHERE ($2::uuid IS NULL OR t.project_id = $2)
             AND ($3::uuid IS NULL OR t.assignee_id = $3)
             AND ($4::text IS NULL OR t.status = $4)
             AND (NOT $5 OR (t.status <> 'done' AND t.due_on < (now() AT TIME ZONE c.timezone)::date))
             AND ($8::text IS NULL OR t.due_on >= $8::text::date)
             AND ($9::text IS NULL OR t.due_on <= $9::text::date)
             AND ($6 = 'all'
               OR EXISTS (SELECT 1 FROM projects_member m WHERE m.project_id = t.project_id AND m.person_id = $1)
               OR ($6 = 'team' AND EXISTS (
                    SELECT 1 FROM active_team_member a JOIN active_team_member b USING (team_id)
                    WHERE a.person_id = $1 AND b.person_id IN (p.owner_id, t.assignee_id))))
           ORDER BY t.due_on, t.id
           LIMIT $7"#,
        access.actor,
        filter.project,
        filter.assignee,
        filter.status.map(status_name),
        filter.overdue,
        scope,
        limit,
        filter.due_from,
        filter.due_to
    )
    .fetch_all(&mut **tx)
    .await?;
    Ok(rows
        .into_iter()
        .map(|r| TaskRow {
            id: r.id,
            project: r.project_id,
            title: r.title,
            assignee: r.assignee_id,
            due_on: r.due_on,
            status: r.status,
            overdue: r.overdue,
        })
        .collect())
}

#[derive(Serialize, Debug, Clone, PartialEq, Eq)]
pub struct CalendarDay {
    /// `YYYY-MM-DD`
    pub date: String,
    pub tasks: Vec<TaskRow>,
}

#[derive(Serialize, Debug, Clone, PartialEq, Eq)]
pub struct Calendar {
    /// Today's date in the company's timezone, so the screen can mark it.
    pub today: String,
    /// Only days that have tasks, earliest first.
    pub days: Vec<CalendarDay>,
}

/// The caller's tasks due in one month (`YYYY-MM`), grouped by due day. Days and "today"
/// follow the company's timezone, not the browser's or the server's.
pub async fn calendar(ctx: &Ctx<'_>, month: &str) -> Result<Calendar, ActionError> {
    let mut tx = ctx.pool.begin().await?;
    let access = authorize_read(ctx, "projects", "projects.view", &mut tx).await?;
    // The caller's own company decides "today", even in a month with no tasks.
    let today = sqlx::query_scalar!(
        r#"SELECT (now() AT TIME ZONE c.timezone)::date::text AS "today!"
           FROM person me JOIN company c ON c.id = me.company_id WHERE me.id = $1"#,
        access.actor
    )
    .fetch_one(&mut *tx)
    .await?;
    // An empty month means the company's current one.
    let month = if month.is_empty() { &today[..7] } else { month };
    let first = format!("{month}-01");
    let (year, number, _) = dates::parse(&first).ok_or(ActionError::Invalid)?;
    let last_day = (28..=31)
        .rev()
        .find(|d| dates::parse(&format!("{year:04}-{number:02}-{d}")).is_some())
        .ok_or(ActionError::Invalid)?;
    let filter = TaskFilter {
        due_from: Some(first),
        due_to: Some(format!("{year:04}-{number:02}-{last_day}")),
        ..Default::default()
    };
    let tasks = fetch(&access, &mut tx, filter, 2000).await?;
    tx.commit().await?;
    let mut days: Vec<CalendarDay> = Vec::new();
    for task in tasks {
        match days.last_mut() {
            Some(day) if day.date == task.due_on => day.tasks.push(task),
            _ => days.push(CalendarDay {
                date: task.due_on.clone(),
                tasks: vec![task],
            }),
        }
    }
    Ok(Calendar { today, days })
}

#[cfg(test)]
mod tests;
