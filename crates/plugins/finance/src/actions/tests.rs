use super::customer::{CustomerInput, Save as CustomerSave};
use super::estimate::{Convert, ConvertInput, EstimateInput, Save as EstimateSave};
use super::invoice::{Credit, CreditInput, InvoiceInput, Issue, IssueInput, Save as InvoiceSave};
use super::*;
use crate::testing::*;
use backbone_core::actions::run;
use sqlx::PgPool;

pub(crate) fn customer(name: &str, reverse_charge: bool) -> CustomerInput {
    CustomerInput {
        id: None,
        name: name.into(),
        email: Some("bills@example.invalid".into()),
        address: "1 Test Street\nTestville".into(),
        country: "GB".into(),
        vat_number: Some("GB123456789".into()),
        reverse_charge,
    }
}

pub(crate) fn line(description: &str, qty: i64, price: i64, vat_bp: u32) -> LineInput {
    LineInput {
        description: description.into(),
        quantity_milli: qty,
        unit_price_minor: price,
        vat_bp,
    }
}

pub(crate) fn estimate(customer: Uuid, currency: &str, lines: Vec<LineInput>) -> EstimateInput {
    EstimateInput {
        id: None,
        customer,
        currency: currency.into(),
        valid_until: Some("2027-03-01".into()),
        note: String::new(),
        lines,
    }
}

pub(crate) async fn new_customer(pool: &PgPool, hash: &'static [u8; 32], name: &str) -> Uuid {
    run::<CustomerSave>(&ctx(pool, hash), customer(name, false))
        .await
        .unwrap()
}

/// A draft invoice with one £10.00 line at 20% VAT, via an estimate.
pub(crate) async fn draft_invoice(pool: &PgPool, hash: &'static [u8; 32], c: Uuid) -> Uuid {
    let e = run::<EstimateSave>(
        &ctx(pool, hash),
        estimate(c, "GBP", vec![line("Work", 1000, 1000, 2000)]),
    )
    .await
    .unwrap();
    run::<Convert>(&ctx(pool, hash), ConvertInput { estimate: e })
        .await
        .unwrap()
}

pub(crate) async fn counts(pool: &PgPool) -> (i64, i64, i64) {
    sqlx::query_as(
        "SELECT (SELECT count(*) FROM finance_customer)+(SELECT count(*) FROM finance_estimate)
                +(SELECT count(*) FROM finance_invoice),
                (SELECT count(*) FROM event),(SELECT count(*) FROM audit_entry)",
    )
    .fetch_one(pool)
    .await
    .unwrap()
}

async fn last_event(pool: &PgPool) -> (String, Uuid) {
    sqlx::query_as("SELECT kind,subject FROM event ORDER BY created_at DESC, id DESC LIMIT 1")
        .fetch_one(pool)
        .await
        .unwrap()
}

#[sqlx::test(migrations = "../../../migrations/core")]
async fn saving_a_customer_writes_one_event_and_one_audit_entry(pool: PgPool) {
    fixture(&pool, "own").await;
    let before = counts(&pool).await;
    let id = new_customer(&pool, &OWNER_HASH, "Acme Ltd").await;
    assert_eq!(
        counts(&pool).await,
        (before.0 + 1, before.1 + 1, before.2 + 1)
    );
    assert_eq!(last_event(&pool).await, ("customer.saved".to_owned(), id));
    let mut edit = customer("Acme Limited", true);
    edit.id = Some(id);
    run::<CustomerSave>(&ctx(&pool, &OWNER_HASH), edit)
        .await
        .unwrap();
    let row: (String, bool) =
        sqlx::query_as("SELECT name, reverse_charge FROM finance_customer WHERE id=$1")
            .bind(id)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(row, ("Acme Limited".to_owned(), true));
}

