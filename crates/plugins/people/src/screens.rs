//! People screens for the web crate to render (decision 0039). They read through the same
//! authorised queries as everything else, so scope and company are decided there, and every
//! change is posted to one of this plugin's actions through [`act`].
use crate::actions::approval::{Issue, IssueInput, Use as UseLink, UseInput};
use crate::actions::attendance::{CheckIn, CheckOut, Mark};
use crate::actions::documents::{
    Abandon, DocumentInput, Fetch, Kind, Publish, Reserve, ReserveInput, Stage, StageInput, Unlink,
};
use crate::actions::employee::{
    EmployeeInput, EndInput, Field, IdentityInput, IdentityReveal, IdentitySet, RevealInput,
};
use crate::actions::leave::{BalanceInput, BalanceSet, Decide, DecideInput, Request, RequestInput};
use crate::actions::settings::{
    HolidayAdd, HolidayInput, HolidayRemove, HolidayRemoveInput, LeaveTypeInput, LeaveTypeSave,
};
use crate::queries::{
    self, Paged, approver_choices, balances, get_employee, holds, leave_types, list_documents,
    list_employees, my_requests, pending_decisions, people_without_profile, recent_attendance,
};
use backbone_core::actions::{ActionError, Ctx, run};
use backbone_core::screens::{
    Block, Cell, DownloadFile, DownloadFuture, FieldKind, FileHooks, FileRow, FormField,
    PendingUpload, Screen, ScreenActionFuture, ScreenFuture, UploadFuture,
};
use uuid::Uuid;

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

/// `1.2 MB`, `340 KB` or `12 B`: for display only.
fn size_text(bytes: i64) -> String {
    const KB: i64 = 1024;
    const MB: i64 = 1024 * 1024;
    if bytes >= MB {
        format!("{}.{} MB", bytes / MB, (bytes % MB) * 10 / MB)
    } else if bytes >= KB {
        format!("{} KB", bytes / KB)
    } else {
        format!("{bytes} B")
    }
}

fn status_label(status: &str) -> &'static str {
    match status {
        "approved" => "people-status-approved",
        "declined" => "people-status-declined",
        _ => "people-status-pending",
    }
}

fn yes_no(value: bool) -> Cell {
    Cell::Label(if value { "people-yes" } else { "people-no" })
}

fn id_of(text: &str) -> Result<Uuid, ActionError> {
    text.parse().map_err(|_| ActionError::Invalid)
}

/// A page number in a path (`3`), or `0` for none. Anything else is not a page.
fn page_of(text: &str) -> Result<i64, ActionError> {
    if text.is_empty() {
        return Ok(0);
    }
    if text.len() > 5 || !text.bytes().all(|b| b.is_ascii_digit()) {
        return Err(ActionError::NotFound);
    }
    text.parse().map_err(|_| ActionError::NotFound)
}

/// "Newer" and "Older" links around a list that is `base` for page 0 and `base/<n>` after.
fn pager<T>(base: &str, page: i64, list: &Paged<T>) -> Vec<Block> {
    let mut blocks = Vec::new();
    if page > 0 {
        let to = if page == 1 {
            base.to_owned()
        } else {
            format!("{base}/{}", page - 1)
        };
        blocks.push(link("people-page-newer", to));
    }
    if list.more {
        blocks.push(link("people-page-older", format!("{base}/{}", page + 1)));
    }
    blocks
}

async fn home(ctx: &Ctx<'_>) -> Result<Screen, ActionError> {
    // Which doors to show. Each page still checks the caller itself.
    let mut blocks = vec![Block::Text("people-home-intro")];
    if holds(ctx, "people.view").await {
        blocks.push(link("people-nav-staff", "staff"));
    }
    if holds(ctx, "people.attend").await {
        blocks.push(link("people-nav-attendance", "attendance"));
    }
    if holds(ctx, "people.leave").await {
        blocks.push(link("people-nav-leave", "leave"));
    }
    if holds(ctx, "people.approve").await {
        blocks.push(link("people-nav-approvals", "leave/approvals"));
    }
    if holds(ctx, "people.configure").await {
        blocks.push(link("people-nav-settings", "leave/settings"));
    }
    Ok(Screen {
        title: "people-home-title",
        blocks,
    })
}

