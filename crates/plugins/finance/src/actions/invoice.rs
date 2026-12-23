//! Invoices. A draft can be edited; an issued invoice gets a number and is then final:
//! the only way to reverse it is a credit record.
use super::{LineInput, actor_company, compute, currency, lines_ok, note_ok};
use backbone_core::actions::{
    Access, Action, ActionError, AuthorityKind, Event, Scope, Tx, Validate,
};
use backbone_core::dates;
use serde::Deserialize;
use uuid::Uuid;

/// What a locked invoice looked like when an action started.
struct Locked {
    owner: Uuid,
    status: String,
    kind: String,
    currency: String,
    reverse_charge: bool,
}

async fn lock(tx: &mut Tx<'_>, company: Uuid, id: Uuid) -> Result<Locked, ActionError> {
    let (owner, status, kind, currency, reverse_charge): (Uuid, String, String, String, bool) =
        sqlx::query_as(
            "SELECT owner_id, status, kind, currency, reverse_charge FROM finance_invoice
             WHERE id=$1 AND company_id=$2 FOR UPDATE",
        )
        .bind(id)
        .bind(company)
        .fetch_optional(&mut **tx)
        .await?
        .ok_or(ActionError::NotFound)?;
    Ok(Locked {
        owner,
        status,
        kind,
        currency,
        reverse_charge,
    })
}

#[derive(Deserialize, Debug, Clone)]
#[serde(deny_unknown_fields)]
pub struct InvoiceInput {
    pub id: Uuid,
    pub note: String,
    pub lines: Vec<LineInput>,
}

impl Validate for InvoiceInput {
    fn validate(&self) -> Result<(), ActionError> {
        lines_ok(&self.lines)?;
        if self.id.is_nil() || !note_ok(&self.note) {
            return Err(ActionError::Invalid);
        }
        compute(currency("GBP")?, &self.lines, false)?;
        Ok(())
    }
}

/// Replace the note and lines of a draft invoice. An issued invoice is refused.
pub struct Save;

impl Action for Save {
    const NAME: &'static str = "finance.invoice_save";
    const CAPABILITY: &'static str = "finance.edit";
    const AUTHORITY: AuthorityKind = AuthorityKind::Session;
    const CHANGES_ACCESS: bool = false;
    type Input = InvoiceInput;
    type Output = Uuid;

    async fn authorize(
        access: &Access,
        input: &InvoiceInput,
        tx: &mut Tx<'_>,
    ) -> Result<Scope, ActionError> {
        let company = actor_company(access.actor, tx).await?;
        let invoice = lock(tx, company, input.id).await?;
        if !access.covers(invoice.owner, tx).await? {
            return Err(ActionError::Denied);
        }
        if invoice.status != "draft" || invoice.kind != "invoice" {
            return Err(ActionError::Conflict);
        }
        Ok(access.scope)
    }

    async fn execute(
        access: &Access,
        input: InvoiceInput,
        tx: &mut Tx<'_>,
    ) -> Result<(Uuid, Vec<Event>), ActionError> {
        let company = actor_company(access.actor, tx).await?;
        let invoice = lock(tx, company, input.id).await?;
        let totals = compute(
            currency(&invoice.currency)?,
            &input.lines,
            invoice.reverse_charge,
        )?;
        sqlx::query("DELETE FROM finance_invoice_line WHERE invoice_id=$1")
            .bind(input.id)
            .execute(&mut **tx)
            .await?;
        sqlx::query(
            "UPDATE finance_invoice SET note=$1, net_minor=$2, vat_minor=$3, gross_minor=$4,
             updated_at=now() WHERE id=$5",
        )
        .bind(&input.note)
        .bind(totals.net_minor)
        .bind(totals.vat_minor)
        .bind(totals.gross_minor)
        .bind(input.id)
        .execute(&mut **tx)
        .await?;
        for (position, (line, total)) in input.lines.iter().zip(&totals.lines).enumerate() {
            sqlx::query(
                "INSERT INTO finance_invoice_line
                 (id, created_by, invoice_id, position, description, quantity_milli,
                  unit_price_minor, vat_bp, net_minor, vat_minor)
                 VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9,$10)",
            )
            .bind(Uuid::now_v7())
            .bind(access.actor)
            .bind(input.id)
            .bind(i32::try_from(position).map_err(|_| ActionError::Invalid)?)
            .bind(line.description.trim())
            .bind(line.quantity_milli)
            .bind(line.unit_price_minor)
            .bind(i32::try_from(line.vat_bp).map_err(|_| ActionError::Invalid)?)
            .bind(total.net_minor)
            .bind(total.vat_minor)
            .execute(&mut **tx)
            .await?;
        }
        Ok((
            input.id,
            vec![Event {
                kind: "invoice.saved",
                subject: input.id,
            }],
        ))
    }
}

