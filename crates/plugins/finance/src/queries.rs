//! Reads. Every query resolves the caller's scope first and filters in SQL.
//! Status and balance are worked out here from the invoice and its payments, never stored.
use crate::pdf::{Brand, DocLine, InvoiceDoc, Labels, render_invoice};
use crate::totals::Currency;
use backbone_core::actions::{Access, ActionError, Ctx, Scope, Tx, authorize_read};
use backbone_core::brand::Kit;
use serde::{Deserialize, Serialize};
use sqlx::{PgPool, Row};
use uuid::Uuid;

type PdfRow = (
    Uuid,
    String,
    String,
    Option<String>,
    Option<String>,
    Option<String>,
    String,
    bool,
    Option<String>,
    String,
    i64,
    i64,
    i64,
);

/// An issued invoice of one company, with the person who owns it. Drafts are refused: a
/// draft has no number and no frozen customer details, so it is not a document yet.
pub(crate) async fn load_doc(
    tx: &mut Tx<'_>,
    company: Uuid,
    id: Uuid,
) -> Result<(Uuid, InvoiceDoc), ActionError> {
    let row: PdfRow = sqlx::query_as(
        "SELECT owner_id, status, kind, number, issued_on::text, due_on::text, currency,
                reverse_charge, bill_to, note, net_minor, vat_minor, gross_minor
         FROM finance_invoice WHERE id=$1 AND company_id=$2",
    )
    .bind(id)
    .bind(company)
    .fetch_optional(&mut **tx)
    .await?
    .ok_or(ActionError::NotFound)?;
    let (owner, status, kind, number, issued_on, due_on, cur, reverse_charge, bill_to, note) = (
        row.0, row.1, row.2, row.3, row.4, row.5, row.6, row.7, row.8, row.9,
    );
    let (Some(number), Some(issued_on), Some(due_on), Some(bill_to)) =
        (number, issued_on, due_on, bill_to)
    else {
        return Err(ActionError::Conflict);
    };
    if status != "issued" {
        return Err(ActionError::Conflict);
    }
    let lines: Vec<(String, i64, i64, i32, i64)> = sqlx::query_as(
        "SELECT description, quantity_milli, unit_price_minor, vat_bp, net_minor
         FROM finance_invoice_line WHERE invoice_id=$1 ORDER BY position",
    )
    .bind(id)
    .fetch_all(&mut **tx)
    .await?;
    Ok((
        owner,
        InvoiceDoc {
            credit: kind == "credit",
            number,
            issued_on,
            due_on,
            currency: Currency::parse(&cur).ok_or(ActionError::Storage)?,
            reverse_charge,
            bill_to,
            note,
            lines: lines
                .into_iter()
                .map(|l| DocLine {
                    description: l.0,
                    quantity_milli: l.1,
                    unit_price_minor: l.2,
                    vat_bp: l.3,
                    net_minor: l.4,
                })
                .collect(),
            net_minor: row.10,
            vat_minor: row.11,
            gross_minor: row.12,
        },
    ))
}

/// The company's display name and accent colour on top of the brand kit.
pub(crate) async fn brand_for(
    tx: &mut Tx<'_>,
    company: Uuid,
    kit: &Kit,
) -> Result<Brand, ActionError> {
    let (name, accent): (String, Option<String>) = sqlx::query_as(
        "SELECT COALESCE(bo.display_name, c.name), bo.accent_colour
         FROM company c LEFT JOIN brand_override bo ON bo.company_id = c.id WHERE c.id=$1",
    )
    .bind(company)
    .fetch_one(&mut **tx)
    .await?;
    let palette = kit
        .print_palette(accent.as_deref())
        .or_else(|_| kit.print_palette(None))
        .map_err(|_| ActionError::Storage)?;
    let name = if name.trim().is_empty() {
        kit.effective_name(None).to_owned()
    } else {
        name
    };
    Ok(Brand {
        name,
        palette,
        labels: Labels::from_kit(kit)?,
    })
}

/// Render in a blocking task so a large document never stalls the async runtime.
pub(crate) async fn render(doc: InvoiceDoc, brand: Brand) -> Result<Vec<u8>, ActionError> {
    tokio::task::spawn_blocking(move || render_invoice(&doc, &brand))
        .await
        .map_err(|_| ActionError::Storage)?
}

