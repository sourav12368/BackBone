//! The Leads screens for the web crate to render (decision 0039). Everything is read through
//! [`crate::queries`] and [`crate::radar`], so scope and company are decided there; every
//! change posts to [`act`], which runs the same actions as any other caller.
use crate::contact_log::{ContactKind, FollowUpInput, FollowUpSet, Log, LogInput};
use crate::duplicates::duplicates_of;
use crate::erase::{Erase, EraseInput};
use crate::import::{Import, ImportInput, ImportReport};
use crate::intake::{TargetInput, TargetSave};
use crate::lead::{Capture, CaptureInput, SourceInput, SourceSave};
use crate::merge::{Merge, MergeInput, history};
use crate::pipeline::{PipelineInput, Save, StageInput, StageKind};
use crate::queries::{self, LeadRow};
use crate::radar::radar;
use crate::reassign::{Reassign, ReassignInput};
use crate::stage_move::{Move, MoveInput};
use backbone_core::actions::intake::{self, RevokeInput};
use backbone_core::actions::{ActionError, Ctx, run};
use backbone_core::screens::{
    Block, Cell, FieldKind, FormField, Screen, ScreenActionFuture, ScreenFuture,
};
use uuid::Uuid;

/// The most stages one pipeline can have is [`crate::pipeline`]'s limit; the form names each
/// stage's fields by position.
const STAGE_IDS: [&str; 20] = [
    "stage_0_id",
    "stage_1_id",
    "stage_2_id",
    "stage_3_id",
    "stage_4_id",
    "stage_5_id",
    "stage_6_id",
    "stage_7_id",
    "stage_8_id",
    "stage_9_id",
    "stage_10_id",
    "stage_11_id",
    "stage_12_id",
    "stage_13_id",
    "stage_14_id",
    "stage_15_id",
    "stage_16_id",
    "stage_17_id",
    "stage_18_id",
    "stage_19_id",
];
const STAGE_NAMES: [&str; 20] = [
    "stage_0_name",
    "stage_1_name",
    "stage_2_name",
    "stage_3_name",
    "stage_4_name",
    "stage_5_name",
    "stage_6_name",
    "stage_7_name",
    "stage_8_name",
    "stage_9_name",
    "stage_10_name",
    "stage_11_name",
    "stage_12_name",
    "stage_13_name",
    "stage_14_name",
    "stage_15_name",
    "stage_16_name",
    "stage_17_name",
    "stage_18_name",
    "stage_19_name",
];

fn text(name: &'static str, label: &'static str, value: &str) -> FormField {
    FormField {
        name,
        label,
        help: None,
        kind: FieldKind::Text(value.to_owned()),
    }
}

fn hidden(name: &'static str, value: impl ToString) -> FormField {
    FormField {
        name,
        label: "",
        help: None,
        kind: FieldKind::Hidden(value.to_string()),
    }
}

fn date(name: &'static str, label: &'static str, value: &str) -> FormField {
    FormField {
        name,
        label,
        help: None,
        kind: FieldKind::Date(value.to_owned()),
    }
}

fn choice(
    name: &'static str,
    label: &'static str,
    value: &str,
    options: Vec<(String, Cell)>,
) -> FormField {
    FormField {
        name,
        label,
        help: None,
        kind: FieldKind::Choice {
            value: value.to_owned(),
            options,
        },
    }
}

fn none_option(label: &'static str) -> (String, Cell) {
    (String::new(), Cell::Label(label))
}

fn with_help(mut field: FormField, help: &'static str) -> FormField {
    field.help = Some(help);
    field
}

fn form(
    action: &'static str,
    back: impl ToString,
    submit: &'static str,
    fields: Vec<FormField>,
) -> Block {
    Block::Form {
        action,
        back: back.to_string(),
        fields,
        submit,
    }
}

fn link(label: &'static str, to: &str) -> Block {
    Block::Link {
        label,
        to: to.to_owned(),
    }
}

fn stage_options(pipelines: &[queries::PipelineRow], only: Option<Uuid>) -> Vec<(String, Cell)> {
    pipelines
        .iter()
        .filter(|p| only.is_none_or(|id| id == p.id))
        .flat_map(|p| {
            p.stages.iter().map(move |s| {
                (
                    s.id.to_string(),
                    Cell::Text(format!("{} ({})", s.name, s.kind)),
                )
            })
        })
        .collect()
}

