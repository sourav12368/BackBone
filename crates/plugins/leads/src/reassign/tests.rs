use super::*;
use crate::testing::*;
use backbone_core::actions::run;
use sqlx::PgPool;

async fn counts(pool: &PgPool) -> (i64, i64) {
    (
        sqlx::query_scalar("SELECT count(*) FROM event WHERE kind='lead.reassigned'")
            .fetch_one(pool)
            .await
            .unwrap(),
        sqlx::query_scalar("SELECT count(*) FROM audit_entry WHERE action='leads.lead_reassign'")
            .fetch_one(pool)
            .await
            .unwrap(),
    )
}

async fn owner_of(pool: &PgPool, lead: Uuid) -> Uuid {
    sqlx::query_scalar("SELECT owner_id FROM leads_lead WHERE id=$1")
        .bind(lead)
        .fetch_one(pool)
        .await
        .unwrap()
}

#[sqlx::test(migrations = "../../../migrations/core")]
async fn a_lead_is_handed_over_with_one_event_and_one_audit_entry(pool: PgPool) {
    fixture(&pool, "all").await;
    let lead = open_lead(&pool, "Ann Example", MATE, 1).await;
    run::<Reassign>(
        &ctx(&pool, &OWNER_HASH),
        ReassignInput { lead, owner: OWNER },
    )
    .await
    .unwrap();
    assert_eq!(owner_of(&pool, lead).await, OWNER);
    assert_eq!(counts(&pool).await, (1, 1));
}

#[sqlx::test(migrations = "../../../migrations/core")]
async fn refusals_write_nothing(pool: PgPool) {
    fixture(&pool, "all").await;
    let lead = open_lead(&pool, "Ann Example", MATE, 1).await;
    let c = ctx(&pool, &OWNER_HASH);
    assert!(matches!(
        run::<Reassign>(&c, ReassignInput { lead, owner: MATE }).await,
        Err(ActionError::Conflict)
    ));
    assert!(matches!(
        run::<Reassign>(
            &c,
            ReassignInput {
                lead: Uuid::from_u128(0x98),
                owner: OWNER
            }
        )
        .await,
        Err(ActionError::NotFound)
    ));
    // Someone who left, and someone who does not exist, cannot receive a lead.
    for owner in [LEFT, Uuid::from_u128(0x99)] {
        assert!(
            run::<Reassign>(&c, ReassignInput { lead, owner })
                .await
                .is_err()
        );
    }
    assert_eq!(owner_of(&pool, lead).await, MATE);
    assert_eq!(counts(&pool).await, (0, 0));
}

#[sqlx::test(migrations = "../../../migrations/core")]
async fn own_scope_cannot_hand_over_someone_elses_lead_or_to_someone_else(pool: PgPool) {
    fixture(&pool, "all").await;
    let lead = open_lead(&pool, "Ann Example", OWNER, 1).await;
    sqlx::query("UPDATE person_grant SET scope='own' WHERE capability='leads.edit'")
        .execute(&pool)
        .await
        .unwrap();
    let got = run::<Reassign>(&ctx(&pool, &MATE_HASH), ReassignInput { lead, owner: MATE }).await;
    assert!(matches!(got, Err(ActionError::Denied)));
    let got = run::<Reassign>(
        &ctx(&pool, &OWNER_HASH),
        ReassignInput { lead, owner: MATE },
    )
    .await;
    assert!(matches!(got, Err(ActionError::Denied)));
    assert_eq!(owner_of(&pool, lead).await, OWNER);
    assert_eq!(counts(&pool).await, (0, 0));
}

#[sqlx::test(migrations = "../../../migrations/core")]
async fn a_merged_lead_and_a_foreign_company_are_refused(pool: PgPool) {
    fixture(&pool, "all").await;
    foreign_company(&pool).await;
    let kept = open_lead(&pool, "Ann Kept", MATE, 1).await;
    let gone = open_lead(&pool, "Ann Gone", MATE, 1).await;
    sqlx::query(
        "UPDATE leads_lead SET status='merged', merged_into=$1, next_follow_up_on=NULL WHERE id=$2",
    )
    .bind(kept)
    .bind(gone)
    .execute(&pool)
    .await
    .unwrap();
    let c = ctx(&pool, &OWNER_HASH);
    assert!(matches!(
        run::<Reassign>(
            &c,
            ReassignInput {
                lead: gone,
                owner: OWNER
            }
        )
        .await,
        Err(ActionError::Conflict)
    ));
    assert!(matches!(
        run::<Reassign>(
            &c,
            ReassignInput {
                lead: kept,
                owner: FOREIGN
            }
        )
        .await,
        Err(ActionError::Denied | ActionError::Invalid)
    ));
    assert_eq!(counts(&pool).await, (0, 0));
}
