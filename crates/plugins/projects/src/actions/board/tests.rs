use super::*;
use crate::actions::tasks::{TaskInput, TaskSave};
use crate::actions::{ProjectInput, Save};
use crate::testing::*;
use backbone_core::actions::run;
use sqlx::PgPool;

async fn task(pool: &PgPool) -> Uuid {
    let project = run::<Save>(
        &ctx(pool, &OWNER_HASH),
        ProjectInput {
            id: None,
            name: "Spring launch".into(),
            starts_on: None,
            ends_on: None,
            members: vec![MATE],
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
            assignee: MATE,
            due_on: "2027-01-15".into(),
        },
    )
    .await
    .unwrap()
}

async fn status(pool: &PgPool, task: Uuid) -> String {
    sqlx::query_scalar("SELECT status FROM projects_task WHERE id=$1")
        .bind(task)
        .fetch_one(pool)
        .await
        .unwrap()
}

async fn counts(pool: &PgPool) -> (i64, i64) {
    sqlx::query_as("SELECT (SELECT count(*) FROM event),(SELECT count(*) FROM audit_entry)")
        .fetch_one(pool)
        .await
        .unwrap()
}

fn mv(task: Uuid, to: Column) -> MoveInput {
    MoveInput { task, to }
}

#[sqlx::test(migrations = "../../../migrations/core")]
async fn a_member_moves_a_card_across_the_board_and_gets_the_new_column_back(pool: PgPool) {
    fixture(&pool, "team").await;
    let t = task(&pool).await;
    let c = ctx(&pool, &MATE_HASH);
    assert_eq!(status(&pool, t).await, "todo");
    let before = counts(&pool).await;
    assert_eq!(
        run::<Move>(&c, mv(t, Column::Doing)).await,
        Ok(Column::Doing)
    );
    assert_eq!(status(&pool, t).await, "doing");
    assert_eq!(counts(&pool).await, (before.0 + 1, before.1 + 1));
    let last: (String, Uuid) =
        sqlx::query_as("SELECT kind,subject FROM event ORDER BY created_at DESC, id DESC LIMIT 1")
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(last, ("task.moved".to_owned(), t));
    assert_eq!(run::<Move>(&c, mv(t, Column::Done)).await, Ok(Column::Done));
    assert_eq!(run::<Move>(&c, mv(t, Column::Todo)).await, Ok(Column::Todo));
    assert_eq!(status(&pool, t).await, "todo");
}

#[sqlx::test(migrations = "../../../migrations/core")]
async fn dropping_a_card_where_it_already_is_publishes_nothing_but_is_still_audited(pool: PgPool) {
    fixture(&pool, "team").await;
    let t = task(&pool).await;
    let before = counts(&pool).await;
    assert_eq!(
        run::<Move>(&ctx(&pool, &MATE_HASH), mv(t, Column::Todo)).await,
        Ok(Column::Todo)
    );
    assert_eq!(counts(&pool).await, (before.0, before.1 + 1));
}

#[sqlx::test(migrations = "../../../migrations/core")]
async fn a_stranger_cannot_move_a_card_and_nothing_changes(pool: PgPool) {
    fixture(&pool, "team").await;
    let t = task(&pool).await;
    sqlx::query(
        "INSERT INTO person_grant (id,created_by,person_id,capability,scope)
         VALUES (gen_random_uuid(),$1,$1,'projects.edit','own')",
    )
    .bind(OUTSIDER)
    .execute(&pool)
    .await
    .unwrap();
    let before = counts(&pool).await;
    assert_eq!(
        run::<Move>(&ctx(&pool, &OUTSIDER_HASH), mv(t, Column::Done)).await,
        Err(ActionError::Denied)
    );
    assert_eq!(status(&pool, t).await, "todo");
    assert_eq!(counts(&pool).await, before);
}

#[sqlx::test(migrations = "../../../migrations/core")]
async fn unknown_cards_unknown_columns_and_a_switched_off_plugin_are_refused(pool: PgPool) {
    fixture(&pool, "all").await;
    let t = task(&pool).await;
    let c = ctx(&pool, &OWNER_HASH);
    let before = counts(&pool).await;
    assert_eq!(
        run::<Move>(&c, mv(Uuid::from_u128(0x33), Column::Done)).await,
        Err(ActionError::NotFound)
    );
    // A column the board does not have cannot even be expressed.
    assert!(
        serde_json::from_str::<MoveInput>(&format!(r#"{{"task":"{t}","to":"archived"}}"#)).is_err()
    );
    sqlx::query("UPDATE plugin_state SET enabled=false WHERE plugin='projects'")
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(
        run::<Move>(&c, mv(t, Column::Done)).await,
        Err(ActionError::PluginDisabled)
    );
    assert_eq!(status(&pool, t).await, "todo");
    assert_eq!(counts(&pool).await, before);
}

#[sqlx::test(migrations = "../../../migrations/core")]
async fn scope_all_never_moves_a_card_of_another_company(pool: PgPool) {
    fixture(&pool, "all").await;
    foreign_company(&pool).await;
    sqlx::query(
        "INSERT INTO projects_task (id,created_by,project_id,assignee_id,title,due_on)
         VALUES ('00000000-0000-0000-0000-0000000000f1',$1,$2,$1,'Theirs','2027-01-15')",
    )
    .bind(FOREIGN)
    .bind(FOREIGN_PROJECT)
    .execute(&pool)
    .await
    .unwrap();
    let card = Uuid::from_u128(0xf1);
    let before = counts(&pool).await;
    assert_eq!(
        run::<Move>(&ctx(&pool, &OWNER_HASH), mv(card, Column::Done)).await,
        Err(ActionError::NotFound)
    );
    assert_eq!(status(&pool, card).await, "todo");
    assert_eq!(counts(&pool).await, before);
}
