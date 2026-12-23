//! The unattended runs (decision 0046): no session, every company, each row's own owner.
use super::payment::{OverdueMarkDue, PaymentInput, Record};
use super::recurring::{RecurringInput, RunDue, Save};
use crate::actions::invoice::Issue;
use crate::actions::tests::{draft_invoice, issue, line, new_customer};
use crate::testing::*;
use backbone_core::actions::{ActionError, run, run_system};
use sqlx::PgPool;
use uuid::Uuid;

async fn this_month(pool: &PgPool) -> String {
    sqlx::query_scalar(
        "SELECT to_char(date_trunc('month', now() AT TIME ZONE 'UTC'), 'YYYY-MM-DD')",
    )
    .fetch_one(pool)
    .await
    .unwrap()
}

fn template(customer: Uuid, next: &str) -> RecurringInput {
    RecurringInput {
        id: None,
        customer,
        currency: "GBP".into(),
        frequency: "monthly".into(),
        next_run_on: next.into(),
        ends_on: None,
        active: true,
        due_in_days: 14,
        note: String::new(),
        lines: vec![line("Hosting", 1000, 1000, 2000)],
    }
}

async fn count(pool: &PgPool, sql: &str) -> i64 {
    sqlx::query_scalar(sqlx::AssertSqlSafe(sql.to_owned()))
        .fetch_one(pool)
        .await
        .unwrap()
}

#[sqlx::test(migrations = "../../../migrations/core")]
async fn the_due_run_serves_every_company_once_with_no_session(pool: PgPool) {
    fixture(&pool, "all").await;
    foreign_company(&pool).await;
    let month = this_month(&pool).await;
    let c = new_customer(&pool, &OWNER_HASH, "Acme Ltd").await;
    let due = run::<Save>(&ctx(&pool, &OWNER_HASH), template(c, &month))
        .await
        .unwrap();
    // Not due yet, and paused: both are left alone.
    run::<Save>(&ctx(&pool, &OWNER_HASH), template(c, "2099-01-01"))
        .await
        .unwrap();
    let mut paused = template(c, &month);
    paused.active = false;
    run::<Save>(&ctx(&pool, &OWNER_HASH), paused).await.unwrap();
    // The other company's template, written straight into the tables.
    let theirs = Uuid::from_u128(0xf1);
    sqlx::query(
        "INSERT INTO finance_recurring (id, created_by, company_id, owner_id, customer_id, currency,
                frequency, next_run_on, anchor_day)
         VALUES ($1, $2, '00000000-0000-0000-0000-0000000000a2', $2, $3, 'GBP', 'monthly',
                $4::text::date, 1)",
    )
    .bind(theirs)
    .bind(FOREIGN)
    .bind(FOREIGN_CUSTOMER)
    .bind(&month)
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO finance_recurring_line (id, created_by, recurring_id, position, description,
                quantity_milli, unit_price_minor, vat_bp)
         VALUES (gen_random_uuid(), $2, $1, 0, 'Theirs', 1000, 500, 0)",
    )
    .bind(theirs)
    .bind(FOREIGN)
    .execute(&pool)
    .await
    .unwrap();

    assert_eq!(
        run_system::<RunDue>(&pool, Default::default())
            .await
            .unwrap(),
        2
    );
    // Each invoice is in its own company, owned and created by that template's owner.
    let mine: (Uuid, Uuid, Uuid) = sqlx::query_as(
        "SELECT company_id, owner_id, created_by FROM finance_invoice WHERE recurring_id = $1",
    )
    .bind(due)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(mine, (COMPANY, OWNER, OWNER));
    let other: (Uuid, Uuid, Uuid) = sqlx::query_as(
        "SELECT company_id, owner_id, created_by FROM finance_invoice WHERE recurring_id = $1",
    )
    .bind(theirs)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(other, (Uuid::from_u128(0xa2), FOREIGN, FOREIGN));
    assert_eq!(
        count(&pool, "SELECT count(*) FROM finance_invoice").await,
        2
    );
    assert_eq!(
        count(
            &pool,
            "SELECT count(*) FROM audit_entry WHERE action = 'finance.recurring_run_due'"
        )
        .await,
        1
    );
    // A second run finds nothing due and makes nothing.
    assert_eq!(
        run_system::<RunDue>(&pool, Default::default())
            .await
            .unwrap(),
        0
    );
    assert_eq!(
        count(&pool, "SELECT count(*) FROM finance_invoice").await,
        2
    );
    // With the plugin switched off the run is refused.
    sqlx::query("UPDATE plugin_state SET enabled = false WHERE plugin = 'finance'")
        .execute(&pool)
        .await
        .unwrap();
    assert!(matches!(
        run_system::<RunDue>(&pool, Default::default()).await,
        Err(ActionError::PluginDisabled)
    ));
}

#[sqlx::test(migrations = "../../../migrations/core")]
async fn the_overdue_run_announces_each_invoice_once(pool: PgPool) {
    fixture(&pool, "all").await;
    let c = new_customer(&pool, &OWNER_HASH, "Acme Ltd").await;
    let mut ids = Vec::new();
    for _ in 0..3 {
        let id = draft_invoice(&pool, &OWNER_HASH, c).await;
        run::<Issue>(&ctx(&pool, &OWNER_HASH), issue(id, "2099-01-31"))
            .await
            .unwrap();
        ids.push(id);
    }
    // Two become overdue; one of those is then paid in full.
    sqlx::raw_sql("ALTER TABLE finance_invoice DISABLE TRIGGER finance_invoice_frozen")
        .execute(&pool)
        .await
        .unwrap();
    for id in &ids[..2] {
        sqlx::query("UPDATE finance_invoice SET due_on = '2020-01-31' WHERE id = $1")
            .bind(id)
            .execute(&pool)
            .await
            .unwrap();
    }
    sqlx::raw_sql("ALTER TABLE finance_invoice ENABLE TRIGGER finance_invoice_frozen")
        .execute(&pool)
        .await
        .unwrap();
    let today: String =
        sqlx::query_scalar("SELECT to_char(now() AT TIME ZONE 'UTC', 'YYYY-MM-DD')")
            .fetch_one(&pool)
            .await
            .unwrap();
    run::<Record>(
        &ctx(&pool, &OWNER_HASH),
        PaymentInput {
            invoice: ids[1],
            paid_on: today,
            amount_minor: 1200,
            method: "Bank".into(),
            reference: String::new(),
        },
    )
    .await
    .unwrap();

    assert_eq!(
        run_system::<OverdueMarkDue>(&pool, Default::default())
            .await
            .unwrap(),
        1
    );
    let marked: (Uuid, Uuid) =
        sqlx::query_as("SELECT invoice_id, created_by FROM finance_invoice_overdue")
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(marked, (ids[0], OWNER));
    let event: (String, Uuid) = sqlx::query_as(
        "SELECT kind, subject FROM event WHERE kind = 'invoice.overdue' ORDER BY created_at DESC LIMIT 1",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(event, ("invoice.overdue".to_owned(), ids[0]));
    // Running again announces nothing new.
    assert_eq!(
        run_system::<OverdueMarkDue>(&pool, Default::default())
            .await
            .unwrap(),
        0
    );
}
