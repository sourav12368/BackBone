//! The WhatsApp screens for the web crate to render (decision 0039): the inbox, one page per
//! conversation, the connection, templates and adding a contact. Forms post to [`act`], which
//! runs the plugin's own actions as the signed-in caller; every refusal comes from the action.
use crate::contacts::{OptIn, OptInInput, OptOut, OptOutInput};
use crate::phone::Number;
use crate::queries::{TemplateRow, contact, conversations, staff, templates, thread};
use crate::send::{Reply, ReplyInput, SendTemplate, TemplateInput};
use crate::settings::{self, SaveInput, status};
use crate::templates::{Save as TemplateSave, SaveInput as TemplateSaveInput};
use backbone_core::actions::{ActionError, Ctx, intake, run};
use backbone_core::screens::{
    Block, Cell, FieldKind, FormField, Screen, ScreenActionFuture, ScreenFuture,
};
use uuid::Uuid;

fn field(name: &'static str, label: &'static str, kind: FieldKind) -> FormField {
    FormField {
        name,
        label,
        help: None,
        kind,
    }
}

fn text(name: &'static str, label: &'static str) -> FormField {
    field(name, label, FieldKind::Text(String::new()))
}

fn hidden(name: &'static str, value: impl ToString) -> FormField {
    field(name, "", FieldKind::Hidden(value.to_string()))
}

fn choice<V: Into<String>>(
    name: &'static str,
    label: &'static str,
    options: Vec<(V, Cell)>,
) -> FormField {
    field(
        name,
        label,
        FieldKind::Choice {
            value: String::new(),
            options: options.into_iter().map(|(v, c)| (v.into(), c)).collect(),
        },
    )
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

fn status_label(state: &str) -> &'static str {
    match state {
        "queued" | "sending" => "whatsapp-status-queued",
        "sent" => "whatsapp-status-sent",
        "delivered" => "whatsapp-status-delivered",
        "read" => "whatsapp-status-read",
        "failed" => "whatsapp-status-failed",
        _ => "whatsapp-status-received",
    }
}

async fn home(ctx: &Ctx<'_>) -> Result<Screen, ActionError> {
    let state = status(ctx).await?;
    let rows = conversations(ctx)
        .await?
        .into_iter()
        .map(|c| {
            vec![
                Cell::Link {
                    text: c.name.unwrap_or_else(|| format!("…{}", c.tail)),
                    to: format!("c/{}", c.contact),
                },
                Cell::Text(format!("…{}", c.tail)),
                Cell::Text(c.last_at.unwrap_or_default()),
                Cell::Text(c.last_text.unwrap_or_default()),
                Cell::Label(if c.lead.is_some() {
                    "whatsapp-linked"
                } else {
                    "whatsapp-not-linked"
                }),
                Cell::Label(if c.window_open {
                    "whatsapp-window-open"
                } else {
                    "whatsapp-window-closed"
                }),
            ]
        })
        .collect();
    let connection = match state {
        None => "whatsapp-not-connected",
        Some(s) if s.mode == "live" => "whatsapp-live",
        Some(_) => "whatsapp-stand-in",
    };
    Ok(Screen {
        title: "whatsapp-title",
        blocks: vec![
            Block::Text(connection),
            link("whatsapp-add-contact", "contact"),
            link("whatsapp-templates-link", "templates"),
            link("whatsapp-setup-link", "setup"),
            Block::Heading("whatsapp-inbox-title"),
            Block::Table {
                head: vec![
                    "whatsapp-col-name",
                    "whatsapp-col-number",
                    "whatsapp-col-last-at",
                    "whatsapp-col-last-message",
                    "whatsapp-col-lead",
                    "whatsapp-col-window",
                ],
                rows,
                empty: "whatsapp-inbox-empty",
            },
        ],
    })
}