/// The PDF of an issued invoice or credit note, alongside its assigned number, read in one
/// authorized transaction. The caller needs `finance.view`, and the invoice must belong to
/// their company and to someone their scope covers. A draft gives `Conflict`; another
/// company's invoice is not found.
pub async fn invoice_pdf_with_number(
    ctx: &Ctx<'_>,
    invoice_id: Uuid,
    kit: &Kit,
) -> Result<(String, Vec<u8>), ActionError> {
    let mut tx = ctx.pool.begin().await?;
    let access = authorize_read(ctx, "finance", "finance.view", &mut tx).await?;
    let company = access.company_id(&mut tx).await?;
    let (owner, doc) = load_doc(&mut tx, company, invoice_id).await?;
    if !access.covers(owner, &mut tx).await? {
        return Err(ActionError::Denied);
    }
    let brand = brand_for(&mut tx, company, kit).await?;
    tx.commit().await?;
    let number = doc.number.clone();
    let pdf = render(doc, brand).await?;
    Ok((number, pdf))
}

/// The PDF of an issued invoice or credit note. The caller needs `finance.view`, and the
/// invoice must belong to their company and to someone their scope covers. A draft gives
/// `Conflict`; another company's invoice is not found.
pub async fn invoice_pdf(
    ctx: &Ctx<'_>,
    invoice_id: Uuid,
    kit: &Kit,
) -> Result<Vec<u8>, ActionError> {
    invoice_pdf_with_number(ctx, invoice_id, kit)
        .await
        .map(|(_, pdf)| pdf)
}

/// The company that owns an invoice, for the delivery job, which has no session.
pub(crate) async fn invoice_company(pool: &PgPool, invoice: Uuid) -> Result<Uuid, ActionError> {
    sqlx::query_scalar("SELECT company_id FROM finance_invoice WHERE id=$1")
        .bind(invoice)
        .fetch_optional(pool)
        .await?
        .ok_or(ActionError::NotFound)
}

const LIMIT: i64 = 200;

/// Money still owing: the total less every payment recorded.
pub(crate) const BALANCE: &str =
    "(i.gross_minor - COALESCE((SELECT sum(p.amount_minor) FROM finance_payment p
    WHERE p.invoice_id = i.id), 0))::bigint";
const PAID: &str = "COALESCE((SELECT sum(p.amount_minor) FROM finance_payment p
    WHERE p.invoice_id = i.id), 0)::bigint";
pub(crate) const CREDITED: &str =
    "EXISTS (SELECT 1 FROM finance_invoice k WHERE k.credits_invoice_id = i.id)";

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

#[derive(Serialize, Debug, Clone, PartialEq, Eq)]
pub struct CustomerRow {
    pub id: Uuid,
    pub name: String,
    pub email: Option<String>,
    pub country: String,
    pub reverse_charge: bool,
}

/// Customers the caller may see (own, team or all by the customer's owner), by name, at most 200.
pub async fn list_customers(ctx: &Ctx<'_>) -> Result<Vec<CustomerRow>, ActionError> {
    let mut tx = ctx.pool.begin().await?;
    let access = authorize_read(ctx, "finance", "finance.view", &mut tx).await?;
    let rows = sqlx::query(
        "SELECT i.id, i.name, i.email, i.country, i.reverse_charge
         FROM finance_customer i JOIN person me ON me.id = $1 AND me.company_id = i.company_id
         WHERE ($2 = 'all' OR i.owner_id = $1
           OR ($2 = 'team' AND EXISTS (
                SELECT 1 FROM active_team_member a JOIN active_team_member b USING (team_id)
                WHERE a.person_id = $1 AND b.person_id = i.owner_id)))
         ORDER BY lower(i.name), i.id LIMIT 200",
    )
    .bind(access.actor)
    .bind(scope_name(access.scope))
    .fetch_all(&mut *tx)
    .await?;
    tx.commit().await?;
    rows.into_iter()
        .map(|r| {
            Ok(CustomerRow {
                id: r.try_get("id")?,
                name: r.try_get("name")?,
                email: r.try_get("email")?,
                country: r.try_get("country")?,
                reverse_charge: r.try_get("reverse_charge")?,
            })
        })
        .collect::<Result<_, sqlx::Error>>()
        .map_err(Into::into)
}

#[derive(Serialize, Debug, Clone, PartialEq, Eq)]
pub struct EstimateRow {
    pub id: Uuid,
    pub customer_name: String,
    pub currency: String,
    pub gross_minor: i64,
    pub status: String,
    /// `YYYY-MM-DD`
    pub valid_until: Option<String>,
}

