//! Screens for the web crate to render (decision 0039). Read-only for now: they list what the
//! caller may see through the same authorised queries as everything else.
use crate::actions::LineInput;
use crate::actions::customer::{CustomerInput, Save as CustomerSave};
use crate::actions::estimate::{Convert, ConvertInput, EstimateInput, Save as EstimateSave};
use crate::actions::invoice::{Credit, CreditInput, Issue, IssueInput};
use crate::actions::payment::{OverdueInput, OverdueMark, PaymentInput, Record};
use crate::actions::recurring::{Run, RunInput};
use crate::actions::send::{Send, SendInput};
use crate::pdf::money;
use crate::queries::{
    InvoiceFilter, Status, invoice_detail, list_customers, list_estimates, list_invoices,
};
use crate::totals::Currency;
use backbone_core::actions::{ActionError, Ctx, run};
use backbone_core::screens::{
    Block, Cell, FieldKind, FormField, Screen, ScreenActionFuture, ScreenFuture,
};
use uuid::Uuid;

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

fn link(label: &'static str, to: &str) -> Block {
    Block::Link {
        label,
        to: to.to_owned(),
    }
}

/// A short stand-in for a draft's number, which it does not have yet.
fn short(id: Uuid) -> String {
    format!("#{}", &id.simple().to_string()[..8])
}

