//! The automation screens (decisions 0039 and 0042): the rule list, a form to add a rule from
//! a starting rule, a switch for each rule, the run history and the list of runs that did not
//! finish. They live here because the project choice comes from Projects, which a plugin may
//! not read.
use backbone_core::actions::{ActionError, Ctx, current_person, run};
use backbone_core::screens::{
    Block, Cell, FieldKind, FormField, Screen, ScreenActionFuture, ScreenFuture,
};
use backbone_plugin_automation::actions::rules::{
    DismissDeadLetter, DismissInput, SaveInput, SaveRule, SwitchInput, SwitchRule,
};
use backbone_plugin_automation::catalogue::Step;
use backbone_plugin_automation::model::{Condition, Draft, Field, Interval, Op, Trigger};
use backbone_plugin_automation::queries::{dead_letters, list_rules, rule_draft, run_history};
use backbone_plugin_automation::templates;
use backbone_plugin_projects::queries::my_projects;
use uuid::Uuid;

fn nav() -> Vec<Block> {
    vec![
        Block::Text("automation-intro"),
        Block::Link {
            label: "automation-rule-new",
            to: "new".to_owned(),
        },
        Block::Link {
            label: "automation-build-title",
            to: "build".to_owned(),
        },
        Block::Link {
            label: "automation-history-title",
            to: "history".to_owned(),
        },
        Block::Link {
            label: "automation-dead-title",
            to: "dead".to_owned(),
        },
    ]
}

fn screen_for<'a>(ctx: &'a Ctx<'a>, rest: &'a str) -> ScreenFuture<'a> {
    Box::pin(async move {
        match rest.trim_matches('/') {
            "" => home(ctx).await,
            "new" => new_rule(ctx).await,
            "build" => editor(ctx, None).await,
            "history" => history(ctx).await,
            "dead" => dead(ctx).await,
            other => {
                if let Some(id) = other.strip_prefix("edit/") {
                    let id = id.parse().map_err(|_| ActionError::NotFound)?;
                    return editor(ctx, Some(id)).await;
                }
                if let Some(id) = other.strip_prefix("rule/") {
                    return switch(ctx, id).await;
                }
                if let Some(id) = other.strip_prefix("dead/") {
                    return dismiss(ctx, id).await;
                }
                Err(ActionError::NotFound)
            }
        }
    })
}

/// The registered screen function for the automation plugin.
pub fn screen<'a>(ctx: &'a Ctx<'a>, rest: &'a str) -> ScreenFuture<'a> {
    screen_for(ctx, rest)
}

async fn home(ctx: &Ctx<'_>) -> Result<Screen, ActionError> {
    let rules = list_rules(ctx).await?;
    let mut blocks = nav();
    blocks.push(Block::Table {
        head: vec!["automation-col-rule", "automation-col-state"],
        rows: rules
            .into_iter()
            .map(|r| {
                vec![
                    Cell::Link {
                        text: r.name,
                        to: format!("rule/{}", r.id),
                    },
                    Cell::Label(if r.enabled {
                        "automation-state-on"
                    } else {
                        "automation-state-off"
                    }),
                ]
            })
            .collect(),
        empty: "automation-rules-empty",
    });
    Ok(Screen {
        title: "automation-title",
        blocks,
    })
}

async fn history(ctx: &Ctx<'_>) -> Result<Screen, ActionError> {
    let runs = run_history(ctx).await?;
    let rows = runs
        .into_iter()
        .map(|r| {
            let steps = r.steps.iter().map(|s| s.outcome_label).collect::<Vec<_>>();
            vec![
                Cell::Text(r.when),
                Cell::Text(r.rule_name),
                Cell::Label(r.status_label),
                steps
                    .first()
                    .map_or(Cell::Text(String::new()), |l| Cell::Label(l)),
                r.error_label.map_or(Cell::Text(String::new()), Cell::Label),
            ]
        })
        .collect();
    Ok(Screen {
        title: "automation-history-title",
        blocks: vec![
            Block::Link {
                label: "automation-title",
                to: String::new(),
            },
            Block::Table {
                head: vec![
                    "automation-col-when",
                    "automation-col-rule",
                    "automation-col-result",
                    "automation-col-steps",
                    "automation-col-why",
                ],
                rows,
                empty: "automation-history-empty",
            },
        ],
    })
}

