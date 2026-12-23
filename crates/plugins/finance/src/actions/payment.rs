//! Payments against issued invoices, and the one-time overdue notice.
//! A balance is never stored: it is the invoice total minus the payments recorded.
use super::{actor_company, plain};
use backbone_core::actions::{
    Access, Action, ActionError, AuthorityKind, Event, Scope, Tx, Validate,
};
use backbone_core::dates;
use serde::Deserialize;
use uuid::Uuid;

const METHOD_MAX: usize = 40;
const REFERENCE_MAX: usize = 100;

#[derive(Deserialize, Debug, Clone)]
#[serde(deny_unknown_fields)]
pub struct PaymentInput {
    pub invoice: Uuid,
    /// `YYYY-MM-DD`, not after today in the company's timezone.
    pub paid_on: String,
    pub amount_minor: i64,
    pub method: String,
    /// May be empty.
    pub reference: String,
}

impl Validate for PaymentInput {
    fn validate(&self) -> Result<(), ActionError> {
        let reference_ok = self.reference.is_empty() || plain(&self.reference, REFERENCE_MAX);
        if self.invoice.is_nil()
            || dates::parse(&self.paid_on).is_none()
            || self.amount_minor <= 0
            || !plain(&self.method, METHOD_MAX)
            || !reference_ok
        {
            return Err(ActionError::Invalid);
        }
        Ok(())
    }
}

/// Record money received against an issued invoice. Overpaying is refused.
pub struct Record;

impl Action for Record {
    const NAME: &'static str = "finance.payment_record";
    const CAPABILITY: &'static str = "finance.edit";
    const AUTHORITY: AuthorityKind = AuthorityKind::Session;
    const CHANGES_ACCESS: bool = false;
    type Input = PaymentInput;
    type Output = Uuid;

    async fn authorize(
        access: &Access,
        input: &PaymentInput,
        tx: &mut Tx<'_>,
    ) -> Result<Scope, ActionError> {
        let company = actor_company(access.actor, tx).await?;
        // The row lock is held to the end of the transaction, so two payments on one
        // invoice run one after the other and each sees the other's money.
        let (owner, status, kind, gross): (Uuid, String, String, i64) = sqlx::query_as(
            "SELECT owner_id, status, kind, gross_minor FROM finance_invoice
             WHERE id=$1 AND company_id=$2 FOR UPDATE",
        )
        .bind(input.invoice)
        .bind(company)
        .fetch_optional(&mut **tx)
        .await?
        .ok_or(ActionError::NotFound)?;
        if !access.covers(owner, tx).await? {
            return Err(ActionError::Denied);
        }
        if status != "issued" || kind != "invoice" {
            return Err(ActionError::Conflict);
        }
        let credited: bool = sqlx::query_scalar(
            "SELECT EXISTS(SELECT 1 FROM finance_invoice WHERE credits_invoice_id=$1)",
        )
        .bind(input.invoice)
        .fetch_one(&mut **tx)
        .await?;
        if credited {
            return Err(ActionError::Conflict);
        }
        let not_future: bool = sqlx::query_scalar(
            "SELECT $1::text::date <= (now() AT TIME ZONE timezone)::date FROM company WHERE id=$2",
        )
        .bind(&input.paid_on)
        .bind(company)
        .fetch_one(&mut **tx)
        .await?;
        if !not_future {
            return Err(ActionError::Invalid);
        }
        let paid: i64 = sqlx::query_scalar(
            "SELECT COALESCE(sum(amount_minor),0)::bigint FROM finance_payment WHERE invoice_id=$1",
        )
        .bind(input.invoice)
        .fetch_one(&mut **tx)
        .await?;
        if input.amount_minor > gross - paid {
            return Err(ActionError::Invalid);
        }
        Ok(access.scope)
    }

