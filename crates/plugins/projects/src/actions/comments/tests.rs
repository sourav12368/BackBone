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

async fn counts(pool: &PgPool) -> (i64, i64, i64) {
    sqlx::query_as(
        "SELECT (SELECT count(*) FROM projects_comment),(SELECT count(*) FROM event),
         (SELECT count(*) FROM audit_entry)",
    )
    .fetch_one(pool)
    .await
    .unwrap()
}

fn comment(task: Uuid, body: &str) -> CommentInput {
    CommentInput {
        task,
        body: body.into(),
    }
}

#[sqlx::test(migrations = "../../../migrations/core")]
async fn a_member_comments_and_the_text_stays_out_of_the_audit_trail(pool: PgPool) {
    fixture(&pool, "team").await;
    let t = task(&pool).await;
    let before = counts(&pool).await;
    let body = "Venue says Friday works.\nSecret sentinel text";
    let id = run::<Add>(&ctx(&pool, &MATE_HASH), comment(t, &format!("  {body}\n")))
        .await
        .unwrap();
    let row: (Uuid, Uuid, String) =
        sqlx::query_as("SELECT created_by,task_id,body FROM projects_comment WHERE id=$1")
            .bind(id)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(row, (MATE, t, body.to_owned()));
    assert_eq!(
        counts(&pool).await,
        (before.0 + 1, before.1 + 1, before.2 + 1)
    );
    let last: (String, Uuid) =
        sqlx::query_as("SELECT kind,subject FROM event ORDER BY created_at DESC, id DESC LIMIT 1")
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(last, ("comment.added".to_owned(), id));
    let leaked: i64 = sqlx::query_scalar(
        "SELECT (SELECT count(*) FROM audit_entry WHERE audit_entry::text LIKE '%sentinel%')
              + (SELECT count(*) FROM event WHERE event::text LIKE '%sentinel%')",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(leaked, 0);
}

#[sqlx::test(migrations = "../../../migrations/core")]
async fn a_stranger_cannot_comment_and_nothing_is_written(pool: PgPool) {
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
        run::<Add>(&ctx(&pool, &OUTSIDER_HASH), comment(t, "Hi")).await,
        Err(ActionError::Denied)
    );
    assert_eq!(counts(&pool).await, before);
    // A manager whose team scope covers the owner may comment without being a member.
    sqlx::query("DELETE FROM projects_member WHERE person_id=$1")
        .bind(MATE)
        .execute(&pool)
        .await
        .unwrap();
    run::<Add>(&ctx(&pool, &MATE_HASH), comment(t, "I cover the owner"))
        .await
        .unwrap();
}

#[sqlx::test(migrations = "../../../migrations/core")]
async fn unknown_task_bad_text_and_a_switched_off_plugin_are_refused(pool: PgPool) {
    fixture(&pool, "all").await;
    let t = task(&pool).await;
    let c = ctx(&pool, &OWNER_HASH);
    let before = counts(&pool).await;
    assert_eq!(
        run::<Add>(&c, comment(Uuid::from_u128(0x66), "Hi")).await,
        Err(ActionError::NotFound)
    );
    let too_long = "x".repeat(2001);
    for body in ["", "  \n ", "bell\u{7}", too_long.as_str()] {
        assert_eq!(
            run::<Add>(&c, comment(t, body)).await,
            Err(ActionError::Invalid)
        );
    }
    sqlx::query("UPDATE plugin_state SET enabled=false WHERE plugin='projects'")
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(
        run::<Add>(&c, comment(t, "Hi")).await,
        Err(ActionError::PluginDisabled)
    );
    assert_eq!(counts(&pool).await, before);
}

#[sqlx::test(migrations = "../../../migrations/core")]
async fn scope_all_never_comments_on_a_task_of_another_company(pool: PgPool) {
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
            comment(Uuid::from_u128(0xf1), "Hello")
        )
        .await,
        Err(ActionError::NotFound)
    );
    assert_eq!(counts(&pool).await, before);
}