#[sqlx::test(migrations = "../../../migrations/core")]
async fn customers_respect_scope_company_and_validation_without_writes(pool: PgPool) {
    fixture(&pool, "own").await;
    foreign_company(&pool).await;
    let id = new_customer(&pool, &OWNER_HASH, "Acme Ltd").await;
    let before = counts(&pool).await;
    // No grant at all.
    let none = run::<CustomerSave>(&ctx(&pool, &OUTSIDER_HASH), customer("X", false)).await;
    assert_eq!(none, Err(ActionError::Denied));
    // Own scope: a team mate may not edit someone else's customer.
    let mut edit = customer("Changed", false);
    edit.id = Some(id);
    let mate = run::<CustomerSave>(&ctx(&pool, &MATE_HASH), edit).await;
    assert_eq!(mate, Err(ActionError::Denied));
    // Another company's customer is not found, not "denied".
    let mut other = customer("Changed", false);
    other.id = Some(FOREIGN_CUSTOMER);
    assert_eq!(
        run::<CustomerSave>(&ctx(&pool, &OWNER_HASH), other).await,
        Err(ActionError::NotFound)
    );
    // Duplicate name (any case) and bad input.
    assert_eq!(
        run::<CustomerSave>(&ctx(&pool, &MATE_HASH), customer("ACME LTD", false)).await,
        Err(ActionError::Conflict)
    );
    let mut bad = customer("Bad", false);
    bad.country = "gb".into();
    assert_eq!(
        run::<CustomerSave>(&ctx(&pool, &OWNER_HASH), bad).await,
        Err(ActionError::Invalid)
    );
    assert_eq!(counts(&pool).await, before);
}

#[sqlx::test(migrations = "../../../migrations/core")]
async fn team_scope_lets_a_team_mate_edit_and_all_scope_everyone(pool: PgPool) {
    fixture(&pool, "team").await;
    let id = new_customer(&pool, &OWNER_HASH, "Acme Ltd").await;
    let mut edit = customer("Acme Two", false);
    edit.id = Some(id);
    run::<CustomerSave>(&ctx(&pool, &MATE_HASH), edit)
        .await
        .unwrap();
}

#[sqlx::test(migrations = "../../../migrations/core")]
async fn gbp_and_eur_estimates_store_per_line_vat_and_convert_to_a_draft_invoice(pool: PgPool) {
    fixture(&pool, "all").await;
    let c = new_customer(&pool, &OWNER_HASH, "Acme Ltd").await;
    let gbp = run::<EstimateSave>(
        &ctx(&pool, &OWNER_HASH),
        estimate(
            c,
            "GBP",
            vec![
                line("A", 3000, 1999, 2000),
                line("B", 1500, 4750, 500),
                line("C", 1000, 99, 0),
            ],
        ),
    )
    .await
    .unwrap();
    let totals: (i64, i64, i64) =
        sqlx::query_as("SELECT net_minor,vat_minor,gross_minor FROM finance_estimate WHERE id=$1")
            .bind(gbp)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(totals, (13221, 1555, 14776));
    let eur = run::<EstimateSave>(
        &ctx(&pool, &OWNER_HASH),
        estimate(c, "EUR", vec![line("D", 1000, 1010, 2500)]),
    )
    .await
    .unwrap();
    let totals: (String, i64, i64, i64) = sqlx::query_as(
        "SELECT currency,net_minor,vat_minor,gross_minor FROM finance_estimate WHERE id=$1",
    )
    .bind(eur)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(totals, ("EUR".to_owned(), 1010, 253, 1263));

    let before = counts(&pool).await;
    let invoice = run::<Convert>(&ctx(&pool, &OWNER_HASH), ConvertInput { estimate: gbp })
        .await
        .unwrap();
    assert_eq!(
        counts(&pool).await,
        (before.0 + 1, before.1 + 1, before.2 + 1)
    );
    assert_eq!(
        last_event(&pool).await,
        ("estimate.converted".to_owned(), gbp)
    );
    let inv: (String, Option<String>, i64, i64, i64, i64) = sqlx::query_as(
        "SELECT status, number, net_minor, vat_minor, gross_minor,
                (SELECT count(*) FROM finance_invoice_line WHERE invoice_id=i.id)
         FROM finance_invoice i WHERE id=$1",
    )
    .bind(invoice)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(inv, ("draft".to_owned(), None, 13221, 1555, 14776, 3));
    // Once only, and a converted estimate can no longer be edited.
    let again = run::<Convert>(&ctx(&pool, &OWNER_HASH), ConvertInput { estimate: gbp }).await;
    assert_eq!(again, Err(ActionError::Conflict));
    let mut edit = estimate(c, "GBP", vec![line("A", 1000, 1, 0)]);
    edit.id = Some(gbp);
    assert_eq!(
        run::<EstimateSave>(&ctx(&pool, &OWNER_HASH), edit).await,
        Err(ActionError::Conflict)
    );
    assert_eq!(
        counts(&pool).await,
        (before.0 + 1, before.1 + 1, before.2 + 1)
    );
}