fn pipeline_options(pipelines: &[queries::PipelineRow]) -> Vec<(String, Cell)> {
    pipelines
        .iter()
        .map(|p| (p.id.to_string(), Cell::Text(p.name.clone())))
        .collect()
}

fn source_options(sources: &[(Uuid, String)], with_none: bool) -> Vec<(String, Cell)> {
    let mut out = Vec::new();
    if with_none {
        out.push(none_option("leads-none"));
    }
    out.extend(
        sources
            .iter()
            .map(|(id, name)| (id.to_string(), Cell::Text(name.clone()))),
    );
    out
}

fn people_options(
    people: &[(Uuid, String)],
    with_default: Option<&'static str>,
) -> Vec<(String, Cell)> {
    let mut out = Vec::new();
    if let Some(label) = with_default {
        out.push(none_option(label));
    }
    out.extend(
        people
            .iter()
            .map(|(id, name)| (id.to_string(), Cell::Text(name.clone()))),
    );
    out
}

fn lead_link(row: &LeadRow) -> Cell {
    Cell::Link {
        text: row.name.clone(),
        to: format!("lead/{}", row.id),
    }
}

async fn home(ctx: &Ctx<'_>) -> Result<Screen, ActionError> {
    let radar_rows = radar(ctx).await?;
    let open = queries::open_leads(ctx).await?;
    let mut blocks = vec![
        Block::Text("leads-intro"),
        link("leads-add", "new"),
        link("leads-import", "import"),
        link("leads-setup", "setup"),
        Block::Heading("leads-radar"),
        Block::Table {
            head: vec![
                "leads-col-lead",
                "leads-col-follow-up",
                "leads-col-last-contact",
                "leads-col-state",
            ],
            rows: radar_rows
                .into_iter()
                .map(|r| {
                    vec![
                        Cell::Link {
                            text: r.name,
                            to: format!("lead/{}", r.lead),
                        },
                        Cell::Text(r.next_follow_up_on),
                        Cell::Text(r.last_touch_on),
                        Cell::Label(match (r.overdue, r.cold) {
                            (true, true) => "leads-state-overdue-cold",
                            (true, false) => "leads-state-overdue",
                            _ => "leads-state-cold",
                        }),
                    ]
                })
                .collect(),
            empty: "leads-empty",
        },
        Block::Heading("leads-open"),
    ];
    blocks.push(Block::Table {
        head: vec![
            "leads-col-lead",
            "leads-col-stage",
            "leads-col-owner",
            "leads-col-follow-up",
        ],
        rows: open
            .iter()
            .map(|l| {
                vec![
                    lead_link(l),
                    Cell::Text(l.stage.clone()),
                    Cell::Text(l.owner.clone()),
                    Cell::Text(l.next_follow_up_on.clone().unwrap_or_default()),
                ]
            })
            .collect(),
        empty: "leads-empty",
    });
    Ok(Screen {
        title: "leads-title",
        blocks,
    })
}

