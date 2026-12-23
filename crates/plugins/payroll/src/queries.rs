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

/// The payslip as a PDF with its workings alongside its period, read in one authorized
/// transaction so the period and PDF always come from the same snapshot and single decrypt.
pub async fn payslip_pdf_with_period(
    ctx: &Ctx<'_>,
    run: Uuid,
    person: Uuid,
) -> Result<(String, Vec<u8>), ActionError> {
    let slip = payslip(ctx, run, person).await?;
    let lines = pdf::payslip_lines(
        &slip.company,
        &slip.name,
        &slip.period,
        &slip.currency,
        &slip.workings,
    );
    let pdf = pdf::render(&format!("Payslip {}", slip.period), &lines)?;
    Ok((slip.period, pdf))
}

/// The payslip as a PDF with its workings, under the same scope as [`payslip`].
pub async fn payslip_pdf(ctx: &Ctx<'_>, run: Uuid, person: Uuid) -> Result<Vec<u8>, ActionError> {
    payslip_pdf_with_period(ctx, run, person)
        .await
        .map(|(_, pdf)| pdf)
}

/// Whether the caller holds `capability` at all, for deciding which buttons to offer. It is
/// never a permission check: every read and action checks again.
pub async fn holds(ctx: &Ctx<'_>, capability: &str) -> bool {
    let Ok(mut tx) = ctx.pool.begin().await else {
        return false;
    };
    authorize_read(ctx, "payroll", capability, &mut tx)
        .await
        .is_ok()
}

/// One person's line in a run.
#[derive(Serialize, Debug, Clone, PartialEq, Eq)]
pub struct LineRow {
    pub person: Uuid,
    pub name: String,
    pub gross: i64,
    pub deductions: i64,
    pub net: i64,
}

/// An input the preparer supplied for one person.
#[derive(Serialize, Debug, Clone, PartialEq, Eq)]
pub struct InputRow {
    pub person_name: String,
    pub name: String,
    pub value: i64,
}

/// One run with everything the run page shows. All-scope view only.
#[derive(Serialize, Debug, Clone, PartialEq, Eq)]
pub struct RunDetail {
    pub id: Uuid,
    pub period: String,
    pub status: String,
    pub revision: i32,
    pub stale: bool,
    pub preparers: Vec<String>,
    /// The reader prepared this run, so someone else has to approve it.
    pub prepared_by_me: bool,
    pub approver: Option<String>,
    pub locker: Option<String>,
    pub totals: RunRow,
    pub lines: Vec<LineRow>,
    pub inputs: Vec<InputRow>,
}

