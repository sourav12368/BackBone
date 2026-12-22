use super::*;
use crate::pipeline::{PipelineInput, Save, StageInput, StageKind};
use backbone_core::actions::run;
use sqlx::PgPool;

use crate::testing::*;

async fn today(pool: &PgPool) -> String {
    sqlx::query_scalar("SELECT to_char((now() AT TIME ZONE 'UTC')::date,'YYYY-MM-DD')")
        .fetch_one(pool)
        .await
        .unwrap()
}

async fn later(pool: &PgPool, days: i32) -> String {
    sqlx::query_scalar("SELECT to_char((now() AT TIME ZONE 'UTC')::date + $1,'YYYY-MM-DD')")
        .bind(days)
        .fetch_one(pool)
        .await
        .unwrap()
}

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

fn input(pipeline: Uuid, follow_up: String) -> CaptureInput {
    CaptureInput {
        pipeline,
        source: None,
        name: "Ann Example".into(),
        email: Some(" Ann@Example.INVALID ".into()),
        phone: Some("+44 20 7946 0018".into()),
        next_follow_up_on: follow_up,
        owner: None,
        round_robin: false,
    }
}

async fn counts(pool: &PgPool) -> (i64, i64, i64) {
    sqlx::query_as(
        "SELECT (SELECT count(*) FROM leads_lead),(SELECT count(*) FROM event),
         (SELECT count(*) FROM audit_entry)",
    )
    .fetch_one(pool)
    .await
    .unwrap()
}

#[sqlx::test(migrations = "../../../migrations/core")]
async fn capture_files_the_lead_in_the_first_stage_with_its_follow_up(pool: PgPool) {
    fixture(&pool, "all").await;
    let pipeline = pipeline(&pool).await;
    let source = run::<SourceSave>(
        &ctx(&pool, &OWNER_HASH),
        SourceInput {
            id: None,
            name: "Open day".into(),
        },
    )
    .await
    .unwrap();
    let mut wanted = input(pipeline, later(&pool, 3).await);
    wanted.source = Some(source);
    wanted.owner = Some(MATE);
    let id = run::<Capture>(&ctx(&pool, &OWNER_HASH), wanted)
        .await
        .unwrap();
    let row: (String, String, String, String, Uuid, String, String) = sqlx::query_as(
        "SELECT s.name,l.email_norm,l.phone_norm,l.status,l.owner_id,l.next_follow_up_on::text,l.email
         FROM leads_lead l JOIN leads_stage s ON s.id=l.stage_id WHERE l.id=$1",
    )
    .bind(id)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(row.0, "New");
    assert_eq!(row.1, "ann@example.invalid");
    assert_eq!(row.2, "442079460018");
    assert_eq!((row.3.as_str(), row.4), ("open", MATE));
    assert_eq!(row.5, later(&pool, 3).await);
    assert_eq!(row.6, "Ann@Example.INVALID");
    let events: Vec<(String, Uuid)> =
        sqlx::query_as("SELECT kind,subject FROM event WHERE kind='lead.created'")
            .fetch_all(&pool)
            .await
            .unwrap();
    assert_eq!(events, [("lead.created".to_owned(), id)]);
    let audits: Vec<(Uuid, String)> =
        sqlx::query_as("SELECT actor,action FROM audit_entry WHERE action='leads.lead_capture'")
            .fetch_all(&pool)
            .await
            .unwrap();
    assert_eq!(audits, [(OWNER, "leads.lead_capture".to_owned())]);
}

#[sqlx::test(migrations = "../../../migrations/core")]
async fn a_follow_up_today_is_allowed_and_yesterday_is_not(pool: PgPool) {
    fixture(&pool, "all").await;
    let pipeline = pipeline(&pool).await;
    let c = ctx(&pool, &OWNER_HASH);
    run::<Capture>(&c, input(pipeline, today(&pool).await))
        .await
        .unwrap();
    let before = counts(&pool).await;
    let refused = run::<Capture>(&c, input(pipeline, later(&pool, -1).await)).await;
    assert_eq!(refused, Err(ActionError::Invalid));
    assert_eq!(counts(&pool).await, before);
}

#[sqlx::test(migrations = "../../../migrations/core")]
async fn a_lead_needs_a_follow_up_and_a_way_to_reach_it(pool: PgPool) {
    fixture(&pool, "all").await;
    let pipeline = pipeline(&pool).await;
    let c = ctx(&pool, &OWNER_HASH);
    let day = later(&pool, 1).await;
    let mut no_contact = input(pipeline, day.clone());
    no_contact.email = Some("  ".into());
    no_contact.phone = None;
    let mut bad_email = input(pipeline, day.clone());
    bad_email.email = Some("not an address".into());
    let no_date = input(pipeline, String::new());
    for bad in [no_contact, bad_email, no_date] {
        assert_eq!(run::<Capture>(&c, bad).await, Err(ActionError::Invalid));
    }
    assert_eq!(counts(&pool).await.0, 0);
}

