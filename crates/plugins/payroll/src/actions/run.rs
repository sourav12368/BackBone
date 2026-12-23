//! The monthly run: draft, review, approved, locked. `payroll.run` prepares (create, inputs,
//! calculate, submit) and `payroll.approve` decides (approve, send back, lock). Nobody who
//! prepared a run may approve it. Once locked, nothing about the run changes (and a database
//! trigger refuses even a write that bypasses these actions).
use super::*;
use crate::calc::{self, Item, Workings};
use backbone_core::fields;
use serde::Serialize;
use std::collections::{BTreeMap, HashMap};

pub(crate) const LINE_TABLE: &str = "payroll_run_line";
const INPUT_MAX: i64 = 1_000_000_000_000;

pub(crate) struct RunRow {
    pub id: Uuid,
    pub period: String,
    pub status: String,
    pub revision: i32,
    pub stale: bool,
    pub preparers: Vec<Uuid>,
}

/// The run, in the caller's company, locked for this transaction. Anyone else's is `NotFound`.
pub(crate) async fn load_run(
    run: Uuid,
    company: Uuid,
    tx: &mut Tx<'_>,
) -> Result<RunRow, ActionError> {
    sqlx::query_as!(
        RunRow,
        "SELECT id, period, status, revision, stale, preparers FROM payroll_run
         WHERE id=$1 AND company_id=$2 FOR UPDATE",
        run,
        company
    )
    .fetch_optional(&mut **tx)
    .await?
    .ok_or(ActionError::NotFound)
}

fn in_state(run: &RunRow, wanted: &str) -> Result<(), ActionError> {
    if run.status == wanted {
        Ok(())
    } else {
        Err(ActionError::Conflict)
    }
}

#[derive(Deserialize, Debug, Clone)]
#[serde(deny_unknown_fields)]
pub struct CreateInput {
    /// `YYYY-MM`
    pub period: String,
}

impl Validate for CreateInput {
    fn validate(&self) -> Result<(), ActionError> {
        let ok = self.period.len() == 7
            && self.period.is_char_boundary(4)
            && self.period[..4].bytes().all(|b| b.is_ascii_digit())
            && self.period.as_bytes()[4] == b'-'
            && self.period[5..]
                .parse::<u8>()
                .is_ok_and(|m| (1..=12).contains(&m))
            && self.period[5..].bytes().all(|b| b.is_ascii_digit());
        if ok {
            Ok(())
        } else {
            Err(ActionError::Invalid)
        }
    }
}

/// Starts the draft run for one month. One run per company and month.
pub struct Create;

impl Action for Create {
    const NAME: &'static str = "payroll.run_create";
    const CAPABILITY: &'static str = "payroll.run";
    const AUTHORITY: AuthorityKind = AuthorityKind::Session;
    const CHANGES_ACCESS: bool = false;
    type Input = CreateInput;
    type Output = Uuid;

    async fn authorize(
        access: &Access,
        _input: &CreateInput,
        tx: &mut Tx<'_>,
    ) -> Result<Scope, ActionError> {
        actor_company(access.actor, tx).await?;
        Ok(Scope::All)
    }

    async fn execute(
        access: &Access,
        input: CreateInput,
        tx: &mut Tx<'_>,
    ) -> Result<(Uuid, Vec<Event>), ActionError> {
        let company = actor_company(access.actor, tx).await?;
        let id = sqlx::query_scalar!(
            "INSERT INTO payroll_run (id, created_by, company_id, period, preparers)
             VALUES ($1,$2,$3,$4,ARRAY[$2]::uuid[]) ON CONFLICT (company_id, period) DO NOTHING RETURNING id",
            Uuid::now_v7(),
            access.actor,
            company,
            input.period
        )
        .fetch_optional(&mut **tx)
        .await?
        .ok_or(ActionError::Conflict)?;
        Ok((
            id,
            vec![Event {
                kind: "payroll.drafted",
                subject: id,
            }],
        ))
    }
}

