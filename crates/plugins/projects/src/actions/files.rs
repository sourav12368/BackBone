//! Task attachments (decisions 0034 and 0038): who may reserve, read and unlink a file on a
//! task. The bytes, their state and the quota are core's (`core::actions::files`); the
//! staging, scan and move steps run in the web layer once a scanner exists. A missing task,
//! another company's task, a task of a project the caller is not in, and an unknown or
//! unlinked attachment are all `NotFound`. File names are personal data and never reach the
//! audit trail.
use super::*;
use crate::attachments::check_task;
use backbone_core::actions::files::{self, FileState};
use backbone_core::upload::{ObjectKey, StagingKey};
use serde::Serialize;

const NAME_MAX: usize = 120;

/// A name a person typed: one line, no path separators, no control characters.
fn valid_name(name: &str) -> bool {
    let name = name.trim();
    !name.is_empty()
        && name.chars().count() <= NAME_MAX
        && !name
            .chars()
            .any(|c| c.is_control() || matches!(c, '/' | '\\'))
        && name != "."
        && name != ".."
}

#[derive(Deserialize, Debug, Clone)]
#[serde(deny_unknown_fields)]
pub struct ReserveInput {
    pub task: Uuid,
    pub name: String,
    pub size_bytes: i64,
}

impl Validate for ReserveInput {
    fn validate(&self) -> Result<(), ActionError> {
        if self.task.is_nil() || !valid_name(&self.name) {
            return Err(ActionError::Invalid);
        }
        Ok(())
    }
}

#[derive(Serialize, Debug, Clone, PartialEq, Eq)]
pub struct Reserved {
    pub attachment: Uuid,
    pub file: Uuid,
}

/// Holds quota for a file and links it to the task. The file is not readable until core marks
/// it ready.
pub struct Reserve;

impl Action for Reserve {
    const NAME: &'static str = "projects.attachment_reserve";
    const CAPABILITY: &'static str = "projects.edit";
    const AUTHORITY: AuthorityKind = AuthorityKind::Session;
    const CHANGES_ACCESS: bool = false;
    type Input = ReserveInput;
    type Output = Reserved;

    async fn authorize(
        access: &Access,
        input: &ReserveInput,
        tx: &mut Tx<'_>,
    ) -> Result<Scope, ActionError> {
        check_task(access, input.task, tx).await?;
        Ok(access.scope)
    }

    async fn execute(
        access: &Access,
        input: ReserveInput,
        tx: &mut Tx<'_>,
    ) -> Result<(Reserved, Vec<Event>), ActionError> {
        let file = files::reserve(access, tx, input.size_bytes).await?;
        let attachment = Uuid::now_v7();
        sqlx::query!(
            "INSERT INTO projects_attachment (id, created_by, task_id, file_id, name)
             VALUES ($1,$2,$3,$4,$5)",
            attachment,
            access.actor,
            input.task,
            file,
            input.name.trim()
        )
        .execute(&mut **tx)
        .await?;
        Ok((
            Reserved { attachment, file },
            vec![Event {
                kind: "attachment.reserved",
                subject: attachment,
            }],
        ))
    }
}

#[derive(Deserialize, Debug, Clone)]
#[serde(deny_unknown_fields)]
pub struct AttachmentInput {
    pub attachment: Uuid,
}

impl Validate for AttachmentInput {
    fn validate(&self) -> Result<(), ActionError> {
        if self.attachment.is_nil() {
            return Err(ActionError::Invalid);
        }
        Ok(())
    }
}

/// The linked, not unlinked attachment's task and file, with the task checks applied. Locks
/// the attachment row.
async fn linked(
    access: &Access,
    attachment: Uuid,
    tx: &mut Tx<'_>,
) -> Result<(Uuid, Uuid, String), ActionError> {
    let company = super::actor_company(access.actor, tx).await?;
    let row = sqlx::query!(
        "SELECT a.task_id, a.file_id, a.name FROM projects_attachment a
         JOIN projects_task t ON t.id = a.task_id
         JOIN projects_project p ON p.id = t.project_id
         WHERE a.id=$1 AND a.unlinked_at IS NULL AND p.company_id=$2 FOR UPDATE OF a",
        attachment,
        company
    )
    .fetch_optional(&mut **tx)
    .await?
    .ok_or(ActionError::NotFound)?;
    check_task(access, row.task_id, tx).await?;
    Ok((row.task_id, row.file_id, row.name))
}

