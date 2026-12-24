//! Reads for the rule list, the run history and the dead-letter list. Each read decides who
//! may see what before it fetches: your own rules, your team's, or everyone's, by scope.
use backbone_core::actions::{Access, ActionError, Ctx, authorize_read};
use serde::Serialize;
use serde_json::Value;
use sqlx::PgPool;
use uuid::Uuid;

pub const HISTORY_LIMIT: i64 = 100;

type RunColumns = (
    Uuid,
    Uuid,
    String,
    Uuid,
    String,
    String,
    Value,
    Option<String>,
);

#[derive(Debug, Serialize, PartialEq, Eq)]
pub struct RuleLine {
    pub id: Uuid,
    pub name: String,
    pub enabled: bool,
    pub runs_as: Uuid,
}

/// One step of a run, as label keys the screen turns into words.
#[derive(Debug, Serialize, PartialEq, Eq)]
pub struct StepLine {
    pub action_label: &'static str,
    pub outcome_label: &'static str,
}

#[derive(Debug, Serialize, PartialEq, Eq)]
pub struct RunLine {
    pub id: Uuid,
    pub rule_id: Uuid,
    pub rule_name: String,
    pub when: String,
    pub status_label: &'static str,
    pub steps: Vec<StepLine>,
    pub error_label: Option<&'static str>,
}

#[derive(Debug, Serialize, PartialEq, Eq)]
pub struct DeadLetterLine {
    pub id: Uuid,
    pub rule_id: Uuid,
    pub rule_name: String,
    pub when: String,
    pub error_label: &'static str,
}

/// Label key for what happened to a step or a run. Plain words live in the glossary.
pub fn outcome_label(code: &str) -> &'static str {
    match code {
        "done" => "automation-outcome-done",
        "denied" => "automation-error-denied",
        "invalid" => "automation-error-invalid",
        "not_found" => "automation-error-not-found",
        "conflict" => "automation-error-conflict",
        "plugin_disabled" => "automation-error-plugin-disabled",
        "rate_limited" => "automation-error-rate-limited",
        _ => "automation-error-failed",
    }
}

/// Label key for a catalogue step, from its entry id.
pub fn action_label(id: &str) -> &'static str {
    crate::catalogue::ENTRIES
        .iter()
        .find(|e| e.id == id)
        .map_or("automation-step-unknown", |e| e.label)
}

fn status_label(status: &str) -> &'static str {
    match status {
        "succeeded" => "automation-status-succeeded",
        "failed" => "automation-status-failed",
        _ => "automation-status-running",
    }
}

fn scope_name(scope: backbone_core::actions::Scope) -> &'static str {
    match scope {
        backbone_core::actions::Scope::Own => "own",
        backbone_core::actions::Scope::Team => "team",
        backbone_core::actions::Scope::All => "all",
    }
}

/// Whether the reader may see rows made by `creator`.
async fn sees(
    access: &Access,
    creator: Uuid,
    tx: &mut backbone_core::actions::Tx<'_>,
) -> Result<bool, ActionError> {
    access.covers(creator, tx).await
}

async fn begin(
    ctx: &Ctx<'_>,
) -> Result<(sqlx::Transaction<'static, sqlx::Postgres>, Access, Uuid), ActionError> {
    let mut tx = ctx.pool.begin().await?;
    let access = authorize_read(ctx, crate::ID, "automation.view", &mut tx).await?;
    let company = access.company_id(&mut tx).await?;
    Ok((tx, access, company))
}

