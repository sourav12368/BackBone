//! People actions. Every write goes through `backbone_core::actions::run`.
use backbone_core::actions::{
    Access, Action, ActionError, AuthorityKind, Event, Scope, Tx, Validate,
};
use backbone_core::dates;
use serde::Deserialize;
use uuid::Uuid;

pub mod approval;
pub mod documents;
pub mod employee;
pub mod attendance;
pub mod settings;
pub mod leave;

/// The caller's company. Scope `all` means everyone in this company, never another one.
pub(crate) async fn actor_company(actor: Uuid, tx: &mut Tx<'_>) -> Result<Uuid, ActionError> {
    sqlx::query_scalar!(
        "SELECT company_id FROM person WHERE id=$1 AND status='active' AND anonymized_at IS NULL",
        actor
    )
    .fetch_optional(&mut **tx)
    .await?
    .ok_or(ActionError::Denied)
}

/// An active, non-erased person of this company, or `NotFound`.
pub(crate) async fn require_person(
    person: Uuid,
    company: Uuid,
    tx: &mut Tx<'_>,
) -> Result<(), ActionError> {
    let found = sqlx::query_scalar!(
        r#"SELECT EXISTS(SELECT 1 FROM person
           WHERE id=$1 AND company_id=$2 AND status='active' AND anonymized_at IS NULL) AS "e!""#,
        person,
        company
    )
    .fetch_one(&mut **tx)
    .await?;
    if found {
        Ok(())
    } else {
        Err(ActionError::NotFound)
    }
}

/// The staff profile of `person` in `company`, or `NotFound`. Locks the row for the caller's
/// transaction.
pub(crate) async fn employee_of(
    person: Uuid,
    company: Uuid,
    tx: &mut Tx<'_>,
) -> Result<Uuid, ActionError> {
    sqlx::query_scalar!(
        "SELECT id FROM people_employee WHERE person_id=$1 AND company_id=$2 FOR UPDATE",
        person,
        company
    )
    .fetch_optional(&mut **tx)
    .await?
    .ok_or(ActionError::NotFound)
}

/// A one-line text a person typed: no control characters, at most `max` characters.
pub(crate) fn line_ok(text: &str, max: usize) -> bool {
    let text = text.trim();
    !text.is_empty() && text.chars().count() <= max && !text.chars().any(char::is_control)
}

pub(crate) fn date_ok(text: &str) -> bool {
    dates::parse(text).is_some()
}