async fn detail(ctx: &Ctx<'_>, id: Uuid) -> Result<Screen, ActionError> {
    let lead = queries::lead(ctx, id).await?;
    let back = format!("lead/{id}");
    let mut blocks = vec![
        link("leads-back", ""),
        Block::Section(Cell::Text(lead.name.clone())),
    ];
    let fact = |label: &'static str, value: String| (label, value);
    let facts = [
        fact("leads-col-stage", lead.stage.clone()),
        fact("leads-col-owner", lead.owner.clone()),
        fact("leads-col-email", lead.email.clone().unwrap_or_default()),
        fact("leads-col-phone", lead.phone.clone().unwrap_or_default()),
        fact("leads-col-source", lead.source.clone().unwrap_or_default()),
        fact(
            "leads-col-follow-up",
            lead.next_follow_up_on.clone().unwrap_or_default(),
        ),
    ];
    blocks.push(Block::Table {
        head: facts.iter().map(|(l, _)| *l).collect(),
        rows: vec![facts.iter().map(|(_, v)| Cell::Text(v.clone())).collect()],
        empty: "leads-empty",
    });
    if lead.merged_into.is_some() {
        blocks.push(Block::Text("leads-merged-note"));
        if let Some(to) = lead.merged_into {
            blocks.push(link("leads-open-kept", &format!("lead/{to}")));
        }
        return Ok(Screen {
            title: "leads-title",
            blocks,
        });
    }
    let pipelines = queries::pipelines(ctx).await?;
    let people = queries::people(ctx).await?;
    let tomorrow = queries::day(ctx, 1).await?;
    blocks.push(Block::Heading("leads-move"));
    blocks.push(form(
        "stage_move",
        &back,
        "leads-move-submit",
        vec![
            hidden("lead", id),
            choice(
                "stage",
                "leads-col-stage",
                &lead.stage_id.to_string(),
                stage_options(&pipelines, Some(lead.pipeline_id)),
            ),
            with_help(
                date(
                    "next_follow_up_on",
                    "leads-next-follow-up",
                    lead.next_follow_up_on.as_deref().unwrap_or(&tomorrow),
                ),
                "leads-next-follow-up-help",
            ),
        ],
    ));
    if lead.status == "open" {
        blocks.push(Block::Heading("leads-follow-up"));
        blocks.push(form(
            "followup_set",
            &back,
            "leads-follow-up-submit",
            vec![
                hidden("lead", id),
                date(
                    "next_follow_up_on",
                    "leads-next-follow-up",
                    lead.next_follow_up_on.as_deref().unwrap_or(&tomorrow),
                ),
            ],
        ));
    }
    blocks.push(Block::Heading("leads-log"));
    blocks.push(form(
        "log_contact",
        &back,
        "leads-log-submit",
        vec![
            hidden("lead", id),
            choice(
                "kind",
                "leads-contact-kind",
                "call",
                vec![
                    ("call".into(), Cell::Label("leads-contact-call")),
                    ("message".into(), Cell::Label("leads-contact-message")),
                    ("meeting".into(), Cell::Label("leads-contact-meeting")),
                    ("note".into(), Cell::Label("leads-contact-note")),
                ],
            ),
            text("note", "leads-contact-text", ""),
        ],
    ));
    let history = history(ctx, id).await?;
    blocks.push(Block::Table {
        head: vec!["leads-col-date", "leads-contact-kind", "leads-contact-text"],
        rows: history
            .into_iter()
            .map(|h| {
                vec![
                    Cell::Text(h.happened_on),
                    Cell::Text(h.kind),
                    Cell::Text(h.note),
                ]
            })
            .collect(),
        empty: "leads-history-empty",
    });
    blocks.push(Block::Heading("leads-reassign"));
    blocks.push(form(
        "reassign",
        &back,
        "leads-reassign-submit",
        vec![
            hidden("lead", id),
            choice(
                "owner",
                "leads-col-owner",
                &lead.owner_id.to_string(),
                people_options(&people, None),
            ),
        ],
    ));
    let dups = duplicates_of(ctx, id).await?;
    blocks.push(Block::Heading("leads-duplicates"));
    if dups.is_empty() {
        blocks.push(Block::Text("leads-duplicates-none"));
    }
    for d in dups {
        blocks.push(Block::Section(Cell::Link {
            text: format!("{} ({})", d.other, d.matched_on),
            to: format!("lead/{}", d.other),
        }));
        blocks.push(form(
            "merge",
            &back,
            "leads-merge-submit",
            vec![hidden("keep", id), hidden("merge", d.other)],
        ));
    }
    blocks.push(Block::Heading("leads-erase"));
    blocks.push(Block::Text("leads-erase-help"));
    blocks.push(form(
        "erase",
        "",
        "leads-erase-submit",
        vec![
            hidden("lead", id),
            FormField {
                name: "confirm",
                label: "leads-erase-confirm",
                help: None,
                kind: FieldKind::Check(false),
            },
        ],
    ));
    Ok(Screen {
        title: "leads-title",
        blocks,
    })
}