#[sqlx::test(migrations = "../../../migrations/core")]
async fn reverse_charge_customers_get_no_vat_and_bad_estimates_are_refused(pool: PgPool) {
    fixture(&pool, "all").await;
    let c = run::<CustomerSave>(&ctx(&pool, &OWNER_HASH), customer("Dublin Co", true))
        .await
        .unwrap();
    let e = run::<EstimateSave>(
        &ctx(&pool, &OWNER_HASH),
        estimate(c, "EUR", vec![line("Work", 2000, 5000, 2000)]),
    )
    .await
    .unwrap();
    let row: (i64, i64, bool) = sqlx::query_as(
        "SELECT net_minor,vat_minor,reverse_charge FROM finance_estimate WHERE id=$1",
    )
    .bind(e)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(row, (10000, 0, true));
    let before = counts(&pool).await;
    for bad in [
        estimate(c, "USD", vec![line("x", 1000, 1, 0)]),
        estimate(c, "GBP", vec![]),
        estimate(c, "GBP", vec![line("", 1000, 1, 0)]),
        estimate(c, "GBP", vec![line("x", -1, 1, 0)]),
    ] {
        assert_eq!(
            run::<EstimateSave>(&ctx(&pool, &OWNER_HASH), bad).await,
            Err(ActionError::Invalid)
        );
    }
    assert_eq!(
        run::<EstimateSave>(
            &ctx(&pool, &OWNER_HASH),
            estimate(FOREIGN_CUSTOMER, "GBP", vec![line("x", 1000, 1, 0)])
        )
        .await,
        Err(ActionError::NotFound)
    );
    assert_eq!(counts(&pool).await, before);
}

pub(crate) fn issue(id: Uuid, due: &str) -> IssueInput {
    IssueInput {
        id,
        due_on: due.into(),
    }
}

#[sqlx::test(migrations = "../../../migrations/core")]
async fn issuing_numbers_invoices_in_order_and_refuses_a_second_issue(pool: PgPool) {
    fixture(&pool, "all").await;
    let c = new_customer(&pool, &OWNER_HASH, "Acme Ltd").await;
    let a = draft_invoice(&pool, &OWNER_HASH, c).await;
    let b = draft_invoice(&pool, &OWNER_HASH, c).await;
    let before = counts(&pool).await;
    assert_eq!(
        run::<Issue>(&ctx(&pool, &OWNER_HASH), issue(a, "2099-01-31"))
            .await
            .unwrap(),
        "INV-000001"
    );
    assert_eq!(counts(&pool).await, (before.0, before.1 + 1, before.2 + 1));
    assert_eq!(last_event(&pool).await, ("invoice.issued".to_owned(), a));
    assert_eq!(
        run::<Issue>(&ctx(&pool, &OWNER_HASH), issue(b, "2099-01-31"))
            .await
            .unwrap(),
        "INV-000002"
    );
    // The same invoice cannot be issued twice, so its number cannot be reused.
    let before = counts(&pool).await;
    assert_eq!(
        run::<Issue>(&ctx(&pool, &OWNER_HASH), issue(a, "2099-01-31")).await,
        Err(ActionError::Conflict)
    );
    assert_eq!(counts(&pool).await, before);
    let bill: String = sqlx::query_scalar("SELECT bill_to FROM finance_invoice WHERE id=$1")
        .bind(a)
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(bill, "Acme Ltd\n1 Test Street\nTestville\nVAT GB123456789");
}

#[sqlx::test(migrations = "../../../migrations/core")]
async fn a_refused_issue_does_not_use_up_a_number(pool: PgPool) {
    fixture(&pool, "all").await;
    let c = new_customer(&pool, &OWNER_HASH, "Acme Ltd").await;
    let a = draft_invoice(&pool, &OWNER_HASH, c).await;
    // Due before today is refused and rolled back whole.
    assert_eq!(
        run::<Issue>(&ctx(&pool, &OWNER_HASH), issue(a, "2000-01-01")).await,
        Err(ActionError::Invalid)
    );
    assert_eq!(
        run::<Issue>(&ctx(&pool, &OWNER_HASH), issue(a, "2099-01-31"))
            .await
            .unwrap(),
        "INV-000001"
    );
}