async fn conversation(ctx: &Ctx<'_>, id: Uuid) -> Result<Screen, ActionError> {
    let head = contact(ctx, id).await?;
    let lines = thread(ctx, id)
        .await?
        .into_iter()
        .map(|l| {
            vec![
                Cell::Text(l.at),
                Cell::Label(if l.inbound {
                    "whatsapp-from-them"
                } else {
                    "whatsapp-from-us"
                }),
                Cell::Text(l.text),
                Cell::Label(status_label(&l.status)),
            ]
        })
        .collect();
    let approved: Vec<(String, Cell)> = templates(ctx)
        .await?
        .into_iter()
        .filter(|t| t.status == "approved")
        .map(|t| {
            (
                t.id.to_string(),
                Cell::Text(format!("{} ({})", t.name, t.language)),
            )
        })
        .collect();
    let mut blocks = vec![
        link("whatsapp-back", ""),
        Block::Section(Cell::Text(format!(
            "{} …{}",
            head.name.clone().unwrap_or_default(),
            head.tail
        ))),
        Block::Text(if head.lead.is_some() {
            "whatsapp-linked"
        } else {
            "whatsapp-not-linked"
        }),
        Block::Table {
            head: vec![
                "whatsapp-col-at",
                "whatsapp-col-direction",
                "whatsapp-col-message",
                "whatsapp-col-state",
            ],
            rows: lines,
            empty: "whatsapp-conversation-empty",
        },
    ];
    let back = format!("c/{id}");
    if head.opted_out {
        blocks.push(Block::Text("whatsapp-opted-out"));
        return Ok(Screen {
            title: "whatsapp-conversation-title",
            blocks,
        });
    }
    if head.window_open {
        blocks.push(Block::Heading("whatsapp-reply-title"));
        blocks.push(form(
            "reply",
            &back,
            "whatsapp-reply-submit",
            vec![
                hidden("contact", id),
                field(
                    "text",
                    "whatsapp-reply-text",
                    FieldKind::Area(String::new()),
                ),
            ],
        ));
    } else {
        blocks.push(Block::Text("whatsapp-window-closed"));
    }
    if !approved.is_empty() {
        blocks.push(Block::Heading("whatsapp-template-send-title"));
        blocks.push(form(
            "send_template",
            &back,
            "whatsapp-template-send-submit",
            vec![
                hidden("contact", id),
                field(
                    "template",
                    "whatsapp-template-choose",
                    FieldKind::Choice {
                        value: String::new(),
                        options: approved,
                    },
                ),
                field(
                    "values",
                    "whatsapp-template-values",
                    FieldKind::Area(String::new()),
                ),
            ],
        ));
    }
    blocks.push(Block::Heading("whatsapp-optout-title"));
    blocks.push(Block::Text("whatsapp-optout-help"));
    blocks.push(form(
        "optout",
        &back,
        "whatsapp-optout-submit",
        vec![hidden("contact", id), hidden("source", "screen")],
    ));
    Ok(Screen {
        title: "whatsapp-conversation-title",
        blocks,
    })
}

/// A send that was turned down for a number that has asked to stop messages gets its own plain
/// reason on the refusal page, instead of the generic "no access" one.
async fn refused_if_stopped(
    ctx: &Ctx<'_>,
    contact_id: Uuid,
    sent: Result<String, ActionError>,
) -> Result<String, ActionError> {
    match sent {
        Err(ActionError::Denied) => match contact(ctx, contact_id).await {
            Ok(head) if head.opted_out => Err(ActionError::Refused("whatsapp-refuse-opted-out")),
            _ => Err(ActionError::Denied),
        },
        other => other,
    }
}

fn template_rows(rows: Vec<TemplateRow>) -> Vec<Vec<Cell>> {
    rows.into_iter()
        .map(|t| {
            vec![
                Cell::Text(t.name),
                Cell::Text(t.language),
                Cell::Text(t.body),
                Cell::Text(t.param_count.to_string()),
                Cell::Label(match t.status.as_str() {
                    "approved" => "whatsapp-template-approved",
                    "rejected" => "whatsapp-template-rejected",
                    _ => "whatsapp-template-pending",
                }),
            ]
        })
        .collect()
}

