//! Manual erasure of old payroll records (decision 0049). Nothing here runs by itself and no
//! period is chosen here: the period is the install's retention rule for the type, saved by
//! someone with admin settings, and until it is in force every call is refused with
//! `Conflict` and nothing changes. The database repeats the check in its delete triggers
//! (`migrations/payroll/0005_retention_erasure.sql`), so a statement that skips this code is
//! refused too.
//!
//! A record is old enough when its date plus the period is before today in the company's
//! timezone, that is, when its date is before the cut-off (today minus the period). A run's
//! date is the last day of its month; an export record's date is the day it was made.
use super::*;
use backbone_core::actions::{Ctx, authorize_read, retention, run};
use serde::Serialize;

/// The two record types this plugin can erase.
#[derive(Deserialize, Serialize, Debug, Clone, Copy, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Erasable {
    PayrollRuns,
    PayrollExports,
}

impl Erasable {
    pub const ALL: [Self; 2] = [Self::PayrollRuns, Self::PayrollExports];

    pub const fn data_type(self) -> retention::DataType {
        match self {
            Self::PayrollRuns => retention::DataType::PayrollRuns,
            Self::PayrollExports => retention::DataType::PayrollExports,
        }
    }

    pub fn from_slug(slug: &str) -> Option<Self> {
        Self::ALL
            .into_iter()
            .find(|kind| kind.data_type().as_str() == slug)
    }
}

#[derive(Deserialize, Debug, Clone)]
#[serde(deny_unknown_fields)]
pub struct PurgeInput {
    pub data_type: Erasable,
    /// The number the person typed back after seeing the preview. `None` is a preview.
    pub confirm_count: Option<i64>,
    /// Why, in the person's words: 3 to 500 characters. Counts only, no personal data.
    pub reason: String,
}

impl PurgeInput {
    fn reason_ok(&self) -> bool {
        line_ok(&self.reason, 500) && self.reason.trim().chars().count() >= 3
    }
}

impl Validate for PurgeInput {
    /// The action itself always erases, so it needs a count; a preview goes through [`purge`].
    fn validate(&self) -> Result<(), ActionError> {
        if !self.reason_ok() || !self.confirm_count.is_some_and(|n| n >= 0) {
            return Err(ActionError::Invalid);
        }
        Ok(())
    }
}

/// What a preview or an erasure reports. Counts and a date only.
#[derive(Serialize, Debug, Clone, PartialEq, Eq)]
pub struct Outcome {
    pub data_type: Erasable,
    /// Records that are (preview) or were (erasure) older than the cut-off.
    pub records: i64,
    /// `YYYY-MM-DD`: records dated before this are old enough.
    pub cut_off: String,
    pub erased: bool,
}

/// Whether the period for one type is in force, with what a preview needs.
#[derive(Serialize, Debug, Clone, PartialEq, Eq)]
pub struct Status {
    pub data_type: Erasable,
    /// The saved period in days, only when the rule is in force.
    pub days: Option<i32>,
    /// A suggestion to show next to the rule. Never saved or applied.
    pub suggested_days: Option<i32>,
    /// `YYYY-MM-DD`, only when in force.
    pub cut_off: Option<String>,
    /// Records older than the cut-off, only when in force.
    pub records: Option<i64>,
}

/// The cut-off date of a rule that is in force, or `Conflict`.
async fn cut_off(
    company: Uuid,
    kind: Erasable,
    tx: &mut Tx<'_>,
) -> Result<(i32, String), ActionError> {
    let days = retention::in_force_days(tx, kind.data_type()).await?;
    let date =
        sqlx::query_scalar::<_, Option<String>>("SELECT payroll_retention_cutoff($1,$2)::text")
            .bind(company)
            .bind(kind.data_type().as_str())
            .fetch_one(&mut **tx)
            .await?
            .ok_or(ActionError::Conflict)?;
    Ok((days, date))
}

/// Records of this type, in this company, dated before the cut-off.
async fn count_old(
    company: Uuid,
    kind: Erasable,
    cut_off: &str,
    tx: &mut Tx<'_>,
) -> Result<i64, ActionError> {
    let sql = match kind {
        Erasable::PayrollRuns => {
            "SELECT count(*) FROM payroll_run
             WHERE company_id=$1 AND status='locked' AND payroll_period_end(period) < $2::date"
        }
        Erasable::PayrollExports => {
            "SELECT count(*) FROM payroll_export e JOIN company c ON c.id=e.company_id
             WHERE e.company_id=$1 AND (e.created_at AT TIME ZONE c.timezone)::date < $2::date"
        }
    };
    Ok(sqlx::query_scalar::<_, i64>(sql)
        .bind(company)
        .bind(cut_off)
        .fetch_one(&mut **tx)
        .await?)
}

/// Where each type stands, for the retention page. `admin.settings` at all scope, the same
/// access that saves the periods. Reads only.
pub async fn status(ctx: &Ctx<'_>) -> Result<Vec<Status>, ActionError> {
    let mut tx = ctx.pool.begin().await?;
    let access = authorize_read(ctx, "payroll", "admin.settings", &mut tx).await?;
    if access.scope != Scope::All {
        return Err(ActionError::Denied);
    }
    let company = actor_company(access.actor, &mut tx).await?;
    let mut all = Vec::new();
    for kind in Erasable::ALL {
        let suggested_days = kind.data_type().suggested_days();
        let (days, cut_off_date, records) = match cut_off(company, kind, &mut tx).await {
            Ok((days, date)) => {
                let records = count_old(company, kind, &date, &mut tx).await?;
                (Some(days), Some(date), Some(records))
            }
            Err(ActionError::Conflict) => (None, None, None),
            Err(other) => return Err(other),
        };
        all.push(Status {
            data_type: kind,
            days,
            suggested_days,
            cut_off: cut_off_date,
            records,
        });
    }
    tx.commit().await?;
    Ok(all)
}

