use super::*;
use crate::actions::customer::Save as CustomerSave;
use crate::actions::tests::{customer, line, new_customer};
use crate::testing::*;
use crate::totals::Currency;
use backbone_core::actions::run;
use sqlx::PgPool;

fn template(customer: Uuid, frequency: &str, next: &str) -> RecurringInput {
    RecurringInput {
        id: None,
        customer,
        currency: "GBP".into(),
        frequency: frequency.into(),
        next_run_on: next.into(),
        ends_on: None,
        active: true,
        due_in_days: 14,
        note: "Retainer".into(),
        lines: vec![
            line("Hosting", 1000, 1000, 2000),
            line("Support", 2500, 4000, 500),
        ],
    }
}

async fn save(pool: &PgPool, input: RecurringInput) -> Uuid {
    run::<Save>(&ctx(pool, &OWNER_HASH), input).await.unwrap()
}

async fn row(pool: &PgPool, id: Uuid) -> (String, bool, i64, i64, i64) {
    sqlx::query_as(
        "SELECT currency, reverse_charge, net_minor, vat_minor, gross_minor
         FROM finance_invoice WHERE recurring_id=$1",
    )
    .bind(id)
    .fetch_one(pool)
    .await
    .unwrap()
}

async fn go(pool: &PgPool, on: &str) -> u32 {
    run::<Run>(
        &ctx(pool, &OWNER_HASH),
        RunInput {
            on: Some(on.into()),
        },
    )
    .await
    .unwrap()
}

async fn periods(pool: &PgPool, id: Uuid) -> Vec<String> {
    sqlx::query_scalar(
        "SELECT to_char(period_on,'YYYY-MM-DD') FROM finance_invoice
         WHERE recurring_id=$1 ORDER BY period_on",
    )
    .bind(id)
    .fetch_all(pool)
    .await
    .unwrap()
}

async fn next_run(pool: &PgPool, id: Uuid) -> (String, bool) {
    sqlx::query_as(
        "SELECT to_char(next_run_on,'YYYY-MM-DD'), active FROM finance_recurring WHERE id=$1",
    )
    .bind(id)
    .fetch_one(pool)
    .await
    .unwrap()
}

