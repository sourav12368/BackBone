//! The Reports screen for the web crate to render (decision 0039): the dashboard and the
//! caller's digest schedules. Role dashboards are this same screen; the caller's scope
//! decides the numbers.
use crate::actions::{DigestSchedule, ScheduleInput};
use crate::queries::{Count, KINDS, dashboard, my_schedules};
use backbone_core::actions::{ActionError, Ctx, run};
use backbone_core::screens::{
    Block, Cell, FieldKind, FormField, Screen, ScreenActionFuture, ScreenFuture,
};

fn scope_text(scope: &str) -> &'static str {
    match scope {
        "all" => "reports-scope-all",
        "team" => "reports-scope-team",
        _ => "reports-scope-own",
    }
}

fn frequency_label(frequency: &str) -> &'static str {
    match frequency {
        "weekly" => "reports-weekly",
        "monthly" => "reports-monthly",
        _ => "reports-daily",
    }
}

fn total(counts: &[Count], kind: &str) -> Cell {
    Cell::Text(
        counts
            .iter()
            .find(|c| c.kind == kind)
            .map_or(0, |c| c.total)
            .to_string(),
    )
}

async fn home(ctx: &Ctx<'_>) -> Result<Screen, ActionError> {
    let numbers = dashboard(ctx).await?;
    let schedules = my_schedules(ctx).await?;
    let rows = KINDS
        .iter()
        .map(|(kind, label)| {
            vec![
                Cell::Label(label),
                total(&numbers.today, kind),
                total(&numbers.week, kind),
                total(&numbers.month, kind),
            ]
        })
        .collect();
    let schedule_rows = schedules
        .into_iter()
        .map(|s| {
            vec![
                Cell::Label(frequency_label(&s.frequency)),
                Cell::Label(if s.channel == "whatsapp" {
                    "reports-channel-whatsapp"
                } else {
                    "reports-channel-email"
                }),
                Cell::Text(s.send_at),
                Cell::Label(if s.enabled {
                    "reports-on"
                } else {
                    "reports-off"
                }),
            ]
        })
        .collect();
    Ok(Screen {
        title: "reports-title",
        blocks: vec![
            Block::Text(scope_text(numbers.scope)),
            Block::Table {
                head: vec![
                    "reports-col-what",
                    "reports-col-today",
                    "reports-col-week",
                    "reports-col-month",
                ],
                rows,
                empty: "reports-empty",
            },
            Block::Heading("reports-schedules-title"),
            Block::Text("reports-schedule-help"),
            Block::Form {
                action: "digest_save",
                back: String::new(),
                submit: "reports-schedule-submit",
                fields: vec![
                    choice(
                        "frequency",
                        "reports-col-how-often",
                        vec![
                            ("daily", "reports-daily"),
                            ("weekly", "reports-weekly"),
                            ("monthly", "reports-monthly"),
                        ],
                    ),
                    choice(
                        "channel",
                        "reports-col-channel",
                        vec![
                            ("email", "reports-channel-email"),
                            ("whatsapp", "reports-channel-whatsapp"),
                        ],
                    ),
                    FormField {
                        name: "send_at",
                        label: "reports-col-send-at",
                        help: None,
                        kind: FieldKind::Text("08:00".into()),
                    },
                    FormField {
                        name: "enabled",
                        label: "reports-schedule-enabled",
                        help: None,
                        kind: FieldKind::Check(true),
                    },
                ],
            },
            Block::Table {
                head: vec![
                    "reports-col-how-often",
                    "reports-col-channel",
                    "reports-col-send-at",
                    "reports-col-state",
                ],
                rows: schedule_rows,
                empty: "reports-schedules-empty",
            },
        ],
    })
}

/// The screen for a sub-path of the Reports area. Only the home page exists.
pub fn screen<'a>(ctx: &'a Ctx<'a>, path: &'a str) -> ScreenFuture<'a> {
    Box::pin(async move {
        match path {
            "" => home(ctx).await,
            _ => Err(ActionError::NotFound),
        }
    })
}

fn choice(
    name: &'static str,
    label: &'static str,
    options: Vec<(&'static str, &'static str)>,
) -> FormField {
    FormField {
        name,
        label,
        help: None,
        kind: FieldKind::Choice {
            value: String::new(),
            options: options
                .into_iter()
                .map(|(v, l)| (v.to_owned(), Cell::Label(l)))
                .collect(),
        },
    }
}

/// Posted forms: the action name and the fields, run as the signed-in caller.
pub fn act<'a>(
    ctx: &'a Ctx<'a>,
    name: &'a str,
    form: &'a [(String, String)],
) -> ScreenActionFuture<'a> {
    Box::pin(async move {
        if name != "digest_save" {
            return Err(ActionError::NotFound);
        }
        let one = |wanted: &str| {
            let mut values = form.iter().filter(|(key, _)| key == wanted);
            match (values.next(), values.next()) {
                (Some((_, value)), None) => Ok(value.trim()),
                _ => Err(ActionError::Invalid),
            }
        };
        // A ticked box posts `on`; an unticked one posts nothing.
        let enabled = form.iter().any(|(k, v)| k == "enabled" && v == "on");
        let id = run::<DigestSchedule>(
            ctx,
            ScheduleInput {
                id: None,
                person: None,
                frequency: one("frequency")?.to_owned(),
                channel: one("channel")?.to_owned(),
                send_at: one("send_at")?.to_owned(),
                enabled,
            },
        )
        .await?;
        Ok(id.to_string())
    })
}
