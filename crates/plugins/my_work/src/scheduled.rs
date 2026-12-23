//! Scheduled duty occurrences (decisions 0033, 0036, 0037 and 0041).
//!
//! A duty with a destination project and a live go-ahead creates one task per due date, as
//! the person who gave the go-ahead. The unique `(duty_id, local_date)` row is written first,
//! so a retry or a second worker on the same date finds it and makes nothing more.
use crate::actions::Cadence;
use crate::occurrences::{DutySchedule, LocalDate};
use backbone_core::actions::{
    Access, Action, ActionError, ActionEvent, AuthorityKind, Scope, Tx, Validate, run_scheduled,
    scheduler::Delegation,
};
use backbone_core::calls;
use serde::Deserialize;
use serde_json::json;
use sqlx::PgPool;
use uuid::Uuid;

/// How many dates one pass creates per duty, so catch-up after downtime stays bounded.
const PER_DUTY: usize = 50;

#[derive(Deserialize, Debug, Clone)]
#[serde(deny_unknown_fields)]
pub struct OccurrenceInput {
    pub duty: Uuid,
    /// `YYYY-MM-DD`, a due date of the duty that is not in the future.
    pub local_date: String,
}

impl Validate for OccurrenceInput {
    fn validate(&self) -> Result<(), ActionError> {
        if self.duty.is_nil() {
            return Err(ActionError::Invalid);
        }
        LocalDate::parse(&self.local_date).map(|_| ())
    }
}

struct DutyRow {
    title: String,
    assignee: Uuid,
    project: Uuid,
    revision: i32,
    schedule: DutySchedule,
}

fn cadence(
    kind: &str,
    weekday: Option<i16>,
    month_day: Option<i16>,
) -> Result<Cadence, ActionError> {
    let small = |v: Option<i16>| {
        v.and_then(|v| u8::try_from(v).ok())
            .ok_or(ActionError::Invalid)
    };
    match kind {
        "daily" => Ok(Cadence::Daily),
        "weekly" => Ok(Cadence::Weekly {
            weekday: small(weekday)?,
        }),
        "monthly" => Ok(Cadence::Monthly {
            day: small(month_day)?,
        }),
        _ => Err(ActionError::Invalid),
    }
}

/// The duty as stored, if it is in `company`. Shares the row lock for the transaction.
async fn load(duty: Uuid, company: Uuid, tx: &mut Tx<'_>) -> Result<DutyRow, ActionError> {
    let row = sqlx::query!(
        r#"SELECT d.title, d.assignee_id, d.project_id, d.revision, d.cadence, d.weekday,
                  d.month_day, d.starts_on::text AS "starts_on!", d.ends_on::text AS ends_on
           FROM my_work_duty d JOIN person p ON p.id = d.assignee_id
           WHERE d.id=$1 AND p.company_id=$2 FOR SHARE OF d"#,
        duty,
        company
    )
    .fetch_optional(&mut **tx)
    .await?
    .ok_or(ActionError::NotFound)?;
    Ok(DutyRow {
        title: row.title,
        assignee: row.assignee_id,
        project: row.project_id.ok_or(ActionError::Denied)?,
        revision: row.revision,
        schedule: DutySchedule::parse(
            cadence(&row.cadence, row.weekday, row.month_day)?,
            &row.starts_on,
            row.ends_on.as_deref(),
        )?,
    })
}

pub struct DutyOccurrence;

impl Action for DutyOccurrence {
    const NAME: &'static str = "my_work.duty_occurrence";
    const CAPABILITY: &'static str = "my_work.duties";
    const AUTHORITY: AuthorityKind = AuthorityKind::Scheduled;
    const CHANGES_ACCESS: bool = false;
    type Input = OccurrenceInput;
    type Output = Uuid;

