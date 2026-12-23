use super::*;
use crate::actions::invoice::Issue;
use crate::actions::payment::{PaymentInput, Record};
use crate::actions::tests::{draft_invoice, issue, new_customer};
use crate::testing::*;
use backbone_core::actions::{AuthorityKind, Event, Scope, Validate, run};
use sqlx::PgPool;

#[derive(serde::Deserialize)]
struct Req(String, Value);

impl Validate for Req {
    fn validate(&self) -> Result<(), ActionError> {
        Ok(())
    }
}

/// A session action that makes one call, the way an automation step will.
struct Probe;
impl backbone_core::actions::Action for Probe {
    const NAME: &'static str = "automation.call_probe";
    const CAPABILITY: &'static str = "finance.view";
    const AUTHORITY: AuthorityKind = AuthorityKind::Session;
    const CHANGES_ACCESS: bool = false;
    type Input = Req;
    type Output = Value;
    async fn authorize(a: &Access, _: &Req, _: &mut Tx<'_>) -> Result<Scope, ActionError> {
        Ok(a.scope)
    }
    async fn execute(
        access: &Access,
        input: Req,
        tx: &mut Tx<'_>,
    ) -> Result<(Value, Vec<Event>), ActionError> {
        let out = backbone_core::calls::invoke("automation", &input.0, access, tx, input.1).await?;
        let events = out
            .events
            .iter()
            .map(|e| Event {
                kind: e.kind,
                subject: e.subject,
            })
            .collect();
        Ok((out.value, events))
    }
}

async fn setup(pool: &PgPool) {
    fixture(pool, "all").await;
    register().unwrap();
    sqlx::query(
        "INSERT INTO plugin_state (id,created_by,plugin,enabled)
         VALUES (gen_random_uuid(),$1,'automation',true)",
    )
    .bind(OWNER)
    .execute(pool)
    .await
    .unwrap();
}

async fn call(
    pool: &PgPool,
    hash: &'static [u8; 32],
    name: &str,
    input: Value,
) -> Result<Value, ActionError> {
    run::<Probe>(&ctx(pool, hash), Req(name.into(), input)).await
}

/// An issued invoice for a customer with an email address, due on `due`.
async fn invoice(pool: &PgPool, due: &str) -> Uuid {
    let c = new_customer(pool, &OWNER_HASH, "Acme Ltd").await;
    sqlx::query("UPDATE finance_customer SET email = 'bills@example.invalid' WHERE id = $1")
        .bind(c)
        .execute(pool)
        .await
        .unwrap();
    let id = draft_invoice(pool, &OWNER_HASH, c).await;
    issue_due(pool, id, due).await;
    id
}

/// Issue `id`, then move its due date: the issue action refuses a past date, and an issued
/// invoice is frozen, so the test lifts the trigger for that one update.
async fn issue_due(pool: &PgPool, id: Uuid, due: &str) {
    run::<Issue>(&ctx(pool, &OWNER_HASH), issue(id, "2099-01-31"))
        .await
        .unwrap();
    sqlx::raw_sql("ALTER TABLE finance_invoice DISABLE TRIGGER finance_invoice_frozen")
        .execute(pool)
        .await
        .unwrap();
    sqlx::query("UPDATE finance_invoice SET due_on = $2::text::date WHERE id = $1")
        .bind(id)
        .bind(due)
        .execute(pool)
        .await
        .unwrap();
    sqlx::raw_sql("ALTER TABLE finance_invoice ENABLE TRIGGER finance_invoice_frozen")
        .execute(pool)
        .await
        .unwrap();
}

async fn queued(pool: &PgPool) -> i64 {
    sqlx::query_scalar("SELECT count(*) FROM finance_invoice_email WHERE kind = 'reminder'")
        .fetch_one(pool)
        .await
        .unwrap()
}

fn key(n: u128) -> Uuid {
    Uuid::from_u128(0x7000 + n)
}