async fn staff_list(ctx: &Ctx<'_>) -> Result<Screen, ActionError> {
    let rows = list_employees(ctx)
        .await?
        .into_iter()
        .map(|e| {
            vec![
                Cell::Link {
                    text: e.name,
                    to: format!("staff/{}", e.person),
                },
                text(e.job_title),
                text(e.start_date),
                text(e.end_date.unwrap_or_default()),
            ]
        })
        .collect();
    let mut blocks = vec![Block::Text("people-staff-intro")];
    if holds(ctx, "people.edit").await {
        blocks.push(link("people-staff-add", "staff/new"));
    }
    blocks.push(Block::Table {
        head: vec![
            "people-col-name",
            "people-col-job",
            "people-col-start",
            "people-col-end",
        ],
        rows,
        empty: "people-staff-empty",
    });
    Ok(Screen {
        title: "people-staff-title",
        blocks,
    })
}

/// The add form (`None`) or the change form for one profile.
async fn staff_form(ctx: &Ctx<'_>, person: Option<Uuid>) -> Result<Screen, ActionError> {
    let mut fields = Vec::new();
    let current = match person {
        Some(person) => Some(get_employee(ctx, person).await?),
        None => None,
    };
    let everyone = list_employees(ctx).await.unwrap_or_default();
    match &current {
        Some(employee) => fields.push(hidden("person", employee.person)),
        None => {
            let options: Vec<_> = people_without_profile(ctx)
                .await?
                .into_iter()
                .map(|(id, name)| (id.to_string(), text(name)))
                .collect();
            if options.is_empty() {
                return Ok(Screen {
                    title: "people-staff-title",
                    blocks: vec![
                        link("people-staff-title", "staff"),
                        Block::Text("people-form-no-people"),
                    ],
                });
            }
            fields.push(field(
                "person",
                "people-form-person",
                Some("people-form-person-help"),
                FieldKind::Choice {
                    value: String::new(),
                    options,
                },
            ));
        }
    }
    fields.push(field(
        "job_title",
        "people-form-job",
        None,
        FieldKind::Text(
            current
                .as_ref()
                .map(|e| e.job_title.clone())
                .unwrap_or_default(),
        ),
    ));
    let mut managers = vec![(String::new(), Cell::Label("people-form-manager-none"))];
    managers.extend(
        everyone
            .iter()
            .filter(|e| Some(e.person) != person)
            .map(|e| (e.person.to_string(), text(e.name.clone()))),
    );
    fields.push(field(
        "manager",
        "people-form-manager",
        None,
        FieldKind::Choice {
            value: current
                .as_ref()
                .and_then(|e| e.manager)
                .map(|m| m.to_string())
                .unwrap_or_default(),
            options: managers,
        },
    ));
    fields.push(field(
        "country",
        "people-form-country",
        Some("people-form-country-help"),
        // The profile shows the company's country when it has none of its own; saving that
        // value would pin it, so the box starts empty when it is only inherited.
        FieldKind::Text(String::new()),
    ));
    fields.push(field(
        "start_date",
        "people-form-start",
        None,
        FieldKind::Date(
            current
                .as_ref()
                .map(|e| e.start_date.clone())
                .unwrap_or_default(),
        ),
    ));
    let back = person.map_or_else(|| "staff".to_owned(), |p| format!("staff/{p}"));
    let mut blocks = vec![
        link("people-staff-title", "staff"),
        Block::Form {
            action: "employee_save",
            back,
            fields,
            submit: "people-form-save",
        },
    ];
    if let (Some(person), true) = (person, holds(ctx, "people.identity").await) {
        blocks.push(Block::Heading("people-identity-title"));
        blocks.push(Block::Form {
            action: "identity_set",
            back: format!("staff/{person}"),
            fields: vec![
                hidden("person", person),
                field(
                    "id_number",
                    "people-identity-id",
                    Some("people-identity-help"),
                    FieldKind::Text(String::new()),
                ),
                field(
                    "national_insurance",
                    "people-identity-ni",
                    None,
                    FieldKind::Text(String::new()),
                ),
            ],
            submit: "people-identity-save",
        });
    }
    Ok(Screen {
        title: "people-profile-title",
        blocks,
    })
}