pub async fn run_detail(ctx: &Ctx<'_>, run: Uuid) -> Result<RunDetail, ActionError> {
    let mut tx = ctx.pool.begin().await?;
    let access = authorize_read(ctx, "payroll", "payroll.view", &mut tx).await?;
    if access.scope != Scope::All {
        return Err(ActionError::Denied);
    }
    let r = sqlx::query!(
        r#"SELECT r.id, r.period, r.status, r.revision, r.stale, r.preparers, r.line_count,
                  r.gross_total, r.deduction_total, r.net_total,
                  (SELECT name FROM person WHERE id=r.approved_by) AS approver,
                  (SELECT name FROM person WHERE id=r.locked_by) AS locker
           FROM payroll_run r JOIN person me ON me.id=$1 AND me.company_id=r.company_id
           WHERE r.id=$2"#,
        access.actor,
        run
    )
    .fetch_optional(&mut *tx)
    .await?
    .ok_or(ActionError::NotFound)?;
    let preparers = sqlx::query_scalar!(
        "SELECT name FROM person WHERE id = ANY($1) ORDER BY name",
        &r.preparers
    )
    .fetch_all(&mut *tx)
    .await?;
    let lines = sqlx::query!(
        "SELECT l.id, l.person_id, p.name, l.workings_enc FROM payroll_run_line l
         JOIN person p ON p.id=l.person_id
         WHERE l.run_id=$1 AND l.revision=$2 ORDER BY p.name, l.person_id LIMIT $3",
        run,
        r.revision,
        LIMIT
    )
    .fetch_all(&mut *tx)
    .await?;
    let inputs = sqlx::query!(
        "SELECT p.name AS person_name, i.name, i.value FROM payroll_run_input i
         JOIN person p ON p.id=i.person_id WHERE i.run_id=$1 ORDER BY p.name, i.name LIMIT $2",
        run,
        LIMIT
    )
    .fetch_all(&mut *tx)
    .await?;
    let mut rows = Vec::with_capacity(lines.len());
    for l in lines {
        let w = open_workings(l.id, &l.workings_enc)?;
        rows.push(LineRow {
            person: l.person_id,
            name: l.name,
            gross: w.gross,
            deductions: w.deductions,
            net: w.net,
        });
    }
    tx.commit().await?;
    Ok(RunDetail {
        id: r.id,
        period: r.period.clone(),
        status: r.status.clone(),
        revision: r.revision,
        stale: r.stale,
        preparers,
        prepared_by_me: r.preparers.contains(&access.actor),
        approver: r.approver,
        locker: r.locker,
        totals: RunRow {
            id: r.id,
            period: r.period,
            status: r.status,
            lines: r.line_count,
            gross: r.gross_total,
            deductions: r.deduction_total,
            net: r.net_total,
        },
        lines: rows,
        inputs: inputs
            .into_iter()
            .map(|i| InputRow {
                person_name: i.person_name,
                name: i.name,
                value: i.value,
            })
            .collect(),
    })
}

/// A person and what pay details are saved for them. The details themselves never leave
/// storage here; only whether each one is set.
#[derive(Serialize, Debug, Clone, PartialEq, Eq)]
pub struct StaffPay {
    pub person: Uuid,
    pub name: String,
    pub salary_set: bool,
    pub bank_account_set: bool,
    pub bank_sort_code_set: bool,
}

