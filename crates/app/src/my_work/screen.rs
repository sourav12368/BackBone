//! The My Work screens (decisions 0031 and 0039): your own tasks grouped by when they are
//! due, and a manager's view of their team's. The groups come from the task projection;
//! titles and names are read live, for only the people and tasks the caller may already see.
use super::{
    PersonalTaskGroups, PersonalTaskQuery, TaskReference, TeamTaskGroups, TeamTaskQuery,
    personal_task_groups, team_task_groups,
};
use backbone_core::actions::{ActionError, Ctx};
use backbone_core::screens::{Block, Cell, Screen, ScreenFuture};
use backbone_plugin_projects::queries::{TaskFilter, list_tasks};
use std::collections::HashMap;
use uuid::Uuid;

const LEAD_WINDOW_DAYS: i32 = 7;

const GROUPS: [&str; 4] = [
    "my-work-overdue",
    "my-work-today",
    "my-work-this-week",
    "my-work-this-month",
];

/// Titles of the given tasks, for those the caller can see. An id that is not visible is
/// simply missing, and the row shows no title.
async fn titles(
    ctx: &Ctx<'_>,
    tasks: &[&TaskReference],
) -> Result<HashMap<Uuid, String>, ActionError> {
    if tasks.is_empty() {
        return Ok(HashMap::new());
    }
    let rows = list_tasks(
        ctx,
        TaskFilter {
            ids: Some(tasks.iter().map(|t| t.id).collect()),
            ..TaskFilter::default()
        },
    )
    .await?;
    Ok(rows.into_iter().map(|r| (r.id, r.title)).collect())
}

