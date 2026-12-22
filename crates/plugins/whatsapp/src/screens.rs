//! The WhatsApp inbox for the web crate to render (decision 0039): the connection state and
//! the conversations, and one page per conversation.
use crate::queries::{conversations, thread};
use crate::settings::status;
use backbone_core::actions::{ActionError, Ctx};
use backbone_core::screens::{Block, Cell, Screen, ScreenFuture};
use uuid::Uuid;

async fn home(ctx: &Ctx<'_>) -> Result<Screen, ActionError> {
    let state = status(ctx).await?;
    let all = conversations(ctx).await?;
    let mut links = Vec::new();
    for c in &all {
        links.push(Block::Section(Cell::Text(format!(
            "{} …{}",
            c.name.clone().unwrap_or_default(),
            c.tail
        ))));
        links.push(Block::Link {
            label: "whatsapp-open",
            to: format!("c/{}", c.contact),
        });
    }
    let rows = all
        .into_iter()
        .map(|c| {
            vec![
                Cell::Text(c.name.unwrap_or_default()),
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
    let mut blocks = vec![
        Block::Text(connection),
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
    ];
    blocks.extend(links);
    Ok(Screen {
        title: "whatsapp-title",
        blocks,
    })
}

async fn conversation(ctx: &Ctx<'_>, contact: Uuid) -> Result<Screen, ActionError> {
    let rows = thread(ctx, contact)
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
                Cell::Label(match l.status.as_str() {
                    "queued" => "whatsapp-status-queued",
                    "sending" => "whatsapp-status-queued",
                    "sent" => "whatsapp-status-sent",
                    "delivered" => "whatsapp-status-delivered",
                    "read" => "whatsapp-status-read",
                    "failed" => "whatsapp-status-failed",
                    _ => "whatsapp-status-received",
                }),
            ]
        })
        .collect();
    Ok(Screen {
        title: "whatsapp-conversation-title",
        blocks: vec![
            Block::Link {
                label: "whatsapp-back",
                to: String::new(),
            },
            Block::Table {
                head: vec![
                    "whatsapp-col-at",
                    "whatsapp-col-direction",
                    "whatsapp-col-message",
                    "whatsapp-col-state",
                ],
                rows,
                empty: "whatsapp-conversation-empty",
            },
        ],
    })
}

/// The screen for a sub-path: empty for the inbox, `c/<contact>` for one conversation.
pub fn screen<'a>(ctx: &'a Ctx<'a>, path: &'a str) -> ScreenFuture<'a> {
    Box::pin(async move {
        match path {
            "" => home(ctx).await,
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
