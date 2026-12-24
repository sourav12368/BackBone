//! Deliver password reset messages and consume durable event deliveries without exposing payloads or SMTP errors to logs.
use backbone_core::{
    actions::{
        invitation,
        outbox::{self, Template as Queued},
        reset,
    },
    db::PgPool,
};
use fluent_bundle::{FluentBundle, FluentResource};
use lettre::{AsyncSmtpTransport, AsyncTransport, Message, Tokio1Executor, message::Mailbox};
use std::{io, time::Duration};
use zeroize::Zeroizing;

pub mod events;

fn invalid() -> io::Error {
    io::Error::other("mail.config")
}

struct Template {
    from: Mailbox,
    subject: String,
    body: String,
    approval_subject: String,
    approval_body: String,
    invite_subject: String,
    invite_body: String,
}
impl Template {
    fn new(from: &str) -> io::Result<Self> {
        let mut bundle = FluentBundle::new(vec![
            "en-GB"
                .parse::<unic_langid::LanguageIdentifier>()
                .map_err(|_| invalid())?,
        ]);
        let resource = FluentResource::try_new(include_str!("../locales/en-GB.ftl").into())
            .map_err(|_| invalid())?;
        bundle.add_resource(resource).map_err(|_| invalid())?;
        let text = |id: &str| -> io::Result<String> {
            let value = bundle
                .get_message(id)
                .and_then(|m| m.value())
                .ok_or_else(invalid)?;
            let mut errors = vec![];
            let result = bundle.format_pattern(value, None, &mut errors).into_owned();
            if !errors.is_empty() {
                return Err(invalid());
            }
            Ok(result)
        };
        Ok(Self {
            from: from.parse().map_err(|_| invalid())?,
            subject: text("reset-subject")?,
            body: text("reset-body")?,
            approval_subject: text("approval-link-subject")?,
            approval_body: text("approval-link-body")?,
            invite_subject: text("invitation-subject")?,
            invite_body: text("invitation-body")?,
        })
    }
    fn message(&self, email: &str, code: &str) -> io::Result<Message> {
        Message::builder()
            .from(self.from.clone())
            .to(Mailbox::new(None, email.parse().map_err(|_| invalid())?))
            .subject(&self.subject)
            .body(format!("{}\r\n\r\n{}", self.body, code))
            .map_err(|_| invalid())
    }
    fn queued_message(&self, email: &str, queued: &Queued, origin: &str) -> io::Result<Message> {
        let (subject, body) = match queued {
            Queued::Invitation { code } => (
                self.invite_subject.as_str(),
                format!(
                    "{}\r\n\r\n{origin}/accept-invite\r\n\r\n{}",
                    self.invite_body,
                    code.as_str()
                ),
            ),
            Queued::ApprovalLink { path_with_token } => (
                self.approval_subject.as_str(),
                format!("{}\r\n\r\n{origin}{path_with_token}", self.approval_body),
            ),
            // Already written by the plugin that queued it; sent as it is.
            Queued::Rendered { subject, body } => (subject.as_str(), body.clone()),
        };
        Message::builder()
            .from(self.from.clone())
            .to(Mailbox::new(None, email.parse().map_err(|_| invalid())?))
            .subject(subject)
            .body(body)
            .map_err(|_| invalid())
    }
}

/// The site address links in email start with: `https://` anywhere, or `http://localhost` for
/// development. Anything else is refused so a token is never mailed over plain http.
fn public_origin(value: &str) -> Option<&str> {
    let (secure, rest) = match value.strip_prefix("https://") {
        Some(rest) => (true, rest),
        None => (false, value.strip_prefix("http://")?),
    };
    let (host, port) = rest.split_once(':').unwrap_or((rest, ""));
    let host_ok = !host.is_empty()
        && host.split('.').all(|label| {
            !label.is_empty()
                && label
                    .bytes()
                    .all(|c| c.is_ascii_alphanumeric() || c == b'-')
        });
    let port_ok = port.bytes().all(|c| c.is_ascii_digit()) && port.len() <= 5;
    (host_ok && port_ok && (secure || host == "localhost")).then_some(value)
}