#[sqlx::test(migrations = "../../../migrations/core")]
async fn concurrent_issues_never_share_a_number(pool: PgPool) {
    fixture(&pool, "all").await;
    let c = new_customer(&pool, &OWNER_HASH, "Acme Ltd").await;
    let mut drafts = Vec::new();
    for _ in 0..8 {
        drafts.push(draft_invoice(&pool, &OWNER_HASH, c).await);
    }
    let mut tasks = Vec::new();
    for id in drafts {
        let pool = pool.clone();
        tasks.push(tokio::spawn(async move {
            run::<Issue>(&ctx(&pool, &OWNER_HASH), issue(id, "2099-01-31"))
                .await
                .unwrap()
        }));
    }
    let mut numbers = Vec::new();
    for t in tasks {
        numbers.push(t.await.unwrap());
    }
    numbers.sort();
    let expected: Vec<String> = (1..=8).map(|n| format!("INV-{n:06}")).collect();
    assert_eq!(numbers, expected);
}

#[sqlx::test(migrations = "../../../migrations/core")]
async fn the_same_invoice_issued_at_once_is_issued_exactly_once(pool: PgPool) {
    fixture(&pool, "all").await;
    let c = new_customer(&pool, &OWNER_HASH, "Acme Ltd").await;
    let a = draft_invoice(&pool, &OWNER_HASH, c).await;
    let (p1, p2) = (pool.clone(), pool.clone());
    let one =
        tokio::spawn(
            async move { run::<Issue>(&ctx(&p1, &OWNER_HASH), issue(a, "2099-01-31")).await },
        );
    let two =
        tokio::spawn(
            async move { run::<Issue>(&ctx(&p2, &OWNER_HASH), issue(a, "2099-01-31")).await },
        );
    let results = [one.await.unwrap(), two.await.unwrap()];
    assert_eq!(results.iter().filter(|r| r.is_ok()).count(), 1);
    let used: i64 = sqlx::query_scalar("SELECT next_value FROM finance_number_counter")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(used, 2);
}

#[sqlx::test(migrations = "../../../migrations/core")]
async fn an_issued_invoice_cannot_be_edited_by_action_or_by_sql(pool: PgPool) {
    fixture(&pool, "all").await;
    let c = new_customer(&pool, &OWNER_HASH, "Acme Ltd").await;
    let a = draft_invoice(&pool, &OWNER_HASH, c).await;
    let edit = |id| InvoiceInput {
        id,
        note: "Thanks".into(),
        lines: vec![line("Changed", 1000, 5000, 2000)],
    };
    // A draft can be edited.
    run::<InvoiceSave>(&ctx(&pool, &OWNER_HASH), edit(a))
        .await
        .unwrap();
    let gross: i64 = sqlx::query_scalar("SELECT gross_minor FROM finance_invoice WHERE id=$1")
        .bind(a)
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(gross, 6000);
    run::<Issue>(&ctx(&pool, &OWNER_HASH), issue(a, "2099-01-31"))
        .await
        .unwrap();
    let before = counts(&pool).await;
    assert_eq!(
        run::<InvoiceSave>(&ctx(&pool, &OWNER_HASH), edit(a)).await,
        Err(ActionError::Conflict)
    );
    assert_eq!(counts(&pool).await, before);
    // Even around the action layer the database refuses.
    for sql in [
        "UPDATE finance_invoice SET note='x'",
        "DELETE FROM finance_invoice",
        "UPDATE finance_invoice_line SET description='x'",
        "DELETE FROM finance_invoice_line",
        "INSERT INTO finance_invoice_line (id,created_by,invoice_id,position,description,quantity_milli,unit_price_minor,vat_bp,net_minor,vat_minor)
         SELECT gen_random_uuid(),created_by,id,9,'x',1,1,0,1,0 FROM finance_invoice",
    ] {
        let err = sqlx::query(sql).execute(&pool).await.unwrap_err().to_string();
        assert!(err.contains("finance.invoice_issued"), "{sql}: {err}");
    }
}

