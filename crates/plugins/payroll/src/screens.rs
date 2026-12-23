//! Payroll screens for the web crate to render (decision 0039). They read through the same
//! authorised queries as everything else, so capability, scope and company are decided there,
//! and every change is posted to one of this plugin's actions through [`act`]. Downloads
//! (the payslip PDF and the provider CSV) go through [`FILE_HOOKS`].
use crate::actions::export::{Csv, ExportFormat, ExportInput};
use crate::actions::pay_item::{Kind, PayItemInput, Save};
use crate::actions::run::{
    Approve, Calculate, Create, CreateInput, InputSet, InputSetInput, Lock, Reopen, RunRef, Submit,
};
use crate::actions::salary::{SalaryInput, Set};
use crate::actions::{line_ok, name_ok};
use crate::calc::{SALARY, money};
use crate::formula::{Formula, ParseError};
use crate::queries::{self, holds};
use backbone_core::actions::{ActionError, Ctx, Scope, run};
use backbone_core::screens::{
    Block, Cell, DownloadFile, DownloadFuture, FieldKind, FileHooks, FormField, Screen,
    ScreenActionFuture, ScreenFuture, UploadFuture,
};
use uuid::Uuid;

/// Runs shown on one page of the home list.
const PAGE: usize = 20;

fn field(
    name: &'static str,
    label: &'static str,
    help: Option<&'static str>,
    kind: FieldKind,
) -> FormField {
    FormField {
        name,
        label,
        help,
        kind,
    }
}

fn hidden(name: &'static str, value: impl ToString) -> FormField {
    field(name, "", None, FieldKind::Hidden(value.to_string()))
}

fn link(label: &'static str, to: impl Into<String>) -> Block {
    Block::Link {
        label,
        to: to.into(),
    }
}

fn text(value: impl Into<String>) -> Cell {
    Cell::Text(value.into())
}

fn yes_no(value: bool) -> Cell {
    Cell::Label(if value { "payroll-yes" } else { "payroll-no" })
}

fn status_label(status: &str) -> &'static str {
    match status {
        "review" => "payroll-status-review",
        "approved" => "payroll-status-approved",
        "locked" => "payroll-status-locked",
        _ => "payroll-status-draft",
    }
}

fn id_of(text: &str) -> Result<Uuid, ActionError> {
    text.parse().map_err(|_| ActionError::Invalid)
}

/// A page number in a path (`3`). Anything else is not a page.
fn page_of(text: &str) -> Result<usize, ActionError> {
    if text.is_empty() || text.len() > 5 || !text.bytes().all(|b| b.is_ascii_digit()) {
        return Err(ActionError::NotFound);
    }
    text.parse().map_err(|_| ActionError::NotFound)
}

/// A button: a form with no fields but the run it acts on.
fn button(action: &'static str, back: &str, run: Uuid, submit: &'static str) -> Block {
    Block::Form {
        action,
        back: back.to_owned(),
        fields: vec![hidden("run", run)],
        submit,
    }
}

async fn home(ctx: &Ctx<'_>, page: usize) -> Result<Screen, ActionError> {
    let all = queries::view_scope(ctx).await? == Scope::All;
    let runs = queries::list_runs(ctx).await?;
    let me = backbone_core::actions::current_person(ctx).await?;
    let more = runs.len() > (page + 1) * PAGE;
    let rows = runs
        .into_iter()
        .skip(page * PAGE)
        .take(PAGE)
        .map(|r| {
            let to = if all {
                format!("run/{}", r.id)
            } else {
                format!("run/{}/slip/{me}", r.id)
            };
            let mut row = vec![
                Cell::Link { text: r.period, to },
                Cell::Label(status_label(&r.status)),
            ];
            if all {
                row.extend([
                    text(r.lines.to_string()),
                    text(money(r.gross)),
                    text(money(r.deductions)),
                    text(money(r.net)),
                ]);
            }
            row
        })
        .collect();
    let head = if all {
        vec![
            "payroll-col-month",
            "payroll-col-status",
            "payroll-col-people",
            "payroll-col-gross",
            "payroll-col-deductions",
            "payroll-col-net",
        ]
    } else {
        vec!["payroll-col-month", "payroll-col-status"]
    };
    let mut blocks = vec![Block::Text("payroll-home-intro")];
    if holds(ctx, "admin.settings").await {
        blocks.push(link("retention-review", "retention"));
    }
    if holds(ctx, "payroll.run").await {
        blocks.push(link("payroll-nav-new-run", "runs/new"));
    }
    if all {
        blocks.push(link("payroll-nav-items", "items"));
    }
    if holds(ctx, "payroll.setup").await {
        blocks.push(link("payroll-nav-pay", "pay"));
    }
    blocks.push(Block::Table {
        head,
        rows,
        empty: "payroll-runs-empty",
    });
    if page > 0 {
        let to = if page == 1 {
            String::new()
        } else {
            format!("page/{}", page - 1)
        };
        blocks.push(link("payroll-page-newer", to));
    }
    if more {
        blocks.push(link("payroll-page-older", format!("page/{}", page + 1)));
    }
    Ok(Screen {
        title: "payroll-home-title",
        blocks,
    })
}