/// Send one queued message and settle it. Returns whether a message was handled. Failures are
/// recorded as short codes; no address, link or server text is logged.
async fn deliver_queued<T: AsyncTransport + Sync>(
    pool: &PgPool,
    template: &Template,
    relay: &T,
    origin: &str,
) -> Result<bool, backbone_core::actions::ActionError> {
    let Some(delivery) = outbox::claim(pool).await? else {
        return Ok(false);
    };
    // Only messages that carry a link need the site address.
    let origin = match &delivery.template {
        Queued::ApprovalLink { .. } | Queued::Invitation { .. } => public_origin(origin),
        Queued::Rendered { .. } => Some(""),
    };
    let code = match (origin, &delivery.template) {
        (None, _) => Some("origin_config"),
        (Some(origin), queued) => match template.queued_message(&delivery.email, queued, origin) {
            Err(_) => Some("message_invalid"),
            Ok(message) => {
                match tokio::time::timeout(Duration::from_secs(30), relay.send(message)).await {
                    Ok(Ok(_)) => None,
                    _ => Some("send_failed"),
                }
            }
        },
    };
    match code {
        None => outbox::finish_sent(pool, delivery).await?,
        Some(code) => {
            eprintln!("mail.outbox_failed");
            outbox::finish_failed(pool, delivery, code).await?
        }
    }
    Ok(true)
}

async fn send_delivery<T: AsyncTransport + Sync>(
    template: &Template,
    relay: &T,
    delivery: &reset::Delivery,
) -> bool {
    match template.message(&delivery.email, &delivery.code) {
        Ok(message) => matches!(
            tokio::time::timeout(Duration::from_secs(30), relay.send(message)).await,
            Ok(Ok(_))
        ),
        Err(_) => false,
    }
}

pub fn start(pool: PgPool) -> io::Result<()> {
    start_with_handlers(pool, events::default_registry()?)
}