#[sqlx::test(migrations = "../../../migrations/core")]
async fn a_credit_record_reverses_an_issued_invoice_once(pool: PgPool) {
    fixture(&pool, "all").await;
    let c = new_customer(&pool, &OWNER_HASH, "Acme Ltd").await;
    let a = draft_invoice(&pool, &OWNER_HASH, c).await;
    // A draft cannot be credited.
    assert_eq!(
        run::<Credit>(&ctx(&pool, &OWNER_HASH), CreditInput { invoice: a }).await,
        Err(ActionError::Conflict)
    );
    run::<Issue>(&ctx(&pool, &OWNER_HASH), issue(a, "2099-01-31"))
        .await
        .unwrap();
    let before = counts(&pool).await;
    let credit = run::<Credit>(&ctx(&pool, &OWNER_HASH), CreditInput { invoice: a })
        .await
        .unwrap();
    assert_eq!(
        counts(&pool).await,
        (before.0 + 1, before.1 + 1, before.2 + 1)
    );
    assert_eq!(last_event(&pool).await, ("invoice.credited".to_owned(), a));
    let row: (String, String, i64, i64, i64, Uuid, i64) = sqlx::query_as(
        "SELECT kind, number, net_minor, vat_minor, gross_minor, credits_invoice_id,
                (SELECT sum(net_minor)::bigint FROM finance_invoice_line WHERE invoice_id=i.id)
         FROM finance_invoice i WHERE id=$1",
    )
    .bind(credit)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(
        row,
        (
            "credit".into(),
            "CN-000001".into(),
            -1000,
            -200,
            -1200,
            a,
            -1000
        )
    );
    let before = counts(&pool).await;
    assert_eq!(
        run::<Credit>(&ctx(&pool, &OWNER_HASH), CreditInput { invoice: a }).await,
        Err(ActionError::Conflict)
    );
    // A credit record cannot itself be credited, and nobody outside scope may credit.
    assert_eq!(
        run::<Credit>(&ctx(&pool, &OWNER_HASH), CreditInput { invoice: credit }).await,
        Err(ActionError::Conflict)
    );
    assert_eq!(counts(&pool).await, before);
}

#[sqlx::test(migrations = "../../../migrations/core")]
async fn issuing_and_crediting_respect_scope_and_company(pool: PgPool) {
    fixture(&pool, "own").await;
    foreign_company(&pool).await;
    let c = new_customer(&pool, &OWNER_HASH, "Acme Ltd").await;
    let a = draft_invoice(&pool, &OWNER_HASH, c).await;
    let before = counts(&pool).await;
    assert_eq!(
        run::<Issue>(&ctx(&pool, &MATE_HASH), issue(a, "2099-01-31")).await,
        Err(ActionError::Denied)
    );
    assert_eq!(
        run::<Issue>(&ctx(&pool, &OUTSIDER_HASH), issue(a, "2099-01-31")).await,
        Err(ActionError::Denied)
    );
    assert_eq!(
        run::<Issue>(
            &ctx(&pool, &OWNER_HASH),
            issue(Uuid::now_v7(), "2099-01-31")
        )
        .await,
        Err(ActionError::NotFound)
    );
    assert_eq!(counts(&pool).await, before);
}

/// The whole flow with only the narrow rights `deploy/init-app.sh` gives the app role.
#[sqlx::test(migrations = "../../../migrations/core")]
async fn the_flow_works_with_the_least_privilege_app_role(pool: PgPool) {
    fixture(&pool, "all").await;
    let app = as_app(&pool).await;
    let c = new_customer(&app, &OWNER_HASH, "Acme Ltd").await;
    let a = draft_invoice(&app, &OWNER_HASH, c).await;
    run::<InvoiceSave>(
        &ctx(&app, &OWNER_HASH),
        InvoiceInput {
            id: a,
            note: String::new(),
            lines: vec![line("Work", 1000, 1000, 2000), line("More", 1000, 500, 0)],
        },
    )
    .await
    .unwrap();
    assert_eq!(
        run::<Issue>(&ctx(&app, &OWNER_HASH), issue(a, "2099-01-31"))
            .await
            .unwrap(),
        "INV-000001"
    );
    run::<Credit>(&ctx(&app, &OWNER_HASH), CreditInput { invoice: a })
        .await
        .unwrap();
    for sql in [
        "DELETE FROM finance_invoice",
        "UPDATE finance_invoice SET net_minor = 0",
        "UPDATE finance_number_counter SET kind = 'credit'",
        "UPDATE finance_number_counter SET next_value = 1",
        "INSERT INTO finance_number_counter (company_id, kind) VALUES (gen_random_uuid(), 'invoice')",
    ] {
        assert!(sqlx::query(sql).execute(&app).await.is_err(), "{sql}");
    }
}