async fn items_list(ctx: &Ctx<'_>) -> Result<Screen, ActionError> {
    let items = queries::list_pay_items(ctx).await?;
    let rows = items
        .into_iter()
        .map(|i| {
            vec![
                Cell::Link {
                    text: i.label,
                    to: format!("items/{}", i.id),
                },
                text(i.name),
                Cell::Label(if i.deduction {
                    "payroll-kind-deduction"
                } else {
                    "payroll-kind-earning"
                }),
                text(i.formula),
                yes_no(i.active),
            ]
        })
        .collect();
    let mut blocks = vec![Block::Text("payroll-items-intro")];
    if holds(ctx, "payroll.setup").await {
        blocks.push(link("payroll-items-add", "items/new"));
    }
    blocks.push(Block::Table {
        head: vec![
            "payroll-col-label",
            "payroll-col-name",
            "payroll-col-kind",
            "payroll-col-formula",
            "payroll-col-active",
        ],
        rows,
        empty: "payroll-items-empty",
    });
    blocks.push(link("payroll-nav-home", ""));
    Ok(Screen {
        title: "payroll-items-title",
        blocks,
    })
}

/// The add form (`None`) or the change form for one pay item. Only for `payroll.setup`.
async fn item_form(ctx: &Ctx<'_>, id: Option<Uuid>) -> Result<Screen, ActionError> {
    if !holds(ctx, "payroll.setup").await {
        return Err(ActionError::Denied);
    }
    let items = queries::list_pay_items(ctx).await?;
    let current = match id {
        Some(id) => Some(
            items
                .iter()
                .find(|i| i.id == id)
                .cloned()
                .ok_or(ActionError::NotFound)?,
        ),
        None => None,
    };
    // A formula may read the salary, a run input, or an item above this one.
    let usable: Vec<Vec<Cell>> = items
        .iter()
        .take_while(|i| Some(i.id) != id)
        .map(|i| vec![text(i.name.clone()), text(i.label.clone())])
        .collect();
    let mut fields = Vec::new();
    match &current {
        Some(item) => {
            fields.push(hidden("id", item.id));
            fields.push(hidden("name", &item.name));
        }
        None => fields.push(field(
            "name",
            "payroll-form-name",
            Some("payroll-form-name-help"),
            FieldKind::Text(String::new()),
        )),
    }
    fields.push(field(
        "label",
        "payroll-form-label",
        None,
        FieldKind::Text(
            current
                .as_ref()
                .map(|i| i.label.clone())
                .unwrap_or_default(),
        ),
    ));
    fields.push(field(
        "kind",
        "payroll-form-kind",
        None,
        FieldKind::Choice {
            value: if current.as_ref().is_some_and(|i| i.deduction) {
                "deduction"
            } else {
                "earning"
            }
            .to_owned(),
            options: vec![
                ("earning".to_owned(), Cell::Label("payroll-kind-earning")),
                (
                    "deduction".to_owned(),
                    Cell::Label("payroll-kind-deduction"),
                ),
            ],
        },
    ));
    fields.push(field(
        "formula",
        "payroll-form-formula",
        Some("payroll-form-formula-help"),
        FieldKind::Area(
            current
                .as_ref()
                .map(|i| i.formula.clone())
                .unwrap_or_default(),
        ),
    ));
    fields.push(field(
        "active",
        "payroll-form-active",
        Some("payroll-form-active-help"),
        FieldKind::Check(current.as_ref().is_none_or(|i| i.active)),
    ));
    Ok(Screen {
        title: "payroll-item-title",
        blocks: vec![
            link("payroll-items-title", "items"),
            Block::Form {
                action: "pay_item_save",
                back: "items".to_owned(),
                fields,
                submit: "payroll-form-save",
            },
            Block::Heading("payroll-formula-rules-title"),
            Block::Text("payroll-formula-rules-numbers"),
            Block::Text("payroll-formula-rules-functions"),
            Block::Text("payroll-formula-rules-names"),
            Block::Table {
                head: vec!["payroll-col-name", "payroll-col-label"],
                rows: usable,
                empty: "payroll-formula-usable-empty",
            },
        ],
    })
}

