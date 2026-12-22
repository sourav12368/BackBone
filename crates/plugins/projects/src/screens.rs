//! Screens for the web crate to render (decision 0039). They read through the same
//! authorised queries as everything else, so scope and company are decided there.
use crate::actions::board::Column;
use crate::queries::{TaskFilter, calendar, list_tasks};
use backbone_core::actions::{ActionError, Ctx};
use backbone_core::screens::{Block, Cell, Screen, ScreenFuture};

fn status_label(status: &str) -> &'static str {
    match status {
        "doing" => "projects-status-doing",
        "done" => "projects-status-done",
        _ => "projects-status-todo",
    }
}

/// The task filter a `tasks/...` path stands for: nothing, `overdue`, `status/<todo|doing|done>`,
/// `project/<id>` or `assignee/<id>`. Anything else is invalid (400) rather than ignored, so a
/// mistyped filter never shows everything.
fn filter_for(rest: &str) -> Result<TaskFilter, ActionError> {
    let mut filter = TaskFilter::default();
    let parts: Vec<&str> = rest.split('/').filter(|part| !part.is_empty()).collect();
    match parts.as_slice() {
        [] => {}
        ["overdue"] => filter.overdue = true,
        ["status", value] => {
            filter.status = Some(match *value {
                "todo" => Column::Todo,
                "doing" => Column::Doing,
                "done" => Column::Done,
                _ => return Err(ActionError::Invalid),
            });
        }
        ["project", value] => {
            filter.project = Some(value.parse().map_err(|_| ActionError::Invalid)?);
        }
        ["assignee", value] => {
            filter.assignee = Some(value.parse().map_err(|_| ActionError::Invalid)?);
        }
        _ => return Err(ActionError::Invalid),
    }
    Ok(filter)
}

async fn tasks(ctx: &Ctx<'_>, rest: &str) -> Result<Screen, ActionError> {
    let filter = filter_for(rest)?;
    let rows = list_tasks(ctx, filter).await?;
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
            Block::Link {
                label: "projects-filter-all",
                to: "tasks".to_owned(),
            },
            Block::Link {
                label: "projects-filter-overdue",
                to: "tasks/overdue".to_owned(),
            },
            Block::Link {
                label: "projects-filter-todo",
                to: "tasks/status/todo".to_owned(),
            },
            Block::Link {
                label: "projects-filter-doing",
                to: "tasks/status/doing".to_owned(),
            },
            Block::Link {
                label: "projects-filter-done",
                to: "tasks/status/done".to_owned(),
            },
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

/// The month before or after `YYYY-MM`.
fn step(month: &str, by: i32) -> Option<String> {
    let (year, number) = month.split_once('-')?;
    let index = year.parse::<i32>().ok()? * 12 + number.parse::<i32>().ok()? - 1 + by;
    Some(format!(
        "{:04}-{:02}",
        index.div_euclid(12),
        index.rem_euclid(12) + 1
    ))
}

async fn month(ctx: &Ctx<'_>, month: &str) -> Result<Screen, ActionError> {
    let view = calendar(ctx, month).await?;
    // An empty month is today's, which the query reports.
    let shown = if month.is_empty() {
        view.today[..7].to_owned()
    } else {
        month.to_owned()
    };
    let previous = step(&shown, -1).ok_or(ActionError::Invalid)?;
    let next = step(&shown, 1).ok_or(ActionError::Invalid)?;
    let mut blocks = vec![
        Block::Section(Cell::Text(shown)),
        Block::Link {
            label: "projects-calendar-previous",
            to: format!("calendar/{previous}"),
        },
        Block::Link {
            label: "projects-calendar-next",
            to: format!("calendar/{next}"),
        },
        Block::Link {
            label: "projects-tasks-title",
            to: "tasks".to_owned(),
        },
    ];
    if view.days.is_empty() {
        blocks.push(Block::Text("projects-calendar-empty"));
    }
    for day in view.days {
        blocks.push(Block::Section(Cell::Text(day.date.clone())));
        if day.date == view.today {
            blocks.push(Block::Text("projects-calendar-today"));
        }
        let rows = day
            .tasks
            .into_iter()
            .map(|task| {
                vec![
                    Cell::Text(task.title),
                    Cell::Label(status_label(&task.status)),
                    if task.overdue {
                        Cell::Label("projects-overdue")
                    } else {
                        Cell::Text(String::new())
                    },
                ]
            })
            .collect();
        blocks.push(Block::Table {
            head: vec![
                "projects-col-task",
                "projects-col-status",
                "projects-col-overdue",
            ],
            rows,
            empty: "projects-calendar-empty",
        });
    }
    Ok(Screen {
        title: "projects-calendar-title",
        blocks,
    })
}

/// The screen for a sub-path of the Projects area. The home page is the task list.
pub fn screen<'a>(ctx: &'a Ctx<'a>, path: &'a str) -> ScreenFuture<'a> {
    Box::pin(async move {
        match path {
            "" | "tasks" => tasks(ctx, "").await,
            "calendar" => month(ctx, "").await,
            other => match (
                other.strip_prefix("calendar/"),
                other.strip_prefix("tasks/"),
            ) {
                (Some(value), _) => month(ctx, value).await,
                (None, Some(rest)) => tasks(ctx, rest).await,
                (None, None) => Err(ActionError::NotFound),
            },
        }
    })
}

#[cfg(test)]
mod tests;
