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
        2,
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
