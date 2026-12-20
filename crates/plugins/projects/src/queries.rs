//! Reads. Every query resolves the caller's scope first and filters in SQL.
use crate::actions::board::Column;
use backbone_core::actions::{ActionError, Ctx, Scope, authorize_read};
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
        LIMIT
    )
    .fetch_all(&mut *tx)
    .await?;
    tx.commit().await?;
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

#[cfg(test)]
mod tests;
