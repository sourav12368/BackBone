//! Save, switch, test and clear rules. All run under a person's session.
use super::listened_kinds;
use crate::model::{Draft, Interval, Trigger};
use backbone_core::actions::{
    Access, Action, ActionError, AuthorityKind, Event, Scope, Tx, Validate,
};
use serde::{Deserialize, Serialize};
use serde_json::to_value;
use uuid::Uuid;

/// The trigger is a kind this plugin listens to, or an interval.
fn check_trigger(trigger: &Trigger) -> Result<(), ActionError> {
    match trigger {
        Trigger::Event(kind) if listened_kinds().iter().any(|k| k == kind) => Ok(()),
        Trigger::Event(_) => Err(ActionError::Invalid),
        Trigger::Schedule(_) => Ok(()),
    }
}

/// Every step must be one the person saving may do right now (decision 0042). The same check
/// runs again, as the creator, each time the rule runs.
async fn check_steps_allowed(
    access: &Access,
    draft: &Draft,
    tx: &mut Tx<'_>,
) -> Result<(), ActionError> {
    for step in &draft.steps {
        access.scope_for(step.entry().capability, tx).await?;
    }
    // A condition on the lead is read as this person too.
    if draft.needs_lead() {
        access.scope_for("leads.view", tx).await?;
    }
    if draft.needs_invoice() {
        access.scope_for("finance.view", tx).await?;
    }
    Ok(())
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SaveInput {
    /// Absent to make a new rule.
    pub id: Option<Uuid>,
    pub draft: Draft,
    #[serde(default)]
    pub enabled: bool,
}

impl Validate for SaveInput {
    fn validate(&self) -> Result<(), ActionError> {
        check_trigger(&self.draft.trigger)?;
        self.draft.validate()
    }
}

/// Create or change a rule. Whoever saves a rule is the person it runs as from then on.
pub struct SaveRule;

impl Action for SaveRule {
    const NAME: &'static str = "automation.rule_save";
    const CAPABILITY: &'static str = "automation.edit";
    const AUTHORITY: AuthorityKind = AuthorityKind::Session;
    const CHANGES_ACCESS: bool = false;
    type Input = SaveInput;
    type Output = Uuid;

    async fn authorize(
        access: &Access,
        _: &SaveInput,
        _: &mut Tx<'_>,
    ) -> Result<Scope, ActionError> {
        Ok(access.scope)
    }

    async fn execute(
        access: &Access,
        input: SaveInput,
        tx: &mut Tx<'_>,
    ) -> Result<(Uuid, Vec<Event>), ActionError> {
        let company = access.company_id(tx).await?;
        check_steps_allowed(access, &input.draft, tx).await?;
        let (event, schedule) = match &input.draft.trigger {
            Trigger::Event(kind) => (Some(kind.clone()), None),
            Trigger::Schedule(interval) => (None, Some(interval.as_str())),
        };
        let conditions = to_value(&input.draft.conditions).map_err(|_| ActionError::Invalid)?;
        let steps = to_value(&input.draft.steps).map_err(|_| ActionError::Invalid)?;
        let id = match input.id {
            None => {
                let id = Uuid::now_v7();
                sqlx::query(
                    "INSERT INTO automation_rule
                       (id, created_by, company_id, name, enabled, trigger_event,
                        trigger_schedule, conditions, steps)
                     VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9)",
                )
                .bind(id)
                .bind(access.actor)
                .bind(company)
                .bind(input.draft.name.trim())
                .bind(input.enabled)
                .bind(event)
                .bind(schedule)
                .bind(conditions)
                .bind(steps)
                .execute(&mut **tx)
                .await?;
                id
            }
            Some(id) => {
                let owner = rule_owner(id, company, true, tx).await?;
                if !access.covers(owner, tx).await? {
                    return Err(ActionError::Denied);
                }
                sqlx::query(
                    "UPDATE automation_rule SET created_by=$2, name=$3, enabled=$4,
                       trigger_event=$5, trigger_schedule=$6, conditions=$7, steps=$8,
                       revision=revision+1, updated_at=now() WHERE id=$1",
                )
                .bind(id)
                .bind(access.actor)
                .bind(input.draft.name.trim())
                .bind(input.enabled)
                .bind(event)
                .bind(schedule)
                .bind(conditions)
                .bind(steps)
                .execute(&mut **tx)
                .await?;
                id
            }
        };
        if input.enabled {
            crate::guard::check_no_loop(company, id, tx).await?;
        }
        Ok((
            id,
            vec![Event {
                kind: "rule.changed",
                subject: id,
            }],
        ))
    }

    fn audit_subject(_: &Access, input: &SaveInput) -> Option<Uuid> {
        input.id
    }
}