#[derive(Deserialize, Debug, Clone)]
#[serde(deny_unknown_fields)]
pub struct InputSetInput {
    pub run: Uuid,
    pub person: Uuid,
    /// A variable name for formulas to read, such as `overtime_hours`.
    pub name: String,
    /// A whole number: hours, days or minor units, as the formulas expect.
    pub value: i64,
}

impl Validate for InputSetInput {
    fn validate(&self) -> Result<(), ActionError> {
        if self.run.is_nil()
            || self.person.is_nil()
            || !name_ok(&self.name)
            || self.name == calc::SALARY
            || self.value.abs() > INPUT_MAX
        {
            return Err(ActionError::Invalid);
        }
        Ok(())
    }
}

/// Supplies one input for one person to a draft run. Replaces an earlier value for the same
/// name and marks the calculation out of date.
pub struct InputSet;

impl Action for InputSet {
    const NAME: &'static str = "payroll.run_input_set";
    const CAPABILITY: &'static str = "payroll.run";
    const AUTHORITY: AuthorityKind = AuthorityKind::Session;
    const CHANGES_ACCESS: bool = false;
    type Input = InputSetInput;
    type Output = Uuid;

    async fn authorize(
        access: &Access,
        input: &InputSetInput,
        tx: &mut Tx<'_>,
    ) -> Result<Scope, ActionError> {
        let company = actor_company(access.actor, tx).await?;
        let run = load_run(input.run, company, tx).await?;
        in_state(&run, "draft")?;
        let paid = sqlx::query_scalar!(
            r#"SELECT EXISTS(SELECT 1 FROM payroll_salary s JOIN person p ON p.id=s.person_id
               WHERE s.person_id=$1 AND s.company_id=$2 AND p.status='active' AND p.anonymized_at IS NULL) AS "e!""#,
            input.person,
            company
        )
        .fetch_one(&mut **tx)
        .await?;
        if !paid {
            return Err(ActionError::NotFound);
        }
        // An item's name is reserved for its result; an input may not shadow it.
        let shadows = sqlx::query_scalar!(
            r#"SELECT EXISTS(SELECT 1 FROM payroll_pay_item WHERE company_id=$1 AND name=$2) AS "e!""#,
            company,
            input.name
        )
        .fetch_one(&mut **tx)
        .await?;
        if shadows {
            return Err(ActionError::Invalid);
        }
        Ok(Scope::All)
    }

    async fn execute(
        access: &Access,
        input: InputSetInput,
        tx: &mut Tx<'_>,
    ) -> Result<(Uuid, Vec<Event>), ActionError> {
        let company = actor_company(access.actor, tx).await?;
        let run = load_run(input.run, company, tx).await?;
        in_state(&run, "draft")?;
        let id = sqlx::query_scalar!(
            "INSERT INTO payroll_run_input (id, created_by, company_id, run_id, person_id, name, value)
             VALUES ($1,$2,$3,$4,$5,$6,$7)
             ON CONFLICT (run_id, person_id, name) DO UPDATE SET value=EXCLUDED.value, updated_at=now()
             RETURNING id",
            Uuid::now_v7(),
            access.actor,
            company,
            run.id,
            input.person,
            input.name,
            input.value
        )
        .fetch_one(&mut **tx)
        .await?;
        mark_prepared(run.id, access.actor, true, tx).await?;
        Ok((
            id,
            vec![Event {
                kind: "run_input.set",
                subject: id,
            }],
        ))
    }
}

/// Record `actor` as a preparer and, when `stale`, the calculation as out of date.
async fn mark_prepared(
    run: Uuid,
    actor: Uuid,
    stale: bool,
    tx: &mut Tx<'_>,
) -> Result<(), ActionError> {
    sqlx::query!(
        "UPDATE payroll_run SET stale = stale OR $3, updated_at=now(),
         preparers = CASE WHEN $2 = ANY(preparers) THEN preparers ELSE array_append(preparers, $2) END
         WHERE id=$1",
        run,
        actor,
        stale
    )
    .execute(&mut **tx)
    .await?;
    Ok(())
}