fn problem_label(code: &str) -> Option<&'static str> {
    Some(match code {
        "long" => "payroll-problem-long",
        "deep" => "payroll-problem-deep",
        "char" => "payroll-problem-char",
        "incomplete" => "payroll-problem-incomplete",
        "number" => "payroll-problem-number",
        "function" => "payroll-problem-function",
        "arguments" => "payroll-problem-arguments",
        "namelong" => "payroll-problem-namelong",
        "name" => "payroll-problem-name",
        "label" => "payroll-problem-label",
        "order" => "payroll-problem-order",
        _ => return None,
    })
}

/// A page name that explains a problem: `items/problem/<code>/<position>`, where the
/// position counts characters from 1, or 0 when it does not apply.
fn explain(error: &ParseError) -> String {
    let (code, at) = match error {
        ParseError::TooLong => ("long", 0),
        ParseError::TooDeep => ("deep", 0),
        ParseError::Unexpected(i) => ("char", i + 1),
        ParseError::Incomplete => ("incomplete", 0),
        ParseError::BadNumber(i) => ("number", i + 1),
        ParseError::UnknownFunction(_) => ("function", 0),
        ParseError::WrongArguments(_) => ("arguments", 0),
        ParseError::NameTooLong => ("namelong", 0),
    };
    format!("items/problem/{code}/{at}")
}

async fn problem_page(ctx: &Ctx<'_>, code: &str, at: &str) -> Result<Screen, ActionError> {
    if !holds(ctx, "payroll.setup").await {
        return Err(ActionError::Denied);
    }
    let label = problem_label(code).ok_or(ActionError::NotFound)?;
    let at = page_of(at)?;
    let mut blocks = vec![Block::Text(label)];
    if at > 0 {
        blocks.push(Block::Table {
            head: vec!["payroll-problem-at"],
            rows: vec![vec![text(at.to_string())]],
            empty: "payroll-problem-at",
        });
    }
    blocks.push(Block::Text("payroll-problem-nothing-saved"));
    blocks.push(link("payroll-problem-back", "items"));
    Ok(Screen {
        title: "payroll-problem-title",
        blocks,
    })
}

async fn pay_list(ctx: &Ctx<'_>) -> Result<Screen, ActionError> {
    let rows = queries::staff_pay(ctx)
        .await?
        .into_iter()
        .map(|p| {
            vec![
                Cell::Link {
                    text: p.name,
                    to: format!("pay/{}", p.person),
                },
                yes_no(p.salary_set),
                yes_no(p.bank_account_set && p.bank_sort_code_set),
            ]
        })
        .collect();
    Ok(Screen {
        title: "payroll-pay-title",
        blocks: vec![
            Block::Text("payroll-pay-intro"),
            Block::Table {
                head: vec![
                    "payroll-col-person",
                    "payroll-col-salary-set",
                    "payroll-col-bank-set",
                ],
                rows,
                empty: "payroll-pay-empty",
            },
            link("payroll-nav-home", ""),
        ],
    })
}

