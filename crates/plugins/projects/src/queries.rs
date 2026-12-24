//! Reads. Every query resolves the caller's scope first and filters in SQL.
use crate::actions::board::Column;
use backbone_core::actions::deliveries::{
    ConsumerLease, LeasedEventReference, authorize_consumer_read,
};
use backbone_core::actions::{Access, ActionError, Ctx, Scope, Tx, Validate, authorize_read};
use backbone_core::dates;
use serde::{Deserialize, Serialize};
use sqlx::PgPool;
use uuid::Uuid;

const LIMIT: i64 = 200;

/// Default number of task references returned per reconciliation page.
pub const DEFAULT_TASK_REFERENCE_LIMIT: usize = 100;

/// Maximum number of task references allowed in a single reconciliation page.
pub const MAX_TASK_REFERENCE_LIMIT: usize = 200;

/// Maximum number of task IDs accepted in a single visibility recheck.
pub const MAX_VISIBLE_TASK_IDS: usize = MAX_TASK_REFERENCE_LIMIT;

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
    /// Only these tasks, and only those the caller may already see: an id they cannot see
    /// is simply absent. At most 200 are used.
    #[serde(default)]
    pub ids: Option<Vec<Uuid>>,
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

/// Projects the caller works on, by name, for a destination picker. Needs `projects.edit`.
pub async fn my_projects(ctx: &Ctx<'_>) -> Result<Vec<(Uuid, String)>, ActionError> {
    let mut tx = ctx.pool.begin().await?;
    let access = authorize_read(ctx, "projects", "projects.edit", &mut tx).await?;
    let rows = sqlx::query!(
        "SELECT p.id, p.name FROM projects_project p
         JOIN projects_member m ON m.project_id = p.id AND m.person_id = $1
         JOIN person me ON me.id = $1 AND me.company_id = p.company_id
         ORDER BY p.name, p.id LIMIT 200",
        access.actor
    )
    .fetch_all(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(rows.into_iter().map(|r| (r.id, r.name)).collect())
}

#[derive(Serialize, Debug, Clone, PartialEq, Eq)]
pub struct TaskFile {
    pub attachment: Uuid,
    pub name: String,
    pub size_bytes: i64,
}

#[derive(Serialize, Debug, Clone, PartialEq, Eq)]
pub struct ChecklistRow {
    pub id: Uuid,
    pub title: String,
    pub done: bool,
}

#[derive(Serialize, Debug, Clone, PartialEq, Eq)]
pub struct CommentRow {
    pub author: String,
    pub body: String,
    /// `YYYY-MM-DD`
    pub on: String,
}

#[derive(Serialize, Debug, Clone, PartialEq, Eq)]
pub struct TimeRow {
    pub person: String,
    pub worked_on: String,
    pub minutes: i32,
}

#[derive(Serialize, Debug, Clone, PartialEq, Eq)]
pub struct TaskDetail {
    pub id: Uuid,
    pub title: String,
    pub due_on: String,
    pub status: String,
    pub project: Uuid,
    pub assignee: Uuid,
    pub assignee_name: String,
    /// Today's date in the company's timezone, `YYYY-MM-DD`.
    pub today: String,
    /// Readable attachments only: reserved, quarantined, failed and unlinked ones are not shown.
    pub files: Vec<TaskFile>,
    pub checklist: Vec<ChecklistRow>,
    /// Oldest first, at most 100.
    pub comments: Vec<CommentRow>,
    /// Newest first, at most 100.
    pub time: Vec<TimeRow>,
}

/// One task and its readable files, for a caller who is a current member of its project.
/// Anything else, including a task in another company, is `NotFound`.
pub async fn task_detail(ctx: &Ctx<'_>, task: Uuid) -> Result<TaskDetail, ActionError> {
    let mut tx = ctx.pool.begin().await?;
    let access = authorize_read(ctx, "projects", "projects.view", &mut tx).await?;
    crate::attachments::check_task(&access, task, &mut tx).await?;
    let row = sqlx::query!(
        r#"SELECT t.title, t.due_on::text AS "due_on!", t.status, t.project_id, t.assignee_id,
                  a.name AS assignee_name,
                  (now() AT TIME ZONE c.timezone)::date::text AS "today!"
           FROM projects_task t
           JOIN projects_project p ON p.id = t.project_id
           JOIN company c ON c.id = p.company_id
           JOIN person a ON a.id = t.assignee_id
           WHERE t.id=$1"#,
        task
    )
    .fetch_one(&mut *tx)
    .await?;
    let files = sqlx::query!(
        "SELECT a.id, a.name, f.size_bytes FROM projects_attachment a
         JOIN file_object f ON f.id = a.file_id
         WHERE a.task_id=$1 AND a.unlinked_at IS NULL AND f.state='ready'
         ORDER BY a.created_at, a.id LIMIT 100",
        task
    )
    .fetch_all(&mut *tx)
    .await?
    .into_iter()
    .map(|r| TaskFile {
        attachment: r.id,
        name: r.name,
        size_bytes: r.size_bytes,
    })
    .collect();
    let checklist = sqlx::query!(
        r#"SELECT id, title, (done_at IS NOT NULL) AS "done!" FROM projects_checklist_item
           WHERE task_id=$1 ORDER BY created_at, id LIMIT 100"#,
        task
    )
    .fetch_all(&mut *tx)
    .await?
    .into_iter()
    .map(|r| ChecklistRow {
        id: r.id,
        title: r.title,
        done: r.done,
    })
    .collect();
    let comments = sqlx::query!(
        r#"SELECT p.name AS author, c.body, c.created_at::date::text AS "on!"
           FROM projects_comment c JOIN person p ON p.id = c.created_by
           WHERE c.task_id=$1 ORDER BY c.created_at, c.id LIMIT 100"#,
        task
    )
    .fetch_all(&mut *tx)
    .await?
    .into_iter()
    .map(|r| CommentRow {
        author: r.author,
        body: r.body,
        on: r.on,
    })
    .collect();
    let time = sqlx::query!(
        r#"SELECT p.name AS person, l.worked_on::text AS "worked_on!", l.minutes
           FROM projects_time_log l JOIN person p ON p.id = l.person_id
           WHERE l.task_id=$1 ORDER BY l.worked_on DESC, l.created_at DESC, l.id LIMIT 100"#,
        task
    )
    .fetch_all(&mut *tx)
    .await?
    .into_iter()
    .map(|r| TimeRow {
        person: r.person,
        worked_on: r.worked_on,
        minutes: r.minutes,
    })
    .collect();
    tx.commit().await?;
    Ok(TaskDetail {
        id: task,
        title: row.title,
        due_on: row.due_on,
        status: row.status,
        project: row.project_id,
        assignee: row.assignee_id,
        assignee_name: row.assignee_name,
        today: row.today,
        files,
        checklist,
        comments,
        time,
    })
}

#[derive(Serialize, Debug, Clone, PartialEq, Eq)]
pub struct ProjectDetail {
    pub id: Uuid,
    pub name: String,
    pub owner: Uuid,
    pub starts_on: Option<String>,
    pub ends_on: Option<String>,
    /// Members besides the owner.
    pub members: Vec<Uuid>,
}

/// One project the caller works on, with its members. Anything else, including a project in
/// another company or one the caller is not part of, is `NotFound`.
pub async fn project_detail(ctx: &Ctx<'_>, id: Uuid) -> Result<ProjectDetail, ActionError> {
    let mut tx = ctx.pool.begin().await?;
    let access = authorize_read(ctx, "projects", "projects.view", &mut tx).await?;
    let row = sqlx::query!(
        "SELECT p.name, p.owner_id, p.starts_on::text AS starts_on, p.ends_on::text AS ends_on
         FROM projects_project p
         JOIN person me ON me.id = $2 AND me.company_id = p.company_id
         WHERE p.id = $1
           AND EXISTS (SELECT 1 FROM projects_member m WHERE m.project_id = p.id AND m.person_id = $2)",
        id,
        access.actor
    )
    .fetch_optional(&mut *tx)
    .await?
    .ok_or(ActionError::NotFound)?;
    let members = sqlx::query_scalar!(
        "SELECT person_id FROM projects_member WHERE project_id = $1 AND person_id <> $2
         ORDER BY person_id",
        id,
        row.owner_id
    )
    .fetch_all(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(ProjectDetail {
        id,
        name: row.name,
        owner: row.owner_id,
        starts_on: row.starts_on,
        ends_on: row.ends_on,
        members,
    })
}

/// Active teammates, plus existing members of a project the caller belongs to.
pub async fn company_people(
    ctx: &Ctx<'_>,
    project: Option<Uuid>,
) -> Result<Vec<(Uuid, String)>, ActionError> {
    let mut tx = ctx.pool.begin().await?;
    let access = authorize_read(ctx, "projects", "projects.edit", &mut tx).await?;
    let rows = sqlx::query!(
        "SELECT p.id, p.name FROM person p
         JOIN person me ON me.id = $1 AND me.company_id = p.company_id
         WHERE p.status = 'active' AND p.anonymized_at IS NULL
         AND (EXISTS (SELECT FROM active_team_member a JOIN active_team_member b USING(team_id)
             WHERE a.person_id=$1 AND b.person_id=p.id)
          OR EXISTS (SELECT FROM projects_member a JOIN projects_member b USING(project_id)
             JOIN projects_project pr ON pr.id=a.project_id
             WHERE a.person_id=$1 AND b.person_id=p.id AND pr.id=$2 AND pr.company_id=me.company_id))
         ORDER BY p.name,p.id LIMIT 500", access.actor, project
    ).fetch_all(&mut *tx).await?;
    tx.commit().await?;
    Ok(rows.into_iter().map(|row| (row.id, row.name)).collect())
}

/// The people on a project, owner included, for choosing a task's assignee. The caller must be
/// part of the project.
pub async fn project_people(
    ctx: &Ctx<'_>,
    project: Uuid,
) -> Result<Vec<(Uuid, String)>, ActionError> {
    let mut tx = ctx.pool.begin().await?;
    let access = authorize_read(ctx, "projects", "projects.edit", &mut tx).await?;
    let rows = sqlx::query!(
        "SELECT x.id, x.name FROM projects_member m
         JOIN person x ON x.id = m.person_id AND x.status = 'active' AND x.anonymized_at IS NULL
         JOIN projects_project p ON p.id = m.project_id
         JOIN person me ON me.id = $2 AND me.company_id = p.company_id
         WHERE m.project_id = $1
           AND EXISTS (SELECT 1 FROM projects_member s WHERE s.project_id = $1 AND s.person_id = $2)
         ORDER BY x.name, x.id LIMIT 500",
        project,
        access.actor
    )
    .fetch_all(&mut *tx)
    .await?;
    tx.commit().await?;
    if rows.is_empty() {
        return Err(ActionError::NotFound);
    }
    Ok(rows.into_iter().map(|r| (r.id, r.name)).collect())
}

fn scope_name(scope: Scope) -> &'static str {
    match scope {
        Scope::Own => "own",
        Scope::Team => "team",
        Scope::All => "all",
    }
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
    let scope = scope_name(access.scope);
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
             AND ($10::uuid[] IS NULL OR t.id = ANY($10))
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
        filter.due_to,
        filter.ids.as_deref().map(|ids| &ids[..ids.len().min(200)])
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

/// Keyset-paginated query for current Projects task references (ADR 0031).
#[derive(Deserialize, Debug, Clone, Copy, Default, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct TaskReferenceQuery {
    /// Exclusive task ID cursor: returns tasks with `id > after` in ascending ID order.
    pub after: Option<Uuid>,
    /// Maximum entries to return (`1..=MAX_TASK_REFERENCE_LIMIT`), defaulting to
    /// [`DEFAULT_TASK_REFERENCE_LIMIT`].
    pub limit: Option<usize>,
}

impl Validate for TaskReferenceQuery {
    fn validate(&self) -> Result<(), ActionError> {
        if let Some(after) = self.after {
            after.validate()?;
        }
        if let Some(limit) = self.limit
            && (limit == 0 || limit > MAX_TASK_REFERENCE_LIMIT)
        {
            return Err(ActionError::Invalid);
        }
        Ok(())
    }
}

/// Reference-only snapshot of a current task row for legacy reconciliation (ADR 0031).
///
/// Contains no titles or names.
#[derive(Serialize, Debug, Clone, PartialEq, Eq)]
pub struct TaskReference {
    pub id: Uuid,
    pub company_id: Uuid,
    pub revision: i64,
    pub assignee: Uuid,
    /// `YYYY-MM-DD`
    pub due_on: String,
    pub status: Column,
}

/// One bounded page of current task references and the cursor for the next page.
#[derive(Serialize, Debug, Clone, PartialEq, Eq)]
pub struct TaskReferencePage {
    pub items: Vec<TaskReference>,
    pub next_after: Option<Uuid>,
}

fn parse_status(status: &str) -> Result<Column, ActionError> {
    match status {
        "todo" => Ok(Column::Todo),
        "doing" => Ok(Column::Doing),
        "done" => Ok(Column::Done),
        _ => Err(ActionError::Storage),
    }
}

fn build_task_reference(
    id: Uuid,
    company_id: Uuid,
    revision: i64,
    assignee: Uuid,
    due_on: String,
    status: &str,
) -> Result<TaskReference, ActionError> {
    Ok(TaskReference {
        id,
        company_id,
        revision,
        assignee,
        due_on,
        status: parse_status(status)?,
    })
}

/// Page current task references for the caller's company, ordered by `task.id ASC`.
///
/// Requires a live session with `projects.view` and `all` scope, binds the company from
/// the caller's active non-erased record, and re-checks plugin state, scope, and cursor
/// visibility on every page. Includes completed tasks and never returns titles or names.
pub async fn task_references(
    ctx: &Ctx<'_>,
    query: TaskReferenceQuery,
) -> Result<TaskReferencePage, ActionError> {
    query.validate()?;
    let limit = query.limit.unwrap_or(DEFAULT_TASK_REFERENCE_LIMIT);
    let fetch_limit = i64::try_from(limit + 1).map_err(|_| ActionError::Invalid)?;

    let mut tx = ctx.pool.begin().await?;
    let access = authorize_read(ctx, "projects", "projects.view", &mut tx).await?;
    if access.scope != Scope::All {
        return Err(ActionError::Denied);
    }
    let company_id = access.company_id(&mut tx).await?;

    if let Some(cursor_id) = query.after {
        let visible_anchor = sqlx::query_scalar!(
            r#"SELECT 1 AS "present!"
               FROM projects_task t
               JOIN projects_project p ON p.id = t.project_id
               WHERE t.id = $1 AND p.company_id = $2"#,
            cursor_id,
            company_id
        )
        .fetch_optional(&mut *tx)
        .await?;
        if visible_anchor.is_none() {
            return Err(ActionError::NotFound);
        }
    }

    let rows = sqlx::query!(
        r#"SELECT t.id, p.company_id, t.revision, t.assignee_id, t.due_on::text AS "due_on!", t.status
           FROM projects_task t
           JOIN projects_project p ON p.id = t.project_id
           WHERE p.company_id = $1
             AND ($2::uuid IS NULL OR t.id > $2::uuid)
           ORDER BY t.id ASC
           LIMIT $3"#,
        company_id,
        query.after,
        fetch_limit
    )
    .fetch_all(&mut *tx)
    .await?;
    tx.commit().await?;

    let has_more = rows.len() > limit;
    let items: Vec<TaskReference> = rows
        .into_iter()
        .take(limit)
        .map(|row| {
            build_task_reference(
                row.id,
                row.company_id,
                row.revision,
                row.assignee_id,
                row.due_on,
                &row.status,
            )
        })
        .collect::<Result<Vec<_>, ActionError>>()?;
    let next_after = if has_more {
        items.last().map(|item| item.id)
    } else {
        None
    };

    Ok(TaskReferencePage { items, next_after })
}

/// Bounded visibility-recheck query for projected task IDs (ADR 0031).
#[derive(Deserialize, Debug, Clone, Default, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct VisibleTaskReferenceQuery {
    /// Non-nil task IDs to check against the caller's live scope (`0..=MAX_VISIBLE_TASK_IDS`).
    pub task_ids: Vec<Uuid>,
}