async fn dead(ctx: &Ctx<'_>) -> Result<Screen, ActionError> {
    let list = dead_letters(ctx).await?;
    Ok(Screen {
        title: "automation-dead-title",
        blocks: vec![
            Block::Text("automation-dead-intro"),
            Block::Link {
                label: "automation-title",
                to: String::new(),
            },
            Block::Table {
                head: vec![
                    "automation-col-when",
                    "automation-col-rule",
                    "automation-col-why",
                ],
                rows: list
                    .into_iter()
                    .map(|d| {
                        vec![
                            Cell::Link {
                                text: d.when,
                                to: format!("dead/{}", d.id),
                            },
                            Cell::Text(d.rule_name),
                            Cell::Label(d.error_label),
                        ]
                    })
                    .collect(),
                empty: "automation-dead-empty",
            },
        ],
    })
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

async fn new_rule(ctx: &Ctx<'_>) -> Result<Screen, ActionError> {
    let mut projects = vec![(String::new(), Cell::Label("automation-new-no-project"))];
    projects.extend(
        my_projects(ctx)
            .await
            .unwrap_or_default()
            .into_iter()
            .map(|(id, name)| (id.to_string(), Cell::Text(name))),
    );
    let templates = templates::all()
        .iter()
        .map(|t| (t.id.to_owned(), Cell::Label(t.label)))
        .collect();
    Ok(Screen {
        title: "automation-new-title",
        blocks: vec![
            Block::Text("automation-new-intro"),
            Block::Link {
                label: "automation-title",
                to: String::new(),
            },
            Block::Form {
                action: "rule_from_template",
                back: String::new(),
                fields: vec![
                    field(
                        "template",
                        "automation-new-template",
                        None,
                        FieldKind::Choice {
                            value: String::new(),
                            options: templates,
                        },
                    ),
                    field(
                        "name",
                        "automation-new-name",
                        None,
                        FieldKind::Text(String::new()),
                    ),
                    field(
                        "project",
                        "automation-new-project",
                        Some("automation-new-project-help"),
                        FieldKind::Choice {
                            value: String::new(),
                            options: projects,
                        },
                    ),
                    field(
                        "enabled",
                        "automation-new-enabled",
                        None,
                        FieldKind::Check(false),
                    ),
                ],
                submit: "automation-new-save",
            },
        ],
    })
}

async fn switch(ctx: &Ctx<'_>, id: &str) -> Result<Screen, ActionError> {
    let id: Uuid = id.parse().map_err(|_| ActionError::NotFound)?;
    let rule = list_rules(ctx)
        .await?
        .into_iter()
        .find(|r| r.id == id)
        .ok_or(ActionError::NotFound)?;
    Ok(Screen {
        title: "automation-rule-title",
        blocks: vec![
            Block::Section(Cell::Text(rule.name)),
            // What is true now, apart from the switch below, which says what saving will do.
            Block::Text(if rule.enabled {
                "automation-rule-is-on"
            } else {
                "automation-rule-is-off"
            }),
            Block::Link {
                label: "automation-title",
                to: String::new(),
            },
            Block::Link {
                label: "automation-edit-link",
                to: format!("edit/{id}"),
            },
            Block::Form {
                action: "rule_switch",
                back: String::new(),
                fields: vec![
                    field("id", "", None, FieldKind::Hidden(id.to_string())),
                    field(
                        "enabled",
                        "automation-rule-enabled",
                        Some("automation-rule-enabled-help"),
                        FieldKind::Check(rule.enabled),
                    ),
                ],
                submit: "automation-rule-save",
            },
        ],
    })
}

async fn dismiss(ctx: &Ctx<'_>, id: &str) -> Result<Screen, ActionError> {
    let id: Uuid = id.parse().map_err(|_| ActionError::NotFound)?;
    let item = dead_letters(ctx)
        .await?
        .into_iter()
        .find(|d| d.id == id)
        .ok_or(ActionError::NotFound)?;
    Ok(Screen {
        title: "automation-dead-dismiss-title",
        blocks: vec![
            Block::Section(Cell::Text(item.rule_name)),
            Block::Table {
                head: vec!["automation-col-when", "automation-col-why"],
                rows: vec![vec![Cell::Text(item.when), Cell::Label(item.error_label)]],
                empty: "automation-dead-empty",
            },
            Block::Form {
                action: "dead_dismiss",
                back: "dead".to_owned(),
                fields: vec![field("id", "", None, FieldKind::Hidden(id.to_string()))],
                submit: "automation-dead-dismiss",
            },
        ],
    })
}

fn one<'a>(form: &'a [(String, String)], key: &str) -> Result<&'a str, ActionError> {
    maybe(form, key)?.ok_or(ActionError::Invalid)
}

