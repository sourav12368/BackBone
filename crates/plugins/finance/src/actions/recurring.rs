//! Recurring invoices: a template says what to bill and how often; a run turns every due
//! period into one draft invoice. Issuing a generated draft stays a human action.
use super::{LineInput, actor_company, compute, currency, customer_row, lines_ok, note_ok};
use backbone_core::actions::{
    Access, Action, ActionError, AuthorityKind, Event, Scope, Tx, Validate,
};
use backbone_core::dates;
use serde::Deserialize;
use uuid::Uuid;

/// Most periods one run creates for one template. The rest follow on the next run.
const CATCH_UP_MAX: i32 = 12;

#[derive(Deserialize, Debug, Clone)]
#[serde(deny_unknown_fields)]
pub struct RecurringInput {
    /// `None` creates a template; `Some` replaces one.
    pub id: Option<Uuid>,
    pub customer: Uuid,
    /// `GBP` or `EUR`.
    pub currency: String,
    /// `monthly`, `quarterly` or `yearly`.
    pub frequency: String,
    /// The period date of the next invoice, `YYYY-MM-DD`. Its day of month is the anchor.
    pub next_run_on: String,
    /// The last period date that may still be billed, `YYYY-MM-DD`.
    pub ends_on: Option<String>,
    pub active: bool,
    /// Days between a period date and the invoice's due date, 0 to 120.
    pub due_in_days: u32,
    pub note: String,
    pub lines: Vec<LineInput>,
}

impl Validate for RecurringInput {
    fn validate(&self) -> Result<(), ActionError> {
        currency(&self.currency)?;
        if !matches!(self.frequency.as_str(), "monthly" | "quarterly" | "yearly") {
            return Err(ActionError::Invalid);
        }
        let first = dates::parse(&self.next_run_on).ok_or(ActionError::Invalid)?;
        if let Some(end) = &self.ends_on
            && dates::parse(end).ok_or(ActionError::Invalid)? < first
        {
            return Err(ActionError::Invalid);
        }
        if self.due_in_days > 120 || !note_ok(&self.note) {
            return Err(ActionError::Invalid);
        }
        lines_ok(&self.lines)?;
        compute(currency(&self.currency)?, &self.lines, false)?;
        Ok(())
    }
}

pub struct Save;

impl Action for Save {
    const NAME: &'static str = "finance.recurring_save";
    const CAPABILITY: &'static str = "finance.edit";
    const AUTHORITY: AuthorityKind = AuthorityKind::Session;
    const CHANGES_ACCESS: bool = false;
    type Input = RecurringInput;
    type Output = Uuid;

    async fn authorize(
        access: &Access,
        input: &RecurringInput,
        tx: &mut Tx<'_>,
    ) -> Result<Scope, ActionError> {
        let company = actor_company(access.actor, tx).await?;
        let customer = customer_row(tx, company, input.customer).await?;
        if !access.covers(customer.owner, tx).await? {
            return Err(ActionError::Denied);
        }
        if let Some(id) = input.id {
            let owner: Uuid = sqlx::query_scalar(
                "SELECT owner_id FROM finance_recurring WHERE id=$1 AND company_id=$2 FOR UPDATE",
            )
            .bind(id)
            .bind(company)
            .fetch_optional(&mut **tx)
            .await?
            .ok_or(ActionError::NotFound)?;
            if !access.covers(owner, tx).await? {
                return Err(ActionError::Denied);
            }
        }
        Ok(access.scope)
    }