async fn new_lead(ctx: &Ctx<'_>) -> Result<Screen, ActionError> {
    let pipelines = queries::pipelines(ctx).await?;
    let sources = queries::sources(ctx).await?;
    let people = queries::people(ctx).await?;
    let tomorrow = queries::day(ctx, 1).await?;
    Ok(Screen {
        title: "leads-add",
        blocks: vec![
            link("leads-back", ""),
            form(
                "lead_new",
                "",
                "leads-add-submit",
                vec![
                    choice(
                        "pipeline",
                        "leads-col-pipeline",
                        "",
                        pipeline_options(&pipelines),
                    ),
                    choice(
                        "source",
                        "leads-col-source",
                        "",
                        source_options(&sources, true),
                    ),
                    text("name", "leads-col-lead", ""),
                    text("email", "leads-col-email", ""),
                    text("phone", "leads-col-phone", ""),
                    date("next_follow_up_on", "leads-next-follow-up", &tomorrow),
                    choice(
                        "owner",
                        "leads-col-owner",
                        "",
                        people_options(&people, Some("leads-owner-me")),
                    ),
                ],
            ),
        ],
    })
}

async fn import(ctx: &Ctx<'_>) -> Result<Screen, ActionError> {
    let pipelines = queries::pipelines(ctx).await?;
    let sources = queries::sources(ctx).await?;
    let tomorrow = queries::day(ctx, 1).await?;
    Ok(Screen {
        title: "leads-import",
        blocks: vec![
            link("leads-back", ""),
            Block::Text("leads-import-help"),
            form(
                "import_csv",
                "",
                "leads-import-submit",
                vec![
                    choice(
                        "pipeline",
                        "leads-col-pipeline",
                        "",
                        pipeline_options(&pipelines),
                    ),
                    choice(
                        "source",
                        "leads-col-source",
                        "",
                        source_options(&sources, true),
                    ),
                    FormField {
                        name: "csv",
                        label: "leads-import-csv",
                        help: Some("leads-import-csv-help"),
                        kind: FieldKind::Paste(String::new()),
                    },
                    text("name_column", "leads-import-name-column", "name"),
                    text("email_column", "leads-import-email-column", "email"),
                    text("phone_column", "leads-import-phone-column", "phone"),
                    date("next_follow_up_on", "leads-next-follow-up", &tomorrow),
                    FormField {
                        name: "round_robin",
                        label: "leads-import-round-robin",
                        help: None,
                        kind: FieldKind::Check(false),
                    },
                ],
            ),
        ],
    })
}

async fn setup(ctx: &Ctx<'_>) -> Result<Screen, ActionError> {
    let pipelines = queries::pipelines(ctx).await?;
    let sources = queries::sources(ctx).await?;
    let forms = queries::intake_sources(ctx).await?;
    let mut blocks = vec![link("leads-back", ""), Block::Heading("leads-pipelines")];
    blocks.push(Block::Table {
        head: vec!["leads-col-pipeline", "leads-col-stages"],
        rows: pipelines
            .iter()
            .map(|p| {
                vec![
                    Cell::Text(p.name.clone()),
                    Cell::Text(
                        p.stages
                            .iter()
                            .map(|s| format!("{} ({})", s.name, s.kind))
                            .collect::<Vec<_>>()
                            .join(", "),
                    ),
                ]
            })
            .collect(),
        empty: "leads-empty",
    });
    for p in &pipelines {
        blocks.push(Block::Section(Cell::Text(p.name.clone())));
        let mut fields = vec![
            hidden("id", p.id),
            text("name", "leads-col-pipeline", &p.name),
        ];
        for (i, st) in p.stages.iter().enumerate() {
            fields.push(hidden(STAGE_IDS[i], st.id));
            fields.push(text(
                STAGE_NAMES[i],
                match st.kind.as_str() {
                    "won" => "leads-stage-won",
                    "lost" => "leads-stage-lost",
                    _ => "leads-stage-open",
                },
                &st.name,
            ));
        }
        fields.push(with_help(
            text("new_open_stage", "leads-stage-new", ""),
            "leads-stage-edit-help",
        ));
        blocks.push(form(
            "pipeline_edit",
            "setup",
            "leads-pipeline-save",
            fields,
        ));
    }
    blocks.push(form(
        "pipeline_new",
        "setup",
        "leads-pipeline-submit",
        vec![
            text("name", "leads-col-pipeline", ""),
            with_help(
                text("open_stages", "leads-open-stages", ""),
                "leads-open-stages-help",
            ),
            text("won_stage", "leads-won-stage", ""),
            text("lost_stage", "leads-lost-stage", ""),
        ],
    ));
    blocks.push(Block::Heading("leads-sources"));
    blocks.push(Block::Table {
        head: vec!["leads-col-source"],
        rows: sources
            .iter()
            .map(|(_, n)| vec![Cell::Text(n.clone())])
            .collect(),
        empty: "leads-empty",
    });
    blocks.push(form(
        "source_new",
        "setup",
        "leads-source-submit",
        vec![text("name", "leads-col-source", "")],
    ));
    blocks.push(Block::Heading("leads-forms"));
    blocks.push(link("leads-connect", "connect"));
    blocks.push(link("leads-connect-meta", "connect-meta"));
    blocks.push(Block::Text("leads-purge-help"));
    blocks.push(form(
        "intake_purge",
        "setup",
        "leads-purge-submit",
        vec![text("older_than_days", "leads-purge-days", "90")],
    ));
    for f in forms {
        blocks.push(Block::Section(Cell::Text(format!(
            "{} ({}{})",
            f.name,
            f.kind,
            if f.revoked { ", revoked" } else { "" }
        ))));
        if !f.revoked && f.kind == "meta_lead_ads" {
            blocks.push(Block::Value {
                label: "leads-connect-url",
                value: format!("/intake/meta/{}", f.id),
            });
        }
        if !f.revoked {
            blocks.push(form(
                "intake_revoke",
                "setup",
                "leads-revoke-submit",
                vec![hidden("id", f.id)],
            ));
        }
    }
    Ok(Screen {
        title: "leads-setup",
        blocks,
    })
}