async fn profile(ctx: &Ctx<'_>, person: Uuid) -> Result<Screen, ActionError> {
    let e = get_employee(ctx, person).await?;
    let can_edit = holds(ctx, "people.edit").await;
    let back = format!("staff/{person}");
    let mut blocks = vec![
        Block::Section(text(e.name.clone())),
        Block::Table {
            head: vec![
                "people-col-job",
                "people-col-country",
                "people-col-start",
                "people-col-end",
            ],
            rows: vec![vec![
                text(e.job_title.clone()),
                text(e.country.clone()),
                text(e.start_date.clone()),
                text(e.end_date.clone().unwrap_or_default()),
            ]],
            empty: "people-staff-empty",
        },
    ];
    // The masked numbers come back only for a holder of `people.identity` over this profile.
    if e.id_number.is_some() || e.national_insurance.is_some() {
        blocks.push(Block::Heading("people-identity-title"));
        blocks.push(Block::Table {
            head: vec!["people-col-id-number", "people-col-ni"],
            rows: vec![vec![
                text(e.id_number.clone().unwrap_or_default()),
                text(e.national_insurance.clone().unwrap_or_default()),
            ]],
            empty: "people-staff-empty",
        });
        blocks.push(Block::Text("people-reveal-note"));
        if e.id_number.is_some() {
            blocks.push(link("people-reveal-id", format!("{back}/reveal/id_number")));
        }
        if e.national_insurance.is_some() {
            blocks.push(link(
                "people-reveal-ni",
                format!("{back}/reveal/national_insurance"),
            ));
        }
    }
    if can_edit {
        blocks.push(link("people-profile-edit", format!("{back}/edit")));
    }
    blocks.push(link(
        "people-profile-attendance",
        format!("{back}/attendance"),
    ));
    blocks.push(link("people-staff-title", "staff"));

    // Leave balances for this year; a caller who may not see them simply gets no section.
    let mut this_year = String::new();
    if let Ok(view) = balances(ctx, person, None).await {
        this_year = view.year.to_string();
        blocks.push(Block::Heading("people-balances-title"));
        blocks.push(Block::Section(text(view.year.to_string())));
        blocks.push(balance_table(&view));
    }
    if can_edit {
        let kinds = leave_types(ctx).await.unwrap_or_default();
        if !kinds.is_empty() {
            blocks.push(Block::Heading("people-balance-title"));
            blocks.push(Block::Form {
                action: "balance_set",
                back: back.clone(),
                fields: vec![
                    hidden("person", person),
                    field(
                        "leave_type",
                        "people-request-type",
                        None,
                        FieldKind::Choice {
                            value: String::new(),
                            options: kinds
                                .into_iter()
                                .map(|t| (t.id.to_string(), text(t.name)))
                                .collect(),
                        },
                    ),
                    field(
                        "year",
                        "people-balance-year",
                        None,
                        FieldKind::Text(this_year),
                    ),
                    field(
                        "allowance_days",
                        "people-balance-days",
                        None,
                        FieldKind::Text(String::new()),
                    ),
                ],
                submit: "people-balance-save",
            });
        }
    }

    blocks.push(Block::Heading("people-docs-title"));
    let documents = list_documents(ctx, person).await?;
    blocks.push(Block::Files {
        field: "person",
        item: person.to_string(),
        back: back.clone(),
        items: documents
            .iter()
            .map(|d| FileRow {
                name: d.name.clone(),
                size: size_text(d.size_bytes),
                to: format!("download/{}", d.id),
            })
            .collect(),
        empty: "people-docs-empty",
    });
    if can_edit && !documents.is_empty() {
        blocks.push(Block::Heading("people-docs-remove-title"));
        for d in &documents {
            blocks.push(Block::Section(text(d.name.clone())));
            blocks.push(Block::Form {
                action: "document_unlink",
                back: back.clone(),
                fields: vec![hidden("document", d.id)],
                submit: "people-docs-remove",
            });
        }
    }
    if can_edit && e.end_date.is_none() {
        blocks.push(Block::Heading("people-end-title"));
        blocks.push(Block::Form {
            action: "employee_end",
            back,
            fields: vec![
                hidden("person", person),
                field(
                    "end_date",
                    "people-end-date",
                    Some("people-end-help"),
                    FieldKind::Date(String::new()),
                ),
            ],
            submit: "people-end-submit",
        });
    }
    Ok(Screen {
        title: "people-profile-title",
        blocks,
    })
}

fn balance_table(view: &queries::BalanceView) -> Block {
    Block::Table {
        head: vec![
            "people-col-type",
            "people-col-allowance",
            "people-col-taken",
            "people-col-pending",
        ],
        rows: view
            .rows
            .iter()
            .map(|b| {
                vec![
                    text(b.leave_type.clone()),
                    text(b.allowance.to_string()),
                    text(b.taken.to_string()),
                    text(b.pending.to_string()),
                ]
            })
            .collect(),
        empty: "people-balances-empty",
    }
}

