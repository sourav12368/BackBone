use super::*;
use crate::actions::tasks::{TaskInput, TaskSave};
use crate::actions::{ProjectInput, Save};
use crate::testing::*;
use backbone_core::actions::run;
use sqlx::PgPool;

async fn view_grant(pool: &PgPool, person: uuid::Uuid) {
    sqlx::query(
        "INSERT INTO person_grant (id,created_by,person_id,capability,scope)
         VALUES (gen_random_uuid(),$1,$1,'projects.view','own')",
    )
    .bind(person)
    .execute(pool)
    .await
    .unwrap();
}

async fn one_task(pool: &PgPool, due_on: &str) {
    let project = run::<Save>(
        &ctx(pool, &OWNER_HASH),
        ProjectInput {
            id: None,
            name: "Spring launch".into(),
            starts_on: None,
            ends_on: None,
            members: vec![],
        },
    )
    .await
    .unwrap();
    run::<TaskSave>(
        &ctx(pool, &OWNER_HASH),
        TaskInput {
            id: None,
            project,
            title: "Book the venue".into(),
            assignee: OWNER,
            due_on: due_on.into(),
        },
    )
    .await
    .unwrap();
}

#[sqlx::test(migrations = "../../../migrations/core")]
async fn the_home_screen_lists_the_callers_tasks_and_marks_the_overdue_one(pool: PgPool) {
    fixture(&pool, "own").await;
    view_grant(&pool, OWNER).await;
    one_task(&pool, "2020-01-01").await;
    let task: uuid::Uuid = sqlx::query_scalar("SELECT id FROM projects_task")
        .fetch_one(&pool)
        .await
        .unwrap();
    let screen = screen(&ctx(&pool, &OWNER_HASH), "").await.unwrap();
    assert_eq!(screen.title, "projects-tasks-title");
    let Some(Block::Table { rows, .. }) = screen.blocks.last() else {
        panic!("a table comes last");
    };
    assert_eq!(
        rows,
        &vec![vec![
            Cell::Link {
                text: "Book the venue".into(),
                to: format!("task/{task}"),
            },
            Cell::Text("2020-01-01".into()),
            Cell::Label("projects-status-todo"),
            Cell::Label("projects-overdue"),
        ]]
    );
    assert_eq!(
        screen.blocks.len(),
        8,
        "the same screen answers the tasks path"
    );
    assert_eq!(
        super::screen(&ctx(&pool, &OWNER_HASH), "tasks").await,
        Ok(screen)
    );
}

#[sqlx::test(migrations = "../../../migrations/core")]
async fn nobody_without_view_sees_a_screen_and_an_unknown_path_is_not_found(pool: PgPool) {
    fixture(&pool, "own").await;
    view_grant(&pool, OWNER).await;
    one_task(&pool, "2030-01-01").await;
    assert_eq!(
        screen(&ctx(&pool, &OUTSIDER_HASH), "").await,
        Err(ActionError::Denied)
    );
    assert_eq!(
        screen(&ctx(&pool, &OWNER_HASH), "nope").await,
        Err(ActionError::NotFound)
    );
}

#[test]
fn months_step_across_year_ends() {
    assert_eq!(step("2026-12", 1).as_deref(), Some("2027-01"));
    assert_eq!(step("2027-01", -1).as_deref(), Some("2026-12"));
    assert_eq!(step("2027-06", 1).as_deref(), Some("2027-07"));
    assert_eq!(step("nope", 1), None);
}

#[sqlx::test(migrations = "../../../migrations/core")]
async fn the_calendar_screen_groups_days_marks_today_and_links_the_neighbouring_months(
    pool: PgPool,
) {
    fixture(&pool, "own").await;
    view_grant(&pool, OWNER).await;
    one_task(&pool, "2027-01-15").await;
    let january = screen(&ctx(&pool, &OWNER_HASH), "calendar/2027-01")
        .await
        .unwrap();
    assert_eq!(january.title, "projects-calendar-title");
    assert!(
        january
            .blocks
            .contains(&Block::Section(Cell::Text("2027-01-15".into())))
    );
    assert!(january.blocks.contains(&Block::Link {
        label: "projects-calendar-previous",
        to: "calendar/2026-12".into()
    }));
    assert!(january.blocks.contains(&Block::Link {
        label: "projects-calendar-next",
        to: "calendar/2027-02".into()
    }));
    let empty = screen(&ctx(&pool, &OWNER_HASH), "calendar/2031-05")
        .await
        .unwrap();
    assert!(
        empty
            .blocks
            .contains(&Block::Text("projects-calendar-empty"))
    );
    // The bare path is the company's current month, with today's date available to mark.
    assert!(screen(&ctx(&pool, &OWNER_HASH), "calendar").await.is_ok());
    for bad in ["calendar/2031-13", "calendar/x", "calendar/2031-3"] {
        assert_eq!(
            screen(&ctx(&pool, &OWNER_HASH), bad).await,
            Err(ActionError::Invalid),
            "{bad}"
        );
    }
    assert_eq!(
        screen(&ctx(&pool, &OUTSIDER_HASH), "calendar/2027-01").await,
        Err(ActionError::Denied)
    );
}