/// Estimates the caller may see, newest first, at most 200.
pub async fn list_estimates(ctx: &Ctx<'_>) -> Result<Vec<EstimateRow>, ActionError> {
    let mut tx = ctx.pool.begin().await?;
    let access = authorize_read(ctx, "finance", "finance.view", &mut tx).await?;
    let rows = sqlx::query(
        "SELECT i.id, c.name, i.currency, i.gross_minor, i.status, i.valid_until::text AS valid_until
         FROM finance_estimate i
         JOIN finance_customer c ON c.id = i.customer_id
         JOIN person me ON me.id = $1 AND me.company_id = i.company_id
         WHERE ($2 = 'all' OR i.owner_id = $1
           OR ($2 = 'team' AND EXISTS (
                SELECT 1 FROM active_team_member a JOIN active_team_member b USING (team_id)
                WHERE a.person_id = $1 AND b.person_id = i.owner_id)))
         ORDER BY i.created_at DESC, i.id DESC LIMIT 200",
    )
    .bind(access.actor)
    .bind(scope_name(access.scope))
    .fetch_all(&mut *tx)
    .await?;
    tx.commit().await?;
    rows.iter()
        .map(|r| {
            Ok(EstimateRow {
                id: r.try_get("id")?,
                customer_name: r.try_get("name")?,
                currency: r.try_get("currency")?,
                gross_minor: r.try_get("gross_minor")?,
                status: r.try_get("status")?,
                valid_until: r.try_get("valid_until")?,
            })
        })
        .collect::<Result<_, sqlx::Error>>()
        .map_err(Into::into)
}

#[derive(Serialize, Debug, Clone, PartialEq, Eq)]
pub struct LineRow {
    pub description: String,
    pub quantity_milli: i64,
    pub unit_price_minor: i64,
    pub vat_bp: i32,
    pub net_minor: i64,
}

#[derive(Serialize, Debug, Clone, PartialEq, Eq)]
pub struct InvoiceDetail {
    pub row: InvoiceRow,
    pub customer_name: String,
    pub credit: bool,
    pub reverse_charge: bool,
    pub note: String,
    pub net_minor: i64,
    pub vat_minor: i64,
    pub lines: Vec<LineRow>,
}

/// One invoice with its lines. One the caller may not see, or from another company, is `NotFound`.
pub async fn invoice_detail(ctx: &Ctx<'_>, invoice: Uuid) -> Result<InvoiceDetail, ActionError> {
    let mut tx = ctx.pool.begin().await?;
    let access = authorize_read(ctx, "finance", "finance.view", &mut tx).await?;
    let row = fetch(&access, &mut tx, None, None, Some(invoice))
        .await?
        .into_iter()
        .next()
        .ok_or(ActionError::NotFound)?;
    let head = sqlx::query(
        "SELECT c.name, i.kind, i.reverse_charge, i.note, i.net_minor, i.vat_minor
         FROM finance_invoice i JOIN finance_customer c ON c.id = i.customer_id WHERE i.id = $1",
    )
    .bind(invoice)
    .fetch_one(&mut *tx)
    .await?;
    let lines = sqlx::query(
        "SELECT description, quantity_milli, unit_price_minor, vat_bp, net_minor
         FROM finance_invoice_line WHERE invoice_id = $1 ORDER BY position",
    )
    .bind(invoice)
    .fetch_all(&mut *tx)
    .await?;
    tx.commit().await?;
    let kind: String = head.try_get("kind")?;
    Ok(InvoiceDetail {
        row,
        customer_name: head.try_get("name")?,
        credit: kind == "credit",
        reverse_charge: head.try_get("reverse_charge")?,
        note: head.try_get("note")?,
        net_minor: head.try_get("net_minor")?,
        vat_minor: head.try_get("vat_minor")?,
        lines: lines
            .iter()
            .map(|r| {
                Ok(LineRow {
                    description: r.try_get("description")?,
                    quantity_milli: r.try_get("quantity_milli")?,
                    unit_price_minor: r.try_get("unit_price_minor")?,
                    vat_bp: r.try_get("vat_bp")?,
                    net_minor: r.try_get("net_minor")?,
                })
            })
            .collect::<Result<_, sqlx::Error>>()?,
    })
}

#[derive(Serialize, Debug, Clone, PartialEq, Eq)]
pub struct CustomerDetail {
    pub id: Uuid,
    pub name: String,
    pub email: Option<String>,
    pub address: String,
    pub country: String,
    pub vat_number: Option<String>,
    pub reverse_charge: bool,
    /// The customer's details were erased on request; the record can no longer be edited.
    pub erased: bool,
}

