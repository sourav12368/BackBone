//! Erasure of a customer's personal data on request.
//!
//! What tax law makes us keep is kept: every issued invoice and credit record, with the
//! bill-to copy taken when it was issued. What is not needed any more is cleared: the
//! customer's own record, the addresses emails were sent to, and any waiting email or
//! recurring template. The rule is written down in `docs/plugins/finance.md`.
use super::{actor_company, plain};
use backbone_core::actions::{
    Access, Action, ActionError, AuthorityKind, Event, Scope, Tx, Validate,
};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

#[derive(Deserialize, Debug, Clone)]
#[serde(deny_unknown_fields)]
pub struct EraseInput {
    pub customer: Uuid,
    /// The customer's current name, typed again so a slip cannot erase the wrong record.
    pub confirm_name: String,
}

impl Validate for EraseInput {
    fn validate(&self) -> Result<(), ActionError> {
        if self.customer.is_nil() || !plain(&self.confirm_name, 120) {
            return Err(ActionError::Invalid);
        }
        Ok(())
    }
}

/// What was done.
#[derive(Serialize, Debug, Clone, PartialEq, Eq)]
pub struct Erased {
    /// Issued invoices and credit records kept for tax law, with their bill-to copy.
    pub kept_invoices: i64,
    /// Email addresses cleared from sent or waiting emails.
    pub addresses_cleared: i64,
}

/// The address that replaces one that was cleared.
const PLACEHOLDER: &str = "erased@erased.invalid";

async fn lock(access: &Access, id: Uuid, tx: &mut Tx<'_>) -> Result<(String, bool), ActionError> {
    let company = actor_company(access.actor, tx).await?;
    let (owner, name, erased): (Uuid, String, bool) = sqlx::query_as(
        "SELECT owner_id, name, erased_at IS NOT NULL FROM finance_customer
         WHERE id=$1 AND company_id=$2 FOR UPDATE",
    )
    .bind(id)
    .bind(company)
    .fetch_optional(&mut **tx)
    .await?
    .ok_or(ActionError::NotFound)?;
    if !access.covers(owner, tx).await? {
        return Err(ActionError::Denied);
    }
    Ok((name, erased))
}

/// Erase one customer's personal data. Repeating it changes nothing.
pub struct Erase;

impl Action for Erase {
    const NAME: &'static str = "finance.customer_erase";
    const CAPABILITY: &'static str = "finance.edit";
    const AUTHORITY: AuthorityKind = AuthorityKind::Session;
    const CHANGES_ACCESS: bool = false;
    type Input = EraseInput;
    type Output = Erased;

    async fn authorize(
        access: &Access,
        input: &EraseInput,
        tx: &mut Tx<'_>,
    ) -> Result<Scope, ActionError> {
        lock(access, input.customer, tx).await?;
        Ok(access.scope)
    }

    async fn execute(
        access: &Access,
        input: EraseInput,
        tx: &mut Tx<'_>,
    ) -> Result<(Erased, Vec<Event>), ActionError> {
        let (name, erased) = lock(access, input.customer, tx).await?;
        let kept: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM finance_invoice WHERE customer_id=$1 AND status='issued'",
        )
        .bind(input.customer)
        .fetch_one(&mut **tx)
        .await?;
        if erased {
            return Ok((
                Erased {
                    kept_invoices: kept,
                    addresses_cleared: 0,
                },
                Vec::new(),
            ));
        }
        if !name.trim().eq_ignore_ascii_case(input.confirm_name.trim()) {
            return Err(ActionError::Confirmation);
        }
        // The name is unique per company, so the placeholder carries a piece of the id.
        sqlx::query(
            "UPDATE finance_customer SET name = 'Erased customer ' || left(id::text, 8),
             email = NULL, address = '', vat_number = NULL, erased_at = now(), updated_at = now()
             WHERE id = $1",
        )
        .bind(input.customer)
        .execute(&mut **tx)
        .await?;
        // A paused template stays visible to its owner but never makes another invoice.
        sqlx::query(
            "UPDATE finance_recurring SET active = false, updated_at = now() WHERE customer_id = $1",
        )
        .bind(input.customer)
        .execute(&mut **tx)
        .await?;
        // A waiting email can no longer go anywhere: it fails with a plain code and is kept.
        sqlx::query(
            "UPDATE finance_invoice_email e SET status = 'failed', attempts = attempts + 1,
             error_code = 'finance.erased'
             FROM finance_invoice i WHERE e.invoice_id = i.id AND i.customer_id = $1
             AND e.status = 'queued'",
        )
        .bind(input.customer)
        .execute(&mut **tx)
        .await?;
        let cleared = sqlx::query(
            "UPDATE finance_invoice_email e SET to_address = $2
             FROM finance_invoice i WHERE e.invoice_id = i.id AND i.customer_id = $1
             AND e.to_address <> $2",
        )
        .bind(input.customer)
        .bind(PLACEHOLDER)
        .execute(&mut **tx)
        .await?
        .rows_affected();
        Ok((
            Erased {
                kept_invoices: kept,
                addresses_cleared: i64::try_from(cleared).map_err(|_| ActionError::TooLarge)?,
            },
            vec![Event {
                kind: "customer.erased",
                subject: input.customer,
            }],
        ))
    }
}

#[cfg(test)]
mod tests;
