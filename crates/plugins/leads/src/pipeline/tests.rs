use super::*;
use backbone_core::actions::run;
use sqlx::PgPool;

use crate::testing::*;

fn stage(name: &str, kind: StageKind) -> StageInput {
    StageInput {
        id: None,
        name: name.into(),
        kind,
    }
}

fn input(name: &str) -> PipelineInput {
    PipelineInput {
        id: None,
        name: name.into(),
        stages: vec![
            stage("New", StageKind::Open),
            stage("Quoted", StageKind::Open),
            stage("Booked", StageKind::Won),
            stage("Not now", StageKind::Lost),
        ],
    }
}

async fn counts(pool: &PgPool) -> (i64, i64, i64, i64) {
    sqlx::query_as(
        "SELECT (SELECT count(*) FROM leads_pipeline),(SELECT count(*) FROM leads_stage),
         (SELECT count(*) FROM event),(SELECT count(*) FROM audit_entry)",
    )
    .fetch_one(pool)
    .await
    .unwrap()
}

async fn stages(pool: &PgPool, id: Uuid) -> Vec<(String, i32, String)> {
    sqlx::query_as(
        "SELECT name,position,kind FROM leads_stage WHERE pipeline_id=$1 ORDER BY position",
    )
    .bind(id)
    .fetch_all(pool)
    .await
    .unwrap()
}

#[sqlx::test(migrations = "../../../migrations/core")]
async fn all_scope_saves_a_pipeline_with_named_stages(pool: PgPool) {
    fixture(&pool, "all").await;
    let id = run::<Save>(&ctx(&pool, &OWNER_HASH), input("Weddings"))
        .await
        .unwrap();
    let got = stages(&pool, id).await;
    assert_eq!(got.len(), 4);
    assert_eq!(got[1], ("Quoted".into(), 2, "open".into()));
    let events: Vec<(String, Uuid)> = sqlx::query_as("SELECT kind,subject FROM event")
        .fetch_all(&pool)
        .await
        .unwrap();
    assert_eq!(events, [("pipeline.created".to_owned(), id)]);
    let audits: Vec<(Uuid, String)> = sqlx::query_as("SELECT actor,action FROM audit_entry")
        .fetch_all(&pool)
        .await
        .unwrap();
    assert_eq!(audits, [(OWNER, "leads.pipeline_save".to_owned())]);
}

#[sqlx::test(migrations = "../../../migrations/core")]
async fn editing_renames_reorders_adds_and_removes_stages(pool: PgPool) {
    fixture(&pool, "all").await;
    let id = run::<Save>(&ctx(&pool, &OWNER_HASH), input("Weddings"))
        .await
        .unwrap();
    let ids: Vec<(String, Uuid)> =
        sqlx::query_as("SELECT name,id FROM leads_stage WHERE pipeline_id=$1")
            .bind(id)
            .fetch_all(&pool)
            .await
            .unwrap();
    let find = |n: &str| ids.iter().find(|(name, _)| name == n).unwrap().1;
    let edit = PipelineInput {
        id: Some(id),
        name: "Weddings 2027".into(),
        stages: vec![
            StageInput {
                id: Some(find("New")),
                name: "Enquiry".into(),
                kind: StageKind::Open,
            },
            stage("Site visit", StageKind::Open),
            StageInput {
                id: Some(find("Not now")),
                name: "Not now".into(),
                kind: StageKind::Lost,
            },
            StageInput {
                id: Some(find("Booked")),
                name: "Booked".into(),
                kind: StageKind::Won,
            },
        ],
    };
    run::<Save>(&ctx(&pool, &OWNER_HASH), edit).await.unwrap();
    let got: Vec<String> = stages(&pool, id).await.into_iter().map(|s| s.0).collect();
    assert_eq!(got, ["Enquiry", "Site visit", "Not now", "Booked"]);
}

#[sqlx::test(migrations = "../../../migrations/core")]
async fn team_scope_is_refused_without_writing(pool: PgPool) {
    fixture(&pool, "team").await;
    let before = counts(&pool).await;
    let refused = run::<Save>(&ctx(&pool, &OWNER_HASH), input("Weddings")).await;
    assert_eq!(refused, Err(ActionError::Denied));
    assert_eq!(counts(&pool).await, before);
}

#[sqlx::test(migrations = "../../../migrations/core")]
async fn a_caller_without_the_capability_is_refused(pool: PgPool) {
    fixture(&pool, "all").await;
    let refused = run::<Save>(&ctx(&pool, &OUTSIDER_HASH), input("Weddings")).await;
    assert_eq!(refused, Err(ActionError::Denied));
}

#[sqlx::test(migrations = "../../../migrations/core")]
async fn invalid_pipelines_are_refused(pool: PgPool) {
    fixture(&pool, "all").await;
    let c = ctx(&pool, &OWNER_HASH);
    let mut no_lost = input("A");
    no_lost.stages.pop();
    let mut dup = input("B");
    dup.stages.push(stage("new", StageKind::Open));
    let mut starts_closed = input("C");
    starts_closed.stages.swap(0, 2);
    for bad in [no_lost, dup, starts_closed, input("  ")] {
        assert_eq!(run::<Save>(&c, bad).await, Err(ActionError::Invalid));
    }
    assert_eq!(counts(&pool).await, (0, 0, 0, 0));
}

#[sqlx::test(migrations = "../../../migrations/core")]
async fn a_duplicate_name_conflicts_and_foreign_pipelines_are_not_found(pool: PgPool) {
    fixture(&pool, "all").await;
    foreign_company(&pool).await;
    let id = run::<Save>(&ctx(&pool, &OWNER_HASH), input("Weddings"))
        .await
        .unwrap();
    assert_eq!(
        run::<Save>(&ctx(&pool, &OWNER_HASH), input("WEDDINGS")).await,
        Err(ActionError::Conflict)
    );
    sqlx::query(
        "UPDATE leads_pipeline SET company_id='00000000-0000-0000-0000-0000000000a2' WHERE id=$1",
    )
    .bind(id)
    .execute(&pool)
    .await
    .unwrap();
    let mut edit = input("Weddings");
    edit.id = Some(id);
    assert_eq!(
        run::<Save>(&ctx(&pool, &OWNER_HASH), edit).await,
        Err(ActionError::NotFound)
    );
}
