//! The append-only audit log.
//!
//! An audit row names the actor, the action and the record it affected. It does
//! not describe the person: values that describe someone (a name, an email, a
//! reason, an error message, a note) are personal data by default. The writer
//! below accepts [`Metadata`], which can only be built from identifiers, so a
//! free-text value cannot reach an audit row through the action layer.
//!
//! `audit_entry.before` and `audit_entry.after` are reserved and stay unused.
//! The application role may insert only the reference columns.

use crate::actions::Tx;
use uuid::Uuid;

/// Whether a value describes a person or points at a record.
pub trait FieldClassification {
    /// Free text is personal data. Record identifiers are not.
    const PERSONAL_DATA: bool;
}

impl FieldClassification for Uuid {
    const PERSONAL_DATA: bool = false;
}

/// References accepted by the audit log.
#[derive(Debug, Default)]
pub struct Metadata(Vec<Uuid>);

impl Metadata {
    /// Build metadata from record identifiers only. `String`, `&str` and other
    /// free text have no place here, so there is no constructor for them.
    pub fn references<I: IntoIterator<Item = Uuid>>(ids: I) -> Self {
        Self(ids.into_iter().collect())
    }

    /// The record the action affected, or the actor when an action has no subject.
    fn subject(&self, fallback: Uuid) -> Uuid {
        self.0.first().copied().unwrap_or(fallback)
    }
}

/// Audit a person's action.
pub async fn record_person(
    tx: &mut Tx<'_>,
    actor: Uuid,
    action: &str,
    metadata: &Metadata,
) -> Result<(), sqlx::Error> {
    sqlx::query!(
        "INSERT INTO audit_entry (id, created_by, actor, action, subject) VALUES ($1,$2,$2,$3,$4)",
        Uuid::now_v7(),
        actor,
        action,
        metadata.subject(actor)
    )
    .execute(&mut **tx)
    .await?;
    Ok(())
}

/// Audit a system action that has no authenticated person behind it.
pub async fn record_system(
    tx: &mut Tx<'_>,
    actor: Uuid,
    action: &str,
    metadata: &Metadata,
) -> Result<(), sqlx::Error> {
    sqlx::query!("INSERT INTO audit_entry (id,created_by,actor_kind,actor,action,subject) VALUES ($1,$2,'system',NULL,$3,$4)",
        Uuid::now_v7(),
        actor,
        action,
        metadata.subject(actor))
    .execute(&mut **tx)
    .await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn identifiers_are_references_and_can_be_metadata() {
        const { assert!(!Uuid::PERSONAL_DATA) };
        let id = Uuid::now_v7();
        let metadata = Metadata::references([id]);
        assert_eq!(metadata.subject(Uuid::nil()), id);
    }

    #[test]
    fn metadata_falls_back_to_the_actor_when_there_is_no_subject() {
        let actor = Uuid::now_v7();
        assert_eq!(Metadata::default().subject(actor), actor);
    }
}
