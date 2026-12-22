use super::*;
use crate::lead::{Capture, CaptureInput};
use crate::pipeline::{PipelineInput, Save, StageInput, StageKind};
use backbone_core::actions::run;
use sqlx::PgPool;

use crate::testing::*;

pub(crate) async fn later(pool: &PgPool, days: i32) -> String {
    sqlx::query_scalar("SELECT to_char((now() AT TIME ZONE 'UTC')::date + $1,'YYYY-MM-DD')")
        .bind(days)
        .fetch_one(pool)
        .await
        .unwrap()
}

async fn lead(pool: &PgPool, owner: Uuid) -> Uuid {
    let stage = |name: &str, kind| StageInput {
        id: None,
        name: name.into(),
        kind,
    };
    let c = ctx(pool, &OWNER_HASH);
    let pipeline = run::<Save>(
        &c,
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
    .unwrap();
    run::<Capture>(
        &c,
        CaptureInput {
            pipeline,
            source: None,
            name: "Ann Example".into(),
            email: Some("ann@example.invalid".into()),
            phone: None,
            next_follow_up_on: later(pool, 1).await,
            owner: Some(owner),
            round_robin: false,
        },
    )
    .await
    .unwrap()
}

fn log(lead: Uuid, note: &str, day: Option<String>) -> LogInput {
    LogInput {
        lead,
        kind: ContactKind::Call,
        note: note.into(),
        happened_on: day,
    }
}

async fn counts(pool: &PgPool) -> (i64, i64, i64) {
    sqlx::query_as(
        "SELECT (SELECT count(*) FROM leads_contact),
         (SELECT count(*) FROM event WHERE kind IN ('lead.contacted','followup.set')),
         (SELECT count(*) FROM audit_entry WHERE action IN ('leads.log_contact','leads.followup_set'))",
    )
    .fetch_one(pool)
    .await
    .unwrap()
}

#[sqlx::test(migrations = "../../../migrations/core")]
async fn a_contact_is_logged_with_one_event_and_one_audit_entry(pool: PgPool) {
    fixture(&pool, "all").await;
    let lead = lead(&pool, MATE).await;
    let id = run::<Log>(
        &ctx(&pool, &OWNER_HASH),
        log(lead, "  Rang about the date ", None),
    )
    .await
    .unwrap();
    let row: (Uuid, String, String, String) =
        sqlx::query_as("SELECT lead_id,kind,note,happened_on::text FROM leads_contact WHERE id=$1")
            .bind(id)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(
        row,
        (
            lead,
            "call".into(),
            "Rang about the date".into(),
            later(&pool, 0).await
        )
    );
    assert_eq!(counts(&pool).await, (1, 1, 1));
}

#[sqlx::test(migrations = "../../../migrations/core")]
async fn a_contact_needs_a_note_and_cannot_be_in_the_future(pool: PgPool) {
    fixture(&pool, "all").await;
    let lead = lead(&pool, MATE).await;
    let c = ctx(&pool, &OWNER_HASH);
    let future = Some(later(&pool, 1).await);
    for bad in [log(lead, "   ", None), log(lead, "Rang", future)] {
        assert_eq!(run::<Log>(&c, bad).await, Err(ActionError::Invalid));
    }
    assert_eq!(counts(&pool).await, (0, 0, 0));
}

#[sqlx::test(migrations = "../../../migrations/core")]
async fn logging_respects_scope_and_company(pool: PgPool) {
    fixture(&pool, "all").await;
    let lead = lead(&pool, OUTSIDER).await;
    sqlx::query("UPDATE person_grant SET scope='team' WHERE capability LIKE 'leads.%'")
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(
        run::<Log>(&ctx(&pool, &OWNER_HASH), log(lead, "Rang", None)).await,
        Err(ActionError::Denied)
    );
    foreign_company(&pool).await;
    sqlx::query("UPDATE leads_lead SET company_id='00000000-0000-0000-0000-0000000000a2'")
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(
        run::<Log>(&ctx(&pool, &OWNER_HASH), log(lead, "Rang", None)).await,
        Err(ActionError::NotFound)
    );
    assert_eq!(counts(&pool).await, (0, 0, 0));
}

#[sqlx::test(migrations = "../../../migrations/core")]
async fn the_follow_up_can_be_set_later_but_not_in_the_past_or_on_a_closed_lead(pool: PgPool) {
    fixture(&pool, "all").await;
    let lead = lead(&pool, MATE).await;
    let c = ctx(&pool, &OWNER_HASH);
    let day = later(&pool, 7).await;
    run::<FollowUpSet>(
        &c,
        FollowUpInput {
            lead,
            next_follow_up_on: day.clone(),
        },
    )
    .await
    .unwrap();
    let stored: String =
        sqlx::query_scalar("SELECT next_follow_up_on::text FROM leads_lead WHERE id=$1")
            .bind(lead)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(stored, day);
    let past = run::<FollowUpSet>(
        &c,
        FollowUpInput {
            lead,
            next_follow_up_on: later(&pool, -1).await,
        },
    )
    .await;
    assert_eq!(past, Err(ActionError::Invalid));
    sqlx::query("UPDATE leads_lead SET status='won', next_follow_up_on=NULL")
        .execute(&pool)
        .await
        .unwrap();
    let closed = run::<FollowUpSet>(
        &c,
        FollowUpInput {
            lead,
            next_follow_up_on: day,
        },
    )
    .await;
    assert_eq!(closed, Err(ActionError::Conflict));
    assert_eq!(counts(&pool).await.1, 1);
}