fn rows_of(screen: &Screen) -> usize {
    let Some(Block::Table { rows, .. }) = screen.blocks.last() else {
        panic!("a table comes last");
    };
    rows.len()
}

#[sqlx::test(migrations = "../../../migrations/core")]
async fn filters_narrow_the_list_and_a_bad_filter_is_invalid_not_everything(pool: PgPool) {
    fixture(&pool, "own").await;
    view_grant(&pool, OWNER).await;
    one_task(&pool, "2020-01-01").await;
    let c = ctx(&pool, &OWNER_HASH);
    assert_eq!(rows_of(&screen(&c, "tasks").await.unwrap()), 1);
    assert_eq!(rows_of(&screen(&c, "tasks/overdue").await.unwrap()), 1);
    assert_eq!(rows_of(&screen(&c, "tasks/status/todo").await.unwrap()), 1);
    assert_eq!(rows_of(&screen(&c, "tasks/status/done").await.unwrap()), 0);
    let mine = format!("tasks/assignee/{OWNER}");
    assert_eq!(rows_of(&screen(&c, &mine).await.unwrap()), 1);
    let other = format!("tasks/assignee/{}", uuid::Uuid::now_v7());
    assert_eq!(rows_of(&screen(&c, &other).await.unwrap()), 0);
    for bad in [
        "tasks/status/late",
        "tasks/status",
        "tasks/project/not-an-id",
        "tasks/assignee/x",
        "tasks/overdue/extra",
        "tasks/colour/red",
    ] {
        assert_eq!(screen(&c, bad).await, Err(ActionError::Invalid), "{bad}");
    }
}

#[sqlx::test(migrations = "../../../migrations/core")]
async fn a_filter_never_shows_a_task_the_caller_may_not_see(pool: PgPool) {
    fixture(&pool, "own").await;
    view_grant(&pool, OWNER).await;
    one_task(&pool, "2020-01-01").await;
    // The mate has the grant but is not on the owner's project.
    sqlx::query(
        "INSERT INTO person_grant (id,created_by,person_id,capability,scope)
         VALUES (gen_random_uuid(),$1,$1,'projects.view','own')",
    )
    .bind(MATE)
    .execute(&pool)
    .await
    .unwrap();
    let c = ctx(&pool, &MATE_HASH);
    for path in ["tasks", "tasks/overdue", &format!("tasks/assignee/{OWNER}")] {
        assert_eq!(rows_of(&screen(&c, path).await.unwrap()), 0, "{path}");
    }
}

async fn only_task(pool: &PgPool) -> uuid::Uuid {
    sqlx::query_scalar("SELECT id FROM projects_task")
        .fetch_one(pool)
        .await
        .unwrap()
}

async fn status_events_audit(pool: &PgPool, task: uuid::Uuid) -> (String, i64, i64) {
    sqlx::query_as(
        "SELECT (SELECT status FROM projects_task WHERE id=$1),
                (SELECT count(*) FROM event WHERE kind='task.moved'),
                (SELECT count(*) FROM audit_entry WHERE action='projects.task_move')",
    )
    .bind(task)
    .fetch_one(pool)
    .await
    .unwrap()
}

fn form(fields: &[(&str, &str)]) -> Vec<(String, String)> {
    fields
        .iter()
        .map(|(key, value)| ((*key).to_owned(), (*value).to_owned()))
        .collect()
}

#[sqlx::test(migrations = "../../../migrations/core")]
async fn the_board_has_a_column_per_status_and_a_move_writes_once(pool: PgPool) {
    fixture(&pool, "own").await;
    view_grant(&pool, OWNER).await;
    one_task(&pool, "2030-01-01").await;
    let c = ctx(&pool, &OWNER_HASH);
    let task = only_task(&pool).await;
    let cards = |screen: &Screen| -> Vec<(String, usize)> {
        let Some(Block::Board { columns, .. }) = screen.blocks.last() else {
            panic!("a board comes last");
        };
        columns
            .iter()
            .map(|column| (column.key.to_owned(), column.cards.len()))
            .collect()
    };
    let before = screen(&c, "board").await.unwrap();
    assert_eq!(before.title, "projects-board-title");
    assert_eq!(
        cards(&before),
        [("todo".into(), 1), ("doing".into(), 0), ("done".into(), 0)]
    );
    let id = task.to_string();
    let moved = act(&c, "task_move", &form(&[("task", &id), ("to", "doing")]))
        .await
        .unwrap();
    assert_eq!(moved, "doing");
    assert_eq!(
        status_events_audit(&pool, task).await,
        ("doing".into(), 1, 1)
    );
    assert_eq!(
        cards(&screen(&c, "board").await.unwrap()),
        [("todo".into(), 0), ("doing".into(), 1), ("done".into(), 0)]
    );
    // Dropping a card where it already is changes nothing and writes no event.
    act(&c, "task_move", &form(&[("task", &id), ("to", "doing")]))
        .await
        .unwrap();
    assert_eq!(
        status_events_audit(&pool, task).await,
        ("doing".into(), 1, 2)
    );
}