    async fn execute(
        access: &Access,
        input: RecurringInput,
        tx: &mut Tx<'_>,
    ) -> Result<(Uuid, Vec<Event>), ActionError> {
        let company = actor_company(access.actor, tx).await?;
        let id = input.id.unwrap_or_else(Uuid::now_v7);
        let (_, _, day) = dates::parse(&input.next_run_on).ok_or(ActionError::Invalid)?;
        let due = i32::try_from(input.due_in_days).map_err(|_| ActionError::Invalid)?;
        if input.id.is_some() {
            sqlx::query("DELETE FROM finance_recurring_line WHERE recurring_id=$1")
                .bind(id)
                .execute(&mut **tx)
                .await?;
            sqlx::query(
                "UPDATE finance_recurring SET customer_id=$1, currency=$2, frequency=$3,
                 next_run_on=$4::text::date, anchor_day=$5, ends_on=$6::text::date, active=$7,
                 due_in_days=$8, note=$9, updated_at=now() WHERE id=$10",
            )
            .bind(input.customer)
            .bind(&input.currency)
            .bind(&input.frequency)
            .bind(&input.next_run_on)
            .bind(i32::from(day))
            .bind(&input.ends_on)
            .bind(input.active)
            .bind(due)
            .bind(&input.note)
            .bind(id)
            .execute(&mut **tx)
            .await?;
        } else {
            sqlx::query(
                "INSERT INTO finance_recurring
                 (id, created_by, company_id, owner_id, customer_id, currency, frequency,
                  next_run_on, anchor_day, ends_on, active, due_in_days, note)
                 VALUES ($1,$2,$3,$2,$4,$5,$6,$7::text::date,$8,$9::text::date,$10,$11,$12)",
            )
            .bind(id)
            .bind(access.actor)
            .bind(company)
            .bind(input.customer)
            .bind(&input.currency)
            .bind(&input.frequency)
            .bind(&input.next_run_on)
            .bind(i32::from(day))
            .bind(&input.ends_on)
            .bind(input.active)
            .bind(due)
            .bind(&input.note)
            .execute(&mut **tx)
            .await?;
        }
        for (position, line) in input.lines.iter().enumerate() {
            sqlx::query(
                "INSERT INTO finance_recurring_line
                 (id, created_by, recurring_id, position, description, quantity_milli,
                  unit_price_minor, vat_bp)
                 VALUES ($1,$2,$3,$4,$5,$6,$7,$8)",
            )
            .bind(Uuid::now_v7())
            .bind(access.actor)
            .bind(id)
            .bind(i32::try_from(position).map_err(|_| ActionError::Invalid)?)
            .bind(line.description.trim())
            .bind(line.quantity_milli)
            .bind(line.unit_price_minor)
            .bind(i32::try_from(line.vat_bp).map_err(|_| ActionError::Invalid)?)
            .execute(&mut **tx)
            .await?;
        }
        Ok((
            id,
            vec![Event {
                kind: "recurring.saved",
                subject: id,
            }],
        ))
    }
}

#[derive(Deserialize, Debug, Clone, Default)]
#[serde(deny_unknown_fields)]
pub struct RunInput {
    /// Generate everything due up to and including this day (`YYYY-MM-DD`), today or earlier.
    /// Defaults to today in the company's timezone.
    #[serde(default)]
    pub on: Option<String>,
}

impl Validate for RunInput {
    fn validate(&self) -> Result<(), ActionError> {
        match &self.on {
            Some(day) => dates::parse(day).map(|_| ()).ok_or(ActionError::Invalid),
            None => Ok(()),
        }
    }
}

/// Create the draft invoices that are due. Safe to run again, and safe to run twice at once.
pub struct Run;

struct Template {
    id: Uuid,
    owner: Uuid,
    customer: Uuid,
    currency: String,
    frequency: String,
    next_run_on: String,
    anchor_day: i32,
    ends_on: Option<String>,
    due_in_days: i32,
    note: String,
}

type TemplateRow = (
    Uuid,
    Uuid,
    Uuid,
    String,
    String,
    String,
    i32,
    Option<String>,
    i32,
    String,
);

impl Action for Run {
    const NAME: &'static str = "finance.recurring_run";
    const CAPABILITY: &'static str = "finance.edit";
    const AUTHORITY: AuthorityKind = AuthorityKind::Session;
    const CHANGES_ACCESS: bool = false;
    type Input = RunInput;
    type Output = u32;

    async fn authorize(
        access: &Access,
        _input: &RunInput,
        tx: &mut Tx<'_>,
    ) -> Result<Scope, ActionError> {
        actor_company(access.actor, tx).await?;
        Ok(access.scope)
    }

    async fn execute(
        access: &Access,
        input: RunInput,
        tx: &mut Tx<'_>,
    ) -> Result<(u32, Vec<Event>), ActionError> {
        let company = actor_company(access.actor, tx).await?;
        let today = access.company_dates(tx).await?.today;
        // A run may look back but never ahead: no drafts for dates that have not come yet.
        let run_date = match input.on {
            Some(day) if day.as_str() > today.as_str() => return Err(ActionError::Invalid),
            Some(day) => day,
            None => today,
        };
        // Rows another run holds are being handled by that run: skip them, never wait.
        let rows: Vec<TemplateRow> = sqlx::query_as(
            "SELECT id, owner_id, customer_id, currency, frequency,
                    to_char(next_run_on,'YYYY-MM-DD'), anchor_day,
                    to_char(ends_on,'YYYY-MM-DD'), due_in_days, note
             FROM finance_recurring
             WHERE company_id=$1 AND active AND next_run_on <= $2::text::date
             ORDER BY next_run_on, id
             FOR UPDATE SKIP LOCKED",
        )
        .bind(company)
        .bind(&run_date)
        .fetch_all(&mut **tx)
        .await?;
        let mut created: Vec<Uuid> = Vec::new();
        for row in rows {
            let template = Template {
                id: row.0,
                owner: row.1,
                customer: row.2,
                currency: row.3,
                frequency: row.4,
                next_run_on: row.5,
                anchor_day: row.6,
                ends_on: row.7,
                due_in_days: row.8,
                note: row.9,
            };
            if !access.covers(template.owner, tx).await? {
                continue;
            }
            generate(access.actor, tx, company, &run_date, template, &mut created).await?;
        }
        let count = u32::try_from(created.len()).map_err(|_| ActionError::TooLarge)?;
        let events = created
            .first()
            .map(|&subject| {
                vec![Event {
                    kind: "invoice.generated",
                    subject,
                }]
            })
            .unwrap_or_default();
        Ok((count, events))
    }
}

