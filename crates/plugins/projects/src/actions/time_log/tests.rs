use super::*;
use crate::actions::tasks::{TaskInput, TaskSave};
use crate::actions::{ProjectInput, Save};
use crate::testing::*;
use backbone_core::actions::run;
use sqlx::PgPool;

/// A task for MATE on OWNER's project. Everyone also gets `projects.view` to log time.
async fn task(pool: &PgPool) -> Uuid {
    sqlx::query(
        "INSERT INTO person_grant (id,created_by,person_id,capability,scope)
         SELECT gen_random_uuid(),id,id,'projects.view','own' FROM person",
    )
    .execute(pool)
    .await
    .unwrap();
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

async fn counts(pool: &PgPool) -> (i64, i64, i64) {
    sqlx::query_as(
        "SELECT (SELECT count(*) FROM projects_time_log),(SELECT count(*) FROM event),
         (SELECT count(*) FROM audit_entry)",
    )
    .fetch_one(pool)
    .await
    .unwrap()
}

async fn today(pool: &PgPool) -> String {
    sqlx::query_scalar("SELECT current_date::text")
        .fetch_one(pool)
        .await
        .unwrap()
}

async fn days_ago(pool: &PgPool, days: i32) -> String {
    sqlx::query_scalar("SELECT (current_date - $1::int)::text")
        .bind(days)
        .fetch_one(pool)
        .await
        .unwrap()
}

fn log(task: Uuid, worked_on: &str, minutes: u32) -> LogInput {
    LogInput {
        task,
        worked_on: worked_on.into(),
        minutes,
    }
}

#[sqlx::test(migrations = "../../../migrations/core")]
async fn the_assignee_logs_time_with_one_event_and_one_audit_entry(pool: PgPool) {
    fixture(&pool, "team").await;
    let t = task(&pool).await;
    let day = today(&pool).await;
    let before = counts(&pool).await;
    let id = run::<Log>(&ctx(&pool, &MATE_HASH), log(t, &day, 90))
        .await
        .unwrap();
    let row: (Uuid, Uuid, String, i32) = sqlx::query_as(
        "SELECT task_id,person_id,worked_on::text,minutes FROM projects_time_log WHERE id=$1",
    )
    .bind(id)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(row, (t, MATE, day, 90));
    assert_eq!(
        counts(&pool).await,
        (before.0 + 1, before.1 + 1, before.2 + 1)
    );
    let last: (String, Uuid) =
        sqlx::query_as("SELECT kind,subject FROM event ORDER BY created_at DESC, id DESC LIMIT 1")
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(last, ("time.logged".to_owned(), id));
}

#[sqlx::test(migrations = "../../../migrations/core")]
async fn only_the_assignee_may_log_even_the_project_owner(pool: PgPool) {
    fixture(&pool, "all").await;
    let t = task(&pool).await;
    let day = today(&pool).await;
    let before = counts(&pool).await;
    for hash in [&OWNER_HASH, &OUTSIDER_HASH] {
        assert_eq!(
            run::<Log>(&ctx(&pool, hash), log(t, &day, 30)).await,
            Err(ActionError::Denied)
        );
    }
    assert_eq!(counts(&pool).await, before);
    run::<Log>(&ctx(&pool, &MATE_HASH), log(t, &day, 30))
        .await
        .unwrap();
}

#[sqlx::test(migrations = "../../../migrations/core")]
async fn a_day_cannot_hold_more_than_twenty_four_hours(pool: PgPool) {
    fixture(&pool, "team").await;
    let t = task(&pool).await;
    let c = ctx(&pool, &MATE_HASH);
    let (day, next) = (days_ago(&pool, 2).await, days_ago(&pool, 1).await);
    run::<Log>(&c, log(t, &day, 1400)).await.unwrap();
    let before = counts(&pool).await;
    assert_eq!(
        run::<Log>(&c, log(t, &day, 41)).await,
        Err(ActionError::Conflict)
    );
    assert_eq!(counts(&pool).await, before);
    run::<Log>(&c, log(t, &day, 40)).await.unwrap();
    run::<Log>(&c, log(t, &next, 1440)).await.unwrap();
}

#[sqlx::test(migrations = "../../../migrations/core")]
async fn bad_minutes_dates_future_days_unknown_tasks_and_plugin_off_are_refused(pool: PgPool) {
    fixture(&pool, "team").await;
    let t = task(&pool).await;
    let c = ctx(&pool, &MATE_HASH);
    let before = counts(&pool).await;
    for (day, minutes) in [
        ("2020-01-04", 0),
        ("2020-01-04", 1441),
        ("2020-02-30", 10),
        ("soon", 10),
    ] {
        assert_eq!(
            run::<Log>(&c, log(t, day, minutes)).await,
            Err(ActionError::Invalid),
            "{day} {minutes}"
        );
    }
    let far: String = sqlx::query_scalar("SELECT (current_date + 3)::text")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(
        run::<Log>(&c, log(t, &far, 10)).await,
        Err(ActionError::Invalid)
    );
    assert_eq!(
        run::<Log>(&c, log(Uuid::from_u128(0x44), "2020-01-04", 10)).await,
        Err(ActionError::NotFound)
    );
    sqlx::query("UPDATE plugin_state SET enabled=false WHERE plugin='projects'")
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(
        run::<Log>(&c, log(t, &today(&pool).await, 10)).await,
        Err(ActionError::PluginDisabled)
    );
    assert_eq!(counts(&pool).await, before);
}