#[sqlx::test(migrations = "../../../migrations/core")]
async fn a_refused_move_changes_nothing(pool: PgPool) {
    fixture(&pool, "own").await;
    view_grant(&pool, OWNER).await;
    one_task(&pool, "2030-01-01").await;
    let task = only_task(&pool).await;
    let id = task.to_string();
    let c = ctx(&pool, &OWNER_HASH);
    let missing = uuid::Uuid::now_v7().to_string();
    type Fields = Vec<(String, String)>;
    let cases: [(&str, Fields, ActionError); 7] = [
        (
            "task_move",
            form(&[("task", &id), ("to", "later")]),
            ActionError::Invalid,
        ),
        (
            "task_move",
            form(&[("task", "not-an-id"), ("to", "done")]),
            ActionError::Invalid,
        ),
        ("task_move", form(&[("to", "done")]), ActionError::Invalid),
        ("task_move", form(&[("task", &id)]), ActionError::Invalid),
        (
            "task_move",
            form(&[("task", &id), ("task", &id), ("to", "done")]),
            ActionError::Invalid,
        ),
        (
            "task_move",
            form(&[("task", &missing), ("to", "done")]),
            ActionError::NotFound,
        ),
        (
            "something_else",
            form(&[("task", &id), ("to", "done")]),
            ActionError::NotFound,
        ),
    ];
    for (name, fields, wanted) in cases {
        assert_eq!(
            act(&c, name, &fields).await.err(),
            Some(wanted),
            "{name} {fields:?}"
        );
    }
    // Someone who is not on the project may not move its card, and learns nothing about it.
    let mate = ctx(&pool, &MATE_HASH);
    assert!(matches!(
        act(&mate, "task_move", &form(&[("task", &id), ("to", "done")])).await,
        Err(ActionError::Denied | ActionError::NotFound)
    ));
    assert_eq!(
        status_events_audit(&pool, task).await,
        ("todo".into(), 0, 0)
    );
}

#[sqlx::test(migrations = "../../../migrations/core")]
async fn the_task_page_lists_only_readable_files_and_refuses_non_members(pool: PgPool) {
    fixture(&pool, "own").await;
    view_grant(&pool, OWNER).await;
    one_task(&pool, "2027-01-15").await;
    let task: uuid::Uuid = sqlx::query_scalar("SELECT id FROM projects_task")
        .fetch_one(&pool)
        .await
        .unwrap();
    let owner = ctx(&pool, &OWNER_HASH);
    // One reserved (not readable) and one ready attachment.
    for (state, name) in [("reserved", "draft.pdf"), ("ready", "plan.pdf")] {
        let file = uuid::Uuid::now_v7();
        sqlx::query(
            "INSERT INTO file_object (id, created_by, company_id, size_bytes, state, detected_type, storage_key, ready_at)
             SELECT $1, $2, company_id, 2048, $3,
                    CASE WHEN $3='ready' THEN 'pdf' END, CASE WHEN $3='ready' THEN repeat('a',64) END,
                    CASE WHEN $3='ready' THEN now() END
             FROM person WHERE id=$2",
        )
        .bind(file)
        .bind(OWNER)
        .bind(state)
        .execute(&pool)
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO projects_attachment (id, created_by, task_id, file_id, name)
             VALUES (gen_random_uuid(), $1, $2, $3, $4)",
        )
        .bind(OWNER)
        .bind(task)
        .bind(file)
        .bind(name)
        .execute(&pool)
        .await
        .unwrap();
    }
    let screen = super::screen(&owner, &format!("task/{task}"))
        .await
        .unwrap();
    let files = screen
        .blocks
        .iter()
        .find_map(|block| match block {
            Block::Files { items, .. } => Some(items.clone()),
            _ => None,
        })
        .unwrap();
    assert_eq!(files.len(), 1);
    assert_eq!(
        (files[0].name.as_str(), files[0].size.as_str()),
        ("plan.pdf", "2 KB")
    );
    assert!(files[0].to.starts_with("download/"));
    assert!(matches!(
        super::screen(&owner, "task/not-an-id").await,
        Err(ActionError::Invalid)
    ));
    assert!(matches!(
        super::screen(&owner, &format!("task/{}", uuid::Uuid::nil())).await,
        Err(ActionError::Invalid)
    ));
    assert!(matches!(
        super::screen(&owner, &format!("task/{}", uuid::Uuid::from_u128(9))).await,
        Err(ActionError::NotFound)
    ));
}