async fn invoices(ctx: &Ctx<'_>, rest: &str) -> Result<Screen, ActionError> {
    let rows = list_invoices(ctx, filter_for(rest)?).await?;
    let rows = rows
        .into_iter()
        .map(|r| {
            vec![
                Cell::Link {
                    text: r.number.clone().unwrap_or_else(|| short(r.id)),
                    to: format!("invoice/{}", r.id),
                },
                Cell::Text(r.due_on.unwrap_or_default()),
                Cell::Text(amount(r.gross_minor, &r.currency)),
                Cell::Text(amount(r.balance_minor, &r.currency)),
                Cell::Label(status_label(&r.status)),
            ]
        })
        .collect();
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
            link("finance-estimates-title", "estimates"),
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
            Block::Form {
                action: "overdue_mark",
                back: "invoices".to_owned(),
                fields: vec![],
                submit: "finance-overdue-check",
            },
            Block::Form {
                action: "recurring_run",
                back: "invoices".to_owned(),
                fields: vec![],
                submit: "finance-recurring-run",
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
            link("finance-invoices-title", "invoices"),
            link("finance-customer-new", "customers/new"),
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

fn text_field(name: &'static str, label: &'static str, help: Option<&'static str>) -> FormField {
    FormField {
        name,
        label,
        help,
        kind: FieldKind::Text(String::new()),
    }
}

fn customer_form() -> Screen {
    Screen {
        title: "finance-customer-new",
        blocks: vec![
            link("finance-customers-title", "customers"),
            Block::Form {
                action: "customer_save",
                back: "customers".to_owned(),
                fields: vec![
                    text_field("name", "finance-col-name", None),
                    text_field("email", "finance-col-email", None),
                    text_field("address", "finance-field-address", None),
                    text_field(
                        "country",
                        "finance-col-country",
                        Some("finance-help-country"),
                    ),
                    text_field("vat_number", "finance-field-vat-number", None),
                    FormField {
                        name: "reverse_charge",
                        label: "finance-reverse-charge",
                        help: Some("finance-help-reverse-charge"),
                        kind: FieldKind::Check(false),
                    },
                ],
                submit: "finance-save",
            },
        ],
    }
}

async fn estimates(ctx: &Ctx<'_>) -> Result<Screen, ActionError> {
    let list = list_estimates(ctx).await?;
    let mut blocks = vec![
        link("finance-invoices-title", "invoices"),
        link("finance-estimate-new", "estimates/new"),
    ];
    let rows = list
        .iter()
        .map(|e| {
            vec![
                Cell::Text(e.customer_name.clone()),
                Cell::Text(e.valid_until.clone().unwrap_or_default()),
                Cell::Text(amount(e.gross_minor, &e.currency)),
                Cell::Label(if e.status == "draft" {
                    "finance-status-draft"
                } else {
                    "finance-status-converted"
                }),
            ]
        })
        .collect();
    blocks.push(Block::Table {
        head: vec![
            "finance-col-name",
            "finance-col-valid",
            "finance-col-total",
            "finance-col-status",
        ],
        rows,
        empty: "finance-estimates-empty",
    });
    // One convert button per open estimate.
    for e in list.iter().filter(|e| e.status == "draft") {
        blocks.push(Block::Section(Cell::Text(e.customer_name.clone())));
        blocks.push(Block::Form {
            action: "estimate_convert",
            back: "invoices".to_owned(),
            fields: vec![hidden("estimate", &e.id.to_string())],
            submit: "finance-estimate-convert",
        });
    }
    Ok(Screen {
        title: "finance-estimates-title",
        blocks,
    })
}

fn hidden(name: &'static str, value: &str) -> FormField {
    FormField {
        name,
        label: "",
        help: None,
        kind: FieldKind::Hidden(value.to_owned()),
    }
}

async fn estimate_form(ctx: &Ctx<'_>) -> Result<Screen, ActionError> {
    let options = list_customers(ctx)
        .await?
        .into_iter()
        .map(|c| (c.id.to_string(), Cell::Text(c.name)))
        .collect();
    let choice = |name, label, options: Vec<(String, Cell)>| FormField {
        name,
        label,
        help: None,
        kind: FieldKind::Choice {
            value: String::new(),
            options,
        },
    };
    Ok(Screen {
        title: "finance-estimate-new",
        blocks: vec![
            link("finance-estimates-title", "estimates"),
            Block::Text("finance-estimate-intro"),
            Block::Form {
                action: "estimate_save",
                back: "estimates".to_owned(),
                fields: vec![
                    choice("customer", "finance-field-customer", options),
                    choice(
                        "currency",
                        "finance-field-currency",
                        vec![
                            ("GBP".to_owned(), Cell::Text("GBP".to_owned())),
                            ("EUR".to_owned(), Cell::Text("EUR".to_owned())),
                        ],
                    ),
                    text_field("description", "finance-pdf-description", None),
                    text_field(
                        "quantity",
                        "finance-pdf-quantity",
                        Some("finance-help-quantity"),
                    ),
                    text_field(
                        "unit_price",
                        "finance-pdf-unit-price",
                        Some("finance-help-amount"),
                    ),
                    text_field("vat", "finance-pdf-vat-rate", Some("finance-help-vat")),
                ],
                submit: "finance-save",
            },
        ],
    })
}

async fn invoice_page(ctx: &Ctx<'_>, id: &str) -> Result<Screen, ActionError> {
    let id: Uuid = id.parse().map_err(|_| ActionError::NotFound)?;
    let d = invoice_detail(ctx, id).await?;
    let cur = d.row.currency.clone();
    let rows = d
        .lines
        .iter()
        .map(|l| {
            vec![
                Cell::Text(l.description.clone()),
                Cell::Text(decimal_text(l.quantity_milli, 3)),
                Cell::Text(amount(l.unit_price_minor, &cur)),
                Cell::Text(decimal_text(i64::from(l.vat_bp), 2)),
                Cell::Text(amount(l.net_minor, &cur)),
            ]
        })
        .collect();
    let mut blocks = vec![
        link("finance-invoices-title", "invoices"),
        Block::Section(Cell::Text(format!(
            "{} {}",
            d.row.number.clone().unwrap_or_else(|| short(id)),
            d.customer_name
        ))),
        Block::Table {
            head: vec![
                "finance-pdf-description",
                "finance-pdf-quantity",
                "finance-pdf-unit-price",
                "finance-pdf-vat-rate",
                "finance-pdf-net",
            ],
            rows,
            empty: "finance-invoices-empty",
        },
        Block::Table {
            head: vec![
                "finance-pdf-total-net",
                "finance-pdf-total-vat",
                "finance-pdf-total",
                "finance-col-owing",
                "finance-col-status",
            ],
            rows: vec![vec![
                Cell::Text(amount(d.net_minor, &cur)),
                Cell::Text(amount(d.vat_minor, &cur)),
                Cell::Text(amount(d.row.gross_minor, &cur)),
                Cell::Text(amount(d.row.balance_minor, &cur)),
                Cell::Label(status_label(&d.row.status)),
            ]],
            empty: "finance-invoices-empty",
        },
    ];
    if d.reverse_charge {
        blocks.push(Block::Text("finance-pdf-reverse-charge"));
    }
    let back = format!("invoice/{id}");
    let sid = id.to_string();
    let form = |action, submit, mut fields: Vec<FormField>| {
        fields.insert(0, hidden("invoice", &sid));
        Block::Form {
            action,
            back: back.clone(),
            fields,
            submit,
        }
    };
    match d.row.status.as_str() {
        "draft" => blocks.push(form(
            "invoice_issue",
            "finance-invoice-issue",
            vec![FormField {
                name: "due_on",
                label: "finance-pdf-due",
                help: None,
                kind: FieldKind::Date(String::new()),
            }],
        )),
        "credit" => {}
        _ => {
            blocks.push(form("invoice_send", "finance-invoice-send", vec![]));
            if d.row.status != "credited" && d.row.status != "paid" {
                blocks.push(form(
                    "payment_record",
                    "finance-payment-record",
                    vec![
                        FormField {
                            name: "paid_on",
                            label: "finance-field-paid-on",
                            help: None,
                            kind: FieldKind::Date(String::new()),
                        },
                        text_field(
                            "amount",
                            "finance-field-amount",
                            Some("finance-help-amount"),
                        ),
                        text_field("method", "finance-field-method", None),
                        text_field("reference", "finance-field-reference", None),
                    ],
                ));
            }
            if d.row.status != "credited" {
                blocks.push(form("invoice_credit", "finance-invoice-credit", vec![]));
            }
        }
    }
    Ok(Screen {
        title: if d.credit {
            "finance-pdf-credit"
        } else {
            "finance-pdf-invoice"
        },
        blocks,
    })
}

/// `1500` with 3 digits is `1.5`; `2000` with 2 is `20`.
fn decimal_text(value: i64, digits: u32) -> String {
    let unit = 10_i64.pow(digits);
    let (whole, frac) = (value / unit, value % unit);
    if frac == 0 {
        return whole.to_string();
    }
    let frac = format!("{frac:0width$}", width = digits as usize);
    format!("{whole}.{}", frac.trim_end_matches('0'))
}

/// Parse typed `12`, `12.5` or `12.50` into whole units of `10^-digits`, never negative and
/// with no more decimals than `digits`. No floating point is involved.
fn decimal(text: &str, digits: u32) -> Result<i64, ActionError> {
    let text = text.trim();
    let (whole, frac) = text.split_once('.').unwrap_or((text, ""));
    let digit_run = |t: &str| t.bytes().all(|b| b.is_ascii_digit());
    if whole.is_empty() || !digit_run(whole) || !digit_run(frac) || frac.len() > digits as usize {
        return Err(ActionError::Invalid);
    }
    let scale = 10_i64.pow(digits);
    let padded = format!("{frac:0<width$}", width = digits as usize);
    let frac_value: i64 = if padded.is_empty() {
        0
    } else {
        padded.parse().map_err(|_| ActionError::Invalid)?
    };
    whole
        .parse::<i64>()
        .ok()
        .and_then(|w| w.checked_mul(scale))
        .and_then(|w| w.checked_add(frac_value))
        .ok_or(ActionError::Invalid)
}

pub fn screen<'a>(ctx: &'a Ctx<'a>, path: &'a str) -> ScreenFuture<'a> {
    Box::pin(async move {
        match path {
            "" | "invoices" => invoices(ctx, "").await,
            "customers" => customers(ctx).await,
            "customers/new" => Ok(customer_form()),
            "estimates" => estimates(ctx).await,
            "estimates/new" => estimate_form(ctx).await,
            other => {
                if let Some(rest) = other.strip_prefix("invoices/") {
                    invoices(ctx, rest).await
                } else if let Some(id) = other.strip_prefix("invoice/") {
                    invoice_page(ctx, id).await
                } else {
                    Err(ActionError::NotFound)
                }
            }
        }
    })
}