fn maybe<'a>(form: &'a [(String, String)], key: &str) -> Result<Option<&'a str>, ActionError> {
    let mut found = form.iter().filter(|(k, _)| k == key);
    match (found.next(), found.next()) {
        (None, _) => Ok(None),
        (Some((_, v)), None) => Ok(Some(v.as_str())),
        _ => Err(ActionError::Invalid),
    }
}

fn tick(form: &[(String, String)], key: &str) -> Result<bool, ActionError> {
    match maybe(form, key)? {
        None => Ok(false),
        Some("on") => Ok(true),
        Some(_) => Err(ActionError::Invalid),
    }
}

fn only(form: &[(String, String)], known: &[&str]) -> Result<(), ActionError> {
    if form.iter().any(|(k, _)| !known.contains(&k.as_str())) {
        return Err(ActionError::Invalid);
    }
    Ok(())
}

/// Posted automation forms: `rule_from_template`, `rule_switch` and `dead_dismiss`. Each runs
/// the plugin's own action as the signed-in person, so the same checks apply as anywhere.
pub fn act<'a>(
    ctx: &'a Ctx<'a>,
    name: &'a str,
    form: &'a [(String, String)],
) -> ScreenActionFuture<'a> {
    Box::pin(async move {
        match name {
            "rule_from_template" => {
                only(form, &["template", "name", "project", "enabled"])?;
                let template = one(form, "template")?;
                let project: Uuid = one(form, "project")?
                    .parse()
                    .map_err(|_| ActionError::Invalid)?;
                let found = templates::all();
                let template = found
                    .iter()
                    .find(|t| t.id == template)
                    .ok_or(ActionError::Invalid)?;
                // The new tasks are for the person adding the rule.
                let me = current_person(ctx).await?;
                let draft = template.draft(one(form, "name")?.trim(), project, me);
                let id = run::<SaveRule>(
                    ctx,
                    SaveInput {
                        id: None,
                        draft,
                        enabled: tick(form, "enabled")?,
                    },
                )
                .await?;
                Ok(id.to_string())
            }
            "rule_edit" => {
                let me = current_person(ctx).await?;
                let input = edit_input(ctx, form, me).await?;
                let id = run::<SaveRule>(ctx, input).await?;
                Ok(id.to_string())
            }
            "rule_switch" => {
                only(form, &["id", "enabled"])?;
                let id = one(form, "id")?.parse().map_err(|_| ActionError::Invalid)?;
                let enabled = tick(form, "enabled")?;
                run::<SwitchRule>(ctx, SwitchInput { id, enabled }).await?;
                Ok(String::new())
            }
            "dead_dismiss" => {
                only(form, &["id"])?;
                let id = one(form, "id")?.parse().map_err(|_| ActionError::Invalid)?;
                run::<DismissDeadLetter>(ctx, DismissInput { id }).await?;
                Ok(String::new())
            }
            _ => Err(ActionError::NotFound),
        }
    })
}

/// Slots on the editor form. Empty slots are skipped; a half-filled one is refused.
const CONDITION_SLOTS: usize = 3;
const STEP_SLOTS: usize = 3;
/// The `kind` value of a step that moves a lead's follow-up; empty means a task.
const LEAD_STEP: &str = "lead_follow_up";
/// The `kind` value of a step that queues a payment reminder for the event's invoice.
const INVOICE_STEP: &str = "invoice_reminder";