async fn connect(ctx: &Ctx<'_>) -> Result<Screen, ActionError> {
    let pipelines = queries::pipelines(ctx).await?;
    let sources = queries::sources(ctx).await?;
    // The secret is made here and sealed when the form is posted; this page is the only
    // place it is shown.
    let key = intake::installed_field_key().ok_or(ActionError::Storage)?;
    let offer = intake::new_secret(key)?;
    let (id, secret) = (offer.id, offer.secret);
    Ok(Screen {
        title: "leads-connect",
        blocks: vec![
            link("leads-back", "setup"),
            Block::Text("leads-connect-help"),
            Block::Value {
                label: "leads-connect-url",
                value: format!("/intake/leads/{id}/form"),
            },
            Block::Value {
                label: "leads-connect-header",
                value: "X-Signature-256".to_owned(),
            },
            Block::Value {
                label: "leads-connect-secret",
                value: secret.to_string(),
            },
            Block::Text("leads-connect-once"),
            form(
                "connect_form",
                "setup",
                "leads-connect-submit",
                vec![
                    hidden("id", id),
                    hidden("secret", secret.as_str()),
                    hidden("tag", &offer.tag),
                    text("name", "leads-connect-name", ""),
                    choice(
                        "pipeline",
                        "leads-col-pipeline",
                        "",
                        pipeline_options(&pipelines),
                    ),
                    choice(
                        "source",
                        "leads-col-source",
                        "",
                        source_options(&sources, true),
                    ),
                ],
            ),
        ],
    })
}

/// Connect Meta lead ads. Meta makes the app secret; the page access token and verify token
/// are deployment settings, so the owner adds them where the server is configured.
async fn connect_meta(ctx: &Ctx<'_>) -> Result<Screen, ActionError> {
    let pipelines = queries::pipelines(ctx).await?;
    let sources = queries::sources(ctx).await?;
    Ok(Screen {
        title: "leads-connect-meta",
        blocks: vec![
            link("leads-back", "setup"),
            Block::Text("leads-meta-help"),
            Block::Text("leads-meta-env"),
            form(
                "connect_meta_form",
                "setup",
                "leads-connect-submit",
                vec![
                    text("name", "leads-connect-name", ""),
                    FormField {
                        name: "app_secret",
                        label: "leads-meta-app-secret",
                        help: None,
                        kind: FieldKind::Secret,
                    },
                    choice(
                        "pipeline",
                        "leads-col-pipeline",
                        "",
                        pipeline_options(&pipelines),
                    ),
                    choice(
                        "source",
                        "leads-col-source",
                        "",
                        source_options(&sources, true),
                    ),
                ],
            ),
        ],
    })
}

