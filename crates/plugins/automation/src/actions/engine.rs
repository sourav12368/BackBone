//! Runs rules. Each rule runs in its own savepoint under its creator's current grants, so one
//! failing rule is rolled back, recorded and put on the dead-letter list while the rest finish.
use crate::catalogue::Step;
use crate::model::{Draft, Facts, Interval, Trigger, period_key};
use backbone_core::actions::{Access, ActionError, ActionEvent, Tx};
use backbone_core::calls;
use serde::Serialize;
use serde_json::{Value, json};
use sqlx::Acquire;
use uuid::Uuid;

/// A rule row, with its selections decoded.
pub struct Rule {
    pub id: Uuid,
    pub created_by: Uuid,
    pub draft: Result<Draft, ActionError>,
}

/// What one pass did, by rule, as counts only.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct Summary {
    pub ran: u32,
    pub failed: u32,
    pub skipped: u32,
}

/// The company clock a rule is judged against.
pub struct Local {
    pub facts: Facts,
    day: String,
    week: String,
}

impl Local {
    pub async fn load(company: Uuid, tx: &mut Tx<'_>) -> Result<Self, ActionError> {
        let row: (i64, i64, String, String) = sqlx::query_as(
            "SELECT extract(isodow FROM now() AT TIME ZONE timezone)::bigint,
                    extract(hour FROM now() AT TIME ZONE timezone)::bigint,
                    to_char(now() AT TIME ZONE timezone, 'YYYY-MM-DD'),
                    to_char(now() AT TIME ZONE timezone, 'IYYY-\"W\"IW')
             FROM company WHERE id=$1",
        )
        .bind(company)
        .fetch_optional(&mut **tx)
        .await?
        .ok_or(ActionError::Denied)?;
        Ok(Self {
            facts: Facts {
                weekday: row.0,
                hour: row.1,
                lead_stage: None,
                invoice_owing: None,
            },
            day: row.2,
            week: row.3,
        })
    }

    pub fn period(&self, interval: Interval) -> Result<String, ActionError> {
        period_key(interval, &format!("{}|{}", self.day, self.week))
    }

    /// The company-local date `days` from today, as `YYYY-MM-DD`.
    pub async fn due_on(company: Uuid, days: i64, tx: &mut Tx<'_>) -> Result<String, ActionError> {
        Ok(sqlx::query_scalar(
            "SELECT to_char((now() AT TIME ZONE timezone)::date + $2::int, 'YYYY-MM-DD')
             FROM company WHERE id=$1",
        )
        .bind(company)
        .bind(i32::try_from(days).map_err(|_| ActionError::Invalid)?)
        .fetch_one(&mut **tx)
        .await?)
    }
}

/// A short code for the run history. Never a message, a name or a value.
pub fn error_code(error: &ActionError) -> &'static str {
    match error {
        ActionError::Invalid => "invalid",
        ActionError::Denied => "denied",
        ActionError::PluginDisabled => "plugin_disabled",
        ActionError::NotFound => "not_found",
        ActionError::Conflict => "conflict",
        _ => "failed",
    }
}

pub fn decode(
    id: Uuid,
    created_by: Uuid,
    trigger_event: Option<String>,
    trigger_schedule: Option<String>,
    name: String,
    conditions: Value,
    steps: Value,
) -> Rule {
    let trigger = match (
        trigger_event,
        trigger_schedule.as_deref().and_then(Interval::parse),
    ) {
        (Some(kind), None) => Some(Trigger::Event(kind)),
        (None, Some(interval)) => Some(Trigger::Schedule(interval)),
        _ => None,
    };
    let draft = match (
        trigger,
        serde_json::from_value(conditions),
        serde_json::from_value(steps),
    ) {
        (Some(trigger), Ok(conditions), Ok(steps)) => Ok(Draft {
            name,
            trigger,
            conditions,
            steps,
        }),
        _ => Err(ActionError::Invalid),
    };
    Rule {
        id,
        created_by,
        draft,
    }
}

type RuleColumns = (
    Uuid,
    Uuid,
    Option<String>,
    Option<String>,
    String,
    Value,
    Value,
);

async fn rules_where(
    company: Uuid,
    condition: &str,
    bind: Option<&str>,
    tx: &mut Tx<'_>,
) -> Result<Vec<Rule>, ActionError> {
    let sql = format!(
        "SELECT id, created_by, trigger_event, trigger_schedule, name, conditions, steps
         FROM automation_rule WHERE company_id=$1 AND enabled AND {condition}
         ORDER BY created_at, id"
    );
    let mut q = sqlx::query_as::<_, RuleColumns>(sqlx::AssertSqlSafe(sql)).bind(company);
    if let Some(value) = bind {
        q = q.bind(value.to_string());
    }
    let mut rules = Vec::new();
    for (id, by, event, schedule, name, conditions, steps) in q.fetch_all(&mut **tx).await? {
        rules.push(decode(id, by, event, schedule, name, conditions, steps));
    }
    Ok(rules)
}

