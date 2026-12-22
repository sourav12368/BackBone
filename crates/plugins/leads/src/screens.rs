//! The Leads screen for the web crate to render (decision 0039). It reads through Radar, so
//! scope and company are decided there: open leads that are overdue or going cold.
use crate::radar::radar;
use backbone_core::actions::{ActionError, Ctx};
use backbone_core::screens::{Block, Cell, Screen, ScreenFuture};

async fn home(ctx: &Ctx<'_>) -> Result<Screen, ActionError> {
    let rows = radar(ctx)
        .await?
        .into_iter()
        .map(|r| {
            vec![
                Cell::Text(r.name),
                Cell::Text(r.next_follow_up_on),
                Cell::Text(r.last_touch_on),
                Cell::Label(match (r.overdue, r.cold) {
                    (true, true) => "leads-state-overdue-cold",
                    (true, false) => "leads-state-overdue",
                    _ => "leads-state-cold",
                }),
            ]
        })
        .collect();
    Ok(Screen {
        title: "leads-title",
        blocks: vec![
            Block::Text("leads-intro"),
            Block::Table {
                head: vec![
                    "leads-col-lead",
                    "leads-col-follow-up",
                    "leads-col-last-contact",
                    "leads-col-state",
                ],
                rows,
                empty: "leads-empty",
            },
        ],
    })
}

/// `/app/leads`: Radar.
pub fn screen<'a>(ctx: &'a Ctx<'a>, path: &'a str) -> ScreenFuture<'a> {
    Box::pin(async move {
        match path {
            "" => home(ctx).await,
            _ => Err(ActionError::NotFound),
        }
    })
}

#[cfg(test)]
mod tests;
