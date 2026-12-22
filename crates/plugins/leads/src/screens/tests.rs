use super::*;
use crate::testing::*;
use sqlx::PgPool;

#[sqlx::test(migrations = "../../../migrations/core")]
async fn radar_shows_overdue_leads_to_those_allowed_and_refuses_others(pool: PgPool) {
    fixture(&pool, "all").await;
    let lead = open_lead(&pool, "Ann Example", MATE, 1).await;
    sqlx::query("UPDATE leads_lead SET next_follow_up_on=next_follow_up_on-5 WHERE id=$1")
        .bind(lead)
        .execute(&pool)
        .await
        .unwrap();
    let shown = screen(&ctx(&pool, &MATE_HASH), "").await.unwrap();
    assert_eq!(shown.title, "leads-title");
    let Some(Block::Table { rows, .. }) = shown.blocks.into_iter().nth(1) else {
        panic!("no table");
    };
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0][0], Cell::Text("Ann Example".into()));
    assert_eq!(rows[0][3], Cell::Label("leads-state-overdue"));
    assert!(screen(&ctx(&pool, &OUTSIDER_HASH), "").await.is_err());
    assert!(matches!(
        screen(&ctx(&pool, &MATE_HASH), "nowhere").await,
        Err(ActionError::NotFound)
    ));
}
