//! Reads. Every read checks the caller's permission, company and scope first.
use crate::pdf::{Brand, DocLine, InvoiceDoc, render_invoice};
use crate::totals::Currency;
use backbone_core::actions::{ActionError, Ctx, Tx, authorize_read};
use backbone_core::brand::Kit;
use sqlx::PgPool;
use uuid::Uuid;

type InvoiceRow = (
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
    let row: InvoiceRow = sqlx::query_as(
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
    Ok(Brand { name, palette })
}

/// Render in a blocking task so a large document never stalls the async runtime.
pub(crate) async fn render(doc: InvoiceDoc, brand: Brand) -> Result<Vec<u8>, ActionError> {
    tokio::task::spawn_blocking(move || render_invoice(&doc, &brand))
        .await
        .map_err(|_| ActionError::Storage)?
}

/// The PDF of an issued invoice or credit note. The caller needs `finance.view`, and the
/// invoice must belong to their company and to someone their scope covers. A draft gives
/// `Conflict`; another company's invoice is not found.
pub async fn invoice_pdf(
    ctx: &Ctx<'_>,
    invoice_id: Uuid,
    kit: &Kit,
) -> Result<Vec<u8>, ActionError> {
    let mut tx = ctx.pool.begin().await?;
    let access = authorize_read(ctx, "finance", "finance.view", &mut tx).await?;
    let company = access.company_id(&mut tx).await?;
    let (owner, doc) = load_doc(&mut tx, company, invoice_id).await?;
    if !access.covers(owner, &mut tx).await? {
        return Err(ActionError::Denied);
    }
    let brand = brand_for(&mut tx, company, kit).await?;
    tx.commit().await?;
    render(doc, brand).await
}

/// The company that owns an invoice, for the delivery job, which has no session.
pub(crate) async fn invoice_company(pool: &PgPool, invoice: Uuid) -> Result<Uuid, ActionError> {
    sqlx::query_scalar("SELECT company_id FROM finance_invoice WHERE id=$1")
        .bind(invoice)
        .fetch_optional(pool)
        .await?
        .ok_or(ActionError::NotFound)
}