/// Shows one identity number in the clear. Opening this page is the reveal: it runs the
/// audited action, so it is recorded who looked and when. Session cookies are `SameSite=Strict`
/// and screens are never cached, so another site cannot trigger it.
async fn reveal(ctx: &Ctx<'_>, person: Uuid, which: &str) -> Result<Screen, ActionError> {
    let field = match which {
        "id_number" => Field::IdNumber,
        "national_insurance" => Field::NationalInsurance,
        _ => return Err(ActionError::NotFound),
    };
    let shown = run::<IdentityReveal>(ctx, RevealInput { person, field }).await?;
    Ok(Screen {
        title: "people-reveal-title",
        blocks: vec![
            Block::Text("people-reveal-shown"),
            Block::Section(text(shown.value)),
            link("people-reveal-back", format!("staff/{person}")),
        ],
    })
}

async fn attendance_page(
    ctx: &Ctx<'_>,
    person: Option<Uuid>,
    page: i64,
) -> Result<Screen, ActionError> {
    let me = backbone_core::actions::current_person(ctx).await?;
    let person = person.unwrap_or(me);
    let base = if person == me {
        "attendance".to_owned()
    } else {
        format!("staff/{person}/attendance")
    };
    let list = recent_attendance(ctx, person, page).await?;
    let mut blocks = vec![Block::Text("people-attendance-intro")];
    if person == me {
        let checked_in = queries::is_checked_in(ctx).await?;
        blocks.push(Block::Text(if checked_in {
            "people-attendance-in"
        } else {
            "people-attendance-out"
        }));
        blocks.push(Block::Form {
            action: if checked_in { "check_out" } else { "check_in" },
            back: "attendance".to_owned(),
            fields: Vec::new(),
            submit: if checked_in {
                "people-checkout"
            } else {
                "people-checkin"
            },
        });
    } else {
        blocks.push(link("people-profile-title", format!("staff/{person}")));
    }
    blocks.push(Block::Table {
        head: vec!["people-col-day", "people-col-in", "people-col-out"],
        rows: list
            .rows
            .iter()
            .map(|a| {
                vec![
                    text(a.work_date.clone()),
                    text(a.checked_in.clone()),
                    a.checked_out
                        .clone()
                        .map_or(Cell::Label("people-still-in"), Cell::Text),
                ]
            })
            .collect(),
        empty: "people-attendance-empty",
    });
    blocks.extend(pager(&base, page, &list));
    Ok(Screen {
        title: "people-attendance-title",
        blocks,
    })
}

fn leave_cells(r: &queries::LeaveRow) -> Vec<Cell> {
    vec![
        text(r.person_name.clone()),
        text(r.leave_type.clone()),
        text(r.starts_on.clone()),
        text(r.ends_on.clone()),
        text(r.days.to_string()),
        Cell::Label(status_label(&r.status)),
    ]
}

const LEAVE_HEAD: [&str; 6] = [
    "people-col-person",
    "people-col-type",
    "people-col-from",
    "people-col-to",
    "people-col-days",
    "people-col-status",
];

async fn leave_page(ctx: &Ctx<'_>, page: i64) -> Result<Screen, ActionError> {
    let me = backbone_core::actions::current_person(ctx).await?;
    let list = my_requests(ctx, page).await?;
    let view = balances(ctx, me, None).await?;
    let kinds = leave_types(ctx).await?;
    let mut blocks = vec![
        Block::Text("people-leave-intro"),
        Block::Heading("people-balances-title"),
        Block::Section(text(view.year.to_string())),
        balance_table(&view),
        Block::Heading("people-request-title"),
    ];
    if kinds.is_empty() {
        blocks.push(Block::Text("people-types-empty"));
    } else {
        blocks.push(Block::Form {
            action: "leave_request",
            back: "leave".to_owned(),
            fields: vec![
                field(
                    "leave_type",
                    "people-request-type",
                    None,
                    FieldKind::Choice {
                        value: String::new(),
                        options: kinds
                            .into_iter()
                            .map(|t| (t.id.to_string(), text(t.name)))
                            .collect(),
                    },
                ),
                field(
                    "starts_on",
                    "people-request-from",
                    None,
                    FieldKind::Date(String::new()),
                ),
                field(
                    "ends_on",
                    "people-request-to",
                    Some("people-request-help"),
                    FieldKind::Date(String::new()),
                ),
            ],
            submit: "people-request-submit",
        });
    }
    blocks.push(Block::Heading("people-requests-title"));
    blocks.push(Block::Table {
        head: LEAVE_HEAD.to_vec(),
        rows: list.rows.iter().map(leave_cells).collect(),
        empty: "people-requests-empty",
    });
    blocks.extend(pager("leave", page, &list));
    if holds(ctx, "people.approve").await {
        blocks.push(link("people-nav-approvals", "leave/approvals"));
    }
    if holds(ctx, "people.configure").await {
        blocks.push(link("people-nav-settings", "leave/settings"));
    }
    Ok(Screen {
        title: "people-leave-title",
        blocks,
    })
}