#[derive(Deserialize, Debug, Clone, Copy)]
#[serde(deny_unknown_fields)]
pub struct RunRef {
    pub run: Uuid,
}

impl Validate for RunRef {
    fn validate(&self) -> Result<(), ActionError> {
        if self.run.is_nil() {
            return Err(ActionError::Invalid);
        }
        Ok(())
    }
}

#[derive(Serialize, Debug, Clone, PartialEq, Eq)]
pub struct Totals {
    pub lines: i32,
    /// Whole minor units.
    pub gross: i64,
    pub deductions: i64,
    pub net: i64,
}

/// Calculates every paid person's lines for a draft run from the active pay items, their
/// salary and the run's inputs. A new calculation adds a new revision of lines.
pub struct Calculate;

impl Action for Calculate {
    const NAME: &'static str = "payroll.run_calculate";
    const CAPABILITY: &'static str = "payroll.run";
    const AUTHORITY: AuthorityKind = AuthorityKind::Session;
    const CHANGES_ACCESS: bool = false;
    type Input = RunRef;
    type Output = Totals;

    async fn authorize(
        access: &Access,
        input: &RunRef,
        tx: &mut Tx<'_>,
    ) -> Result<Scope, ActionError> {
        let company = actor_company(access.actor, tx).await?;
        in_state(&load_run(input.run, company, tx).await?, "draft")?;
        Ok(Scope::All)
    }

    async fn execute(
        access: &Access,
        input: RunRef,
        tx: &mut Tx<'_>,
    ) -> Result<(Totals, Vec<Event>), ActionError> {
        let company = actor_company(access.actor, tx).await?;
        let run = load_run(input.run, company, tx).await?;
        in_state(&run, "draft")?;
        let items: Vec<Item> = sqlx::query!(
            "SELECT name, label, kind, formula FROM payroll_pay_item
             WHERE company_id=$1 AND active ORDER BY position",
            company
        )
        .fetch_all(&mut **tx)
        .await?
        .into_iter()
        .map(|r| Item {
            name: r.name,
            label: r.label,
            deduction: r.kind == "deduction",
            formula: r.formula,
        })
        .collect();
        let staff = sqlx::query!(
            "SELECT s.id, s.person_id, s.salary_enc FROM payroll_salary s
             JOIN person p ON p.id=s.person_id
             WHERE s.company_id=$1 AND p.company_id=$1 AND p.status='active' AND p.anonymized_at IS NULL
             ORDER BY s.person_id",
            company
        )
        .fetch_all(&mut **tx)
        .await?;
        if items.is_empty() || staff.is_empty() {
            return Err(ActionError::Invalid);
        }
        let mut inputs: HashMap<Uuid, BTreeMap<String, i64>> = HashMap::new();
        for row in sqlx::query!(
            "SELECT person_id, name, value FROM payroll_run_input WHERE run_id=$1",
            run.id
        )
        .fetch_all(&mut **tx)
        .await?
        {
            inputs
                .entry(row.person_id)
                .or_default()
                .insert(row.name, row.value);
        }
        let revision = run.revision + 1;
        let none = BTreeMap::new();
        let mut totals = Totals {
            lines: 0,
            gross: 0,
            deductions: 0,
            net: 0,
        };
        for person in staff {
            let salary = fields::open_text(
                super::salary::TABLE,
                "salary_enc",
                person.id,
                &person.salary_enc,
            )?
            .parse::<i64>()
            .map_err(|_| ActionError::Storage)?;
            let workings = calc::calculate(
                &items,
                salary,
                inputs.get(&person.person_id).unwrap_or(&none),
            )?;
            let line = Uuid::now_v7();
            let sealed = seal_workings(line, &workings)?;
            sqlx::query!(
                "INSERT INTO payroll_run_line (id, created_by, company_id, run_id, person_id, revision, workings_enc)
                 VALUES ($1,$2,$3,$4,$5,$6,$7)",
                line,
                access.actor,
                company,
                run.id,
                person.person_id,
                revision,
                sealed
            )
            .execute(&mut **tx)
            .await?;
            totals.lines += 1;
            for (total, add) in [
                (&mut totals.gross, workings.gross),
                (&mut totals.deductions, workings.deductions),
                (&mut totals.net, workings.net),
            ] {
                *total = total.checked_add(add).ok_or(ActionError::Invalid)?;
            }
        }
        sqlx::query!(
            "UPDATE payroll_run SET revision=$3, stale=false, calculated_at=now(), line_count=$4,
             gross_total=$5, deduction_total=$6, net_total=$7, updated_at=now(),
             preparers = CASE WHEN $2 = ANY(preparers) THEN preparers ELSE array_append(preparers, $2) END
             WHERE id=$1",
            run.id,
            access.actor,
            revision,
            totals.lines,
            totals.gross,
            totals.deductions,
            totals.net
        )
        .execute(&mut **tx)
        .await?;
        Ok((
            totals,
            vec![Event {
                kind: "payroll.calculated",
                subject: run.id,
            }],
        ))
    }
}

