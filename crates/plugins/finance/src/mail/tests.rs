use super::*;
use crate::actions::send::{Send, SendInput};
use crate::actions::tests::{counts, draft_invoice, issue, new_customer};
use crate::queries::invoice_pdf;
use crate::testing::*;
use backbone_core::actions::run;
use lettre::transport::stub::AsyncStubTransport;
use sqlx::PgPool;

fn kit() -> Kit {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../brand");
    Kit::load(
        &root,
        "default",
        include_str!("../../../../web/locales/en-GB.ftl"),
    )
    .unwrap()
}

fn from() -> Mailbox {
    "Billing <billing@example.invalid>".parse().unwrap()
}

async fn issued(pool: &PgPool, hash: &'static [u8; 32]) -> Uuid {
    let c = new_customer(pool, hash, "Acme Ltd").await;
    let id = draft_invoice(pool, hash, c).await;
    run::<crate::actions::invoice::Issue>(&ctx(pool, hash), issue(id, "2099-01-31"))
        .await
        .unwrap();
    id
}

async fn totals(pool: &PgPool) -> (i64, i64, i64, i64) {
    let (a, b, c) = counts(pool).await;
    let emails: i64 = sqlx::query_scalar("SELECT count(*) FROM finance_invoice_email")
        .fetch_one(pool)
        .await
        .unwrap();
    (a, b, c, emails)
}

fn send(invoice: Uuid, to: Option<&str>) -> SendInput {
    SendInput {
        invoice,
        to: to.map(str::to_owned),
    }
}

async fn email_row(pool: &PgPool) -> (String, i32, bool, Option<String>, Option<String>) {
    sqlx::query_as(
        "SELECT status, attempts, sent_at IS NOT NULL, error_code, message_id
         FROM finance_invoice_email",
    )
    .fetch_one(pool)
    .await
    .unwrap()
}

#[sqlx::test(migrations = "../../../migrations/core")]
async fn sending_queues_one_email_with_one_event_and_one_audit_entry(pool: PgPool) {
    fixture(&pool, "own").await;
    let id = issued(&pool, &OWNER_HASH).await;
    let before = totals(&pool).await;
    let email = run::<Send>(&ctx(&pool, &OWNER_HASH), send(id, None))
        .await
        .unwrap();
    assert_eq!(
        totals(&pool).await,
        (before.0, before.1 + 1, before.2 + 1, before.3 + 1)
    );
    let (kind, subject): (String, Uuid) =
        sqlx::query_as("SELECT kind,subject FROM event ORDER BY created_at DESC, id DESC LIMIT 1")
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!((kind.as_str(), subject), ("invoice.sent", id));
    let (to, status): (String, String) =
        sqlx::query_as("SELECT to_address, status FROM finance_invoice_email WHERE id=$1")
            .bind(email)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(
        (to.as_str(), status.as_str()),
        ("bills@example.invalid", "queued")
    );
    // An explicit address wins over the customer's.
    run::<Send>(
        &ctx(&pool, &OWNER_HASH),
        send(id, Some(" other@example.invalid ")),
    )
    .await
    .unwrap();
    let n: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM finance_invoice_email WHERE to_address='other@example.invalid'",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(n, 1);
}