/// The salary and bank form for one person. It never shows a saved value: the boxes are
/// always empty and the page says only which details are saved.
async fn pay_form(ctx: &Ctx<'_>, person: Uuid) -> Result<Screen, ActionError> {
    let p = queries::staff_pay(ctx)
        .await?
        .into_iter()
        .find(|p| p.person == person)
        .ok_or(ActionError::NotFound)?;
    Ok(Screen {
        title: "payroll-pay-title",
        blocks: vec![
            link("payroll-pay-title", "pay"),
            Block::Section(text(p.name)),
            Block::Table {
                head: vec![
                    "payroll-col-salary-set",
                    "payroll-col-account-set",
                    "payroll-col-sort-set",
                ],
                rows: vec![vec![
                    yes_no(p.salary_set),
                    yes_no(p.bank_account_set),
                    yes_no(p.bank_sort_code_set),
                ]],
                empty: "payroll-pay-empty",
            },
            Block::Text("payroll-salary-masked-note"),
            Block::Form {
                action: "salary_set",
                back: format!("pay/{person}"),
                fields: vec![
                    hidden("person", person),
                    field(
                        "salary",
                        "payroll-salary-amount",
                        Some("payroll-salary-amount-help"),
                        FieldKind::Secret,
                    ),
                    field(
                        "bank_account",
                        "payroll-salary-account",
                        Some("payroll-salary-keep-help"),
                        FieldKind::Secret,
                    ),
                    field(
                        "bank_sort_code",
                        "payroll-salary-sort",
                        Some("payroll-salary-keep-help"),
                        FieldKind::Secret,
                    ),
                ],
                submit: "payroll-salary-save",
            },
        ],
    })
}

async fn new_run(ctx: &Ctx<'_>) -> Result<Screen, ActionError> {
    let month = queries::this_month(ctx).await?;
    Ok(Screen {
        title: "payroll-new-title",
        blocks: vec![
            link("payroll-nav-home", ""),
            Block::Text("payroll-new-intro"),
            Block::Form {
                action: "run_create",
                back: String::new(),
                fields: vec![field(
                    "period",
                    "payroll-new-month",
                    Some("payroll-new-month-help"),
                    FieldKind::Text(month),
                )],
                submit: "payroll-new-submit",
            },
        ],
    })
}

