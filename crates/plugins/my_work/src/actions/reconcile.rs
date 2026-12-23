//! Server-only My Work task-projection reconciliation action (ADR 0031).
//!
//! Applies one trusted server-derived [`TaskSnapshot`] to
//! `my_work_task_projection` through `backbone_core::actions::run` under live
//! `all`-scope `my_work.view` and `projects.view` authority. Deserialization is
//! intentionally rejected so arbitrary snapshots cannot enter from HTTP, API,
//! automation, or agent inputs.

use crate::{
    occurrences::LocalDate,
    projection::{
        CurrentTaskState, ProjectedTask, ProjectionState, ProjectionUpdate, RejectionReason,
        RemovedTask, TaskSnapshot, decide_reconciliation,
    },
};
use backbone_core::actions::{
    Access, Action, ActionError, ActionEvent, AuthorityKind, Event, Scope, Tx, Validate,
};
use serde::{Deserialize, Deserializer, Serialize, de::Error as _};
use uuid::Uuid;

/// Trusted server-only input carrying one current [`TaskSnapshot`] from the
/// app reconciliation query.
///
/// Implements [`Deserialize`] only by failing closed so `core::actions::run`
/// can execute it without exposing arbitrary snapshots to HTTP, API,
/// automation, or agent deserialization.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ReconcileInput {
    snapshot: TaskSnapshot,
}

impl ReconcileInput {
    /// Wraps one server-derived [`TaskSnapshot`] for [`ReconcileTask`].
    pub fn from_snapshot(snapshot: TaskSnapshot) -> Self {
        Self { snapshot }
    }

    /// Returns the wrapped [`TaskSnapshot`].
    pub fn snapshot(&self) -> TaskSnapshot {
        self.snapshot
    }
}

impl From<TaskSnapshot> for ReconcileInput {
    fn from(snapshot: TaskSnapshot) -> Self {
        Self::from_snapshot(snapshot)
    }
}

impl<'de> Deserialize<'de> for ReconcileInput {
    fn deserialize<D>(_deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        Err(D::Error::custom(
            "my_work.task_reconcile accepts only server-derived TaskSnapshot inputs",
        ))
    }
}

impl Validate for ReconcileInput {
    fn validate(&self) -> Result<(), ActionError> {
        let snap = self.snapshot;
        if snap.company_id.is_nil() || snap.task_id.is_nil() || snap.revision < 1 {
            return Err(ActionError::Invalid);
        }
        if !snap.completed && snap.assignee_id.is_nil() {
            return Err(ActionError::Invalid);
        }
        Ok(())
    }
}

/// Reference-only result of applying one reconciliation snapshot.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(tag = "outcome", rename_all = "snake_case")]
pub enum ReconcileOutcome {
    Upserted { task_id: Uuid, revision: i64 },
    Removed { task_id: Uuid, revision: i64 },
}

pub(super) fn map_rejection(reason: RejectionReason) -> ActionError {
    match reason {
        RejectionReason::StaleRevision | RejectionReason::DuplicateRevision => {
            ActionError::Conflict
        }
        RejectionReason::CompanyMismatch => ActionError::Denied,
        RejectionReason::InvalidRevision
        | RejectionReason::TaskMismatch
        | RejectionReason::InvalidAssignee => ActionError::Invalid,
    }
}

pub(super) async fn validate_assignee_in_company(
    company_id: Uuid,
    snap: TaskSnapshot,
    tx: &mut Tx<'_>,
) -> Result<(), ActionError> {
    if !snap.completed {
        let active = sqlx::query_scalar!(
            r#"SELECT EXISTS(
                   SELECT 1 FROM person
                   WHERE id = $1
                     AND company_id = $2
                     AND status = 'active'
                     AND anonymized_at IS NULL
               ) AS "e!""#,
            snap.assignee_id,
            company_id
        )
        .fetch_one(&mut **tx)
        .await?;
        if !active {
            return Err(ActionError::NotFound);
        }
    } else if !snap.assignee_id.is_nil() {
        let in_company = sqlx::query_scalar!(
            r#"SELECT EXISTS(
                   SELECT 1 FROM person
                   WHERE id = $1 AND company_id = $2
               ) AS "e!""#,
            snap.assignee_id,
            company_id
        )
        .fetch_one(&mut **tx)
        .await?;
        if !in_company {
            return Err(ActionError::NotFound);
        }
    }
    Ok(())
}

pub(super) async fn load_projection_state_for_update(
    company_id: Uuid,
    task_id: Uuid,
    tx: &mut Tx<'_>,
) -> Result<Option<ProjectionState>, ActionError> {
    let row = sqlx::query!(
        r#"SELECT company_id, task_id, revision, assignee_id,
                  due_on::text AS due_on, removed_at IS NOT NULL AS "is_removed!"
           FROM my_work_task_projection
           WHERE company_id = $1 AND task_id = $2
           FOR UPDATE"#,
        company_id,
        task_id
    )
    .fetch_optional(&mut **tx)
    .await?;

    match row {
        None => Ok(None),
        Some(r) => {
            if r.is_removed {
                Ok(Some(ProjectionState::Removed(RemovedTask {
                    company_id: r.company_id,
                    task_id: r.task_id,
                    revision: r.revision,
                })))
            } else {
                let assignee_id = r.assignee_id.ok_or(ActionError::Storage)?;
                let due_on = r
                    .due_on
                    .as_deref()
                    .map(LocalDate::parse)
                    .transpose()
                    .map_err(|_| ActionError::Storage)?;
                Ok(Some(ProjectionState::Active(ProjectedTask {
                    company_id: r.company_id,
                    task_id: r.task_id,
                    assignee_id,
                    due_on,
                    revision: r.revision,
                })))
            }
        }
    }
}