#[derive(Deserialize, Debug, Clone)]
#[serde(deny_unknown_fields)]
pub struct IssueInput {
    pub id: Uuid,
    /// `YYYY-MM-DD`, not before today in the company's timezone.
    pub due_on: String,
}

impl Validate for IssueInput {
    fn validate(&self) -> Result<(), ActionError> {
        if self.id.is_nil() || dates::parse(&self.due_on).is_none() {
            return Err(ActionError::Invalid);
        }
        Ok(())
    }
}

/// Take the next number for this company and kind. The counter row is locked until the
/// transaction ends, so two issues at once never get the same number, and a rolled-back
/// issue never uses one up.
async fn next_number(tx: &mut Tx<'_>, company: Uuid, kind: &str) -> Result<String, ActionError> {
    let taken: i64 = sqlx::query_scalar("SELECT finance_next_number($1,$2)")
        .bind(company)
        .bind(kind)
        .fetch_one(&mut **tx)
        .await?;
    let prefix = if kind == "credit" { "CN" } else { "INV" };
    Ok(format!("{prefix}-{taken:06}"))
}

async fn today(tx: &mut Tx<'_>, company: Uuid) -> Result<String, ActionError> {
    Ok(sqlx::query_scalar(
        "SELECT (now() AT TIME ZONE timezone)::date::text FROM company WHERE id=$1",
    )
    .bind(company)
    .fetch_one(&mut **tx)
    .await?)
}

/// Give a draft invoice its number and make it final. Returns the number.
pub struct Issue;

impl Action for Issue {
    const NAME: &'static str = "finance.invoice_issue";
    const CAPABILITY: &'static str = "finance.edit";
    const AUTHORITY: AuthorityKind = AuthorityKind::Session;
    const CHANGES_ACCESS: bool = false;
    type Input = IssueInput;
    type Output = String;

    async fn authorize(
        access: &Access,
        input: &IssueInput,
        tx: &mut Tx<'_>,
    ) -> Result<Scope, ActionError> {
        let company = actor_company(access.actor, tx).await?;
        let invoice = lock(tx, company, input.id).await?;
        if !access.covers(invoice.owner, tx).await? {
            return Err(ActionError::Denied);
        }
        if invoice.status != "draft" {
            return Err(ActionError::Conflict);
        }
        Ok(access.scope)
    }

    async fn execute(
        access: &Access,
        input: IssueInput,
        tx: &mut Tx<'_>,
    ) -> Result<(String, Vec<Event>), ActionError> {
        let company = actor_company(access.actor, tx).await?;
        let today = today(tx, company).await?;
        let due_ok: bool = sqlx::query_scalar("SELECT $1::text::date >= $2::text::date")
            .bind(&input.due_on)
            .bind(&today)
            .fetch_one(&mut **tx)
            .await?;
        if !due_ok {
            return Err(ActionError::Invalid);
        }
        // An erased customer's details are gone, so a bill cannot be made out to them.
        let erased: bool = sqlx::query_scalar(
            "SELECT c.erased_at IS NOT NULL FROM finance_invoice i
             JOIN finance_customer c ON c.id = i.customer_id WHERE i.id = $1",
        )
        .bind(input.id)
        .fetch_one(&mut **tx)
        .await?;
        if erased {
            return Err(ActionError::Conflict);
        }
        let number = next_number(tx, company, "invoice").await?;
        // Keep the customer's details as they are today; a later edit must not rewrite a bill.
        sqlx::query(
            "UPDATE finance_invoice i SET status='issued', number=$1, issued_on=$2::text::date,
             due_on=$3::text::date, updated_at=now(),
             bill_to = c.name || E'\\n' || c.address
                       || CASE WHEN c.vat_number IS NULL THEN '' ELSE E'\\nVAT ' || c.vat_number END
             FROM finance_customer c WHERE i.id=$4 AND c.id=i.customer_id",
        )
        .bind(&number)
        .bind(&today)
        .bind(&input.due_on)
        .bind(input.id)
        .execute(&mut **tx)
        .await?;
        Ok((
            number,
            vec![Event {
                kind: "invoice.issued",
                subject: input.id,
            }],
        ))
    }
}