async fn run_page(ctx: &Ctx<'_>, run_id: Uuid) -> Result<Screen, ActionError> {
    let r = queries::run_detail(ctx, run_id).await?;
    let back = format!("run/{run_id}");
    let can_run = holds(ctx, "payroll.run").await;
    let can_decide = holds(ctx, "payroll.approve").await;
    let mut blocks = vec![
        link("payroll-nav-home", ""),
        Block::Section(text(r.period.clone())),
        Block::Table {
            head: vec![
                "payroll-col-status",
                "payroll-col-preparers",
                "payroll-col-approver",
                "payroll-col-locker",
                "payroll-col-up-to-date",
            ],
            rows: vec![vec![
                Cell::Label(status_label(&r.status)),
                text(r.preparers.join(", ")),
                text(r.approver.clone().unwrap_or_default()),
                text(r.locker.clone().unwrap_or_default()),
                yes_no(r.revision > 0 && !r.stale),
            ]],
            empty: "payroll-runs-empty",
        },
        Block::Heading("payroll-totals-title"),
        Block::Table {
            head: vec![
                "payroll-col-people",
                "payroll-col-gross",
                "payroll-col-deductions",
                "payroll-col-net",
            ],
            rows: vec![vec![
                text(r.totals.lines.to_string()),
                text(money(r.totals.gross)),
                text(money(r.totals.deductions)),
                text(money(r.totals.net)),
            ]],
            empty: "payroll-runs-empty",
        },
    ];
    // Buttons by state. They only say what is usually next; the server decides every one.
    match r.status.as_str() {
        "draft" if can_run => {
            blocks.push(Block::Heading("payroll-steps-title"));
            blocks.push(Block::Text("payroll-step-draft"));
            blocks.push(button(
                "run_calculate",
                &back,
                run_id,
                "payroll-btn-calculate",
            ));
            if r.revision > 0 && !r.stale {
                blocks.push(button("run_submit", &back, run_id, "payroll-btn-submit"));
            }
        }
        "review" if can_decide => {
            blocks.push(Block::Heading("payroll-steps-title"));
            if r.prepared_by_me {
                blocks.push(Block::Text("payroll-step-review-own"));
            } else {
                blocks.push(Block::Text("payroll-step-review"));
                blocks.push(button("run_approve", &back, run_id, "payroll-btn-approve"));
            }
            blocks.push(button("run_reopen", &back, run_id, "payroll-btn-reopen"));
        }
        "approved" if can_decide => {
            blocks.push(Block::Heading("payroll-steps-title"));
            blocks.push(Block::Text("payroll-step-approved"));
            blocks.push(button("run_lock", &back, run_id, "payroll-btn-lock"));
        }
        "locked" if can_run => {
            blocks.push(Block::Heading("payroll-steps-title"));
            blocks.push(Block::Text("payroll-step-locked"));
            blocks.push(link(
                "payroll-download-csv",
                format!("download/csv_{run_id}"),
            ));
        }
        _ => {}
    }
    blocks.push(Block::Heading("payroll-lines-title"));
    blocks.push(Block::Table {
        head: vec![
            "payroll-col-person",
            "payroll-col-gross",
            "payroll-col-deductions",
            "payroll-col-net",
        ],
        rows: r
            .lines
            .iter()
            .map(|l| {
                vec![
                    Cell::Link {
                        text: l.name.clone(),
                        to: format!("run/{run_id}/slip/{}", l.person),
                    },
                    text(money(l.gross)),
                    text(money(l.deductions)),
                    text(money(l.net)),
                ]
            })
            .collect(),
        empty: "payroll-lines-empty",
    });
    blocks.push(Block::Heading("payroll-inputs-title"));
    blocks.push(Block::Table {
        head: vec![
            "payroll-col-person",
            "payroll-col-input-name",
            "payroll-col-input-value",
        ],
        rows: r
            .inputs
            .iter()
            .map(|i| {
                vec![
                    text(i.person_name.clone()),
                    text(i.name.clone()),
                    text(i.value.to_string()),
                ]
            })
            .collect(),
        empty: "payroll-inputs-empty",
    });
    if r.status == "draft" && can_run {
        let people = queries::paid_people(ctx).await.unwrap_or_default();
        if !people.is_empty() {
            blocks.push(Block::Form {
                action: "run_input_set",
                back,
                fields: vec![
                    hidden("run", run_id),
                    field(
                        "person",
                        "payroll-col-person",
                        None,
                        FieldKind::Choice {
                            value: String::new(),
                            options: people
                                .into_iter()
                                .map(|(id, n)| (id.to_string(), text(n)))
                                .collect(),
                        },
                    ),
                    field(
                        "name",
                        "payroll-col-input-name",
                        Some("payroll-input-name-help"),
                        FieldKind::Text(String::new()),
                    ),
                    field(
                        "value",
                        "payroll-col-input-value",
                        Some("payroll-input-value-help"),
                        FieldKind::Text(String::new()),
                    ),
                ],
                submit: "payroll-input-save",
            });
        }
    }
    Ok(Screen {
        title: "payroll-run-title",
        blocks,
    })
}

async fn run_problem(ctx: &Ctx<'_>, run_id: Uuid) -> Result<Screen, ActionError> {
    // Reading the run proves the caller may see it; the page itself says the same to everyone.
    queries::run_detail(ctx, run_id).await?;
    Ok(Screen {
        title: "payroll-calc-problem-title",
        blocks: vec![
            Block::Text("payroll-calc-problem"),
            Block::Text("payroll-problem-nothing-saved"),
            link("payroll-calc-problem-back", format!("run/{run_id}")),
        ],
    })
}

