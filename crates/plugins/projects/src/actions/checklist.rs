//! Checklist items on a task: add one, tick one off or untick it.
use super::tasks::{require_worker, task_project};
use super::*;

const TITLE_MAX: usize = 120;

#[derive(Deserialize, Debug, Clone)]
#[serde(deny_unknown_fields)]
pub struct AddInput {
    pub task: Uuid,
    pub title: String,
}

impl Validate for AddInput {
    fn validate(&self) -> Result<(), ActionError> {
        let title = self.title.trim();
        if self.task.is_nil()
            || title.is_empty()
            || title.chars().count() > TITLE_MAX
            || title.chars().any(char::is_control)
        {
            return Err(ActionError::Invalid);
        }
        Ok(())
    }
}

pub struct Add;

impl Action for Add {
    const NAME: &'static str = "projects.checklist_add";
    const CAPABILITY: &'static str = "projects.edit";
    const AUTHORITY: AuthorityKind = AuthorityKind::Session;
    const CHANGES_ACCESS: bool = false;
    type Input = AddInput;
    type Output = Uuid;

    async fn authorize(
        access: &Access,
        input: &AddInput,
        tx: &mut Tx<'_>,
    ) -> Result<Scope, ActionError> {
        let company = super::actor_company(access.actor, tx).await?;
        let project = task_project(input.task, company, tx).await?;
        require_worker(access, project, tx).await?;
        Ok(access.scope)
    }

    async fn execute(
        access: &Access,
        input: AddInput,
        tx: &mut Tx<'_>,
    ) -> Result<(Uuid, Vec<Event>), ActionError> {
        let id = Uuid::now_v7();
        sqlx::query!(
            "INSERT INTO projects_checklist_item (id, created_by, task_id, title) VALUES ($1,$2,$3,$4)",
            id,
            access.actor,
            input.task,
            input.title.trim()
        )
        .execute(&mut **tx)
        .await?;
        Ok((
            id,
            vec![Event {
                kind: "checklist.changed",
                subject: input.task,
            }],
        ))
    }
}

#[derive(Deserialize, Debug, Clone, Copy)]
#[serde(deny_unknown_fields)]
pub struct CompleteInput {
    pub item: Uuid,
    /// `true` ticks the item off, `false` puts it back.
    pub done: bool,
}

impl Validate for CompleteInput {
    fn validate(&self) -> Result<(), ActionError> {
        if self.item.is_nil() {
            return Err(ActionError::Invalid);
        }
        Ok(())
    }
}

pub struct Complete;

impl Action for Complete {
    const NAME: &'static str = "projects.checklist_complete";
    const CAPABILITY: &'static str = "projects.edit";
    const AUTHORITY: AuthorityKind = AuthorityKind::Session;
    const CHANGES_ACCESS: bool = false;
    type Input = CompleteInput;
    type Output = ();

    async fn authorize(
        access: &Access,
        input: &CompleteInput,
        tx: &mut Tx<'_>,
    ) -> Result<Scope, ActionError> {
        let company = super::actor_company(access.actor, tx).await?;
        // The company check comes before the lock, so a foreign row is never locked.
        let project = sqlx::query_scalar!(
            "SELECT t.project_id FROM projects_checklist_item i
             JOIN projects_task t ON t.id = i.task_id
             JOIN projects_project p ON p.id = t.project_id
             WHERE i.id=$1 AND p.company_id=$2 FOR UPDATE OF i",
            input.item,
            company
        )
        .fetch_optional(&mut **tx)
        .await?
        .ok_or(ActionError::NotFound)?;
        require_worker(access, project, tx).await?;
        Ok(access.scope)
    }

    async fn execute(
        access: &Access,
        input: CompleteInput,
        tx: &mut Tx<'_>,
    ) -> Result<((), Vec<Event>), ActionError> {
        let task = sqlx::query_scalar!(
            "UPDATE projects_checklist_item
             SET done_at = CASE WHEN $1 THEN now() END,
                 done_by = CASE WHEN $1 THEN $2::uuid END,
                 updated_at = now()
             WHERE id=$3 RETURNING task_id",
            input.done,
            access.actor,
            input.item
        )
        .fetch_one(&mut **tx)
        .await?;
        Ok((
            (),
            vec![Event {
                kind: "checklist.changed",
                subject: task,
            }],
        ))
    }
}

#[cfg(test)]
mod tests;
