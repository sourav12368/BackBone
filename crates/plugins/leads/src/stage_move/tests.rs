use super::*;
use crate::lead::{Capture, CaptureInput};
use crate::pipeline::{PipelineInput, Save, StageInput, StageKind};
use backbone_core::actions::run;
use sqlx::PgPool;

use crate::testing::*;

async fn later(pool: &PgPool, days: i32) -> String {
    sqlx::query_scalar("SELECT to_char((now() AT TIME ZONE 'UTC')::date + $1,'YYYY-MM-DD')")
        .bind(days)
        .fetch_one(pool)
        .await
        .unwrap()
}

/// A pipeline with stages New, Quoted, Booked (won), Not now (lost) and one lead owned by MATE.
async fn setup(pool: &PgPool) -> (Uuid, Vec<(String, Uuid)>) {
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
                stage("Quoted", StageKind::Open),
                stage("Booked", StageKind::Won),
                stage("Not now", StageKind::Lost),
            ],
        },
    )
    .await
    .unwrap();
    let lead = run::<Capture>(
        &c,
        CaptureInput {
            pipeline,
            source: None,
            name: "Ann Example".into(),
            email: Some("ann@example.invalid".into()),
            phone: None,
            next_follow_up_on: later(pool, 1).await,
            owner: Some(MATE),
            round_robin: false,
        },
    )
    .await
    .unwrap();
    let stages = sqlx::query_as("SELECT name,id FROM leads_stage WHERE pipeline_id=$1")
        .bind(pipeline)
        .fetch_all(pool)
        .await
        .unwrap();
    (lead, stages)
}

fn id(stages: &[(String, Uuid)], name: &str) -> Uuid {
    stages.iter().find(|s| s.0 == name).unwrap().1
}

async fn state(pool: &PgPool, lead: Uuid) -> (String, String, Option<String>) {
    sqlx::query_as(
        "SELECT s.name,l.status,l.next_follow_up_on::text FROM leads_lead l
         JOIN leads_stage s ON s.id=l.stage_id WHERE l.id=$1",
    )
    .bind(lead)
    .fetch_one(pool)
    .await
    .unwrap()
}

async fn counts(pool: &PgPool) -> (i64, i64) {
    sqlx::query_as(
        "SELECT (SELECT count(*) FROM event WHERE kind='lead.stage_changed'),
         (SELECT count(*) FROM audit_entry WHERE action='leads.stage_move')",
    )
    .fetch_one(pool)
    .await
    .unwrap()
}

#[sqlx::test(migrations = "../../../migrations/core")]
async fn moving_on_with_a_new_follow_up_updates_the_lead(pool: PgPool) {
    fixture(&pool, "all").await;
    let (lead, stages) = setup(&pool).await;
    let day = later(&pool, 5).await;
    let status = run::<Move>(
        &ctx(&pool, &OWNER_HASH),
        MoveInput {
            lead,
            stage: id(&stages, "Quoted"),
            next_follow_up_on: Some(day.clone()),
        },
    )
    .await
    .unwrap();
    assert_eq!(status, "open");
    assert_eq!(
        state(&pool, lead).await,
        ("Quoted".into(), "open".into(), Some(day))
    );
    assert_eq!(counts(&pool).await, (1, 1));
    let subject: Uuid =
        sqlx::query_scalar("SELECT subject FROM event WHERE kind='lead.stage_changed'")
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(subject, lead);
}

#[sqlx::test(migrations = "../../../migrations/core")]
async fn moving_without_a_next_follow_up_is_refused_without_writing(pool: PgPool) {
    fixture(&pool, "all").await;
    let (lead, stages) = setup(&pool).await;
    let before = state(&pool, lead).await;
    let refused = run::<Move>(
        &ctx(&pool, &OWNER_HASH),
        MoveInput {
            lead,
            stage: id(&stages, "Quoted"),
            next_follow_up_on: None,
        },
    )
    .await;
    assert_eq!(refused, Err(ActionError::Invalid));
    assert_eq!(state(&pool, lead).await, before);
    assert_eq!(counts(&pool).await, (0, 0));
}