#[sqlx::test(migrations = "../../../migrations/core")]
async fn team_scope_refuses_an_owner_outside_the_team_without_writing(pool: PgPool) {
    fixture(&pool, "all").await;
    let pipeline = pipeline(&pool).await;
    sqlx::query("UPDATE person_grant SET scope='team' WHERE capability='leads.edit'")
        .execute(&pool)
        .await
        .unwrap();
    let before = counts(&pool).await;
    let mut wanted = input(pipeline, later(&pool, 2).await);
    wanted.owner = Some(OUTSIDER);
    let refused = run::<Capture>(&ctx(&pool, &OWNER_HASH), wanted).await;
    assert_eq!(refused, Err(ActionError::Denied));
    assert_eq!(counts(&pool).await, before);
}

#[sqlx::test(migrations = "../../../migrations/core")]
async fn another_company_and_inactive_people_are_not_found(pool: PgPool) {
    fixture(&pool, "all").await;
    let pipeline = pipeline(&pool).await;
    foreign_company(&pool).await;
    let day = later(&pool, 2).await;
    let c = ctx(&pool, &OWNER_HASH);
    let mut foreign_owner = input(pipeline, day.clone());
    foreign_owner.owner = Some(FOREIGN);
    let mut left = input(pipeline, day.clone());
    left.owner = Some(LEFT);
    for bad in [foreign_owner, left] {
        assert_eq!(run::<Capture>(&c, bad).await, Err(ActionError::NotFound));
    }
    sqlx::query("UPDATE leads_pipeline SET company_id='00000000-0000-0000-0000-0000000000a2'")
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(
        run::<Capture>(&c, input(pipeline, day)).await,
        Err(ActionError::NotFound)
    );
    assert_eq!(counts(&pool).await.0, 0);
}

#[sqlx::test(migrations = "../../../migrations/core")]
async fn a_caller_without_the_capability_is_refused(pool: PgPool) {
    fixture(&pool, "all").await;
    let pipeline = pipeline(&pool).await;
    let refused = run::<Capture>(
        &ctx(&pool, &OUTSIDER_HASH),
        input(pipeline, later(&pool, 1).await),
    )
    .await;
    assert_eq!(refused, Err(ActionError::Denied));
}

#[sqlx::test(migrations = "../../../migrations/core")]
async fn sources_are_unique_per_company_and_need_company_wide_scope(pool: PgPool) {
    fixture(&pool, "all").await;
    let c = ctx(&pool, &OWNER_HASH);
    let id = run::<SourceSave>(
        &c,
        SourceInput {
            id: None,
            name: "Open day".into(),
        },
    )
    .await
    .unwrap();
    let again = run::<SourceSave>(
        &c,
        SourceInput {
            id: None,
            name: "open DAY".into(),
        },
    )
    .await;
    assert_eq!(again, Err(ActionError::Conflict));
    run::<SourceSave>(
        &c,
        SourceInput {
            id: Some(id),
            name: "Open evening".into(),
        },
    )
    .await
    .unwrap();
    sqlx::query("UPDATE person_grant SET scope='team' WHERE capability='leads.edit'")
        .execute(&pool)
        .await
        .unwrap();
    let denied = run::<SourceSave>(
        &c,
        SourceInput {
            id: None,
            name: "Referral".into(),
        },
    )
    .await;
    assert_eq!(denied, Err(ActionError::Denied));
}

#[sqlx::test(migrations = "../../../migrations/core")]
async fn a_stage_that_holds_a_lead_cannot_be_removed(pool: PgPool) {
    fixture(&pool, "all").await;
    let pipeline = pipeline(&pool).await;
    run::<Capture>(
        &ctx(&pool, &OWNER_HASH),
        input(pipeline, later(&pool, 1).await),
    )
    .await
    .unwrap();
    let rows: Vec<(String, Uuid)> =
        sqlx::query_as("SELECT name,id FROM leads_stage WHERE pipeline_id=$1")
            .bind(pipeline)
            .fetch_all(&pool)
            .await
            .unwrap();
    let id_of = |n: &str| rows.iter().find(|r| r.0 == n).unwrap().1;
    let stage = |name: &str, kind| StageInput {
        id: Some(id_of(name)),
        name: name.into(),
        kind,
    };
    // Drop "New", which holds the lead.
    let without_new = PipelineInput {
        id: Some(pipeline),
        name: "Weddings".into(),
        stages: vec![
            StageInput {
                id: None,
                name: "Fresh".into(),
                kind: StageKind::Open,
            },
            stage("Booked", StageKind::Won),
            stage("Not now", StageKind::Lost),
        ],
    };
    let refused = run::<Save>(&ctx(&pool, &OWNER_HASH), without_new).await;
    assert_eq!(refused, Err(ActionError::Conflict));
    let still: i64 = sqlx::query_scalar("SELECT count(*) FROM leads_stage WHERE pipeline_id=$1")
        .bind(pipeline)
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(still, 3);
}
