//! Task comments. The text is personal data, so it is never copied into the audit trail.
use super::tasks::require_worker;
use super::*;

const BODY_MAX: usize = 2000;

#[derive(Deserialize, Debug, Clone)]
#[serde(deny_unknown_fields)]
pub struct CommentInput {
    pub task: Uuid,
    pub body: String,
}

impl Validate for CommentInput {
    fn validate(&self) -> Result<(), ActionError> {
        let body = self.body.trim();
        // Line breaks are fine in a comment; other control characters are not.
        if self.task.is_nil()
            || body.is_empty()
            || body.chars().count() > BODY_MAX
            || body.chars().any(|c| c.is_control() && c != '\n')
        {
            return Err(ActionError::Invalid);
        }
        Ok(())
    }
}

pub struct Add;

impl Action for Add {
    const NAME: &'static str = "projects.comment_add";
    const CAPABILITY: &'static str = "projects.edit";
    const AUTHORITY: AuthorityKind = AuthorityKind::Session;
    const CHANGES_ACCESS: bool = false;
    type Input = CommentInput;
    type Output = Uuid;

    async fn authorize(
        access: &Access,
        input: &CommentInput,
        tx: &mut Tx<'_>,
    ) -> Result<Scope, ActionError> {
        let project = sqlx::query_scalar!(
            "SELECT project_id FROM projects_task WHERE id=$1",
            input.task
        )
        .fetch_optional(&mut **tx)
        .await?
        .ok_or(ActionError::NotFound)?;
        require_worker(access, project, tx).await?;
        Ok(access.scope)
    }

    async fn execute(
        access: &Access,
        input: CommentInput,
        tx: &mut Tx<'_>,
    ) -> Result<(Uuid, Vec<Event>), ActionError> {
        let id = Uuid::now_v7();
        sqlx::query!(
            "INSERT INTO projects_comment (id, created_by, task_id, body) VALUES ($1,$2,$3,$4)",
            id,
            access.actor,
            input.task,
            input.body.trim()
        )
        .execute(&mut **tx)
        .await?;
        Ok((
            id,
            vec![Event {
                kind: "comment.added",
                subject: id,
            }],
        ))
    }
}

#[cfg(test)]
mod tests;