pub(crate) fn seal_workings(line: Uuid, workings: &Workings) -> Result<Vec<u8>, ActionError> {
    let json = serde_json::to_vec(workings).map_err(|_| ActionError::Storage)?;
    fields::seal(LINE_TABLE, "workings_enc", line, &json)
}

pub(crate) fn open_workings(line: Uuid, sealed: &[u8]) -> Result<Workings, ActionError> {
    let json = fields::open(LINE_TABLE, "workings_enc", line, sealed)?;
    serde_json::from_slice(&json).map_err(|_| ActionError::Storage)
}

/// Sends a calculated, up-to-date draft to review.
pub struct Submit;

impl Action for Submit {
    const NAME: &'static str = "payroll.run_submit";
    const CAPABILITY: &'static str = "payroll.run";
    const AUTHORITY: AuthorityKind = AuthorityKind::Session;
    const CHANGES_ACCESS: bool = false;
    type Input = RunRef;
    type Output = Uuid;

    async fn authorize(
        access: &Access,
        input: &RunRef,
        tx: &mut Tx<'_>,
    ) -> Result<Scope, ActionError> {
        let company = actor_company(access.actor, tx).await?;
        let run = load_run(input.run, company, tx).await?;
        in_state(&run, "draft")?;
        if run.revision == 0 || run.stale {
            return Err(ActionError::Conflict);
        }
        Ok(Scope::All)
    }

    async fn execute(
        access: &Access,
        input: RunRef,
        tx: &mut Tx<'_>,
    ) -> Result<(Uuid, Vec<Event>), ActionError> {
        let company = actor_company(access.actor, tx).await?;
        let run = load_run(input.run, company, tx).await?;
        sqlx::query!(
            "UPDATE payroll_run SET status='review', submitted_at=now(), updated_at=now(),
             preparers = CASE WHEN $2 = ANY(preparers) THEN preparers ELSE array_append(preparers, $2) END
             WHERE id=$1",
            run.id,
            access.actor
        )
        .execute(&mut **tx)
        .await?;
        Ok((
            run.id,
            vec![Event {
                kind: "payroll.submitted",
                subject: run.id,
            }],
        ))
    }
}

/// Sends a run in review back to draft so the preparer can fix it. Needs `payroll.approve`.
pub struct Reopen;

impl Action for Reopen {
    const NAME: &'static str = "payroll.run_reopen";
    const CAPABILITY: &'static str = "payroll.approve";
    const AUTHORITY: AuthorityKind = AuthorityKind::Session;
    const CHANGES_ACCESS: bool = false;
    type Input = RunRef;
    type Output = Uuid;

