//! Screens for the web crate to render (decision 0039). Read-only for now: they list what the
//! caller may see through the same authorised queries as everything else.
use crate::actions::LineInput;
use crate::actions::customer::{CustomerInput, Save as CustomerSave};
use crate::actions::erase::{Erase, EraseInput};
use crate::actions::estimate::{Convert, ConvertInput, EstimateInput, Save as EstimateSave};
use crate::actions::invoice::{
    Credit, CreditInput, InvoiceInput, Issue, IssueInput, Save as InvoiceSave,
};
use crate::actions::payment::{OverdueInput, OverdueMark, PaymentInput, Record};
use crate::actions::recurring::{RecurringInput, Run, RunInput, Save as RecurringSave};
use crate::actions::send::{Send, SendInput};
use crate::pdf::money;
use crate::queries::{
    CustomerDetail, EstimateDetail, InvoiceFilter, LineRow, RecurringDetail, Status,
    customer_detail, estimate_detail, invoice_detail, list_customers, list_estimates,
    list_invoices, list_recurring, recurring_detail,
};
use crate::totals::Currency;
use backbone_core::actions::{ActionError, Ctx, run};
use backbone_core::screens::{
    Block, Cell, DownloadFile, DownloadFuture, FieldKind, FileHooks, FormField, PendingUpload,
    Screen, ScreenActionFuture, ScreenFuture, UploadFuture,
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
            link("finance-recurring-title", "recurring"),
            link("retention-review", "retention"),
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
                Cell::Link {
                    text: c.name,
                    to: format!("customers/edit/{}", c.id),
                },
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

fn prefilled(
    name: &'static str,
    label: &'static str,
    help: Option<&'static str>,
    value: &str,
) -> FormField {
    FormField {
        name,
        label,
        help,
        kind: FieldKind::Text(value.to_owned()),
    }
}

fn customer_form(existing: Option<CustomerDetail>) -> Screen {
    let c = existing.unwrap_or(CustomerDetail {
        id: Uuid::nil(),
        name: String::new(),
        email: None,
        address: String::new(),
        country: String::new(),
        vat_number: None,
        reverse_charge: false,
        erased: false,
    });
    let id = if c.id.is_nil() {
        String::new()
    } else {
        c.id.to_string()
    };
    let mut blocks = vec![
        link("finance-customers-title", "customers"),
        Block::Form {
            action: "customer_save",
            back: "customers".to_owned(),
            fields: vec![
                hidden("id", &id),
                prefilled("name", "finance-col-name", None, &c.name),
                prefilled(
                    "email",
                    "finance-col-email",
                    None,
                    c.email.as_deref().unwrap_or(""),
                ),
                prefilled("address", "finance-field-address", None, &c.address),
                prefilled(
                    "country",
                    "finance-col-country",
                    Some("finance-help-country"),
                    &c.country,
                ),
                prefilled(
                    "vat_number",
                    "finance-field-vat-number",
                    None,
                    c.vat_number.as_deref().unwrap_or(""),
                ),
                FormField {
                    name: "reverse_charge",
                    label: "finance-reverse-charge",
                    help: Some("finance-help-reverse-charge"),
                    kind: FieldKind::Check(c.reverse_charge),
                },
            ],
            submit: "finance-save",
        },
    ];
    if !c.id.is_nil() {
        blocks.push(Block::Heading("finance-customer-erase-title"));
        blocks.push(Block::Text("finance-customer-erase-intro"));
        blocks.push(Block::Form {
            action: "customer_erase",
            back: "customers".to_owned(),
            fields: vec![
                hidden("customer", &id),
                prefilled("confirm_name", "finance-customer-erase-confirm", None, ""),
            ],
            submit: "finance-customer-erase",
        });
    }
    Screen {
        title: if c.id.is_nil() {
            "finance-customer-new"
        } else {
            "finance-customer-edit"
        },
        blocks,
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
                if e.status == "draft" {
                    Cell::Link {
                        text: e.customer_name.clone(),
                        to: format!("estimates/edit/{}", e.id),
                    }
                } else {
                    Cell::Text(e.customer_name.clone())
                },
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

/// How many line slots a form offers. Empty slots are ignored, so a short estimate just
/// leaves them blank; this works without any script.
const SLOTS: usize = 6;

const SLOT_NAMES: [[&str; 4]; SLOTS] = [
    [
        "line1_description",
        "line1_quantity",
        "line1_unit_price",
        "line1_vat",
    ],
    [
        "line2_description",
        "line2_quantity",
        "line2_unit_price",
        "line2_vat",
    ],
    [
        "line3_description",
        "line3_quantity",
        "line3_unit_price",
        "line3_vat",
    ],
    [
        "line4_description",
        "line4_quantity",
        "line4_unit_price",
        "line4_vat",
    ],
    [
        "line5_description",
        "line5_quantity",
        "line5_unit_price",
        "line5_vat",
    ],
    [
        "line6_description",
        "line6_quantity",
        "line6_unit_price",
        "line6_vat",
    ],
];

fn line_fields(lines: &[LineRow]) -> Vec<FormField> {
    let mut out = Vec::new();
    for (i, names) in SLOT_NAMES.iter().enumerate() {
        let (d, q, u, v) = match lines.get(i) {
            Some(l) => (
                l.description.clone(),
                decimal_text(l.quantity_milli, 3),
                decimal_text(l.unit_price_minor, 2),
                decimal_text(i64::from(l.vat_bp), 2),
            ),
            None => Default::default(),
        };
        out.push(prefilled(names[0], "finance-pdf-description", None, &d));
        out.push(prefilled(
            names[1],
            "finance-pdf-quantity",
            Some("finance-help-quantity"),
            &q,
        ));
        out.push(prefilled(
            names[2],
            "finance-pdf-unit-price",
            Some("finance-help-amount"),
            &u,
        ));
        out.push(prefilled(
            names[3],
            "finance-pdf-vat-rate",
            Some("finance-help-vat"),
            &v,
        ));
    }
    out
}

/// The lines typed into the slots. A slot with nothing in description, quantity or price is
/// skipped; a half-filled one is refused rather than guessed at.
fn parse_lines(form: &[(String, String)]) -> Result<Vec<LineInput>, ActionError> {
    let get = |name: &str| -> Result<&str, ActionError> {
        let mut values = form.iter().filter(|(k, _)| k == name);
        match (values.next(), values.next()) {
            (Some((_, v)), None) => Ok(v.trim()),
            (None, _) => Ok(""),
            _ => Err(ActionError::Invalid),
        }
    };
    let mut lines = Vec::new();
    for names in SLOT_NAMES {
        let (d, q, u, v) = (
            get(names[0])?,
            get(names[1])?,
            get(names[2])?,
            get(names[3])?,
        );
        if d.is_empty() && q.is_empty() && u.is_empty() {
            continue;
        }
        lines.push(LineInput {
            description: d.to_owned(),
            quantity_milli: decimal(q, 3)?,
            unit_price_minor: decimal(u, 2)?,
            vat_bp: u32::try_from(decimal(v, 2)?).map_err(|_| ActionError::Invalid)?,
        });
    }
    Ok(lines)
}

async fn estimate_form(
    ctx: &Ctx<'_>,
    existing: Option<EstimateDetail>,
) -> Result<Screen, ActionError> {
    if existing.as_ref().is_some_and(|e| e.status != "draft") {
        return Err(ActionError::Conflict);
    }
    let customer = existing
        .as_ref()
        .map(|e| e.customer.to_string())
        .unwrap_or_default();
    let options = list_customers(ctx)
        .await?
        .into_iter()
        .map(|c| (c.id.to_string(), Cell::Text(c.name)))
        .collect();
    let currency = existing
        .as_ref()
        .map_or("GBP", |e| e.currency.as_str())
        .to_owned();
    let id = existing
        .as_ref()
        .map(|e| e.id.to_string())
        .unwrap_or_default();
    let mut fields = vec![
        hidden("id", &id),
        FormField {
            name: "customer",
            label: "finance-field-customer",
            help: None,
            kind: FieldKind::Choice {
                value: customer,
                options,
            },
        },
        FormField {
            name: "currency",
            label: "finance-field-currency",
            help: None,
            kind: FieldKind::Choice {
                value: currency,
                options: vec![
                    ("GBP".to_owned(), Cell::Text("GBP".to_owned())),
                    ("EUR".to_owned(), Cell::Text("EUR".to_owned())),
                ],
            },
        },
        FormField {
            name: "valid_until",
            label: "finance-col-valid",
            help: None,
            kind: FieldKind::Date(
                existing
                    .as_ref()
                    .and_then(|e| e.valid_until.clone())
                    .unwrap_or_default(),
            ),
        },
    ];
    fields.extend(line_fields(
        existing.as_ref().map_or(&[], |e| e.lines.as_slice()),
    ));
    fields.push(prefilled(
        "note",
        "finance-pdf-notes",
        None,
        existing.as_ref().map_or("", |e| e.note.as_str()),
    ));
    Ok(Screen {
        title: if existing.is_some() {
            "finance-estimate-edit"
        } else {
            "finance-estimate-new"
        },
        blocks: vec![
            link("finance-estimates-title", "estimates"),
            Block::Text("finance-estimate-intro"),
            Block::Form {
                action: "estimate_save",
                back: "estimates".to_owned(),
                fields,
                submit: "finance-save",
            },
        ],
    })
}

async fn recurring(ctx: &Ctx<'_>) -> Result<Screen, ActionError> {
    let list = list_recurring(ctx).await?;
    let rows = list
        .iter()
        .map(|r| {
            vec![
                Cell::Link {
                    text: r.customer_name.clone(),
                    to: format!("recurring/edit/{}", r.id),
                },
                Cell::Label(frequency_label(&r.frequency)),
                Cell::Text(r.next_run_on.clone()),
                Cell::Label(if r.active {
                    "finance-recurring-on"
                } else {
                    "finance-recurring-off"
                }),
            ]
        })
        .collect();
    Ok(Screen {
        title: "finance-recurring-title",
        blocks: vec![
            link("finance-invoices-title", "invoices"),
            link("finance-recurring-new", "recurring/new"),
            Block::Table {
                head: vec![
                    "finance-col-name",
                    "finance-field-frequency",
                    "finance-field-next-run",
                    "finance-col-status",
                ],
                rows,
                empty: "finance-recurring-empty",
            },
        ],
    })
}

fn frequency_label(frequency: &str) -> &'static str {
    match frequency {
        "quarterly" => "finance-frequency-quarterly",
        "yearly" => "finance-frequency-yearly",
        _ => "finance-frequency-monthly",
    }
}

async fn recurring_form(
    ctx: &Ctx<'_>,
    existing: Option<RecurringDetail>,
) -> Result<Screen, ActionError> {
    let options = list_customers(ctx)
        .await?
        .into_iter()
        .map(|c| (c.id.to_string(), Cell::Text(c.name)))
        .collect();
    let id = existing
        .as_ref()
        .map(|r| r.id.to_string())
        .unwrap_or_default();
    let choice = |value: &str, items: &[(&str, &'static str)]| FieldKind::Choice {
        value: value.to_owned(),
        options: items
            .iter()
            .map(|(v, label)| ((*v).to_owned(), Cell::Label(label)))
            .collect(),
    };
    let mut fields = vec![
        hidden("id", &id),
        FormField {
            name: "customer",
            label: "finance-field-customer",
            help: None,
            kind: FieldKind::Choice {
                value: existing
                    .as_ref()
                    .map(|r| r.customer.to_string())
                    .unwrap_or_default(),
                options,
            },
        },
        FormField {
            name: "currency",
            label: "finance-field-currency",
            help: None,
            kind: FieldKind::Choice {
                value: existing
                    .as_ref()
                    .map_or("GBP", |r| r.currency.as_str())
                    .to_owned(),
                options: vec![
                    ("GBP".to_owned(), Cell::Text("GBP".to_owned())),
                    ("EUR".to_owned(), Cell::Text("EUR".to_owned())),
                ],
            },
        },
        FormField {
            name: "frequency",
            label: "finance-field-frequency",
            help: None,
            kind: choice(
                existing
                    .as_ref()
                    .map_or("monthly", |r| r.frequency.as_str()),
                &[
                    ("monthly", "finance-frequency-monthly"),
                    ("quarterly", "finance-frequency-quarterly"),
                    ("yearly", "finance-frequency-yearly"),
                ],
            ),
        },
        FormField {
            name: "next_run_on",
            label: "finance-field-next-run",
            help: Some("finance-help-next-run"),
            kind: FieldKind::Date(
                existing
                    .as_ref()
                    .map(|r| r.next_run_on.clone())
                    .unwrap_or_default(),
            ),
        },
        FormField {
            name: "ends_on",
            label: "finance-field-ends-on",
            help: None,
            kind: FieldKind::Date(
                existing
                    .as_ref()
                    .and_then(|r| r.ends_on.clone())
                    .unwrap_or_default(),
            ),
        },
        prefilled(
            "due_in_days",
            "finance-field-due-in-days",
            None,
            &existing.as_ref().map_or(30, |r| r.due_in_days).to_string(),
        ),
        FormField {
            name: "active",
            label: "finance-recurring-on",
            help: None,
            kind: FieldKind::Check(existing.as_ref().is_none_or(|r| r.active)),
        },
    ];
    fields.extend(line_fields(
        existing.as_ref().map_or(&[], |r| r.lines.as_slice()),
    ));
    fields.push(prefilled(
        "note",
        "finance-pdf-notes",
        None,
        existing.as_ref().map_or("", |r| r.note.as_str()),
    ));
    Ok(Screen {
        title: if existing.is_some() {
            "finance-recurring-edit"
        } else {
            "finance-recurring-new"
        },
        blocks: vec![
            link("finance-recurring-title", "recurring"),
            Block::Text("finance-recurring-intro"),
            Block::Form {
                action: "recurring_save",
                back: "recurring".to_owned(),
                fields,
                submit: "finance-save",
            },
        ],
    })
}

/// Edit a draft invoice: its note and lines. An issued invoice is final and is refused.
async fn invoice_edit_form(ctx: &Ctx<'_>, id: &str) -> Result<Screen, ActionError> {
    let id: Uuid = id.parse().map_err(|_| ActionError::NotFound)?;
    let d = invoice_detail(ctx, id).await?;
    if d.row.status != "draft" {
        return Err(ActionError::Conflict);
    }
    let mut fields = vec![hidden("invoice", &id.to_string())];
    fields.extend(line_fields(&d.lines));
    fields.push(prefilled("note", "finance-pdf-notes", None, &d.note));
    Ok(Screen {
        title: "finance-invoice-edit",
        blocks: vec![
            link("finance-invoices-title", &format!("invoice/{id}")),
            Block::Form {
                action: "invoice_save",
                back: format!("invoice/{id}"),
                fields,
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
        "draft" => {
            blocks.push(link("finance-invoice-edit", &format!("invoice/{id}/edit")));
            blocks.push(form(
                "invoice_issue",
                "finance-invoice-issue",
                vec![FormField {
                    name: "due_on",
                    label: "finance-pdf-due",
                    help: None,
                    kind: FieldKind::Date(String::new()),
                }],
            ));
        }
        "credit" => blocks.push(link("finance-download-pdf", &format!("download/{id}"))),
        _ => {
            blocks.push(link("finance-download-pdf", &format!("download/{id}")));
            blocks.push(Block::Text("finance-queue-note"));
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
            "retention" => {
                use crate::actions::retention::{TYPES, preview};
                let mut blocks = vec![
                    Block::Text("retention-warning"),
                    Block::Text("retention-fin-warning"),
                ];
                for kind in TYPES {
                    let row = match preview(ctx, kind).await {
                        Ok(p) => Some((p.days, p.cutoff, p.count)),
                        Err(ActionError::Conflict) => None,
                        Err(err) => return Err(err),
                    };
                    backbone_core::screens::retention_blocks(&mut blocks, kind, row)?;
                }
                Ok(Screen {
                    title: "retention-review",
                    blocks,
                })
            }
            "customers" => customers(ctx).await,
            "customers/new" => Ok(customer_form(None)),
            "estimates" => estimates(ctx).await,
            "estimates/new" => estimate_form(ctx, None).await,
            "recurring" => recurring(ctx).await,
            "recurring/new" => recurring_form(ctx, None).await,
            other => {
                let uuid = |text: &str| text.parse::<Uuid>().map_err(|_| ActionError::NotFound);
                if let Some(rest) = other.strip_prefix("invoices/") {
                    invoices(ctx, rest).await
                } else if let Some(id) = other.strip_prefix("customers/edit/") {
                    let detail = customer_detail(ctx, uuid(id)?).await?;
                    if detail.erased {
                        return Err(ActionError::Conflict);
                    }
                    Ok(customer_form(Some(detail)))
                } else if let Some(id) = other.strip_prefix("recurring/edit/") {
                    recurring_form(ctx, Some(recurring_detail(ctx, uuid(id)?).await?)).await
                } else if let Some(id) = other.strip_prefix("estimates/edit/") {
                    estimate_form(ctx, Some(estimate_detail(ctx, uuid(id)?).await?)).await
                } else if let Some(id) = other
                    .strip_prefix("invoice/")
                    .and_then(|rest| rest.strip_suffix("/edit"))
                {
                    invoice_edit_form(ctx, id).await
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
        let optional_id = |wanted: &str| -> Result<Option<Uuid>, ActionError> {
            let value = field(wanted)?.trim();
            if value.is_empty() {
                Ok(None)
            } else {
                value.parse().map(Some).map_err(|_| ActionError::Invalid)
            }
        };
        let optional = |wanted: &str| -> Result<Option<String>, ActionError> {
            let value = field(wanted)?.trim();
            Ok((!value.is_empty()).then(|| value.to_owned()))
        };
        match name {
            "retention_purge" => {
                use crate::actions::retention::{Input, Outcome, purge};
                if !form
                    .iter()
                    .all(|(k, _)| matches!(k.as_str(), "data_type" | "confirm_count" | "reason"))
                {
                    return Err(ActionError::Invalid);
                }
                let data_type =
                    backbone_core::actions::retention::DataType::try_from(field("data_type")?)?;
                let confirm_count = field("confirm_count")?
                    .trim()
                    .parse()
                    .map_err(|_| ActionError::Invalid)?;
                match purge(
                    ctx,
                    Input {
                        data_type,
                        confirm_count: Some(confirm_count),
                        reason: field("reason")?.to_owned(),
                    },
                )
                .await?
                {
                    Outcome::Removed(id) => Ok(id.to_string()),
                    Outcome::Preview(_) => Err(ActionError::Confirmation),
                }
            }
            "customer_save" => run::<CustomerSave>(
                ctx,
                CustomerInput {
                    id: optional_id("id")?,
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
            "customer_erase" => run::<Erase>(
                ctx,
                EraseInput {
                    customer: id("customer")?,
                    confirm_name: field("confirm_name")?.to_owned(),
                },
            )
            .await
            .map(|_| String::new()),
            "estimate_save" => run::<EstimateSave>(
                ctx,
                EstimateInput {
                    id: optional_id("id")?,
                    customer: id("customer")?,
                    currency: field("currency")?.to_owned(),
                    valid_until: optional("valid_until")?,
                    note: field("note")?.to_owned(),
                    lines: parse_lines(form)?,
                },
            )
            .await
            .map(|id| id.to_string()),
            "recurring_save" => run::<RecurringSave>(
                ctx,
                RecurringInput {
                    id: optional_id("id")?,
                    customer: id("customer")?,
                    currency: field("currency")?.to_owned(),
                    frequency: field("frequency")?.to_owned(),
                    next_run_on: field("next_run_on")?.to_owned(),
                    ends_on: optional("ends_on")?,
                    active: field("active")? == "on",
                    due_in_days: field("due_in_days")?
                        .trim()
                        .parse()
                        .map_err(|_| ActionError::Invalid)?,
                    note: field("note")?.to_owned(),
                    lines: parse_lines(form)?,
                },
            )
            .await
            .map(|id| id.to_string()),
            "invoice_save" => run::<InvoiceSave>(
                ctx,
                InvoiceInput {
                    id: id("invoice")?,
                    note: field("note")?.to_owned(),
                    lines: parse_lines(form)?,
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

/// Finance takes no uploads; the hook exists because downloads share the file routes.
fn upload<'a>(
    _ctx: &'a Ctx<'a>,
    _form: &'a [(String, String)],
    _file: PendingUpload,
) -> UploadFuture<'a> {
    Box::pin(async { Err(ActionError::NotFound) })
}

/// The PDF of an issued invoice, by invoice id. Rendered per request through the same
/// authorized query as everything else, written to a private temporary file that is unlinked
/// immediately after opening, so nothing stays on disk even if writing fails.
fn download<'a>(ctx: &'a Ctx<'a>, id: &'a str) -> DownloadFuture<'a> {
    Box::pin(async move {
        use std::io::{Seek, Write};
        let invoice: Uuid = id.parse().map_err(|_| ActionError::NotFound)?;
        let kit = crate::kit().ok_or(ActionError::Storage)?;
        let (number, pdf) = crate::queries::invoice_pdf_with_number(ctx, invoice, kit).await?;
        let path = std::env::temp_dir().join(format!("finance-{}.pdf", Uuid::now_v7()));
        let mut options = std::fs::OpenOptions::new();
        options.read(true).write(true).create_new(true);
        #[cfg(unix)]
        std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
        let mut file = options.open(&path).map_err(|_| ActionError::Storage)?;
        let _ = std::fs::remove_file(&path);
        file.write_all(&pdf).map_err(|_| ActionError::Storage)?;
        file.rewind().map_err(|_| ActionError::Storage)?;
        Ok(DownloadFile {
            name: number,
            content_type: "application/pdf",
            size_bytes: pdf.len() as u64,
            file,
        })
    })
}

/// What the web layer calls for downloads on Finance screens.
pub const FILE_HOOKS: FileHooks = FileHooks { upload, download };

#[cfg(test)]
mod tests;