/// Active people of the caller's company with their pay-detail status. Needs `payroll.setup`
/// at all scope.
pub async fn staff_pay(ctx: &Ctx<'_>) -> Result<Vec<StaffPay>, ActionError> {
    let mut tx = ctx.pool.begin().await?;
    let access = authorize_read(ctx, "payroll", "payroll.setup", &mut tx).await?;
    if access.scope != Scope::All {
        return Err(ActionError::Denied);
    }
    let rows = sqlx::query!(
        r#"SELECT p.id, p.name, s.id IS NOT NULL AS "salary_set!",
                  s.bank_account_enc IS NOT NULL AS "bank_account_set!",
                  s.bank_sort_code_enc IS NOT NULL AS "bank_sort_code_set!"
           FROM person p JOIN person me ON me.id=$1 AND me.company_id=p.company_id
           LEFT JOIN payroll_salary s ON s.person_id=p.id AND s.company_id=p.company_id
           WHERE p.status='active' AND p.anonymized_at IS NULL ORDER BY p.name, p.id LIMIT $2"#,
        access.actor,
        LIMIT
    )
    .fetch_all(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(rows
        .into_iter()
        .map(|r| StaffPay {
            person: r.id,
            name: r.name,
            salary_set: r.salary_set,
            bank_account_set: r.bank_account_set,
            bank_sort_code_set: r.bank_sort_code_set,
        })
        .collect())
}

/// The caller's identity, `payroll.view` scope and button hints for the home screen,
/// fetched in one authorized transaction.
pub struct HomeAccess {
    pub actor: Uuid,
    pub view_scope: Scope,
    pub can_settings: bool,
    pub can_run: bool,
    pub can_setup: bool,
}

pub async fn home_access(ctx: &Ctx<'_>) -> Result<HomeAccess, ActionError> {
    let mut tx = ctx.pool.begin().await?;
    let access = authorize_read(ctx, "payroll", "payroll.view", &mut tx).await?;
    let (superadmin, settings_scope, can_run, can_setup): (bool, Option<String>, bool, bool) =
        sqlx::query_as(
            "SELECT
                EXISTS (
                    SELECT 1 FROM person_role pr JOIN role r ON r.id = pr.role_id
                    WHERE pr.person_id = $1 AND r.superadmin
                ),
                CASE WHEN EXISTS (
                    SELECT 1 FROM person_capability c
                    WHERE c.person_id = $1 AND c.capability = 'admin.settings' AND c.scope = 'off'
                ) THEN 'off'
                ELSE (
                    SELECT c.scope FROM person_capability c
                    WHERE c.person_id = $1 AND c.capability = 'admin.settings'
                    ORDER BY CASE c.scope WHEN 'all' THEN 1 WHEN 'team' THEN 2 ELSE 3 END
                    LIMIT 1
                ) END,
                EXISTS (
                    SELECT 1 FROM person_capability c
                    WHERE c.person_id = $1 AND c.capability = 'payroll.run' AND c.scope <> 'off'
                ) AND NOT EXISTS (
                    SELECT 1 FROM person_capability c
                    WHERE c.person_id = $1 AND c.capability = 'payroll.run' AND c.scope = 'off'
                ),
                EXISTS (
                    SELECT 1 FROM person_capability c
                    WHERE c.person_id = $1 AND c.capability = 'payroll.setup' AND c.scope <> 'off'
                ) AND NOT EXISTS (
                    SELECT 1 FROM person_capability c
                    WHERE c.person_id = $1 AND c.capability = 'payroll.setup' AND c.scope = 'off'
                )",
        )
        .bind(access.actor)
        .fetch_one(&mut *tx)
        .await?;
    tx.commit().await?;
    Ok(HomeAccess {
        actor: access.actor,
        view_scope: access.scope,
        can_settings: superadmin || settings_scope.as_deref() == Some("all"),
        can_run: superadmin || can_run,
        can_setup: superadmin || can_setup,
    })
}

/// The scope of the caller's `payroll.view` grant: `All` sees every run, anything narrower
/// sees only their own approved payslips.
pub async fn view_scope(ctx: &Ctx<'_>) -> Result<Scope, ActionError> {
    let mut tx = ctx.pool.begin().await?;
    let access = authorize_read(ctx, "payroll", "payroll.view", &mut tx).await?;
    Ok(access.scope)
}

/// People with a salary saved, who can be given run inputs. Needs `payroll.run` at all scope.
pub async fn paid_people(ctx: &Ctx<'_>) -> Result<Vec<(Uuid, String)>, ActionError> {
    let mut tx = ctx.pool.begin().await?;
    let access = authorize_read(ctx, "payroll", "payroll.run", &mut tx).await?;
    if access.scope != Scope::All {
        return Err(ActionError::Denied);
    }
    let rows = sqlx::query!(
        "SELECT p.id, p.name FROM person p JOIN person me ON me.id=$1 AND me.company_id=p.company_id
         JOIN payroll_salary s ON s.person_id=p.id AND s.company_id=p.company_id
         WHERE p.status='active' AND p.anonymized_at IS NULL ORDER BY p.name, p.id LIMIT $2",
        access.actor,
        LIMIT
    )
    .fetch_all(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(rows.into_iter().map(|r| (r.id, r.name)).collect())
}

/// The current month as `YYYY-MM`, to start the new-run form with. Needs `payroll.run`.
pub async fn this_month(ctx: &Ctx<'_>) -> Result<String, ActionError> {
    let mut tx = ctx.pool.begin().await?;
    authorize_read(ctx, "payroll", "payroll.run", &mut tx).await?;
    let month = sqlx::query_scalar!(r#"SELECT to_char(now(), 'YYYY-MM') AS "m!""#)
        .fetch_one(&mut *tx)
        .await?;
    tx.commit().await?;
    Ok(month)
}

#[cfg(test)]
mod tests;
