//! Delivery of built digests (decision 0046). Email goes out through a transport the caller
//! hands in, so the worker uses the SMTP relay and the tests use lettre's stub. Nothing here
//! opens a connection by itself.
//!
//! Two gaps are kept in the open. `mark_sent` and `mark_failed` change only the status of a
//! digest this plugin owns, but they run from the worker, which holds no session, so they
//! are plain functions and not actions with an audit entry. `build_due` needs the session of
//! a person who may act for each schedule, because decision 0033 has no scheduled authority
//! for this plugin. Both close when core gains one.
use crate::actions::{DigestBuild, DigestWhatsappSend};
use crate::queries::{KINDS, kind_label};
use backbone_core::actions::{ActionError, Ctx, run};
use backbone_core::brand::Kit;
use lettre::message::Mailbox;
use lettre::{AsyncTransport, Message};
use sqlx::PgPool;
use std::time::Duration;
use uuid::Uuid;

/// A queued digest with what delivery needs: where it goes and the counts to show.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Digest {
    pub id: Uuid,
    pub person: Uuid,
    pub channel: String,
    pub frequency: String,
    /// `YYYY-MM-DD`
    pub period_start: String,
    /// `YYYY-MM-DD`
    pub period_end: String,
    /// One entry per counted kind, in [`KINDS`] order.
    pub counts: Vec<(String, i64)>,
    /// The person's email address; used only by the email channel.
    pub email: String,
}

/// The label key naming the period a digest covers.
fn frequency_label(frequency: &str) -> &'static str {
    match frequency {
        "weekly" => "reports-subject-weekly",
        "monthly" => "reports-subject-monthly",
        _ => "reports-subject-daily",
    }
}

/// The subject and plain-text body of a digest email: counts only, in the company's words.
/// Every word comes from the kit's labels and the kit's own name, so a client kit changes it.
pub fn render_email(kit: &Kit, digest: &Digest) -> Result<(String, String), &'static str> {
    let period = if digest.period_start == digest.period_end {
        digest.period_start.clone()
    } else {
        format!("{} - {}", digest.period_start, digest.period_end)
    };
    let vars = [("name", kit.name.as_str()), ("period", period.as_str())];
    let subject = kit.text_with(frequency_label(&digest.frequency), &vars)?;
    let mut body = kit.text_with("reports-email-intro", &vars)?;
    body.push_str("\r\n\r\n");
    let mut shown = false;
    for (kind, total) in &digest.counts {
        let Some(label) = kind_label(kind) else {
            continue;
        };
        shown = true;
        body.push_str(&format!("{}: {total}\r\n", kit.text(label)?));
    }
    if !shown {
        body.push_str(&kit.text("reports-email-empty")?);
        body.push_str("\r\n");
    }
    body.push_str("\r\n");
    body.push_str(&kit.text_with("reports-email-footer", &vars)?);
    Ok((subject, body))
}

fn parse_counts(text: &str) -> Vec<(String, i64)> {
    let value: serde_json::Value = serde_json::from_str(text).unwrap_or_default();
    KINDS
        .iter()
        .map(|(kind, _)| {
            let total = value.get(*kind).and_then(serde_json::Value::as_i64);
            ((*kind).to_owned(), total.unwrap_or(0))
        })
        .collect()
}

/// Queued digests, oldest first, at most `limit`, for people who are still active. A digest
/// is only queued once its send time has passed, so every queued one is due.
pub async fn due_digests(pool: &PgPool, limit: i64) -> Result<Vec<Digest>, ActionError> {
    let rows = sqlx::query!(
        r#"SELECT d.id, s.person_id, s.channel, s.frequency,
                  d.period_start::text AS "period_start!", d.period_end::text AS "period_end!",
                  d.counts::text AS "counts!", p.email
           FROM reports_digest d
           JOIN reports_digest_schedule s ON s.id = d.schedule_id
           JOIN person p ON p.id = s.person_id
             AND p.status = 'active' AND p.anonymized_at IS NULL
           WHERE d.status = 'queued'
           ORDER BY d.created_at, d.id
           LIMIT $1"#,
        limit
    )
    .fetch_all(pool)
    .await?;
    Ok(rows
        .into_iter()
        .map(|r| Digest {
            id: r.id,
            person: r.person_id,
            channel: r.channel,
            frequency: r.frequency,
            period_start: r.period_start,
            period_end: r.period_end,
            counts: parse_counts(&r.counts),
            email: r.email,
        })
        .collect())
}