pub async fn list_rules(ctx: &Ctx<'_>) -> Result<Vec<RuleLine>, ActionError> {
    let (mut tx, access, company) = begin(ctx).await?;
    let rows: Vec<(Uuid, String, bool, Uuid)> = sqlx::query_as(
        "SELECT id, name, enabled, created_by FROM automation_rule
         WHERE company_id=$1
           AND ($3='all' OR created_by=$2
                OR ($3='team' AND EXISTS (
                    SELECT 1 FROM active_team_member a JOIN active_team_member b USING (team_id)
                    WHERE a.person_id=$2 AND b.person_id=automation_rule.created_by)))
         ORDER BY created_at, id",
    )
    .bind(company)
    .bind(access.actor)
    .bind(scope_name(access.scope))
    .fetch_all(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(rows
        .into_iter()
        .map(|(id, name, enabled, runs_as)| RuleLine {
            id,
            name,
            enabled,
            runs_as,
        })
        .collect())
}

pub async fn run_history(ctx: &Ctx<'_>) -> Result<Vec<RunLine>, ActionError> {
    let (mut tx, access, company) = begin(ctx).await?;
    let rows: Vec<RunColumns> = sqlx::query_as(
        "SELECT r.id, r.rule_id, u.name, u.created_by,
                to_char(r.created_at AT TIME ZONE c.timezone, 'YYYY-MM-DD HH24:MI'),
                r.status, r.outcome, r.error_code
         FROM automation_run r
         JOIN automation_rule u ON u.id = r.rule_id AND u.company_id = r.company_id
         JOIN company c ON c.id = r.company_id
         WHERE r.company_id=$1
           AND ($4='all' OR u.created_by=$3
                OR ($4='team' AND EXISTS (
                    SELECT 1 FROM active_team_member a JOIN active_team_member b USING (team_id)
                    WHERE a.person_id=$3 AND b.person_id=u.created_by)))
         ORDER BY r.created_at DESC, r.id DESC
         LIMIT $2",
    )
    .bind(company)
    .bind(HISTORY_LIMIT)
    .bind(access.actor)
    .bind(scope_name(access.scope))
    .fetch_all(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(rows
        .into_iter()
        .map(
            |(id, rule_id, rule_name, _, when, status, outcome, error)| {
                let steps = outcome
                    .as_array()
                    .map(|a| {
                        a.iter()
                            .map(|s| StepLine {
                                action_label: action_label(
                                    s["action"].as_str().unwrap_or_default(),
                                ),
                                outcome_label: outcome_label(
                                    s["outcome"].as_str().unwrap_or("failed"),
                                ),
                            })
                            .collect()
                    })
                    .unwrap_or_default();
                RunLine {
                    id,
                    rule_id,
                    rule_name,
                    when,
                    status_label: status_label(&status),
                    steps,
                    error_label: error.as_deref().map(outcome_label),
                }
            },
        )
        .collect())
}

pub async fn dead_letters(ctx: &Ctx<'_>) -> Result<Vec<DeadLetterLine>, ActionError> {
    let (mut tx, access, company) = begin(ctx).await?;
    let rows: Vec<(Uuid, Uuid, String, Uuid, String, String)> = sqlx::query_as(
        "SELECT d.id, d.rule_id, u.name, u.created_by,
                to_char(d.created_at AT TIME ZONE c.timezone, 'YYYY-MM-DD HH24:MI'),
                d.error_code
         FROM automation_dead_letter d
         JOIN automation_rule u ON u.id = d.rule_id AND u.company_id = d.company_id
         JOIN automation_run a ON a.id = d.run_id AND a.company_id = d.company_id AND a.rule_id = d.rule_id
         JOIN company c ON c.id = d.company_id
         WHERE d.company_id=$1 AND d.dismissed_at IS NULL
           AND ($4='all' OR u.created_by=$3
                OR ($4='team' AND EXISTS (
                    SELECT 1 FROM active_team_member a JOIN active_team_member b USING (team_id)
                    WHERE a.person_id=$3 AND b.person_id=u.created_by)))
         ORDER BY d.created_at DESC, d.id DESC
         LIMIT $2",
    )
    .bind(company)
    .bind(HISTORY_LIMIT)
    .bind(access.actor)
    .bind(scope_name(access.scope))
    .fetch_all(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(rows
        .into_iter()
        .map(|(id, rule_id, rule_name, _, when, code)| DeadLetterLine {
            id,
            rule_id,
            rule_name,
            when,
            error_label: outcome_label(&code),
        })
        .collect())
}

/// For the screen and the tests: rules and dead letters need no session.
pub async fn open_dead_letter_count(pool: &PgPool, company: Uuid) -> Result<i64, ActionError> {
    Ok(sqlx::query_scalar(
        "SELECT count(*) FROM automation_dead_letter d
         JOIN automation_rule u ON u.id = d.rule_id AND u.company_id = d.company_id
         JOIN automation_run a ON a.id = d.run_id AND a.company_id = d.company_id AND a.rule_id = d.rule_id
         WHERE d.company_id=$1 AND d.dismissed_at IS NULL",
    )
    .bind(company)
    .fetch_one(pool)
    .await?)
}

/// One rule as the editor shows it: its selections and whether it is on. Only a rule whose
/// owner the reader's scope covers can be opened.
pub async fn rule_draft(
    ctx: &Ctx<'_>,
    id: Uuid,
) -> Result<(crate::model::Draft, bool), ActionError> {
    let (mut tx, access, company) = begin(ctx).await?;
    let row: Option<RuleRow> = sqlx::query_as(
        "SELECT created_by, enabled, trigger_event, trigger_schedule, name, conditions, steps
         FROM automation_rule WHERE id=$1 AND company_id=$2",
    )
    .bind(id)
    .bind(company)
    .fetch_optional(&mut *tx)
    .await?;
    let (owner, enabled, event, schedule, name, conditions, steps) =
        row.ok_or(ActionError::NotFound)?;
    if !sees(&access, owner, &mut tx).await? {
        return Err(ActionError::NotFound);
    }
    let rule = crate::actions::engine::decode(id, owner, event, schedule, name, conditions, steps);
    Ok((rule.draft?, enabled))
}

type RuleRow = (
    Uuid,
    bool,
    Option<String>,
    Option<String>,
    String,
    Value,
    Value,
);
