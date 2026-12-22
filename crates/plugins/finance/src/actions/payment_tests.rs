use super::invoice::{Credit, CreditInput, Issue, IssueInput};
use super::payment::{OverdueInput, OverdueMark, PaymentInput, Record};
use super::tests::{draft_invoice, new_customer};
use crate::queries::{InvoiceFilter, Status, get_balance, list_invoices};
use crate::testing::*;
use backbone_core::actions::{ActionError, run};
use sqlx::PgPool;
use uuid::Uuid;

/// An issued £12.00 invoice (£10.00 plus 20% VAT) due far in the future.
async fn issued(pool: &PgPool, hash: &'static [u8; 32], customer: Uuid) -> Uuid {
    let id = draft_invoice(pool, hash, customer).await;
    run::<Issue>(
        &ctx(pool, hash),
        IssueInput {
            id,
            due_on: "2099-01-31".into(),
        },
    )
    .await
    .unwrap();
    id
}

fn pay(invoice: Uuid, amount: i64) -> PaymentInput {
    PaymentInput {
        invoice,
        paid_on: "2020-01-01".into(),
        amount_minor: amount,
        method: "Bank transfer".into(),
        reference: "REF-1".into(),
    }
}

async fn counts(pool: &PgPool) -> (i64, i64, i64) {
    sqlx::query_as(
        "SELECT (SELECT count(*) FROM finance_payment),
                (SELECT count(*) FROM event),(SELECT count(*) FROM audit_entry)",
    )
    .fetch_one(pool)
    .await
    .unwrap()
}

/// Issued invoices are frozen by a trigger; tests that need a past due date lift it.
async fn set_due(pool: &PgPool, id: Uuid, due_sql: &str) {
    sqlx::raw_sql("ALTER TABLE finance_invoice DISABLE TRIGGER finance_invoice_frozen")
        .execute(pool)
        .await
        .unwrap();
    sqlx::query(sqlx::AssertSqlSafe(format!(
        "UPDATE finance_invoice SET due_on = {due_sql} WHERE id = $1"
    )))
    .bind(id)
    .execute(pool)
    .await
    .unwrap();
    sqlx::raw_sql("ALTER TABLE finance_invoice ENABLE TRIGGER finance_invoice_frozen")
        .execute(pool)
        .await
        .unwrap();
}

#[sqlx::test(migrations = "../../../migrations/core")]
async fn a_payment_writes_one_event_and_one_audit_entry_and_moves_the_status(pool: PgPool) {
    fixture(&pool, "own").await;
    let c = new_customer(&pool, &OWNER_HASH, "Acme Ltd").await;
    let a = issued(&pool, &OWNER_HASH, c).await;
    let cx = ctx(&pool, &OWNER_HASH);
    let row = get_balance(&cx, a).await.unwrap();
    assert_eq!(
        (
            row.gross_minor,
            row.paid_minor,
            row.balance_minor,
            row.status.as_str()
        ),
        (1200, 0, 1200, "unpaid")
    );
    let before = counts(&pool).await;
    let p = run::<Record>(&cx, pay(a, 500)).await.unwrap();
    assert_eq!(
        counts(&pool).await,
        (before.0 + 1, before.1 + 1, before.2 + 1)
    );
    let last: (String, Uuid) =
        sqlx::query_as("SELECT kind,subject FROM event ORDER BY created_at DESC, id DESC LIMIT 1")
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(last, ("payment.received".to_owned(), p));
    let row = get_balance(&cx, a).await.unwrap();
    assert_eq!(
        (row.paid_minor, row.balance_minor, row.status.as_str()),
        (500, 700, "unpaid")
    );
    run::<Record>(&cx, pay(a, 700)).await.unwrap();
    let row = get_balance(&cx, a).await.unwrap();
    assert_eq!((row.balance_minor, row.status.as_str()), (0, "paid"));
    // Nothing left to pay.
    assert_eq!(
        run::<Record>(&cx, pay(a, 1)).await,
        Err(ActionError::Invalid)
    );
}