async fn slip_page(ctx: &Ctx<'_>, run_id: Uuid, person: Uuid) -> Result<Screen, ActionError> {
    let slip = queries::payslip(ctx, run_id, person).await?;
    let all = queries::view_scope(ctx).await? == Scope::All;
    let w = &slip.workings;
    let steps = w
        .steps
        .iter()
        .map(|s| {
            vec![
                text(s.label.clone()),
                Cell::Label(if s.deduction {
                    "payroll-kind-deduction"
                } else {
                    "payroll-kind-earning"
                }),
                text(s.formula.clone()),
                text(
                    s.variables
                        .iter()
                        .map(|(k, v)| format!("{k} = {v}"))
                        .collect::<Vec<_>>()
                        .join(", "),
                ),
                text(money(s.result)),
            ]
        })
        .collect();
    Ok(Screen {
        title: "payroll-slip-title",
        blocks: vec![
            if all {
                link("payroll-slip-back-run", format!("run/{run_id}"))
            } else {
                link("payroll-nav-home", "")
            },
            Block::Section(text(format!("{} - {}", slip.name, slip.period))),
            Block::Text("payroll-slip-preview-note"),
            Block::Table {
                head: vec![
                    "payroll-col-currency",
                    "payroll-slip-salary",
                    "payroll-col-gross",
                    "payroll-col-deductions",
                    "payroll-col-net",
                ],
                rows: vec![vec![
                    text(slip.currency.clone()),
                    text(money(w.salary)),
                    text(money(w.gross)),
                    text(money(w.deductions)),
                    text(money(w.net)),
                ]],
                empty: "payroll-lines-empty",
            },
            Block::Heading("payroll-slip-workings-title"),
            Block::Table {
                head: vec![
                    "payroll-col-label",
                    "payroll-col-kind",
                    "payroll-col-formula",
                    "payroll-col-read",
                    "payroll-col-result",
                ],
                rows: steps,
                empty: "payroll-lines-empty",
            },
            link(
                "payroll-download-pdf",
                format!("download/slip_{run_id}_{person}"),
            ),
        ],
    })
}

/// The screen for a sub-path of the Payroll area.
pub fn screen<'a>(ctx: &'a Ctx<'a>, path: &'a str) -> ScreenFuture<'a> {
    Box::pin(async move {
        let parts: Vec<&str> = path.split('/').collect();
        match parts.as_slice() {
            [""] => home(ctx, 0).await,
            ["retention"] => {
                let mut blocks = vec![
                    Block::Text("retention-warning"),
                    Block::Text("retention-pay-warning"),
                ];
                for row in crate::actions::retention::status(ctx).await? {
                    let preview = row
                        .days
                        .zip(row.cut_off)
                        .zip(row.records)
                        .map(|((days, date), count)| (days, date, count));
                    backbone_core::screens::retention_blocks(
                        &mut blocks,
                        row.data_type.data_type(),
                        preview,
                    )?;
                }
                Ok(Screen {
                    title: "retention-review",
                    blocks,
                })
            }
            ["page", n] => home(ctx, page_of(n)?).await,
            ["items"] => items_list(ctx).await,
            ["items", "new"] => item_form(ctx, None).await,
            ["items", "problem", code, at] => problem_page(ctx, code, at).await,
            ["items", id] => item_form(ctx, Some(id_of(id)?)).await,
            ["pay"] => pay_list(ctx).await,
            ["pay", id] => pay_form(ctx, id_of(id)?).await,
            ["runs", "new"] => new_run(ctx).await,
            ["run", id] => run_page(ctx, id_of(id)?).await,
            ["run", id, "problem"] => run_problem(ctx, id_of(id)?).await,
            ["run", id, "slip", person] => slip_page(ctx, id_of(id)?, id_of(person)?).await,
            _ => Err(ActionError::NotFound),
        }
    })
}

/// Reads posted form fields strictly: an unknown, repeated or missing field and a malformed
/// id or number are all `Invalid`.
struct Posted<'a>(&'a [(String, String)]);

impl Posted<'_> {
    fn only(&self, allowed: &[&str]) -> Result<(), ActionError> {
        if self
            .0
            .iter()
            .all(|(key, _)| allowed.contains(&key.as_str()))
        {
            Ok(())
        } else {
            Err(ActionError::Invalid)
        }
    }

    fn one(&self, wanted: &str) -> Result<&str, ActionError> {
        let mut values = self.0.iter().filter(|(key, _)| key == wanted);
        match (values.next(), values.next()) {
            (Some((_, value)), None) => Ok(value.as_str()),
            _ => Err(ActionError::Invalid),
        }
    }

    /// Absent or empty is `None`; more than one is invalid.
    fn maybe(&self, wanted: &str) -> Result<Option<String>, ActionError> {
        let mut values = self.0.iter().filter(|(key, _)| key == wanted);
        match (values.next(), values.next()) {
            (None, _) => Ok(None),
            (Some((_, value)), None) => Ok(Some(value.trim())
                .filter(|v| !v.is_empty())
                .map(str::to_owned)),
            _ => Err(ActionError::Invalid),
        }
    }

    fn id(&self, wanted: &str) -> Result<Uuid, ActionError> {
        id_of(self.one(wanted)?)
    }

    fn ticked(&self, wanted: &str) -> Result<bool, ActionError> {
        match self.maybe(wanted)?.as_deref() {
            None => Ok(false),
            Some("on") => Ok(true),
            Some(_) => Err(ActionError::Invalid),
        }
    }
}

