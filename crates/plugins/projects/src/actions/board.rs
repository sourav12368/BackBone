//! Board moves: a card is a task, a column is its status.
use super::tasks::require_worker;
use super::*;
use backbone_core::actions::ActionEvent;

#[derive(Deserialize, serde::Serialize, Debug, Clone, Copy, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Column {
    Todo,
    Doing,
    Done,
}

impl Column {
    pub(crate) fn name(self) -> &'static str {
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
        _: MoveInput,
        _: &mut Tx<'_>,
    ) -> Result<(Column, Vec<Event>), ActionError> {
        unreachable!("projects.task_move uses execute_events")
    }

    async fn execute_events(
        access: &Access,
        input: MoveInput,
        tx: &mut Tx<'_>,
    ) -> Result<(Column, Vec<ActionEvent>), ActionError> {
        let company = super::actor_company(access.actor, tx).await?;
        let changed = sqlx::query!(
            "UPDATE projects_task t
             SET status=$1, revision=t.revision+1, updated_at=now()
             FROM projects_project p
             WHERE t.id=$2 AND t.project_id=p.id AND p.company_id=$3 AND t.status<>$1
             RETURNING t.id, t.revision",
            input.to.name(),
            input.task,
            company
        )
        .fetch_optional(&mut **tx)
        .await?;
        // Dropping a card where it already is changes nothing and publishes nothing.
        let events = match changed {
            Some(row) => vec![ActionEvent::task_v1(
                "task.moved",
                row.id,
                company,
                row.revision,
            )?],
            None => Vec::new(),
        };
        Ok((input.to, events))
    }
}

#[cfg(test)]
mod tests;