pub(super) async fn current_projection_revision(
    company_id: Uuid,
    task_id: Uuid,
    tx: &mut Tx<'_>,
) -> Result<Option<i64>, ActionError> {
    Ok(sqlx::query_scalar!(
        "SELECT revision FROM my_work_task_projection WHERE company_id = $1 AND task_id = $2",
        company_id,
        task_id
    )
    .fetch_optional(&mut **tx)
    .await?)
}

pub(super) async fn try_apply_projection_update(
    actor: Uuid,
    company_id: Uuid,
    update: ProjectionUpdate,
    tx: &mut Tx<'_>,
) -> Result<Option<ReconcileOutcome>, ActionError> {
    let (task_id, assignee_id, due_on, is_removed, revision, outcome) = match update {
        ProjectionUpdate::Upsert(projected) => (
            projected.task_id,
            Some(projected.assignee_id),
            projected.due_on.map(|d| d.to_string()),
            false,
            projected.revision,
            ReconcileOutcome::Upserted {
                task_id: projected.task_id,
                revision: projected.revision,
            },
        ),
        ProjectionUpdate::Remove(removed) => (
            removed.task_id,
            None,
            None,
            true,
            removed.revision,
            ReconcileOutcome::Removed {
                task_id: removed.task_id,
                revision: removed.revision,
            },
        ),
    };

    // `SELECT ... FOR UPDATE` finds nothing when no row exists yet; the
    // conditional upsert serializes concurrent first writes so a slower
    // duplicate or stale revision never overwrites a newer winner.
    let applied = sqlx::query_scalar!(
        "INSERT INTO my_work_task_projection
         (id, created_by, company_id, task_id, revision, assignee_id, due_on, removed_at)
         VALUES ($1, $2, $3, $4, $5, $6, $7::text::date, CASE WHEN $8 THEN now() ELSE NULL END)
         ON CONFLICT (company_id, task_id) DO UPDATE
         SET revision = EXCLUDED.revision,
             assignee_id = EXCLUDED.assignee_id,
             due_on = EXCLUDED.due_on,
             removed_at = EXCLUDED.removed_at,
             updated_at = now()
         WHERE my_work_task_projection.revision < EXCLUDED.revision
         RETURNING revision",
        Uuid::now_v7(),
        actor,
        company_id,
        task_id,
        revision,
        assignee_id,
        due_on,
        is_removed
    )
    .fetch_optional(&mut **tx)
    .await?;

    Ok(applied.map(|_| outcome))
}

impl ReconcileOutcome {
    pub(super) fn revision(self) -> i64 {
        match self {
            Self::Upserted { revision, .. } | Self::Removed { revision, .. } => revision,
        }
    }
}

/// Applies one trusted server-derived [`TaskSnapshot`] to
/// `my_work_task_projection` atomically via `decide_reconciliation`.
pub struct ReconcileTask;

impl Action for ReconcileTask {
    const NAME: &'static str = "my_work.task_reconcile";
    const CAPABILITY: &'static str = "my_work.view";
    const AUTHORITY: AuthorityKind = AuthorityKind::Session;
    const CHANGES_ACCESS: bool = false;
    type Input = ReconcileInput;
    type Output = ReconcileOutcome;

    fn audit_subject(_access: &Access, input: &Self::Input) -> Option<Uuid> {
        Some(input.snapshot.task_id)
    }

    async fn authorize(
        access: &Access,
        input: &ReconcileInput,
        tx: &mut Tx<'_>,
    ) -> Result<Scope, ActionError> {
        if access.scope != Scope::All {
            return Err(ActionError::Denied);
        }
        let company_id = access.verify_projects_view_all(tx).await?;
        let snap = input.snapshot;
        if snap.company_id != company_id {
            return Err(ActionError::Denied);
        }
        validate_assignee_in_company(company_id, snap, tx).await?;
        Ok(Scope::All)
    }

    async fn execute(
        _: &Access,
        _: ReconcileInput,
        _: &mut Tx<'_>,
    ) -> Result<(ReconcileOutcome, Vec<Event>), ActionError> {
        unreachable!("my_work.task_reconcile uses execute_events")
    }

    async fn execute_events(
        access: &Access,
        input: ReconcileInput,
        tx: &mut Tx<'_>,
    ) -> Result<(ReconcileOutcome, Vec<ActionEvent>), ActionError> {
        let company_id = access.verify_projects_view_all(tx).await?;
        let snap = input.snapshot;
        if snap.company_id != company_id {
            return Err(ActionError::Denied);
        }

        let existing = load_projection_state_for_update(company_id, snap.task_id, tx).await?;

        let update = decide_reconciliation(
            company_id,
            snap.task_id,
            CurrentTaskState::Present(snap),
            existing.as_ref(),
        )
        .map_err(map_rejection)?;

        let outcome = try_apply_projection_update(access.actor, company_id, update, tx)
            .await?
            .ok_or(ActionError::Conflict)?;

        let event = ActionEvent::task_v1(
            "task.reconciled",
            snap.task_id,
            company_id,
            outcome.revision(),
        )?;
        Ok((outcome, vec![event]))
    }
}

#[cfg(test)]
mod tests;
