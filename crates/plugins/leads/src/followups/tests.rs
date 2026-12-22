use super::*;
use crate::reassign::{Reassign, ReassignInput};
use crate::testing::*;
use backbone_core::actions::run;
use sqlx::PgPool;

#[sqlx::test(migrations = "../../../migrations/core")]
async fn a_new_lead_is_on_its_owners_list_and_only_theirs(pool: PgPool) {
    fixture(&pool, "all").await;
    let lead = open_lead(&pool, "Ann Example", MATE, 0).await;
    let mate = due(&ctx(&pool, &MATE_HASH), 0).await.unwrap();
    assert_eq!(mate.len(), 1);
    assert_eq!(mate[0].lead, lead);
    assert!(!mate[0].overdue);
    // The person who filed it, though their scope covers it, does not own it.
    assert!(due(&ctx(&pool, &OWNER_HASH), 7).await.unwrap().is_empty());
}

#[sqlx::test(migrations = "../../../migrations/core")]
async fn only_follow_ups_inside_the_window_show_and_overdue_comes_first(pool: PgPool) {
    fixture(&pool, "all").await;
    open_lead(&pool, "Later Lead", MATE, 3).await;
    open_lead(&pool, "Far Lead", MATE, 20).await;
    let soon = open_lead(&pool, "Due Today", MATE, 0).await;
    let c = ctx(&pool, &MATE_HASH);
    let rows = due(&c, 3).await.unwrap();
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[0].lead, soon);
    sqlx::query("UPDATE leads_lead SET next_follow_up_on=next_follow_up_on-5 WHERE id=$1")
        .bind(soon)
        .execute(&pool)
        .await
        .unwrap();
    let rows = due(&c, 3).await.unwrap();
    assert!(rows[0].overdue && rows[0].lead == soon);
    assert!(matches!(due(&c, 99).await, Err(ActionError::Invalid)));
}

#[sqlx::test(migrations = "../../../migrations/core")]
async fn a_reassigned_lead_moves_to_the_new_owners_list_at_once(pool: PgPool) {
    fixture(&pool, "all").await;
    let lead = open_lead(&pool, "Ann Example", MATE, 0).await;
    run::<Reassign>(
        &ctx(&pool, &OWNER_HASH),
        ReassignInput { lead, owner: OWNER },
    )
    .await
    .unwrap();
    assert!(due(&ctx(&pool, &MATE_HASH), 7).await.unwrap().is_empty());
    let now = due(&ctx(&pool, &OWNER_HASH), 7).await.unwrap();
    assert_eq!(now.len(), 1);
    assert_eq!(now[0].lead, lead);
}

#[sqlx::test(migrations = "../../../migrations/core")]
async fn closed_leads_other_companies_and_missing_access_never_show(pool: PgPool) {
    fixture(&pool, "all").await;
    let lead = open_lead(&pool, "Ann Example", MATE, 0).await;
    assert!(due(&ctx(&pool, &OUTSIDER_HASH), 7).await.is_err());
    sqlx::query(
        "UPDATE leads_lead SET status='lost', next_follow_up_on=NULL,
            stage_id=(SELECT id FROM leads_stage WHERE kind='lost' LIMIT 1) WHERE id=$1",
    )
    .bind(lead)
    .execute(&pool)
    .await
    .unwrap();
    assert!(due(&ctx(&pool, &MATE_HASH), 7).await.unwrap().is_empty());
}
