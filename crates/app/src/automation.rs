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
use backbone_plugin_automation::queries::{dead_letters, list_rules, run_history};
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
            "history" => history(ctx).await,
            "dead" => dead(ctx).await,
            other => {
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
            Block::Link {
                label: "automation-title",
                to: String::new(),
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
