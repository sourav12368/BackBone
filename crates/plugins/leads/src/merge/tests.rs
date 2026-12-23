use super::*;
use crate::contact_log::{ContactKind, Log, LogInput};
use crate::lead::{Capture, CaptureInput};
use crate::pipeline::{PipelineInput, Save, StageInput, StageKind};
use backbone_core::actions::run;
use sqlx::PgPool;

use crate::testing::*;

async fn pipeline(pool: &PgPool, name: &str) -> Uuid {
    let stage = |n: &str, kind| StageInput {
        id: None,
        name: n.into(),
        kind,
    };
    run::<Save>(
        &ctx(pool, &OWNER_HASH),
        PipelineInput {
            id: None,
            name: name.into(),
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

async fn lead(
    pool: &PgPool,
    pipeline: Uuid,
    owner: Uuid,
    email: Option<&str>,
    phone: Option<&str>,
) -> Uuid {
    let day: String =
        sqlx::query_scalar("SELECT to_char((now() AT TIME ZONE 'UTC')::date + 3,'YYYY-MM-DD')")
            .fetch_one(pool)
            .await
            .unwrap();
    run::<Capture>(
        &ctx(pool, &OWNER_HASH),
        CaptureInput {
            pipeline,
            source: None,
            name: "Ann Example".into(),
            email: email.map(Into::into),
            phone: phone.map(Into::into),
            next_follow_up_on: day,
            owner: Some(owner),
            round_robin: false,
        },
    )
    .await
    .unwrap()
}

async fn note(pool: &PgPool, lead: Uuid, text: &str) {
    run::<Log>(
        &ctx(pool, &OWNER_HASH),
        LogInput {
            lead,
            kind: ContactKind::Note,
            note: text.into(),
            happened_on: None,
        },
    )
    .await
    .unwrap();
}

async fn counts(pool: &PgPool) -> (i64, i64) {
    sqlx::query_as(
        "SELECT (SELECT count(*) FROM event WHERE kind='lead.merged'),
         (SELECT count(*) FROM audit_entry WHERE action='leads.lead_merge')",
    )
    .fetch_one(pool)
    .await
    .unwrap()
}

#[sqlx::test(migrations = "../../../migrations/core")]
async fn merging_keeps_both_histories_and_fills_in_missing_contact_details(pool: PgPool) {
    fixture(&pool, "all").await;
    let p = pipeline(&pool, "Weddings").await;
    let keep = lead(&pool, p, OWNER, Some("ann@example.invalid"), None).await;
    let gone = lead(
        &pool,
        p,
        MATE,
        Some("ANN@example.invalid"),
        Some("020 7946 0018"),
    )
    .await;
    note(&pool, keep, "First enquiry").await;
    note(&pool, gone, "Second enquiry").await;
    let got = run::<Merge>(&ctx(&pool, &OWNER_HASH), MergeInput { keep, merge: gone })
        .await
        .unwrap();
    assert_eq!(got, keep);
    let merged: (String, Option<Uuid>, Option<String>) = sqlx::query_as(
        "SELECT status,merged_into,next_follow_up_on::text FROM leads_lead WHERE id=$1",
    )
    .bind(gone)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(merged, ("merged".into(), Some(keep), None));
    let phone: Option<String> = sqlx::query_scalar("SELECT phone_norm FROM leads_lead WHERE id=$1")
        .bind(keep)
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(phone.as_deref(), Some("02079460018"));
    let history = history(&ctx(&pool, &OWNER_HASH), keep).await.unwrap();
    let notes: Vec<&str> = history.iter().map(|h| h.note.as_str()).collect();
    assert_eq!(notes, ["First enquiry", "Second enquiry"]);
    assert_eq!(history[1].lead, gone);
    assert_eq!(counts(&pool).await, (1, 1));
}

#[sqlx::test(migrations = "../../../migrations/core")]
async fn a_merged_lead_no_longer_counts_as_a_duplicate(pool: PgPool) {
    fixture(&pool, "all").await;
    let p = pipeline(&pool, "Weddings").await;
    let keep = lead(&pool, p, OWNER, Some("ann@example.invalid"), None).await;
    let gone = lead(&pool, p, OWNER, Some("ann@example.invalid"), None).await;
    run::<Merge>(&ctx(&pool, &OWNER_HASH), MergeInput { keep, merge: gone })
        .await
        .unwrap();
    let third = lead(&pool, p, OWNER, Some("ann@example.invalid"), None).await;
    let dups = crate::duplicates::duplicates_of(&ctx(&pool, &OWNER_HASH), third)
        .await
        .unwrap();
    assert_eq!(dups.len(), 1);
    assert_eq!(dups[0].other, keep);
}

#[sqlx::test(migrations = "../../../migrations/core")]
async fn refused_merges_change_nothing(pool: PgPool) {
    fixture(&pool, "all").await;
    let p = pipeline(&pool, "Weddings").await;
    let other_p = pipeline(&pool, "Corporate").await;
    let a = lead(&pool, p, OWNER, Some("a@example.invalid"), None).await;
    let b = lead(&pool, p, OUTSIDER, Some("b@example.invalid"), None).await;
    let c = lead(&pool, other_p, OWNER, Some("c@example.invalid"), None).await;
    let run_merge = |keep, merge| {
        let pool = pool.clone();
        async move { run::<Merge>(&ctx(&pool, &OWNER_HASH), MergeInput { keep, merge }).await }
    };
    // Same lead twice, different pipelines and unknown ids are refused.
    assert_eq!(run_merge(a, a).await, Err(ActionError::Invalid));
    assert_eq!(run_merge(a, c).await, Err(ActionError::Conflict));
    assert_eq!(
        run_merge(a, Uuid::from_u128(0x99)).await,
        Err(ActionError::NotFound)
    );
    // Team scope does not cover the outsider's lead.
    sqlx::query("UPDATE person_grant SET scope='team' WHERE capability LIKE 'leads.%'")
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(run_merge(a, b).await, Err(ActionError::Denied));
    // Merging twice conflicts.
    sqlx::query("UPDATE person_grant SET scope='all' WHERE capability LIKE 'leads.%'")
        .execute(&pool)
        .await
        .unwrap();
    run_merge(a, b).await.unwrap();
    assert_eq!(run_merge(a, b).await, Err(ActionError::Conflict));
    assert_eq!(counts(&pool).await, (1, 1));
}

#[sqlx::test(migrations = "../../../migrations/core")]
async fn another_company_is_not_found_and_history_respects_scope(pool: PgPool) {
    fixture(&pool, "all").await;
    let p = pipeline(&pool, "Weddings").await;
    let a = lead(&pool, p, OWNER, Some("a@example.invalid"), None).await;
    let b = lead(&pool, p, OUTSIDER, Some("b@example.invalid"), None).await;
    note(&pool, b, "Private to the outsider").await;
    sqlx::query("UPDATE person_grant SET scope='team' WHERE capability LIKE 'leads.%'")
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(
        history(&ctx(&pool, &OWNER_HASH), b).await,
        Err(ActionError::NotFound)
    );
    foreign_company(&pool).await;
    sqlx::query(
        "UPDATE leads_lead SET company_id='00000000-0000-0000-0000-0000000000a2' WHERE id=$1",
    )
    .bind(b)
    .execute(&pool)
    .await
    .unwrap();
    assert_eq!(
        run::<Merge>(&ctx(&pool, &OWNER_HASH), MergeInput { keep: a, merge: b }).await,
        Err(ActionError::NotFound)
    );
}

#[sqlx::test(migrations = "../../../migrations/core")]
async fn a_merged_lead_cannot_be_moved_or_logged_on(pool: PgPool) {
    use crate::stage_move::{Move, MoveInput};
    fixture(&pool, "all").await;
    let p = pipeline(&pool, "Weddings").await;
    let keep = lead(&pool, p, OWNER, Some("a@example.invalid"), None).await;
    let gone = lead(&pool, p, OWNER, Some("b@example.invalid"), None).await;
    run::<Merge>(&ctx(&pool, &OWNER_HASH), MergeInput { keep, merge: gone })
        .await
        .unwrap();
    let stage: Uuid =
        sqlx::query_scalar("SELECT id FROM leads_stage WHERE pipeline_id=$1 AND kind='won'")
            .bind(p)
            .fetch_one(&pool)
            .await
            .unwrap();
    let moved = run::<Move>(
        &ctx(&pool, &OWNER_HASH),
        MoveInput {
            lead: gone,
            stage,
            next_follow_up_on: None,
        },
    )
    .await;
    assert_eq!(moved, Err(ActionError::Conflict));
    let logged = run::<Log>(
        &ctx(&pool, &OWNER_HASH),
        LogInput {
            lead: gone,
            kind: ContactKind::Note,
            note: "Late note".into(),
            happened_on: None,
        },
    )
    .await;
    assert_eq!(logged, Err(ActionError::Conflict));
    let status: String = sqlx::query_scalar("SELECT status FROM leads_lead WHERE id=$1")
        .bind(gone)
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(status, "merged");
}