#[sqlx::test(migrations = "../../../migrations/core")]
async fn overpayment_and_wrong_kinds_of_invoice_are_refused_without_writes(pool: PgPool) {
    fixture(&pool, "own").await;
    let c = new_customer(&pool, &OWNER_HASH, "Acme Ltd").await;
    let cx = ctx(&pool, &OWNER_HASH);
    let a = issued(&pool, &OWNER_HASH, c).await;
    let draft = draft_invoice(&pool, &OWNER_HASH, c).await;
    let b = issued(&pool, &OWNER_HASH, c).await;
    run::<Credit>(&cx, CreditInput { invoice: b })
        .await
        .unwrap();
    let credit: Uuid =
        sqlx::query_scalar("SELECT id FROM finance_invoice WHERE credits_invoice_id=$1")
            .bind(b)
            .fetch_one(&pool)
            .await
            .unwrap();
    run::<Record>(&cx, pay(a, 1000)).await.unwrap();
    let before = counts(&pool).await;
    assert_eq!(
        run::<Record>(&cx, pay(a, 201)).await,
        Err(ActionError::Invalid)
    );
    assert_eq!(
        run::<Record>(&cx, pay(draft, 100)).await,
        Err(ActionError::Conflict)
    );
    assert_eq!(
        run::<Record>(&cx, pay(credit, 100)).await,
        Err(ActionError::Conflict)
    );
    assert_eq!(
        run::<Record>(&cx, pay(b, 100)).await,
        Err(ActionError::Conflict)
    );
    assert_eq!(counts(&pool).await, before);
    // Exactly the rest is fine.
    run::<Record>(&cx, pay(a, 200)).await.unwrap();
}

#[sqlx::test(migrations = "../../../migrations/core")]
async fn payments_respect_company_grant_scope_and_input_rules(pool: PgPool) {
    fixture(&pool, "own").await;
    foreign_company(&pool).await;
    let c = new_customer(&pool, &OWNER_HASH, "Acme Ltd").await;
    let a = issued(&pool, &OWNER_HASH, c).await;
    let foreign = Uuid::from_u128(0xf1);
    sqlx::query(
        "INSERT INTO finance_invoice (id,created_by,company_id,owner_id,customer_id,status,number,
           currency,reverse_charge,issued_on,due_on,net_minor,vat_minor,gross_minor)
         VALUES ($1,'00000000-0000-0000-0000-000000000021','00000000-0000-0000-0000-0000000000a2',
           '00000000-0000-0000-0000-000000000021','00000000-0000-0000-0000-0000000000e1','issued',
           'INV-X','GBP',false,'2026-01-01','2099-01-01',100,0,100)",
    )
    .bind(foreign)
    .execute(&pool)
    .await
    .unwrap();
    let before = counts(&pool).await;
    let owner = ctx(&pool, &OWNER_HASH);
    assert_eq!(
        run::<Record>(&owner, pay(foreign, 10)).await,
        Err(ActionError::NotFound)
    );
    assert_eq!(
        run::<Record>(&owner, pay(Uuid::from_u128(0xdead), 10)).await,
        Err(ActionError::NotFound)
    );
    assert_eq!(
        run::<Record>(&ctx(&pool, &OUTSIDER_HASH), pay(a, 10)).await,
        Err(ActionError::Denied)
    );
    // Own scope: a team mate may not pay someone else's invoice.
    assert_eq!(
        run::<Record>(&ctx(&pool, &MATE_HASH), pay(a, 10)).await,
        Err(ActionError::Denied)
    );
    let tomorrow: String =
        sqlx::query_scalar("SELECT ((now() AT TIME ZONE 'UTC')::date + 2)::text")
            .fetch_one(&pool)
            .await
            .unwrap();
    let mut bad = vec![pay(a, 0), pay(a, -5), pay(Uuid::nil(), 5)];
    for mutate in [
        |p: &mut PaymentInput| p.paid_on = "2020-13-01".into(),
        |p: &mut PaymentInput| p.paid_on = "yesterday".into(),
        |p: &mut PaymentInput| p.method = String::new(),
        |p: &mut PaymentInput| p.method = "x".repeat(41),
        |p: &mut PaymentInput| p.method = "bank\ntransfer".into(),
        |p: &mut PaymentInput| p.reference = "r".repeat(101),
        |p: &mut PaymentInput| p.reference = "a\u{7}b".into(),
    ] {
        let mut p = pay(a, 5);
        mutate(&mut p);
        bad.push(p);
    }
    let mut future = pay(a, 5);
    future.paid_on = tomorrow;
    bad.push(future);
    for p in bad {
        assert_eq!(
            run::<Record>(&owner, p.clone()).await,
            Err(ActionError::Invalid),
            "{p:?}"
        );
    }
    assert_eq!(counts(&pool).await, before);
    // An empty reference is allowed.
    let mut ok = pay(a, 5);
    ok.reference = String::new();
    run::<Record>(&owner, ok).await.unwrap();
}

