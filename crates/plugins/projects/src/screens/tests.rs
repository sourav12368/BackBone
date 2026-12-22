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
    let screen = screen(&ctx(&pool, &OWNER_HASH), "").await.unwrap();
    assert_eq!(screen.title, "projects-tasks-title");
    let Some(Block::Table { rows, .. }) = screen.blocks.last() else {
        panic!("a table comes last");
    };
    assert_eq!(
        rows,
        &vec![vec![
            Cell::Text("Book the venue".into()),
            Cell::Text("2020-01-01".into()),
            Cell::Label("projects-status-todo"),
            Cell::Label("projects-overdue"),
        ]]
    );
    assert_eq!(
        screen.blocks.len(),
        7,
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