pub(super) async fn names(
    ctx: &Ctx<'_>,
    people: Vec<Uuid>,
) -> Result<HashMap<Uuid, String>, ActionError> {
    if people.is_empty() {
        return Ok(HashMap::new());
    }
    // A manager's grant or team membership may have changed since grouping.
    let mut tx = ctx.pool.begin().await?;
    let access = backbone_core::actions::authorize_read(
        ctx,
        backbone_plugin_my_work::ID,
        "my_work.team",
        &mut tx,
    )
    .await?;
    let people = access.managed_staff(&people, &mut tx).await?;
    let rows = sqlx::query!(
        "SELECT id, name FROM person
         WHERE id = ANY($1) AND status = 'active' AND anonymized_at IS NULL",
        &people
    )
    .fetch_all(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(rows.into_iter().map(|r| (r.id, r.name)).collect())
}

fn table(
    head: Vec<&'static str>,
    tasks: &[TaskReference],
    titles: &HashMap<Uuid, String>,
    names: Option<&HashMap<Uuid, String>>,
) -> Block {
    let rows = tasks
        .iter()
        .map(|task| {
            let title = titles.get(&task.id).cloned().unwrap_or_default();
            let mut row = vec![if title.is_empty() {
                Cell::Text(title)
            } else {
                Cell::LinkTo {
                    text: title,
                    plugin: "projects",
                    to: format!("task/{}", task.id),
                }
            }];
            if let Some(names) = names {
                row.push(Cell::Text(
                    names.get(&task.assignee).cloned().unwrap_or_default(),
                ));
            }
            row.push(Cell::Text(task.due_on.clone()));
            row
        })
        .collect();
    Block::Table {
        head,
        rows,
        empty: "my-work-empty",
    }
}

fn blocks(
    groups: [&[TaskReference]; 4],
    titles: &HashMap<Uuid, String>,
    names: Option<&HashMap<Uuid, String>>,
) -> Vec<Block> {
    let head = if names.is_some() {
        vec!["my-work-col-task", "my-work-col-person", "my-work-col-due"]
    } else {
        vec!["my-work-col-task", "my-work-col-due"]
    };
    let mut out = Vec::new();
    for (label, tasks) in GROUPS.iter().zip(groups) {
        out.push(Block::Heading(label));
        out.push(table(head.clone(), tasks, titles, names));
    }
    out
}

/// Lead follow-ups due in the next week that the caller owns. The section is left out for
/// someone who cannot see Leads or when Leads is switched off; any other failure is real.
async fn lead_follow_ups(ctx: &Ctx<'_>) -> Result<Vec<Block>, ActionError> {
    let rows = match backbone_plugin_leads::followups::due(ctx, LEAD_WINDOW_DAYS).await {
        Ok(rows) => rows,
        Err(ActionError::Denied | ActionError::PluginDisabled) => return Ok(Vec::new()),
        Err(e) => return Err(e),
    };
    Ok(vec![
        Block::Heading("my-work-leads"),
        Block::Table {
            head: vec!["my-work-col-lead", "my-work-col-due"],
            rows: rows
                .into_iter()
                .map(|r| {
                    vec![
                        Cell::LinkTo {
                            text: r.name,
                            plugin: "leads",
                            to: format!("lead/{}", r.lead),
                        },
                        Cell::Text(r.due_on),
                    ]
                })
                .collect(),
            empty: "my-work-empty",
        },
    ])
}

/// Candidate pages are walked from the start because the cursors are opaque: page `n` costs
/// `n + 1` bounded queries, so `n` is capped.
const MAX_PAGE: usize = 50;

/// Which page of the candidate list a path asks for: `` is the first, `page/<n>` the later ones
/// (`n` from 1). Anything else, such as `page/0`, `page/01` or a huge number, is invalid so a
/// mistyped address never silently shows page one.
fn page_number(rest: &str) -> Result<usize, ActionError> {
    if rest.is_empty() {
        return Ok(0);
    }
    let digits = rest.strip_prefix("page/").ok_or(ActionError::NotFound)?;
    let number: usize = digits.parse().map_err(|_| ActionError::Invalid)?;
    if number == 0 || number > MAX_PAGE || number.to_string() != digits {
        return Err(ActionError::Invalid);
    }
    Ok(number)
}

/// The links under the groups: the previous page, if there is one, and the next, if there is
/// more. `base` is the screen's own path (`` or `team`).
fn pager(base: &str, page: usize, more: bool) -> Vec<Block> {
    let at = |n: usize| match (base.is_empty(), n) {
        (true, 0) => String::new(),
        (false, 0) => base.to_owned(),
        (true, n) => format!("page/{n}"),
        (false, n) => format!("{base}/page/{n}"),
    };
    let mut out = Vec::new();
    if page > 0 {
        out.push(Block::Link {
            label: "my-work-previous",
            to: at(page - 1),
        });
    }
    if more {
        out.push(Block::Link {
            label: "my-work-next",
            to: at(page + 1),
        });
    }
    out
}

async fn personal_page(
    ctx: &Ctx<'_>,
    page_index: usize,
    limit: Option<usize>,
) -> Result<(PersonalTaskGroups, bool), ActionError> {
    let mut query = PersonalTaskQuery {
        limit,
        ..PersonalTaskQuery::default()
    };
    let mut page = personal_task_groups(ctx, query).await?;
    for _ in 0..page_index {
        // Asking past the last page is a miss, not an empty page.
        let Some(after) = page.next_after else {
            return Err(ActionError::NotFound);
        };
        query.after = Some(after);
        page = personal_task_groups(ctx, query).await?;
    }
    Ok((page.groups, page.next_after.is_some()))
}

pub async fn personal(
    ctx: &Ctx<'_>,
    page_index: usize,
    limit: Option<usize>,
) -> Result<Screen, ActionError> {
    // Tasks live in Projects. Without it (switched off, or not granted) there are none to
    // list, and the rest of the page still works.
    let (g, more) = match personal_page(ctx, page_index, limit).await {
        Err(ActionError::Denied | ActionError::PluginDisabled) if page_index == 0 => {
            Default::default()
        }
        page => page?,
    };
    let all: Vec<&TaskReference> = [&g.overdue, &g.today, &g.this_week, &g.this_month]
        .into_iter()
        .flatten()
        .collect();
    let titles = titles(ctx, &all).await?;
    let mut out = vec![
        Block::Text("my-work-intro"),
        Block::Link {
            label: "my-work-team-title",
            to: "team".to_owned(),
        },
        Block::Link {
            label: "my-work-duties-title",
            to: "duties".to_owned(),
        },
    ];
    out.extend(blocks(
        [&g.overdue, &g.today, &g.this_week, &g.this_month],
        &titles,
        None,
    ));
    out.extend(pager("", page_index, more));
    out.extend(lead_follow_ups(ctx).await?);
    Ok(Screen {
        title: "my-work-title",
        blocks: out,
    })
}

async fn team_page(
    ctx: &Ctx<'_>,
    page_index: usize,
    limit: Option<usize>,
) -> Result<(TeamTaskGroups, bool), ActionError> {
    let mut query = TeamTaskQuery {
        limit,
        ..TeamTaskQuery::default()
    };
    let mut page = team_task_groups(ctx, query).await?;
    for _ in 0..page_index {
        let Some(after) = page.next_after else {
            return Err(ActionError::NotFound);
        };
        query.after = Some(after);
        page = team_task_groups(ctx, query).await?;
    }
    Ok((page.groups, page.next_after.is_some()))
}

pub async fn team(
    ctx: &Ctx<'_>,
    page_index: usize,
    limit: Option<usize>,
) -> Result<Screen, ActionError> {
    // No Projects, no tasks. `Denied` stays a refusal: it can mean no right to see a team.
    let (g, more) = match team_page(ctx, page_index, limit).await {
        Err(ActionError::PluginDisabled) if page_index == 0 => Default::default(),
        page => page?,
    };
    let all: Vec<&TaskReference> = [&g.overdue, &g.today, &g.this_week, &g.this_month]
        .into_iter()
        .flatten()
        .collect();
    let titles = titles(ctx, &all).await?;
    let names = names(ctx, all.iter().map(|t| t.assignee).collect()).await?;
    let mut out = vec![
        Block::Text("my-work-team-intro"),
        Block::Link {
            label: "my-work-title",
            to: String::new(),
        },
    ];
    out.extend(blocks(
        [&g.overdue, &g.today, &g.this_week, &g.this_month],
        &titles,
        Some(&names),
    ));
    out.extend(pager("team", page_index, more));
    Ok(Screen {
        title: "my-work-team-title",
        blocks: out,
    })
}

/// `/app/my_work`, `/app/my_work/page/<n>`, `/app/my_work/team`, `/app/my_work/team/page/<n>`
/// and `/app/my_work/duties` with its `new` and `<id>` pages.
pub fn screen<'a>(ctx: &'a Ctx<'a>, path: &'a str) -> ScreenFuture<'a> {
    Box::pin(async move {
        if path == "duties" {
            return super::duties::screen(ctx, "").await;
        }
        if let Some(rest) = path.strip_prefix("duties/") {
            return super::duties::screen(ctx, rest).await;
        }
        if path == "team" {
            return team(ctx, 0, None).await;
        }
        if let Some(rest) = path.strip_prefix("team/") {
            return team(ctx, page_number(rest)?, None).await;
        }
        personal(ctx, page_number(path)?, None).await
    })
}