fn trigger_label(kind: &str) -> &'static str {
    match kind {
        "task.completed" => "automation-trigger-task-completed",
        "task.overdue" => "automation-trigger-task-overdue",
        "project.created" => "automation-trigger-project-created",
        "lead.created" => "automation-trigger-lead-created",
        "lead.stage_changed" => "automation-trigger-lead-stage-changed",
        "followup.due" => "automation-trigger-followup-due",
        "followup.missed" => "automation-trigger-followup-missed",
        "employee.joined" => "automation-trigger-employee-joined",
        "leave.requested" => "automation-trigger-leave-requested",
        "leave.decided" => "automation-trigger-leave-decided",
        "invoice.issued" => "automation-trigger-invoice-issued",
        "payment.received" => "automation-trigger-payment-received",
        "invoice.overdue" => "automation-trigger-invoice-overdue",
        _ => "automation-trigger-other",
    }
}

fn trigger_value(trigger: &Trigger) -> String {
    match trigger {
        Trigger::Event(kind) => format!("event:{kind}"),
        Trigger::Schedule(interval) => format!("schedule:{}", interval.as_str()),
    }
}

fn field_value(field: Field) -> &'static str {
    match field {
        Field::Weekday => "weekday",
        Field::Hour => "hour",
        Field::LeadStage => "lead_stage",
        Field::InvoiceOwing => "invoice_owing",
    }
}

fn op_value(op: Op) -> &'static str {
    match op {
        Op::Is => "is",
        Op::IsNot => "is_not",
        Op::AtLeast => "at_least",
        Op::AtMost => "at_most",
    }
}

