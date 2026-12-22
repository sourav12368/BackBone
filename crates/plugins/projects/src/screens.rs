//! Screens for the web crate to render (decision 0039). They read through the same
//! authorised queries as everything else, so scope and company are decided there.
use crate::actions::board::Column;
use crate::queries::{TaskFilter, calendar, list_tasks, task_detail};
use backbone_core::actions::run;
use backbone_core::actions::{ActionError, Ctx};
use backbone_core::screens::{
    Block, BoardCard, BoardColumn, Cell, DownloadFile, DownloadFuture, FileHooks, FileRow,
    PendingUpload, Screen, ScreenActionFuture, ScreenFuture, UploadFuture,
};
use uuid::Uuid;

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
                Cell::Link {
                    text: task.title,
                    to: format!("task/{}", task.id),
                },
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
                label: "projects-board-title",
                to: "board".to_owned(),
            },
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

/// The board: one column per status, cards are the tasks the caller may see. Dragging or
/// pressing a button posts to `task_move`, which checks the caller again on the server.
async fn board(ctx: &Ctx<'_>) -> Result<Screen, ActionError> {
    let tasks = list_tasks(ctx, TaskFilter::default()).await?;
    let column = |key: &'static str, label: &'static str| BoardColumn {
        key,
        label,
        cards: tasks
            .iter()
            .filter(|task| task.status == key)
            .map(|task| BoardCard {
                id: task.id.to_string(),
                title: task.title.clone(),
            })
            .collect(),
    };
    Ok(Screen {
        title: "projects-board-title",
        blocks: vec![
            Block::Text("projects-board-intro"),
            Block::Link {
                label: "projects-tasks-title",
                to: "tasks".to_owned(),
            },
            Block::Board {
                action: "task_move",
                id_field: "task",
                column_field: "to",
                columns: vec![
                    column("todo", "projects-status-todo"),
                    column("doing", "projects-status-doing"),
                    column("done", "projects-status-done"),
                ],
            },
        ],
    })
}

