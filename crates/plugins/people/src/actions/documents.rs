//! Staff documents (decisions 0034 and 0038): who may reserve, read and unlink a file on a
//! staff profile. The bytes, their state and the quota are core's (`core::actions::files`); the
//! staging, scan and move steps run in the web layer. A missing profile, another company's
//! profile, a person outside the caller's scope, and an unknown or unlinked document are all
//! `NotFound`, so nobody can tell which of them exists. File names are personal data and never
//! reach the audit trail.
use super::*;
use backbone_core::actions::files::{self, FileState};
use backbone_core::upload::{ObjectKey, StagingKey};
use serde::Serialize;

const NAME_MAX: usize = 120;

fn valid_name(name: &str) -> bool {
    let name = name.trim();
    line_ok(name, NAME_MAX) && !name.contains(['/', '\\']) && name != "." && name != ".."
}

#[derive(Deserialize, Debug, Clone, Copy, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    Contract,
    Identity,
    Certificate,
    Other,
}

impl Kind {
    fn name(self) -> &'static str {
        match self {
            Self::Contract => "contract",
            Self::Identity => "identity",
            Self::Certificate => "certificate",
            Self::Other => "other",
        }
    }
}

/// The person's profile in the caller's company, with the caller's scope applied. Everything
/// that fails here is `NotFound`.
async fn require_visible(
    access: &Access,
    person: Uuid,
    company: Uuid,
    tx: &mut Tx<'_>,
) -> Result<(), ActionError> {
    employee_of(person, company, tx).await?;
    if !access.covers(person, tx).await? {
        return Err(ActionError::NotFound);
    }
    Ok(())
}

#[derive(Deserialize, Debug, Clone)]
#[serde(deny_unknown_fields)]
pub struct ReserveInput {
    pub person: Uuid,
    pub kind: Kind,
    pub name: String,
    pub size_bytes: i64,
}

impl Validate for ReserveInput {
    fn validate(&self) -> Result<(), ActionError> {
        if self.person.is_nil() || !valid_name(&self.name) {
            return Err(ActionError::Invalid);
        }
        Ok(())
    }
}

#[derive(Serialize, Debug, Clone, PartialEq, Eq)]
pub struct Reserved {
    pub document: Uuid,
    pub file: Uuid,
}

/// Holds quota for a file and links it to the profile. It is not readable until core marks
/// the file ready.
pub struct Reserve;

impl Action for Reserve {
    const NAME: &'static str = "people.document_reserve";
    const CAPABILITY: &'static str = "people.edit";
    const AUTHORITY: AuthorityKind = AuthorityKind::Session;
    const CHANGES_ACCESS: bool = false;
    type Input = ReserveInput;
    type Output = Reserved;

    async fn authorize(
        access: &Access,
        input: &ReserveInput,
        tx: &mut Tx<'_>,
    ) -> Result<Scope, ActionError> {
        let company = actor_company(access.actor, tx).await?;
        require_visible(access, input.person, company, tx).await?;
        Ok(access.scope)
    }

    async fn execute(
        access: &Access,
        input: ReserveInput,
        tx: &mut Tx<'_>,
    ) -> Result<(Reserved, Vec<Event>), ActionError> {
        let company = actor_company(access.actor, tx).await?;
        let file = files::reserve(access, tx, input.size_bytes).await?;
        let document = Uuid::now_v7();
        sqlx::query!(
            "INSERT INTO people_document (id, created_by, company_id, person_id, file_id, kind, name)
             VALUES ($1,$2,$3,$4,$5,$6,$7)",
            document,
            access.actor,
            company,
            input.person,
            file,
            input.kind.name(),
            input.name.trim()
        )
        .execute(&mut **tx)
        .await?;
        Ok((
            Reserved { document, file },
            vec![Event {
                kind: "document.reserved",
                subject: document,
            }],
        ))
    }
}

#[derive(Deserialize, Debug, Clone)]
#[serde(deny_unknown_fields)]
pub struct DocumentInput {
    pub document: Uuid,
}

impl Validate for DocumentInput {
    fn validate(&self) -> Result<(), ActionError> {
        if self.document.is_nil() {
            return Err(ActionError::Invalid);
        }
        Ok(())
    }
}

/// The linked document's person, file and name, with the scope checks applied. Locks the row.
async fn linked(
    access: &Access,
    document: Uuid,
    tx: &mut Tx<'_>,
) -> Result<(Uuid, String), ActionError> {
    let company = actor_company(access.actor, tx).await?;
    let row = sqlx::query!(
        "SELECT person_id, file_id, name FROM people_document
         WHERE id=$1 AND company_id=$2 AND unlinked_at IS NULL FOR UPDATE",
        document,
        company
    )
    .fetch_optional(&mut **tx)
    .await?
    .ok_or(ActionError::NotFound)?;
    require_visible(access, row.person_id, company, tx).await?;
    Ok((row.file_id, row.name))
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

/// Decides that a person may download this document now, and records it. A file that is not
/// `ready` is `NotFound`. It returns the file's id, never a path: the web layer resolves the
/// bytes through core.
pub struct Fetch;

impl Action for Fetch {
    const NAME: &'static str = "people.document_download";
    const CAPABILITY: &'static str = "people.view";
    const AUTHORITY: AuthorityKind = AuthorityKind::Session;
    const CHANGES_ACCESS: bool = false;
    type Input = DocumentInput;
    type Output = Download;

    async fn authorize(
        access: &Access,
        input: &DocumentInput,
        tx: &mut Tx<'_>,
    ) -> Result<Scope, ActionError> {
        linked(access, input.document, tx).await?;
        Ok(access.scope)
    }

    async fn execute(
        access: &Access,
        input: DocumentInput,
        tx: &mut Tx<'_>,
    ) -> Result<(Download, Vec<Event>), ActionError> {
        let (file, name) = linked(access, input.document, tx).await?;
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
                kind: "document.downloaded",
                subject: input.document,
            }],
        ))
    }
}

