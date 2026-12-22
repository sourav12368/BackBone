//! Screens for the web crate to render (decision 0039). Read-only for now: they list what the
//! caller may see through the same authorised queries as everything else.
use crate::pdf::money;
use crate::queries::{InvoiceFilter, Status, list_customers, list_invoices};
use crate::totals::Currency;
use backbone_core::actions::{ActionError, Ctx};
use backbone_core::screens::{Block, Cell, Screen, ScreenFuture};

fn status_label(status: &str) -> &'static str {
    match status {
        "draft" => "finance-status-draft",
        "overdue" => "finance-status-overdue",
        "paid" => "finance-status-paid",
        "credited" => "finance-status-credited",
        "credit" => "finance-status-credit",
        _ => "finance-status-unpaid",
    }
}

fn filter_for(rest: &str) -> Result<InvoiceFilter, ActionError> {
    let status = match rest {
        "" => None,
        "draft" => Some(Status::Draft),
        "unpaid" => Some(Status::Unpaid),
        "overdue" => Some(Status::Overdue),
        "paid" => Some(Status::Paid),
        _ => return Err(ActionError::Invalid),
    };
    Ok(InvoiceFilter {
        status,
        customer: None,
    })
}

fn amount(minor: i64, currency: &str) -> String {
    Currency::parse(currency).map_or_else(|| minor.to_string(), |c| money(minor, c))
}

async fn invoices(ctx: &Ctx<'_>, rest: &str) -> Result<Screen, ActionError> {
    let rows = list_invoices(ctx, filter_for(rest)?).await?;
    let rows = rows
        .into_iter()
        .map(|r| {
            vec![
                r.number
                    .map_or(Cell::Label("finance-draft-number"), Cell::Text),
                Cell::Text(r.due_on.unwrap_or_default()),
                Cell::Text(amount(r.gross_minor, &r.currency)),
                Cell::Text(amount(r.balance_minor, &r.currency)),
                Cell::Label(status_label(&r.status)),
            ]
        })
        .collect();
    let link = |label, to: &str| Block::Link {
        label,
        to: to.to_owned(),
    };
    Ok(Screen {
        title: "finance-invoices-title",
        blocks: vec![
            Block::Text("finance-invoices-intro"),
            link("finance-filter-all", "invoices"),
            link("finance-status-unpaid", "invoices/unpaid"),
            link("finance-status-overdue", "invoices/overdue"),
            link("finance-status-paid", "invoices/paid"),
            link("finance-status-draft", "invoices/draft"),
            link("finance-customers-title", "customers"),
            Block::Table {
                head: vec![
                    "finance-col-number",
                    "finance-col-due",
                    "finance-col-total",
                    "finance-col-owing",
                    "finance-col-status",
                ],
                rows,
                empty: "finance-invoices-empty",
            },
        ],
    })
}

async fn customers(ctx: &Ctx<'_>) -> Result<Screen, ActionError> {
    let rows = list_customers(ctx)
        .await?
        .into_iter()
        .map(|c| {
            vec![
                Cell::Text(c.name),
                Cell::Text(c.email.unwrap_or_default()),
                Cell::Text(c.country),
                if c.reverse_charge {
                    Cell::Label("finance-reverse-charge")
                } else {
                    Cell::Text(String::new())
                },
            ]
        })
        .collect();
    Ok(Screen {
        title: "finance-customers-title",
        blocks: vec![
            Block::Link {
                label: "finance-invoices-title",
                to: "invoices".to_owned(),
            },
            Block::Table {
                head: vec![
                    "finance-col-name",
                    "finance-col-email",
                    "finance-col-country",
                    "finance-col-vat",
                ],
                rows,
                empty: "finance-customers-empty",
            },
        ],
    })
}

pub fn screen<'a>(ctx: &'a Ctx<'a>, path: &'a str) -> ScreenFuture<'a> {
    Box::pin(async move {
        match path {
            "" | "invoices" => invoices(ctx, "").await,
            "customers" => customers(ctx).await,
            other => match other.strip_prefix("invoices/") {
                Some(rest) => invoices(ctx, rest).await,
                None => Err(ActionError::NotFound),
            },
        }
    })
}

#[cfg(test)]
mod tests;
