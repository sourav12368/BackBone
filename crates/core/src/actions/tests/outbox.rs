use super::super::outbox::{self, Template};
use super::super::{
    Access, Action, ActionError, Authority, AuthorityKind, Event, Scope, Tx, Validate, dispatch,
};
use super::{ACTOR, TARGET, fixture};
use sqlx::PgPool;
use uuid::Uuid;

const PATH: &str = "/app/people/approve/0123456789abcdef";

struct Queue;
struct QueueInput {
    recipient: Uuid,
    path: String,
    fail_after: bool,
}
impl Validate for QueueInput {
    fn validate(&self) -> Result<(), ActionError> {
        Ok(())
    }
}
impl Action for Queue {
    const NAME: &'static str = "core.outbox_probe";
    const CAPABILITY: &'static str = "self";
    const AUTHORITY: AuthorityKind = AuthorityKind::ResetVerified;
    const CHANGES_ACCESS: bool = false;
    type Input = QueueInput;
    type Output = ();
    async fn authorize(_: &Access, _: &QueueInput, _: &mut Tx<'_>) -> Result<Scope, ActionError> {
        Ok(Scope::Own)
    }
    async fn execute(
        access: &Access,
        input: QueueInput,
        tx: &mut Tx<'_>,
    ) -> Result<((), Vec<Event>), ActionError> {
        outbox::queue(
            access,
            tx,
            input.recipient,
            &Template::ApprovalLink {
                path_with_token: input.path,
            },
        )
        .await?;
        if input.fail_after {
            return Err(ActionError::Conflict);
        }
        Ok((
            (),
            vec![Event {
                kind: "outbox.probe",
                subject: input.recipient,
            }],
        ))
    }
}

async fn queue_as_actor(
    pool: &PgPool,
    recipient: Uuid,
    path: &str,
    fail_after: bool,
) -> Result<(), ActionError> {
    dispatch::<Queue>(
        pool,
        Authority::ResetVerified(ACTOR),
        QueueInput {
            recipient,
            path: path.into(),
            fail_after,
        },
    )
    .await
}

async fn states(pool: &PgPool) -> Vec<(String, i16)> {
    sqlx::query_as("SELECT state,attempts FROM outbox_message ORDER BY created_at")
        .fetch_all(pool)
        .await
        .unwrap()
}

async fn due_now(pool: &PgPool) {
    sqlx::query("UPDATE outbox_message SET next_attempt=clock_timestamp() WHERE state='queued'")
        .execute(pool)
        .await
        .unwrap();
}

