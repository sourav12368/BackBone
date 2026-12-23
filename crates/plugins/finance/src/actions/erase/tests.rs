use super::*;
use crate::actions::customer::{CustomerInput, Save as CustomerSave};
use crate::actions::invoice::Issue;
use crate::actions::send::{Send, SendInput};
use crate::actions::tests::{draft_invoice, issue, new_customer};
use crate::queries::customer_export;
use crate::testing::*;
use backbone_core::actions::run;
use sqlx::PgPool;

fn erase(customer: Uuid, name: &str) -> EraseInput {
    EraseInput {
        customer,
        confirm_name: name.into(),
    }
}

async fn count(pool: &PgPool, sql: &str) -> i64 {
    sqlx::query_scalar(sqlx::AssertSqlSafe(sql.to_owned()))
        .fetch_one(pool)
        .await
        .unwrap()
}

/// A customer with an issued invoice, one sent email and one still waiting, a draft invoice
/// and a recurring template.
async fn busy_customer(pool: &PgPool) -> (Uuid, Uuid, Uuid) {
    let c = new_customer(pool, &OWNER_HASH, "Acme Ltd").await;
    sqlx::query(
        "UPDATE finance_customer SET email = 'bills@example.invalid', address = '1 Test Street',
         vat_number = 'GB123456789' WHERE id = $1",
    )
    .bind(c)
    .execute(pool)
    .await
    .unwrap();
    let issued = draft_invoice(pool, &OWNER_HASH, c).await;
    run::<Issue>(&ctx(pool, &OWNER_HASH), issue(issued, "2099-01-31"))
        .await
        .unwrap();
    for _ in 0..2 {
        run::<Send>(
            &ctx(pool, &OWNER_HASH),
            SendInput {
                invoice: issued,
                to: None,
            },
        )
        .await
        .unwrap();
    }
    sqlx::query(
        "UPDATE finance_invoice_email SET status = 'sent', sent_at = now()
         WHERE id = (SELECT id FROM finance_invoice_email ORDER BY created_at LIMIT 1)",
    )
    .execute(pool)
    .await
    .unwrap();
    let draft = draft_invoice(pool, &OWNER_HASH, c).await;
    sqlx::query(
        "INSERT INTO finance_recurring (id, created_by, company_id, owner_id, customer_id, currency,
                frequency, next_run_on, anchor_day)
         VALUES (gen_random_uuid(), $1, $2, $1, $3, 'GBP', 'monthly', '2099-01-01', 1)",
    )
    .bind(OWNER)
    .bind(COMPANY)
    .bind(c)
    .execute(pool)
    .await
    .unwrap();
    (c, issued, draft)
}

#[sqlx::test(migrations = "../../../migrations/core")]
async fn erasing_clears_the_customer_and_keeps_the_issued_invoices(pool: PgPool) {
    fixture(&pool, "all").await;
    let (c, issued, _) = busy_customer(&pool).await;
    let bill_to_before: String =
        sqlx::query_scalar("SELECT bill_to FROM finance_invoice WHERE id = $1")
            .bind(issued)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert!(bill_to_before.contains("Acme Ltd") && bill_to_before.contains("1 Test Street"));

    let done = run::<Erase>(&ctx(&pool, &OWNER_HASH), erase(c, "acme ltd"))
        .await
        .unwrap();
    assert_eq!(
        done,
        Erased {
            kept_invoices: 1,
            addresses_cleared: 2
        }
    );
    let row: (String, Option<String>, String, Option<String>, bool) = sqlx::query_as(
        "SELECT name, email, address, vat_number, erased_at IS NOT NULL
         FROM finance_customer WHERE id = $1",
    )
    .bind(c)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert!(row.0.starts_with("Erased customer "));
    assert_eq!(
        (row.1, row.2.as_str(), row.3, row.4),
        (None, "", None, true)
    );
    // The invoice, its number and its bill-to copy are untouched.
    let after: (String, String) =
        sqlx::query_as("SELECT number, bill_to FROM finance_invoice WHERE id = $1")
            .bind(issued)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(after, ("INV-000001".to_owned(), bill_to_before));
    // No real address is left on any email; the waiting one fails and is kept.
    assert_eq!(
        count(
            &pool,
            "SELECT count(*) FROM finance_invoice_email WHERE to_address <> 'erased@erased.invalid'"
        )
        .await,
        0
    );
    let states: Vec<(String, Option<String>)> =
        sqlx::query_as("SELECT status, error_code FROM finance_invoice_email ORDER BY created_at")
            .fetch_all(&pool)
            .await
            .unwrap();
    assert_eq!(
        states,
        vec![
            ("sent".to_owned(), None),
            ("failed".to_owned(), Some("finance.erased".to_owned()))
        ]
    );
    // Recurring invoices stop.
    assert_eq!(
        count(&pool, "SELECT count(*) FROM finance_recurring WHERE active").await,
        0
    );
    // One event and one audit entry for the erase.
    assert_eq!(
        count(
            &pool,
            "SELECT count(*) FROM event WHERE kind = 'customer.erased'"
        )
        .await,
        1
    );
    assert_eq!(
        count(
            &pool,
            "SELECT count(*) FROM audit_entry WHERE action = 'finance.customer_erase'"
        )
        .await,
        1
    );
    // Repeating it changes nothing and says the same about what is kept.
    let again = run::<Erase>(&ctx(&pool, &OWNER_HASH), erase(c, "anything"))
        .await
        .unwrap();
    assert_eq!(again.kept_invoices, 1);
    assert_eq!(
        count(
            &pool,
            "SELECT count(*) FROM event WHERE kind = 'customer.erased'"
        )
        .await,
        1
    );
}