#[sqlx::test(migrations = "../../../migrations/core")]
async fn two_concurrent_payments_that_overshoot_let_exactly_one_through(pool: PgPool) {
    fixture(&pool, "all").await;
    let c = new_customer(&pool, &OWNER_HASH, "Acme Ltd").await;
    let a = issued(&pool, &OWNER_HASH, c).await;
    let (p1, p2) = (pool.clone(), pool.clone());
    let one = tokio::spawn(async move { run::<Record>(&ctx(&p1, &OWNER_HASH), pay(a, 800)).await });
    let two = tokio::spawn(async move { run::<Record>(&ctx(&p2, &MATE_HASH), pay(a, 800)).await });
    let results = [one.await.unwrap(), two.await.unwrap()];
    assert_eq!(
        results.iter().filter(|r| r.is_ok()).count(),
        1,
        "{results:?}"
    );
    assert!(results.contains(&Err(ActionError::Invalid)));
    let paid: i64 = sqlx::query_scalar("SELECT sum(amount_minor)::bigint FROM finance_payment")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(paid, 800);
}

#[sqlx::test(migrations = "../../../migrations/core")]
async fn overdue_follows_the_company_timezone_and_due_today_is_not_overdue(pool: PgPool) {
    fixture(&pool, "all").await;
    sqlx::query("UPDATE company SET timezone='Europe/Helsinki'")
        .execute(&pool)
        .await
        .unwrap();
    let c = new_customer(&pool, &OWNER_HASH, "Acme Ltd").await;
    let today = "(now() AT TIME ZONE 'Europe/Helsinki')::date";
    let yesterday = issued(&pool, &OWNER_HASH, c).await;
    let due_today = issued(&pool, &OWNER_HASH, c).await;
    let tomorrow = issued(&pool, &OWNER_HASH, c).await;
    let paid_late = issued(&pool, &OWNER_HASH, c).await;
    set_due(&pool, yesterday, &format!("{today} - 1")).await;
    set_due(&pool, due_today, today).await;
    set_due(&pool, tomorrow, &format!("{today} + 1")).await;
    set_due(&pool, paid_late, &format!("{today} - 30")).await;
    let cx = ctx(&pool, &OWNER_HASH);
    run::<Record>(&cx, pay(paid_late, 1200)).await.unwrap();
    let status = |id| {
        let cx = ctx(&pool, &OWNER_HASH);
        async move { get_balance(&cx, id).await.unwrap().status }
    };
    assert_eq!(status(yesterday).await, "overdue");
    assert_eq!(status(due_today).await, "unpaid");
    assert_eq!(status(tomorrow).await, "unpaid");
    assert_eq!(status(paid_late).await, "paid");
    let overdue = list_invoices(
        &cx,
        InvoiceFilter {
            status: Some(Status::Overdue),
            customer: None,
        },
    )
    .await
    .unwrap();
    assert_eq!(
        overdue.iter().map(|r| r.id).collect::<Vec<_>>(),
        vec![yesterday]
    );
}

#[sqlx::test(migrations = "../../../migrations/core")]
async fn overdue_mark_announces_each_invoice_once_and_skips_paid_and_credited(pool: PgPool) {
    fixture(&pool, "all").await;
    let c = new_customer(&pool, &OWNER_HASH, "Acme Ltd").await;
    let cx = ctx(&pool, &OWNER_HASH);
    let late = issued(&pool, &OWNER_HASH, c).await;
    let paid = issued(&pool, &OWNER_HASH, c).await;
    let credited = issued(&pool, &OWNER_HASH, c).await;
    let fresh = issued(&pool, &OWNER_HASH, c).await;
    for id in [late, paid, credited] {
        set_due(&pool, id, "'2020-01-01'::date").await;
    }
    run::<Record>(&cx, pay(paid, 1200)).await.unwrap();
    run::<Credit>(&cx, CreditInput { invoice: credited })
        .await
        .unwrap();
    assert_eq!(run::<OverdueMark>(&cx, OverdueInput {}).await, Ok(1));
    let subjects: Vec<Uuid> =
        sqlx::query_scalar("SELECT subject FROM event WHERE kind='invoice.overdue'")
            .fetch_all(&pool)
            .await
            .unwrap();
    assert_eq!(subjects, vec![late]);
    // A second run emits nothing new.
    assert_eq!(run::<OverdueMark>(&cx, OverdueInput {}).await, Ok(0));
    let n: i64 = sqlx::query_scalar("SELECT count(*) FROM event WHERE kind='invoice.overdue'")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(n, 1);
    // A later invoice that becomes overdue is announced on its own.
    set_due(&pool, fresh, "'2020-02-02'::date").await;
    assert_eq!(run::<OverdueMark>(&cx, OverdueInput {}).await, Ok(1));
    // No grant, no marking.
    assert_eq!(
        run::<OverdueMark>(&ctx(&pool, &OUTSIDER_HASH), OverdueInput {}).await,
        Err(ActionError::Denied)
    );
}

