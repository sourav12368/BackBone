//! Screens for the web crate to render (decision 0039). They read through the same
//! authorised queries as everything else, so scope and company are decided there.
use crate::actions::board::Column;
use crate::queries::{
    TaskFilter, calendar, company_people, list_tasks, my_projects, project_detail, project_people,
    task_detail,
};
use backbone_core::actions::run;
use backbone_core::actions::{ActionError, Ctx};
use backbone_core::screens::{
    Block, BoardCard, BoardColumn, Cell, DownloadFile, DownloadFuture, FieldKind, FileHooks,
    FileRow, FormField, PendingUpload, Screen, ScreenActionFuture, ScreenFuture, UploadFuture,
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
                label: "projects-projects-title",
                to: "projects".to_owned(),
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

/// A posted screen action: `task_move`, `project_save`, `task_save`, `checklist_add`,
/// `checklist_complete`, `comment_add` and `time_log`. The fields are parsed strictly: an
/// unknown, repeated or missing field and a malformed id, date or number are all `Invalid`.
pub fn act<'a>(
    ctx: &'a Ctx<'a>,
    name: &'a str,
    form: &'a [(String, String)],
) -> ScreenActionFuture<'a> {
    Box::pin(async move {
        let field = |wanted: &str| {
            let mut values = form.iter().filter(|(key, _)| key == wanted);
            match (values.next(), values.next()) {
                (Some((_, value)), None) => Ok(value.as_str()),
                _ => Err(ActionError::Invalid),
            }
        };
        let optional = |wanted: &str| {
            let mut values = form.iter().filter(|(key, _)| key == wanted);
            match (values.next(), values.next()) {
                (None, _) => Ok(None),
                (Some((_, value)), None) => Ok(Some(value.trim())
                    .filter(|v| !v.is_empty())
                    .map(str::to_owned)),
                _ => Err(ActionError::Invalid),
            }
        };
        let only = |allowed: &[&str]| {
            if form.iter().all(|(key, _)| allowed.contains(&key.as_str())) {
                Ok(())
            } else {
                Err(ActionError::Invalid)
            }
        };
        let id = |wanted: &str| -> Result<Uuid, ActionError> {
            field(wanted)?.parse().map_err(|_| ActionError::Invalid)
        };
        match name {
            "task_move" => {
                only(&["task", "to"])?;
                let task = id("task")?;
                let to = match field("to")? {
                    "todo" => Column::Todo,
                    "doing" => Column::Doing,
                    "done" => Column::Done,
                    _ => return Err(ActionError::Invalid),
                };
                let column = run::<crate::actions::board::Move>(
                    ctx,
                    crate::actions::board::MoveInput { task, to },
                )
                .await?;
                Ok(column.name().to_owned())
            }
            "project_save" => {
                only(&["id", "name", "starts_on", "ends_on", "members"])?;
                let members = form
                    .iter()
                    .filter(|(key, _)| key == "members")
                    .map(|(_, value)| value.parse().map_err(|_| ActionError::Invalid))
                    .collect::<Result<Vec<Uuid>, _>>()?;
                let saved = run::<crate::actions::Save>(
                    ctx,
                    crate::actions::ProjectInput {
                        id: optional("id")?
                            .map(|v| v.parse().map_err(|_| ActionError::Invalid))
                            .transpose()?,
                        name: field("name")?.to_owned(),
                        starts_on: optional("starts_on")?,
                        ends_on: optional("ends_on")?,
                        members,
                    },
                )
                .await?;
                Ok(saved.to_string())
            }
            "task_save" => {
                only(&["id", "project", "title", "assignee", "due_on"])?;
                let saved = run::<crate::actions::tasks::TaskSave>(
                    ctx,
                    crate::actions::tasks::TaskInput {
                        id: optional("id")?
                            .map(|v| v.parse().map_err(|_| ActionError::Invalid))
                            .transpose()?,
                        project: id("project")?,
                        title: field("title")?.to_owned(),
                        assignee: id("assignee")?,
                        due_on: field("due_on")?.to_owned(),
                    },
                )
                .await?;
                Ok(saved.to_string())
            }
            "checklist_add" => {
                only(&["task", "title"])?;
                let added = run::<crate::actions::checklist::Add>(
                    ctx,
                    crate::actions::checklist::AddInput {
                        task: id("task")?,
                        title: field("title")?.to_owned(),
                    },
                )
                .await?;
                Ok(format!("{added:?}"))
            }
            "checklist_complete" => {
                only(&["item", "done"])?;
                let done = match field("done")? {
                    "true" => true,
                    "false" => false,
                    _ => return Err(ActionError::Invalid),
                };
                run::<crate::actions::checklist::Complete>(
                    ctx,
                    crate::actions::checklist::CompleteInput {
                        item: id("item")?,
                        done,
                    },
                )
                .await?;
                Ok(done.to_string())
            }
            "comment_add" => {
                only(&["task", "body"])?;
                run::<crate::actions::comments::Add>(
                    ctx,
                    crate::actions::comments::CommentInput {
                        task: id("task")?,
                        body: field("body")?.replace("\r\n", "\n"),
                    },
                )
                .await?;
                Ok(String::new())
            }
            "time_log" => {
                only(&["task", "worked_on", "minutes"])?;
                run::<crate::actions::time_log::Log>(
                    ctx,
                    crate::actions::time_log::LogInput {
                        task: id("task")?,
                        worked_on: field("worked_on")?.to_owned(),
                        minutes: field("minutes")?
                            .trim()
                            .parse()
                            .map_err(|_| ActionError::Invalid)?,
                    },
                )
                .await?;
                Ok(String::new())
            }
            _ => Err(ActionError::NotFound),
        }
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

fn hidden(name: &'static str, value: impl ToString) -> FormField {
    field(name, "", None, FieldKind::Hidden(value.to_string()))
}

/// One task with its details, checklist, comments, time and files, and the forms to add to them.
async fn task_page(ctx: &Ctx<'_>, id: &str) -> Result<Screen, ActionError> {
    let task: Uuid = id.parse().map_err(|_| ActionError::Invalid)?;
    let detail = task_detail(ctx, task).await?;
    let back = format!("task/{}", detail.id);
    let mut blocks = vec![
        Block::Section(Cell::Text(detail.title.clone())),
        Block::Table {
            head: vec![
                "projects-col-assignee",
                "projects-col-due",
                "projects-col-status",
            ],
            rows: vec![vec![
                Cell::Text(detail.assignee_name.clone()),
                Cell::Text(detail.due_on.clone()),
                Cell::Label(status_label(&detail.status)),
            ]],
            empty: "projects-tasks-empty",
        },
        Block::Link {
            label: "projects-task-edit",
            to: format!("task/{}/edit", detail.id),
        },
        Block::Link {
            label: "projects-tasks-title",
            to: "tasks".to_owned(),
        },
        Block::Heading("projects-checklist-title"),
    ];
    if detail.checklist.is_empty() {
        blocks.push(Block::Text("projects-checklist-empty"));
    }
    for item in &detail.checklist {
        blocks.push(Block::Section(Cell::Text(item.title.clone())));
        blocks.push(Block::Form {
            action: "checklist_complete",
            back: back.clone(),
            fields: vec![
                hidden("item", item.id),
                hidden("done", if item.done { "false" } else { "true" }),
            ],
            submit: if item.done {
                "projects-checklist-reopen"
            } else {
                "projects-checklist-tick"
            },
        });
    }
    blocks.push(Block::Form {
        action: "checklist_add",
        back: back.clone(),
        fields: vec![
            hidden("task", detail.id),
            field(
                "title",
                "projects-checklist-new",
                None,
                FieldKind::Text(String::new()),
            ),
        ],
        submit: "projects-checklist-add",
    });
    blocks.push(Block::Heading("projects-comments-title"));
    if detail.comments.is_empty() {
        blocks.push(Block::Text("projects-comments-empty"));
    }
    let rows = detail
        .comments
        .iter()
        .map(|c| {
            vec![
                Cell::Text(c.author.clone()),
                Cell::Text(c.on.clone()),
                Cell::Text(c.body.clone()),
            ]
        })
        .collect::<Vec<_>>();
    if !rows.is_empty() {
        blocks.push(Block::Table {
            head: vec![
                "projects-comment-by",
                "projects-comment-on",
                "projects-comment-body",
            ],
            rows,
            empty: "projects-comments-empty",
        });
    }
    blocks.push(Block::Form {
        action: "comment_add",
        back: back.clone(),
        fields: vec![
            hidden("task", detail.id),
            field(
                "body",
                "projects-comment-new",
                None,
                FieldKind::Area(String::new()),
            ),
        ],
        submit: "projects-comment-add",
    });
    blocks.push(Block::Heading("projects-time-title"));
    if detail.time.is_empty() {
        blocks.push(Block::Text("projects-time-empty"));
    } else {
        blocks.push(Block::Table {
            head: vec![
                "projects-time-by",
                "projects-time-on",
                "projects-time-minutes",
            ],
            rows: detail
                .time
                .iter()
                .map(|t| {
                    vec![
                        Cell::Text(t.person.clone()),
                        Cell::Text(t.worked_on.clone()),
                        Cell::Text(t.minutes.to_string()),
                    ]
                })
                .collect(),
            empty: "projects-time-empty",
        });
    }
    // Only the person a task is assigned to may log time on it (the action refuses anyone
    // else), so only they are offered the form.
    if backbone_core::actions::current_person(ctx).await? == detail.assignee {
        blocks.push(Block::Form {
            action: "time_log",
            back: back.clone(),
            fields: vec![
                hidden("task", detail.id),
                field(
                    "worked_on",
                    "projects-time-new-on",
                    None,
                    FieldKind::Date(detail.today.clone()),
                ),
                field(
                    "minutes",
                    "projects-time-new-minutes",
                    Some("projects-time-new-help"),
                    FieldKind::Text(String::new()),
                ),
            ],
            submit: "projects-time-add",
        });
    } else {
        blocks.push(Block::Text("projects-time-assignee-only"));
    }
    blocks.push(Block::Heading("projects-files-title"));
    blocks.push(Block::Files {
        field: "task",
        item: detail.id.to_string(),
        back,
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
    });
    Ok(Screen {
        title: "projects-task-title",
        blocks,
    })
}

/// `/app/projects/projects`: the projects the caller works on, with ways to add a task or
/// change one, and to start a new one.
async fn projects_page(ctx: &Ctx<'_>) -> Result<Screen, ActionError> {
    let mine = my_projects(ctx).await?;
    let mut blocks = vec![
        Block::Link {
            label: "projects-project-new",
            to: "project/new".to_owned(),
        },
        Block::Link {
            label: "projects-tasks-title",
            to: "tasks".to_owned(),
        },
    ];
    if mine.is_empty() {
        blocks.push(Block::Text("projects-projects-empty"));
    }
    for (id, name) in mine {
        blocks.push(Block::Section(Cell::Text(name)));
        blocks.push(Block::Link {
            label: "projects-task-new",
            to: format!("task/new/{id}"),
        });
        blocks.push(Block::Link {
            label: "projects-project-edit",
            to: format!("project/{id}"),
        });
    }
    Ok(Screen {
        title: "projects-projects-title",
        blocks,
    })
}

async fn project_form(ctx: &Ctx<'_>, rest: &str) -> Result<Screen, ActionError> {
    let current = if rest == "new" {
        None
    } else {
        Some(project_detail(ctx, rest.parse().map_err(|_| ActionError::Invalid)?).await?)
    };
    let people = company_people(ctx, current.as_ref().map(|p| p.id)).await?;
    let me = backbone_core::actions::current_person(ctx).await?;
    let owner = current.as_ref().map_or(me, |p| p.owner);
    let options = people
        .into_iter()
        .filter(|(id, _)| *id != owner)
        .map(|(id, name)| (id.to_string(), Cell::Text(name)))
        .collect();
    let mut fields = Vec::new();
    if let Some(project) = &current {
        fields.push(hidden("id", project.id));
    }
    fields.push(field(
        "name",
        "projects-project-name",
        None,
        FieldKind::Text(current.as_ref().map(|p| p.name.clone()).unwrap_or_default()),
    ));
    fields.push(field(
        "starts_on",
        "projects-project-starts",
        None,
        FieldKind::Date(
            current
                .as_ref()
                .and_then(|p| p.starts_on.clone())
                .unwrap_or_default(),
        ),
    ));
    fields.push(field(
        "ends_on",
        "projects-project-ends",
        Some("projects-project-ends-help"),
        FieldKind::Date(
            current
                .as_ref()
                .and_then(|p| p.ends_on.clone())
                .unwrap_or_default(),
        ),
    ));
    fields.push(field(
        "members",
        "projects-project-members",
        Some("projects-project-members-help"),
        FieldKind::Many {
            values: current
                .as_ref()
                .map(|p| p.members.iter().map(ToString::to_string).collect())
                .unwrap_or_default(),
            options,
        },
    ));
    Ok(Screen {
        title: "projects-projects-title",
        blocks: vec![
            Block::Link {
                label: "projects-projects-title",
                to: "projects".to_owned(),
            },
            Block::Form {
                action: "project_save",
                back: "projects".to_owned(),
                fields,
                submit: "projects-project-save",
            },
        ],
    })
}

/// `task/new/<project>` or `task/<id>/edit`.
async fn task_form(
    ctx: &Ctx<'_>,
    project: Option<Uuid>,
    task: Option<Uuid>,
) -> Result<Screen, ActionError> {
    let current = match task {
        Some(id) => Some(task_detail(ctx, id).await?),
        None => None,
    };
    let project = match (&current, project) {
        (Some(task), _) => task.project,
        (None, Some(project)) => project,
        (None, None) => return Err(ActionError::Invalid),
    };
    let people = project_people(ctx, project).await?;
    let mut fields = vec![hidden("project", project)];
    if let Some(task) = &current {
        fields.push(hidden("id", task.id));
    }
    fields.push(field(
        "title",
        "projects-task-name",
        None,
        FieldKind::Text(
            current
                .as_ref()
                .map(|t| t.title.clone())
                .unwrap_or_default(),
        ),
    ));
    fields.push(field(
        "assignee",
        "projects-task-assignee",
        None,
        FieldKind::Choice {
            value: current
                .as_ref()
                .map(|t| t.assignee.to_string())
                .unwrap_or_default(),
            options: people
                .into_iter()
                .map(|(id, name)| (id.to_string(), Cell::Text(name)))
                .collect(),
        },
    ));
    fields.push(field(
        "due_on",
        "projects-task-due",
        None,
        FieldKind::Date(
            current
                .as_ref()
                .map(|t| t.due_on.clone())
                .unwrap_or_default(),
        ),
    ));
    let back = current
        .as_ref()
        .map_or_else(|| "projects".to_owned(), |t| format!("task/{}", t.id));
    Ok(Screen {
        title: "projects-task-title",
        blocks: vec![
            Block::Link {
                label: "projects-tasks-title",
                to: "tasks".to_owned(),
            },
            Block::Form {
                action: "task_save",
                back,
                fields,
                submit: "projects-task-save",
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
            // `Held` tells the web layer to say the file did not pass the safety check.
            Promotion::Infected => Err(ActionError::Held),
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
            "projects" => projects_page(ctx).await,
            other => match (
                other.strip_prefix("calendar/"),
                other.strip_prefix("tasks/"),
                other.strip_prefix("task/"),
                other.strip_prefix("project/"),
            ) {
                (Some(value), _, _, _) => month(ctx, value).await,
                (None, Some(rest), _, _) => tasks(ctx, rest).await,
                (None, None, Some(rest), _) => {
                    if let Some(project) = rest.strip_prefix("new/") {
                        let project = project.parse().map_err(|_| ActionError::Invalid)?;
                        task_form(ctx, Some(project), None).await
                    } else if let Some(id) = rest.strip_suffix("/edit") {
                        let id = id.parse().map_err(|_| ActionError::Invalid)?;
                        task_form(ctx, None, Some(id)).await
                    } else {
                        task_page(ctx, rest).await
                    }
                }
                (None, None, None, Some(rest)) => project_form(ctx, rest).await,
                (None, None, None, None) => Err(ActionError::NotFound),
            },
        }
    })
}

#[cfg(test)]
mod tests;
