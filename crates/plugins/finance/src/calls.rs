//! The calls Finance offers rule steps (decision 0041). Each runs inside the caller's
//! transaction under the caller's own access, checked against the caller's current finance
//! grant, and binds every query to the caller's company.
use crate::actions::actor_company;
use crate::pdf::money;
use crate::queries::{BALANCE, CREDITED};
use crate::totals::Currency;
use backbone_core::actions::{Access, ActionError, ActionEvent, Tx};
use backbone_core::calls::{self, CallFuture, CallOutput};
use serde::Deserialize;
use serde_json::{Value, json};
use sqlx::Row;
use uuid::Uuid;

/// Fewest days between two reminders for one invoice.
const GAP_DAYS: i32 = 7;
/// Most reminders one invoice ever gets from rules.
const CAP: i64 = 3;

/// Hand both calls to core. Call once at start-up.
pub fn register() -> Result<(), ActionError> {
    calls::register("finance.invoice_summary", invoice_summary)?;
    calls::register("finance.reminder_queue", reminder_queue)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SummaryInput {
    invoice: Uuid,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ReminderInput {
    invoice: Uuid,
    key: Uuid,
}

fn parse<T: serde::de::DeserializeOwned>(input: Value) -> Result<T, ActionError> {
    serde_json::from_value(input).map_err(|_| ActionError::Invalid)
}

struct Row_ {
    owner: Uuid,
    kind: String,
    status: String,
    number: Option<String>,
    currency: String,
    due_on: Option<String>,
    customer: String,
    email: Option<String>,
    credited: bool,
    owing: i64,
    past_due: bool,
}

/// The invoice in the caller's company, locked for the rest of the transaction.
async fn load(
    access: &Access,
    invoice: Uuid,
    tx: &mut Tx<'_>,
) -> Result<(Uuid, Row_), ActionError> {
    if invoice.is_nil() {
        return Err(ActionError::Invalid);
    }
    let company = actor_company(access.actor, tx).await?;
    let sql = format!(
        "SELECT i.owner_id, i.kind, i.status, i.number, i.currency, i.due_on::text AS due_on,
                cu.name, cu.email, {CREDITED} AS credited, {BALANCE} AS owing,
                COALESCE(i.due_on < (now() AT TIME ZONE co.timezone)::date, false) AS past_due
         FROM finance_invoice i
         JOIN finance_customer cu ON cu.id = i.customer_id
         JOIN company co ON co.id = i.company_id
         WHERE i.id = $1 AND i.company_id = $2 FOR UPDATE OF i"
    );
    let r = sqlx::query(sqlx::AssertSqlSafe(sql))
        .bind(invoice)
        .bind(company)
        .fetch_optional(&mut **tx)
        .await?
        .ok_or(ActionError::NotFound)?;
    let row = Row_ {
        owner: r.try_get("owner_id")?,
        kind: r.try_get("kind")?,
        status: r.try_get("status")?,
        number: r.try_get("number")?,
        currency: r.try_get("currency")?,
        due_on: r.try_get("due_on")?,
        customer: r.try_get("name")?,
        email: r.try_get("email")?,
        credited: r.try_get("credited")?,
        owing: r.try_get("owing")?,
        past_due: r.try_get("past_due")?,
    };
    if !access.covers(row.owner, tx).await? {
        return Err(ActionError::Denied);
    }
    Ok((company, row))
}

fn status_name(row: &Row_) -> &'static str {
    if row.status != "issued" {
        "draft"
    } else if row.kind == "credit" {
        "credit"
    } else if row.credited {
        "credited"
    } else if row.owing <= 0 {
        "paid"
    } else if row.past_due {
        "overdue"
    } else {
        "unpaid"
    }
}

/// Read only: number, status, what is owing and when it is due, for rule conditions and text.
fn invoice_summary<'a, 'b>(access: &'a Access, input: Value, tx: &'a mut Tx<'b>) -> CallFuture<'a> {
    Box::pin(async move {
        let input: SummaryInput = parse(input)?;
        let access = access.narrowed_to("finance.view", tx).await?;
        let (_, row) = load(&access, input.invoice, tx).await?;
        let owing = if row.kind == "credit" || row.status != "issued" {
            0
        } else {
            row.owing.max(0)
        };
        let text = Currency::parse(&row.currency)
            .map(|c| money(owing, c))
            .unwrap_or_default();
        Ok(CallOutput {
            value: json!({
                "number": row.number,
                "status": status_name(&row),
                "owing_minor": owing,
                "owing_text": text,
                "currency": row.currency,
                "due_on": row.due_on,
                "customer_name": row.customer,
            }),
            events: Vec::new(),
        })
    })
}

fn declined(reason: &'static str) -> CallOutput {
    CallOutput {
        value: json!({ "queued": false, "reason": reason }),
        events: Vec::new(),
    }
}

/// Queue a payment reminder email for an overdue invoice. A retry with the same key returns
/// the first result. Too soon after the last reminder, or past the cap, is a normal answer
/// with `queued: false`; a draft, paid or credited invoice, or a customer with no email, is
/// refused.
fn reminder_queue<'a, 'b>(access: &'a Access, input: Value, tx: &'a mut Tx<'b>) -> CallFuture<'a> {
    Box::pin(async move {
        let input: ReminderInput = parse(input)?;
        if input.key.is_nil() {
            return Err(ActionError::Invalid);
        }
        let access = access.narrowed_to("finance.edit", tx).await?;
        let (_, row) = load(&access, input.invoice, tx).await?;
        let earlier: Option<Uuid> = sqlx::query_scalar(
            "SELECT email_id FROM finance_reminder WHERE invoice_id = $1 AND key = $2",
        )
        .bind(input.invoice)
        .bind(input.key)
        .fetch_optional(&mut **tx)
        .await?;
        if let Some(email) = earlier {
            return Ok(CallOutput {
                value: json!({ "queued": true, "reason": "already_queued", "email": email }),
                events: Vec::new(),
            });
        }
        if row.status != "issued" || row.kind != "invoice" || row.credited || row.owing <= 0 {
            return Err(ActionError::Conflict);
        }
        let to = row
            .email
            .as_deref()
            .map(str::trim)
            .filter(|a| !a.is_empty())
            .ok_or(ActionError::Conflict)?
            .to_owned();
        if !row.past_due {
            return Ok(declined("not_overdue"));
        }
        let (count, recent): (i64, bool) = sqlx::query_as(
            "SELECT count(*), COALESCE(bool_or(created_at > now() - make_interval(days => $2)), false)
             FROM finance_reminder WHERE invoice_id = $1",
        )
        .bind(input.invoice)
        .bind(GAP_DAYS)
        .fetch_one(&mut **tx)
        .await?;
        if count >= CAP {
            return Ok(declined("cap_reached"));
        }
        if recent {
            return Ok(declined("too_soon"));
        }
        let email = Uuid::now_v7();
        sqlx::query(
            "INSERT INTO finance_invoice_email (id, created_by, invoice_id, to_address, kind)
             VALUES ($1,$2,$3,$4,'reminder')",
        )
        .bind(email)
        .bind(access.actor)
        .bind(input.invoice)
        .bind(&to)
        .execute(&mut **tx)
        .await?;
        sqlx::query(
            "INSERT INTO finance_reminder (id, created_by, invoice_id, key, email_id)
             VALUES ($1,$2,$3,$4,$5)",
        )
        .bind(Uuid::now_v7())
        .bind(access.actor)
        .bind(input.invoice)
        .bind(input.key)
        .bind(email)
        .execute(&mut **tx)
        .await?;
        Ok(CallOutput {
            value: json!({ "queued": true, "reason": "queued", "email": email }),
            events: vec![ActionEvent::empty("invoice.reminder_queued", input.invoice)],
        })
    })
}

#[cfg(test)]
mod tests;
