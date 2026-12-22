//! Reads. Every query resolves the caller's scope first and filters in SQL.
use crate::actions::run::open_workings;
use crate::calc::Workings;
use crate::pdf;
use backbone_core::actions::{ActionError, Ctx, Scope, authorize_read};
use serde::Serialize;
use uuid::Uuid;

const LIMIT: i64 = 500;

#[derive(Serialize, Debug, Clone, PartialEq, Eq)]
pub struct RunRow {
    pub id: Uuid,
    /// `YYYY-MM`
    pub period: String,
    pub status: String,
    pub lines: i32,
    /// Whole minor units. Only a caller with all-scope view sees run totals.
    pub gross: i64,
    pub deductions: i64,
    pub net: i64,
}

#[derive(Serialize, Debug, Clone, PartialEq, Eq)]
pub struct PayItemRow {
    pub id: Uuid,
    pub name: String,
    pub label: String,
    pub deduction: bool,
    pub formula: String,
    pub active: bool,
}

/// One person's payslip with its workings. The workings print as `Workings(..)` in `Debug`.
#[derive(Serialize, Debug, Clone, PartialEq, Eq)]
pub struct Payslip {
    pub run: Uuid,
    pub person: Uuid,
    pub name: String,
    pub company: String,
    pub period: String,
    pub currency: String,
    pub workings: Workings,
}

/// Runs the caller may see. All-scope view sees every run with its totals. Anyone else sees
/// only approved or locked runs that include them, without totals.
pub async fn list_runs(ctx: &Ctx<'_>) -> Result<Vec<RunRow>, ActionError> {
    let mut tx = ctx.pool.begin().await?;
    let access = authorize_read(ctx, "payroll", "payroll.view", &mut tx).await?;
    let all = access.scope == Scope::All;
    let rows = sqlx::query!(
        r#"SELECT r.id, r.period, r.status, r.line_count, r.gross_total, r.deduction_total, r.net_total
           FROM payroll_run r JOIN person me ON me.id=$1 AND me.company_id=r.company_id
           WHERE $2 OR (r.status IN ('approved','locked') AND EXISTS (
                 SELECT 1 FROM payroll_run_line l
                 WHERE l.run_id=r.id AND l.revision=r.revision AND l.person_id=$1))
           ORDER BY r.period DESC LIMIT $3"#,
        access.actor,
        all,
        LIMIT
    )
    .fetch_all(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(rows
        .into_iter()
        .map(|r| RunRow {
            id: r.id,
            period: r.period,
            status: r.status,
            lines: if all { r.line_count } else { 0 },
            gross: if all { r.gross_total } else { 0 },
            deductions: if all { r.deduction_total } else { 0 },
            net: if all { r.net_total } else { 0 },
        })
        .collect())
}

/// The company's pay items, in the order they run. All-scope view only.
pub async fn list_pay_items(ctx: &Ctx<'_>) -> Result<Vec<PayItemRow>, ActionError> {
    let mut tx = ctx.pool.begin().await?;
    let access = authorize_read(ctx, "payroll", "payroll.view", &mut tx).await?;
    if access.scope != Scope::All {
        return Err(ActionError::Denied);
    }
    let rows = sqlx::query!(
        "SELECT i.id, i.name, i.label, i.kind, i.formula, i.active FROM payroll_pay_item i
         JOIN person me ON me.id=$1 AND me.company_id=i.company_id ORDER BY i.position LIMIT $2",
        access.actor,
        LIMIT
    )
    .fetch_all(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(rows
        .into_iter()
        .map(|r| PayItemRow {
            id: r.id,
            name: r.name,
            label: r.label,
            deduction: r.kind == "deduction",
            formula: r.formula,
            active: r.active,
        })
        .collect())
}

/// One person's payslip from the run's current calculation. `NotFound` when the run or the
/// person is in another company, outside the caller's scope or has no line. Staff in scope
/// less than `all` see a payslip only once the run is approved.
pub async fn payslip(ctx: &Ctx<'_>, run: Uuid, person: Uuid) -> Result<Payslip, ActionError> {
    let mut tx = ctx.pool.begin().await?;
    let access = authorize_read(ctx, "payroll", "payroll.view", &mut tx).await?;
    let all = access.scope == Scope::All;
    let row = sqlx::query!(
        r#"SELECT l.id, l.workings_enc, p.name, r.period, c.name AS company, c.currency::text AS "currency!"
           FROM payroll_run r
           JOIN person me ON me.id=$1 AND me.company_id=r.company_id
           JOIN company c ON c.id=r.company_id
           JOIN payroll_run_line l ON l.run_id=r.id AND l.revision=r.revision AND l.person_id=$3
           JOIN person p ON p.id=l.person_id
           WHERE r.id=$2 AND ($4 OR r.status IN ('approved','locked'))"#,
        access.actor,
        run,
        person,
        all
    )
    .fetch_optional(&mut *tx)
    .await?
    .ok_or(ActionError::NotFound)?;
    if !access.covers(person, &mut tx).await? {
        return Err(ActionError::NotFound);
    }
    let workings = open_workings(row.id, &row.workings_enc)?;
    tx.commit().await?;
    Ok(Payslip {
        run,
        person,
        name: row.name,
        company: row.company,
        period: row.period,
        currency: row.currency,
        workings,
    })
}

/// The payslip as a PDF with its workings, under the same scope as [`payslip`].
pub async fn payslip_pdf(ctx: &Ctx<'_>, run: Uuid, person: Uuid) -> Result<Vec<u8>, ActionError> {
    let slip = payslip(ctx, run, person).await?;
    let lines = pdf::payslip_lines(
        &slip.company,
        &slip.name,
        &slip.period,
        &slip.currency,
        &slip.workings,
    );
    pdf::render(&format!("Payslip {}", slip.period), &lines)
}

#[cfg(test)]
mod tests;