async fn counts(pool: &PgPool) -> (i64, i64, i64, i64) {
    sqlx::query_as(
        "SELECT (SELECT count(*) FROM finance_recurring)+(SELECT count(*) FROM finance_invoice),
                (SELECT count(*) FROM finance_recurring_line)+(SELECT count(*) FROM finance_invoice_line),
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
async fn saving_a_template_writes_one_event_and_one_audit_entry(pool: PgPool) {
    fixture(&pool, "own").await;
    let c = new_customer(&pool, &OWNER_HASH, "Acme Ltd").await;
    let before = counts(&pool).await;
    let id = save(&pool, template(c, "monthly", "2019-01-31")).await;
    let after = counts(&pool).await;
    assert_eq!(
        after,
        (before.0 + 1, before.1 + 2, before.2 + 1, before.3 + 1)
    );
    assert_eq!(last_event(&pool).await, ("recurring.saved".to_owned(), id));
    // Replacing swaps the lines and keeps one row.
    let mut edit = template(c, "yearly", "2019-02-01");
    edit.id = Some(id);
    edit.lines = vec![line("Only", 1000, 500, 0)];
    run::<Save>(&ctx(&pool, &OWNER_HASH), edit).await.unwrap();
    let row: (String, i64, i32) = sqlx::query_as(
        "SELECT frequency, (SELECT count(*) FROM finance_recurring_line WHERE recurring_id=r.id), anchor_day
         FROM finance_recurring r WHERE id=$1",
    )
    .bind(id)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(row, ("yearly".to_owned(), 1, 1));
}

#[sqlx::test(migrations = "../../../migrations/core")]
async fn templates_refuse_without_writes(pool: PgPool) {
    fixture(&pool, "own").await;
    foreign_company(&pool).await;
    let c = new_customer(&pool, &OWNER_HASH, "Acme Ltd").await;
    save(&pool, template(c, "monthly", "2019-01-01")).await;
    let before = counts(&pool).await;
    let save_as = |hash: &'static [u8; 32], input| {
        let pool = pool.clone();
        async move { run::<Save>(&ctx(&pool, hash), input).await }
    };
    // No grant.
    assert_eq!(
        save_as(&OUTSIDER_HASH, template(c, "monthly", "2019-01-01")).await,
        Err(ActionError::Denied)
    );
    // Own scope: a team mate neither uses my customer nor edits my template.
    assert_eq!(
        save_as(&MATE_HASH, template(c, "monthly", "2019-01-01")).await,
        Err(ActionError::Denied)
    );
    // Another company's customer and template do not exist for us.
    assert_eq!(
        save_as(
            &OWNER_HASH,
            template(FOREIGN_CUSTOMER, "monthly", "2019-01-01")
        )
        .await,
        Err(ActionError::NotFound)
    );
    let mut edit = template(c, "monthly", "2019-01-01");
    edit.id = Some(Uuid::from_u128(0x99));
    assert_eq!(save_as(&OWNER_HASH, edit).await, Err(ActionError::NotFound));
    assert_eq!(counts(&pool).await, before);
    // Bad input.
    let mut bad = template(c, "weekly", "2019-01-01");
    assert_eq!(
        save_as(&OWNER_HASH, bad.clone()).await,
        Err(ActionError::Invalid)
    );
    bad = template(c, "monthly", "2019-02-30");
    assert_eq!(save_as(&OWNER_HASH, bad).await, Err(ActionError::Invalid));
    let mut bad = template(c, "monthly", "2019-02-01");
    bad.ends_on = Some("2019-01-31".into());
    assert_eq!(save_as(&OWNER_HASH, bad).await, Err(ActionError::Invalid));
    let mut bad = template(c, "monthly", "2019-02-01");
    bad.due_in_days = 121;
    assert_eq!(save_as(&OWNER_HASH, bad).await, Err(ActionError::Invalid));
    let mut bad = template(c, "monthly", "2019-02-01");
    bad.currency = "USD".into();
    assert_eq!(save_as(&OWNER_HASH, bad).await, Err(ActionError::Invalid));
    let mut bad = template(c, "monthly", "2019-02-01");
    bad.lines.clear();
    assert_eq!(save_as(&OWNER_HASH, bad).await, Err(ActionError::Invalid));
    assert_eq!(counts(&pool).await, before);
}

#[sqlx::test(migrations = "../../../migrations/core")]
async fn run_refuses_without_writes_and_never_crosses_scope_or_company(pool: PgPool) {
    fixture(&pool, "own").await;
    foreign_company(&pool).await;
    let c = new_customer(&pool, &OWNER_HASH, "Acme Ltd").await;
    let id = save(&pool, template(c, "monthly", "2019-01-01")).await;
    // A template of another company that is also due.
    sqlx::raw_sql(
        "INSERT INTO finance_recurring (id,created_by,company_id,owner_id,customer_id,currency,frequency,next_run_on,anchor_day)
         VALUES ('00000000-0000-0000-0000-0000000000f1','00000000-0000-0000-0000-000000000021',
                 '00000000-0000-0000-0000-0000000000a2','00000000-0000-0000-0000-000000000021',
                 '00000000-0000-0000-0000-0000000000e1','GBP','monthly','2019-01-01',1)",
    )
    .execute(&pool)
    .await
    .unwrap();
    let before = counts(&pool).await;
    let none = run::<Run>(&ctx(&pool, &OUTSIDER_HASH), RunInput::default()).await;
    assert_eq!(none, Err(ActionError::Denied));
    let bad = run::<Run>(
        &ctx(&pool, &OWNER_HASH),
        RunInput {
            on: Some("2019-13-01".into()),
        },
    )
    .await;
    assert_eq!(bad, Err(ActionError::Invalid));
    assert_eq!(counts(&pool).await, before);
    // Own scope: a team mate with the grant runs, but my template is not theirs.
    let before = counts(&pool).await;
    let made = run::<Run>(
        &ctx(&pool, &MATE_HASH),
        RunInput {
            on: Some("2019-06-01".into()),
        },
    )
    .await
    .unwrap();
    assert_eq!(made, 0);
    assert!(periods(&pool, id).await.is_empty());
    // Nothing created: no event, but the run still leaves its one audit entry.
    let after = counts(&pool).await;
    assert_eq!(after, (before.0, before.1, before.2, before.3 + 1));
    // The owner's run creates only the owner's company's invoices.
    assert_eq!(go(&pool, "2019-01-01").await, 1);
    let foreign: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM finance_invoice WHERE company_id='00000000-0000-0000-0000-0000000000a2'",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(foreign, 0);
}

#[sqlx::test(migrations = "../../../migrations/core")]
async fn a_run_creates_a_draft_with_one_event_and_one_audit_entry(pool: PgPool) {
    fixture(&pool, "own").await;
    let c = new_customer(&pool, &OWNER_HASH, "Acme Ltd").await;
    let id = save(&pool, template(c, "monthly", "2019-01-15")).await;
    // Not due yet: a clean run with no event.
    let before = counts(&pool).await;
    assert_eq!(go(&pool, "2019-01-14").await, 0);
    let after = counts(&pool).await;
    assert_eq!((after.0, after.1, after.2), (before.0, before.1, before.2));
    assert_eq!(after.3, before.3 + 1);

    let before = counts(&pool).await;
    assert_eq!(go(&pool, "2019-01-15").await, 1);
    let after = counts(&pool).await;
    assert_eq!(
        after,
        (before.0 + 1, before.1 + 2, before.2 + 1, before.3 + 1)
    );
    let (kind, subject) = last_event(&pool).await;
    assert_eq!(kind, "invoice.generated");
    let inv: (Uuid, String, String, Option<String>, Option<String>, String, String) = sqlx::query_as(
        "SELECT id, kind, status, number, to_char(due_on,'YYYY-MM-DD'), note, to_char(period_on,'YYYY-MM-DD')
         FROM finance_invoice WHERE recurring_id=$1",
    )
    .bind(id)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(inv.0, subject);
    assert_eq!(
        (
            inv.1.as_str(),
            inv.2.as_str(),
            inv.3,
            inv.4.as_deref(),
            inv.5.as_str(),
            inv.6.as_str()
        ),
        (
            "invoice",
            "draft",
            None,
            Some("2019-01-29"),
            "Retainer",
            "2019-01-15"
        )
    );
    assert_eq!(next_run(&pool, id).await, ("2019-02-15".to_owned(), true));
}

#[sqlx::test(migrations = "../../../migrations/core")]
async fn stepping_clamps_month_ends_without_drifting(pool: PgPool) {
    fixture(&pool, "all").await;
    let c = new_customer(&pool, &OWNER_HASH, "Acme Ltd").await;
    let monthly = save(&pool, template(c, "monthly", "2019-01-31")).await;
    let quarterly = save(&pool, template(c, "quarterly", "2019-01-31")).await;
    let yearly = save(&pool, template(c, "yearly", "2020-02-29")).await;
    assert_eq!(go(&pool, "2019-04-30").await, 6);
    assert_eq!(
        periods(&pool, monthly).await,
        ["2019-01-31", "2019-02-28", "2019-03-31", "2019-04-30"]
    );
    assert_eq!(
        periods(&pool, quarterly).await,
        ["2019-01-31", "2019-04-30"]
    );
    assert_eq!(next_run(&pool, monthly).await.0, "2019-05-31");
    assert_eq!(next_run(&pool, quarterly).await.0, "2019-07-31");
    assert!(go(&pool, "2023-03-01").await > 0);
    assert_eq!(
        periods(&pool, yearly).await,
        ["2020-02-29", "2021-02-28", "2022-02-28", "2023-02-28"]
    );
}

#[sqlx::test(migrations = "../../../migrations/core")]
async fn catch_up_creates_each_missed_period_once_capped_at_twelve(pool: PgPool) {
    fixture(&pool, "own").await;
    let c = new_customer(&pool, &OWNER_HASH, "Acme Ltd").await;
    let three = save(&pool, template(c, "monthly", "2019-01-01")).await;
    assert_eq!(go(&pool, "2019-03-10").await, 3);
    assert_eq!(
        periods(&pool, three).await,
        ["2019-01-01", "2019-02-01", "2019-03-01"]
    );
    // Running again, even for a later date that is not yet due, creates nothing.
    assert_eq!(go(&pool, "2019-03-10").await, 0);
    assert_eq!(go(&pool, "2019-03-31").await, 0);

    let many = save(&pool, template(c, "monthly", "2012-01-01")).await;
    assert_eq!(go(&pool, "2019-03-10").await, 12);
    assert_eq!(periods(&pool, many).await.len(), 12);
    assert_eq!(next_run(&pool, many).await.0, "2013-01-01");
    assert_eq!(go(&pool, "2019-03-10").await, 12);
    assert_eq!(periods(&pool, many).await.len(), 24);
}

#[sqlx::test(migrations = "../../../migrations/core")]
async fn running_twice_creates_nothing_the_second_time(pool: PgPool) {
    fixture(&pool, "own").await;
    let c = new_customer(&pool, &OWNER_HASH, "Acme Ltd").await;
    let id = save(&pool, template(c, "monthly", "2019-01-01")).await;
    assert_eq!(go(&pool, "2019-01-01").await, 1);
    let before = counts(&pool).await;
    assert_eq!(go(&pool, "2019-01-01").await, 0);
    let after = counts(&pool).await;
    assert_eq!((after.0, after.1, after.2), (before.0, before.1, before.2));
    // Even if the template is rewound, the unique period keeps the old invoice alone.
    let mut rewind = template(c, "monthly", "2019-01-01");
    rewind.id = Some(id);
    run::<Save>(&ctx(&pool, &OWNER_HASH), rewind).await.unwrap();
    assert_eq!(go(&pool, "2019-01-01").await, 0);
    assert_eq!(periods(&pool, id).await, ["2019-01-01"]);
    assert_eq!(next_run(&pool, id).await.0, "2019-02-01");
}

#[sqlx::test(migrations = "../../../migrations/core")]
async fn two_runs_at_once_create_each_period_once(pool: PgPool) {
    fixture(&pool, "own").await;
    let c = new_customer(&pool, &OWNER_HASH, "Acme Ltd").await;
    let mut ids = Vec::new();
    for _ in 0..3 {
        ids.push(save(&pool, template(c, "monthly", "2019-01-01")).await);
    }
    let a = ctx(&pool, &OWNER_HASH);
    let b = ctx(&pool, &OWNER_HASH);
    let input = || RunInput {
        on: Some("2019-03-01".into()),
    };
    let (x, y) = tokio::join!(run::<Run>(&a, input()), run::<Run>(&b, input()));
    let total = x.unwrap() + y.unwrap();
    // Every template is handled by exactly one of the two runs.
    assert_eq!(total, 9);
    for id in ids {
        assert_eq!(
            periods(&pool, id).await,
            ["2019-01-01", "2019-02-01", "2019-03-01"]
        );
    }
}

#[sqlx::test(migrations = "../../../migrations/core")]
async fn ends_on_deactivates_and_a_paused_template_is_ignored(pool: PgPool) {
    fixture(&pool, "own").await;
    let c = new_customer(&pool, &OWNER_HASH, "Acme Ltd").await;
    let mut ending = template(c, "monthly", "2019-01-01");
    ending.ends_on = Some("2019-02-15".into());
    let ending = save(&pool, ending).await;
    let mut paused = template(c, "monthly", "2019-01-01");
    paused.active = false;
    let paused = save(&pool, paused).await;
    assert_eq!(go(&pool, "2019-12-31").await, 2);
    assert_eq!(periods(&pool, ending).await, ["2019-01-01", "2019-02-01"]);
    assert_eq!(
        next_run(&pool, ending).await,
        ("2019-03-01".to_owned(), false)
    );
    assert!(periods(&pool, paused).await.is_empty());
    assert_eq!(
        next_run(&pool, paused).await,
        ("2019-01-01".to_owned(), false)
    );
    assert_eq!(go(&pool, "2020-12-31").await, 0);
}

#[sqlx::test(migrations = "../../../migrations/core")]
async fn totals_match_compute_and_eur_or_reverse_charge_customers_pay_no_vat(pool: PgPool) {
    fixture(&pool, "own").await;
    let normal = new_customer(&pool, &OWNER_HASH, "Acme Ltd").await;
    let rc = run::<CustomerSave>(&ctx(&pool, &OWNER_HASH), customer("Reverse Ltd", true))
        .await
        .unwrap();
    let gbp = save(&pool, template(normal, "monthly", "2019-01-01")).await;
    let mut eur = template(rc, "monthly", "2019-01-01");
    eur.currency = "EUR".into();
    let eur = save(&pool, eur).await;
    let mut eur_plain = template(normal, "monthly", "2019-01-01");
    eur_plain.currency = "EUR".into();
    let eur_plain = save(&pool, eur_plain).await;
    assert_eq!(go(&pool, "2019-01-01").await, 3);
    let t = template(normal, "monthly", "2019-01-01");
    let expect = compute(Currency::Gbp, &t.lines, false).unwrap();
    assert_eq!(
        row(&pool, gbp).await,
        (
            "GBP".to_owned(),
            false,
            expect.net_minor,
            expect.vat_minor,
            expect.gross_minor
        )
    );
    assert!(expect.vat_minor > 0);
    let none = compute(Currency::Eur, &t.lines, true).unwrap();
    let r = row(&pool, eur).await;
    assert_eq!(
        r,
        ("EUR".to_owned(), true, none.net_minor, 0, none.gross_minor)
    );
    let r = row(&pool, eur_plain).await;
    assert_eq!(r.0, "EUR");
    assert_eq!(r.3, expect.vat_minor);
    // Line rows carry the per-line totals, and they sum to the invoice.
    let sum: (i64, i64) = sqlx::query_as(
        "SELECT sum(l.net_minor)::bigint, sum(l.vat_minor)::bigint FROM finance_invoice_line l
         JOIN finance_invoice i ON i.id=l.invoice_id WHERE i.recurring_id=$1",
    )
    .bind(gbp)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(sum, (expect.net_minor, expect.vat_minor));
    // The customer's flag is read at generation time, not copied into the template.
    sqlx::query("UPDATE finance_customer SET reverse_charge=true WHERE id=$1")
        .bind(normal)
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(go(&pool, "2019-02-01").await, 3);
    let latest: i64 = sqlx::query_scalar(
        "SELECT vat_minor FROM finance_invoice WHERE recurring_id=$1 AND period_on='2019-02-01'",
    )
    .bind(gbp)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(latest, 0);
}

#[sqlx::test(migrations = "../../../migrations/core")]
async fn the_app_role_can_run_and_save_with_its_column_grants(pool: PgPool) {
    fixture(&pool, "own").await;
    let c = new_customer(&pool, &OWNER_HASH, "Acme Ltd").await;
    let app = as_app(&pool).await;
    let id = run::<Save>(
        &ctx(&app, &OWNER_HASH),
        template(c, "monthly", "2019-01-01"),
    )
    .await
    .unwrap();
    let mut edit = template(c, "monthly", "2019-01-01");
    edit.id = Some(id);
    run::<Save>(&ctx(&app, &OWNER_HASH), edit).await.unwrap();
    let made = run::<Run>(
        &ctx(&app, &OWNER_HASH),
        RunInput {
            on: Some("2019-02-01".into()),
        },
    )
    .await
    .unwrap();
    assert_eq!(made, 2);
}

#[sqlx::test(migrations = "../../../migrations/core")]
async fn a_run_date_in_the_future_is_refused_without_writes(pool: PgPool) {
    fixture(&pool, "all").await;
    let before = counts(&pool).await;
    let tomorrow: String = sqlx::query_scalar("SELECT (current_date + 2)::text")
        .fetch_one(&pool)
        .await
        .unwrap();
    let out = run::<Run>(&ctx(&pool, &OWNER_HASH), RunInput { on: Some(tomorrow) }).await;
    assert_eq!(out, Err(ActionError::Invalid));
    assert_eq!(counts(&pool).await, before);
}
