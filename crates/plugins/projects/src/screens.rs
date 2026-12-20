//! Screens for the web crate to render (decision 0039). They read through the same
//! authorised queries as everything else, so scope and company are decided there.
use crate::queries::{TaskFilter, list_tasks};
use backbone_core::actions::{ActionError, Ctx};
use backbone_core::screens::{Block, Cell, Screen, ScreenFuture};

fn status_label(status: &str) -> &'static str {
    match status {
        "doing" => "projects-status-doing",
        "done" => "projects-status-done",
        _ => "projects-status-todo",
    }
}

async fn tasks(ctx: &Ctx<'_>) -> Result<Screen, ActionError> {
    let rows = list_tasks(ctx, TaskFilter::default()).await?;
    let rows = rows
        .into_iter()
        .map(|task| {
            vec![
                Cell::Text(task.title),
                Cell::Text(task.due_on),
                Cell::Label(status_label(&task.status)),
                if task.overdue {
                    Cell::Label("projects-overdue")
                } else {
                    Cell::Text(String::new())
                },
            ]
        })
        .collect();
    Ok(Screen {
        title: "projects-tasks-title",
        blocks: vec![
            Block::Text("projects-tasks-intro"),
            Block::Table {
                head: vec![
                    "projects-col-task",
                    "projects-col-due",
                    "projects-col-status",
                    "projects-col-overdue",
                ],
                rows,
                empty: "projects-tasks-empty",
            },
        ],
    })
}

/// The screen for a sub-path of the Projects area. The home page is the task list.
pub fn screen<'a>(ctx: &'a Ctx<'a>, path: &'a str) -> ScreenFuture<'a> {
    Box::pin(async move {
        match path {
            "" | "tasks" => tasks(ctx).await,
            _ => Err(ActionError::NotFound),
        }
    })
}

#[cfg(test)]
mod tests;