#[sqlx::test(migrations = "../../../migrations/core")]
async fn refused_sends_write_nothing(pool: PgPool) {
    fixture(&pool, "own").await;
    foreign_company(&pool).await;
    let id = issued(&pool, &OWNER_HASH).await;
    let c = new_customer(&pool, &OWNER_HASH, "Draft Co").await;
    let draft = draft_invoice(&pool, &OWNER_HASH, c).await;
    sqlx::raw_sql(
        "INSERT INTO finance_invoice (id,created_by,company_id,owner_id,customer_id,status,number,currency,
            reverse_charge,issued_on,due_on,bill_to,net_minor,vat_minor,gross_minor)
         VALUES ('00000000-0000-0000-0000-0000000000f1','00000000-0000-0000-0000-000000000021',
            '00000000-0000-0000-0000-0000000000a2','00000000-0000-0000-0000-000000000021',
            '00000000-0000-0000-0000-0000000000e1','issued','INV-000001','GBP',false,
            '2026-12-22','2027-01-21','Foreign',0,0,0)",
    )
    .execute(&pool)
    .await
    .unwrap();
    // A customer with no email address, so nothing can be defaulted.
    sqlx::query("UPDATE finance_customer SET email=NULL WHERE name='Draft Co'")
        .execute(&pool)
        .await
        .unwrap();
    let before = totals(&pool).await;
    let foreign = Uuid::from_u128(0xf1);
    let cases = [
        (
            &OWNER_HASH,
            send(draft, Some("a@example.invalid")),
            ActionError::Conflict,
        ),
        (
            &OWNER_HASH,
            send(foreign, Some("a@example.invalid")),
            ActionError::NotFound,
        ),
        (
            &OWNER_HASH,
            send(Uuid::from_u128(0x99), None),
            ActionError::NotFound,
        ),
        (&MATE_HASH, send(id, None), ActionError::Denied),
        (&OUTSIDER_HASH, send(id, None), ActionError::Denied),
        (
            &OWNER_HASH,
            send(id, Some("not an address")),
            ActionError::Invalid,
        ),
        (
            &OWNER_HASH,
            send(id, Some("a@b@example.invalid")),
            ActionError::Invalid,
        ),
        (&OWNER_HASH, send(Uuid::nil(), None), ActionError::Invalid),
    ];
    for (hash, input, want) in cases {
        let got = run::<Send>(&ctx(&pool, hash), input.clone()).await;
        assert_eq!(got, Err(want), "{input:?}");
    }
    // Issued, but the customer has no address and none was typed.
    sqlx::query("UPDATE finance_customer SET email=NULL WHERE name='Acme Ltd'")
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(
        run::<Send>(&ctx(&pool, &OWNER_HASH), send(id, None)).await,
        Err(ActionError::Invalid)
    );
    assert_eq!(totals(&pool).await, before);
}

#[sqlx::test(migrations = "../../../migrations/core")]
async fn the_sink_gets_one_message_with_the_pdf_and_a_second_run_sends_nothing(pool: PgPool) {
    fixture(&pool, "own").await;
    let id = issued(&pool, &OWNER_HASH).await;
    run::<Send>(
        &ctx(&pool, &OWNER_HASH),
        send(id, Some("client@example.invalid")),
    )
    .await
    .unwrap();
    let sink = AsyncStubTransport::new_ok();
    assert_eq!(
        deliver_queued(&pool, &sink, from(), &kit()).await.unwrap(),
        1
    );
    let messages = sink.messages().await;
    assert_eq!(messages.len(), 1);
    let (envelope, raw) = &messages[0];
    let to: Vec<String> = envelope.to().iter().map(ToString::to_string).collect();
    assert_eq!(to, ["client@example.invalid"]);
    assert!(raw.contains("Content-Type: application/pdf"), "{raw}");
    assert!(raw.contains("INV-000001.pdf"));
    // The attachment is base64 of a file that starts with `%PDF`.
    assert!(raw.contains("JVBERi0"));
    assert!(raw.contains("Subject: Invoice INV-000001 from"));
    let (status, attempts, sent, code, message_id) = email_row(&pool).await;
    assert_eq!(
        (status.as_str(), attempts, sent, code),
        ("sent", 1, true, None)
    );
    assert!(message_id.unwrap().ends_with("@example.invalid>"));
    // Nothing is sent twice.
    assert_eq!(
        deliver_queued(&pool, &sink, from(), &kit()).await.unwrap(),
        0
    );
    assert_eq!(sink.messages().await.len(), 1);
    assert_eq!(email_row(&pool).await.1, 1);
}