/// The reasons a row can be skipped, with the one letter each takes in the address of the
/// result page and the label that explains it.
const REASONS: [(&str, char, &str); 5] = [
    ("missing_name", 'n', "leads-import-reason-missing_name"),
    ("bad_email", 'e', "leads-import-reason-bad_email"),
    ("bad_phone", 'p', "leads-import-reason-bad_phone"),
    ("no_contact", 'c', "leads-import-reason-no_contact"),
    (
        "wrong_column_count",
        'w',
        "leads-import-reason-wrong_column_count",
    ),
];
/// Skipped rows listed on the result page; the address stays short.
const SKIPPED_SHOWN: usize = 100;

/// Where the person lands after an import that skipped rows: `import/done/<created>/<rows>`,
/// each row `<line><reason letter>` joined by `-`. Nothing is stored; the page only reads the
/// address, so it can show numbers and fixed reasons and nothing a person typed.
fn import_done_path(report: &ImportReport) -> String {
    let rows: Vec<String> = report
        .rejected
        .iter()
        .take(SKIPPED_SHOWN)
        .filter_map(|r| {
            let letter = REASONS.iter().find(|(code, _, _)| *code == r.reason)?.1;
            Some(format!("{}{letter}", r.line))
        })
        .collect();
    format!("to:import/done/{}/{}", report.created, rows.join("-"))
}

fn import_done(rest: &str) -> Result<Screen, ActionError> {
    let (created, rows) = rest.split_once('/').ok_or(ActionError::NotFound)?;
    let created: u32 = created.parse().map_err(|_| ActionError::NotFound)?;
    let mut table = Vec::new();
    for entry in rows.split('-').filter(|e| !e.is_empty()) {
        let (line, letter) = entry.split_at(entry.len() - 1);
        let letter = letter.chars().next().ok_or(ActionError::NotFound)?;
        let label = REASONS
            .iter()
            .find(|(_, l, _)| *l == letter)
            .ok_or(ActionError::NotFound)?
            .2;
        line.parse::<u32>().map_err(|_| ActionError::NotFound)?;
        table.push(vec![Cell::Text(line.to_owned()), Cell::Label(label)]);
    }
    Ok(Screen {
        title: "leads-import-done",
        blocks: vec![
            link("leads-back", ""),
            Block::Value {
                label: "leads-import-created",
                value: created.to_string(),
            },
            Block::Text("leads-import-skipped-help"),
            Block::Table {
                head: vec!["leads-import-line", "leads-import-reason"],
                rows: table,
                empty: "leads-empty",
            },
        ],
    })
}

/// `/app/leads` and the pages under it.
pub fn screen<'a>(ctx: &'a Ctx<'a>, path: &'a str) -> ScreenFuture<'a> {
    Box::pin(async move {
        match path {
            "" => home(ctx).await,
            "new" => new_lead(ctx).await,
            "import" => import(ctx).await,
            "setup" => setup(ctx).await,
            "connect" => connect(ctx).await,
            "connect-meta" => connect_meta(ctx).await,
            other => {
                if let Some(rest) = other.strip_prefix("import/done/") {
                    return import_done(rest);
                }
                match other.strip_prefix("lead/") {
                    Some(id) => detail(ctx, id.parse().map_err(|_| ActionError::NotFound)?).await,
                    None => Err(ActionError::NotFound),
                }
            }
        }
    })
}

struct Fields<'a>(&'a [(String, String)]);

impl Fields<'_> {
    /// The one value posted under `name`, trimmed. Two values, or none, is invalid.
    fn one(&self, name: &str) -> Result<&str, ActionError> {
        let mut values = self.0.iter().filter(|(key, _)| key == name);
        match (values.next(), values.next()) {
            (Some((_, value)), None) => Ok(value.trim()),
            _ => Err(ActionError::Invalid),
        }
    }

    fn some(&self, name: &str) -> Result<Option<&str>, ActionError> {
        Ok(Some(self.one(name)?).filter(|v| !v.is_empty()))
    }

    fn id(&self, name: &str) -> Result<Uuid, ActionError> {
        self.one(name)?.parse().map_err(|_| ActionError::Invalid)
    }

    fn opt_id(&self, name: &str) -> Result<Option<Uuid>, ActionError> {
        self.some(name)?
            .map(|v| v.parse().map_err(|_| ActionError::Invalid))
            .transpose()
    }

    /// A ticked box posts `on`; an unticked one posts nothing.
    fn ticked(&self, name: &str) -> bool {
        self.0
            .iter()
            .any(|(key, value)| key == name && value == "on")
    }
}

