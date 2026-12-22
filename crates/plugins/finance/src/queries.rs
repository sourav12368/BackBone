//! Reads. Every query resolves the caller's scope first and filters in SQL.
//! Status and balance are worked out here from the invoice and its payments, never stored.
use backbone_core::actions::{Access, ActionError, Ctx, Scope, Tx, authorize_read};
use serde::{Deserialize, Serialize};
use sqlx::Row;
use uuid::Uuid;

const LIMIT: i64 = 200;

/// Money still owing: the total less every payment recorded.
const BALANCE: &str = "(i.gross_minor - COALESCE((SELECT sum(p.amount_minor) FROM finance_payment p
    WHERE p.invoice_id = i.id), 0))::bigint";
const PAID: &str = "COALESCE((SELECT sum(p.amount_minor) FROM finance_payment p
    WHERE p.invoice_id = i.id), 0)::bigint";
const CREDITED: &str = "EXISTS (SELECT 1 FROM finance_invoice k WHERE k.credits_invoice_id = i.id)";

/// An issued invoice with money owing, not credited, due before today in the company's
/// timezone (due today is not overdue). Needs `i` and `c` (company) in the query.
pub(crate) const OVERDUE_SQL: &str = "(i.kind = 'invoice' AND i.status = 'issued'
    AND i.due_on < (now() AT TIME ZONE c.timezone)::date
    AND NOT EXISTS (SELECT 1 FROM finance_invoice k WHERE k.credits_invoice_id = i.id)
    AND i.gross_minor > COALESCE((SELECT sum(p.amount_minor) FROM finance_payment p
        WHERE p.invoice_id = i.id), 0))";

/// Own, team or whole company by the invoice's owner. `$1` is the actor, `$2` the scope name.
pub(crate) const SCOPE_SQL: &str = "($2 = 'all' OR i.owner_id = $1
    OR ($2 = 'team' AND EXISTS (
        SELECT 1 FROM active_team_member a JOIN active_team_member b USING (team_id)
        WHERE a.person_id = $1 AND b.person_id = i.owner_id)))";

pub(crate) fn scope_name(scope: Scope) -> &'static str {
    match scope {
        Scope::Own => "own",
        Scope::Team => "team",
        Scope::All => "all",
    }
}

#[derive(Deserialize, Serialize, Debug, Clone, Copy, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Status {
    Draft,
    Unpaid,
    Overdue,
    Paid,
    Credited,
    /// A credit record itself.
    Credit,
}

impl Status {
    fn name(self) -> &'static str {
        match self {
            Status::Draft => "draft",
            Status::Unpaid => "unpaid",
            Status::Overdue => "overdue",
            Status::Paid => "paid",
            Status::Credited => "credited",
            Status::Credit => "credit",
        }
    }
}

#[derive(Deserialize, Debug, Clone, Default)]
#[serde(deny_unknown_fields)]
pub struct InvoiceFilter {
    pub status: Option<Status>,
    pub customer: Option<Uuid>,
}

#[derive(Serialize, Debug, Clone, PartialEq, Eq)]
pub struct InvoiceRow {
    pub id: Uuid,
    pub number: Option<String>,
    pub customer: Uuid,
    pub currency: String,
    pub gross_minor: i64,
    pub paid_minor: i64,
    pub balance_minor: i64,
    pub status: String,
    /// `YYYY-MM-DD`
    pub issued_on: Option<String>,
    /// `YYYY-MM-DD`
    pub due_on: Option<String>,
}

/// Invoices and credit records the caller may see, newest first, at most 200.
///
/// `own` sees invoices they own, `team` adds those owned by someone who shares a team
/// with them, `all` sees the whole company. Another company's invoices never appear.
pub async fn list_invoices(
    ctx: &Ctx<'_>,
    filter: InvoiceFilter,
) -> Result<Vec<InvoiceRow>, ActionError> {
    let mut tx = ctx.pool.begin().await?;
    let access = authorize_read(ctx, "finance", "finance.view", &mut tx).await?;
    let rows = fetch(&access, &mut tx, filter.status, filter.customer, None).await?;
    tx.commit().await?;
    Ok(rows)
}

/// One invoice with what has been paid and what is still owing. An invoice the caller
/// may not see, or that is in another company, is `NotFound`.
pub async fn get_balance(ctx: &Ctx<'_>, invoice: Uuid) -> Result<InvoiceRow, ActionError> {
    let mut tx = ctx.pool.begin().await?;
    let access = authorize_read(ctx, "finance", "finance.view", &mut tx).await?;
    let rows = fetch(&access, &mut tx, None, None, Some(invoice)).await?;
    tx.commit().await?;
    rows.into_iter().next().ok_or(ActionError::NotFound)
}

async fn fetch(
    access: &Access,
    tx: &mut Tx<'_>,
    status: Option<Status>,
    customer: Option<Uuid>,
    invoice: Option<Uuid>,
) -> Result<Vec<InvoiceRow>, ActionError> {
    let sql = format!(
        "SELECT * FROM (
           SELECT i.id, i.number, i.customer_id, i.currency, i.gross_minor,
                  CASE WHEN i.kind = 'credit' THEN 0 ELSE {PAID} END AS paid_minor,
                  CASE WHEN i.kind = 'credit' THEN 0 ELSE {BALANCE} END AS balance_minor,
                  CASE WHEN i.kind = 'credit' THEN 'credit'
                       WHEN i.status = 'draft' THEN 'draft'
                       WHEN {CREDITED} THEN 'credited'
                       WHEN {BALANCE} <= 0 THEN 'paid'
                       WHEN {OVERDUE_SQL} THEN 'overdue'
                       ELSE 'unpaid' END AS status,
                  i.issued_on::text AS issued_on, i.due_on::text AS due_on, i.created_at
           FROM finance_invoice i
           JOIN person me ON me.id = $1
           JOIN company c ON c.id = me.company_id
           WHERE i.company_id = c.id AND {SCOPE_SQL}
             AND ($3::uuid IS NULL OR i.customer_id = $3)
             AND ($4::uuid IS NULL OR i.id = $4)
         ) v
         WHERE ($5::text IS NULL OR v.status = $5)
         ORDER BY v.created_at DESC, v.id DESC
         LIMIT $6"
    );
    let rows = sqlx::query(sqlx::AssertSqlSafe(sql))
        .bind(access.actor)
        .bind(scope_name(access.scope))
        .bind(customer)
        .bind(invoice)
        .bind(status.map(Status::name))
        .bind(LIMIT)
        .fetch_all(&mut **tx)
        .await?;
    rows.iter()
        .map(|r| {
            Ok(InvoiceRow {
                id: r.try_get("id")?,
                number: r.try_get("number")?,
                customer: r.try_get("customer_id")?,
                currency: r.try_get("currency")?,
                gross_minor: r.try_get("gross_minor")?,
                paid_minor: r.try_get("paid_minor")?,
                balance_minor: r.try_get("balance_minor")?,
                status: r.try_get("status")?,
                issued_on: r.try_get("issued_on")?,
                due_on: r.try_get("due_on")?,
            })
        })
        .collect::<Result<_, sqlx::Error>>()
        .map_err(Into::into)
}