pub async fn event_rules(
    company: Uuid,
    kind: &str,
    tx: &mut Tx<'_>,
) -> Result<Vec<Rule>, ActionError> {
    rules_where(company, "trigger_event=$2", Some(kind), tx).await
}

pub async fn schedule_rule(
    company: Uuid,
    rule: Uuid,
    tx: &mut Tx<'_>,
) -> Result<Option<Rule>, ActionError> {
    let id = rule.to_string();
    let mut found = rules_where(
        company,
        "trigger_schedule IS NOT NULL AND id=$2::uuid",
        Some(&id),
        tx,
    )
    .await?;
    Ok(found.pop())
}

/// Run each rule once for `key`. The conditions decide first: a rule whose conditions do not
/// hold leaves no row, so a scheduled rule can still run later in the same interval.
pub async fn run_rules(
    access: &Access,
    company: Uuid,
    rules: Vec<Rule>,
    key: &str,
    local: &Local,
    subject: Option<Uuid>,
    tx: &mut Tx<'_>,
) -> Result<(Summary, Vec<ActionEvent>), ActionError> {
    let mut summary = Summary::default();
    let mut events = Vec::new();
    for rule in rules {
        let mut read_error = None;
        let draft = match &rule.draft {
            Ok(draft) => {
                let mut facts = local.facts;
                if draft.needs_lead() {
                    match read_lead_stage(access, company, rule.created_by, subject, tx).await {
                        Ok(stage) => facts.lead_stage = Some(stage),
                        // A rule that cannot read what it asked about fails and is listed,
                        // not skipped, so the person sees why it is not working.
                        Err(error) => read_error = Some(error),
                    }
                }
                if draft.needs_invoice() && read_error.is_none() {
                    match read_invoice_owing(access, company, rule.created_by, subject, tx).await {
                        Ok(owing) => facts.invoice_owing = Some(owing),
                        Err(error) => read_error = Some(error),
                    }
                }
                if read_error.is_none() && !draft.holds(facts) {
                    summary.skipped += 1;
                    continue;
                }
                Some(draft)
            }
            Err(_) => None,
        };
        // Past the cap the rule stops before it writes anything, and is listed as not finished.
        // Only the first stopped run in a minute is recorded, so a flood cannot grow the history
        // and the failed-runs list without bound; the rest are counted as skipped.
        let busy = sqlx::query_scalar::<_, i64>(
            "SELECT count(*) FROM automation_run
             WHERE company_id=$1 AND created_at > now() - interval '1 minute'
               AND error_code IS DISTINCT FROM 'rate_limited'",
        )
        .bind(company)
        .fetch_one(&mut **tx)
        .await?
            >= crate::guard::RUNS_PER_MINUTE;
        if busy
            && sqlx::query_scalar::<_, bool>(
                "SELECT EXISTS (SELECT 1 FROM automation_run
                 WHERE company_id=$1 AND created_at > now() - interval '1 minute'
                   AND error_code = 'rate_limited')",
            )
            .bind(company)
            .fetch_one(&mut **tx)
            .await?
        {
            summary.skipped += 1;
            continue;
        }
        let run = Uuid::now_v7();
        let started = sqlx::query_scalar::<_, Uuid>(
            "INSERT INTO automation_run (id, created_by, company_id, rule_id, trigger_key)
             VALUES ($1,$2,$3,$4,$5) ON CONFLICT (rule_id, trigger_key) DO NOTHING RETURNING id",
        )
        .bind(run)
        .bind(rule.created_by)
        .bind(company)
        .bind(rule.id)
        .bind(key)
        .fetch_optional(&mut **tx)
        .await?;
        if started.is_none() {
            summary.skipped += 1;
            continue;
        }
        let result = match draft {
            _ if busy => Err((ActionError::Conflict, 0, Vec::new())),
            _ if read_error.is_some() => Err((
                read_error.take().unwrap_or(ActionError::Invalid),
                0,
                Vec::new(),
            )),
            Some(draft) => {
                run_steps(access, company, rule.created_by, draft, run, subject, tx).await
            }
            None => Err((ActionError::Invalid, 0, Vec::new())),
        };
        match result {
            Ok((outcome, mut written)) => {
                sqlx::query(
                    "UPDATE automation_run SET status='succeeded', outcome=$2, updated_at=now()
                     WHERE id=$1",
                )
                .bind(run)
                .bind(Value::Array(outcome))
                .execute(&mut **tx)
                .await?;
                events.append(&mut written);
                summary.ran += 1;
            }
            Err((error, step, outcome)) => {
                let code = if busy {
                    "rate_limited"
                } else {
                    error_code(&error)
                };
                sqlx::query(
                    "UPDATE automation_run SET status='failed', outcome=$2, error_code=$3,
                            failed_step=$4, updated_at=now() WHERE id=$1",
                )
                .bind(run)
                .bind(Value::Array(outcome))
                .bind(code)
                .bind(i16::try_from(step).unwrap_or(0))
                .execute(&mut **tx)
                .await?;
                sqlx::query(
                    "INSERT INTO automation_dead_letter (id, created_by, company_id, run_id, rule_id, error_code)
                     VALUES ($1,$2,$3,$4,$5,$6)",
                )
                .bind(Uuid::now_v7())
                .bind(rule.created_by)
                .bind(company)
                .bind(run)
                .bind(rule.id)
                .bind(code)
                .execute(&mut **tx)
                .await?;
                summary.failed += 1;
            }
        }
    }
    Ok((summary, events))
}