async fn templates_page(ctx: &Ctx<'_>) -> Result<Screen, ActionError> {
    let rows = template_rows(templates(ctx).await?);
    Ok(Screen {
        title: "whatsapp-templates-title",
        blocks: vec![
            link("whatsapp-back", ""),
            Block::Text("whatsapp-templates-help"),
            Block::Table {
                head: vec![
                    "whatsapp-col-template",
                    "whatsapp-col-language",
                    "whatsapp-col-message",
                    "whatsapp-col-values",
                    "whatsapp-col-state",
                ],
                rows,
                empty: "whatsapp-templates-empty",
            },
            Block::Heading("whatsapp-template-add"),
            form(
                "template_save",
                "templates",
                "whatsapp-template-save",
                vec![
                    text("name", "whatsapp-template-name"),
                    field(
                        "language",
                        "whatsapp-col-language",
                        FieldKind::Text("en_GB".into()),
                    ),
                    choice(
                        "category",
                        "whatsapp-template-category",
                        vec![
                            ("utility", Cell::Label("whatsapp-category-utility")),
                            ("marketing", Cell::Label("whatsapp-category-marketing")),
                            (
                                "authentication",
                                Cell::Label("whatsapp-category-authentication"),
                            ),
                        ],
                    ),
                    field(
                        "body",
                        "whatsapp-template-body",
                        FieldKind::Area(String::new()),
                    ),
                    choice(
                        "status",
                        "whatsapp-template-status",
                        vec![
                            ("pending", Cell::Label("whatsapp-template-pending")),
                            ("approved", Cell::Label("whatsapp-template-approved")),
                            ("rejected", Cell::Label("whatsapp-template-rejected")),
                        ],
                    ),
                ],
            ),
        ],
    })
}

async fn contact_page(ctx: &Ctx<'_>) -> Result<Screen, ActionError> {
    let mut people: Vec<(String, Cell)> =
        vec![(String::new(), Cell::Label("whatsapp-contact-not-staff"))];
    for (id, name) in staff(ctx).await? {
        people.push((id.to_string(), Cell::Text(name)));
    }
    Ok(Screen {
        title: "whatsapp-contact-title",
        blocks: vec![
            link("whatsapp-back", ""),
            Block::Text("whatsapp-contact-help"),
            form(
                "optin",
                "",
                "whatsapp-contact-submit",
                vec![
                    text("phone", "whatsapp-contact-phone"),
                    text("name", "whatsapp-col-name"),
                    choice(
                        "entity_kind",
                        "whatsapp-contact-kind",
                        vec![
                            ("individual", Cell::Label("whatsapp-kind-individual")),
                            ("sole_trader", Cell::Label("whatsapp-kind-sole-trader")),
                            ("corporate", Cell::Label("whatsapp-kind-corporate")),
                        ],
                    ),
                    choice(
                        "source",
                        "whatsapp-contact-source",
                        vec![
                            ("in_person", Cell::Label("whatsapp-source-in-person")),
                            ("web_form", Cell::Label("whatsapp-source-web-form")),
                            ("whatsapp_inbound", Cell::Label("whatsapp-source-inbound")),
                        ],
                    ),
                    field(
                        "notice_version",
                        "whatsapp-contact-notice",
                        FieldKind::Text("2026-12-v1".into()),
                    ),
                    choice("person", "whatsapp-contact-person", people),
                ],
            ),
        ],
    })
}

async fn setup_page(ctx: &Ctx<'_>) -> Result<Screen, ActionError> {
    let state = status(ctx).await?;
    let mut blocks = vec![
        link("whatsapp-back", ""),
        Block::Text("whatsapp-setup-help"),
    ];
    let (number, account, mode) = match &state {
        Some(s) => {
            if let Some(source) = s.source {
                blocks.push(Block::Value {
                    label: "whatsapp-setup-callback",
                    value: format!("/intake/whatsapp/{source}"),
                });
                blocks.push(Block::Value {
                    label: "whatsapp-setup-header",
                    value: "X-Hub-Signature-256".to_owned(),
                });
            }
            (
                s.phone_number_id.clone(),
                s.business_account_id.clone(),
                s.mode.clone(),
            )
        }
        None => (String::new(), String::new(), "stand_in".to_owned()),
    };
    blocks.push(form(
        "settings_save",
        "setup",
        "whatsapp-setup-submit",
        vec![
            field(
                "phone_number_id",
                "whatsapp-setup-number-id",
                FieldKind::Text(number),
            ),
            field(
                "business_account_id",
                "whatsapp-setup-account-id",
                FieldKind::Text(account),
            ),
            field("token", "whatsapp-setup-token", FieldKind::Secret),
            field("verify_token", "whatsapp-setup-verify", FieldKind::Secret),
            field("app_secret", "whatsapp-setup-secret", FieldKind::Secret),
            field(
                "mode",
                "whatsapp-setup-mode",
                FieldKind::Choice {
                    value: mode,
                    options: vec![
                        ("stand_in".into(), Cell::Label("whatsapp-mode-stand-in")),
                        ("live".into(), Cell::Label("whatsapp-mode-live")),
                    ],
                },
            ),
        ],
    ));
    Ok(Screen {
        title: "whatsapp-setup-title",
        blocks,
    })
}