impl Validate for VisibleTaskReferenceQuery {
    fn validate(&self) -> Result<(), ActionError> {
        if self.task_ids.len() > MAX_VISIBLE_TASK_IDS || self.task_ids.iter().any(Uuid::is_nil) {
            return Err(ActionError::Invalid);
        }
        Ok(())
    }
}

/// Recheck visibility for a bounded set of task IDs under the caller's live session.
///
/// Enforces plugin state, active non-erased company binding, and `projects.view`
/// (`own`, `team`, or `all`) in SQL using [`list_tasks`] semantics. Silently omits
/// missing, cross-company, and out-of-scope tasks without exposing an existence oracle,
/// includes `done` tasks, and never returns titles or names.
pub async fn visible_task_references(
    ctx: &Ctx<'_>,
    query: VisibleTaskReferenceQuery,
) -> Result<Vec<TaskReference>, ActionError> {
    query.validate()?;

    let mut tx = ctx.pool.begin().await?;
    let access = authorize_read(ctx, "projects", "projects.view", &mut tx).await?;
    let company_id = access.company_id(&mut tx).await?;
    if query.task_ids.is_empty() {
        tx.commit().await?;
        return Ok(Vec::new());
    }

    let scope = scope_name(access.scope);
    let rows = sqlx::query!(
        r#"SELECT t.id, p.company_id, t.revision, t.assignee_id, t.due_on::text AS "due_on!", t.status
           FROM projects_task t
           JOIN projects_project p ON p.id = t.project_id
           WHERE p.company_id = $2
             AND t.id = ANY($4::uuid[])
             AND ($3 = 'all'
               OR EXISTS (
                   SELECT 1
                   FROM projects_member m
                   WHERE m.project_id = t.project_id AND m.person_id = $1
               )
               OR ($3 = 'team' AND EXISTS (
                   SELECT 1
                   FROM active_team_member a
                   JOIN active_team_member b USING (team_id)
                   WHERE a.person_id = $1 AND b.person_id IN (p.owner_id, t.assignee_id)
               )))
           ORDER BY t.id ASC"#,
        access.actor,
        company_id,
        scope,
        &query.task_ids
    )
    .fetch_all(&mut *tx)
    .await?;
    tx.commit().await?;

    rows.into_iter()
        .map(|row| {
            build_task_reference(
                row.id,
                row.company_id,
                row.revision,
                row.assignee_id,
                row.due_on,
                &row.status,
            )
        })
        .collect()
}