#[sqlx::test(migrations = "../../../migrations/core")]
async fn the_summary_reads_state_for_rule_conditions(pool: PgPool) {
    setup(&pool).await;
    let id = invoice(&pool, "2020-01-31").await;
    let out = call(
        &pool,
        &OWNER_HASH,
        "finance.invoice_summary",
        json!({ "invoice": id }),
    )
    .await
    .unwrap();
    assert_eq!(out["status"], "overdue");
    assert_eq!(out["owing_minor"], 1200);
    assert_eq!(out["customer_name"], "Acme Ltd");
    // Unknown fields, a foreign id and no grant are refused; nothing is written.
    assert!(matches!(
        call(
            &pool,
            &OWNER_HASH,
            "finance.invoice_summary",
            json!({ "invoice": id, "x": 1 })
        )
        .await,
        Err(ActionError::Invalid)
    ));
    assert!(matches!(
        call(
            &pool,
            &OWNER_HASH,
            "finance.invoice_summary",
            json!({ "invoice": Uuid::from_u128(9) })
        )
        .await,
        Err(ActionError::NotFound)
    ));
    assert!(matches!(
        call(
            &pool,
            &OUTSIDER_HASH,
            "finance.invoice_summary",
            json!({ "invoice": id })
        )
        .await,
        Err(ActionError::Denied)
    ));
}

#[sqlx::test(migrations = "../../../migrations/core")]
async fn a_reminder_is_queued_once_per_key_then_limited_by_gap_and_cap(pool: PgPool) {
    setup(&pool).await;
    let id = invoice(&pool, "2020-01-31").await;
    let first = call(
        &pool,
        &OWNER_HASH,
        "finance.reminder_queue",
        json!({ "invoice": id, "key": key(1) }),
    )
    .await
    .unwrap();
    assert_eq!(first["queued"], true);
    assert_eq!(queued(&pool).await, 1);
    let kind: String =
        sqlx::query_scalar("SELECT kind FROM event ORDER BY created_at DESC LIMIT 1")
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(kind, "invoice.reminder_queued");
    // A retry of the same step finds its own row and queues nothing more.
    let again = call(
        &pool,
        &OWNER_HASH,
        "finance.reminder_queue",
        json!({ "invoice": id, "key": key(1) }),
    )
    .await
    .unwrap();
    assert_eq!(
        (again["queued"].clone(), again["reason"].clone()),
        (json!(true), json!("already_queued"))
    );
    assert_eq!(queued(&pool).await, 1);
    // Another run too soon after is a normal answer, not an error.
    let soon = call(
        &pool,
        &OWNER_HASH,
        "finance.reminder_queue",
        json!({ "invoice": id, "key": key(2) }),
    )
    .await
    .unwrap();
    assert_eq!(
        (soon["queued"].clone(), soon["reason"].clone()),
        (json!(false), json!("too_soon"))
    );
    // Age the reminders: the gap passes, and the third is the last.
    for n in 2..=4u128 {
        sqlx::query("UPDATE finance_reminder SET created_at = now() - interval '8 days'")
            .execute(&pool)
            .await
            .unwrap();
        let out = call(
            &pool,
            &OWNER_HASH,
            "finance.reminder_queue",
            json!({ "invoice": id, "key": key(n) }),
        )
        .await
        .unwrap();
        let expected = if n <= 3 {
            json!("queued")
        } else {
            json!("cap_reached")
        };
        assert_eq!(out["reason"], expected, "run {n}");
    }
    assert_eq!(queued(&pool).await, 3);
}

