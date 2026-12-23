//! Payroll actions. Every write goes through `backbone_core::actions::run`. Payroll acts for
//! the whole company, so every action here asks for scope `all`; a narrower grant is refused.
use backbone_core::actions::{
    Access, Action, ActionError, AuthorityKind, Event, Scope, Tx, Validate,
};
use serde::Deserialize;
use uuid::Uuid;

pub mod export;
pub mod pay_item;
pub mod retention;
pub mod run;
pub mod salary;
#[cfg(test)]
mod tests;

/// The caller's company. Never taken from input.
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

/// A one-line text a person typed: no control characters, at most `max` characters.
pub(crate) fn line_ok(text: &str, max: usize) -> bool {
    let text = text.trim();
    !text.is_empty() && text.chars().count() <= max && !text.chars().any(char::is_control)
}

/// A variable-style name: lowercase letters, digits and `_`, at most 40, not starting with a digit.
pub(crate) fn name_ok(name: &str) -> bool {
    let mut chars = name.chars();
    chars
        .next()
        .is_some_and(|c| c.is_ascii_lowercase() || c == '_')
        && name.len() <= 40
        && name
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_')
}
