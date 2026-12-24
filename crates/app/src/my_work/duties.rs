//! The duties screens (decisions 0036, 0037 and 0039): the caller's recurring duties, a form
//! to add or change one, and the go-ahead that lets a duty create its tasks on its own. The go-ahead
//! is a plain checkbox that says what it allows; saving a duty with it ticked asks Projects
//! whether the person may put tasks in that project, and any later change to what the duty
//! does ends it until it is given again.
use backbone_core::actions::{ActionError, Ctx, current_person, run};
use backbone_core::screens::{
    Block, Cell, FieldKind, FormField, Screen, ScreenActionFuture, ScreenFuture,
};
use backbone_plugin_my_work::actions::{Cadence, DutyInput, DutySave, DutyWithdraw, WithdrawInput};
use backbone_plugin_my_work::queries::{DutyRow, duties};
use backbone_plugin_projects::queries::my_projects;
use uuid::Uuid;

fn weekday_label(day: i16) -> &'static str {
    match day {
        1 => "my-work-weekday-1",
        2 => "my-work-weekday-2",
        3 => "my-work-weekday-3",
        4 => "my-work-weekday-4",
        5 => "my-work-weekday-5",
        6 => "my-work-weekday-6",
        _ => "my-work-weekday-7",
    }
}

fn cadence_label(cadence: &str) -> &'static str {
    match cadence {
        "weekly" => "my-work-cadence-weekly",
        "monthly" => "my-work-cadence-monthly",
        _ => "my-work-cadence-daily",
    }
}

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

/// The form for a new duty (`current` is `None`) or for changing one.
async fn form(ctx: &Ctx<'_>, current: Option<&DutyRow>) -> Result<Screen, ActionError> {
    let me = current_person(ctx).await?;
    // Only projects the person works on can receive tasks; a person without Projects access
    // still gets the form, with "none" as the one choice.
    let projects = my_projects(ctx).await.unwrap_or_default();
    let mut options = vec![(String::new(), Cell::Label("my-work-duty-no-project"))];
    options.extend(
        projects
            .into_iter()
            .map(|(id, name)| (id.to_string(), Cell::Text(name))),
    );
    let text = |v: Option<&str>| v.unwrap_or_default().to_owned();
    let mut fields = Vec::new();
    if let Some(duty) = current {
        fields.push(field(
            "id",
            "",
            None,
            FieldKind::Hidden(duty.id.to_string()),
        ));
    }
    fields.push(field(
        "assignee",
        "",
        None,
        FieldKind::Hidden(current.map_or(me, |d| d.assignee).to_string()),
    ));
    fields.push(field(
        "title",
        "my-work-duty-title",
        None,
        FieldKind::Text(text(current.map(|d| d.title.as_str()))),
    ));
    fields.push(field(
        "cadence",
        "my-work-duty-cadence",
        None,
        FieldKind::Choice {
            value: current.map_or("daily", |d| d.cadence.as_str()).to_owned(),
            options: ["daily", "weekly", "monthly"]
                .into_iter()
                .map(|c| (c.to_owned(), Cell::Label(cadence_label(c))))
                .collect(),
        },
    ));
    fields.push(field(
        "weekday",
        "my-work-duty-weekday",
        Some("my-work-duty-weekday-help"),
        FieldKind::Choice {
            value: current.and_then(|d| d.weekday).unwrap_or(1).to_string(),
            options: (1..=7)
                .map(|d| (d.to_string(), Cell::Label(weekday_label(d))))
                .collect(),
        },
    ));
    fields.push(field(
        "month_day",
        "my-work-duty-month-day",
        Some("my-work-duty-month-day-help"),
        FieldKind::Text(
            current
                .and_then(|d| d.month_day)
                .map(|d| d.to_string())
                .unwrap_or_default(),
        ),
    ));
    fields.push(field(
        "starts_on",
        "my-work-duty-starts",
        None,
        FieldKind::Date(text(current.map(|d| d.starts_on.as_str()))),
    ));
    fields.push(field(
        "ends_on",
        "my-work-duty-ends",
        Some("my-work-duty-ends-help"),
        FieldKind::Date(text(current.and_then(|d| d.ends_on.as_deref()))),
    ));
    fields.push(field(
        "project",
        "my-work-duty-project",
        Some("my-work-duty-project-help"),
        FieldKind::Choice {
            value: current
                .and_then(|d| d.project)
                .map(|p| p.to_string())
                .unwrap_or_default(),
            options,
        },
    ));
    fields.push(field(
        "go_ahead",
        "my-work-duty-go-ahead",
        Some("my-work-duty-go-ahead-help"),
        FieldKind::Check(current.is_some_and(|d| d.go_ahead_on.is_some())),
    ));
    Ok(Screen {
        title: "my-work-duties-title",
        blocks: vec![
            Block::Text("my-work-duty-form-intro"),
            Block::Link {
                label: "my-work-duties-title",
                to: "duties".to_owned(),
            },
            Block::Form {
                action: "duty_save",
                back: "duties".to_owned(),
                fields,
                submit: "my-work-duty-save",
            },
        ],
    })
}