fn stage(name: &str, kind: StageKind) -> StageInput {
    StageInput {
        id: None,
        name: name.to_owned(),
        kind,
    }
}

/// Posted forms: the action name and the fields, run as the signed-in caller.
pub fn act<'a>(
    ctx: &'a Ctx<'a>,
    name: &'a str,
    form: &'a [(String, String)],
) -> ScreenActionFuture<'a> {
    Box::pin(async move {
        let f = Fields(form);
        match name {
            "lead_new" => {
                let id = run::<Capture>(
                    ctx,
                    CaptureInput {
                        pipeline: f.id("pipeline")?,
                        source: f.opt_id("source")?,
                        name: f.one("name")?.to_owned(),
                        email: f.some("email")?.map(str::to_owned),
                        phone: f.some("phone")?.map(str::to_owned),
                        next_follow_up_on: f.one("next_follow_up_on")?.to_owned(),
                        owner: f.opt_id("owner")?,
                        round_robin: false,
                    },
                )
                .await?;
                Ok(id.to_string())
            }
            "stage_move" => {
                let date = f.some("next_follow_up_on")?.map(str::to_owned);
                let moved = run::<Move>(
                    ctx,
                    MoveInput {
                        lead: f.id("lead")?,
                        stage: f.id("stage")?,
                        next_follow_up_on: date.clone(),
                    },
                )
                .await;
                match moved {
                    // The rule from BUILD.md: a lead that stays open needs a next follow-up,
                    // and a closed one must not have one. Say which, in plain words.
                    Err(ActionError::Invalid) => {
                        let closes = queries::stage_is_closed(ctx, f.id("stage")?).await?;
                        Err(match (closes, date.is_some()) {
                            (Some(false), false) => {
                                ActionError::Refused("leads-refuse-follow-up-required")
                            }
                            (Some(true), true) => {
                                ActionError::Refused("leads-refuse-follow-up-on-closed")
                            }
                            _ => ActionError::Invalid,
                        })
                    }
                    other => other.map(|status| status.to_string()),
                }
            }
            "followup_set" => {
                run::<FollowUpSet>(
                    ctx,
                    FollowUpInput {
                        lead: f.id("lead")?,
                        next_follow_up_on: f.one("next_follow_up_on")?.to_owned(),
                    },
                )
                .await?;
                Ok(String::new())
            }
            "log_contact" => {
                let kind = match f.one("kind")? {
                    "call" => ContactKind::Call,
                    "message" => ContactKind::Message,
                    "meeting" => ContactKind::Meeting,
                    "note" => ContactKind::Note,
                    _ => return Err(ActionError::Invalid),
                };
                run::<Log>(
                    ctx,
                    LogInput {
                        lead: f.id("lead")?,
                        kind,
                        note: f.one("note")?.to_owned(),
                        happened_on: None,
                    },
                )
                .await?;
                Ok(String::new())
            }
            "reassign" => {
                run::<Reassign>(
                    ctx,
                    ReassignInput {
                        lead: f.id("lead")?,
                        owner: f.id("owner")?,
                    },
                )
                .await?;
                Ok(String::new())
            }
            "merge" => run::<Merge>(
                ctx,
                MergeInput {
                    keep: f.id("keep")?,
                    merge: f.id("merge")?,
                },
            )
            .await
            .map(|id| id.to_string()),
            "erase" => {
                // Erasing cannot be undone, so it needs the box ticked.
                if !f.ticked("confirm") {
                    return Err(ActionError::Invalid);
                }
                run::<Erase>(
                    ctx,
                    EraseInput {
                        lead: f.id("lead")?,
                    },
                )
                .await
                .map(|n| n.to_string())
            }
            "import_csv" => {
                let report = run::<Import>(
                    ctx,
                    ImportInput {
                        pipeline: f.id("pipeline")?,
                        source: f.opt_id("source")?,
                        csv: f.one("csv")?.to_owned(),
                        name_column: f.one("name_column")?.to_owned(),
                        email_column: f.some("email_column")?.map(str::to_owned),
                        phone_column: f.some("phone_column")?.map(str::to_owned),
                        next_follow_up_on: f.one("next_follow_up_on")?.to_owned(),
                        round_robin: f.ticked("round_robin"),
                    },
                )
                .await?;
                // Nothing filed and something rejected is a failed import, not a quiet one.
                if report.created == 0 && !report.rejected.is_empty() {
                    return Err(ActionError::Invalid);
                }
                if report.rejected.is_empty() {
                    Ok(report.created.to_string())
                } else {
                    Ok(import_done_path(&report))
                }
            }
            "pipeline_new" => {
                let mut stages: Vec<StageInput> = f
                    .one("open_stages")?
                    .split(',')
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(|s| stage(s, StageKind::Open))
                    .collect();
                stages.push(stage(f.one("won_stage")?, StageKind::Won));
                stages.push(stage(f.one("lost_stage")?, StageKind::Lost));
                run::<Save>(
                    ctx,
                    PipelineInput {
                        id: None,
                        name: f.one("name")?.to_owned(),
                        stages,
                    },
                )
                .await
                .map(|id| id.to_string())
            }
            "pipeline_edit" => {
                let id = f.id("id")?;
                // The kind of each stage is read from the pipeline, never from the form.
                let current = queries::pipelines(ctx)
                    .await?
                    .into_iter()
                    .find(|p| p.id == id)
                    .ok_or(ActionError::NotFound)?;
                let mut stages = Vec::new();
                for (i, st) in current.stages.iter().enumerate().take(STAGE_IDS.len()) {
                    // The id posted must be the stage at that position.
                    if f.id(STAGE_IDS[i])? != st.id {
                        return Err(ActionError::Invalid);
                    }
                    let kind = match st.kind.as_str() {
                        "won" => StageKind::Won,
                        "lost" => StageKind::Lost,
                        _ => StageKind::Open,
                    };
                    // An empty name removes the stage (the action refuses if leads are in it).
                    if let Some(name) = f.some(STAGE_NAMES[i])? {
                        stages.push(StageInput {
                            id: Some(st.id),
                            name: name.to_owned(),
                            kind,
                        });
                    }
                }
                if let Some(extra) = f.some("new_open_stage")? {
                    let at = stages
                        .iter()
                        .rposition(|s| s.kind == StageKind::Open)
                        .map_or(0, |i| i + 1);
                    stages.insert(at, stage(extra, StageKind::Open));
                }
                run::<Save>(
                    ctx,
                    PipelineInput {
                        id: Some(id),
                        name: f.one("name")?.to_owned(),
                        stages,
                    },
                )
                .await
                .map(|id| id.to_string())
            }
            "source_new" => run::<SourceSave>(
                ctx,
                SourceInput {
                    id: None,
                    name: f.one("name")?.to_owned(),
                },
            )
            .await
            .map(|id| id.to_string()),
            "connect_form" => {
                let key = intake::installed_field_key().ok_or(ActionError::Storage)?;
                let id = f.id("id")?;
                intake::connect_with(
                    ctx,
                    key,
                    "leads",
                    "web_form",
                    f.one("name")?,
                    intake::Posted {
                        id,
                        secret_hex: f.one("secret")?,
                        tag: f.one("tag")?,
                    },
                )
                .await?;
                run::<TargetSave>(
                    ctx,
                    TargetInput {
                        intake_source: id,
                        pipeline: f.id("pipeline")?,
                        lead_source: f.opt_id("source")?,
                    },
                )
                .await?;
                Ok(id.to_string())
            }
            "connect_meta_form" => {
                let key = intake::installed_field_key().ok_or(ActionError::Storage)?;
                let id = intake::connect_given(
                    ctx,
                    key,
                    "leads",
                    "meta_lead_ads",
                    f.one("name")?,
                    f.one("app_secret")?,
                )
                .await?;
                run::<TargetSave>(
                    ctx,
                    TargetInput {
                        intake_source: id,
                        pipeline: f.id("pipeline")?,
                        lead_source: f.opt_id("source")?,
                    },
                )
                .await?;
                Ok(id.to_string())
            }
            "intake_purge" => {
                let days: i32 = f
                    .one("older_than_days")?
                    .parse()
                    .map_err(|_| ActionError::Invalid)?;
                intake::purge_deliveries(ctx, days).await?;
                Ok(String::new())
            }
            "intake_revoke" => {
                run::<intake::Revoke>(ctx, RevokeInput { id: f.id("id")? }).await?;
                Ok(String::new())
            }
            _ => Err(ActionError::NotFound),
        }
    })
}

#[cfg(test)]
mod tests;