/// The preview: how many records are older than the cut-off. Writes nothing, not even an
/// audit entry. `Conflict` while the period is not in force.
pub async fn preview(ctx: &Ctx<'_>, kind: Erasable) -> Result<Outcome, ActionError> {
    let status = status(ctx).await?;
    let found = status
        .into_iter()
        .find(|s| s.data_type == kind)
        .ok_or(ActionError::NotFound)?;
    match (found.cut_off, found.records) {
        (Some(cut_off), Some(records)) => Ok(Outcome {
            data_type: kind,
            records,
            cut_off,
            erased: false,
        }),
        _ => Err(ActionError::Conflict),
    }
}

/// `payroll.retention_purge`. Without a count it is the read-only preview (the reason is not
/// needed); with one it erases, after checking the count is the current one.
pub async fn purge(ctx: &Ctx<'_>, input: PurgeInput) -> Result<Outcome, ActionError> {
    if input.confirm_count.is_none() {
        return preview(ctx, input.data_type).await;
    }
    run::<Purge>(ctx, input).await
}

pub struct Purge;

impl Action for Purge {
    const NAME: &'static str = "payroll.retention_purge";
    /// The access that saves retention periods. `payroll.setup` is too weak: it is for pay
    /// items and salaries, and nobody should be able to destroy pay records by holding it.
    const CAPABILITY: &'static str = "admin.settings";
    const AUTHORITY: AuthorityKind = AuthorityKind::Session;
    const CHANGES_ACCESS: bool = false;
    type Input = PurgeInput;
    type Output = Outcome;

    async fn authorize(
        access: &Access,
        _: &PurgeInput,
        _: &mut Tx<'_>,
    ) -> Result<Scope, ActionError> {
        if access.scope != Scope::All {
            return Err(ActionError::Denied);
        }
        Ok(Scope::All)
    }

    async fn execute(
        access: &Access,
        input: PurgeInput,
        tx: &mut Tx<'_>,
    ) -> Result<(Outcome, Vec<Event>), ActionError> {
        let company = actor_company(access.actor, tx).await?;
        let kind = input.data_type;
        // Not in force is a Conflict: nothing is counted, nothing is touched.
        let (_, cut_off_date) = cut_off(company, kind, tx).await?;
        let records = count_old(company, kind, &cut_off_date, tx).await?;
        if input.confirm_count != Some(records) {
            return Err(ActionError::Confirmation);
        }
        let erased = match kind {
            Erasable::PayrollRuns => erase_runs(company, &cut_off_date, tx).await?,
            Erasable::PayrollExports => sqlx::query(
                "DELETE FROM payroll_export e USING company c
                     WHERE c.id=e.company_id AND e.company_id=$1
                       AND (e.created_at AT TIME ZONE c.timezone)::date < $2::date",
            )
            .bind(company)
            .bind(&cut_off_date)
            .execute(&mut **tx)
            .await?
            .rows_affected(),
        };
        if i64::try_from(erased) != Ok(records) {
            return Err(ActionError::Conflict);
        }
        let id = sqlx::query_scalar::<_, Uuid>(
            "INSERT INTO payroll_retention_erasure
                 (id, created_by, company_id, data_type, record_count, cut_off, reason)
             VALUES ($1,$2,$3,$4,$5,$6::date,$7) RETURNING id",
        )
        .bind(Uuid::now_v7())
        .bind(access.actor)
        .bind(company)
        .bind(kind.data_type().as_str())
        .bind(i32::try_from(records).map_err(|_| ActionError::TooLarge)?)
        .bind(&cut_off_date)
        .bind(input.reason.trim())
        .fetch_one(&mut **tx)
        .await?;
        Ok((
            Outcome {
                data_type: kind,
                records,
                cut_off: cut_off_date,
                erased: true,
            },
            // The event and the audit entry point at the record that holds the reason.
            vec![Event {
                kind: "payroll.retention_purged",
                subject: id,
            }],
        ))
    }
}

/// Delete the old locked runs with their export records, lines and inputs. The sealed salary
/// and bank columns live in `payroll_salary` and are not touched: person erasure covers them.
async fn erase_runs(company: Uuid, cut_off: &str, tx: &mut Tx<'_>) -> Result<u64, ActionError> {
    const OLD: &str = "SELECT id FROM payroll_run
         WHERE company_id=$1 AND status='locked' AND payroll_period_end(period) < $2::date";
    for table in ["payroll_export", "payroll_run_line", "payroll_run_input"] {
        sqlx::query(sqlx::AssertSqlSafe(format!(
            "DELETE FROM {table} WHERE run_id IN ({OLD})"
        )))
        .bind(company)
        .bind(cut_off)
        .execute(&mut **tx)
        .await?;
    }
    Ok(sqlx::query(sqlx::AssertSqlSafe(format!(
        "DELETE FROM payroll_run WHERE id IN ({OLD})"
    )))
    .bind(company)
    .bind(cut_off)
    .execute(&mut **tx)
    .await?
    .rows_affected())
}

#[cfg(test)]
mod tests;
