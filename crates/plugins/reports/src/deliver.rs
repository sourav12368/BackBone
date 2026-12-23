//! Delivery of built digests (decision 0046). Email does not leave from here: this module
//! renders each queued email digest with the brand kit and hands the text to the shared
//! outgoing queue (decision 0045) through `reports.digest_email_queue`, which also moves the
//! digest to `handed_over` in the same transaction. The worker that owns the mail relay sends
//! it; [`settle_emails`] later copies the queue's outcome onto the digest. Nothing here
//! opens a connection.
//!
//! Building, handing over and marking digests are system actions (decision 0046), so the
//! worker needs no session. Nothing here writes a digest around an action.
use crate::actions::{
    DigestEmailQueue, DigestMark, DigestWhatsappSend, EmailQueueInput, MarkInput, Outcome,
    WhatsappInput,
};
use crate::queries::{KINDS, kind_label};
use backbone_core::actions::outbox::{self, Status};
use backbone_core::actions::{ActionError, run_system};
use backbone_core::brand::Kit;
use sqlx::PgPool;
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
                  d.counts::text AS "counts!"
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

/// What one delivery pass did. `handed_over` counts email digests given to the outgoing
/// queue; `sent` and `failed` count digests that reached their final state in this pass.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Pass {
    pub handed_over: usize,
    pub sent: usize,
    pub failed: usize,
}

/// Render one email digest and hand it to the outgoing queue. Returns whether it was handed
/// over. A digest that cannot be rendered, or whose person can no longer be mailed (inactive,
/// no address), is marked failed; a queue failure that is not the digest's fault is returned
/// and the digest stays `queued` for the next pass.
pub async fn hand_over_email(
    pool: &PgPool,
    kit: &Kit,
    digest: &Digest,
) -> Result<bool, ActionError> {
    let Ok((subject, body)) = render_email(kit, digest) else {
        mark(pool, digest.id, Outcome::Failed).await?;
        return Ok(false);
    };
    let input = EmailQueueInput {
        digest: digest.id,
        subject,
        body,
    };
    match run_system::<DigestEmailQueue>(pool, input).await {
        Ok(_) => Ok(true),
        // Someone else handed it over first.
        Err(ActionError::NotFound) => Ok(false),
        Err(ActionError::Invalid) => {
            mark(pool, digest.id, Outcome::Failed).await?;
            Ok(false)
        }
        Err(other) => Err(other),
    }
}

/// Hand every queued email digest to the outgoing queue, once each. A failure marks that
/// digest failed and goes on. This needs no session and no mail relay: with no relay the
/// messages simply wait in the queue.
pub async fn deliver_emails(pool: &PgPool, kit: &Kit) -> Result<Pass, ActionError> {
    let mut pass = Pass::default();
    for digest in due_digests(pool, 100).await? {
        if digest.channel != "email" {
            continue;
        }
        if hand_over_email(pool, kit, &digest).await? {
            pass.handed_over += 1;
        } else {
            pass.failed += 1;
        }
    }
    Ok(pass)
}

/// Copy the outgoing queue's outcome onto every `handed_over` digest: `sent` once the worker
/// handed the message to the mail relay, `failed` once the queue gave up. A message still
/// waiting, or one the queue has already cleaned up, leaves the digest as it is. The queue's
/// state is read through `backbone_core::actions::outbox::status`.
pub async fn settle_emails(pool: &PgPool) -> Result<Pass, ActionError> {
    let rows = sqlx::query!(
        r#"SELECT d.id, s.company_id, d.outbox_message_id AS "message!"
           FROM reports_digest d JOIN reports_digest_schedule s ON s.id = d.schedule_id
           WHERE d.status = 'handed_over' AND d.outbox_message_id IS NOT NULL
           ORDER BY d.created_at, d.id
           LIMIT 100"#
    )
    .fetch_all(pool)
    .await?;
    let mut pass = Pass::default();
    for row in rows {
        match outbox::status(pool, row.company_id, row.message).await? {
            Some(Status::Sent) if mark(pool, row.id, Outcome::Sent).await? => pass.sent += 1,
            Some(Status::Failed) if mark(pool, row.id, Outcome::Failed).await? => pass.failed += 1,
            _ => {}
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

/// One delivery pass: settle the digests the outgoing queue has finished, hand queued email
/// digests to it, then send queued WhatsApp digests.
pub async fn deliver_queued(pool: &PgPool, kit: &Kit) -> Result<Pass, ActionError> {
    let settled = settle_emails(pool).await?;
    let email = deliver_emails(pool, kit).await?;
    let whatsapp = deliver_whatsapp(pool).await?;
    Ok(Pass {
        handed_over: email.handed_over,
        sent: settled.sent + whatsapp.sent,
        failed: settled.failed + email.failed + whatsapp.failed,
    })
}