/// One customer to edit. One the caller may not see, or from another company, is `NotFound`.
pub async fn customer_detail(ctx: &Ctx<'_>, id: Uuid) -> Result<CustomerDetail, ActionError> {
    let mut tx = ctx.pool.begin().await?;
    let access = authorize_read(ctx, "finance", "finance.view", &mut tx).await?;
    let r = sqlx::query(
        "SELECT i.id, i.name, i.email, i.address, i.country, i.vat_number, i.reverse_charge,
                i.erased_at IS NOT NULL AS erased
         FROM finance_customer i JOIN person me ON me.id = $1 AND me.company_id = i.company_id
         WHERE i.id = $3 AND ($2 = 'all' OR i.owner_id = $1
           OR ($2 = 'team' AND EXISTS (
                SELECT 1 FROM active_team_member a JOIN active_team_member b USING (team_id)
                WHERE a.person_id = $1 AND b.person_id = i.owner_id)))",
    )
    .bind(access.actor)
    .bind(scope_name(access.scope))
    .bind(id)
    .fetch_optional(&mut *tx)
    .await?
    .ok_or(ActionError::NotFound)?;
    tx.commit().await?;
    Ok(CustomerDetail {
        id: r.try_get("id")?,
        name: r.try_get("name")?,
        email: r.try_get("email")?,
        address: r.try_get("address")?,
        country: r.try_get("country")?,
        vat_number: r.try_get("vat_number")?,
        reverse_charge: r.try_get("reverse_charge")?,
        erased: r.try_get("erased")?,
    })
}

/// One invoice row of the export: id, kind, status, number, currency, total, bill-to.
type ExportInvoice = (
    Uuid,
    String,
    String,
    Option<String>,
    String,
    i64,
    Option<String>,
);

/// Maximum rows returned per section of a customer export before refusing with `TooLarge`.
const EXPORT_ROW_LIMIT: i64 = 10_000;

/// Everything held about one customer, for a request to see their data: the customer
/// record, estimates, invoices with their bill-to copy, and the addresses emails went to.
/// All reads happen inside one authorized, company-scoped transaction.
/// One the caller may not see, or from another company, is `NotFound`.
pub async fn customer_export(ctx: &Ctx<'_>, id: Uuid) -> Result<serde_json::Value, ActionError> {
    use serde_json::json;
    let mut tx = ctx.pool.begin().await?;
    let access = authorize_read(ctx, "finance", "finance.view", &mut tx).await?;
    let company = access.company_id(&mut tx).await?;
    let r = sqlx::query(
        "SELECT i.id, i.name, i.email, i.address, i.country, i.vat_number, i.reverse_charge,
                i.erased_at IS NOT NULL AS erased
         FROM finance_customer i
         WHERE i.id = $3 AND i.company_id = $4 AND ($2 = 'all' OR i.owner_id = $1
           OR ($2 = 'team' AND EXISTS (
                SELECT 1 FROM active_team_member a JOIN active_team_member b USING (team_id)
                WHERE a.person_id = $1 AND b.person_id = i.owner_id)))",
    )
    .bind(access.actor)
    .bind(scope_name(access.scope))
    .bind(id)
    .bind(company)
    .fetch_optional(&mut *tx)
    .await?
    .ok_or(ActionError::NotFound)?;
    let customer = CustomerDetail {
        id: r.try_get("id")?,
        name: r.try_get("name")?,
        email: r.try_get("email")?,
        address: r.try_get("address")?,
        country: r.try_get("country")?,
        vat_number: r.try_get("vat_number")?,
        reverse_charge: r.try_get("reverse_charge")?,
        erased: r.try_get("erased")?,
    };
    let fetch_cap = EXPORT_ROW_LIMIT + 1;
    let estimates: Vec<(Uuid, String, String, i64, Option<String>, String)> = sqlx::query_as(
        "SELECT id, status, currency, gross_minor, valid_until::text, note
         FROM finance_estimate WHERE company_id = $1 AND customer_id = $2
         ORDER BY created_at, id LIMIT $3",
    )
    .bind(company)
    .bind(id)
    .bind(fetch_cap)
    .fetch_all(&mut *tx)
    .await?;
    if estimates.len() as i64 > EXPORT_ROW_LIMIT {
        return Err(ActionError::TooLarge);
    }
    let invoices: Vec<ExportInvoice> = sqlx::query_as(
        "SELECT id, kind, status, number, currency, gross_minor, bill_to
         FROM finance_invoice WHERE company_id = $1 AND customer_id = $2
         ORDER BY created_at, id LIMIT $3",
    )
    .bind(company)
    .bind(id)
    .bind(fetch_cap)
    .fetch_all(&mut *tx)
    .await?;
    if invoices.len() as i64 > EXPORT_ROW_LIMIT {
        return Err(ActionError::TooLarge);
    }
    let emails: Vec<(Uuid, String, String, String)> = sqlx::query_as(
        "SELECT e.id, e.invoice_id::text, e.to_address, e.status
         FROM finance_invoice_email e JOIN finance_invoice i ON i.id = e.invoice_id
         WHERE i.company_id = $1 AND i.customer_id = $2
         ORDER BY e.created_at, e.id LIMIT $3",
    )
    .bind(company)
    .bind(id)
    .bind(fetch_cap)
    .fetch_all(&mut *tx)
    .await?;
    if emails.len() as i64 > EXPORT_ROW_LIMIT {
        return Err(ActionError::TooLarge);
    }
    tx.commit().await?;
    Ok(json!({
        "customer": customer,
        "estimates": estimates.iter().map(|e| json!({
            "id": e.0, "status": e.1, "currency": e.2, "total_minor": e.3,
            "valid_until": e.4, "note": e.5,
        })).collect::<Vec<_>>(),
        "invoices": invoices.iter().map(|i| json!({
            "id": i.0, "kind": i.1, "status": i.2, "number": i.3, "currency": i.4,
            "total_minor": i.5, "bill_to": i.6,
        })).collect::<Vec<_>>(),
        "emails": emails.iter().map(|e| json!({
            "id": e.0, "invoice": e.1, "to": e.2, "status": e.3,
        })).collect::<Vec<_>>(),
    }))
}

