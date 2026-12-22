use super::*;
use crate::lead::{Capture, CaptureInput};
use crate::pipeline::{PipelineInput, Save, StageInput, StageKind};
use backbone_core::actions::run;
use sqlx::PgPool;

use crate::testing::*;

async fn pipeline(pool: &PgPool) -> Uuid {
    let stage = |name: &str, kind| StageInput {
        id: None,
        name: name.into(),
        kind,
    };
    run::<Save>(
        &ctx(pool, &OWNER_HASH),
        PipelineInput {
            id: None,
            name: "Weddings".into(),
            stages: vec![
                stage("New", StageKind::Open),
                stage("Booked", StageKind::Won),
                stage("Not now", StageKind::Lost),
            ],
        },
    )
    .await
    .unwrap()
}

async fn capture(
    pool: &PgPool,
    hash: &'static [u8; 32],
    pipeline: Uuid,
    email: Option<&str>,
    phone: Option<&str>,
) -> Uuid {
    let day: String =
        sqlx::query_scalar("SELECT to_char((now() AT TIME ZONE 'UTC')::date + 1,'YYYY-MM-DD')")
            .fetch_one(pool)
            .await
            .unwrap();
    run::<Capture>(
        &ctx(pool, hash),
        CaptureInput {
            pipeline,
            source: None,
            name: "Ann Example".into(),
            email: email.map(Into::into),
            phone: phone.map(Into::into),
            next_follow_up_on: day,
            owner: None,
            round_robin: false,
        },
    )
    .await
    .unwrap()
}

#[sqlx::test(migrations = "../../../migrations/core")]
async fn the_same_email_in_another_case_is_flagged(pool: PgPool) {
    fixture(&pool, "all").await;
    let p = pipeline(&pool).await;
    let first = capture(&pool, &OWNER_HASH, p, Some("ann@example.invalid"), None).await;
    let second = capture(
        &pool,
        &OWNER_HASH,
        p,
        Some(" ANN@Example.INVALID"),
        Some("020 7946 0018"),
    )
    .await;
    assert_eq!(
        duplicates_of(&ctx(&pool, &OWNER_HASH), second)
            .await
            .unwrap(),
        [DuplicateRow {
            other: first,
            matched_on: "email".into()
        }]
    );
    // The flag shows from the older lead too.
    let from_first = duplicates_of(&ctx(&pool, &OWNER_HASH), first)
        .await
        .unwrap();
    assert_eq!(from_first[0].other, second);
    let flagged: Vec<(Uuid,)> =
        sqlx::query_as("SELECT subject FROM event WHERE kind='lead.duplicate_flagged'")
            .fetch_all(&pool)
            .await
            .unwrap();
    assert_eq!(flagged, [(second,)]);
}

#[sqlx::test(migrations = "../../../migrations/core")]
async fn the_same_phone_in_another_format_is_flagged_and_both_leads_are_kept(pool: PgPool) {
    fixture(&pool, "all").await;
    let p = pipeline(&pool).await;
    let first = capture(&pool, &OWNER_HASH, p, None, Some("+44 (0)20 7946 0018")).await;
    let second = capture(
        &pool,
        &OWNER_HASH,
        p,
        Some("other@example.invalid"),
        Some("0044 020 7946 0018"),
    )
    .await;
    let got = duplicates_of(&ctx(&pool, &OWNER_HASH), second)
        .await
        .unwrap();
    assert_eq!(
        got,
        [DuplicateRow {
            other: first,
            matched_on: "phone".into()
        }]
    );
    let leads: i64 = sqlx::query_scalar("SELECT count(*) FROM leads_lead")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(leads, 2);
}

#[sqlx::test(migrations = "../../../migrations/core")]
async fn different_contacts_are_not_flagged(pool: PgPool) {
    fixture(&pool, "all").await;
    let p = pipeline(&pool).await;
    capture(
        &pool,
        &OWNER_HASH,
        p,
        Some("ann@example.invalid"),
        Some("02079460018"),
    )
    .await;
    let other = capture(
        &pool,
        &OWNER_HASH,
        p,
        Some("bob@example.invalid"),
        Some("02079460019"),
    )
    .await;
    assert!(
        duplicates_of(&ctx(&pool, &OWNER_HASH), other)
            .await
            .unwrap()
            .is_empty()
    );
    let events: i64 =
        sqlx::query_scalar("SELECT count(*) FROM event WHERE kind='lead.duplicate_flagged'")
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(events, 0);
}

#[sqlx::test(migrations = "../../../migrations/core")]
async fn another_company_is_never_matched(pool: PgPool) {
    fixture(&pool, "all").await;
    let p = pipeline(&pool).await;
    let first = capture(&pool, &OWNER_HASH, p, Some("ann@example.invalid"), None).await;
    foreign_company(&pool).await;
    sqlx::query(
        "UPDATE leads_lead SET company_id='00000000-0000-0000-0000-0000000000a2' WHERE id=$1",
    )
    .bind(first)
    .execute(&pool)
    .await
    .unwrap();
    let second = capture(&pool, &OWNER_HASH, p, Some("ann@example.invalid"), None).await;
    assert!(
        duplicates_of(&ctx(&pool, &OWNER_HASH), second)
            .await
            .unwrap()
            .is_empty()
    );
}

#[sqlx::test(migrations = "../../../migrations/core")]
async fn a_caller_only_sees_duplicates_inside_their_scope(pool: PgPool) {
    fixture(&pool, "all").await;
    let p = pipeline(&pool).await;
    // OUTSIDER gets the capability but shares no team with OWNER.
    sqlx::query(
        "INSERT INTO person_grant (id,created_by,person_id,capability,scope)
         VALUES (gen_random_uuid(),$1,$1,'leads.edit','own'),(gen_random_uuid(),$1,$1,'leads.view','own')",
    )
    .bind(OUTSIDER)
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query(
        "UPDATE person_grant SET scope='team' WHERE person_id=$1 AND capability LIKE 'leads.%'",
    )
    .bind(OWNER)
    .execute(&pool)
    .await
    .unwrap();
    let theirs = capture(&pool, &OUTSIDER_HASH, p, Some("ann@example.invalid"), None).await;
    let mine = capture(&pool, &OWNER_HASH, p, Some("ann@example.invalid"), None).await;
    // The flag exists, but OWNER cannot see the outsider's lead, so it is not listed.
    assert!(
        duplicates_of(&ctx(&pool, &OWNER_HASH), mine)
            .await
            .unwrap()
            .is_empty()
    );
    assert_eq!(
        duplicates_of(&ctx(&pool, &OWNER_HASH), theirs).await,
        Err(ActionError::NotFound)
    );
}