    async fn execute(
        access: &Access,
        input: PaymentInput,
        tx: &mut Tx<'_>,
    ) -> Result<(Uuid, Vec<Event>), ActionError> {
        let id = Uuid::now_v7();
        sqlx::query(
            "INSERT INTO finance_payment
             (id, created_by, invoice_id, paid_on, amount_minor, method, reference)
             VALUES ($1,$2,$3,$4::text::date,$5,$6,$7)",
        )
        .bind(id)
        .bind(access.actor)
        .bind(input.invoice)
        .bind(&input.paid_on)
        .bind(input.amount_minor)
        .bind(input.method.trim())
        .bind(input.reference.trim())
        .execute(&mut **tx)
        .await?;
        Ok((
            id,
            vec![Event {
                kind: "payment.received",
                subject: id,
            }],
        ))
    }
}

#[derive(Deserialize, Debug, Clone, Default)]
#[serde(deny_unknown_fields)]
pub struct OverdueInput {}

impl Validate for OverdueInput {
    fn validate(&self) -> Result<(), ActionError> {
        Ok(())
    }
}

/// Announce each newly overdue invoice in the caller's scope, once. Returns how many.
pub struct OverdueMark;

impl Action for OverdueMark {
    const NAME: &'static str = "finance.overdue_mark";
    const CAPABILITY: &'static str = "finance.edit";
    const AUTHORITY: AuthorityKind = AuthorityKind::Session;
    const CHANGES_ACCESS: bool = false;
    type Input = OverdueInput;
    type Output = usize;

    async fn authorize(
        access: &Access,
        _input: &OverdueInput,
        tx: &mut Tx<'_>,
    ) -> Result<Scope, ActionError> {
        actor_company(access.actor, tx).await?;
        Ok(access.scope)
    }

    async fn execute(
        access: &Access,
        _input: OverdueInput,
        tx: &mut Tx<'_>,
    ) -> Result<(usize, Vec<Event>), ActionError> {
        // The primary key makes "first to note it" win even if two runs overlap.
        let sql = format!(
            "INSERT INTO finance_invoice_overdue (invoice_id, created_by)
             SELECT i.id, $1 FROM finance_invoice i
             JOIN person me ON me.id = $1
             JOIN company c ON c.id = me.company_id
             WHERE i.company_id = c.id AND {} AND {}
             ORDER BY i.id
             ON CONFLICT DO NOTHING RETURNING invoice_id",
            crate::queries::OVERDUE_SQL,
            crate::queries::SCOPE_SQL,
        );
        let ids: Vec<Uuid> = sqlx::query_scalar(sqlx::AssertSqlSafe(sql))
            .bind(access.actor)
            .bind(crate::queries::scope_name(access.scope))
            .fetch_all(&mut **tx)
            .await?;
        let events = ids
            .iter()
            .map(|&subject| Event {
                kind: "invoice.overdue",
                subject,
            })
            .collect();
        Ok((ids.len(), events))
    }
}

/// Announce every newly overdue invoice in every company, once, with no person involved
/// (decision 0046). Each is recorded against its owner. Returns how many it announced.
pub struct OverdueMarkDue;

impl Action for OverdueMarkDue {
    const NAME: &'static str = "finance.overdue_mark_due";
    const CAPABILITY: &'static str = "finance.edit";
    const AUTHORITY: AuthorityKind = AuthorityKind::System;
    const CHANGES_ACCESS: bool = false;
    type Input = OverdueInput;
    type Output = usize;

    async fn authorize(_: &Access, _: &OverdueInput, _: &mut Tx<'_>) -> Result<Scope, ActionError> {
        Ok(Scope::Own)
    }

    async fn execute(
        _: &Access,
        _: OverdueInput,
        tx: &mut Tx<'_>,
    ) -> Result<(usize, Vec<Event>), ActionError> {
        let sql = format!(
            "INSERT INTO finance_invoice_overdue (invoice_id, created_by)
             SELECT i.id, i.owner_id FROM finance_invoice i
             JOIN company c ON c.id = i.company_id
             WHERE {}
             ORDER BY i.id
             ON CONFLICT DO NOTHING RETURNING invoice_id",
            crate::queries::OVERDUE_SQL,
        );
        let ids: Vec<Uuid> = sqlx::query_scalar(sqlx::AssertSqlSafe(sql))
            .fetch_all(&mut **tx)
            .await?;
        let events = ids
            .iter()
            .map(|&subject| Event {
                kind: "invoice.overdue",
                subject,
            })
            .collect();
        Ok((ids.len(), events))
    }
}
