//! Estimates: a priced offer that can become an invoice.
use super::{LineInput, actor_company, compute, currency, customer_row, lines_ok, note_ok};
use backbone_core::actions::{
    Access, Action, ActionError, AuthorityKind, Event, Scope, Tx, Validate,
};
use backbone_core::dates;
use serde::Deserialize;
use uuid::Uuid;

#[derive(Deserialize, Debug, Clone)]
#[serde(deny_unknown_fields)]
pub struct EstimateInput {
    /// `None` creates a draft estimate; `Some` replaces a draft's contents.
    pub id: Option<Uuid>,
    pub customer: Uuid,
    /// `GBP` or `EUR`.
    pub currency: String,
    /// `YYYY-MM-DD`
    pub valid_until: Option<String>,
    pub note: String,
    pub lines: Vec<LineInput>,
}

impl Validate for EstimateInput {
    fn validate(&self) -> Result<(), ActionError> {
        currency(&self.currency)?;
        if let Some(day) = &self.valid_until {
            dates::parse(day).ok_or(ActionError::Invalid)?;
        }
        lines_ok(&self.lines)?;
        if !note_ok(&self.note) {
            return Err(ActionError::Invalid);
        }
        // Totals check the count, signs and rates of every line.
        compute(currency(&self.currency)?, &self.lines, false)?;
        Ok(())
    }
}

pub struct Save;

impl Action for Save {
    const NAME: &'static str = "finance.estimate_save";
    const CAPABILITY: &'static str = "finance.edit";
    const AUTHORITY: AuthorityKind = AuthorityKind::Session;
    const CHANGES_ACCESS: bool = false;
    type Input = EstimateInput;
    type Output = Uuid;

    async fn authorize(
        access: &Access,
        input: &EstimateInput,
        tx: &mut Tx<'_>,
    ) -> Result<Scope, ActionError> {
        let company = actor_company(access.actor, tx).await?;
        let customer = customer_row(tx, company, input.customer).await?;
        if !access.covers(customer.owner, tx).await? {
            return Err(ActionError::Denied);
        }
        if let Some(id) = input.id {
            let (owner, status): (Uuid, String) = sqlx::query_as(
                "SELECT owner_id, status FROM finance_estimate
                 WHERE id=$1 AND company_id=$2 FOR UPDATE",
            )
            .bind(id)
            .bind(company)
            .fetch_optional(&mut **tx)
            .await?
            .ok_or(ActionError::NotFound)?;
            if !access.covers(owner, tx).await? {
                return Err(ActionError::Denied);
            }
            if status != "draft" {
                return Err(ActionError::Conflict);
            }
        }
        Ok(access.scope)
    }

    async fn execute(
        access: &Access,
        input: EstimateInput,
        tx: &mut Tx<'_>,
    ) -> Result<(Uuid, Vec<Event>), ActionError> {
        let company = actor_company(access.actor, tx).await?;
        let customer = customer_row(tx, company, input.customer).await?;
        let totals = compute(
            currency(&input.currency)?,
            &input.lines,
            customer.reverse_charge,
        )?;
        let id = input.id.unwrap_or_else(Uuid::now_v7);
        if input.id.is_some() {
            sqlx::query("DELETE FROM finance_estimate_line WHERE estimate_id=$1")
                .bind(id)
                .execute(&mut **tx)
                .await?;
            sqlx::query(
                "UPDATE finance_estimate SET customer_id=$1, currency=$2, reverse_charge=$3,
                 valid_until=$4::text::date, note=$5, net_minor=$6, vat_minor=$7, gross_minor=$8,
                 updated_at=now() WHERE id=$9",
            )
            .bind(input.customer)
            .bind(&input.currency)
            .bind(totals.reverse_charge)
            .bind(&input.valid_until)
            .bind(&input.note)
            .bind(totals.net_minor)
            .bind(totals.vat_minor)
            .bind(totals.gross_minor)
            .bind(id)
            .execute(&mut **tx)
            .await?;
        } else {
            sqlx::query(
                "INSERT INTO finance_estimate
                 (id, created_by, company_id, owner_id, customer_id, currency, reverse_charge,
                  valid_until, note, net_minor, vat_minor, gross_minor)
                 VALUES ($1,$2,$3,$2,$4,$5,$6,$7::text::date,$8,$9,$10,$11)",
            )
            .bind(id)
            .bind(access.actor)
            .bind(company)
            .bind(input.customer)
            .bind(&input.currency)
            .bind(totals.reverse_charge)
            .bind(&input.valid_until)
            .bind(&input.note)
            .bind(totals.net_minor)
            .bind(totals.vat_minor)
            .bind(totals.gross_minor)
            .execute(&mut **tx)
            .await?;
        }
        for (position, (line, total)) in input.lines.iter().zip(&totals.lines).enumerate() {
            sqlx::query(
                "INSERT INTO finance_estimate_line
                 (id, created_by, estimate_id, position, description, quantity_milli,
                  unit_price_minor, vat_bp, net_minor, vat_minor)
                 VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9,$10)",
            )
            .bind(Uuid::now_v7())
            .bind(access.actor)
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
        Ok((
            id,
            vec![Event {
                kind: "estimate.saved",
                subject: id,
            }],
        ))
    }
}