    async fn authorize(
        access: &Access,
        input: &RunRef,
        tx: &mut Tx<'_>,
    ) -> Result<Scope, ActionError> {
        let company = actor_company(access.actor, tx).await?;
        in_state(&load_run(input.run, company, tx).await?, "review")?;
        Ok(Scope::All)
    }

    async fn execute(
        access: &Access,
        input: RunRef,
        tx: &mut Tx<'_>,
    ) -> Result<(Uuid, Vec<Event>), ActionError> {
        let company = actor_company(access.actor, tx).await?;
        let run = load_run(input.run, company, tx).await?;
        sqlx::query!(
            "UPDATE payroll_run SET status='draft', submitted_at=NULL, updated_at=now() WHERE id=$1",
            run.id
        )
        .execute(&mut **tx)
        .await?;
        Ok((
            run.id,
            vec![Event {
                kind: "payroll.reopened",
                subject: run.id,
            }],
        ))
    }
}

/// Approves a run in review. The approver must not have prepared it.
pub struct Approve;

impl Action for Approve {
    const NAME: &'static str = "payroll.run_approve";
    const CAPABILITY: &'static str = "payroll.approve";
    const AUTHORITY: AuthorityKind = AuthorityKind::Session;
    const CHANGES_ACCESS: bool = false;
    type Input = RunRef;
    type Output = Uuid;

    async fn authorize(
        access: &Access,
        input: &RunRef,
        tx: &mut Tx<'_>,
    ) -> Result<Scope, ActionError> {
        let company = actor_company(access.actor, tx).await?;
        let run = load_run(input.run, company, tx).await?;
        if run.preparers.contains(&access.actor) {
            return Err(ActionError::Denied);
        }
        in_state(&run, "review")?;
        Ok(Scope::All)
    }

    async fn execute(
        access: &Access,
        input: RunRef,
        tx: &mut Tx<'_>,
    ) -> Result<(Uuid, Vec<Event>), ActionError> {
        let company = actor_company(access.actor, tx).await?;
        let run = load_run(input.run, company, tx).await?;
        sqlx::query!(
            "UPDATE payroll_run SET status='approved', approved_by=$2, approved_at=now(), updated_at=now()
             WHERE id=$1",
            run.id,
            access.actor
        )
        .execute(&mut **tx)
        .await?;
        Ok((
            run.id,
            vec![Event {
                kind: "payroll.approved",
                subject: run.id,
            }],
        ))
    }
}

/// Locks an approved run for good. Needs `payroll.approve`.
pub struct Lock;

impl Action for Lock {
    const NAME: &'static str = "payroll.run_lock";
    const CAPABILITY: &'static str = "payroll.approve";
    const AUTHORITY: AuthorityKind = AuthorityKind::Session;
    const CHANGES_ACCESS: bool = false;
    type Input = RunRef;
    type Output = Uuid;

    async fn authorize(
        access: &Access,
        input: &RunRef,
        tx: &mut Tx<'_>,
    ) -> Result<Scope, ActionError> {
        let company = actor_company(access.actor, tx).await?;
        in_state(&load_run(input.run, company, tx).await?, "approved")?;
        Ok(Scope::All)
    }

    async fn execute(
        access: &Access,
        input: RunRef,
        tx: &mut Tx<'_>,
    ) -> Result<(Uuid, Vec<Event>), ActionError> {
        let company = actor_company(access.actor, tx).await?;
        let run = load_run(input.run, company, tx).await?;
        sqlx::query!(
            "UPDATE payroll_run SET status='locked', locked_by=$2, locked_at=now(), updated_at=now()
             WHERE id=$1",
            run.id,
            access.actor
        )
        .execute(&mut **tx)
        .await?;
        Ok((
            run.id,
            vec![Event {
                kind: "payroll.locked",
                subject: run.id,
            }],
        ))
    }
}
