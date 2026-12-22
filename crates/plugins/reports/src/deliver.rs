//! Delivery of built digests (decision 0046). Email goes out through a transport the caller
//! hands in, so the worker uses the SMTP relay and the tests use lettre's stub. Nothing here
//! opens a connection by itself.
//!
//! Building and marking digests are system actions (decision 0046), so the worker needs no
//! session: it calls `run_system::<DigestBuildDue>`, delivers, and records each outcome with
//! `reports.digest_mark`. Nothing here writes a digest around an action.
use crate::actions::{DigestMark, DigestWhatsappSend, MarkInput, Outcome, WhatsappInput};
use crate::queries::{KINDS, kind_label};
use backbone_core::actions::{ActionError, run_system};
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

/// Record how delivering a queued digest went, through `reports.digest_mark`. Returns false
/// when it was not queued, so a second worker that raced this one does nothing.
pub async fn mark(pool: &PgPool, digest: Uuid, outcome: Outcome) -> Result<bool, ActionError> {
    match run_system::<DigestMark>(pool, MarkInput { digest, outcome }).await {
        Ok(()) => Ok(true),
        Err(ActionError::NotFound) => Ok(false),
        Err(other) => Err(other),
    }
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
    let outcome = if sent { Outcome::Sent } else { Outcome::Failed };
    mark(pool, digest.id, outcome).await?;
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

/// Deliver every queued WhatsApp digest through the system action
/// `reports.digest_whatsapp_send`, which sends only to a number that opted in. A refusal marks
/// that digest failed and goes on. Needs no session and no mail relay.
pub async fn deliver_whatsapp(pool: &PgPool) -> Result<Pass, ActionError> {
    let mut pass = Pass::default();
    for digest in due_digests(pool, 100).await? {
        if digest.channel != "whatsapp" {
            continue;
        }
        let input = WhatsappInput { digest: digest.id };
        if run_system::<DigestWhatsappSend>(pool, input).await.is_ok() {
            pass.sent += 1;
        } else {
            mark(pool, digest.id, Outcome::Failed).await?;
            pass.failed += 1;
        }
    }
    Ok(pass)
}

/// Deliver every queued digest: email through `transport`, then WhatsApp.
pub async fn deliver_queued<T: AsyncTransport + Sync>(
    pool: &PgPool,
    transport: &T,
    from: &Mailbox,
    kit: &Kit,
) -> Result<Pass, ActionError> {
    let email = deliver_emails(pool, transport, from, kit).await?;
    let whatsapp = deliver_whatsapp(pool).await?;
    Ok(Pass {
        sent: email.sent + whatsapp.sent,
        failed: email.failed + whatsapp.failed,
    })
}