pub fn start_with_handlers(pool: PgPool, registry: events::HandlerRegistry) -> io::Result<()> {
    events::start_with(pool.clone(), registry, events::WorkerConfig::default())?;
    let host = std::env::var("SMTP_RELAY").unwrap_or_default();
    let from = std::env::var("SMTP_FROM").unwrap_or_default();
    if host.is_empty() && from.is_empty() {
        eprintln!("mail.disabled");
        tokio::spawn(async move {
            loop {
                if reset::cleanup(&pool).await.is_err()
                    || outbox::cleanup(&pool).await.is_err()
                    || invitation::cleanup(&pool).await.is_err()
                {
                    eprintln!("mail.cleanup_failed");
                }
                tokio::time::sleep(Duration::from_secs(2)).await;
            }
        });
        return Ok(());
    }
    if host.is_empty()
        || !host.split('.').all(|label| {
            !label.is_empty()
                && label
                    .bytes()
                    .all(|c| c.is_ascii_alphanumeric() || c == b'-')
        })
    {
        return Err(invalid());
    }
    let template = Template::new(&from)?;
    let relay = AsyncSmtpTransport::<Tokio1Executor>::relay(&host)
        .map_err(|_| invalid())?
        .timeout(Some(Duration::from_secs(10)))
        .build();
    let mut key = Zeroizing::new([0u8; 32]);
    let encoded = Zeroizing::new(std::env::var("FIELD_KEY").map_err(|_| invalid())?);
    hex::decode_to_slice(encoded.as_bytes(), key.as_mut()).map_err(|_| invalid())?;
    backbone_core::fields::install(&key).map_err(|_| invalid())?;
    let origin = std::env::var("PUBLIC_ORIGIN").unwrap_or_default();
    let outbox_pool = pool.clone();
    let outbox_template = Template::new(&from)?;
    let outbox_relay = relay.clone();
    tokio::spawn(async move {
        loop {
            if outbox::cleanup(&outbox_pool).await.is_err()
                || invitation::cleanup(&outbox_pool).await.is_err()
            {
                eprintln!("mail.cleanup_failed");
            }
            match deliver_queued(&outbox_pool, &outbox_template, &outbox_relay, &origin).await {
                Ok(true) => continue,
                Ok(false) => {}
                Err(_) => eprintln!("mail.outbox_failed"),
            }
            tokio::time::sleep(Duration::from_secs(2)).await;
        }
    });
    tokio::spawn(async move {
        loop {
            if reset::cleanup(&pool).await.is_err() {
                eprintln!("mail.cleanup_failed");
            }
            match reset::claim(&pool, &key).await {
                Ok(Some(delivery)) => {
                    let sent = send_delivery(&template, &relay, &delivery).await;
                    if reset::finish(&pool, delivery, sent).await.is_err() {
                        eprintln!("mail.ack_failed")
                    }
                    if !sent {
                        eprintln!("mail.delivery_failed")
                    }
                    continue;
                }
                Err(_) => eprintln!("mail.claim_failed"),
                Ok(None) => {}
            }
            tokio::time::sleep(Duration::from_secs(2)).await;
        }
    });
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn origin_must_be_https_or_local_development() {
        for ok in [
            "https://app.example.invalid",
            "https://app.example.invalid:8443",
            "http://localhost",
            "http://localhost:8080",
        ] {
            assert_eq!(public_origin(ok), Some(ok));
        }
        for bad in [
            "",
            "http://app.example.invalid",
            "http://localhost.evil.example",
            "https://",
            "https://a@b.example",
            "https://app.example.invalid/",
            "https://app.example.invalid/x",
            "ftp://x.example",
            "https://app.example.invalid:80a",
        ] {
            assert_eq!(public_origin(bad), None, "{bad}");
        }
    }
    #[tokio::test]
    async fn sink_receives_only_addressed_message() {
        let template = Template::new("sender@example.invalid").unwrap();
        let message = template
            .message("recipient@example.invalid", "0123456789abcdef")
            .unwrap();
        let sink = lettre::transport::stub::AsyncStubTransport::new_ok();
        sink.send(message).await.unwrap();
        let messages = sink.messages().await;
        assert_eq!(messages.len(), 1);
        assert!(messages[0].1.contains("0123456789abcdef"));
        assert!(
            template
                .message("bad\r\nBcc: other@example.invalid", "code")
                .is_err()
        );
    }

    #[sqlx::test(migrations = "../../migrations/core")]
    async fn worker_delivery_uses_stub_and_records_success_failure_and_retry(pool: PgPool) {
        const PERSON: &str = "00000000-0000-0000-0000-000000000001";
        const SYSTEM: &str = "00000000-0000-7000-8000-000000000001";
        const EMAIL: &str = "worker@example.invalid";

        sqlx::raw_sql(
            r#"
            INSERT INTO company (id,created_by,name,timezone,currency,week_start,country)
            VALUES ('00000000-0000-0000-0000-000000000002',
                    '00000000-0000-7000-8000-000000000001','Worker test','UTC','GBP',1,'GB');
            INSERT INTO person (id,company_id,created_by,name,email,status)
            VALUES ('00000000-0000-0000-0000-000000000001',
                    '00000000-0000-0000-0000-000000000002',
                    '00000000-0000-7000-8000-000000000001',
                    'Worker fixture','worker@example.invalid','active');
            INSERT INTO credential (id,created_by,person_id,password_hash)
            VALUES (gen_random_uuid(),'00000000-0000-0000-0000-000000000001',
                    '00000000-0000-0000-0000-000000000001','fixture-password-hash');
            INSERT INTO totp (id,created_by,person_id,seed_enc,last_totp_step)
            VALUES (gen_random_uuid(),'00000000-0000-0000-0000-000000000001',
                    '00000000-0000-0000-0000-000000000001',decode(repeat('01',40),'hex'),0);
            "#,
        )
        .execute(&pool)
        .await
        .unwrap();

        let key = [0x42; 32];
        let template = Template::new("sender@example.invalid").unwrap();

        reset::request(&pool, &key, EMAIL).await.unwrap();
        let first = reset::claim(&pool, &key).await.unwrap().unwrap();
        let first_code = first.code.to_string();
        assert_eq!(first.email, EMAIL);
        let success_sink = lettre::transport::stub::AsyncStubTransport::new_ok();
        assert!(send_delivery(&template, &success_sink, &first).await);
        let messages = success_sink.messages().await;
        assert_eq!(messages.len(), 1);
        assert!(messages[0].1.contains("To: worker@example.invalid"));
        assert!(messages[0].1.contains(&first_code));
        reset::finish(&pool, first, true).await.unwrap();

        let first_state: (bool, i16, bool) = sqlx::query_as(
            "SELECT outbox_enc IS NOT NULL,attempts,lease IS NOT NULL
             FROM password_reset WHERE person_id=$1::uuid",
        )
        .bind(PERSON)
        .fetch_one(&pool)
        .await
        .unwrap();
        assert_eq!(first_state, (false, 1, false));

        reset::request(&pool, &key, EMAIL).await.unwrap();
        let failed = reset::claim(&pool, &key).await.unwrap().unwrap();
        let failed_code = failed.code.to_string();
        let failure_sink = lettre::transport::stub::AsyncStubTransport::new_error();
        assert!(!send_delivery(&template, &failure_sink, &failed).await);
        let failed_messages = failure_sink.messages().await;
        assert_eq!(failed_messages.len(), 1);
        assert!(failed_messages[0].1.contains("To: worker@example.invalid"));
        assert!(failed_messages[0].1.contains(&failed_code));
        reset::finish(&pool, failed, false).await.unwrap();

        let retry_state: (bool, i16, bool, bool) = sqlx::query_as(
            "SELECT outbox_enc IS NOT NULL,attempts,lease IS NOT NULL,
                    next_attempt > clock_timestamp()
             FROM password_reset WHERE person_id=$1::uuid",
        )
        .bind(PERSON)
        .fetch_one(&pool)
        .await
        .unwrap();
        assert_eq!(retry_state, (true, 1, false, true));

        // Make the retry eligible immediately; this changes only the test fixture clock.
        sqlx::query(
            "UPDATE password_reset SET next_attempt=clock_timestamp() WHERE person_id=$1::uuid",
        )
        .bind(PERSON)
        .execute(&pool)
        .await
        .unwrap();
        let retry = reset::claim(&pool, &key).await.unwrap().unwrap();
        assert_eq!(retry.email, EMAIL);
        let retry_sink = lettre::transport::stub::AsyncStubTransport::new_ok();
        assert!(send_delivery(&template, &retry_sink, &retry).await);
        let retry_messages = retry_sink.messages().await;
        assert_eq!(retry_messages.len(), 1);
        assert!(retry_messages[0].1.contains("To: worker@example.invalid"));
        reset::finish(&pool, retry, true).await.unwrap();

        let final_state: (bool, i16, bool) = sqlx::query_as(
            "SELECT outbox_enc IS NOT NULL,attempts,lease IS NOT NULL
             FROM password_reset WHERE person_id=$1::uuid",
        )
        .bind(PERSON)
        .fetch_one(&pool)
        .await
        .unwrap();
        assert_eq!(final_state, (false, 2, false));

        let event_counts: (i64, i64, i64, i64, i64) = sqlx::query_as(
            "SELECT
                count(*) FILTER (WHERE kind='password.requested'),
                count(*) FILTER (WHERE kind='reset.claimed'),
                count(*) FILTER (WHERE kind='reset.delivered'),
                count(*) FILTER (WHERE kind='reset.failed'),
                count(*) FILTER (
                    WHERE created_by<>$1::uuid OR subject<>$2::uuid
                       OR payload<>'{}'::jsonb OR error IS NOT NULL
                )
             FROM event",
        )
        .bind(SYSTEM)
        .bind(PERSON)
        .fetch_one(&pool)
        .await
        .unwrap();
        assert_eq!(event_counts, (2, 3, 2, 1, 0));

        let audit_counts: (i64, i64, i64, i64) = sqlx::query_as(
            "SELECT count(*),
                count(*) FILTER (WHERE actor_kind='system' AND actor IS NULL
                                 AND created_by=$1::uuid AND subject=$2::uuid),
                count(*) FILTER (WHERE before IS NOT NULL OR after IS NOT NULL),
                count(*) FILTER (WHERE action IN
                    ('core.reset_request','core.reset_claim','core.reset_delivery'))
             FROM audit_entry",
        )
        .bind(SYSTEM)
        .bind(PERSON)
        .fetch_one(&pool)
        .await
        .unwrap();
        assert_eq!(audit_counts, (8, 8, 0, 8));

        let event_data: Vec<(String, Option<String>)> =
            sqlx::query_as("SELECT payload::text,error FROM event")
                .fetch_all(&pool)
                .await
                .unwrap();
        let audit_data: Vec<(Option<String>, Option<String>)> =
            sqlx::query_as("SELECT before::text,after::text FROM audit_entry")
                .fetch_all(&pool)
                .await
                .unwrap();
        let stored_metadata = format!("{event_data:?}{audit_data:?}");
        assert!(!stored_metadata.contains(EMAIL));
        assert!(!stored_metadata.contains(&first_code));
        assert!(!stored_metadata.contains(&failed_code));
    }

    async fn outbox_fixture(pool: &PgPool) -> uuid::Uuid {
        backbone_core::fields::install_test_key();
        sqlx::raw_sql(
            "INSERT INTO company (id,created_by,name,timezone,currency,week_start,country)
             VALUES ('00000000-0000-0000-0000-000000000002','00000000-0000-7000-8000-000000000001',
                     'Worker test','UTC','GBP',1,'GB');
             INSERT INTO person (id,company_id,created_by,name,email,status)
             VALUES ('00000000-0000-0000-0000-000000000001','00000000-0000-0000-0000-000000000002',
                     '00000000-0000-7000-8000-000000000001','Approver','approver@example.invalid','active');",
        )
        .execute(pool)
        .await
        .unwrap();
        let id = uuid::Uuid::now_v7();
        let sealed = backbone_core::fields::seal(
            "outbox_message",
            "payload_enc",
            id,
            b"/app/people/approve/abcdef0123",
        )
        .unwrap();
        sqlx::query(
            "INSERT INTO outbox_message (id,created_by,company_id,recipient_id,template,payload_enc)
             VALUES ($1,'00000000-0000-0000-0000-000000000001','00000000-0000-0000-0000-000000000002',
                     '00000000-0000-0000-0000-000000000001','approval_link',$2)",
        )
        .bind(id)
        .bind(sealed)
        .execute(pool)
        .await
        .unwrap();
        id
    }

    async fn message_state(pool: &PgPool) -> (String, i16, Option<String>) {
        sqlx::query_as("SELECT state,attempts,last_error_code FROM outbox_message")
            .fetch_one(pool)
            .await
            .unwrap()
    }

    #[sqlx::test(migrations = "../../migrations/core")]
    async fn queued_approval_link_is_sent_to_the_current_address_with_an_absolute_link(
        pool: PgPool,
    ) {
        outbox_fixture(&pool).await;
        let template = Template::new("sender@example.invalid").unwrap();
        let sink = lettre::transport::stub::AsyncStubTransport::new_ok();
        assert!(
            deliver_queued(&pool, &template, &sink, "https://app.example.invalid")
                .await
                .unwrap()
        );
        let messages = sink.messages().await;
        assert_eq!(messages.len(), 1);
        assert!(messages[0].1.contains("To: approver@example.invalid"));
        assert!(
            messages[0]
                .1
                .contains("https://app.example.invalid/app/people/approve/abcdef0123")
        );
        assert_eq!(message_state(&pool).await, ("sent".into(), 1, None));
        assert!(
            !deliver_queued(&pool, &template, &sink, "https://app.example.invalid")
                .await
                .unwrap()
        );
        assert_eq!(sink.messages().await.len(), 1);
    }

    #[sqlx::test(migrations = "../../migrations/core")]
    async fn failed_sends_are_retried_then_marked_failed_with_a_code(pool: PgPool) {
        outbox_fixture(&pool).await;
        let template = Template::new("sender@example.invalid").unwrap();
        let sink = lettre::transport::stub::AsyncStubTransport::new_error();
        for _ in 0..3 {
            assert!(
                deliver_queued(&pool, &template, &sink, "https://app.example.invalid")
                    .await
                    .unwrap()
            );
            sqlx::query("UPDATE outbox_message SET next_attempt=clock_timestamp()")
                .execute(&pool)
                .await
                .unwrap();
        }
        assert_eq!(
            message_state(&pool).await,
            ("failed".into(), 3, Some("send_failed".into()))
        );
        assert!(
            !deliver_queued(&pool, &template, &sink, "https://app.example.invalid")
                .await
                .unwrap()
        );
    }

    #[sqlx::test(migrations = "../../migrations/core")]
    async fn an_insecure_origin_sends_nothing_and_records_origin_config(pool: PgPool) {
        outbox_fixture(&pool).await;
        let template = Template::new("sender@example.invalid").unwrap();
        let sink = lettre::transport::stub::AsyncStubTransport::new_ok();
        deliver_queued(&pool, &template, &sink, "http://app.example.invalid")
            .await
            .unwrap();
        assert!(sink.messages().await.is_empty());
        assert_eq!(
            message_state(&pool).await,
            ("queued".into(), 1, Some("origin_config".into()))
        );
    }

    #[sqlx::test(migrations = "../../migrations/core")]
    async fn an_inactive_recipient_is_failed_without_sending(pool: PgPool) {
        outbox_fixture(&pool).await;
        sqlx::query("UPDATE person SET status='inactive'")
            .execute(&pool)
            .await
            .unwrap();
        let template = Template::new("sender@example.invalid").unwrap();
        let sink = lettre::transport::stub::AsyncStubTransport::new_ok();
        assert!(
            !deliver_queued(&pool, &template, &sink, "https://app.example.invalid")
                .await
                .unwrap()
        );
        assert!(sink.messages().await.is_empty());
        assert_eq!(
            message_state(&pool).await,
            ("failed".into(), 0, Some("recipient_inactive".into()))
        );
    }

    #[sqlx::test(migrations = "../../migrations/core")]
    async fn a_rendered_message_is_sent_as_written_without_a_site_address(pool: PgPool) {
        let link = outbox_fixture(&pool).await;
        sqlx::query("DELETE FROM outbox_message WHERE id=$1")
            .bind(link)
            .execute(&pool)
            .await
            .unwrap();
        let id = uuid::Uuid::now_v7();
        let sealed = backbone_core::fields::seal(
            "outbox_message",
            "payload_enc",
            id,
            b"Weekly summary\nTasks added: 2\r\nNew leads: 0",
        )
        .unwrap();
        sqlx::query(
            "INSERT INTO outbox_message (id,created_by,company_id,recipient_id,template,payload_enc)
             VALUES ($1,'00000000-0000-0000-0000-000000000001','00000000-0000-0000-0000-000000000002',
                     '00000000-0000-0000-0000-000000000001','rendered',$2)",
        )
        .bind(id)
        .bind(sealed)
        .execute(&pool)
        .await
        .unwrap();
        let template = Template::new("sender@example.invalid").unwrap();
        let sink = lettre::transport::stub::AsyncStubTransport::new_ok();
        // The site address is unset: only link messages need it.
        assert!(deliver_queued(&pool, &template, &sink, "").await.unwrap());
        let messages = sink.messages().await;
        assert_eq!(messages.len(), 1);
        assert!(messages[0].1.contains("To: approver@example.invalid"));
        assert!(messages[0].1.contains("Subject: Weekly summary"));
        assert!(messages[0].1.contains("Tasks added: 2"));
        assert_eq!(message_state(&pool).await, ("sent".into(), 1, None));
        let blank: bool = sqlx::query_scalar("SELECT payload_enc='\\x'::bytea FROM outbox_message")
            .fetch_one(&pool)
            .await
            .unwrap();
        assert!(blank);
    }

    #[sqlx::test(migrations = "../../migrations/core")]
    async fn queued_invitation_sends_fixed_url_and_separate_code_and_handles_origin_and_retry(
        pool: PgPool,
    ) {
        backbone_core::fields::install_test_key();
        sqlx::raw_sql(
            "INSERT INTO company (id,created_by,name,timezone,currency,week_start,country)
             VALUES ('00000000-0000-0000-0000-000000000002','00000000-0000-7000-8000-000000000001',
                     'Worker test','UTC','GBP',1,'GB');
             INSERT INTO person (id,company_id,created_by,name,email,status)
             VALUES ('00000000-0000-0000-0000-000000000001','00000000-0000-0000-0000-000000000002',
                     '00000000-0000-7000-8000-000000000001','New Hire','newhire@example.invalid','invited');",
        )
        .execute(&pool)
        .await
        .unwrap();
        let msg_id = uuid::Uuid::now_v7();
        sqlx::query(
            "INSERT INTO outbox_message (id,created_by,company_id,recipient_id,template,payload_enc)
             VALUES ($1,'00000000-0000-0000-0000-000000000001','00000000-0000-0000-0000-000000000002',
                     '00000000-0000-0000-0000-000000000001','staff_invitation','\\x'::bytea)",
        )
        .bind(msg_id)
        .execute(&pool)
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO staff_invitation (person_id,message_id,created_by)
             VALUES ('00000000-0000-0000-0000-000000000001',$1,'00000000-0000-0000-0000-000000000001')",
        )
        .bind(msg_id)
        .execute(&pool)
        .await
        .unwrap();

        let template = Template::new("sender@example.invalid").unwrap();
        let bad_sink = lettre::transport::stub::AsyncStubTransport::new_ok();
        // Plain HTTP non-localhost origin sends nothing.
        assert!(
            deliver_queued(&pool, &template, &bad_sink, "http://app.example.invalid")
                .await
                .unwrap()
        );
        assert!(bad_sink.messages().await.is_empty());
        assert_eq!(
            message_state(&pool).await,
            ("queued".into(), 1, Some("origin_config".into()))
        );

        // Retry with valid HTTPS origin succeeds and never embeds the code in the URL.
        sqlx::query("UPDATE outbox_message SET next_attempt=clock_timestamp()")
            .execute(&pool)
            .await
            .unwrap();
        let ok_sink = lettre::transport::stub::AsyncStubTransport::new_ok();
        assert!(
            deliver_queued(&pool, &template, &ok_sink, "https://app.example.invalid")
                .await
                .unwrap()
        );
        let messages = ok_sink.messages().await;
        assert_eq!(messages.len(), 1);
        let body = &messages[0].1;
        assert!(body.contains("To: newhire@example.invalid"));
        assert!(body.contains("https://app.example.invalid/accept-invite\r\n"));
        assert!(!body.contains("/accept-invite?"));
        assert!(!body.contains("/accept-invite/"));
        assert_eq!(message_state(&pool).await, ("sent".into(), 2, None));
        let audit_dump: String = sqlx::query_scalar(
            "SELECT COALESCE(string_agg(COALESCE(before::text,'')||COALESCE(after::text,''), ' '), '') FROM audit_entry",
        )
        .fetch_one(&pool)
        .await
        .unwrap();
        assert!(!audit_dump.contains("newhire@example.invalid"));

        // Expired invitation cleanup runs cleanly without sending.
        sqlx::query(
            "UPDATE staff_invitation SET expires_at = clock_timestamp() - interval '1 minute'",
        )
        .execute(&pool)
        .await
        .unwrap();
        assert_eq!(invitation::cleanup(&pool).await.unwrap(), 1);
    }
}