fn choice(options: &[(&str, &'static str)], value: &str) -> FieldKind {
    FieldKind::Choice {
        value: value.to_owned(),
        options: options
            .iter()
            .map(|(v, l)| ((*v).to_owned(), Cell::Label(l)))
            .collect(),
    }
}

/// Field names for slot `n` (1-based), fixed so the form and the reader agree.
fn slot(prefix: &str, n: usize, part: &str) -> &'static str {
    const C_FIELD: [&str; 3] = ["c1_field", "c2_field", "c3_field"];
    const C_OP: [&str; 3] = ["c1_op", "c2_op", "c3_op"];
    const C_VALUE: [&str; 3] = ["c1_value", "c2_value", "c3_value"];
    const S_PROJECT: [&str; 3] = ["s1_project", "s2_project", "s3_project"];
    const S_TITLE: [&str; 3] = ["s1_title", "s2_title", "s3_title"];
    const S_DAYS: [&str; 3] = ["s1_days", "s2_days", "s3_days"];
    const S_KIND: [&str; 3] = ["s1_kind", "s2_kind", "s3_kind"];
    let names = match (prefix, part) {
        ("c", "field") => C_FIELD,
        ("c", "op") => C_OP,
        ("c", "value") => C_VALUE,
        ("s", "project") => S_PROJECT,
        ("s", "title") => S_TITLE,
        ("s", "kind") => S_KIND,
        _ => S_DAYS,
    };
    names[n - 1]
}

async fn editor(ctx: &Ctx<'_>, id: Option<Uuid>) -> Result<Screen, ActionError> {
    let existing = match id {
        Some(id) => Some(rule_draft(ctx, id).await?),
        None => None,
    };
    let (draft, enabled) = match &existing {
        Some((d, e)) => (Some(d), *e),
        None => (None, false),
    };
    let mut triggers: Vec<(String, Cell)> = backbone_plugin_automation::actions::listened_kinds()
        .into_iter()
        .map(|k| (format!("event:{k}"), Cell::Label(trigger_label(&k))))
        .collect();
    for (interval, label) in [
        (Interval::Daily, "automation-interval-daily"),
        (Interval::Weekly, "automation-interval-weekly"),
        (Interval::Monthly, "automation-interval-monthly"),
    ] {
        triggers.push((
            format!("schedule:{}", interval.as_str()),
            Cell::Label(label),
        ));
    }
    let mut projects = vec![(String::new(), Cell::Label("automation-new-no-project"))];
    projects.extend(
        my_projects(ctx)
            .await
            .unwrap_or_default()
            .into_iter()
            .map(|(id, name)| (id.to_string(), Cell::Text(name))),
    );
    let mut fields = Vec::new();
    if let Some(id) = id {
        fields.push(field("id", "", None, FieldKind::Hidden(id.to_string())));
    }
    fields.push(field(
        "name",
        "automation-new-name",
        None,
        FieldKind::Text(draft.map(|d| d.name.clone()).unwrap_or_default()),
    ));
    fields.push(field(
        "trigger",
        "automation-build-when",
        None,
        FieldKind::Choice {
            value: draft.map(|d| trigger_value(&d.trigger)).unwrap_or_default(),
            options: triggers,
        },
    ));
    for n in 1..=CONDITION_SLOTS {
        let c = draft.and_then(|d| d.conditions.get(n - 1));
        fields.push(field(
            slot("c", n, "field"),
            "automation-build-if",
            Some("automation-build-if-help"),
            choice(
                &[
                    ("", "automation-build-none"),
                    ("weekday", "automation-build-weekday"),
                    ("hour", "automation-build-hour"),
                    ("lead_stage", "automation-build-lead-stage"),
                    ("invoice_owing", "automation-build-invoice-owing"),
                ],
                c.map_or("", |c| field_value(c.field)),
            ),
        ));
        fields.push(field(
            slot("c", n, "op"),
            "automation-build-op",
            None,
            choice(
                &[
                    ("is", "automation-op-is"),
                    ("is_not", "automation-op-is-not"),
                    ("at_least", "automation-op-at-least"),
                    ("at_most", "automation-op-at-most"),
                ],
                c.map_or("is", |c| op_value(c.op)),
            ),
        ));
        fields.push(field(
            slot("c", n, "value"),
            "automation-build-value",
            None,
            FieldKind::Text(c.map(|c| c.value.to_string()).unwrap_or_default()),
        ));
    }
    for n in 1..=STEP_SLOTS {
        let step = draft.and_then(|d| d.steps.get(n - 1));
        let (kind, project, title, days) = match step {
            Some(Step::CreateTask {
                project,
                title,
                due_in_days,
                ..
            }) => (
                String::new(),
                project.to_string(),
                title.clone(),
                due_in_days.to_string(),
            ),
            Some(Step::SetLeadFollowUp { in_days }) => (
                LEAD_STEP.to_string(),
                String::new(),
                String::new(),
                in_days.to_string(),
            ),
            Some(Step::QueueInvoiceReminder) => (
                INVOICE_STEP.to_string(),
                String::new(),
                String::new(),
                String::new(),
            ),
            None => Default::default(),
        };
        fields.push(field(
            slot("s", n, "kind"),
            "automation-build-step-kind",
            Some("automation-build-step-kind-help"),
            FieldKind::Choice {
                value: kind,
                options: vec![
                    (String::new(), Cell::Label("automation-step-create-task")),
                    (
                        LEAD_STEP.to_string(),
                        Cell::Label("automation-step-set-lead-follow-up"),
                    ),
                    (
                        INVOICE_STEP.to_string(),
                        Cell::Label("automation-step-queue-invoice-reminder"),
                    ),
                ],
            },
        ));
        fields.push(field(
            slot("s", n, "project"),
            "automation-build-then",
            Some("automation-build-then-help"),
            FieldKind::Choice {
                value: project,
                options: projects.clone(),
            },
        ));
        fields.push(field(
            slot("s", n, "title"),
            "automation-build-task-title",
            None,
            FieldKind::Text(title),
        ));
        fields.push(field(
            slot("s", n, "days"),
            "automation-build-task-days",
            None,
            FieldKind::Text(days),
        ));
    }
    fields.push(field(
        "enabled",
        "automation-new-enabled",
        None,
        FieldKind::Check(enabled),
    ));
    Ok(Screen {
        title: "automation-build-title",
        blocks: vec![
            Block::Text("automation-build-intro"),
            Block::Link {
                label: "automation-title",
                to: String::new(),
            },
            Block::Form {
                action: "rule_edit",
                back: String::new(),
                fields,
                submit: "automation-rule-save",
            },
        ],
    })
}

fn parse_trigger(value: &str) -> Result<Trigger, ActionError> {
    match value.split_once(':') {
        Some(("event", kind)) => Ok(Trigger::Event(kind.to_owned())),
        Some(("schedule", interval)) => Interval::parse(interval)
            .map(Trigger::Schedule)
            .ok_or(ActionError::Invalid),
        _ => Err(ActionError::Invalid),
    }
}

fn parse_conditions(form: &[(String, String)]) -> Result<Vec<Condition>, ActionError> {
    let mut out = Vec::new();
    for n in 1..=CONDITION_SLOTS {
        let field_name = maybe(form, slot("c", n, "field"))?.unwrap_or_default();
        let value = maybe(form, slot("c", n, "value"))?
            .unwrap_or_default()
            .trim();
        if field_name.is_empty() && value.is_empty() {
            continue;
        }
        let field = match field_name {
            "weekday" => Field::Weekday,
            "hour" => Field::Hour,
            "lead_stage" => Field::LeadStage,
            "invoice_owing" => Field::InvoiceOwing,
            _ => return Err(ActionError::Invalid),
        };
        let op = match one(form, slot("c", n, "op"))? {
            "is" => Op::Is,
            "is_not" => Op::IsNot,
            "at_least" => Op::AtLeast,
            "at_most" => Op::AtMost,
            _ => return Err(ActionError::Invalid),
        };
        out.push(Condition {
            field,
            op,
            value: value.parse().map_err(|_| ActionError::Invalid)?,
        });
    }
    Ok(out)
}

fn parse_steps(
    form: &[(String, String)],
    me: Uuid,
    previous: &[Step],
) -> Result<Vec<Step>, ActionError> {
    let mut out = Vec::new();
    for n in 1..=STEP_SLOTS {
        let project = maybe(form, slot("s", n, "project"))?.unwrap_or_default();
        let title = maybe(form, slot("s", n, "title"))?
            .unwrap_or_default()
            .trim();
        let days = maybe(form, slot("s", n, "days"))?
            .unwrap_or_default()
            .trim();
        let kind = maybe(form, slot("s", n, "kind"))?.unwrap_or_default();
        match kind {
            "" => {}
            LEAD_STEP => {
                // Acts on the event's lead: only the number of days is asked for.
                if !project.is_empty() || !title.is_empty() {
                    return Err(ActionError::Invalid);
                }
                out.push(Step::SetLeadFollowUp {
                    in_days: days.parse().map_err(|_| ActionError::Invalid)?,
                });
                continue;
            }
            INVOICE_STEP => {
                // Acts on the event's invoice: nothing else is asked for.
                if !project.is_empty() || !title.is_empty() || !days.is_empty() {
                    return Err(ActionError::Invalid);
                }
                out.push(Step::QueueInvoiceReminder);
                continue;
            }
            _ => return Err(ActionError::Invalid),
        }
        if project.is_empty() && title.is_empty() && days.is_empty() {
            continue;
        }
        out.push(Step::CreateTask {
            project: project.parse().map_err(|_| ActionError::Invalid)?,
            // Use the original slot before empty rows are compacted.
            assignee: match previous.get(n - 1) {
                Some(Step::CreateTask { assignee, .. }) => *assignee,
                _ => me,
            },
            title: title.to_owned(),
            due_in_days: days.parse().map_err(|_| ActionError::Invalid)?,
        });
    }
    Ok(out)
}

/// The posted editor form as the save action's input. Unknown fields are invalid, and so is
/// a half-filled slot.
async fn edit_input(
    ctx: &Ctx<'_>,
    form: &[(String, String)],
    me: Uuid,
) -> Result<SaveInput, ActionError> {
    let mut known: Vec<&str> = vec!["id", "name", "trigger", "enabled"];
    for n in 1..=CONDITION_SLOTS {
        known.extend([
            slot("c", n, "field"),
            slot("c", n, "op"),
            slot("c", n, "value"),
        ]);
    }
    for n in 1..=STEP_SLOTS {
        known.extend([
            slot("s", n, "project"),
            slot("s", n, "title"),
            slot("s", n, "days"),
            slot("s", n, "kind"),
        ]);
    }
    only(form, &known)?;
    let id = maybe(form, "id")?
        .map(|v| v.parse().map_err(|_| ActionError::Invalid))
        .transpose()?;
    let previous = match id {
        Some(id) => rule_draft(ctx, id).await?.0.steps,
        None => Vec::new(),
    };
    Ok(SaveInput {
        id,
        draft: Draft {
            name: one(form, "name")?.trim().to_owned(),
            trigger: parse_trigger(one(form, "trigger")?)?,
            conditions: parse_conditions(form)?,
            steps: parse_steps(form, me, &previous)?,
        },
        enabled: tick(form, "enabled")?,
    })
}