async fn approvals(ctx: &Ctx<'_>, page: i64) -> Result<Screen, ActionError> {
    let list = pending_decisions(ctx, page).await?;
    let mut blocks = vec![Block::Text("people-approvals-intro")];
    if list.rows.is_empty() {
        blocks.push(Block::Text("people-approvals-empty"));
    }
    for r in &list.rows {
        blocks.push(Block::Table {
            head: LEAVE_HEAD[..5].to_vec(),
            rows: vec![leave_cells(r)[..5].to_vec()],
            empty: "people-approvals-empty",
        });
        for (approve, submit) in [("true", "people-approve"), ("false", "people-decline")] {
            blocks.push(Block::Form {
                action: "leave_decide",
                back: "leave/approvals".to_owned(),
                fields: vec![hidden("request", r.id), hidden("approve", approve)],
                submit,
            });
        }
        let choices = approver_choices(ctx, r.id).await?;
        if choices.is_empty() {
            blocks.push(Block::Text("people-ask-none"));
        } else {
            blocks.push(Block::Form {
                action: "approval_link_issue",
                back: "leave/approvals".to_owned(),
                fields: vec![
                    hidden("request", r.id),
                    field(
                        "approver",
                        "people-ask-approver",
                        Some("people-ask-help"),
                        FieldKind::Choice {
                            value: String::new(),
                            options: choices
                                .into_iter()
                                .map(|(id, name)| (id.to_string(), text(name)))
                                .collect(),
                        },
                    ),
                    field(
                        "valid_hours",
                        "people-ask-hours",
                        Some("people-ask-hours-help"),
                        FieldKind::Text("48".to_owned()),
                    ),
                ],
                submit: "people-ask-submit",
            });
        }
    }
    blocks.extend(pager("leave/approvals", page, &list));
    blocks.push(link("people-nav-leave", "leave"));
    Ok(Screen {
        title: "people-approvals-title",
        blocks,
    })
}

/// The page behind the emailed link. Reading it never spends the link; it only shows the
/// named approver who asked and for which dates, with the two buttons.
async fn approve_page(ctx: &Ctx<'_>, token: &str) -> Result<Screen, ActionError> {
    let view = queries::link_view(ctx, token).await?;
    let mut blocks = vec![
        Block::Text("people-link-intro"),
        Block::Table {
            head: LEAVE_HEAD[..5].to_vec(),
            rows: vec![vec![
                text(view.person_name),
                text(view.leave_type),
                text(view.starts_on),
                text(view.ends_on),
                text(view.days.to_string()),
            ]],
            empty: "people-approvals-empty",
        },
    ];
    for (approve, submit) in [("true", "people-approve"), ("false", "people-decline")] {
        blocks.push(Block::Form {
            action: "approval_link_use",
            back: "leave/approvals".to_owned(),
            fields: vec![hidden("token", token), hidden("approve", approve)],
            submit,
        });
    }
    blocks.push(link("people-nav-approvals", "leave/approvals"));
    Ok(Screen {
        title: "people-link-title",
        blocks,
    })
}

/// Shown after a link was emailed. It never shows the link.
fn ask_sent() -> Screen {
    Screen {
        title: "people-ask-sent-title",
        blocks: vec![
            Block::Text("people-ask-sent"),
            link("people-nav-approvals", "leave/approvals"),
        ],
    }
}

async fn settings(ctx: &Ctx<'_>, page: i64) -> Result<Screen, ActionError> {
    let holidays = queries::holidays(ctx, page).await?;
    let kinds = leave_types(ctx).await?;
    let mut blocks = vec![
        Block::Heading("people-types-title"),
        Block::Table {
            head: vec!["people-col-name", "people-col-paid", "people-col-allowance"],
            rows: kinds
                .iter()
                .map(|t| {
                    vec![
                        Cell::Link {
                            text: t.name.clone(),
                            to: format!("leave/settings/type/{}", t.id),
                        },
                        yes_no(t.paid),
                        text(t.default_days.to_string()),
                    ]
                })
                .collect(),
            empty: "people-types-empty",
        },
        link("people-type-new", "leave/settings/type/new"),
        Block::Heading("people-holidays-title"),
        Block::Table {
            head: vec![
                "people-holiday-country",
                "people-holiday-date",
                "people-holiday-name",
            ],
            rows: holidays
                .rows
                .iter()
                .map(|h| {
                    vec![
                        text(h.country.clone()),
                        text(h.on_date.clone()),
                        Cell::Link {
                            text: h.name.clone(),
                            to: format!("leave/settings/holiday/{}", h.id),
                        },
                    ]
                })
                .collect(),
            empty: "people-holidays-empty",
        },
    ];
    blocks.extend(pager("leave/settings", page, &holidays));
    blocks.push(Block::Heading("people-holiday-add-title"));
    blocks.push(Block::Form {
        action: "holiday_add",
        back: "leave/settings".to_owned(),
        fields: vec![
            field(
                "country",
                "people-holiday-country",
                Some("people-form-country-help"),
                FieldKind::Text(String::new()),
            ),
            field(
                "on_date",
                "people-holiday-date",
                None,
                FieldKind::Date(String::new()),
            ),
            field(
                "name",
                "people-holiday-name",
                None,
                FieldKind::Text(String::new()),
            ),
        ],
        submit: "people-holiday-add",
    });
    blocks.push(link("people-nav-leave", "leave"));
    Ok(Screen {
        title: "people-settings-title",
        blocks,
    })
}