#[sqlx::test(migrations = "../../../migrations/core")]
async fn a_failing_sink_marks_the_row_failed_and_keeps_it(pool: PgPool) {
    fixture(&pool, "own").await;
    let id = issued(&pool, &OWNER_HASH).await;
    run::<Send>(&ctx(&pool, &OWNER_HASH), send(id, None))
        .await
        .unwrap();
    let bad = AsyncStubTransport::new_error();
    assert_eq!(
        deliver_queued(&pool, &bad, from(), &kit()).await.unwrap(),
        0
    );
    let (status, attempts, sent, code, _) = email_row(&pool).await;
    assert_eq!(
        (status.as_str(), attempts, sent, code.as_deref()),
        ("failed", 1, false, Some("finance.mail_send"))
    );
    // A failed row is not picked up again by itself.
    let ok = AsyncStubTransport::new_ok();
    assert_eq!(deliver_queued(&pool, &ok, from(), &kit()).await.unwrap(), 0);
    assert!(ok.messages().await.is_empty());
    assert_eq!(email_row(&pool).await.0, "failed");
}

#[sqlx::test(migrations = "../../../migrations/core")]
async fn pdfs_are_refused_for_drafts_other_companies_and_other_scopes(pool: PgPool) {
    fixture(&pool, "own").await;
    foreign_company(&pool).await;
    let id = issued(&pool, &OWNER_HASH).await;
    let c = new_customer(&pool, &OWNER_HASH, "Draft Co").await;
    let draft = draft_invoice(&pool, &OWNER_HASH, c).await;
    let kit = kit();
    let pdf = invoice_pdf(&ctx(&pool, &OWNER_HASH), id, &kit)
        .await
        .unwrap();
    assert!(pdf.starts_with(b"%PDF") && pdf.len() > 2_000);
    for (hash, invoice, want) in [
        (&OWNER_HASH, draft, ActionError::Conflict),
        (&OWNER_HASH, Uuid::from_u128(0x99), ActionError::NotFound),
        (&MATE_HASH, id, ActionError::Denied),
        (&OUTSIDER_HASH, id, ActionError::Denied),
    ] {
        assert_eq!(
            invoice_pdf(&ctx(&pool, hash), invoice, &kit).await,
            Err(want)
        );
    }
}

#[sqlx::test(migrations = "../../../migrations/core")]
async fn queue_send_and_pdf_work_with_the_least_privilege_app_role(pool: PgPool) {
    fixture(&pool, "all").await;
    let app = as_app(&pool).await;
    let id = issued(&app, &OWNER_HASH).await;
    run::<Send>(&ctx(&app, &OWNER_HASH), send(id, None))
        .await
        .unwrap();
    let sink = AsyncStubTransport::new_ok();
    assert_eq!(
        deliver_queued(&app, &sink, from(), &kit()).await.unwrap(),
        1
    );
    assert_eq!(sink.messages().await.len(), 1);
    assert!(
        invoice_pdf(&ctx(&app, &OWNER_HASH), id, &kit())
            .await
            .unwrap()
            .starts_with(b"%PDF")
    );
    // An issued invoice older than 200 newer invoices is still downloadable by id.
    let customer: Uuid = sqlx::query_scalar("SELECT customer_id FROM finance_invoice WHERE id=$1")
        .bind(id)
        .fetch_one(&pool)
        .await
        .unwrap();
    sqlx::query(
        "INSERT INTO finance_invoice (id,created_by,company_id,owner_id,customer_id,kind,status,currency,
            reverse_charge,net_minor,vat_minor,gross_minor,created_at)
         SELECT gen_random_uuid(),$1,$2,$1,$3,'invoice','draft','GBP',false,0,0,0,now()+make_interval(secs => g)
         FROM generate_series(1, 205) g",
    )
    .bind(OWNER)
    .bind(COMPANY)
    .bind(customer)
    .execute(&pool)
    .await
    .unwrap();
    let (number, again) =
        crate::queries::invoice_pdf_with_number(&ctx(&app, &OWNER_HASH), id, &kit())
            .await
            .unwrap();
    assert_eq!(number, "INV-000001");
    assert!(again.starts_with(b"%PDF"));
    crate::set_kit(kit());
    let file = (crate::screens::FILE_HOOKS.download)(&ctx(&app, &OWNER_HASH), &id.to_string())
        .await
        .unwrap();
    assert_eq!(file.name, "INV-000001");
    assert!(file.size_bytes > 2_000);
    // The address may be cleared (erasure on request, `finance.customer_erase`) but the row
    // cannot be deleted or moved to another invoice.
    for sql in [
        "DELETE FROM finance_invoice_email",
        "UPDATE finance_invoice_email SET invoice_id = invoice_id",
    ] {
        assert!(sqlx::query(sql).execute(&app).await.is_err(), "{sql}");
    }
}