/// A posted screen action. Only `task_move` exists. The fields are parsed strictly: an
/// unknown column, a repeated or missing field and a malformed id are all `Invalid`.
pub fn act<'a>(
    ctx: &'a Ctx<'a>,
    name: &'a str,
    form: &'a [(String, String)],
) -> ScreenActionFuture<'a> {
    Box::pin(async move {
        if name != "task_move" {
            return Err(ActionError::NotFound);
        }
        let field = |wanted: &str| {
            let mut values = form.iter().filter(|(key, _)| key == wanted);
            match (values.next(), values.next()) {
                (Some((_, value)), None) => Ok(value.as_str()),
                _ => Err(ActionError::Invalid),
            }
        };
        let task = field("task")?.parse().map_err(|_| ActionError::Invalid)?;
        let to = match field("to")? {
            "todo" => Column::Todo,
            "doing" => Column::Doing,
            "done" => Column::Done,
            _ => return Err(ActionError::Invalid),
        };
        let column =
            run::<crate::actions::board::Move>(ctx, crate::actions::board::MoveInput { task, to })
                .await?;
        Ok(column.name().to_owned())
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

/// `1.2 MB`, `340 KB` or `12 B`: for display only.
fn size_text(bytes: i64) -> String {
    const KB: i64 = 1024;
    const MB: i64 = 1024 * 1024;
    if bytes >= MB {
        format!("{}.{} MB", bytes / MB, (bytes % MB) * 10 / MB)
    } else if bytes >= KB {
        format!("{} KB", bytes / KB)
    } else {
        format!("{bytes} B")
    }
}

/// One task with its files and a form to add another.
async fn task_page(ctx: &Ctx<'_>, id: &str) -> Result<Screen, ActionError> {
    let task: Uuid = id.parse().map_err(|_| ActionError::Invalid)?;
    let detail = task_detail(ctx, task).await?;
    Ok(Screen {
        title: "projects-task-title",
        blocks: vec![
            Block::Section(Cell::Text(detail.title)),
            Block::Section(Cell::Text(detail.due_on)),
            Block::Link {
                label: "projects-tasks-title",
                to: "tasks".to_owned(),
            },
            Block::Heading("projects-files-title"),
            Block::Files {
                field: "task",
                item: detail.id.to_string(),
                back: format!("task/{}", detail.id),
                items: detail
                    .files
                    .into_iter()
                    .map(|file| FileRow {
                        size: size_text(file.size_bytes),
                        to: format!("download/{}", file.attachment),
                        name: file.name,
                    })
                    .collect(),
                empty: "projects-files-empty",
            },
        ],
    })
}

/// Stores an upload that is already in staging: reserve, stage, scan, move and publish. Any
/// failure after the reservation abandons the attachment so its quota comes back; the caller
/// discards the staged bytes either way.
async fn store_upload(
    ctx: &Ctx<'_>,
    fields: &[(String, String)],
    upload: PendingUpload,
) -> Result<(), ActionError> {
    use crate::actions::files::{
        Abandon, AttachmentInput, Publish, Reserve, ReserveInput, Stage, StageInput,
    };
    use backbone_core::actions::files::{Promotion, scan_and_promote};
    let mut tasks = fields.iter().filter(|(key, _)| key == "task");
    let task: Uuid = match (tasks.next(), tasks.next()) {
        (Some((_, value)), None) => value.parse().map_err(|_| ActionError::Invalid)?,
        _ => return Err(ActionError::Invalid),
    };
    let reserved = run::<Reserve>(
        ctx,
        ReserveInput {
            task,
            name: upload.name.clone(),
            size_bytes: upload.size_bytes,
        },
    )
    .await?;
    let pick = AttachmentInput {
        attachment: reserved.attachment,
    };
    let outcome = async {
        let staged = run::<Stage>(
            ctx,
            StageInput {
                attachment: reserved.attachment,
                staging_key: upload.staging_key.as_str().to_owned(),
            },
        )
        .await?;
        let key = backbone_core::upload::ObjectKey::parse(&staged.object_key)
            .map_err(|_| ActionError::Storage)?;
        match scan_and_promote(&upload.staging_key, &key).await {
            Promotion::Moved => run::<Publish>(ctx, pick.clone()).await,
            Promotion::Infected => Err(ActionError::Denied),
            Promotion::Failed => Err(ActionError::Storage),
        }
    }
    .await;
    if outcome.is_err() {
        // Best effort: the reservation expires on its own if this does not run.
        let _ = run::<Abandon>(ctx, pick).await;
    }
    outcome
}

fn upload<'a>(
    ctx: &'a Ctx<'a>,
    fields: &'a [(String, String)],
    pending: PendingUpload,
) -> UploadFuture<'a> {
    Box::pin(store_upload(ctx, fields, pending))
}

fn download<'a>(ctx: &'a Ctx<'a>, id: &'a str) -> DownloadFuture<'a> {
    Box::pin(async move {
        let attachment: Uuid = id.parse().map_err(|_| ActionError::Invalid)?;
        let got = run::<crate::actions::files::Fetch>(
            ctx,
            crate::actions::files::AttachmentInput { attachment },
        )
        .await?;
        let key = got.key.as_ref().ok_or(ActionError::Storage)?;
        let file = backbone_core::actions::files::open_object(key)?;
        Ok(DownloadFile {
            name: got.name,
            content_type: got.content_type,
            size_bytes: u64::try_from(got.size_bytes).map_err(|_| ActionError::Storage)?,
            file,
        })
    })
}

/// What the web layer calls for uploads and downloads on Projects screens.
pub const FILE_HOOKS: FileHooks = FileHooks { upload, download };

/// The screen for a sub-path of the Projects area. The home page is the task list.
pub fn screen<'a>(ctx: &'a Ctx<'a>, path: &'a str) -> ScreenFuture<'a> {
    Box::pin(async move {
        match path {
            "" | "tasks" => tasks(ctx, "").await,
            "calendar" => month(ctx, "").await,
            "board" => board(ctx).await,
            other => match (
                other.strip_prefix("calendar/"),
                other.strip_prefix("tasks/"),
                other.strip_prefix("task/"),
            ) {
                (Some(value), _, _) => month(ctx, value).await,
                (None, Some(rest), _) => tasks(ctx, rest).await,
                (None, None, Some(id)) => task_page(ctx, id).await,
                (None, None, None) => Err(ActionError::NotFound),
            },
        }
    })
}

#[cfg(test)]
mod tests;