async fn type_form(ctx: &Ctx<'_>, which: &str) -> Result<Screen, ActionError> {
    let current = if which == "new" {
        None
    } else {
        let id = id_of(which)?;
        Some(
            leave_types(ctx)
                .await?
                .into_iter()
                .find(|t| t.id == id)
                .ok_or(ActionError::NotFound)?,
        )
    };
    // Only holders of `people.configure` may open this page, whatever else they hold.
    if !holds(ctx, "people.configure").await {
        return Err(ActionError::Denied);
    }
    let mut fields = Vec::new();
    if let Some(t) = &current {
        fields.push(hidden("id", t.id));
    }
    fields.push(field(
        "name",
        "people-type-name",
        None,
        FieldKind::Text(current.as_ref().map(|t| t.name.clone()).unwrap_or_default()),
    ));
    fields.push(field(
        "paid",
        "people-type-paid",
        None,
        FieldKind::Check(current.as_ref().is_none_or(|t| t.paid)),
    ));
    fields.push(field(
        "default_days",
        "people-type-days",
        Some("people-type-days-help"),
        FieldKind::Text(
            current
                .as_ref()
                .map(|t| t.default_days.to_string())
                .unwrap_or_else(|| "25".to_owned()),
        ),
    ));
    Ok(Screen {
        title: "people-settings-title",
        blocks: vec![
            link("people-settings-title", "leave/settings"),
            Block::Form {
                action: "leave_type_save",
                back: "leave/settings".to_owned(),
                fields,
                submit: "people-type-save",
            },
        ],
    })
}

async fn holiday_page(ctx: &Ctx<'_>, id: &str) -> Result<Screen, ActionError> {
    let h = queries::holiday(ctx, id_of(id)?).await?;
    Ok(Screen {
        title: "people-settings-title",
        blocks: vec![
            link("people-settings-title", "leave/settings"),
            Block::Table {
                head: vec![
                    "people-holiday-country",
                    "people-holiday-date",
                    "people-holiday-name",
                ],
                rows: vec![vec![text(h.country), text(h.on_date), text(h.name)]],
                empty: "people-holidays-empty",
            },
            Block::Form {
                action: "holiday_remove",
                back: "leave/settings".to_owned(),
                fields: vec![hidden("id", h.id)],
                submit: "people-holiday-remove",
            },
        ],
    })
}

/// The screen for a sub-path of the People area. The home page lists what the caller may open.
pub fn screen<'a>(ctx: &'a Ctx<'a>, path: &'a str) -> ScreenFuture<'a> {
    Box::pin(async move {
        let parts: Vec<&str> = path.split('/').collect();
        match parts.as_slice() {
            [""] => home(ctx).await,
            ["staff"] => staff_list(ctx).await,
            ["staff", "new"] => staff_form(ctx, None).await,
            ["staff", id] => profile(ctx, id_of(id)?).await,
            ["staff", id, "edit"] => staff_form(ctx, Some(id_of(id)?)).await,
            ["staff", id, "reveal", which] => reveal(ctx, id_of(id)?, which).await,
            ["staff", id, "attendance"] => attendance_page(ctx, Some(id_of(id)?), 0).await,
            ["staff", id, "attendance", n] => {
                attendance_page(ctx, Some(id_of(id)?), page_of(n)?).await
            }
            ["attendance"] => attendance_page(ctx, None, 0).await,
            ["attendance", n] => attendance_page(ctx, None, page_of(n)?).await,
            ["leave"] => leave_page(ctx, 0).await,
            ["approve", token] => approve_page(ctx, token).await,
            ["leave", "approvals"] => approvals(ctx, 0).await,
            ["leave", "approvals", "sent"] => Ok(ask_sent()),
            ["leave", "approvals", n] => approvals(ctx, page_of(n)?).await,
            ["leave", "settings"] => settings(ctx, 0).await,
            ["leave", "settings", "type", which] => type_form(ctx, which).await,
            ["leave", "settings", "holiday", id] => holiday_page(ctx, id).await,
            ["leave", "settings", n] => settings(ctx, page_of(n)?).await,
            ["leave", n] => leave_page(ctx, page_of(n)?).await,
            _ => Err(ActionError::NotFound),
        }
    })
}