/// Record that a queued digest went out. Returns false when it was not queued, so a second
/// worker that raced this one does nothing.
pub async fn mark_sent(pool: &PgPool, digest: Uuid) -> Result<bool, ActionError> {
    finish(pool, digest, "sent").await
}

/// Record that a queued digest could not be sent. It is not retried.
pub async fn mark_failed(pool: &PgPool, digest: Uuid) -> Result<bool, ActionError> {
    finish(pool, digest, "failed").await
}

async fn finish(pool: &PgPool, digest: Uuid, status: &str) -> Result<bool, ActionError> {
    let done = sqlx::query!(
        "UPDATE reports_digest
         SET status=$2, sent_at=CASE WHEN $2='sent' THEN now() END, updated_at=now()
         WHERE id=$1 AND status='queued'",
        digest,
        status
    )
    .execute(pool)
    .await?;
    Ok(done.rows_affected() == 1)
}

/// Send one email digest through `transport` and record the result. A send that takes more
/// than 30 seconds counts as failed. Returns whether it was sent.
pub async fn send_email<T: AsyncTransport + Sync>(
    pool: &PgPool,
    transport: &T,
    from: &Mailbox,
    kit: &Kit,
    digest: &Digest,
) -> Result<bool, ActionError> {
    let sent = match (render_email(kit, digest), digest.email.parse()) {
        (Ok((subject, body)), Ok(to)) => {
            match Message::builder()
                .from(from.clone())
                .to(Mailbox::new(None, to))
                .subject(subject)
                .body(body)
            {
                Ok(message) => matches!(
                    tokio::time::timeout(Duration::from_secs(30), transport.send(message)).await,
                    Ok(Ok(_))
                ),
                Err(_) => false,
            }
        }
        _ => false,
    };
    if sent {
        mark_sent(pool, digest.id).await?;
    } else {
        mark_failed(pool, digest.id).await?;
    }
    Ok(sent)
}

/// What one delivery pass did.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Pass {
    pub sent: usize,
    pub failed: usize,
}

/// Deliver every queued email digest through `transport`. A failure marks that digest failed
/// and goes on. This needs no session, so the worker can run it on its own.
pub async fn deliver_emails<T: AsyncTransport + Sync>(
    pool: &PgPool,
    transport: &T,
    from: &Mailbox,
    kit: &Kit,
) -> Result<Pass, ActionError> {
    let mut pass = Pass::default();
    for digest in due_digests(pool, 100).await? {
        if digest.channel != "email" {
            continue;
        }
        if send_email(pool, transport, from, kit, &digest).await? {
            pass.sent += 1;
        } else {
            pass.failed += 1;
        }
    }
    Ok(pass)
}

/// Deliver every queued digest: email through `transport`, WhatsApp through the
/// `whatsapp.digest_send` call under `ctx`. A failure marks that digest failed and goes on.
pub async fn deliver_queued<T: AsyncTransport + Sync>(
    ctx: &Ctx<'_>,
    transport: &T,
    from: &Mailbox,
    kit: &Kit,
) -> Result<Pass, ActionError> {
    let mut pass = deliver_emails(ctx.pool, transport, from, kit).await?;
    for digest in due_digests(ctx.pool, 100).await? {
        if digest.channel != "whatsapp" {
            continue;
        }
        let input = crate::actions::WhatsappInput { digest: digest.id };
        if run::<DigestWhatsappSend>(ctx, input).await.is_ok() {
            pass.sent += 1;
        } else {
            mark_failed(ctx.pool, digest.id).await?;
            pass.failed += 1;
        }
    }
    Ok(pass)
}

/// Build every digest that is due among the schedules the caller may act for (their own, or
/// everyone's with All scope). Returns how many new digests were made; a schedule already
/// built for its period adds nothing.
pub async fn build_due(ctx: &Ctx<'_>) -> Result<usize, ActionError> {
    let schedules = sqlx::query_scalar!(
        r#"SELECT s.id FROM reports_digest_schedule s
           WHERE s.enabled AND s.company_id = (
               SELECT p.company_id FROM session x JOIN person p ON p.id = x.person_id
               WHERE x.token_hash = $1 AND x.expires_at > clock_timestamp())
           ORDER BY s.id"#,
        &ctx.session_hash[..]
    )
    .fetch_all(ctx.pool)
    .await?;
    let mut made = 0;
    for schedule in schedules {
        match run::<DigestBuild>(ctx, crate::actions::BuildInput { schedule }).await {
            Ok(Some(_)) => made += 1,
            // Not theirs to build, or not due: the next pass looks again.
            Ok(None) | Err(ActionError::Denied | ActionError::NotFound) => {}
            Err(other) => return Err(other),
        }
    }
    Ok(made)
}
