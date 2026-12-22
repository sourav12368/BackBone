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
    assert!(matches!(&rows[0][0], Cell::Link { to, .. } if to.starts_with("invoice/")));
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

#[test]
fn typed_amounts_become_exact_minor_units() {
    assert_eq!(decimal("12.50", 2), Ok(1250));
    assert_eq!(decimal("12", 2), Ok(1200));
    assert_eq!(decimal("0.5", 3), Ok(500));
    assert_eq!(decimal(" 2.125 ", 3), Ok(2125));
    for bad in [
        "",
        "-1",
        "1.234",
        "1,5",
        "abc",
        ".5",
        "1e3",
        "99999999999999999999",
    ] {
        assert_eq!(decimal(bad, 2), Err(ActionError::Invalid), "{bad}");
    }
    assert_eq!(decimal_text(1500, 3), "1.5");
    assert_eq!(decimal_text(2000, 2), "20");
    assert_eq!(decimal_text(1050, 2), "10.5");
}

fn form(fields: &[(&str, &str)]) -> Vec<(String, String)> {
    fields
        .iter()
        .map(|(k, v)| ((*k).into(), (*v).into()))
        .collect()
}

#[sqlx::test(migrations = "../../../migrations/core")]
async fn the_forms_run_the_whole_flow_through_the_actions(pool: PgPool) {
    fixture(&pool, "all").await;
    let c = ctx(&pool, &OWNER_HASH);
    let customer = act(
        &c,
        "customer_save",
        &form(&[
            ("name", "Acme Ltd"),
            ("email", "bills@example.invalid"),
            ("address", "1 Test Street"),
            ("country", "gb"),
            ("vat_number", ""),
        ]),
    )
    .await
    .unwrap();
    let est = act(
        &c,
        "estimate_save",
        &form(&[
            ("customer", &customer),
            ("currency", "GBP"),
            ("description", "Work"),
            ("quantity", "2.5"),
            ("unit_price", "10.00"),
            ("vat", "20"),
        ]),
    )
    .await
    .unwrap();
    let invoice = act(&c, "estimate_convert", &form(&[("estimate", &est)]))
        .await
        .unwrap();
    let page = invoice_page(&c, &invoice).await.unwrap();
    assert!(page.blocks.iter().any(|b| matches!(
        b,
        Block::Form {
            action: "invoice_issue",
            ..
        }
    )));
    let number = act(
        &c,
        "invoice_issue",
        &form(&[("invoice", &invoice), ("due_on", "2099-01-31")]),
    )
    .await
    .unwrap();
    assert_eq!(number, "INV-000001");
    let paid = act(
        &c,
        "payment_record",
        &form(&[
            ("invoice", &invoice),
            ("paid_on", "2020-01-01"),
            ("amount", "10.00"),
            ("method", "Bank"),
            ("reference", ""),
        ]),
    )
    .await;
    assert!(paid.is_ok(), "{paid:?}");
    let page = invoice_page(&c, &invoice).await.unwrap();
    assert!(page.blocks.iter().any(|b| matches!(
        b,
        Block::Form {
            action: "payment_record",
            ..
        }
    )));
    assert!(page.blocks.iter().any(|b| matches!(
        b,
        Block::Form {
            action: "invoice_credit",
            ..
        }
    )));
    assert_eq!(act(&c, "overdue_mark", &[]).await.unwrap(), "0");
    assert_eq!(act(&c, "recurring_run", &[]).await.unwrap(), "0");
    let screen = estimates(&c).await.unwrap();
    assert!(
        !screen
            .blocks
            .iter()
            .any(|b| matches!(b, Block::Form { .. }))
    );
    assert!(matches!(
        estimate_form(&c).await.unwrap().blocks[2],
        Block::Form { .. }
    ));
}

#[sqlx::test(migrations = "../../../migrations/core")]
async fn forms_refuse_bad_input_unknown_actions_and_missing_grants(pool: PgPool) {
    fixture(&pool, "own").await;
    let c = ctx(&pool, &OWNER_HASH);
    assert_eq!(act(&c, "nope", &[]).await, Err(ActionError::NotFound));
    assert_eq!(
        act(&c, "invoice_issue", &form(&[("invoice", "not-an-id")])).await,
        Err(ActionError::Invalid)
    );
    assert_eq!(
        act(
            &c,
            "invoice_issue",
            &form(&[("invoice", "x"), ("invoice", "y")])
        )
        .await,
        Err(ActionError::Invalid)
    );
    let denied = ctx(&pool, &OUTSIDER_HASH);
    assert_eq!(
        act(
            &denied,
            "customer_save",
            &form(&[("name", "X"), ("country", "GB")])
        )
        .await,
        Err(ActionError::Denied)
    );
    assert!(matches!(
        invoice_page(&c, "zzz").await,
        Err(ActionError::NotFound)
    ));
}