/// Reads posted form fields strictly: an unknown, repeated or missing field and a malformed
/// id, date or number are all `Invalid`.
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

    fn number<T: std::str::FromStr>(&self, wanted: &str) -> Result<T, ActionError> {
        self.one(wanted)?
            .trim()
            .parse()
            .map_err(|_| ActionError::Invalid)
    }

    /// A tick box: `on` or absent.
    fn ticked(&self, wanted: &str) -> Result<bool, ActionError> {
        match self.maybe(wanted)?.as_deref() {
            None => Ok(false),
            Some("on") => Ok(true),
            Some(_) => Err(ActionError::Invalid),
        }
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
            "employee_save" => {
                post.only(&["person", "job_title", "manager", "country", "start_date"])?;
                let saved = run::<crate::actions::employee::Save>(
                    ctx,
                    EmployeeInput {
                        person: post.id("person")?,
                        job_title: post.one("job_title")?.to_owned(),
                        manager: post.maybe("manager")?.map(|m| id_of(&m)).transpose()?,
                        country: post.maybe("country")?.map(|c| c.to_uppercase()),
                        start_date: post.one("start_date")?.to_owned(),
                    },
                )
                .await?;
                Ok(saved.to_string())
            }
            "employee_end" => {
                post.only(&["person", "end_date"])?;
                run::<crate::actions::employee::End>(
                    ctx,
                    EndInput {
                        person: post.id("person")?,
                        end_date: post.one("end_date")?.to_owned(),
                    },
                )
                .await?;
                Ok(String::new())
            }
            "identity_set" => {
                post.only(&["person", "id_number", "national_insurance"])?;
                run::<IdentitySet>(
                    ctx,
                    IdentityInput {
                        person: post.id("person")?,
                        id_number: post.maybe("id_number")?,
                        national_insurance: post.maybe("national_insurance")?,
                    },
                )
                .await?;
                Ok(String::new())
            }
            "check_in" | "check_out" => {
                post.only(&[])?;
                if name == "check_in" {
                    run::<CheckIn>(ctx, Mark::default()).await?;
                } else {
                    run::<CheckOut>(ctx, Mark::default()).await?;
                }
                Ok(String::new())
            }
            "leave_request" => {
                post.only(&["leave_type", "starts_on", "ends_on"])?;
                let leave_type = post.id("leave_type")?;
                let starts_on = post.one("starts_on")?.to_owned();
                let ends_on = post.one("ends_on")?.to_owned();
                let asked = run::<Request>(
                    ctx,
                    RequestInput {
                        leave_type,
                        starts_on: starts_on.clone(),
                        ends_on: ends_on.clone(),
                    },
                )
                .await;
                match asked {
                    // Say which rule stopped it: no allowance set for that year, not enough
                    // days left, or dates that overlap a request already made.
                    Err(ActionError::Conflict) => {
                        match queries::leave_refusal(ctx, leave_type, &starts_on, &ends_on).await {
                            Ok(Some(reason)) => Err(ActionError::Refused(reason)),
                            _ => Err(ActionError::Conflict),
                        }
                    }
                    other => other.map(|id| id.to_string()),
                }
            }
            "leave_decide" => {
                post.only(&["request", "approve"])?;
                let approve = match post.one("approve")? {
                    "true" => true,
                    "false" => false,
                    _ => return Err(ActionError::Invalid),
                };
                run::<Decide>(
                    ctx,
                    DecideInput {
                        request: post.id("request")?,
                        approve,
                    },
                )
                .await?;
                Ok(String::new())
            }
            "approval_link_issue" => {
                post.only(&["request", "approver", "valid_hours"])?;
                run::<Issue>(
                    ctx,
                    IssueInput {
                        request: post.id("request")?,
                        approver: post.id("approver")?,
                        valid_hours: post.number("valid_hours")?,
                    },
                )
                .await?;
                // The token stays unseen: it only travels in the email.
                Ok("to:leave/approvals/sent".to_owned())
            }
            "approval_link_use" => {
                post.only(&["token", "approve"])?;
                let approve = match post.one("approve")? {
                    "true" => true,
                    "false" => false,
                    _ => return Err(ActionError::Invalid),
                };
                run::<UseLink>(
                    ctx,
                    UseInput {
                        token: post.one("token")?.to_owned(),
                        approve,
                    },
                )
                .await?;
                Ok(String::new())
            }
            "balance_set" => {
                post.only(&["person", "leave_type", "year", "allowance_days"])?;
                run::<BalanceSet>(
                    ctx,
                    BalanceInput {
                        person: post.id("person")?,
                        leave_type: post.id("leave_type")?,
                        year: post.number("year")?,
                        allowance_days: post.number("allowance_days")?,
                    },
                )
                .await?;
                Ok(String::new())
            }
            "leave_type_save" => {
                post.only(&["id", "name", "paid", "default_days"])?;
                let id = run::<LeaveTypeSave>(
                    ctx,
                    LeaveTypeInput {
                        id: post.maybe("id")?.map(|v| id_of(&v)).transpose()?,
                        name: post.one("name")?.to_owned(),
                        paid: post.ticked("paid")?,
                        default_days: post.number("default_days")?,
                    },
                )
                .await?;
                Ok(id.to_string())
            }
            "holiday_add" => {
                post.only(&["country", "on_date", "name"])?;
                run::<HolidayAdd>(
                    ctx,
                    HolidayInput {
                        country: post.one("country")?.trim().to_uppercase(),
                        on_date: post.one("on_date")?.to_owned(),
                        name: post.one("name")?.to_owned(),
                    },
                )
                .await?;
                Ok(String::new())
            }
            "holiday_remove" => {
                post.only(&["id"])?;
                run::<HolidayRemove>(ctx, HolidayRemoveInput { id: post.id("id")? }).await?;
                Ok(String::new())
            }
            "document_unlink" => {
                post.only(&["document"])?;
                run::<Unlink>(
                    ctx,
                    DocumentInput {
                        document: post.id("document")?,
                    },
                )
                .await?;
                Ok(String::new())
            }
            _ => Err(ActionError::NotFound),
        }
    })
}