/// `2549.99` or `2549` as whole minor units (254999). Two decimals at most, no signs, no
/// separators: anything else is `Invalid`.
fn minor_units(text: &str) -> Result<i64, ActionError> {
    let text = text.trim();
    let (whole, fraction) = text.split_once('.').unwrap_or((text, ""));
    let digits = |s: &str| s.bytes().all(|b| b.is_ascii_digit());
    if whole.is_empty()
        || whole.len() > 12
        || fraction.len() > 2
        || !digits(whole)
        || !digits(fraction)
    {
        return Err(ActionError::Invalid);
    }
    let whole: i64 = whole.parse().map_err(|_| ActionError::Invalid)?;
    let fraction: i64 = format!("{fraction:0<2}")
        .parse()
        .map_err(|_| ActionError::Invalid)?;
    Ok(whole * 100 + fraction)
}

/// Saves a pay item. A formula the parser refuses, or a name or label that is not allowed,
/// sends the browser to a page that says why in plain words; nothing is written.
async fn save_item(ctx: &Ctx<'_>, post: &Posted<'_>) -> Result<String, ActionError> {
    post.only(&["id", "name", "label", "kind", "formula", "active"])?;
    let name = post.one("name")?.trim().to_owned();
    let label = post.one("label")?.to_owned();
    let formula = post.one("formula")?.to_owned();
    let kind = match post.one("kind")? {
        "earning" => Kind::Earning,
        "deduction" => Kind::Deduction,
        _ => return Err(ActionError::Invalid),
    };
    let input = PayItemInput {
        id: post.maybe("id")?.map(|v| id_of(&v)).transpose()?,
        name: name.clone(),
        label: label.clone(),
        kind,
        formula: formula.clone(),
        active: post.ticked("active")?,
    };
    let refused = if !name_ok(&name) || name == SALARY {
        Some("items/problem/name/0".to_owned())
    } else if !line_ok(&label, 80) {
        Some("items/problem/label/0".to_owned())
    } else {
        Formula::parse(&formula).err().map(|e| explain(&e))
    };
    if let Some(page) = refused {
        // Only someone who may save pay items is told why; anyone else is refused as usual.
        if !holds(ctx, "payroll.setup").await {
            return Err(ActionError::Denied);
        }
        return Ok(format!("to:{page}"));
    }
    match run::<Save>(ctx, input).await {
        Ok(id) => Ok(id.to_string()),
        Err(ActionError::Invalid) => Ok("to:items/problem/order/0".to_owned()),
        Err(other) => Err(other),
    }
}

