use crate::lead::{Capture, CaptureInput};
use crate::pipeline::{PipelineInput, Save, StageInput, StageKind};
use backbone_core::actions::{ActionError, run};
use sqlx::PgPool;
use uuid::Uuid;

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

async fn day(pool: &PgPool) -> String {
    sqlx::query_scalar("SELECT to_char((now() AT TIME ZONE 'UTC')::date + 1,'YYYY-MM-DD')")
        .fetch_one(pool)
        .await
        .unwrap()
}

fn robin(pipeline: Uuid, n: usize, follow_up: String) -> CaptureInput {
    CaptureInput {
        pipeline,
        source: None,
        name: format!("Lead {n}"),
        email: Some(format!("lead{n}@example.invalid")),
        phone: None,
        next_follow_up_on: follow_up,
        owner: None,
        round_robin: true,
    }
}

async fn owners(pool: &PgPool) -> Vec<(Uuid, i64)> {
    sqlx::query_as("SELECT owner_id, count(*) FROM leads_lead GROUP BY owner_id ORDER BY owner_id")
        .fetch_all(pool)
        .await
        .unwrap()
}

#[sqlx::test(migrations = "../../../migrations/core")]
async fn leads_go_to_each_eligible_person_in_turn(pool: PgPool) {
    fixture(&pool, "all").await;
    let pipeline = pipeline(&pool).await;
    let follow_up = day(&pool).await;
    let mut got = Vec::new();
    for n in 0..5 {
        let id = run::<Capture>(
            &ctx(&pool, &OWNER_HASH),
            robin(pipeline, n, follow_up.clone()),
        )
        .await
        .unwrap();
        let owner: Uuid = sqlx::query_scalar("SELECT owner_id FROM leads_lead WHERE id=$1")
            .bind(id)
            .fetch_one(&pool)
            .await
            .unwrap();
        got.push(owner);
    }
    // Only OWNER and MATE hold the capability: OUTSIDER has no grant and LEFT is inactive.
    assert_eq!(got, [OWNER, MATE, OWNER, MATE, OWNER]);
}

#[sqlx::test(migrations = "../../../migrations/core")]
async fn concurrent_intake_still_alternates(pool: PgPool) {
    fixture(&pool, "all").await;
    let pipeline = pipeline(&pool).await;
    let follow_up = day(&pool).await;
    let mut tasks = Vec::new();
    for n in 0..8 {
        let pool = pool.clone();
        let follow_up = follow_up.clone();
        tasks.push(tokio::spawn(async move {
            run::<Capture>(&ctx(&pool, &OWNER_HASH), robin(pipeline, n, follow_up)).await
        }));
    }
    for task in tasks {
        task.await.unwrap().unwrap();
    }
    assert_eq!(owners(&pool).await, [(OWNER, 4), (MATE, 4)]);
}

#[sqlx::test(migrations = "../../../migrations/core")]
async fn a_person_switched_off_for_leads_is_skipped(pool: PgPool) {
    fixture(&pool, "all").await;
    let pipeline = pipeline(&pool).await;
    sqlx::query(
        "INSERT INTO person_grant (id,created_by,person_id,capability,scope)
         VALUES (gen_random_uuid(),$1,$2,'leads.view','off')",
    )
    .bind(OWNER)
    .bind(MATE)
    .execute(&pool)
    .await
    .unwrap();
    let follow_up = day(&pool).await;
    for n in 0..3 {
        run::<Capture>(
            &ctx(&pool, &OWNER_HASH),
            robin(pipeline, n, follow_up.clone()),
        )
        .await
        .unwrap();
    }
    assert_eq!(owners(&pool).await, [(OWNER, 3)]);
}

#[sqlx::test(migrations = "../../../migrations/core")]
async fn round_robin_needs_company_wide_scope_and_no_named_owner(pool: PgPool) {
    fixture(&pool, "team").await;
    let pipeline = pipeline_as_all(&pool).await;
    let follow_up = day(&pool).await;
    let denied = run::<Capture>(
        &ctx(&pool, &OWNER_HASH),
        robin(pipeline, 1, follow_up.clone()),
    )
    .await;
    assert_eq!(denied, Err(ActionError::Denied));
    let mut both = robin(pipeline, 2, follow_up);
    both.owner = Some(MATE);
    assert_eq!(
        run::<Capture>(&ctx(&pool, &OWNER_HASH), both).await,
        Err(ActionError::Invalid)
    );
    assert!(owners(&pool).await.is_empty());
}

/// Pipelines need company-wide scope, so create one first and narrow the grants afterwards.
async fn pipeline_as_all(pool: &PgPool) -> Uuid {
    sqlx::query("UPDATE person_grant SET scope='all'")
        .execute(pool)
        .await
        .unwrap();
    let id = pipeline(pool).await;
    sqlx::query("UPDATE person_grant SET scope='team'")
        .execute(pool)
        .await
        .unwrap();
    id
}

#[sqlx::test(migrations = "../../../migrations/core")]
async fn nobody_eligible_is_refused_without_writing(pool: PgPool) {
    fixture(&pool, "all").await;
    let pipeline = pipeline(&pool).await;
    sqlx::query("UPDATE person SET status='inactive' WHERE id<>$1")
        .bind(OWNER)
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query("DELETE FROM person_grant WHERE person_id=$1")
        .bind(OWNER)
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query("INSERT INTO person_grant (id,created_by,person_id,capability,scope) VALUES (gen_random_uuid(),$1,$1,'leads.edit','off')")
        .bind(OWNER)
        .execute(&pool)
        .await
        .unwrap();
    let refused = run::<Capture>(
        &ctx(&pool, &OWNER_HASH),
        robin(pipeline, 1, day(&pool).await),
    )
    .await;
    assert!(refused.is_err());
    assert!(owners(&pool).await.is_empty());
}
