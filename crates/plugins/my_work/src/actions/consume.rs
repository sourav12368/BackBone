//! Server-only My Work task-projection event consumer action (ADR 0031, ADR 0032).
//!
//! Runs under [`AuthorityKind::EventConsumer`], binding a verified active
//! delivery lease, stored company, stored task subject, and declared source
//! kind (`task.created`, `task.updated`, `task.moved`) to one server-derived
//! [`CurrentTaskState`]. Persists projection changes, `task.reconciled` events,
//! reference-only audits, and idempotent `event_receipt` rows in a single
//! transaction, handling stale and duplicate deliveries without losing newer
//! revisions.

use super::reconcile::{
    ReconcileOutcome, current_projection_revision, load_projection_state_for_update, map_rejection,
    try_apply_projection_update, validate_assignee_in_company,
};
use crate::projection::{
    CurrentTaskState, ProjectionState, RejectionReason, TaskInvalidation, TaskSnapshot,
    decide_invalidation, decide_reconciliation,
};
use backbone_core::actions::{
    Access, Action, ActionError, ActionEvent, AuthorityKind, Event, EventPayload, Scope,
    TaskEventPayload, Tx, Validate,
    deliveries::{ConsumerLease, ReceiptState, claim_receipt_in_tx, save_receipt_in_tx},
};
use serde::{Deserialize, Deserializer, Serialize, de::Error as _};
use uuid::Uuid;

/// Trusted server-only input carrying one server-derived [`CurrentTaskState`]
/// resolved for an active My Work delivery lease.
///
/// Implements [`Deserialize`] only by failing closed so `core::actions::run_consumer`
/// can execute it without exposing arbitrary external snapshots to HTTP, API,
/// automation, or agent deserialization.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ConsumeTaskInput {
    current: CurrentTaskState,
}

impl ConsumeTaskInput {
    /// Wraps one server-derived [`CurrentTaskState`] for [`ConsumeTask`].
    pub fn from_current(current: CurrentTaskState) -> Self {
        Self { current }
    }

    /// Wraps one server-derived [`TaskSnapshot`] for an existing task.
    pub fn from_snapshot(snapshot: TaskSnapshot) -> Self {
        Self::from_current(CurrentTaskState::Present(snapshot))
    }

    /// Marks the leased task as deleted/absent in Projects.
    pub fn deleted() -> Self {
        Self::from_current(CurrentTaskState::Deleted)
    }

    /// Returns the wrapped [`CurrentTaskState`].
    pub fn current(&self) -> CurrentTaskState {
        self.current
    }
}

impl From<CurrentTaskState> for ConsumeTaskInput {
    fn from(current: CurrentTaskState) -> Self {
        Self::from_current(current)
    }
}

impl From<TaskSnapshot> for ConsumeTaskInput {
    fn from(snapshot: TaskSnapshot) -> Self {
        Self::from_snapshot(snapshot)
    }
}

impl<'de> Deserialize<'de> for ConsumeTaskInput {
    fn deserialize<D>(_deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        Err(D::Error::custom(
            "my_work.task_consume accepts only server-derived CurrentTaskState inputs",
        ))
    }
}

impl Validate for ConsumeTaskInput {
    fn validate(&self) -> Result<(), ActionError> {
        match self.current {
            CurrentTaskState::Present(snap) => {
                if snap.company_id.is_nil() || snap.task_id.is_nil() || snap.revision < 1 {
                    return Err(ActionError::Invalid);
                }
                if !snap.completed && snap.assignee_id.is_nil() {
                    return Err(ActionError::Invalid);
                }
                Ok(())
            }
            CurrentTaskState::Deleted => Ok(()),
        }
    }
}

/// Reference-only state transition recorded by [`ConsumeTask`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "outcome", rename_all = "snake_case")]
pub enum ConsumeEffect {
    Upserted {
        task_id: Uuid,
        revision: i64,
    },
    Removed {
        task_id: Uuid,
        revision: i64,
    },
    Stale {
        task_id: Uuid,
        current_revision: i64,
    },
}

impl From<ReconcileOutcome> for ConsumeEffect {
    fn from(outcome: ReconcileOutcome) -> Self {
        match outcome {
            ReconcileOutcome::Upserted { task_id, revision } => {
                Self::Upserted { task_id, revision }
            }
            ReconcileOutcome::Removed { task_id, revision } => Self::Removed { task_id, revision },
        }
    }
}

/// Reference-only result of consuming one leased task event delivery.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConsumeTaskOutcome {
    #[serde(flatten)]
    pub effect: ConsumeEffect,
    pub duplicate: bool,
}

impl ConsumeTaskOutcome {
    fn to_json_value(self) -> Result<sqlx::types::JsonValue, ActionError> {
        let raw = match self.effect {
            ConsumeEffect::Upserted { task_id, revision } => format!(
                r#"{{"outcome":"upserted","task_id":"{task_id}","revision":{revision},"duplicate":{}}}"#,
                self.duplicate
            ),
            ConsumeEffect::Removed { task_id, revision } => format!(
                r#"{{"outcome":"removed","task_id":"{task_id}","revision":{revision},"duplicate":{}}}"#,
                self.duplicate
            ),
            ConsumeEffect::Stale {
                task_id,
                current_revision,
            } => format!(
                r#"{{"outcome":"stale","task_id":"{task_id}","current_revision":{current_revision},"duplicate":{}}}"#,
                self.duplicate
            ),
        };
        raw.parse().map_err(|_| ActionError::Storage)
    }
}