#[sqlx::test(migrations = "../../../migrations/core")]
async fn reminders_are_refused_for_the_wrong_state_and_not_made_before_due(pool: PgPool) {
    setup(&pool).await;
    let ask = |id: Uuid, n: u128| json!({ "invoice": id, "key": key(n) });
    // Not yet overdue: a normal answer.
    let future = invoice(&pool, "2099-01-31").await;
    let out = call(&pool, &OWNER_HASH, "finance.reminder_queue", ask(future, 1))
        .await
        .unwrap();
    assert_eq!(out["reason"], "not_overdue");
    // A draft is refused.
    let c = new_customer(&pool, &OWNER_HASH, "Beta Ltd").await;
    let draft = draft_invoice(&pool, &OWNER_HASH, c).await;
    assert!(matches!(
        call(&pool, &OWNER_HASH, "finance.reminder_queue", ask(draft, 2)).await,
        Err(ActionError::Conflict)
    ));
    // A customer with no email is refused.
    let no_email = {
        let c = new_customer(&pool, &OWNER_HASH, "Gamma Ltd").await;
        sqlx::query("UPDATE finance_customer SET email = NULL WHERE id = $1")
            .bind(c)
            .execute(&pool)
            .await
            .unwrap();
        let id = draft_invoice(&pool, &OWNER_HASH, c).await;
        issue_due(&pool, id, "2020-01-31").await;
        id
    };
    assert!(matches!(
        call(
            &pool,
            &OWNER_HASH,
            "finance.reminder_queue",
            ask(no_email, 3)
        )
        .await,
        Err(ActionError::Conflict)
    ));
    // A paid invoice is refused.
    let paid = invoice_for(&pool, "Delta Ltd").await;
    let today: String =
        sqlx::query_scalar("SELECT to_char(now() AT TIME ZONE 'UTC', 'YYYY-MM-DD')")
            .fetch_one(&pool)
            .await
            .unwrap();
    run::<Record>(
        &ctx(&pool, &OWNER_HASH),
        PaymentInput {
            invoice: paid,
            paid_on: today,
            amount_minor: 1200,
            method: "Bank".into(),
            reference: String::new(),
        },
    )
    .await
    .unwrap();
    assert!(matches!(
        call(&pool, &OWNER_HASH, "finance.reminder_queue", ask(paid, 4)).await,
        Err(ActionError::Conflict)
    ));
    assert_eq!(queued(&pool).await, 0);
    // No grant, no plugin: refused, and still nothing queued.
    let id = invoice_for(&pool, "Eps Ltd").await;
    assert!(matches!(
        call(&pool, &OUTSIDER_HASH, "finance.reminder_queue", ask(id, 5)).await,
        Err(ActionError::Denied)
    ));
    sqlx::query("UPDATE plugin_state SET enabled = false WHERE plugin = 'finance'")
        .execute(&pool)
        .await
        .unwrap();
    assert!(
        call(&pool, &OWNER_HASH, "finance.reminder_queue", ask(id, 6))
            .await
            .is_err()
    );
    assert_eq!(queued(&pool).await, 0);
}

async fn invoice_for(pool: &PgPool, name: &str) -> Uuid {
    let c = new_customer(pool, &OWNER_HASH, name).await;
    sqlx::query("UPDATE finance_customer SET email = 'bills@example.invalid' WHERE id = $1")
        .bind(c)
        .execute(pool)
        .await
        .unwrap();
    let id = draft_invoice(pool, &OWNER_HASH, c).await;
    issue_due(pool, id, "2020-01-31").await;
    id
}

#[sqlx::test(migrations = "../../../migrations/core")]
async fn another_companys_invoice_is_not_found(pool: PgPool) {
    setup(&pool).await;
    foreign_company(&pool).await;
    let foreign: Uuid = sqlx::query_scalar("SELECT id FROM finance_customer WHERE id = $1")
        .bind(FOREIGN_CUSTOMER)
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(foreign, FOREIGN_CUSTOMER);
    assert!(matches!(
        call(
            &pool,
            &OWNER_HASH,
            "finance.reminder_queue",
            json!({ "invoice": FOREIGN_CUSTOMER, "key": key(1) })
        )
        .await,
        Err(ActionError::NotFound)
    ));
}
