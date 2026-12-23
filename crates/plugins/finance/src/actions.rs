//! Finance actions. Every write goes through `backbone_core::actions::run`.
use crate::totals::{Currency, Line, Totals, TotalsError};
use backbone_core::actions::{ActionError, Tx};
use serde::Deserialize;
use uuid::Uuid;

pub mod customer;
pub mod erase;
pub mod estimate;
pub mod invoice;
pub mod payment;
pub mod recurring;
pub mod retention;
pub mod send;

pub(crate) const TEXT_MAX: usize = 200;
pub(crate) const NOTE_MAX: usize = 2000;

/// One line as typed by the caller. Money is whole minor units, quantity thousandths.
#[derive(Deserialize, Debug, Clone, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct LineInput {
    pub description: String,
    pub quantity_milli: i64,
    pub unit_price_minor: i64,
    /// Hundredths of a percent: 20% is `2000`.
    pub vat_bp: u32,
}

impl LineInput {
    pub(crate) fn line(&self) -> Line {
        Line {
            quantity_milli: self.quantity_milli,
            unit_price_minor: self.unit_price_minor,
            vat_bp: self.vat_bp,
        }
    }
}

pub(crate) fn plain(text: &str, max: usize) -> bool {
    let text = text.trim();
    !text.is_empty() && text.chars().count() <= max && !text.chars().any(char::is_control)
}

pub(crate) fn note_ok(text: &str) -> bool {
    text.chars().count() <= NOTE_MAX && !text.chars().any(|c| c.is_control() && c != '\n')
}

pub(crate) fn lines_ok(lines: &[LineInput]) -> Result<(), ActionError> {
    if lines.iter().all(|l| plain(&l.description, TEXT_MAX)) {
        Ok(())
    } else {
        Err(ActionError::Invalid)
    }
}

pub(crate) fn currency(code: &str) -> Result<Currency, ActionError> {
    Currency::parse(code).ok_or(ActionError::Invalid)
}

pub(crate) fn compute(
    currency: Currency,
    lines: &[LineInput],
    reverse_charge: bool,
) -> Result<Totals, ActionError> {
    let lines: Vec<Line> = lines.iter().map(LineInput::line).collect();
    crate::totals::totals(currency, &lines, reverse_charge).map_err(|e: TotalsError| match e {
        TotalsError::Overflow => ActionError::TooLarge,
        _ => ActionError::Invalid,
    })
}

/// The caller's company. Scope `all` means everyone in this company, never another one.
pub(crate) async fn actor_company(actor: Uuid, tx: &mut Tx<'_>) -> Result<Uuid, ActionError> {
    sqlx::query_scalar::<_, Uuid>(
        "SELECT company_id FROM person WHERE id=$1 AND status='active' AND anonymized_at IS NULL",
    )
    .bind(actor)
    .fetch_optional(&mut **tx)
    .await?
    .ok_or(ActionError::Denied)
}

pub(crate) struct CustomerRow {
    pub owner: Uuid,
    pub reverse_charge: bool,
}

/// A customer of the caller's company, locked so it cannot change under the action.
pub(crate) async fn customer_row(
    tx: &mut Tx<'_>,
    company: Uuid,
    id: Uuid,
) -> Result<CustomerRow, ActionError> {
    let (owner, reverse_charge): (Uuid, bool) = sqlx::query_as(
        "SELECT owner_id, reverse_charge FROM finance_customer
         WHERE id=$1 AND company_id=$2 AND erased_at IS NULL FOR SHARE",
    )
    .bind(id)
    .bind(company)
    .fetch_optional(&mut **tx)
    .await?
    .ok_or(ActionError::NotFound)?;
    Ok(CustomerRow {
        owner,
        reverse_charge,
    })
}

#[cfg(test)]
pub(crate) mod tests;

#[cfg(test)]
mod payment_tests;
#[cfg(test)]
mod system_tests;