#[derive(Serialize, Debug, Clone, PartialEq, Eq)]
pub struct Download {
    pub file: Uuid,
    pub name: String,
    pub size_bytes: i64,
    pub content_type: &'static str,
    /// Where the bytes are. Server side only: never serialised, so it cannot reach a client.
    #[serde(skip)]
    pub key: Option<ObjectKey>,
}

/// Decides that a person may download this attachment now, and records it. A file that is not
/// `ready` is `NotFound`, the same as one that does not exist. It returns the file's id, never
/// a path: the web layer resolves the bytes through core.
pub struct Fetch;

impl Action for Fetch {
    const NAME: &'static str = "projects.attachment_download";
    const CAPABILITY: &'static str = "projects.view";
    const AUTHORITY: AuthorityKind = AuthorityKind::Session;
    const CHANGES_ACCESS: bool = false;
    type Input = AttachmentInput;
    type Output = Download;

    async fn authorize(
        access: &Access,
        input: &AttachmentInput,
        tx: &mut Tx<'_>,
    ) -> Result<Scope, ActionError> {
        linked(access, input.attachment, tx).await?;
        Ok(access.scope)
    }

    async fn execute(
        access: &Access,
        input: AttachmentInput,
        tx: &mut Tx<'_>,
    ) -> Result<(Download, Vec<Event>), ActionError> {
        let (_, file, name) = linked(access, input.attachment, tx).await?;
        let info = files::info(access, tx, file).await?;
        if info.state != FileState::Ready {
            return Err(ActionError::NotFound);
        }
        let (key, content_type) = files::ready_object(access, tx, file).await?;
        Ok((
            Download {
                file,
                name,
                size_bytes: info.size_bytes,
                content_type,
                key: Some(key),
            },
            vec![Event {
                kind: "attachment.downloaded",
                subject: input.attachment,
            }],
        ))
    }
}

#[derive(Deserialize, Debug, Clone)]
#[serde(deny_unknown_fields)]
pub struct StageInput {
    pub attachment: Uuid,
    pub staging_key: String,
}

impl Validate for StageInput {
    fn validate(&self) -> Result<(), ActionError> {
        if self.attachment.is_nil() || StagingKey::parse(&self.staging_key).is_err() {
            return Err(ActionError::Invalid);
        }
        Ok(())
    }
}

#[derive(Serialize, Debug, Clone, PartialEq, Eq)]
pub struct Staged {
    pub object_key: String,
}

/// The bytes of a reserved attachment have been written to staging: check them again and keep
/// them quarantined under a fresh object key. Nothing is readable yet.
pub struct Stage;

impl Action for Stage {
    const NAME: &'static str = "projects.attachment_stage";
    const CAPABILITY: &'static str = "projects.edit";
    const AUTHORITY: AuthorityKind = AuthorityKind::Session;
    const CHANGES_ACCESS: bool = false;
    type Input = StageInput;
    type Output = Staged;

    async fn authorize(
        access: &Access,
        input: &StageInput,
        tx: &mut Tx<'_>,
    ) -> Result<Scope, ActionError> {
        linked(access, input.attachment, tx).await?;
        Ok(access.scope)
    }

    async fn execute(
        access: &Access,
        input: StageInput,
        tx: &mut Tx<'_>,
    ) -> Result<(Staged, Vec<Event>), ActionError> {
        let (_, file, _) = linked(access, input.attachment, tx).await?;
        let staging = StagingKey::parse(&input.staging_key).map_err(|_| ActionError::Invalid)?;
        let key = files::stage_uploaded(access, tx, file, &staging).await?;
        Ok((
            Staged {
                object_key: key.as_str().to_owned(),
            },
            vec![Event {
                kind: "attachment.staged",
                subject: input.attachment,
            }],
        ))
    }
}