#[sqlx::test(migrations = "../../../migrations/core")]
async fn the_list_follows_own_team_and_all_scope(pool: PgPool) {
    fixture(&pool, "all").await;
    let c = new_customer(&pool, &OWNER_HASH, "Acme Ltd").await;
    let mine = issued(&pool, &OWNER_HASH, c).await;
    let theirs = issued(&pool, &MATE_HASH, c).await;
    let draft = draft_invoice(&pool, &OWNER_HASH, c).await;
    run::<Record>(&ctx(&pool, &OWNER_HASH), pay(mine, 1200))
        .await
        .unwrap();
    // An invoice nobody on the team owns.
    sqlx::query("INSERT INTO person (id,company_id,created_by,name,email,status) VALUES ($1,'00000000-0000-0000-0000-0000000000a1','00000000-0000-0000-0000-000000000011','Far','far@example.invalid','active')")
        .bind(Uuid::from_u128(0x15)).execute(&pool).await.unwrap();
    sqlx::query("INSERT INTO finance_invoice (id,created_by,company_id,owner_id,customer_id,status,number,currency,reverse_charge,issued_on,due_on,net_minor,vat_minor,gross_minor) SELECT $1,$2,company_id,$2,customer_id,'issued','INV-FAR','GBP',false,'2026-01-01','2099-01-01',100,0,100 FROM finance_invoice WHERE id=$3")
        .bind(Uuid::from_u128(0xf2)).bind(Uuid::from_u128(0x15)).bind(mine).execute(&pool).await.unwrap();
    let ids = |hash: &'static [u8; 32], filter: InvoiceFilter| {
        let pool = pool.clone();
        async move {
            let mut v: Vec<Uuid> = list_invoices(&ctx(&pool, hash), filter)
                .await
                .unwrap()
                .into_iter()
                .map(|r| r.id)
                .collect();
            v.sort();
            v
        }
    };
    let sorted = |mut v: Vec<Uuid>| {
        v.sort();
        v
    };
    let all = ids(&OWNER_HASH, InvoiceFilter::default()).await;
    assert_eq!(all.len(), 4);
    let draft_only = InvoiceFilter {
        status: Some(Status::Draft),
        customer: None,
    };
    assert_eq!(ids(&OWNER_HASH, draft_only).await, vec![draft]);
    let paid_only = InvoiceFilter {
        status: Some(Status::Paid),
        customer: None,
    };
    assert_eq!(ids(&OWNER_HASH, paid_only).await, vec![mine]);
    // Switch the mate to team and own scope and the owner to own.
    for (scope, hash, expect) in [
        ("own", &MATE_HASH, vec![theirs]),
        ("own", &OWNER_HASH, vec![mine, draft]),
        ("team", &MATE_HASH, vec![mine, theirs, draft]),
    ] {
        sqlx::query("UPDATE person_grant SET scope=$1 WHERE capability='finance.view'")
            .bind(scope)
            .execute(&pool)
            .await
            .unwrap();
        assert_eq!(
            ids(hash, InvoiceFilter::default()).await,
            sorted(expect),
            "{scope}"
        );
    }
    // No grant at all.
    assert_eq!(
        list_invoices(&ctx(&pool, &OUTSIDER_HASH), InvoiceFilter::default()).await,
        Err(ActionError::Denied)
    );
    // Out of scope reads as not found.
    sqlx::query("UPDATE person_grant SET scope='own' WHERE capability='finance.view'")
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(
        get_balance(&ctx(&pool, &MATE_HASH), mine).await,
        Err(ActionError::NotFound)
    );
}

#[sqlx::test(migrations = "../../../migrations/core")]
async fn payments_and_overdue_marks_work_with_the_least_privilege_app_role(pool: PgPool) {
    fixture(&pool, "all").await;
    let app = as_app(&pool).await;
    let c = new_customer(&app, &OWNER_HASH, "Acme Ltd").await;
    let a = issued(&app, &OWNER_HASH, c).await;
    let cx = ctx(&app, &OWNER_HASH);
    run::<Record>(&cx, pay(a, 100)).await.unwrap();
    set_due(&pool, a, "'2020-01-01'::date").await;
    assert_eq!(run::<OverdueMark>(&cx, OverdueInput {}).await, Ok(1));
    for sql in [
        "UPDATE finance_payment SET amount_minor = 1",
        "DELETE FROM finance_payment",
        "DELETE FROM finance_invoice_overdue",
    ] {
        assert!(sqlx::query(sql).execute(&app).await.is_err(), "{sql}");
    }
}
