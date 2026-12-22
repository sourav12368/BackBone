//! Running rules: from an event the worker delivers, or from the schedule.
use super::engine::{Local, Summary, event_rules, run_rules, schedule_rule};
use backbone_core::actions::{
    Access, Action, ActionError, ActionEvent, AuthorityKind, Scope, Tx, Validate,
    deliveries::{
        ReceiptState, authorize_consumer_read_with_payload, claim_receipt_in_tx, save_receipt_in_tx,
    },
    run_worker,
};
use backbone_core::plugin;
use serde::{Deserialize, Deserializer, de::Error as _};
use sqlx::PgPool;
use uuid::Uuid;

/// Takes no input: the event is read from the stored delivery, never from the caller.
pub struct ConsumeInput;

impl<'de> Deserialize<'de> for ConsumeInput {
    fn deserialize<D: Deserializer<'de>>(_: D) -> Result<Self, D::Error> {
        Err(D::Error::custom(
            "automation.rules_run takes its event from the delivery lease only",
        ))
    }
}

impl Validate for ConsumeInput {
    fn validate(&self) -> Result<(), ActionError> {
        Ok(())
    }
}

/// Run the company's enabled rules for one delivered event, each once.
pub struct RunForEvent;

impl Action for RunForEvent {
    const NAME: &'static str = "automation.rules_run";
    const CAPABILITY: &'static str = "automation";
    const AUTHORITY: AuthorityKind = AuthorityKind::EventConsumer;
    const CHANGES_ACCESS: bool = false;
    type Input = ConsumeInput;
    type Output = Summary;

    async fn authorize(_: &Access, _: &ConsumeInput, _: &mut Tx<'_>) -> Result<Scope, ActionError> {
        Ok(Scope::Own)
    }

    async fn execute(
        _: &Access,
        _: ConsumeInput,
        _: &mut Tx<'_>,
    ) -> Result<(Summary, Vec<backbone_core::actions::Event>), ActionError> {
        // Events come back with payloads from the calls, so `execute_events` does the work.
        Err(ActionError::Invalid)
    }

    async fn execute_events(
        access: &Access,
        _: ConsumeInput,
        tx: &mut Tx<'_>,
    ) -> Result<(Summary, Vec<ActionEvent>), ActionError> {
        let lease = access.consumer().ok_or(ActionError::Denied)?.clone();
        let company = lease.company_id();
        let kind = leased_kind(&lease, tx).await?;
        let (event, _payload) = {
            let producer = producer_of(&kind)?;
            authorize_consumer_read_with_payload(&lease, producer, tx).await?
        };
        if let ReceiptState::Duplicate(_) =
            claim_receipt_in_tx(tx, company, event.event_id, lease.subscriber()).await?
        {
            return Ok((Summary::default(), Vec::new()));
        }
        let rules = event_rules(company, &event.kind, tx).await?;
        let local = Local::load(company, tx).await?;
        let key = event.event_id.to_string();
        let (summary, events) = run_rules(
            access,
            company,
            rules,
            &key,
            &local,
            Some(event.subject),
            tx,
        )
        .await?;
        save_receipt_in_tx(
            tx,
            access.actor,
            company,
            event.event_id,
            lease.subscriber(),
            Some(lease.delivery_id()),
            Self::NAME,
            event.subject,
            &serde_json::json!({
                "ran": summary.ran,
                "failed": summary.failed,
                "skipped": summary.skipped
            }),
        )
        .await?;
        Ok((summary, events))
    }
}

/// The plugin that publishes `kind`, which is the one core lets read its events.
fn producer_of(kind: &str) -> Result<&'static str, ActionError> {
    plugin::registry()
        .map_err(|_| ActionError::Storage)?
        .values()
        .find(|m| m.id != crate::ID && m.events.publishes.iter().any(|k| k == kind))
        .map(|m| m.id.as_str())
        .ok_or(ActionError::Denied)
}

async fn leased_kind(
    lease: &backbone_core::actions::deliveries::ConsumerLease,
    tx: &mut Tx<'_>,
) -> Result<String, ActionError> {
    sqlx::query_scalar("SELECT kind FROM event WHERE id=$1")
        .bind(lease.event_id())
        .fetch_optional(&mut **tx)
        .await?
        .ok_or(ActionError::NotFound)
}

#[derive(Deserialize)]
pub struct ScheduleInput {
    pub company: Uuid,
    pub rule: Uuid,
}

impl Validate for ScheduleInput {
    fn validate(&self) -> Result<(), ActionError> {
        if self.company.is_nil() || self.rule.is_nil() {
            return Err(ActionError::Invalid);
        }
        Ok(())
    }
}

/// Run one scheduled rule if its interval has not run yet. The worker calls this on a tick.
pub struct RunSchedule;

impl Action for RunSchedule {
    const NAME: &'static str = "automation.rule_run_scheduled";
    const CAPABILITY: &'static str = "automation";
    const AUTHORITY: AuthorityKind = AuthorityKind::EventWorker;
    const CHANGES_ACCESS: bool = false;
    type Input = ScheduleInput;
    type Output = Summary;

    async fn authorize(
        _: &Access,
        _: &ScheduleInput,
        _: &mut Tx<'_>,
    ) -> Result<Scope, ActionError> {
        Ok(Scope::Own)
    }

    async fn execute(
        _: &Access,
        _: ScheduleInput,
        _: &mut Tx<'_>,
    ) -> Result<(Summary, Vec<backbone_core::actions::Event>), ActionError> {
        Err(ActionError::Invalid)
    }

    async fn execute_events(
        access: &Access,
        input: ScheduleInput,
        tx: &mut Tx<'_>,
    ) -> Result<(Summary, Vec<ActionEvent>), ActionError> {
        let on: Option<bool> =
            sqlx::query_scalar("SELECT enabled FROM plugin_state WHERE plugin = $1")
                .bind(crate::ID)
                .fetch_optional(&mut **tx)
                .await?;
        if on != Some(true) {
            return Err(ActionError::PluginDisabled);
        }
        let Some(rule) = schedule_rule(input.company, input.rule, tx).await? else {
            return Ok((Summary::default(), Vec::new()));
        };
        let interval = match &rule.draft {
            Ok(draft) => match draft.trigger {
                crate::model::Trigger::Schedule(interval) => Some(interval),
                _ => None,
            },
            Err(_) => None,
        };
        let local = Local::load(input.company, tx).await?;
        // A rule that cannot be read still runs once, so it lands in the dead-letter list.
        let key = match interval {
            Some(interval) => format!("schedule:{}", local.period(interval)?),
            None => format!("schedule:{}", local.period(crate::model::Interval::Daily)?),
        };
        run_rules(access, input.company, vec![rule], &key, &local, None, tx).await
    }
}

/// Run every enabled scheduled rule that is due, for every company. A failed rule is recorded
/// by the run itself and never stops the others.
pub async fn run_due(pool: &PgPool) -> Result<Summary, ActionError> {
    let mut total = Summary::default();
    for company in backbone_core::actions::deliveries::list_companies(pool).await? {
        let ids: Vec<Uuid> = sqlx::query_scalar(
            "SELECT id FROM automation_rule
             WHERE company_id=$1 AND enabled AND trigger_schedule IS NOT NULL ORDER BY created_at, id",
        )
        .bind(company)
        .fetch_all(pool)
        .await?;
        for rule in ids {
            if let Ok(done) = run_worker::<RunSchedule>(pool, ScheduleInput { company, rule }).await
            {
                total.ran += done.ran;
                total.failed += done.failed;
                total.skipped += done.skipped;
            }
        }
    }
    Ok(total)
}
