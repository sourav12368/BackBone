use super::*;
use crate::actions::tests::{draft_invoice, new_customer};
use crate::testing::*;
use sqlx::PgPool;

fn cells(screen: &Screen) -> Vec<Vec<Cell>> {
    screen
        .blocks
        .iter()
        .find_map(|b| match b {
            Block::Table { rows, .. } => Some(rows.clone()),
            _ => None,
        })
        .unwrap()
}

#[sqlx::test(migrations = "../../../migrations/core")]
async fn invoices_and_customers_list_what_the_caller_may_see(pool: PgPool) {
    fixture(&pool, "own").await;
    let c = new_customer(&pool, &OWNER_HASH, "Acme Ltd").await;
    draft_invoice(&pool, &OWNER_HASH, c).await;
    let own = invoices(&ctx(&pool, &OWNER_HASH), "").await.unwrap();
    let rows = cells(&own);
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0][0], Cell::Label("finance-draft-number"));
    assert_eq!(rows[0][2], Cell::Text("£12.00".into()));
    assert_eq!(
        cells(&invoices(&ctx(&pool, &OWNER_HASH), "paid").await.unwrap()).len(),
        0
    );
    let named = customers(&ctx(&pool, &OWNER_HASH)).await.unwrap();
    assert_eq!(cells(&named)[0][0], Cell::Text("Acme Ltd".into()));
    // A team mate on own scope sees none of it.
    assert!(cells(&invoices(&ctx(&pool, &MATE_HASH), "").await.unwrap()).is_empty());
    assert!(cells(&customers(&ctx(&pool, &MATE_HASH)).await.unwrap()).is_empty());
}

#[sqlx::test(migrations = "../../../migrations/core")]
async fn unknown_pages_and_filters_are_refused_and_no_grant_is_denied(pool: PgPool) {
    fixture(&pool, "own").await;
    assert_eq!(filter_for("nonsense").err(), Some(ActionError::Invalid));
    assert!(matches!(
        screen(&ctx(&pool, &OWNER_HASH), "nope").await,
        Err(ActionError::NotFound)
    ));
    assert!(matches!(
        screen(&ctx(&pool, &OUTSIDER_HASH), "").await,
        Err(ActionError::Denied)
    ));
}