/// Returns whether `kind` is an allowed Projects source event for My Work projection updates.
pub fn is_supported_source_kind(kind: &str) -> bool {
    matches!(kind, "task.created" | "task.updated" | "task.moved")
}

struct VerifiedLeasedTaskEvent {
    company_id: Uuid,
    delivery_id: Uuid,
    event_id: Uuid,
    subscriber: String,
    task_id: Uuid,
    payload: EventPayload,
}

async fn verify_my_work_enabled(tx: &mut Tx<'_>) -> Result<(), ActionError> {
    let enabled = sqlx::query_scalar!(
        "SELECT enabled FROM plugin_state WHERE plugin = $1",
        crate::ID
    )
    .fetch_optional(&mut **tx)
    .await?
    .unwrap_or(false);
    if !enabled {
        return Err(ActionError::PluginDisabled);
    }
    Ok(())
}

async fn load_verified_leased_event(
    lease: &ConsumerLease,
    input: &ConsumeTaskInput,
    tx: &mut Tx<'_>,
) -> Result<VerifiedLeasedTaskEvent, ActionError> {
    lease.company_id().validate()?;
    lease.delivery_id().validate()?;
    lease.event_id().validate()?;
    lease.lease_token().validate()?;
    if lease.subscriber() != crate::ID || lease.plugin() != crate::ID {
        return Err(ActionError::Denied);
    }

    verify_my_work_enabled(tx).await?;

    let row = sqlx::query!(
        r#"
        SELECT d.company_id, d.event_id, d.subscriber, d.plugin, d.status, d.lease_token,
               (d.lease_expires_at IS NOT NULL AND d.lease_expires_at > clock_timestamp()) AS active_lease,
               e.company_id AS event_company_id,
               e.kind,
               e.subject,
               event_delivery_payload(d.id, $2) AS payload
        FROM event_delivery d
        JOIN event e ON e.id = d.event_id
        WHERE d.id = $1
        FOR UPDATE OF d
        "#,
        lease.delivery_id(),
        lease.lease_token()
    )
    .fetch_optional(&mut **tx)
    .await?
    .ok_or(ActionError::NotFound)?;

    if row.company_id != lease.company_id()
        || row.event_company_id != Some(row.company_id)
        || row.event_id != lease.event_id()
        || row.subscriber != lease.subscriber()
        || row.plugin != lease.plugin()
        || row.subscriber != crate::ID
        || row.plugin != crate::ID
    {
        return Err(ActionError::Denied);
    }
    if row.status != "pending"
        || row.lease_token != Some(lease.lease_token())
        || row.active_lease != Some(true)
    {
        return Err(ActionError::Conflict);
    }
    let raw_payload = row.payload.ok_or(ActionError::Conflict)?;
    if !is_supported_source_kind(&row.kind) {
        return Err(ActionError::Denied);
    }
    if row.subject.is_nil() {
        return Err(ActionError::Invalid);
    }

    let payload =
        EventPayload::decode_for_company(&row.kind, row.subject, row.company_id, &raw_payload)?;

    if let CurrentTaskState::Present(snap) = input.current {
        if snap.company_id != row.company_id {
            return Err(ActionError::Denied);
        }
        if snap.task_id != row.subject {
            return Err(ActionError::Invalid);
        }
    }

    Ok(VerifiedLeasedTaskEvent {
        company_id: row.company_id,
        delivery_id: lease.delivery_id(),
        event_id: row.event_id,
        subscriber: row.subscriber,
        task_id: row.subject,
        payload,
    })
}

async fn authorize_leased_task_consume(
    lease: &ConsumerLease,
    input: &ConsumeTaskInput,
    tx: &mut Tx<'_>,
) -> Result<Scope, ActionError> {
    let _ = load_verified_leased_event(lease, input, tx).await?;
    Ok(Scope::Own)
}

async fn save_consume_receipt(
    tx: &mut Tx<'_>,
    actor: Uuid,
    verified: &VerifiedLeasedTaskEvent,
    outcome: ConsumeTaskOutcome,
) -> Result<(), ActionError> {
    let result_json = outcome.to_json_value()?;
    save_receipt_in_tx(
        tx,
        actor,
        verified.company_id,
        verified.event_id,
        &verified.subscriber,
        Some(verified.delivery_id),
        ConsumeTask::NAME,
        verified.task_id,
        &result_json,
    )
    .await?;
    Ok(())
}