    async fn authorize(
        access: &Access,
        input: &OccurrenceInput,
        tx: &mut Tx<'_>,
    ) -> Result<Scope, ActionError> {
        let company = access.company_id(tx).await?;
        let duty = load(input.duty, company, tx).await?;
        // The go-ahead must be for this duty exactly as it is now, given by the person the
        // runner acts as. The runner has already checked the row it was handed is live.
        let held = sqlx::query_scalar!(
            r#"SELECT EXISTS(SELECT 1 FROM scheduler_delegation
               WHERE plugin='my_work' AND subject=$1 AND revoked_at IS NULL AND delegator=$2
                 AND revision=$3 AND project_id=$4 AND assignee_id=$5) AS "e!""#,
            input.duty,
            access.actor,
            duty.revision,
            duty.project,
            duty.assignee
        )
        .fetch_one(&mut **tx)
        .await?;
        if !held || !access.covers(duty.assignee, tx).await? {
            return Err(ActionError::Denied);
        }
        let date = LocalDate::parse(&input.local_date)?;
        if !duty.schedule.includes(date)? {
            return Err(ActionError::Invalid);
        }
        let today = LocalDate::parse(&access.company_dates(tx).await?.today)?;
        if date > today {
            return Err(ActionError::Invalid);
        }
        Ok(access.scope)
    }

    async fn execute(
        _: &Access,
        _: OccurrenceInput,
        _: &mut Tx<'_>,
    ) -> Result<(Uuid, Vec<backbone_core::actions::Event>), ActionError> {
        unreachable!("my_work.duty_occurrence uses execute_events")
    }

    async fn execute_events(
        access: &Access,
        input: OccurrenceInput,
        tx: &mut Tx<'_>,
    ) -> Result<(Uuid, Vec<ActionEvent>), ActionError> {
        let company = access.company_id(tx).await?;
        let duty = load(input.duty, company, tx).await?;
        let key = Uuid::now_v7();
        // The row comes first: whoever inserts it owns the date. A second worker waits for
        // the first to commit, then finds the row and creates nothing.
        let inserted = sqlx::query_scalar!(
            "INSERT INTO my_work_occurrence (duty_id, local_date, duty_revision, task_id)
             VALUES ($1, $2::text::date, $3, $4)
             ON CONFLICT (duty_id, local_date) DO NOTHING
             RETURNING task_id",
            input.duty,
            input.local_date,
            duty.revision,
            key
        )
        .fetch_optional(&mut **tx)
        .await?;
        if inserted.is_none() {
            let existing = sqlx::query_scalar!(
                "SELECT task_id FROM my_work_occurrence
                 WHERE duty_id=$1 AND local_date=$2::text::date",
                input.duty,
                input.local_date
            )
            .fetch_one(&mut **tx)
            .await?;
            return Ok((existing, Vec::new()));
        }
        let out = calls::invoke(
            "my_work",
            "projects.task_create_scheduled",
            access,
            tx,
            json!({
                "key": key,
                "project": duty.project,
                "assignee": duty.assignee,
                "title": duty.title,
                "due_on": input.local_date,
            }),
        )
        .await?;
        Ok((key, out.events))
    }
}

/// What one pass did.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Pass {
    pub created: usize,
    pub refused: usize,
}

/// Create every due, not yet recorded occurrence of every scheduled duty, a bounded number
/// per duty. A refusal for one duty (a lost grant, a plugin switched off) is counted and
/// leaves that duty for the next pass; it never stops the others. Nothing is made for dates
/// before the go-ahead was given.
pub async fn run_due(pool: &PgPool) -> Result<Pass, ActionError> {
    let duties = sqlx::query!(
        r#"SELECT d.id, d.cadence, d.weekday, d.month_day, d.starts_on::text AS "starts_on!",
                  d.ends_on::text AS ends_on,
                  to_char((now() AT TIME ZONE c.timezone)::date, 'YYYY-MM-DD') AS "today!",
                  to_char((sd.created_at AT TIME ZONE c.timezone)::date, 'YYYY-MM-DD') AS "since!",
                  (SELECT to_char(max(o.local_date), 'YYYY-MM-DD')
                   FROM my_work_occurrence o WHERE o.duty_id = d.id) AS last
           FROM my_work_duty d
           JOIN scheduler_delegation sd ON sd.plugin='my_work' AND sd.subject=d.id
                AND sd.revoked_at IS NULL AND sd.revision=d.revision
           JOIN person p ON p.id = d.assignee_id
           JOIN company c ON c.id = p.company_id
           WHERE d.project_id IS NOT NULL
           ORDER BY d.id"#
    )
    .fetch_all(pool)
    .await?;
    let mut pass = Pass::default();
    for row in duties {
        let Ok(schedule) = cadence(&row.cadence, row.weekday, row.month_day)
            .and_then(|c| DutySchedule::parse(c, &row.starts_on, row.ends_on.as_deref()))
        else {
            pass.refused += 1;
            continue;
        };
        let since = LocalDate::parse(&row.since)?;
        let after = match row.last.as_deref() {
            Some(last) => Some(LocalDate::parse(last)?.max(since.day_before())),
            None => Some(since.day_before()),
        };
        let batch = schedule.occurrences(after, LocalDate::parse(&row.today)?, PER_DUTY)?;
        if batch.dates.is_empty() {
            continue;
        }
        let Some(delegation) = Delegation::live(pool, "my_work", row.id).await? else {
            continue;
        };
        for date in batch.dates {
            let input = OccurrenceInput {
                duty: row.id,
                local_date: date.to_string(),
            };
            match run_scheduled::<DutyOccurrence>(pool, &delegation, input).await {
                Ok(_) => pass.created += 1,
                Err(_) => {
                    pass.refused += 1;
                    break;
                }
            }
        }
    }
    Ok(pass)
}

#[cfg(test)]
mod tests;