#[derive(Deserialize, Debug, Clone)]
#[serde(deny_unknown_fields)]
pub struct CreditInput {
    pub invoice: Uuid,
}

impl Validate for CreditInput {
    fn validate(&self) -> Result<(), ActionError> {
        if self.invoice.is_nil() {
            return Err(ActionError::Invalid);
        }
        Ok(())
    }
}

/// Reverse an issued invoice in full with a numbered credit record. Once per invoice.
pub struct Credit;

impl Action for Credit {
    const NAME: &'static str = "finance.invoice_credit";
    const CAPABILITY: &'static str = "finance.edit";
    const AUTHORITY: AuthorityKind = AuthorityKind::Session;
    const CHANGES_ACCESS: bool = false;
    type Input = CreditInput;
    type Output = Uuid;

    async fn authorize(
        access: &Access,
        input: &CreditInput,
        tx: &mut Tx<'_>,
    ) -> Result<Scope, ActionError> {
        let company = actor_company(access.actor, tx).await?;
        let invoice = lock(tx, company, input.invoice).await?;
        if !access.covers(invoice.owner, tx).await? {
            return Err(ActionError::Denied);
        }
        if invoice.status != "issued" || invoice.kind != "invoice" {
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
        Ok(access.scope)
    }

    async fn execute(
        access: &Access,
        input: CreditInput,
        tx: &mut Tx<'_>,
    ) -> Result<(Uuid, Vec<Event>), ActionError> {
        let company = actor_company(access.actor, tx).await?;
        let number = next_number(tx, company, "credit").await?;
        let id = Uuid::now_v7();
        // Built as a draft, then issued in the same step, so its lines can be written.
        sqlx::query(
            "INSERT INTO finance_invoice
             (id, created_by, company_id, owner_id, customer_id, kind, credits_invoice_id, currency,
              reverse_charge, note, net_minor, vat_minor, gross_minor)
             SELECT $1, $2, company_id, owner_id, customer_id, 'credit', id, currency,
                    reverse_charge, '', -net_minor, -vat_minor, -gross_minor
             FROM finance_invoice WHERE id=$3",
        )
        .bind(id)
        .bind(access.actor)
        .bind(input.invoice)
        .execute(&mut **tx)
        .await?;
        sqlx::query(
            "INSERT INTO finance_invoice_line
             (id, created_by, invoice_id, position, description, quantity_milli,
              unit_price_minor, vat_bp, net_minor, vat_minor)
             SELECT gen_random_uuid(), $1, $2, position, description, quantity_milli,
                    unit_price_minor, vat_bp, -net_minor, -vat_minor
             FROM finance_invoice_line WHERE invoice_id=$3",
        )
        .bind(access.actor)
        .bind(id)
        .bind(input.invoice)
        .execute(&mut **tx)
        .await?;
        let today = today(tx, company).await?;
        sqlx::query(
            "UPDATE finance_invoice c SET status='issued', number=$1, issued_on=$2::text::date,
             due_on=$2::text::date, bill_to=o.bill_to, updated_at=now()
             FROM finance_invoice o WHERE c.id=$3 AND o.id=$4",
        )
        .bind(&number)
        .bind(&today)
        .bind(id)
        .bind(input.invoice)
        .execute(&mut **tx)
        .await?;
        Ok((
            id,
            vec![Event {
                kind: "invoice.credited",
                subject: input.invoice,
            }],
        ))
    }
}