#[derive(Deserialize, Debug, Clone, Default)]
#[serde(deny_unknown_fields)]
pub struct RunDueInput {}

impl Validate for RunDueInput {
    fn validate(&self) -> Result<(), ActionError> {
        Ok(())
    }
}

/// Create the draft invoices that are due, for every company, with no person involved
/// (decision 0046). Each template is read with its company and its own "today" in that
/// company's timezone, and its invoices are recorded against the template's owner, so
/// what it makes is exactly what [`Run`] makes for that owner. `CAPABILITY` is a label only.
/// Returns how many invoices were made.
pub struct RunDue;

impl Action for RunDue {
    const NAME: &'static str = "finance.recurring_run_due";
    const CAPABILITY: &'static str = "finance.edit";
    const AUTHORITY: AuthorityKind = AuthorityKind::System;
    const CHANGES_ACCESS: bool = false;
    type Input = RunDueInput;
    type Output = u32;

    async fn authorize(_: &Access, _: &RunDueInput, _: &mut Tx<'_>) -> Result<Scope, ActionError> {
        Ok(Scope::Own)
    }

    async fn execute(
        _: &Access,
        _: RunDueInput,
        tx: &mut Tx<'_>,
    ) -> Result<(u32, Vec<Event>), ActionError> {
        // Rows another run holds are being handled by that run: skip them, never wait.
        let rows: Vec<(Uuid, String, TemplateRow)> = sqlx::query(
            "SELECT t.company_id, to_char((now() AT TIME ZONE c.timezone)::date, 'YYYY-MM-DD'),
                    t.id, t.owner_id, t.customer_id, t.currency, t.frequency,
                    to_char(t.next_run_on,'YYYY-MM-DD'), t.anchor_day,
                    to_char(t.ends_on,'YYYY-MM-DD'), t.due_in_days, t.note
             FROM finance_recurring t JOIN company c ON c.id = t.company_id
             WHERE t.active AND t.next_run_on <= (now() AT TIME ZONE c.timezone)::date
             ORDER BY t.company_id, t.next_run_on, t.id
             FOR UPDATE OF t SKIP LOCKED",
        )
        .fetch_all(&mut **tx)
        .await?
        .into_iter()
        .map(|r| {
            use sqlx::Row;
            Ok((
                r.try_get::<Uuid, _>(0)?,
                r.try_get::<String, _>(1)?,
                (
                    r.try_get(2)?,
                    r.try_get(3)?,
                    r.try_get(4)?,
                    r.try_get(5)?,
                    r.try_get(6)?,
                    r.try_get(7)?,
                    r.try_get(8)?,
                    r.try_get(9)?,
                    r.try_get(10)?,
                    r.try_get(11)?,
                ),
            ))
        })
        .collect::<Result<_, sqlx::Error>>()?;
        let mut created: Vec<Uuid> = Vec::new();
        for (company, today, row) in rows {
            let template = Template {
                id: row.0,
                owner: row.1,
                customer: row.2,
                currency: row.3,
                frequency: row.4,
                next_run_on: row.5,
                anchor_day: row.6,
                ends_on: row.7,
                due_in_days: row.8,
                note: row.9,
            };
            let owner = template.owner;
            generate(owner, tx, company, &today, template, &mut created).await?;
        }
        let count = u32::try_from(created.len()).map_err(|_| ActionError::TooLarge)?;
        let events = created
            .first()
            .map(|&subject| {
                vec![Event {
                    kind: "invoice.generated",
                    subject,
                }]
            })
            .unwrap_or_default();
        Ok((count, events))
    }
}

