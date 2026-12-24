//! Sending queued invoice emails. The invoice PDF is rendered at send time from the stored
//! invoice, which is final, so what is sent is always what the customer was billed.
//!
//! Neither the address nor the message is ever logged; a failure leaves only a short code.
use crate::pdf::{InvoiceDoc, money, one_line};
use crate::queries::{brand_for, invoice_company, load_doc, render};
use backbone_core::actions::ActionError;
use backbone_core::brand::Kit;
use lettre::message::header::ContentType;
use lettre::message::{Attachment, Mailbox, MultiPart, SinglePart};
use lettre::{Address, AsyncTransport, Message};
use sqlx::PgPool;
use uuid::Uuid;

/// Rows settled by one call, so a long queue never holds a job forever.
const BATCH: usize = 100;

/// What goes into one message besides the invoice itself.
pub(crate) struct Parts<'a> {
    pub pdf: Vec<u8>,
    pub message_id: &'a str,
    /// `Some(amount still owing)` makes it a payment reminder.
    pub owing: Option<i64>,
}

/// Build the message: plain words, the PDF attached, and a message id we keep.
pub(crate) fn build_message(
    from: &Mailbox,
    to: &str,
    doc: &InvoiceDoc,
    brand: &str,
    kit: &Kit,
    parts: Parts<'_>,
) -> Result<Message, ActionError> {
    let Parts {
        pdf,
        message_id,
        owing,
    } = parts;
    let text = |key: &str| {
        let number = one_line(&doc.number);
        let brand = one_line(brand);
        let total = money(doc.gross_minor, doc.currency);
        let owing = money(owing.unwrap_or(0), doc.currency);
        let due = one_line(&doc.due_on);
        kit.text_with(
            key,
            &[
                ("kind", if doc.credit { "credit" } else { "invoice" }),
                ("number", &number),
                ("brand", &brand),
                ("total", &total),
                ("owing", &owing),
                ("due", &due),
            ],
        )
        .map_err(|_| ActionError::Storage)
    };
    let (subject_key, body_key) = if owing.is_some() {
        ("finance-reminder-subject", "finance-reminder-body")
    } else {
        ("finance-email-subject", "finance-email-body")
    };
    let subject = text(subject_key)?;
    let body = text(body_key)?.replace('\n', "\r\n");
    let to: Address = to.parse().map_err(|_| ActionError::Invalid)?;
    let pdf_type = ContentType::parse("application/pdf").map_err(|_| ActionError::Storage)?;
    let filename = format!(
        "{}.pdf",
        doc.number
            .chars()
            .filter(|c| c.is_ascii_alphanumeric() || *c == '-')
            .collect::<String>()
    );
    Message::builder()
        .from(from.clone())
        .to(Mailbox::new(None, to))
        .message_id(Some(message_id.to_owned()))
        .subject(subject)
        .multipart(
            MultiPart::mixed()
                .singlepart(SinglePart::plain(body))
                .singlepart(Attachment::new(filename).body(pdf, pdf_type)),
        )
        .map_err(|_| ActionError::Invalid)
}

/// Send every queued invoice email through `transport`, oldest first, at most 100 per call.
/// Each row is claimed with `FOR UPDATE SKIP LOCKED`, so two jobs never send the same one,
/// and ends as `sent` or `failed` with its attempt counted. A failed row is kept and not
/// retried here. Returns how many were sent.
pub async fn deliver_queued<T>(
    pool: &PgPool,
    transport: &T,
    from: Mailbox,
    kit: &Kit,
) -> Result<usize, ActionError>
where
    T: AsyncTransport + Sync,
{
    let mut sent = 0;
    for _ in 0..BATCH {
        let mut tx = pool.begin().await?;
        let row: Option<(Uuid, Uuid, String, String)> = sqlx::query_as(
            "SELECT id, invoice_id, to_address, kind FROM finance_invoice_email
             WHERE status='queued' ORDER BY created_at, id LIMIT 1 FOR UPDATE SKIP LOCKED",
        )
        .fetch_optional(&mut *tx)
        .await?;
        let Some((id, invoice, to, kind)) = row else {
            break;
        };
        let message_id = format!("<{}@{}>", Uuid::now_v7(), from.email.domain());
        let outcome: Result<(), &'static str> = async {
            let company = invoice_company(&mut tx, invoice)
                .await
                .map_err(|_| "finance.mail_invoice")?;
            let (_, doc) = load_doc(&mut tx, company, invoice)
                .await
                .map_err(|_| "finance.mail_invoice")?;
            let brand = brand_for(&mut tx, company, kit)
                .await
                .map_err(|_| "finance.mail_invoice")?;
            // A reminder says what is still owing now, and is dropped if it was paid since.
            let owing = if kind == "reminder" {
                let owing: i64 = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
                    "SELECT {} FROM finance_invoice i WHERE i.id = $1",
                    crate::queries::BALANCE
                )))
                .bind(invoice)
                .fetch_one(&mut *tx)
                .await
                .map_err(|_| "finance.mail_invoice")?;
                if owing <= 0 {
                    return Err("finance.mail_settled");
                }
                Some(owing)
            } else {
                None
            };
            let name = brand.name.clone();
            let pdf = render(doc.clone(), brand)
                .await
                .map_err(|_| "finance.mail_render")?;
            let message = build_message(
                &from,
                &to,
                &doc,
                &name,
                kit,
                Parts {
                    pdf,
                    message_id: &message_id,
                    owing,
                },
            )
            .map_err(|_| "finance.mail_address")?;
            transport
                .send(message)
                .await
                .map(|_| ())
                .map_err(|_| "finance.mail_send")
        }
        .await;
        match outcome {
            Ok(()) => {
                sqlx::query(
                    "UPDATE finance_invoice_email SET status='sent', attempts=attempts+1,
                     sent_at=now(), error_code=NULL, message_id=$2 WHERE id=$1",
                )
                .bind(id)
                .bind(&message_id)
                .execute(&mut *tx)
                .await?;
                sent += 1;
            }
            Err(code) => {
                sqlx::query(
                    "UPDATE finance_invoice_email SET status='failed', attempts=attempts+1,
                     error_code=$2 WHERE id=$1",
                )
                .bind(id)
                .bind(code)
                .execute(&mut *tx)
                .await?;
            }
        }
        tx.commit().await?;
    }
    Ok(sent)
}

#[cfg(test)]
mod tests;
