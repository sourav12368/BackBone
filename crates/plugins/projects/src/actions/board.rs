//! Board moves: a card is a task, a column is its status.
use super::tasks::require_worker;
use super::*;

#[derive(Deserialize, serde::Serialize, Debug, Clone, Copy, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Column {
    Todo,
    Doing,
    Done,
}

impl Column {
    fn name(self) -> &'static str {
        match self {
            Self::Todo => "todo",
            Self::Doing => "doing",
            Self::Done => "done",
        }
    }
}

#[derive(Deserialize, Debug, Clone, Copy)]
#[serde(deny_unknown_fields)]
pub struct MoveInput {
    pub task: Uuid,
    pub to: Column,
}

impl Validate for MoveInput {
    fn validate(&self) -> Result<(), ActionError> {
        if self.task.is_nil() {
            return Err(ActionError::Invalid);
        }
        Ok(())
    }
}

pub struct Move;

impl Action for Move {
    const NAME: &'static str = "projects.task_move";
    const CAPABILITY: &'static str = "projects.edit";
    const AUTHORITY: AuthorityKind = AuthorityKind::Session;
    const CHANGES_ACCESS: bool = false;
    type Input = MoveInput;
    /// The column the card is in afterwards, so a screen can redraw without reloading.
    type Output = Column;

    async fn authorize(
        access: &Access,
        input: &MoveInput,
        tx: &mut Tx<'_>,
    ) -> Result<Scope, ActionError> {
        let company = super::actor_company(access.actor, tx).await?;
        // Lock the card in the caller's company only; another company's card is not found.
        let project = sqlx::query_scalar!(
            "SELECT t.project_id FROM projects_task t
             JOIN projects_project p ON p.id = t.project_id
             WHERE t.id=$1 AND p.company_id=$2 FOR UPDATE OF t",
            input.task,
            company
        )
        .fetch_optional(&mut **tx)
        .await?
        .ok_or(ActionError::NotFound)?;
        require_worker(access, project, tx).await?;
        Ok(access.scope)
    }

    async fn execute(
        _: &Access,
        input: MoveInput,
        tx: &mut Tx<'_>,
    ) -> Result<(Column, Vec<Event>), ActionError> {
        let changed = sqlx::query_scalar!(
            "UPDATE projects_task SET status=$1, updated_at=now() WHERE id=$2 AND status<>$1 RETURNING id",
            input.to.name(),
            input.task
        )
        .fetch_optional(&mut **tx)
        .await?;
        // Dropping a card where it already is changes nothing and publishes nothing.
        let events = changed
            .map(|id| Event {
                kind: "task.moved",
                subject: id,
            })
            .into_iter()
            .collect();
        Ok((input.to, events))
    }
}

#[cfg(test)]
mod tests;