#[test]
fn the_words_come_from_the_kit_without_stray_marks() {
    let kit = kit();
    let labels = crate::pdf::Labels::from_kit(&kit).unwrap();
    assert_eq!(labels.page, "Page {page} of {total}");
    assert_eq!(labels.credit_title, "Credit note");
    let vars = [
        ("kind", "credit"),
        ("number", "CN-000001"),
        ("brand", "Example Co"),
        ("total", "£1.00"),
    ];
    assert_eq!(
        kit.text_with("finance-email-subject", &vars).unwrap(),
        "Credit note CN-000001 from Example Co"
    );
    let body = kit.text_with("finance-email-body", &vars).unwrap();
    assert!(
        body.contains("Please find your credit note CN-000001 from Example Co attached as a PDF."),
        "{body:?}"
    );
    assert!(!body.contains('\u{2068}'));
}

async fn queue_reminder(pool: &PgPool, invoice: Uuid) {
    sqlx::query(
        "INSERT INTO finance_invoice_email (id, created_by, invoice_id, to_address, kind)
         VALUES ($1, $2, $3, 'client@example.invalid', 'reminder')",
    )
    .bind(Uuid::now_v7())
    .bind(OWNER)
    .bind(invoice)
    .execute(pool)
    .await
    .unwrap();
}

#[sqlx::test(migrations = "../../../migrations/core")]
async fn a_reminder_says_what_is_owing_and_is_dropped_once_paid(pool: PgPool) {
    fixture(&pool, "own").await;
    let id = issued(&pool, &OWNER_HASH).await;
    queue_reminder(&pool, id).await;
    let sink = AsyncStubTransport::new_ok();
    assert_eq!(
        deliver_queued(&pool, &sink, from(), &kit()).await.unwrap(),
        1
    );
    let (_, raw) = &sink.messages().await[0];
    assert!(
        raw.contains("Subject: Reminder: invoice INV-000001 from"),
        "{raw}"
    );
    assert!(
        raw.contains("=C2=A312.00 is still") && raw.contains("owing"),
        "{raw}"
    );
    assert!(raw.contains("Content-Type: application/pdf"));
    // Paid in full before the next reminder goes out: nothing is sent and the row is kept.
    let today: String =
        sqlx::query_scalar("SELECT to_char(now() AT TIME ZONE 'UTC', 'YYYY-MM-DD')")
            .fetch_one(&pool)
            .await
            .unwrap();
    run::<crate::actions::payment::Record>(
        &ctx(&pool, &OWNER_HASH),
        crate::actions::payment::PaymentInput {
            invoice: id,
            paid_on: today,
            amount_minor: 1200,
            method: "Bank".into(),
            reference: String::new(),
        },
    )
    .await
    .unwrap();
    queue_reminder(&pool, id).await;
    assert_eq!(
        deliver_queued(&pool, &sink, from(), &kit()).await.unwrap(),
        0
    );
    let code: Option<String> =
        sqlx::query_scalar("SELECT error_code FROM finance_invoice_email WHERE status = 'failed'")
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(code.as_deref(), Some("finance.mail_settled"));
}

#[sqlx::test(migrations = "../../../migrations/core")]
async fn invoice_mail_uses_the_claim_connection_for_company_lookup(pool: PgPool) {
    fixture(&pool, "own").await;
    let id = issued(&pool, &OWNER_HASH).await;
    run::<Send>(
        &ctx(&pool, &OWNER_HASH),
        send(id, Some("client@example.invalid")),
    )
    .await
    .unwrap();
    let single = sqlx::postgres::PgPoolOptions::new()
        .max_connections(1)
        .acquire_timeout(std::time::Duration::from_secs(2))
        .connect_with((*pool.connect_options()).clone())
        .await
        .unwrap();
    let sink = AsyncStubTransport::new_ok();
    assert_eq!(
        deliver_queued(&single, &sink, from(), &kit())
            .await
            .unwrap(),
        1
    );
    assert_eq!(email_row(&pool).await.0, "sent");
}