/// The scan was clean and the bytes are at their object key: the attachment becomes readable.
pub struct Publish;

impl Action for Publish {
    const NAME: &'static str = "projects.attachment_publish";
    const CAPABILITY: &'static str = "projects.edit";
    const AUTHORITY: AuthorityKind = AuthorityKind::Session;
    const CHANGES_ACCESS: bool = false;
    type Input = AttachmentInput;
    type Output = ();

    async fn authorize(
        access: &Access,
        input: &AttachmentInput,
        tx: &mut Tx<'_>,
    ) -> Result<Scope, ActionError> {
        linked(access, input.attachment, tx).await?;
        Ok(access.scope)
    }

    async fn execute(
        access: &Access,
        input: AttachmentInput,
        tx: &mut Tx<'_>,
    ) -> Result<((), Vec<Event>), ActionError> {
        let (_, file, _) = linked(access, input.attachment, tx).await?;
        files::publish(access, tx, file).await?;
        Ok((
            (),
            vec![Event {
                kind: "attachment.published",
                subject: input.attachment,
            }],
        ))
    }
}

/// The upload did not finish, was refused, or did not scan clean: release the quota and take
/// the attachment off the task. A readable attachment is never failed here.
pub struct Abandon;

impl Action for Abandon {
    const NAME: &'static str = "projects.attachment_abandon";
    const CAPABILITY: &'static str = "projects.edit";
    const AUTHORITY: AuthorityKind = AuthorityKind::Session;
    const CHANGES_ACCESS: bool = false;
    type Input = AttachmentInput;
    type Output = ();

    async fn authorize(
        access: &Access,
        input: &AttachmentInput,
        tx: &mut Tx<'_>,
    ) -> Result<Scope, ActionError> {
        linked(access, input.attachment, tx).await?;
        Ok(access.scope)
    }

    async fn execute(
        access: &Access,
        input: AttachmentInput,
        tx: &mut Tx<'_>,
    ) -> Result<((), Vec<Event>), ActionError> {
        let (_, file, _) = linked(access, input.attachment, tx).await?;
        files::fail(access, tx, file).await?;
        sqlx::query!(
            "UPDATE projects_attachment SET unlinked_at=clock_timestamp(), unlinked_by=$2
             WHERE id=$1",
            input.attachment,
            access.actor
        )
        .execute(&mut **tx)
        .await?;
        Ok((
            (),
            vec![Event {
                kind: "attachment.abandoned",
                subject: input.attachment,
            }],
        ))
    }
}

/// Takes the file off the task. The row and the file stay: removing bytes is a retention
/// decision that is not made here.
pub struct Unlink;

impl Action for Unlink {
    const NAME: &'static str = "projects.attachment_unlink";
    const CAPABILITY: &'static str = "projects.edit";
    const AUTHORITY: AuthorityKind = AuthorityKind::Session;
    const CHANGES_ACCESS: bool = false;
    type Input = AttachmentInput;
    type Output = ();

    async fn authorize(
        access: &Access,
        input: &AttachmentInput,
        tx: &mut Tx<'_>,
    ) -> Result<Scope, ActionError> {
        linked(access, input.attachment, tx).await?;
        Ok(access.scope)
    }

    async fn execute(
        access: &Access,
        input: AttachmentInput,
        tx: &mut Tx<'_>,
    ) -> Result<((), Vec<Event>), ActionError> {
        sqlx::query!(
            "UPDATE projects_attachment SET unlinked_at=clock_timestamp(), unlinked_by=$2
             WHERE id=$1",
            input.attachment,
            access.actor
        )
        .execute(&mut **tx)
        .await?;
        Ok((
            (),
            vec![Event {
                kind: "attachment.unlinked",
                subject: input.attachment,
            }],
        ))
    }
}

#[cfg(test)]
mod tests;