/// The screen for a sub-path: empty for the inbox, `c/<contact>`, `templates`, `contact`, `setup`.
pub fn screen<'a>(ctx: &'a Ctx<'a>, path: &'a str) -> ScreenFuture<'a> {
    Box::pin(async move {
        match path {
            "" => home(ctx).await,
            "templates" => templates_page(ctx).await,
            "contact" => contact_page(ctx).await,
            "setup" => setup_page(ctx).await,
            other => {
                let id = other
                    .strip_prefix("c/")
                    .and_then(|id| Uuid::parse_str(id).ok())
                    .ok_or(ActionError::NotFound)?;
                conversation(ctx, id).await
            }
        }
    })
}

struct Fields<'a>(&'a [(String, String)]);

impl Fields<'_> {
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
}

fn key() -> Result<&'static intake::FieldKey, ActionError> {
    intake::installed_field_key().ok_or(ActionError::Storage)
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
            "settings_save" => {
                let key = key()?;
                let company = settings::company(ctx).await?;
                let existing = status(ctx).await?.and_then(|s| s.source);
                let mut source = existing;
                if let Some(secret) = f.some("app_secret")? {
                    let made = settings::connect_webhook(
                        ctx,
                        key,
                        &format!("WhatsApp {}", Uuid::now_v7().simple()),
                        secret,
                    )
                    .await?;
                    if let Some(old) = existing {
                        run::<intake::Revoke>(ctx, intake::RevokeInput { id: old }).await?;
                    }
                    source = Some(made);
                }
                settings::save(
                    ctx,
                    key,
                    company,
                    SaveInput {
                        phone_number_id: f.one("phone_number_id")?.to_owned(),
                        business_account_id: f.one("business_account_id")?.to_owned(),
                        token_sealed: None,
                        verify_token_hash: None,
                        intake_source: source,
                        mode: f.one("mode")?.to_owned(),
                    },
                    f.some("token")?,
                    f.some("verify_token")?,
                )
                .await?;
                Ok(String::new())
            }
            "template_save" => run::<TemplateSave>(
                ctx,
                TemplateSaveInput {
                    name: f.one("name")?.to_owned(),
                    language: f.one("language")?.to_owned(),
                    category: f.one("category")?.to_owned(),
                    body: f.one("body")?.to_owned(),
                    status: f.one("status")?.to_owned(),
                },
            )
            .await
            .map(|id| id.to_string()),
            "optin" => {
                let number = Number::new(key()?, f.one("phone")?)?;
                let id = run::<OptIn>(
                    ctx,
                    OptInInput {
                        number,
                        display_name: f.some("name")?.map(str::to_owned),
                        person: f
                            .some("person")?
                            .map(|p| p.parse().map_err(|_| ActionError::Invalid))
                            .transpose()?,
                        entity_kind: f.one("entity_kind")?.to_owned(),
                        source: f.one("source")?.to_owned(),
                        notice_version: f.one("notice_version")?.to_owned(),
                    },
                )
                .await?;
                Ok(id.to_string())
            }
            "optout" => {
                run::<OptOut>(
                    ctx,
                    OptOutInput {
                        contact: f.id("contact")?,
                        source: f.one("source")?.to_owned(),
                    },
                )
                .await?;
                Ok(String::new())
            }
            "reply" => {
                let contact_id = f.id("contact")?;
                let sent = run::<Reply>(
                    ctx,
                    ReplyInput {
                        contact: contact_id,
                        text: f.one("text")?.to_owned(),
                    },
                )
                .await;
                refused_if_stopped(ctx, contact_id, sent.map(|id| id.to_string())).await
            }
            "send_template" => {
                let contact_id = f.id("contact")?;
                let sent = run::<SendTemplate>(
                    ctx,
                    TemplateInput {
                        contact: contact_id,
                        template: f.id("template")?,
                        params: f
                            .one("values")?
                            .lines()
                            .map(str::trim)
                            .filter(|l| !l.is_empty())
                            .map(str::to_owned)
                            .collect(),
                    },
                )
                .await;
                refused_if_stopped(ctx, contact_id, sent.map(|id| id.to_string())).await
            }
            _ => Err(ActionError::NotFound),
        }
    })
}
