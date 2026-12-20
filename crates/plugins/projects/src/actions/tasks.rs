//! Task actions: a dated task on a project, given to one of its members.
use super::*;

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

async fn is_member(project: Uuid, person: Uuid, tx: &mut Tx<'_>) -> Result<bool, ActionError> {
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
pub(super) async fn require_worker(
    access: &Access,
    project: Uuid,
    tx: &mut Tx<'_>,
) -> Result<(), ActionError> {
    let company = super::actor_company(access.actor, tx).await?;
    let owner = sqlx::query_scalar!(
        "SELECT p.owner_id FROM projects_project p
         JOIN person o ON o.id = p.owner_id
         WHERE p.id=$1 AND o.company_id=$2 FOR SHARE OF p",
        project,
        company
    )
    .fetch_optional(&mut **tx)
    .await?
    .ok_or(ActionError::NotFound)?;
    if is_member(project, access.actor, tx).await? || access.covers(owner, tx).await? {
        Ok(())
    } else {
        Err(ActionError::Denied)
    }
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
        require_worker(access, input.project, tx).await?;
        if let Some(id) = input.id {
            let project = sqlx::query_scalar!(
                "SELECT project_id FROM projects_task WHERE id=$1 FOR UPDATE",
                id
            )
            .fetch_optional(&mut **tx)
            .await?
            .ok_or(ActionError::NotFound)?;
            if project != input.project {
                return Err(ActionError::Invalid);
            }
        }
        if !is_member(input.project, input.assignee, tx).await? {
            return Err(ActionError::Invalid);
        }
        if !access.covers(input.assignee, tx).await? {
            return Err(ActionError::Denied);
        }
        Ok(access.scope)
    }

    async fn execute(
        access: &Access,
        input: TaskInput,
        tx: &mut Tx<'_>,
    ) -> Result<(Uuid, Vec<Event>), ActionError> {
        let id = input.id.unwrap_or_else(Uuid::now_v7);
        let title = input.title.trim();
        if input.id.is_some() {
            sqlx::query!(
                "UPDATE projects_task SET assignee_id=$1, title=$2, due_on=$3::text::date, updated_at=now()
                 WHERE id=$4",
                input.assignee,
                title,
                input.due_on,
                id
            )
            .execute(&mut **tx)
            .await?;
        } else {
            sqlx::query!(
                "INSERT INTO projects_task (id, created_by, project_id, assignee_id, title, due_on)
                 VALUES ($1,$2,$3,$4,$5,$6::text::date)",
                id,
                access.actor,
                input.project,
                input.assignee,
                title,
                input.due_on
            )
            .execute(&mut **tx)
            .await?;
        }
        let kind = if input.id.is_some() {
            "task.updated"
        } else {
            "task.created"
        };
        Ok((id, vec![Event { kind, subject: id }]))
    }
}

#[cfg(test)]
mod tests;