async fn list(ctx: &Ctx<'_>) -> Result<Screen, ActionError> {
    let rows = duties(ctx).await?;
    let mut blocks = vec![
        Block::Text("my-work-duties-intro"),
        Block::Link {
            label: "my-work-title",
            to: String::new(),
        },
        Block::Link {
            label: "my-work-duty-new",
            to: "duties/new".to_owned(),
        },
    ];
    if rows.is_empty() {
        blocks.push(Block::Text("my-work-duties-empty"));
    }
    for duty in rows {
        let when = match duty.cadence.as_str() {
            "weekly" => Cell::Label(weekday_label(duty.weekday.unwrap_or(1))),
            "monthly" => Cell::Text(duty.month_day.unwrap_or(1).to_string()),
            _ => Cell::Label("my-work-cadence-daily"),
        };
        let go_ahead = match &duty.go_ahead_on {
            Some(day) => Cell::Text(day.clone()),
            None => Cell::Label("my-work-duty-not-scheduled"),
        };
        blocks.push(Block::Section(Cell::Text(duty.title.clone())));
        blocks.push(Block::Table {
            head: vec![
                "my-work-duty-cadence",
                "my-work-duty-on",
                "my-work-duty-starts",
                "my-work-duty-go-ahead-state",
            ],
            rows: vec![vec![
                Cell::Label(cadence_label(&duty.cadence)),
                when,
                Cell::Text(duty.starts_on.clone()),
                go_ahead,
            ]],
            empty: "my-work-empty",
        });
        blocks.push(Block::Link {
            label: "my-work-duty-edit",
            to: format!("duties/{}", duty.id),
        });
        if duty.go_ahead_on.is_some() {
            blocks.push(Block::Form {
                action: "duty_withdraw",
                back: "duties".to_owned(),
                fields: vec![field(
                    "id",
                    "",
                    None,
                    FieldKind::Hidden(duty.id.to_string()),
                )],
                submit: "my-work-duty-withdraw",
            });
        }
    }
    Ok(Screen {
        title: "my-work-duties-title",
        blocks,
    })
}

/// `/app/my_work/duties`, `/duties/new` and `/duties/<id>`.
pub fn screen<'a>(ctx: &'a Ctx<'a>, rest: &'a str) -> ScreenFuture<'a> {
    Box::pin(async move {
        match rest {
            "" => list(ctx).await,
            "new" => {
                let mut tx = ctx.pool.begin().await?;
                backbone_core::actions::authorize_read(ctx, "my_work", "my_work.duties", &mut tx)
                    .await?;
                tx.commit().await?;
                form(ctx, None).await
            }
            id => {
                let id: Uuid = id.parse().map_err(|_| ActionError::Invalid)?;
                let all = duties(ctx).await?;
                let duty = all
                    .iter()
                    .find(|d| d.id == id)
                    .ok_or(ActionError::NotFound)?;
                form(ctx, Some(duty)).await
            }
        }
    })
}