#[sqlx::test(migrations = "../../migrations/core")]
async fn queue_claim_and_send_reads_the_address_at_send_time(pool: PgPool) {
    crate::fields::install_test_key();
    fixture(&pool).await;
    queue_as_actor(&pool, TARGET, PATH, false).await.unwrap();
    // The address is not on the message; only the sealed payload is, and it is not plain text.
    let stored: (Vec<u8>, String) =
        sqlx::query_as("SELECT payload_enc,row(outbox_message.*)::text FROM outbox_message")
            .fetch_one(&pool)
            .await
            .unwrap();
    assert!(!stored.1.contains("example.invalid"));
    assert!(!stored.0.windows(8).any(|w| w == b"approve/"));
    assert!(!stored.1.contains("0123456789abcdef"));
    // Changing the address before sending is honoured.
    sqlx::query("UPDATE person SET email='new@example.invalid' WHERE id=$1")
        .bind(TARGET)
        .execute(&pool)
        .await
        .unwrap();
    let delivery = outbox::claim(&pool).await.unwrap().unwrap();
    assert_eq!(delivery.email.as_str(), "new@example.invalid");
    assert_eq!(
        delivery.template,
        Template::ApprovalLink {
            path_with_token: PATH.into()
        }
    );
    outbox::finish_sent(&pool, delivery).await.unwrap();
    assert_eq!(states(&pool).await, vec![("sent".into(), 1)]);
    let after: (i32, bool) =
        sqlx::query_as("SELECT octet_length(payload_enc),sent_at IS NOT NULL FROM outbox_message")
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(after, (0, true));
    assert!(outbox::claim(&pool).await.unwrap().is_none());
    // No address, token or payload reaches events or audit.
    let leaked: i64 = sqlx::query_scalar(
        "SELECT (SELECT count(*) FROM event WHERE payload::text ~ 'example|0123456789')
              + (SELECT count(*) FROM audit_entry WHERE row(audit_entry.*)::text ~ 'example.invalid|0123456789abcdef')",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(leaked, 0);
}

#[sqlx::test(migrations = "../../migrations/core")]
async fn failures_back_off_then_fail_after_three_attempts_with_a_code_only(pool: PgPool) {
    crate::fields::install_test_key();
    fixture(&pool).await;
    queue_as_actor(&pool, TARGET, PATH, false).await.unwrap();
    for attempt in 1..=3i16 {
        let delivery = outbox::claim(&pool).await.unwrap().unwrap();
        outbox::finish_failed(&pool, delivery, "send_failed")
            .await
            .unwrap();
        if attempt < 3 {
            let (state, waits): (String, bool) =
                sqlx::query_as("SELECT state,next_attempt>clock_timestamp() FROM outbox_message")
                    .fetch_one(&pool)
                    .await
                    .unwrap();
            assert_eq!((state.as_str(), waits), ("queued", true));
            assert!(outbox::claim(&pool).await.unwrap().is_none());
            due_now(&pool).await;
        }
    }
    assert_eq!(states(&pool).await, vec![("failed".into(), 3)]);
    let row: (Option<String>, i32) =
        sqlx::query_as("SELECT last_error_code,octet_length(payload_enc) FROM outbox_message")
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(row, (Some("send_failed".into()), 0));
    assert!(outbox::claim(&pool).await.unwrap().is_none());
}

#[sqlx::test(migrations = "../../migrations/core")]
async fn a_lease_stops_a_second_claim_until_it_runs_out(pool: PgPool) {
    crate::fields::install_test_key();
    fixture(&pool).await;
    queue_as_actor(&pool, TARGET, PATH, false).await.unwrap();
    let first = outbox::claim(&pool).await.unwrap().unwrap();
    assert!(outbox::claim(&pool).await.unwrap().is_none());
    // A worker that died: the lease runs out and the message is offered again.
    sqlx::query("UPDATE outbox_message SET lease_until=clock_timestamp()-interval '1 second'")
        .execute(&pool)
        .await
        .unwrap();
    let second = outbox::claim(&pool).await.unwrap().unwrap();
    // The first worker's late report no longer matches a lease.
    assert_eq!(
        outbox::finish_sent(&pool, first).await,
        Err(ActionError::Denied)
    );
    outbox::finish_sent(&pool, second).await.unwrap();
    assert_eq!(states(&pool).await, vec![("sent".into(), 2)]);
}

#[sqlx::test(migrations = "../../migrations/core")]
async fn an_inactive_or_erased_recipient_is_failed_and_never_sent(pool: PgPool) {
    crate::fields::install_test_key();
    fixture(&pool).await;
    queue_as_actor(&pool, TARGET, PATH, false).await.unwrap();
    sqlx::query("UPDATE person SET status='inactive' WHERE id=$1")
        .bind(TARGET)
        .execute(&pool)
        .await
        .unwrap();
    assert!(outbox::claim(&pool).await.unwrap().is_none());
    let row: (String, Option<String>, i32) = sqlx::query_as(
        "SELECT state,last_error_code,octet_length(payload_enc) FROM outbox_message",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(row, ("failed".into(), Some("recipient_inactive".into()), 0));
}

#[sqlx::test(migrations = "../../migrations/core")]
async fn queueing_refuses_unusable_recipients_and_unsafe_paths(pool: PgPool) {
    crate::fields::install_test_key();
    fixture(&pool).await;
    sqlx::query("UPDATE person SET email='' WHERE id=$1")
        .bind(TARGET)
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(
        queue_as_actor(&pool, TARGET, PATH, false).await,
        Err(ActionError::Invalid)
    );
    sqlx::query("UPDATE person SET email='t@example.invalid' WHERE id=$1")
        .bind(TARGET)
        .execute(&pool)
        .await
        .unwrap();
    for bad in [
        "https://evil.example/x",
        "//evil.example/x",
        "/a b",
        "/a?x=1",
        "/a\r\nBcc: x",
    ] {
        assert_eq!(
            queue_as_actor(&pool, TARGET, bad, false).await,
            Err(ActionError::Invalid),
            "{bad}"
        );
    }
    assert_eq!(
        queue_as_actor(&pool, Uuid::now_v7(), PATH, false).await,
        Err(ActionError::Invalid)
    );
    assert!(states(&pool).await.is_empty());
}

#[sqlx::test(migrations = "../../migrations/core")]
async fn the_template_set_is_closed_in_the_database(pool: PgPool) {
    fixture(&pool).await;
    let company: Uuid = sqlx::query_scalar("SELECT company_id FROM person WHERE id=$1")
        .bind(ACTOR)
        .fetch_one(&pool)
        .await
        .unwrap();
    let inserted = sqlx::query(
        "INSERT INTO outbox_message (id,created_by,company_id,recipient_id,template,payload_enc)
         VALUES (gen_random_uuid(),$1,$2,$1,'anything_else','\\x00')",
    )
    .bind(ACTOR)
    .bind(company)
    .execute(&pool)
    .await;
    assert!(inserted.is_err());
    assert_eq!(
        Template::from_stored_for_test("anything_else"),
        Err(ActionError::Invalid)
    );
}

#[sqlx::test(migrations = "../../migrations/core")]
async fn rolling_back_the_action_rolls_back_the_message(pool: PgPool) {
    crate::fields::install_test_key();
    fixture(&pool).await;
    assert_eq!(
        queue_as_actor(&pool, TARGET, PATH, true).await,
        Err(ActionError::Conflict)
    );
    assert!(states(&pool).await.is_empty());
    queue_as_actor(&pool, TARGET, PATH, false).await.unwrap();
    assert_eq!(states(&pool).await.len(), 1);
}

#[sqlx::test(migrations = "../../migrations/core")]
async fn cleanup_removes_old_sent_and_failed_messages_one_audited_row_at_a_time(pool: PgPool) {
    crate::fields::install_test_key();
    fixture(&pool).await;
    for _ in 0..3 {
        queue_as_actor(&pool, TARGET, PATH, false).await.unwrap();
    }
    let first = outbox::claim(&pool).await.unwrap().unwrap();
    outbox::finish_sent(&pool, first).await.unwrap();
    assert_eq!(outbox::cleanup(&pool).await.unwrap(), 0);
    sqlx::query(
        "UPDATE outbox_message SET sent_at=clock_timestamp()-interval '31 days' WHERE state='sent'",
    )
    .execute(&pool)
    .await
    .unwrap();
    // A failed message is kept for 90 days, not 30.
    sqlx::query(
        "UPDATE outbox_message SET state='failed',updated_at=clock_timestamp()-interval '40 days',
         last_error_code='send_failed' WHERE id=(SELECT id FROM outbox_message WHERE state='queued' LIMIT 1)",
    )
    .execute(&pool)
    .await
    .unwrap();
    assert_eq!(outbox::cleanup(&pool).await.unwrap(), 1);
    sqlx::query("UPDATE outbox_message SET updated_at=clock_timestamp()-interval '91 days' WHERE state='failed'")
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(outbox::cleanup(&pool).await.unwrap(), 1);
    assert_eq!(states(&pool).await, vec![("queued".into(), 0)]);
    let audited: i64 =
        sqlx::query_scalar("SELECT count(*) FROM audit_entry WHERE action='core.outbox_cleanup'")
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(audited, 2);
}

fn rendered(subject: &str, body: &str) -> Template {
    Template::Rendered {
        subject: subject.into(),
        body: body.into(),
    }
}

#[test]
fn rendered_text_is_validated_strictly() {
    let ok = |s: &str, b: &str| rendered(s, b).validate().is_ok();
    assert!(ok("Summary", "One line\r\nTwo lines\nThree"));
    // The seal holds 1024 bytes: the longest allowed text must still seal.
    let longest = rendered(
        &"s".repeat(outbox::MAX_SUBJECT),
        &"b".repeat(outbox::MAX_BODY),
    );
    assert!(longest.validate().is_ok());
    assert!(longest.payload().len() <= crate::fields::MAX_PLAIN);
    assert!(!ok(&"s".repeat(outbox::MAX_SUBJECT + 1), "body"));
    assert!(!ok("Summary", &"b".repeat(outbox::MAX_BODY + 1)));
    // Empty, multi-line or control characters in the subject.
    for subject in ["", "  ", "a\nb", "a\r\nb", "a\tb", "a\u{0}b", "a\u{7f}b"] {
        assert!(!ok(subject, "body"), "{subject:?}");
    }
    // Body: only CRLF or LF are allowed; no lone CR, tab, NUL or other control characters.
    for body in [
        "",
        " \n",
        "a\rb",
        "a\r",
        "a\tb",
        "a\u{0}b",
        "a\u{1b}[0m",
        "a\u{85}b",
    ] {
        assert!(!ok("Summary", body), "{body:?}");
    }
}

#[test]
fn rendered_text_survives_sealing_and_keeps_its_line_breaks() {
    crate::fields::install_test_key();
    let template = rendered("Hello", "First\r\nSecond\n\nThird");
    let id = Uuid::now_v7();
    let sealed =
        crate::fields::seal("outbox_message", "payload_enc", id, &template.payload()).unwrap();
    let plain = crate::fields::open("outbox_message", "payload_enc", id, &sealed).unwrap();
    assert_eq!(Template::from_stored("rendered", &plain), Ok(template));
    assert_eq!(
        Template::from_stored("rendered", b"no line break"),
        Err(ActionError::Storage)
    );
    assert_eq!(
        Template::from_stored("rendered", b"Hi\na\x00b"),
        Err(ActionError::Invalid)
    );
}

struct QueueRendered;
impl Action for QueueRendered {
    const NAME: &'static str = "core.outbox_probe_rendered";
    const CAPABILITY: &'static str = "self";
    const AUTHORITY: AuthorityKind = AuthorityKind::ResetVerified;
    const CHANGES_ACCESS: bool = false;
    type Input = Uuid;
    type Output = Uuid;
    async fn authorize(_: &Access, _: &Uuid, _: &mut Tx<'_>) -> Result<Scope, ActionError> {
        Ok(Scope::Own)
    }
    async fn execute(
        access: &Access,
        recipient: Uuid,
        tx: &mut Tx<'_>,
    ) -> Result<(Self::Output, Vec<Event>), ActionError> {
        let template = rendered("Hello", "Counts\r\nTasks: 2");
        let own = outbox::queue(access, tx, recipient, &template).await?;
        // A person's action cannot name a company of its own.
        let company = access.company_id(tx).await?;
        let named = outbox::queue_system(access, tx, company, recipient, &template).await;
        assert_eq!(named, Err(ActionError::Denied));
        Ok((
            own,
            vec![Event {
                kind: "outbox.probe",
                subject: recipient,
            }],
        ))
    }
}

#[sqlx::test(migrations = "../../migrations/core")]
async fn a_rendered_message_is_claimed_whole_and_blanked_when_sent(pool: PgPool) {
    crate::fields::install_test_key();
    fixture(&pool).await;
    let id = dispatch::<QueueRendered>(&pool, Authority::ResetVerified(ACTOR), TARGET)
        .await
        .unwrap();
    let company: Uuid = sqlx::query_scalar("SELECT company_id FROM person WHERE id=$1")
        .bind(TARGET)
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(
        outbox::status(&pool, company, id).await,
        Ok(Some(outbox::Status::Pending))
    );
    // Another company's id sees nothing.
    assert_eq!(outbox::status(&pool, Uuid::now_v7(), id).await, Ok(None));
    let delivery = outbox::claim(&pool).await.unwrap().unwrap();
    assert_eq!(delivery.template, rendered("Hello", "Counts\r\nTasks: 2"));
    outbox::finish_sent(&pool, delivery).await.unwrap();
    assert_eq!(
        outbox::status(&pool, company, id).await,
        Ok(Some(outbox::Status::Sent))
    );
    let blank: bool = sqlx::query_scalar("SELECT payload_enc='\\x'::bytea FROM outbox_message")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert!(blank);
}