/// Stores an upload that is already in staging: reserve, stage, scan, move and publish. Any
/// failure after the reservation abandons the document so its quota comes back; the caller
/// discards the staged bytes either way.
async fn store_upload(
    ctx: &Ctx<'_>,
    fields: &[(String, String)],
    upload: PendingUpload,
) -> Result<(), ActionError> {
    use backbone_core::actions::files::{Promotion, scan_and_promote};
    let post = Posted(fields);
    let person = post.id("person")?;
    let reserved = run::<Reserve>(
        ctx,
        ReserveInput {
            person,
            kind: Kind::Other,
            name: upload.name.clone(),
            size_bytes: upload.size_bytes,
        },
    )
    .await?;
    let pick = DocumentInput {
        document: reserved.document,
    };
    let outcome = async {
        let staged = run::<Stage>(
            ctx,
            StageInput {
                document: reserved.document,
                staging_key: upload.staging_key.as_str().to_owned(),
            },
        )
        .await?;
        let key = backbone_core::upload::ObjectKey::parse(&staged.object_key)
            .map_err(|_| ActionError::Storage)?;
        match scan_and_promote(&upload.staging_key, &key).await {
            Promotion::Moved => run::<Publish>(ctx, pick.clone()).await,
            Promotion::Infected => Err(ActionError::Denied),
            Promotion::Failed => Err(ActionError::Storage),
        }
    }
    .await;
    if outcome.is_err() {
        // Best effort: the reservation expires on its own if this does not run.
        let _ = run::<Abandon>(ctx, pick).await;
    }
    outcome
}

fn upload<'a>(
    ctx: &'a Ctx<'a>,
    fields: &'a [(String, String)],
    pending: PendingUpload,
) -> UploadFuture<'a> {
    Box::pin(store_upload(ctx, fields, pending))
}

fn download<'a>(ctx: &'a Ctx<'a>, id: &'a str) -> DownloadFuture<'a> {
    Box::pin(async move {
        let document = id_of(id)?;
        let got = run::<Fetch>(ctx, DocumentInput { document }).await?;
        let key = got.key.as_ref().ok_or(ActionError::Storage)?;
        let file = backbone_core::actions::files::open_object(key)?;
        Ok(DownloadFile {
            name: got.name,
            content_type: got.content_type,
            size_bytes: u64::try_from(got.size_bytes).map_err(|_| ActionError::Storage)?,
            file,
        })
    })
}

/// What the web layer calls for uploads and downloads on People screens.
pub const FILE_HOOKS: FileHooks = FileHooks { upload, download };

#[cfg(test)]
mod tests;