#[derive(Deserialize, Debug, Clone)]
#[serde(deny_unknown_fields)]
pub struct ConvertInput {
    pub estimate: Uuid,
}

impl Validate for ConvertInput {
    fn validate(&self) -> Result<(), ActionError> {
        if self.estimate.is_nil() {
            return Err(ActionError::Invalid);
        }
        Ok(())
    }
}

/// Turn an estimate into a draft invoice with the same lines and totals. Once only.
pub struct Convert;

impl Action for Convert {
    const NAME: &'static str = "finance.estimate_convert";
    const CAPABILITY: &'static str = "finance.edit";
    const AUTHORITY: AuthorityKind = AuthorityKind::Session;
    const CHANGES_ACCESS: bool = false;
    type Input = ConvertInput;
    type Output = Uuid;

    async fn authorize(
        access: &Access,
        input: &ConvertInput,
        tx: &mut Tx<'_>,
    ) -> Result<Scope, ActionError> {
        let company = actor_company(access.actor, tx).await?;
        let (owner, status): (Uuid, String) = sqlx::query_as(
            "SELECT owner_id, status FROM finance_estimate WHERE id=$1 AND company_id=$2 FOR UPDATE",
        )
        .bind(input.estimate)
        .bind(company)
        .fetch_optional(&mut **tx)
        .await?
        .ok_or(ActionError::NotFound)?;
        if !access.covers(owner, tx).await? {
            return Err(ActionError::Denied);
        }
        if status != "draft" {
            return Err(ActionError::Conflict);
        }
        Ok(access.scope)
    }

    async fn execute(
        access: &Access,
        input: ConvertInput,
        tx: &mut Tx<'_>,
    ) -> Result<(Uuid, Vec<Event>), ActionError> {
        let id = Uuid::now_v7();
        sqlx::query(
            "INSERT INTO finance_invoice
             (id, created_by, company_id, owner_id, customer_id, estimate_id, currency,
              reverse_charge, note, net_minor, vat_minor, gross_minor)
             SELECT $1, $2, company_id, owner_id, customer_id, id, currency,
                    reverse_charge, note, net_minor, vat_minor, gross_minor
             FROM finance_estimate WHERE id=$3",
        )
        .bind(id)
        .bind(access.actor)
        .bind(input.estimate)
        .execute(&mut **tx)
        .await?;
        sqlx::query(
            "INSERT INTO finance_invoice_line
             (id, created_by, invoice_id, position, description, quantity_milli,
              unit_price_minor, vat_bp, net_minor, vat_minor)
             SELECT gen_random_uuid(), $1, $2, position, description, quantity_milli,
                    unit_price_minor, vat_bp, net_minor, vat_minor
             FROM finance_estimate_line WHERE estimate_id=$3",
        )
        .bind(access.actor)
        .bind(id)
        .bind(input.estimate)
        .execute(&mut **tx)
        .await?;
        sqlx::query("UPDATE finance_estimate SET status='converted', updated_at=now() WHERE id=$1")
            .bind(input.estimate)
            .execute(&mut **tx)
            .await?;
        Ok((
            id,
            vec![Event {
                kind: "estimate.converted",
                subject: input.estimate,
            }],
        ))
    }
}
