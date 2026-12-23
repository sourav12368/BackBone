//! Task actions: a dated task on a project, given to one of its members.
use super::*;
use backbone_core::actions::ActionEvent;

const TITLE_MAX: usize = 120;

#[derive(Deserialize, Debug, Clone)]
#[serde(deny_unknown_fields)]
pub struct TaskInput {
    /// `None` creates a task; `Some` edits that task.
    pub id: Option<Uuid>,
    /// A task never moves between projects.
    pub project: Uuid,
    pub title: String,
    /// Must be a member of the project.
    pub assignee: Uuid,
    /// `YYYY-MM-DD`
    pub due_on: String,
}

impl Validate for TaskInput {
    fn validate(&self) -> Result<(), ActionError> {
        let title = self.title.trim();
        if title.is_empty()
            || title.chars().count() > TITLE_MAX
            || title.chars().any(char::is_control)
        {
            return Err(ActionError::Invalid);
        }
        if dates::parse(&self.due_on).is_none() || self.project.is_nil() || self.assignee.is_nil() {
            return Err(ActionError::Invalid);
        }
        Ok(())
    }
}

pub(crate) async fn is_member(
    project: Uuid,
    person: Uuid,
    tx: &mut Tx<'_>,
) -> Result<bool, ActionError> {
    Ok(sqlx::query_scalar!(
        r#"SELECT EXISTS(SELECT 1 FROM projects_member
           WHERE project_id=$1 AND person_id=$2) AS "e!""#,
        project,
        person
    )
    .fetch_one(&mut **tx)
    .await?)
}

/// Who may work on a project's tasks: its members, and anyone whose scope covers its owner.
/// The project must belong to the caller's company; the company is returned for further lookups.
pub(crate) async fn require_worker(
    access: &Access,
    project: Uuid,
    tx: &mut Tx<'_>,
) -> Result<Uuid, ActionError> {
    let company = super::actor_company(access.actor, tx).await?;
    let owner = sqlx::query_scalar!(
        "SELECT owner_id FROM projects_project WHERE id=$1 AND company_id=$2 FOR SHARE",
        project,
        company
    )
    .fetch_optional(&mut **tx)
    .await?
    .ok_or(ActionError::NotFound)?;
    if is_member(project, access.actor, tx).await? || access.covers(owner, tx).await? {
        Ok(company)
    } else {
        Err(ActionError::Denied)
    }
}

/// The project a task belongs to, if it is in the given company. Shares the row lock.
pub(super) async fn task_project(
    task: Uuid,
    company: Uuid,
    tx: &mut Tx<'_>,
) -> Result<Uuid, ActionError> {
    sqlx::query_scalar!(
        "SELECT t.project_id FROM projects_task t
         JOIN projects_project p ON p.id = t.project_id
         WHERE t.id=$1 AND p.company_id=$2 FOR SHARE OF t",
        task,
        company
    )
    .fetch_optional(&mut **tx)
    .await?
    .ok_or(ActionError::NotFound)
}

pub struct TaskSave;

impl Action for TaskSave {
    const NAME: &'static str = "projects.task_save";
    const CAPABILITY: &'static str = "projects.edit";
    const AUTHORITY: AuthorityKind = AuthorityKind::Session;
    const CHANGES_ACCESS: bool = false;
    type Input = TaskInput;
    type Output = Uuid;

    async fn authorize(
        access: &Access,
        input: &TaskInput,
        tx: &mut Tx<'_>,
    ) -> Result<Scope, ActionError> {
        let company = require_worker(access, input.project, tx).await?;
        if let Some(id) = input.id {
            let project = sqlx::query_scalar!(
                "SELECT t.project_id FROM projects_task t
                 JOIN projects_project p ON p.id = t.project_id
                 WHERE t.id=$1 AND p.company_id=$2 FOR UPDATE OF t",
                id,
                company
            )
            .fetch_optional(&mut **tx)
            .await?
            .ok_or(ActionError::NotFound)?;
            if project != input.project {
                return Err(ActionError::Invalid);
            }
        }
        // A membership row outlives a person's deactivation, so check the person too.
        let active = sqlx::query_scalar!(
            r#"SELECT EXISTS(SELECT 1 FROM person
               WHERE id=$1 AND company_id=$2 AND status='active' AND anonymized_at IS NULL) AS "e!""#,
            input.assignee,
            company
        )
        .fetch_one(&mut **tx)
        .await?;
        if !active || !is_member(input.project, input.assignee, tx).await? {
            return Err(ActionError::Invalid);
        }
        if !access.covers(input.assignee, tx).await? {
            return Err(ActionError::Denied);
        }
        Ok(access.scope)
    }

    async fn execute(
        _: &Access,
        _: TaskInput,
        _: &mut Tx<'_>,
    ) -> Result<(Uuid, Vec<Event>), ActionError> {
        unreachable!("projects.task_save uses execute_events")
    }

    async fn execute_events(
        access: &Access,
        input: TaskInput,
        tx: &mut Tx<'_>,
    ) -> Result<(Uuid, Vec<ActionEvent>), ActionError> {
        let company = super::actor_company(access.actor, tx).await?;
        let id = input.id.unwrap_or_else(Uuid::now_v7);
        let title = input.title.trim();
        let revision = if input.id.is_some() {
            sqlx::query_scalar!(
                "UPDATE projects_task t
                 SET assignee_id=$1, title=$2, due_on=$3::text::date, revision=t.revision+1, updated_at=now()
                 FROM projects_project p
                 WHERE t.id=$4 AND t.project_id=p.id AND p.company_id=$5
                 RETURNING t.revision",
                input.assignee,
                title,
                input.due_on,
                id,
                company
            )
            .fetch_one(&mut **tx)
            .await?
        } else {
            sqlx::query_scalar!(
                "INSERT INTO projects_task (id, created_by, project_id, assignee_id, title, due_on)
                 VALUES ($1,$2,$3,$4,$5,$6::text::date)
                 RETURNING revision",
                id,
                access.actor,
                input.project,
                input.assignee,
                title,
                input.due_on
            )
            .fetch_one(&mut **tx)
            .await?
        };
        let kind = if input.id.is_some() {
            "task.updated"
        } else {
            "task.created"
        };
        Ok((id, vec![ActionEvent::task_v1(kind, id, company, revision)?]))
    }
}

#[cfg(test)]
mod tests;
