use super::*;
use crate::actions::tasks::{TaskInput, TaskSave};
use crate::actions::{ProjectInput, Save};
use crate::testing::*;
use backbone_core::actions::run;
use sqlx::PgPool;

/// OWNER's project with MATE as a member and one task for MATE; returns the task id.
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

/// Rows a refused action must leave untouched: items, events, audit entries.
async fn counts(pool: &PgPool) -> (i64, i64, i64) {
    sqlx::query_as(
        "SELECT (SELECT count(*) FROM projects_checklist_item),(SELECT count(*) FROM event),
         (SELECT count(*) FROM audit_entry)",
    )
    .fetch_one(pool)
    .await
    .unwrap()
}

async fn done(pool: &PgPool, item: Uuid) -> Option<Uuid> {
    sqlx::query_scalar("SELECT done_by FROM projects_checklist_item WHERE id=$1")
        .bind(item)
        .fetch_one(pool)
        .await
        .unwrap()
}

fn add(task: Uuid, title: &str) -> AddInput {
    AddInput {
        task,
        title: title.into(),
    }
}

#[sqlx::test(migrations = "../../../migrations/core")]
async fn a_member_adds_and_completes_an_item_and_can_put_it_back(pool: PgPool) {
    fixture(&pool, "team").await;
    let t = task(&pool).await;
    let item = run::<Add>(&ctx(&pool, &MATE_HASH), add(t, " Call the hall "))
        .await
        .unwrap();
    let title: String = sqlx::query_scalar("SELECT title FROM projects_checklist_item WHERE id=$1")
        .bind(item)
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(title, "Call the hall");
    assert_eq!(done(&pool, item).await, None);

    let before = counts(&pool).await;
    run::<Complete>(&ctx(&pool, &MATE_HASH), CompleteInput { item, done: true })
        .await
        .unwrap();
    assert_eq!(done(&pool, item).await, Some(MATE));
    let stamped: bool =
        sqlx::query_scalar("SELECT done_at IS NOT NULL FROM projects_checklist_item WHERE id=$1")
            .bind(item)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert!(stamped);
    // One event and one audit entry for the completion.
    assert_eq!(counts(&pool).await, (before.0, before.1 + 1, before.2 + 1));
    let last: (String, Uuid) =
        sqlx::query_as("SELECT kind,subject FROM event ORDER BY created_at DESC, id DESC LIMIT 1")
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(last, ("checklist.changed".to_owned(), t));
    let action: String = sqlx::query_scalar(
        "SELECT action FROM audit_entry ORDER BY created_at DESC, id DESC LIMIT 1",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(action, "projects.checklist_complete");

    run::<Complete>(&ctx(&pool, &MATE_HASH), CompleteInput { item, done: false })
        .await
        .unwrap();
    assert_eq!(done(&pool, item).await, None);
}

#[sqlx::test(migrations = "../../../migrations/core")]
async fn a_stranger_cannot_add_or_complete_and_nothing_is_written(pool: PgPool) {
    fixture(&pool, "team").await;
    let t = task(&pool).await;
    let item = run::<Add>(&ctx(&pool, &OWNER_HASH), add(t, "Call"))
        .await
        .unwrap();
    sqlx::query(
        "INSERT INTO person_grant (id,created_by,person_id,capability,scope)
         VALUES (gen_random_uuid(),$1,$1,'projects.edit','own')",
    )
    .bind(OUTSIDER)
    .execute(&pool)
    .await
    .unwrap();
    let before = counts(&pool).await;
    let c = ctx(&pool, &OUTSIDER_HASH);
    assert_eq!(
        run::<Add>(&c, add(t, "Sneaky")).await,
        Err(ActionError::Denied)
    );
    assert_eq!(
        run::<Complete>(&c, CompleteInput { item, done: true }).await,
        Err(ActionError::Denied)
    );
    assert_eq!(counts(&pool).await, before);
    assert_eq!(done(&pool, item).await, None);
}

#[sqlx::test(migrations = "../../../migrations/core")]
async fn unknown_ids_blank_titles_and_a_switched_off_plugin_are_refused(pool: PgPool) {
    fixture(&pool, "all").await;
    let t = task(&pool).await;
    let c = ctx(&pool, &OWNER_HASH);
    let item = run::<Add>(&c, add(t, "Call")).await.unwrap();
    let before = counts(&pool).await;
    assert_eq!(
        run::<Add>(&c, add(Uuid::from_u128(0x55), "Call")).await,
        Err(ActionError::NotFound)
    );
    assert_eq!(
        run::<Complete>(
            &c,
            CompleteInput {
                item: Uuid::from_u128(0x56),
                done: true
            }
        )
        .await,
        Err(ActionError::NotFound)
    );
    for title in ["", "   ", "tab\there"] {
        assert_eq!(
            run::<Add>(&c, add(t, title)).await,
            Err(ActionError::Invalid)
        );
    }
    sqlx::query("UPDATE plugin_state SET enabled=false WHERE plugin='projects'")
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(
        run::<Add>(&c, add(t, "Call")).await,
        Err(ActionError::PluginDisabled)
    );
    assert_eq!(
        run::<Complete>(&c, CompleteInput { item, done: true }).await,
        Err(ActionError::PluginDisabled)
    );
    assert_eq!(counts(&pool).await, before);
}

#[sqlx::test(migrations = "../../../migrations/core")]
async fn scope_all_never_reaches_a_task_of_another_company(pool: PgPool) {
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
    let before = counts(&pool).await;
    assert_eq!(
        run::<Add>(
            &ctx(&pool, &OWNER_HASH),
            add(Uuid::from_u128(0xf1), "Sneaky")
        )
        .await,
        Err(ActionError::NotFound)
    );
    assert_eq!(counts(&pool).await, before);
}

#[sqlx::test(migrations = "../../../migrations/core")]
async fn scope_all_never_ticks_an_item_of_another_company(pool: PgPool) {
    fixture(&pool, "all").await;
    foreign_company(&pool).await;
    sqlx::raw_sql(
        "INSERT INTO projects_task (id,created_by,project_id,assignee_id,title,due_on)
         VALUES ('00000000-0000-0000-0000-0000000000f1','00000000-0000-0000-0000-000000000021',
                 '00000000-0000-0000-0000-0000000000e1','00000000-0000-0000-0000-000000000021','Theirs','2027-01-15');
         INSERT INTO projects_checklist_item (id,created_by,task_id,title)
         VALUES ('00000000-0000-0000-0000-0000000000f2','00000000-0000-0000-0000-000000000021',
                 '00000000-0000-0000-0000-0000000000f1','Their item');",
    )
    .execute(&pool)
    .await
    .unwrap();
    let before = counts(&pool).await;
    assert_eq!(
        run::<Complete>(
            &ctx(&pool, &OWNER_HASH),
            CompleteInput {
                item: Uuid::from_u128(0xf2),
                done: true
            }
        )
        .await,
        Err(ActionError::NotFound)
    );
    assert_eq!(counts(&pool).await, before);
    assert_eq!(done(&pool, Uuid::from_u128(0xf2)).await, None);
}
