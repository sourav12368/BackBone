use super::*;
use crate::testing::*;
use backbone_core::actions::run;
use sqlx::PgPool;

async fn rows(pool: &PgPool, person: Uuid) -> Vec<(Uuid, bool, String)> {
    sqlx::query_as(
        "SELECT id, checked_out_at IS NOT NULL, work_date::text FROM people_attendance
         WHERE person_id=$1 ORDER BY checked_in_at",
    )
    .bind(person)
    .fetch_all(pool)
    .await
    .unwrap()
}

#[sqlx::test(migrations = "../../../migrations/core")]
async fn a_member_checks_in_then_out_with_one_event_and_audit_each(pool: PgPool) {
    fixture(&pool, "own").await;
    employee(&pool, MATE).await;
    let c = ctx(&pool, &MATE_HASH);
    let id = run::<CheckIn>(&c, Mark {}).await.unwrap();
    let today: String = sqlx::query_scalar("SELECT (now() AT TIME ZONE 'UTC')::date::text")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(rows(&pool, MATE).await, [(id, false, today)]);
    assert_eq!(event_audit_counts(&pool).await, (1, 1));
    assert_eq!(run::<CheckOut>(&c, Mark {}).await.unwrap(), id);
    assert_eq!(rows(&pool, MATE).await.len(), 1);
    assert!(rows(&pool, MATE).await[0].1);
    assert_eq!(event_audit_counts(&pool).await, (2, 2));
    let events: Vec<(String, Uuid)> = sqlx::query_as("SELECT kind,subject FROM event")
        .fetch_all(&pool)
        .await
        .unwrap();
    let marked = ("attendance.marked".to_owned(), id);
    assert_eq!(events, [marked.clone(), marked]);
    let audits: Vec<(Uuid, String)> =
        sqlx::query_as("SELECT actor,action FROM audit_entry ORDER BY at, id")
            .fetch_all(&pool)
            .await
            .unwrap();
    assert_eq!(
        audits,
        [
            (MATE, "people.check_in".to_owned()),
            (MATE, "people.check_out".to_owned())
        ]
    );
    // After checking out, a new check-in is allowed.
    run::<CheckIn>(&c, Mark {}).await.unwrap();
    assert_eq!(rows(&pool, MATE).await.len(), 2);
}

#[sqlx::test(migrations = "../../../migrations/core")]
async fn a_duplicate_check_in_and_a_check_out_with_nothing_open_are_refused_without_writing(
    pool: PgPool,
) {
    fixture(&pool, "own").await;
    employee(&pool, MATE).await;
    let c = ctx(&pool, &MATE_HASH);
    assert_eq!(
        run::<CheckOut>(&c, Mark {}).await,
        Err(ActionError::Conflict)
    );
    run::<CheckIn>(&c, Mark {}).await.unwrap();
    let before = (event_audit_counts(&pool).await, rows(&pool, MATE).await);
    assert_eq!(
        run::<CheckIn>(&c, Mark {}).await,
        Err(ActionError::Conflict)
    );
    assert_eq!(
        (event_audit_counts(&pool).await, rows(&pool, MATE).await),
        before
    );
}

#[sqlx::test(migrations = "../../../migrations/core")]
async fn two_simultaneous_check_ins_record_exactly_one(pool: PgPool) {
    fixture(&pool, "own").await;
    employee(&pool, MATE).await;
    let c = ctx(&pool, &MATE_HASH);
    let (a, b) = tokio::join!(run::<CheckIn>(&c, Mark {}), run::<CheckIn>(&c, Mark {}));
    assert_eq!([a.is_ok(), b.is_ok()].iter().filter(|ok| **ok).count(), 1);
    assert_eq!(rows(&pool, MATE).await.len(), 1);
    assert_eq!(event_audit_counts(&pool).await, (1, 1));
}

#[sqlx::test(migrations = "../../../migrations/core")]
async fn people_without_a_current_profile_or_the_capability_cannot_mark(pool: PgPool) {
    fixture(&pool, "own").await;
    let c = ctx(&pool, &MATE_HASH);
    assert_eq!(
        run::<CheckIn>(&c, Mark {}).await,
        Err(ActionError::NotFound)
    );
    let e = employee(&pool, MATE).await;
    sqlx::query("UPDATE people_employee SET end_date='2020-02-01' WHERE id=$1")
        .bind(e)
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(run::<CheckIn>(&c, Mark {}).await, Err(ActionError::Denied));
    // No capability at all.
    assert_eq!(
        run::<CheckIn>(&ctx(&pool, &OUTSIDER_HASH), Mark {}).await,
        Err(ActionError::Denied)
    );
    assert_eq!(event_audit_counts(&pool).await, (0, 0));
    assert_eq!(rows(&pool, MATE).await.len(), 0);
    sqlx::query("UPDATE plugin_state SET enabled=false WHERE plugin='people'")
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(
        run::<CheckIn>(&c, Mark {}).await,
        Err(ActionError::PluginDisabled)
    );
}

#[sqlx::test(migrations = "../../../migrations/core")]
async fn a_check_in_uses_the_company_calendar_day(pool: PgPool) {
    fixture(&pool, "own").await;
    employee(&pool, MATE).await;
    // Ahead of UTC, so the local day can differ from the UTC day.
    sqlx::query("UPDATE company SET timezone='Asia/Nicosia'")
        .execute(&pool)
        .await
        .unwrap();
    let id = run::<CheckIn>(&ctx(&pool, &MATE_HASH), Mark {})
        .await
        .unwrap();
    let ok: bool = sqlx::query_scalar(
        "SELECT work_date = (checked_in_at AT TIME ZONE 'Asia/Nicosia')::date
         FROM people_attendance WHERE id=$1",
    )
    .bind(id)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert!(ok);
}