/// The stage kind of the event's lead as 0 open, 1 won, 2 lost, read as the rule's creator.
async fn read_lead_stage(
    access: &Access,
    company: Uuid,
    creator: Uuid,
    subject: Option<Uuid>,
    tx: &mut Tx<'_>,
) -> Result<i64, ActionError> {
    let lead = subject
        .filter(|s| !s.is_nil())
        .ok_or(ActionError::Invalid)?;
    let acting = access
        .acting_for_rule(company, creator, "leads.view", tx)
        .await?;
    let out = calls::invoke(
        crate::ID,
        "leads.lead_stage_kind",
        &acting,
        tx,
        json!({ "lead": lead }),
    )
    .await?;
    match out.value["kind"].as_str() {
        Some("open") => Ok(0),
        Some("won") => Ok(1),
        Some("lost") => Ok(2),
        _ => Err(ActionError::Invalid),
    }
}

/// What the event's invoice still owes, in minor units, read as the rule's creator.
async fn read_invoice_owing(
    access: &Access,
    company: Uuid,
    creator: Uuid,
    subject: Option<Uuid>,
    tx: &mut Tx<'_>,
) -> Result<i64, ActionError> {
    let invoice = subject
        .filter(|s| !s.is_nil())
        .ok_or(ActionError::Invalid)?;
    let acting = access
        .acting_for_rule(company, creator, "finance.view", tx)
        .await?;
    let out = calls::invoke(
        crate::ID,
        "finance.invoice_summary",
        &acting,
        tx,
        json!({ "invoice": invoice }),
    )
    .await?;
    out.value["owing_minor"]
        .as_i64()
        .filter(|n| *n >= 0)
        .ok_or(ActionError::Invalid)
}

type StepFailure = (ActionError, usize, Vec<Value>);

/// All of one rule's steps in one savepoint: either every step's writes stay, or none do.
async fn run_steps(
    access: &Access,
    company: Uuid,
    creator: Uuid,
    draft: &Draft,
    run: Uuid,
    subject: Option<Uuid>,
    tx: &mut Tx<'_>,
) -> Result<(Vec<Value>, Vec<ActionEvent>), StepFailure> {
    let mut sp = (&mut *tx)
        .begin()
        .await
        .map_err(|_| (ActionError::Storage, 0, Vec::new()))?;
    let mut outcome = Vec::new();
    let mut events = Vec::new();
    for (index, step) in draft.steps.iter().enumerate() {
        match run_step(
            access,
            company,
            creator,
            step,
            (run, index),
            subject,
            &mut sp,
        )
        .await
        {
            Ok(mut written) => {
                outcome.push(json!({ "action": step.entry().id, "outcome": "done" }));
                events.append(&mut written);
            }
            Err(error) => {
                let _ = sp.rollback().await;
                outcome.push(json!({ "action": step.entry().id, "outcome": error_code(&error) }));
                return Err((error, index, outcome));
            }
        }
    }
    sp.commit()
        .await
        .map_err(|_| (ActionError::Storage, 0, outcome.clone()))?;
    Ok((outcome, events))
}

async fn run_step(
    access: &Access,
    company: Uuid,
    creator: Uuid,
    step: &Step,
    (run, index): (Uuid, usize),
    subject: Option<Uuid>,
    tx: &mut Tx<'_>,
) -> Result<Vec<ActionEvent>, ActionError> {
    step.validate()?;
    let entry = step.entry();
    let acting = access
        .acting_for_rule(company, creator, entry.capability, tx)
        .await?;
    let due_on = Local::due_on(company, step.due_in_days(), tx).await?;
    let out = calls::invoke(
        crate::ID,
        entry.call,
        &acting,
        tx,
        step.call_input(run, index, &due_on, subject)?,
    )
    .await?;
    Ok(out.events)
}