#[derive(Serialize, Debug, Clone, PartialEq, Eq)]
pub struct EstimateDetail {
    pub id: Uuid,
    pub customer: Uuid,
    pub currency: String,
    pub status: String,
    /// `YYYY-MM-DD`
    pub valid_until: Option<String>,
    pub note: String,
    pub lines: Vec<LineRow>,
}

/// One estimate with its lines, for editing. One the caller may not see is `NotFound`.
pub async fn estimate_detail(ctx: &Ctx<'_>, id: Uuid) -> Result<EstimateDetail, ActionError> {
    let mut tx = ctx.pool.begin().await?;
    let access = authorize_read(ctx, "finance", "finance.view", &mut tx).await?;
    let r = sqlx::query(
        "SELECT i.id, i.customer_id, i.currency, i.status, i.valid_until::text AS valid_until, i.note
         FROM finance_estimate i JOIN person me ON me.id = $1 AND me.company_id = i.company_id
         WHERE i.id = $3 AND ($2 = 'all' OR i.owner_id = $1
           OR ($2 = 'team' AND EXISTS (
                SELECT 1 FROM active_team_member a JOIN active_team_member b USING (team_id)
                WHERE a.person_id = $1 AND b.person_id = i.owner_id)))",
    )
    .bind(access.actor)
    .bind(scope_name(access.scope))
    .bind(id)
    .fetch_optional(&mut *tx)
    .await?
    .ok_or(ActionError::NotFound)?;
    let lines = sqlx::query(
        "SELECT description, quantity_milli, unit_price_minor, vat_bp, net_minor
         FROM finance_estimate_line WHERE estimate_id = $1 ORDER BY position",
    )
    .bind(id)
    .fetch_all(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(EstimateDetail {
        id: r.try_get("id")?,
        customer: r.try_get("customer_id")?,
        currency: r.try_get("currency")?,
        status: r.try_get("status")?,
        valid_until: r.try_get("valid_until")?,
        note: r.try_get("note")?,
        lines: lines
            .iter()
            .map(|r| {
                Ok(LineRow {
                    description: r.try_get("description")?,
                    quantity_milli: r.try_get("quantity_milli")?,
                    unit_price_minor: r.try_get("unit_price_minor")?,
                    vat_bp: r.try_get("vat_bp")?,
                    net_minor: r.try_get("net_minor")?,
                })
            })
            .collect::<Result<_, sqlx::Error>>()?,
    })
}

#[derive(Serialize, Debug, Clone, PartialEq, Eq)]
pub struct RecurringRow {
    pub id: Uuid,
    pub customer_name: String,
    pub currency: String,
    pub frequency: String,
    /// `YYYY-MM-DD`
    pub next_run_on: String,
    pub active: bool,
}

/// Recurring templates the caller may see, newest first.
pub async fn list_recurring(ctx: &Ctx<'_>) -> Result<Vec<RecurringRow>, ActionError> {
    let mut tx = ctx.pool.begin().await?;
    let access = authorize_read(ctx, "finance", "finance.view", &mut tx).await?;
    let rows = sqlx::query(
        "SELECT r.id, c.name, r.currency, r.frequency, r.next_run_on::text AS next_run_on, r.active
         FROM finance_recurring r
         JOIN finance_customer c ON c.id = r.customer_id
         JOIN person me ON me.id = $1 AND me.company_id = r.company_id
         WHERE ($2 = 'all' OR r.owner_id = $1
           OR ($2 = 'team' AND EXISTS (
                SELECT 1 FROM active_team_member a JOIN active_team_member b USING (team_id)
                WHERE a.person_id = $1 AND b.person_id = r.owner_id)))
         ORDER BY r.created_at DESC, r.id DESC LIMIT 200",
    )
    .bind(access.actor)
    .bind(scope_name(access.scope))
    .fetch_all(&mut *tx)
    .await?;
    tx.commit().await?;
    rows.iter()
        .map(|r| {
            Ok(RecurringRow {
                id: r.try_get("id")?,
                customer_name: r.try_get("name")?,
                currency: r.try_get("currency")?,
                frequency: r.try_get("frequency")?,
                next_run_on: r.try_get("next_run_on")?,
                active: r.try_get("active")?,
            })
        })
        .collect::<Result<_, sqlx::Error>>()
        .map_err(Into::into)
}

#[derive(Serialize, Debug, Clone, PartialEq, Eq)]
pub struct RecurringDetail {
    pub id: Uuid,
    pub customer: Uuid,
    pub currency: String,
    pub frequency: String,
    pub next_run_on: String,
    pub ends_on: Option<String>,
    pub active: bool,
    pub due_in_days: i32,
    pub note: String,
    pub lines: Vec<LineRow>,
}

/// One template with its lines, for editing. One the caller may not see is `NotFound`.
pub async fn recurring_detail(ctx: &Ctx<'_>, id: Uuid) -> Result<RecurringDetail, ActionError> {
    let mut tx = ctx.pool.begin().await?;
    let access = authorize_read(ctx, "finance", "finance.view", &mut tx).await?;
    let r = sqlx::query(
        "SELECT r.id, r.customer_id, r.currency, r.frequency, r.next_run_on::text AS next_run_on,
                r.ends_on::text AS ends_on, r.active, r.due_in_days, r.note
         FROM finance_recurring r JOIN person me ON me.id = $1 AND me.company_id = r.company_id
         WHERE r.id = $3 AND ($2 = 'all' OR r.owner_id = $1
           OR ($2 = 'team' AND EXISTS (
                SELECT 1 FROM active_team_member a JOIN active_team_member b USING (team_id)
                WHERE a.person_id = $1 AND b.person_id = r.owner_id)))",
    )
    .bind(access.actor)
    .bind(scope_name(access.scope))
    .bind(id)
    .fetch_optional(&mut *tx)
    .await?
    .ok_or(ActionError::NotFound)?;
    let lines = sqlx::query(
        "SELECT description, quantity_milli, unit_price_minor, vat_bp
         FROM finance_recurring_line WHERE recurring_id = $1 ORDER BY position",
    )
    .bind(id)
    .fetch_all(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(RecurringDetail {
        id: r.try_get("id")?,
        customer: r.try_get("customer_id")?,
        currency: r.try_get("currency")?,
        frequency: r.try_get("frequency")?,
        next_run_on: r.try_get("next_run_on")?,
        ends_on: r.try_get("ends_on")?,
        active: r.try_get("active")?,
        due_in_days: r.try_get("due_in_days")?,
        note: r.try_get("note")?,
        lines: lines
            .iter()
            .map(|r| {
                Ok(LineRow {
                    description: r.try_get("description")?,
                    quantity_milli: r.try_get("quantity_milli")?,
                    unit_price_minor: r.try_get("unit_price_minor")?,
                    vat_bp: r.try_get("vat_bp")?,
                    net_minor: 0,
                })
            })
            .collect::<Result<_, sqlx::Error>>()?,
    })
}
