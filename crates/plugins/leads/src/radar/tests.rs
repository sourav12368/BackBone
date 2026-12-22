use super::*;
use crate::testing::*;
use sqlx::PgPool;

/// Insert a lead directly, so the fixture can place dates in the past.
async fn put(pool: &PgPool, id: u128, owner: Uuid, created_days_ago: i32, follow_up_in: i32) {
    let stage: (Uuid, Uuid) =
        sqlx::query_as("SELECT pipeline_id,id FROM leads_stage WHERE kind='open' LIMIT 1")
            .fetch_one(pool)
            .await
            .unwrap();
    sqlx::query(
        "INSERT INTO leads_lead (id,created_by,company_id,pipeline_id,stage_id,owner_id,name,email,
            email_norm,next_follow_up_on,created_at)
         VALUES ($1,$2,'00000000-0000-0000-0000-0000000000a1',$3,$4,$5,$6,'a@example.invalid',
            'a@example.invalid',(now() AT TIME ZONE 'UTC')::date + $7,now() - ($8 * interval '1 day'))",
    )
    .bind(Uuid::from_u128(id))
    .bind(OWNER)
    .bind(stage.0)
    .bind(stage.1)
    .bind(owner)
    .bind(format!("Lead {id}"))
    .bind(follow_up_in)
    .bind(created_days_ago)
    .execute(pool)
    .await
    .unwrap();
}

#[sqlx::test(migrations = "../../../migrations/core")]
async fn overdue_and_cold_open_leads_are_listed_and_fresh_ones_are_not(pool: PgPool) {
    fixture(&pool, "all").await;
    seed_pipeline(&pool).await;
    put(&pool, 1, OWNER, 1, 2).await; // fresh, follow-up ahead
    put(&pool, 2, OWNER, 3, -1).await; // follow-up overdue by a day
    put(&pool, 3, MATE, 20, 5).await; // never contacted for 20 days
    let rows = radar(&ctx(&pool, &OWNER_HASH)).await.unwrap();
    let ids: Vec<(u128, bool, bool)> = rows
        .iter()
        .map(|r| (r.lead.as_u128(), r.overdue, r.cold))
        .collect();
    assert_eq!(ids, [(2, true, false), (3, false, true)]);
}

#[sqlx::test(migrations = "../../../migrations/core")]
async fn a_recent_contact_warms_a_lead_and_closed_leads_never_appear(pool: PgPool) {
    fixture(&pool, "all").await;
    seed_pipeline(&pool).await;
    put(&pool, 1, OWNER, 30, 5).await;
    put(&pool, 2, OWNER, 30, 5).await;
    sqlx::query(
        "INSERT INTO leads_contact (id,created_by,lead_id,kind,note,happened_on)
         VALUES (gen_random_uuid(),$1,$2,'call','Rang',(now() AT TIME ZONE 'UTC')::date - 2)",
    )
    .bind(OWNER)
    .bind(Uuid::from_u128(1))
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query("UPDATE leads_lead SET status='lost', next_follow_up_on=NULL WHERE id=$1")
        .bind(Uuid::from_u128(2))
        .execute(&pool)
        .await
        .unwrap();
    assert!(radar(&ctx(&pool, &OWNER_HASH)).await.unwrap().is_empty());
}

#[sqlx::test(migrations = "../../../migrations/core")]
async fn each_caller_sees_only_what_their_scope_covers(pool: PgPool) {
    fixture(&pool, "all").await;
    seed_pipeline(&pool).await;
    put(&pool, 1, OWNER, 1, -3).await;
    put(&pool, 2, MATE, 1, -3).await;
    put(&pool, 3, OUTSIDER, 1, -3).await;
    sqlx::query("UPDATE person_grant SET scope='own' WHERE capability='leads.view'")
        .execute(&pool)
        .await
        .unwrap();
    let own: Vec<u128> = radar(&ctx(&pool, &MATE_HASH))
        .await
        .unwrap()
        .iter()
        .map(|r| r.lead.as_u128())
        .collect();
    assert_eq!(own, [2]);
    sqlx::query("UPDATE person_grant SET scope='team' WHERE capability='leads.view'")
        .execute(&pool)
        .await
        .unwrap();
    let mut team: Vec<u128> = radar(&ctx(&pool, &OWNER_HASH))
        .await
        .unwrap()
        .iter()
        .map(|r| r.lead.as_u128())
        .collect();
    team.sort();
    assert_eq!(team, [1, 2]);
}

#[sqlx::test(migrations = "../../../migrations/core")]
async fn another_company_never_shows_and_no_capability_is_refused(pool: PgPool) {
    fixture(&pool, "all").await;
    seed_pipeline(&pool).await;
    put(&pool, 1, OWNER, 1, -3).await;
    foreign_company(&pool).await;
    sqlx::query("UPDATE leads_lead SET company_id='00000000-0000-0000-0000-0000000000a2'")
        .execute(&pool)
        .await
        .unwrap();
    assert!(radar(&ctx(&pool, &OWNER_HASH)).await.unwrap().is_empty());
    assert_eq!(
        radar(&ctx(&pool, &OUTSIDER_HASH)).await,
        Err(ActionError::Denied)
    );
}

async fn seed_pipeline(pool: &PgPool) {
    use crate::pipeline::{PipelineInput, Save, StageInput, StageKind};
    let stage = |name: &str, kind| StageInput {
        id: None,
        name: name.into(),
        kind,
    };
    backbone_core::actions::run::<Save>(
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
    .unwrap();
}