/// Posted forms. Each runs the plugin's own action as the signed-in caller, so permission,
/// scope, audit and events are decided there; this only turns typed text into the input.
pub fn act<'a>(
    ctx: &'a Ctx<'a>,
    name: &'a str,
    form: &'a [(String, String)],
) -> ScreenActionFuture<'a> {
    Box::pin(async move {
        let field = |wanted: &str| -> Result<&str, ActionError> {
            let mut values = form.iter().filter(|(key, _)| key == wanted);
            match (values.next(), values.next()) {
                (Some((_, value)), None) => Ok(value.as_str()),
                (None, _) => Ok(""),
                _ => Err(ActionError::Invalid),
            }
        };
        let id = |wanted: &str| {
            field(wanted)?
                .parse::<Uuid>()
                .map_err(|_| ActionError::Invalid)
        };
        let optional = |wanted: &str| -> Result<Option<String>, ActionError> {
            let value = field(wanted)?.trim();
            Ok((!value.is_empty()).then(|| value.to_owned()))
        };
        match name {
            "customer_save" => run::<CustomerSave>(
                ctx,
                CustomerInput {
                    id: None,
                    name: field("name")?.to_owned(),
                    email: optional("email")?,
                    address: field("address")?.to_owned(),
                    country: field("country")?.trim().to_uppercase(),
                    vat_number: optional("vat_number")?,
                    reverse_charge: field("reverse_charge")? == "on",
                },
            )
            .await
            .map(|id| id.to_string()),
            "estimate_save" => run::<EstimateSave>(
                ctx,
                EstimateInput {
                    id: None,
                    customer: id("customer")?,
                    currency: field("currency")?.to_owned(),
                    valid_until: None,
                    note: String::new(),
                    lines: vec![LineInput {
                        description: field("description")?.to_owned(),
                        quantity_milli: decimal(field("quantity")?, 3)?,
                        unit_price_minor: decimal(field("unit_price")?, 2)?,
                        vat_bp: u32::try_from(decimal(field("vat")?, 2)?)
                            .map_err(|_| ActionError::Invalid)?,
                    }],
                },
            )
            .await
            .map(|id| id.to_string()),
            "estimate_convert" => run::<Convert>(
                ctx,
                ConvertInput {
                    estimate: id("estimate")?,
                },
            )
            .await
            .map(|id| id.to_string()),
            "invoice_issue" => {
                run::<Issue>(
                    ctx,
                    IssueInput {
                        id: id("invoice")?,
                        due_on: field("due_on")?.to_owned(),
                    },
                )
                .await
            }
            "invoice_credit" => run::<Credit>(
                ctx,
                CreditInput {
                    invoice: id("invoice")?,
                },
            )
            .await
            .map(|id| id.to_string()),
            "invoice_send" => run::<Send>(
                ctx,
                SendInput {
                    invoice: id("invoice")?,
                    to: None,
                },
            )
            .await
            .map(|id| id.to_string()),
            "payment_record" => run::<Record>(
                ctx,
                PaymentInput {
                    invoice: id("invoice")?,
                    paid_on: field("paid_on")?.to_owned(),
                    amount_minor: decimal(field("amount")?, 2)?,
                    method: field("method")?.to_owned(),
                    reference: field("reference")?.to_owned(),
                },
            )
            .await
            .map(|id| id.to_string()),
            "overdue_mark" => run::<OverdueMark>(ctx, OverdueInput {})
                .await
                .map(|n| n.to_string()),
            "recurring_run" => run::<Run>(ctx, RunInput::default())
                .await
                .map(|n| n.to_string()),
            _ => Err(ActionError::NotFound),
        }
    })
}

#[cfg(test)]
mod tests;