/// The person a rule runs as, if the rule is in the company. `lock` waits for other writers.
async fn rule_owner(
    rule: Uuid,
    company: Uuid,
    lock: bool,
    tx: &mut Tx<'_>,
) -> Result<Uuid, ActionError> {
    let sql = if lock {
        "SELECT created_by FROM automation_rule WHERE id=$1 AND company_id=$2 FOR UPDATE"
    } else {
        "SELECT created_by FROM automation_rule WHERE id=$1 AND company_id=$2"
    };
    sqlx::query_scalar(sql)
        .bind(rule)
        .bind(company)
        .fetch_optional(&mut **tx)
        .await?
        .ok_or(ActionError::NotFound)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SwitchInput {
    pub id: Uuid,
    pub enabled: bool,
}

impl Validate for SwitchInput {
    fn validate(&self) -> Result<(), ActionError> {
        if self.id.is_nil() {
            return Err(ActionError::Invalid);
        }
        Ok(())
    }
}

/// Turn a rule on or off. It keeps running as whoever last saved it.
pub struct SwitchRule;

impl Action for SwitchRule {
    const NAME: &'static str = "automation.rule_switch";
    const CAPABILITY: &'static str = "automation.edit";
    const AUTHORITY: AuthorityKind = AuthorityKind::Session;
    const CHANGES_ACCESS: bool = false;
    type Input = SwitchInput;
    type Output = ();

    async fn authorize(
        access: &Access,
        _: &SwitchInput,
        _: &mut Tx<'_>,
    ) -> Result<Scope, ActionError> {
        Ok(access.scope)
    }

    async fn execute(
        access: &Access,
        input: SwitchInput,
        tx: &mut Tx<'_>,
    ) -> Result<((), Vec<Event>), ActionError> {
        let company = access.company_id(tx).await?;
        let owner = rule_owner(input.id, company, true, tx).await?;
        if !access.covers(owner, tx).await? {
            return Err(ActionError::Denied);
        }
        sqlx::query("UPDATE automation_rule SET enabled=$2, updated_at=now() WHERE id=$1")
            .bind(input.id)
            .bind(input.enabled)
            .execute(&mut **tx)
            .await?;
        if input.enabled {
            crate::guard::check_no_loop(company, input.id, tx).await?;
        }
        Ok((
            (),
            vec![Event {
                kind: "rule.changed",
                subject: input.id,
            }],
        ))
    }

    fn audit_subject(_: &Access, input: &SwitchInput) -> Option<Uuid> {
        Some(input.id)
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DismissInput {
    pub id: Uuid,
}

impl Validate for DismissInput {
    fn validate(&self) -> Result<(), ActionError> {
        if self.id.is_nil() {
            return Err(ActionError::Invalid);
        }
        Ok(())
    }
}

/// Mark a dead letter as looked at. The failed run stays in the history.
pub struct DismissDeadLetter;

impl Action for DismissDeadLetter {
    const NAME: &'static str = "automation.dead_letter_dismiss";
    const CAPABILITY: &'static str = "automation.edit";
    const AUTHORITY: AuthorityKind = AuthorityKind::Session;
    const CHANGES_ACCESS: bool = false;
    type Input = DismissInput;
    type Output = ();

    async fn authorize(
        access: &Access,
        _: &DismissInput,
        _: &mut Tx<'_>,
    ) -> Result<Scope, ActionError> {
        Ok(access.scope)
    }

    async fn execute(
        access: &Access,
        input: DismissInput,
        tx: &mut Tx<'_>,
    ) -> Result<((), Vec<Event>), ActionError> {
        let company = access.company_id(tx).await?;
        let owner: Uuid = sqlx::query_scalar(
            "SELECT r.created_by FROM automation_dead_letter d
             JOIN automation_rule r ON r.id = d.rule_id AND r.company_id = d.company_id
             JOIN automation_run a ON a.id = d.run_id AND a.company_id = d.company_id AND a.rule_id = d.rule_id
             WHERE d.id=$1 AND d.company_id=$2 AND d.dismissed_at IS NULL FOR UPDATE OF d",
        )
        .bind(input.id)
        .bind(company)
        .fetch_optional(&mut **tx)
        .await?
        .ok_or(ActionError::NotFound)?;
        if !access.covers(owner, tx).await? {
            return Err(ActionError::Denied);
        }
        sqlx::query(
            "UPDATE automation_dead_letter SET dismissed_at=now(), dismissed_by=$2 WHERE id=$1",
        )
        .bind(input.id)
        .bind(access.actor)
        .execute(&mut **tx)
        .await?;
        Ok(((), Vec::new()))
    }

    fn audit_subject(_: &Access, input: &DismissInput) -> Option<Uuid> {
        Some(input.id)
    }
}

/// One line of a test: which step, and whether the person may do it.
#[derive(Debug, PartialEq, Eq, Serialize)]
pub struct Preview {
    pub step: usize,
    /// Label key for the step, never English text.
    pub label: &'static str,
    /// The person testing may do this now. If not, the rule would fail for them.
    pub allowed: bool,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TestInput {
    pub draft: Draft,
}

impl Validate for TestInput {
    fn validate(&self) -> Result<(), ActionError> {
        check_trigger(&self.draft.trigger)?;
        self.draft.validate()
    }
}

/// Show what a rule would do, in order, without doing it. It calls no step, so nothing is
/// written to any plugin and nothing is sent; only the audit entry of this test is recorded.
pub struct TestRule;

impl Action for TestRule {
    const NAME: &'static str = "automation.rule_test";
    const CAPABILITY: &'static str = "automation.edit";
    const AUTHORITY: AuthorityKind = AuthorityKind::Session;
    const CHANGES_ACCESS: bool = false;
    type Input = TestInput;
    type Output = Vec<Preview>;

    async fn authorize(
        access: &Access,
        _: &TestInput,
        _: &mut Tx<'_>,
    ) -> Result<Scope, ActionError> {
        Ok(access.scope)
    }

    async fn execute(
        access: &Access,
        input: TestInput,
        tx: &mut Tx<'_>,
    ) -> Result<(Vec<Preview>, Vec<Event>), ActionError> {
        let mut out = Vec::new();
        for (step, s) in input.draft.steps.iter().enumerate() {
            let entry = s.entry();
            out.push(Preview {
                step,
                label: entry.label,
                allowed: access.scope_for(entry.capability, tx).await.is_ok(),
            });
        }
        Ok((out, Vec::new()))
    }
}

/// Re-exported so callers need not name the interval module.
pub fn interval_label(interval: Interval) -> &'static str {
    match interval {
        Interval::Daily => "automation-interval-daily",
        Interval::Weekly => "automation-interval-weekly",
        Interval::Monthly => "automation-interval-monthly",
    }
}