/// Takes the file off the profile. The row and the file stay: removing bytes is a retention
/// decision that is not made here.
pub struct Unlink;

impl Action for Unlink {
    const NAME: &'static str = "people.document_unlink";
    const CAPABILITY: &'static str = "people.edit";
    const AUTHORITY: AuthorityKind = AuthorityKind::Session;
    const CHANGES_ACCESS: bool = false;
    type Input = DocumentInput;
    type Output = ();

    async fn authorize(
        access: &Access,
        input: &DocumentInput,
        tx: &mut Tx<'_>,
    ) -> Result<Scope, ActionError> {
        linked(access, input.document, tx).await?;
        Ok(access.scope)
    }

    async fn execute(
        access: &Access,
        input: DocumentInput,
        tx: &mut Tx<'_>,
    ) -> Result<((), Vec<Event>), ActionError> {
        sqlx::query!(
            "UPDATE people_document SET unlinked_at=clock_timestamp(), unlinked_by=$2 WHERE id=$1",
            input.document,
            access.actor
        )
        .execute(&mut **tx)
        .await?;
        Ok((
            (),
            vec![Event {
                kind: "document.unlinked",
                subject: input.document,
            }],
        ))
    }
}

#[derive(Deserialize, Debug, Clone)]
#[serde(deny_unknown_fields)]
pub struct StageInput {
    pub document: Uuid,
    pub staging_key: String,
}

impl Validate for StageInput {
    fn validate(&self) -> Result<(), ActionError> {
        if self.document.is_nil() || StagingKey::parse(&self.staging_key).is_err() {
            return Err(ActionError::Invalid);
        }
        Ok(())
    }
}

#[derive(Serialize, Debug, Clone, PartialEq, Eq)]
pub struct Staged {
    pub object_key: String,
}

/// The bytes of a reserved document have been written to staging: check them again and keep
/// them quarantined under a fresh object key. Nothing is readable yet.
pub struct Stage;

impl Action for Stage {
    const NAME: &'static str = "people.document_stage";
    const CAPABILITY: &'static str = "people.edit";
    const AUTHORITY: AuthorityKind = AuthorityKind::Session;
    const CHANGES_ACCESS: bool = false;
    type Input = StageInput;
    type Output = Staged;

    async fn authorize(
        access: &Access,
        input: &StageInput,
        tx: &mut Tx<'_>,
    ) -> Result<Scope, ActionError> {
        linked(access, input.document, tx).await?;
        Ok(access.scope)
    }

    async fn execute(
        access: &Access,
        input: StageInput,
        tx: &mut Tx<'_>,
    ) -> Result<(Staged, Vec<Event>), ActionError> {
        let (file, _) = linked(access, input.document, tx).await?;
        let staging = StagingKey::parse(&input.staging_key).map_err(|_| ActionError::Invalid)?;
        let key = files::stage_uploaded(access, tx, file, &staging).await?;
        Ok((
            Staged {
                object_key: key.as_str().to_owned(),
            },
            vec![Event {
                kind: "document.staged",
                subject: input.document,
            }],
        ))
    }
}

/// The scan was clean and the bytes are at their object key: the document becomes readable.
pub struct Publish;

impl Action for Publish {
    const NAME: &'static str = "people.document_publish";
    const CAPABILITY: &'static str = "people.edit";
    const AUTHORITY: AuthorityKind = AuthorityKind::Session;
    const CHANGES_ACCESS: bool = false;
    type Input = DocumentInput;
    type Output = ();

    async fn authorize(
        access: &Access,
        input: &DocumentInput,
        tx: &mut Tx<'_>,
    ) -> Result<Scope, ActionError> {
        linked(access, input.document, tx).await?;
        Ok(access.scope)
    }

    async fn execute(
        access: &Access,
        input: DocumentInput,
        tx: &mut Tx<'_>,
    ) -> Result<((), Vec<Event>), ActionError> {
        let (file, _) = linked(access, input.document, tx).await?;
        files::publish(access, tx, file).await?;
        Ok((
            (),
            vec![Event {
                kind: "document.published",
                subject: input.document,
            }],
        ))
    }
}

/// The upload did not finish, was refused, or did not scan clean: release the quota and take
/// the document off the profile. A readable document is never failed here.
pub struct Abandon;

impl Action for Abandon {
    const NAME: &'static str = "people.document_abandon";
    const CAPABILITY: &'static str = "people.edit";
    const AUTHORITY: AuthorityKind = AuthorityKind::Session;
    const CHANGES_ACCESS: bool = false;
    type Input = DocumentInput;
    type Output = ();

    async fn authorize(
        access: &Access,
        input: &DocumentInput,
        tx: &mut Tx<'_>,
    ) -> Result<Scope, ActionError> {
        linked(access, input.document, tx).await?;
        Ok(access.scope)
    }

    async fn execute(
        access: &Access,
        input: DocumentInput,
        tx: &mut Tx<'_>,
    ) -> Result<((), Vec<Event>), ActionError> {
        let (file, _) = linked(access, input.document, tx).await?;
        files::fail(access, tx, file).await?;
        sqlx::query!(
            "UPDATE people_document SET unlinked_at=clock_timestamp(), unlinked_by=$2 WHERE id=$1",
            input.document,
            access.actor
        )
        .execute(&mut **tx)
        .await?;
        Ok((
            (),
            vec![Event {
                kind: "document.abandoned",
                subject: input.document,
            }],
        ))
    }
}

#[cfg(test)]
mod tests;
