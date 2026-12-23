//! Task authorization checks for private attachment upload, download, and unlink (ADR 0034).
//!
//! Runs inside the caller's transaction, verifying live company binding, plugin state,
//! scoped capability (`projects.view` for download; `projects.edit` for upload and unlink),
//! and current project membership on the task. Absent, cross-company, and inaccessible
//! tasks all return `ActionError::NotFound` to avoid an existence oracle.
use crate::ID;
use crate::actions::tasks::is_member;
use backbone_core::actions::{Access, ActionError, Ctx, Scope, Tx, authorize_read};
use std::fmt;
use uuid::Uuid;

/// Attachment operation being authorized against a task.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AttachmentOperation {
    /// Upload an attachment onto a task (`projects.edit`).
    Upload,
    /// Download an attachment from a task (`projects.view`).
    Download,
    /// Unlink an attachment from a task (`projects.edit`).
    Unlink,
}

impl AttachmentOperation {
    const fn capability(self) -> &'static str {
        match self {
            Self::Download => "projects.view",
            Self::Upload | Self::Unlink => "projects.edit",
        }
    }
}

/// Verified server-derived context returned by a task attachment authorization check.
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct TaskAttachmentAccess {
    pub company_id: Uuid,
    pub project_id: Uuid,
    pub task_id: Uuid,
    pub actor: Uuid,
    pub scope: Scope,
}

impl fmt::Debug for TaskAttachmentAccess {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let scope = match self.scope {
            Scope::Own => "Own",
            Scope::Team => "Team",
            Scope::All => "All",
        };
        f.debug_struct("TaskAttachmentAccess")
            .field("company_id", &self.company_id)
            .field("project_id", &self.project_id)
            .field("task_id", &self.task_id)
            .field("actor", &self.actor)
            .field("scope", &scope)
            .finish()
    }
}

/// Verify inside the caller's transaction that the caller may perform `operation` on
/// attachments for `task_id`.
///
/// Re-checks live plugin state, active non-erased caller/company binding, capability
/// (`projects.view` for download, `projects.edit` for upload/unlink) including `role_deny`,
/// and current project membership on every call (even with `team` or `all` scope). Returns
/// `ActionError::NotFound` uniformly for absent, cross-company, and inaccessible tasks.
pub async fn authorize_task_attachment(
    ctx: &Ctx<'_>,
    task_id: Uuid,
    operation: AttachmentOperation,
    tx: &mut Tx<'_>,
) -> Result<TaskAttachmentAccess, ActionError> {
    if task_id.is_nil() {
        return Err(ActionError::Invalid);
    }

    let access = authorize_read(ctx, ID, operation.capability(), tx).await?;
    check_task(&access, task_id, tx).await
}

/// The task checks of [`authorize_task_attachment`] for a caller that already holds an
/// [`Access`], as an action does. Nothing is looked up until the task is known to be in the
/// caller's company and the caller is a current member of its project.
pub(crate) async fn check_task(
    access: &Access,
    task_id: Uuid,
    tx: &mut Tx<'_>,
) -> Result<TaskAttachmentAccess, ActionError> {
    if task_id.is_nil() {
        return Err(ActionError::Invalid);
    }
    let company_id = access.company_id(tx).await?;

    // Lock only within the caller's live company so foreign tasks are never locked.
    // Holding FOR SHARE on `projects_project` serializes against `projects.project_save`
    // (`FOR UPDATE` on `projects_project`) before the subsequent membership check runs under
    // a fresh READ COMMITTED snapshot.
    let project_id = sqlx::query_scalar!(
        "SELECT t.project_id
         FROM projects_task t
         JOIN projects_project p ON p.id = t.project_id
         JOIN company c ON c.id = p.company_id
         WHERE t.id = $1 AND p.company_id = $2
         FOR SHARE OF t, p",
        task_id,
        company_id
    )
    .fetch_optional(&mut **tx)
    .await?
    .ok_or(ActionError::NotFound)?;

    if !is_member(project_id, access.actor, tx).await? {
        return Err(ActionError::NotFound);
    }

    Ok(TaskAttachmentAccess {
        company_id,
        project_id,
        task_id,
        actor: access.actor,
        scope: access.scope,
    })
}

/// Authorize attaching/uploading a file to `task_id` inside the caller's transaction.
pub async fn authorize_task_upload(
    ctx: &Ctx<'_>,
    task_id: Uuid,
    tx: &mut Tx<'_>,
) -> Result<TaskAttachmentAccess, ActionError> {
    authorize_task_attachment(ctx, task_id, AttachmentOperation::Upload, tx).await
}

/// Authorize downloading a file attached to `task_id` inside the caller's transaction.
pub async fn authorize_task_download(
    ctx: &Ctx<'_>,
    task_id: Uuid,
    tx: &mut Tx<'_>,
) -> Result<TaskAttachmentAccess, ActionError> {
    authorize_task_attachment(ctx, task_id, AttachmentOperation::Download, tx).await
}

/// Authorize unlinking a file from `task_id` inside the caller's transaction.
pub async fn authorize_task_unlink(
    ctx: &Ctx<'_>,
    task_id: Uuid,
    tx: &mut Tx<'_>,
) -> Result<TaskAttachmentAccess, ActionError> {
    authorize_task_attachment(ctx, task_id, AttachmentOperation::Unlink, tx).await
}

#[cfg(test)]
mod tests;