/// Generate every due period of one locked template, then move it forward.
async fn generate(
    actor: Uuid,
    tx: &mut Tx<'_>,
    company: Uuid,
    run_date: &str,
    template: Template,
    created: &mut Vec<Uuid>,
) -> Result<(), ActionError> {
    let customer = customer_row(tx, company, template.customer).await?;
    let lines: Vec<LineInput> = sqlx::query_as::<_, (String, i64, i64, i32)>(
        "SELECT description, quantity_milli, unit_price_minor, vat_bp
         FROM finance_recurring_line WHERE recurring_id=$1 ORDER BY position",
    )
    .bind(template.id)
    .fetch_all(&mut **tx)
    .await?
    .into_iter()
    .map(|(description, quantity_milli, unit_price_minor, vat_bp)| {
        Ok(LineInput {
            description,
            quantity_milli,
            unit_price_minor,
            vat_bp: u32::try_from(vat_bp).map_err(|_| ActionError::Invalid)?,
        })
    })
    .collect::<Result<_, ActionError>>()?;
    let totals = compute(
        currency(&template.currency)?,
        &lines,
        customer.reverse_charge,
    )?;
    let months = match template.frequency.as_str() {
        "monthly" => 1,
        "quarterly" => 3,
        _ => 12,
    };
    let mut period = template.next_run_on.clone();
    let mut made: i32 = 0;
    while made < CATCH_UP_MAX
        && period.as_str() <= run_date
        && template
            .ends_on
            .as_deref()
            .is_none_or(|end| period.as_str() <= end)
    {
        let id = Uuid::now_v7();
        let inserted = sqlx::query(
            "INSERT INTO finance_invoice
             (id, created_by, company_id, owner_id, customer_id, recurring_id, period_on, currency,
              reverse_charge, due_on, note, net_minor, vat_minor, gross_minor)
             VALUES ($1,$2,$3,$4,$5,$6,$7::text::date,$8,$9,
                     $7::text::date + $10, $11,$12,$13,$14)
             ON CONFLICT (recurring_id, period_on) WHERE recurring_id IS NOT NULL DO NOTHING",
        )
        .bind(id)
        .bind(actor)
        .bind(company)
        .bind(template.owner)
        .bind(template.customer)
        .bind(template.id)
        .bind(&period)
        .bind(&template.currency)
        .bind(totals.reverse_charge)
        .bind(template.due_in_days)
        .bind(&template.note)
        .bind(totals.net_minor)
        .bind(totals.vat_minor)
        .bind(totals.gross_minor)
        .execute(&mut **tx)
        .await?
        .rows_affected();
        if inserted == 1 {
            for (position, (line, total)) in lines.iter().zip(&totals.lines).enumerate() {
                sqlx::query(
                    "INSERT INTO finance_invoice_line
                     (id, created_by, invoice_id, position, description, quantity_milli,
                      unit_price_minor, vat_bp, net_minor, vat_minor)
                     VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9,$10)",
                )
                .bind(Uuid::now_v7())
                .bind(actor)
                .bind(id)
                .bind(i32::try_from(position).map_err(|_| ActionError::Invalid)?)
                .bind(line.description.trim())
                .bind(line.quantity_milli)
                .bind(line.unit_price_minor)
                .bind(i32::try_from(line.vat_bp).map_err(|_| ActionError::Invalid)?)
                .bind(total.net_minor)
                .bind(total.vat_minor)
                .execute(&mut **tx)
                .await?;
            }
            created.push(id);
        }
        // A period that already has an invoice is simply passed over.
        period = step(
            tx,
            &template.next_run_on,
            template.anchor_day,
            months,
            made + 1,
        )
        .await?;
        made += 1;
    }
    let past_end = template
        .ends_on
        .as_deref()
        .is_some_and(|end| period.as_str() > end);
    sqlx::query(
        "UPDATE finance_recurring SET next_run_on=$1::text::date,
         active = active AND NOT $2, updated_at=now() WHERE id=$3",
    )
    .bind(&period)
    .bind(past_end)
    .bind(template.id)
    .execute(&mut **tx)
    .await?;
    Ok(())
}

/// The period date `count` steps after `from`: the anchor day of the target month,
/// or that month's last day when it is shorter. Always counted from `from`, never
/// from a clamped date, so 31 Jan goes to 28 Feb and then to 31 Mar.
async fn step(
    tx: &mut Tx<'_>,
    from: &str,
    anchor_day: i32,
    months: i32,
    count: i32,
) -> Result<String, ActionError> {
    Ok(sqlx::query_scalar(
        "SELECT to_char(m + (LEAST($2, EXTRACT(day FROM (m + interval '1 month - 1 day'))::int) - 1),
                        'YYYY-MM-DD')
         FROM (SELECT (date_trunc('month', $1::text::date)
                       + make_interval(months => $3 * $4))::date AS m) s",
    )
    .bind(from)
    .bind(anchor_day)
    .bind(months)
    .bind(count)
    .fetch_one(&mut **tx)
    .await?)
}

#[cfg(test)]
mod tests;