#[sqlx::test(migrations = "../../../migrations/core")]
async fn a_wrong_name_other_scope_and_other_companies_erase_nothing(pool: PgPool) {
    fixture(&pool, "own").await;
    foreign_company(&pool).await;
    let (c, _, _) = busy_customer(&pool).await;
    let before = count(&pool, "SELECT count(*) FROM audit_entry").await;
    assert!(matches!(
        run::<Erase>(&ctx(&pool, &OWNER_HASH), erase(c, "Someone Else")).await,
        Err(ActionError::Confirmation)
    ));
    // A colleague whose scope is own cannot erase another person's customer; nor can a
    // person with no finance grant.
    assert!(matches!(
        run::<Erase>(&ctx(&pool, &MATE_HASH), erase(c, "Acme Ltd")).await,
        Err(ActionError::Denied)
    ));
    assert!(
        run::<Erase>(&ctx(&pool, &OUTSIDER_HASH), erase(c, "Acme Ltd"))
            .await
            .is_err()
    );
    assert!(matches!(
        run::<Erase>(
            &ctx(&pool, &OWNER_HASH),
            erase(FOREIGN_CUSTOMER, "Foreign customer")
        )
        .await,
        Err(ActionError::NotFound)
    ));
    assert_eq!(
        count(&pool, "SELECT count(*) FROM audit_entry").await,
        before
    );
    assert_eq!(
        count(
            &pool,
            "SELECT count(*) FROM finance_customer WHERE erased_at IS NOT NULL"
        )
        .await,
        0
    );
}

#[sqlx::test(migrations = "../../../migrations/core")]
async fn an_erased_customer_cannot_be_edited_billed_or_given_new_documents(pool: PgPool) {
    fixture(&pool, "all").await;
    let (c, _, draft) = busy_customer(&pool).await;
    run::<Erase>(&ctx(&pool, &OWNER_HASH), erase(c, "Acme Ltd"))
        .await
        .unwrap();
    assert!(matches!(
        run::<CustomerSave>(
            &ctx(&pool, &OWNER_HASH),
            CustomerInput {
                id: Some(c),
                name: "Back again".into(),
                email: None,
                address: String::new(),
                country: "GB".into(),
                vat_number: None,
                reverse_charge: false,
            }
        )
        .await,
        Err(ActionError::NotFound)
    ));
    // Issuing a draft for them is refused and does not use up a number.
    assert!(matches!(
        run::<Issue>(&ctx(&pool, &OWNER_HASH), issue(draft, "2099-02-28")).await,
        Err(ActionError::Conflict)
    ));
    assert_eq!(
        count(
            &pool,
            "SELECT count(*) FROM finance_invoice WHERE number IS NOT NULL"
        )
        .await,
        1
    );
    let next: i64 = count(&pool, "SELECT next_value FROM finance_number_counter").await;
    assert_eq!(next, 2);
}

#[sqlx::test(migrations = "../../../migrations/core")]
async fn the_export_shows_what_is_held_and_respects_scope(pool: PgPool) {
    fixture(&pool, "own").await;
    foreign_company(&pool).await;
    let (c, _, _) = busy_customer(&pool).await;
    let all = customer_export(&ctx(&pool, &OWNER_HASH), c).await.unwrap();
    assert_eq!(all["customer"]["email"], "bills@example.invalid");
    assert_eq!(all["invoices"].as_array().unwrap().len(), 2);
    assert!(
        all["invoices"][0]["bill_to"]
            .as_str()
            .unwrap()
            .contains("Acme Ltd")
    );
    assert_eq!(all["emails"].as_array().unwrap().len(), 2);
    assert!(matches!(
        customer_export(&ctx(&pool, &MATE_HASH), c).await,
        Err(ActionError::NotFound)
    ));
    assert!(matches!(
        customer_export(&ctx(&pool, &OWNER_HASH), FOREIGN_CUSTOMER).await,
        Err(ActionError::NotFound)
    ));
    run::<Erase>(&ctx(&pool, &OWNER_HASH), erase(c, "Acme Ltd"))
        .await
        .unwrap();
    let after = customer_export(&ctx(&pool, &OWNER_HASH), c).await.unwrap();
    assert!(after["customer"]["email"].is_null());
    assert_eq!(after["emails"][0]["to"], "erased@erased.invalid");
}