/// A posted screen action. Each name maps to one action of this plugin, run as the signed-in
/// caller, which decides everything else.
pub fn act<'a>(
    ctx: &'a Ctx<'a>,
    name: &'a str,
    form: &'a [(String, String)],
) -> ScreenActionFuture<'a> {
    Box::pin(async move {
        let post = Posted(form);
        match name {
            "retention_purge" => {
                use crate::actions::retention::{Erasable, PurgeInput, purge};
                post.only(&["data_type", "confirm_count", "reason"])?;
                let data_type =
                    Erasable::from_slug(post.one("data_type")?).ok_or(ActionError::Invalid)?;
                let count = post
                    .one("confirm_count")?
                    .parse()
                    .map_err(|_| ActionError::Invalid)?;
                purge(
                    ctx,
                    PurgeInput {
                        data_type,
                        confirm_count: Some(count),
                        reason: post.one("reason")?.to_owned(),
                    },
                )
                .await?;
                Ok(String::new())
            }
            "pay_item_save" => save_item(ctx, &post).await,
            "salary_set" => {
                post.only(&["person", "salary", "bank_account", "bank_sort_code"])?;
                let id = run::<Set>(
                    ctx,
                    SalaryInput {
                        person: post.id("person")?,
                        salary: minor_units(post.one("salary")?)?,
                        bank_account: post.maybe("bank_account")?,
                        bank_sort_code: post.maybe("bank_sort_code")?,
                    },
                )
                .await?;
                Ok(id.to_string())
            }
            "run_create" => {
                post.only(&["period"])?;
                let id = run::<Create>(
                    ctx,
                    CreateInput {
                        period: post.one("period")?.trim().to_owned(),
                    },
                )
                .await?;
                Ok(format!("to:run/{id}"))
            }
            "run_input_set" => {
                post.only(&["run", "person", "name", "value"])?;
                let id = run::<InputSet>(
                    ctx,
                    InputSetInput {
                        run: post.id("run")?,
                        person: post.id("person")?,
                        name: post.one("name")?.trim().to_owned(),
                        value: post
                            .one("value")?
                            .trim()
                            .parse()
                            .map_err(|_| ActionError::Invalid)?,
                    },
                )
                .await?;
                Ok(id.to_string())
            }
            "run_calculate" => {
                post.only(&["run"])?;
                let id = post.id("run")?;
                match run::<Calculate>(ctx, RunRef { run: id }).await {
                    Ok(totals) => Ok(totals.lines.to_string()),
                    Err(ActionError::Invalid) => Ok(format!("to:run/{id}/problem")),
                    Err(other) => Err(other),
                }
            }
            "run_submit" | "run_reopen" | "run_approve" | "run_lock" => {
                post.only(&["run"])?;
                let input = RunRef {
                    run: post.id("run")?,
                };
                let done = match name {
                    "run_submit" => run::<Submit>(ctx, input).await,
                    "run_reopen" => run::<Reopen>(ctx, input).await,
                    "run_approve" => run::<Approve>(ctx, input).await,
                    _ => run::<Lock>(ctx, input).await,
                }?;
                Ok(done.to_string())
            }
            _ => Err(ActionError::NotFound),
        }
    })
}

/// Generated bytes as a file the web layer can stream. The file is unlinked as soon as it is
/// made (and is private to this process while it exists), so nothing is left on disk.
fn file_of(bytes: &[u8]) -> Result<std::fs::File, ActionError> {
    use std::io::{Seek, Write};
    use std::os::unix::fs::OpenOptionsExt;
    let path = std::env::temp_dir().join(format!("bb-payroll-{}", Uuid::now_v7()));
    let mut file = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&path)
        .map_err(|_| ActionError::Storage)?;
    let _ = std::fs::remove_file(&path);
    file.write_all(bytes).map_err(|_| ActionError::Storage)?;
    file.rewind().map_err(|_| ActionError::Storage)?;
    Ok(file)
}

fn download<'a>(ctx: &'a Ctx<'a>, id: &'a str) -> DownloadFuture<'a> {
    Box::pin(async move {
        let (name, content_type, bytes) = match id.split_once('_') {
            Some(("slip", rest)) => {
                let (run_id, person) = rest.split_once('_').ok_or(ActionError::NotFound)?;
                let (run_id, person) = (id_of(run_id)?, id_of(person)?);
                let pdf = queries::payslip_pdf(ctx, run_id, person).await?;
                let period = queries::payslip(ctx, run_id, person).await?.period;
                (format!("payslip-{period}.pdf"), "application/pdf", pdf)
            }
            Some(("csv", rest)) => {
                let exported = run::<Csv>(
                    ctx,
                    ExportInput {
                        run: id_of(rest)?,
                        format: ExportFormat::ProviderCsv,
                    },
                )
                .await?;
                (exported.file_name, "text/csv", exported.csv.into_bytes())
            }
            _ => return Err(ActionError::NotFound),
        };
        Ok(DownloadFile {
            name,
            content_type,
            size_bytes: bytes.len() as u64,
            file: file_of(&bytes)?,
        })
    })
}

/// Payroll takes no uploads: a post to the upload route is refused.
fn upload<'a>(
    _: &'a Ctx<'a>,
    _: &'a [(String, String)],
    _: backbone_core::screens::PendingUpload,
) -> UploadFuture<'a> {
    Box::pin(async { Err(ActionError::Denied) })
}

/// What the web layer calls for downloads on Payroll screens.
pub const FILE_HOOKS: FileHooks = FileHooks { upload, download };

#[cfg(test)]
mod tests;