#[sqlx::test(migrations = "../../../migrations/core")]
async fn a_follow_up_in_the_past_is_refused(pool: PgPool) {
    fixture(&pool, "all").await;
    let (lead, stages) = setup(&pool).await;
    let refused = run::<Move>(
        &ctx(&pool, &OWNER_HASH),
        MoveInput {
            lead,
            stage: id(&stages, "Quoted"),
            next_follow_up_on: Some(later(&pool, -1).await),
        },
    )
    .await;
    assert_eq!(refused, Err(ActionError::Invalid));
    assert_eq!(counts(&pool).await, (0, 0));
}

#[sqlx::test(migrations = "../../../migrations/core")]
async fn closing_clears_the_follow_up_and_reopening_needs_one(pool: PgPool) {
    fixture(&pool, "all").await;
    let (lead, stages) = setup(&pool).await;
    let c = ctx(&pool, &OWNER_HASH);
    let with_date = run::<Move>(
        &c,
        MoveInput {
            lead,
            stage: id(&stages, "Booked"),
            next_follow_up_on: Some(later(&pool, 2).await),
        },
    )
    .await;
    assert_eq!(with_date, Err(ActionError::Invalid));
    let status = run::<Move>(
        &c,
        MoveInput {
            lead,
            stage: id(&stages, "Booked"),
            next_follow_up_on: None,
        },
    )
    .await
    .unwrap();
    assert_eq!(status, "won");
    assert_eq!(
        state(&pool, lead).await,
        ("Booked".into(), "won".into(), None)
    );
    let reopen = run::<Move>(
        &c,
        MoveInput {
            lead,
            stage: id(&stages, "New"),
            next_follow_up_on: None,
        },
    )
    .await;
    assert_eq!(reopen, Err(ActionError::Invalid));
}

#[sqlx::test(migrations = "../../../migrations/core")]
async fn scope_company_and_pipeline_boundaries_hold(pool: PgPool) {
    fixture(&pool, "all").await;
    let (lead, stages) = setup(&pool).await;
    let other = {
        let stage = |name: &str, kind| StageInput {
            id: None,
            name: name.into(),
            kind,
        };
        run::<Save>(
            &ctx(&pool, &OWNER_HASH),
            PipelineInput {
                id: None,
                name: "Corporate".into(),
                stages: vec![
                    stage("Lead", StageKind::Open),
                    stage("Won", StageKind::Won),
                    stage("Lost", StageKind::Lost),
                ],
            },
        )
        .await
        .unwrap();
        sqlx::query_scalar::<_, Uuid>("SELECT id FROM leads_stage WHERE name='Lead'")
            .fetch_one(&pool)
            .await
            .unwrap()
    };
    let day = later(&pool, 2).await;
    let move_to = |stage: Uuid| MoveInput {
        lead,
        stage,
        next_follow_up_on: Some(day.clone()),
    };
    // A stage of another pipeline is not found.
    assert_eq!(
        run::<Move>(&ctx(&pool, &OWNER_HASH), move_to(other)).await,
        Err(ActionError::NotFound)
    );
    // Team scope covers MATE (same team) but not the outsider's lead.
    sqlx::query("UPDATE person_grant SET scope='team' WHERE capability='leads.edit'")
        .execute(&pool)
        .await
        .unwrap();
    run::<Move>(&ctx(&pool, &OWNER_HASH), move_to(id(&stages, "Quoted")))
        .await
        .unwrap();
    sqlx::query("UPDATE leads_lead SET owner_id=$1")
        .bind(OUTSIDER)
        .execute(&pool)
        .await
        .unwrap();
    let before = counts(&pool).await;
    assert_eq!(
        run::<Move>(&ctx(&pool, &OWNER_HASH), move_to(id(&stages, "New"))).await,
        Err(ActionError::Denied)
    );
    assert_eq!(counts(&pool).await, before);
    // Another company's lead is not found.
    foreign_company(&pool).await;
    sqlx::query("UPDATE leads_lead SET company_id='00000000-0000-0000-0000-0000000000a2'")
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(
        run::<Move>(&ctx(&pool, &OWNER_HASH), move_to(id(&stages, "New"))).await,
        Err(ActionError::NotFound)
    );
}