const MY_WORK_SUBSCRIBER: &str = "my_work";

fn is_supported_leased_task_event(kind: &str) -> bool {
    matches!(kind, "task.created" | "task.updated" | "task.moved")
}

async fn fetch_leased_task_reference(
    event: &LeasedEventReference,
    tx: &mut Tx<'_>,
) -> Result<Option<TaskReference>, ActionError> {
    if event.company_id.is_nil() || event.subject.is_nil() {
        return Err(ActionError::Invalid);
    }
    let row = sqlx::query!(
        r#"SELECT t.id, p.company_id, t.revision, t.assignee_id, t.due_on::text AS "due_on!", t.status
           FROM projects_task t
           JOIN projects_project p ON p.id = t.project_id
           WHERE t.id = $1 AND p.company_id = $2"#,
        event.subject,
        event.company_id
    )
    .fetch_optional(&mut **tx)
    .await?;
    row.map(|r| {
        build_task_reference(
            r.id,
            r.company_id,
            r.revision,
            r.assignee_id,
            r.due_on,
            &r.status,
        )
    })
    .transpose()
}

/// Resolve the current bounded [`TaskReference`] for a verified Projects task event lease
/// (ADR 0031, ADR 0032).
///
/// Verifies `lease` via [`authorize_consumer_read`] with `projects` in the same database
/// transaction, accepts only the registered `my_work` subscriber for `task.created`,
/// `task.updated`, and `task.moved`, never accepts a caller-supplied task ID or company, and
/// returns the current task reference (or `None` if removed) solely from the verified stored
/// event subject and company without titles or names.
pub async fn leased_task_reference(
    pool: &PgPool,
    lease: &ConsumerLease,
) -> Result<Option<TaskReference>, ActionError> {
    let mut tx = pool.begin().await?;
    let event = authorize_consumer_read(lease, crate::ID, &mut tx).await?;
    if lease.subscriber() != MY_WORK_SUBSCRIBER
        || lease.plugin() != MY_WORK_SUBSCRIBER
        || !is_supported_leased_task_event(&event.kind)
    {
        return Err(ActionError::Denied);
    }
    let task = fetch_leased_task_reference(&event, &mut tx).await?;
    tx.commit().await?;
    Ok(task)
}

#[cfg(test)]
mod tests;