async fn execute_leased_task_consume(
    actor: Uuid,
    lease: &ConsumerLease,
    input: ConsumeTaskInput,
    tx: &mut Tx<'_>,
) -> Result<(ConsumeTaskOutcome, Vec<ActionEvent>), ActionError> {
    actor.validate()?;
    input.validate()?;
    let verified = load_verified_leased_event(lease, &input, tx).await?;

    if let ReceiptState::Duplicate(prior) = claim_receipt_in_tx(
        tx,
        verified.company_id,
        verified.event_id,
        &verified.subscriber,
    )
    .await?
    {
        if prior.action != ConsumeTask::NAME {
            return Err(ActionError::Conflict);
        }
        let prior_outcome =
            ConsumeTaskOutcome::deserialize(prior.result).map_err(|_| ActionError::Storage)?;
        return Ok((
            ConsumeTaskOutcome {
                effect: prior_outcome.effect,
                duplicate: true,
            },
            Vec::new(),
        ));
    }

    if let CurrentTaskState::Present(snap) = input.current {
        validate_assignee_in_company(verified.company_id, snap, tx).await?;
        if let EventPayload::Task(TaskEventPayload::V1(v1)) = verified.payload
            && snap.revision < v1.revision()
        {
            return Err(ActionError::Conflict);
        }
    }

    let existing =
        load_projection_state_for_update(verified.company_id, verified.task_id, tx).await?;
    let decision = match verified.payload {
        EventPayload::Task(TaskEventPayload::V1(v1)) => decide_invalidation(
            verified.company_id,
            TaskInvalidation::from_reference(verified.task_id, v1),
            input.current,
            existing.as_ref(),
        ),
        EventPayload::Empty => decide_reconciliation(
            verified.company_id,
            verified.task_id,
            input.current,
            existing.as_ref(),
        ),
    };

    match decision {
        Ok(update) => {
            if let Some(applied) =
                try_apply_projection_update(actor, verified.company_id, update, tx).await?
            {
                let outcome = ConsumeTaskOutcome {
                    effect: ConsumeEffect::from(applied),
                    duplicate: false,
                };
                save_consume_receipt(tx, actor, &verified, outcome).await?;
                let event = ActionEvent::task_v1(
                    "task.reconciled",
                    verified.task_id,
                    verified.company_id,
                    applied.revision(),
                )?;
                return Ok((outcome, vec![event]));
            }

            let current_revision =
                current_projection_revision(verified.company_id, verified.task_id, tx)
                    .await?
                    .ok_or(ActionError::Conflict)?;
            if current_revision < update.revision() {
                return Err(ActionError::Conflict);
            }
            let outcome = ConsumeTaskOutcome {
                effect: ConsumeEffect::Stale {
                    task_id: verified.task_id,
                    current_revision,
                },
                duplicate: false,
            };
            save_consume_receipt(tx, actor, &verified, outcome).await?;
            Ok((outcome, Vec::new()))
        }
        Err(RejectionReason::StaleRevision | RejectionReason::DuplicateRevision) => {
            let current_revision = existing
                .as_ref()
                .map(ProjectionState::revision)
                .ok_or(ActionError::Conflict)?;
            let outcome = ConsumeTaskOutcome {
                effect: ConsumeEffect::Stale {
                    task_id: verified.task_id,
                    current_revision,
                },
                duplicate: false,
            };
            save_consume_receipt(tx, actor, &verified, outcome).await?;
            Ok((outcome, Vec::new()))
        }
        Err(other) => Err(map_rejection(other)),
    }
}

/// Applies one leased Projects task change event to `my_work_task_projection`
/// and records its durable `event_receipt` in the same transaction.
pub struct ConsumeTask;

impl Action for ConsumeTask {
    const NAME: &'static str = "my_work.task_consume";
    const CAPABILITY: &'static str = "system";
    const AUTHORITY: AuthorityKind = AuthorityKind::EventConsumer;
    const CHANGES_ACCESS: bool = false;
    type Input = ConsumeTaskInput;
    type Output = ConsumeTaskOutcome;

    fn audit_subject(access: &Access, input: &Self::Input) -> Option<Uuid> {
        match input.current {
            CurrentTaskState::Present(snap) => Some(snap.task_id),
            CurrentTaskState::Deleted => access.consumer().map(ConsumerLease::event_id),
        }
    }

    async fn authorize(
        access: &Access,
        input: &ConsumeTaskInput,
        tx: &mut Tx<'_>,
    ) -> Result<Scope, ActionError> {
        let lease = access.consumer().ok_or(ActionError::Denied)?;
        authorize_leased_task_consume(lease, input, tx).await
    }

    async fn execute(
        _: &Access,
        _: ConsumeTaskInput,
        _: &mut Tx<'_>,
    ) -> Result<(ConsumeTaskOutcome, Vec<Event>), ActionError> {
        unreachable!("my_work.task_consume uses execute_events")
    }

    async fn execute_events(
        access: &Access,
        input: ConsumeTaskInput,
        tx: &mut Tx<'_>,
    ) -> Result<(ConsumeTaskOutcome, Vec<ActionEvent>), ActionError> {
        let lease = access.consumer().ok_or(ActionError::Denied)?;
        execute_leased_task_consume(access.actor, lease, input, tx).await
    }
}

#[cfg(test)]
mod tests;