/// One value of a field that must appear exactly once.
fn one<'a>(form: &'a [(String, String)], name: &str) -> Result<&'a str, ActionError> {
    let mut values = form.iter().filter(|(key, _)| key == name);
    match (values.next(), values.next()) {
        (Some((_, value)), None) => Ok(value.as_str()),
        _ => Err(ActionError::Invalid),
    }
}

/// A field that may be missing, but not repeated.
fn maybe<'a>(form: &'a [(String, String)], name: &str) -> Result<Option<&'a str>, ActionError> {
    let mut values = form.iter().filter(|(key, _)| key == name);
    match (values.next(), values.next()) {
        (None, _) => Ok(None),
        (Some((_, value)), None) => Ok(Some(value.as_str())),
        _ => Err(ActionError::Invalid),
    }
}

fn uuid(value: &str) -> Result<Uuid, ActionError> {
    value.parse().map_err(|_| ActionError::Invalid)
}

/// The posted duty form as the action's input. Only the day field the chosen cadence uses is
/// read, so a leftover weekday on a daily duty cannot make it invalid. Unknown fields are
/// invalid, and so is a repeated one.
pub fn duty_input(form: &[(String, String)]) -> Result<DutyInput, ActionError> {
    const KNOWN: [&str; 10] = [
        "id",
        "assignee",
        "title",
        "cadence",
        "weekday",
        "month_day",
        "starts_on",
        "ends_on",
        "project",
        "go_ahead",
    ];
    if form.iter().any(|(key, _)| !KNOWN.contains(&key.as_str())) {
        return Err(ActionError::Invalid);
    }
    let cadence = match one(form, "cadence")? {
        "daily" => Cadence::Daily,
        "weekly" => Cadence::Weekly {
            weekday: one(form, "weekday")?
                .parse()
                .map_err(|_| ActionError::Invalid)?,
        },
        "monthly" => Cadence::Monthly {
            day: one(form, "month_day")?
                .trim()
                .parse()
                .map_err(|_| ActionError::Invalid)?,
        },
        _ => return Err(ActionError::Invalid),
    };
    let blank = |v: Option<&str>| {
        v.map(str::trim)
            .filter(|v| !v.is_empty())
            .map(str::to_owned)
    };
    Ok(DutyInput {
        id: maybe(form, "id")?.map(uuid).transpose()?,
        title: one(form, "title")?.to_owned(),
        assignee: uuid(one(form, "assignee")?)?,
        cadence,
        starts_on: one(form, "starts_on")?.to_owned(),
        ends_on: blank(maybe(form, "ends_on")?),
        project: blank(maybe(form, "project")?)
            .map(|p| uuid(&p))
            .transpose()?,
        go_ahead: match maybe(form, "go_ahead")? {
            None => false,
            Some("on") => true,
            Some(_) => return Err(ActionError::Invalid),
        },
    })
}

/// Posted duty forms: `duty_save` and `duty_withdraw`.
pub fn act<'a>(
    ctx: &'a Ctx<'a>,
    name: &'a str,
    form: &'a [(String, String)],
) -> ScreenActionFuture<'a> {
    Box::pin(async move {
        match name {
            "duty_save" => {
                let id = run::<DutySave>(ctx, duty_input(form)?).await?;
                Ok(id.to_string())
            }
            "duty_withdraw" => {
                if form.iter().any(|(key, _)| key != "id") {
                    return Err(ActionError::Invalid);
                }
                let id = uuid(one(form, "id")?)?;
                let revoked = run::<DutyWithdraw>(ctx, WithdrawInput { id }).await?;
                Ok(revoked.to_string())
            }
            _ => Err(ActionError::NotFound),
        }
    })
}
