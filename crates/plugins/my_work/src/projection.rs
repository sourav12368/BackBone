//! Pure task-projection revision decisions for `my_work` (ADR 0031).
//!
//! Decides whether a live task invalidation or legacy reconciliation snapshot
//! updates, replaces, or removes a projected work item, retaining removal
//! revisions across completion and deletion so stale or out-of-order deliveries
//! cannot resurrect an old assignment. Carries reference fields only — never
//! titles or personal text.

use crate::occurrences::LocalDate;
use backbone_core::actions::TaskReferenceV1;
use std::cmp::Ordering;
use uuid::Uuid;

/// Versioned invalidation reference from a task event envelope and payload.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TaskInvalidation {
    pub company_id: Uuid,
    pub task_id: Uuid,
    pub revision: i64,
}

impl TaskInvalidation {
    /// Builds a live invalidation from the event subject and validated payload.
    pub fn from_reference(task_id: Uuid, reference: TaskReferenceV1) -> Self {
        Self {
            company_id: reference.company_id(),
            task_id,
            revision: reference.revision(),
        }
    }
}

/// Current company-bound task state resolved from Projects without titles.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TaskSnapshot {
    pub company_id: Uuid,
    pub task_id: Uuid,
    pub assignee_id: Uuid,
    pub due_on: Option<LocalDate>,
    pub completed: bool,
    pub revision: i64,
}

/// Result of querying Projects for the task's current company-bound state.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CurrentTaskState {
    Present(TaskSnapshot),
    Deleted,
}

/// Projected active task assignment stored for My Work views (never titles).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ProjectedTask {
    pub company_id: Uuid,
    pub task_id: Uuid,
    pub assignee_id: Uuid,
    pub due_on: Option<LocalDate>,
    pub revision: i64,
}

/// Retained tombstone revision after completion or deletion.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RemovedTask {
    pub company_id: Uuid,
    pub task_id: Uuid,
    pub revision: i64,
}

/// Existing projection state for one `(company_id, task_id)` entry.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProjectionState {
    Active(ProjectedTask),
    Removed(RemovedTask),
}

impl ProjectionState {
    pub fn company_id(&self) -> Uuid {
        match self {
            Self::Active(task) => task.company_id,
            Self::Removed(removed) => removed.company_id,
        }
    }

    pub fn task_id(&self) -> Uuid {
        match self {
            Self::Active(task) => task.task_id,
            Self::Removed(removed) => removed.task_id,
        }
    }

    pub fn revision(&self) -> i64 {
        match self {
            Self::Active(task) => task.revision,
            Self::Removed(removed) => removed.revision,
        }
    }

    pub fn active(&self) -> Option<&ProjectedTask> {
        match self {
            Self::Active(task) => Some(task),
            Self::Removed(_) => None,
        }
    }

    pub fn is_active(&self) -> bool {
        matches!(self, Self::Active(_))
    }

    pub fn is_removed(&self) -> bool {
        matches!(self, Self::Removed(_))
    }
}

/// Accepted state transition for the task projection.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProjectionUpdate {
    /// Insert or replace the task's active assignment at the accepted revision.
    Upsert(ProjectedTask),
    /// Remove any active assignment and retain the removal revision.
    Remove(RemovedTask),
}

impl ProjectionUpdate {
    pub fn into_state(self) -> ProjectionState {
        match self {
            Self::Upsert(task) => ProjectionState::Active(task),
            Self::Remove(removed) => ProjectionState::Removed(removed),
        }
    }

    pub fn revision(&self) -> i64 {
        match self {
            Self::Upsert(task) => task.revision,
            Self::Remove(removed) => removed.revision,
        }
    }
}

/// Reasons a projection update is refused without changing state.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RejectionReason {
    /// Revision is zero, negative, or missing (such as a legacy delete without a revision).
    InvalidRevision,
    /// Company ID is nil or disagrees across context, invalidation, task state, and projection.
    CompanyMismatch,
    /// Task ID is nil or disagrees across invalidation, task state, and projection.
    TaskMismatch,
    /// Open task state or active projection has a nil assignee.
    InvalidAssignee,
    /// Incoming invalidation or resolved snapshot is older than required.
    StaleRevision,
    /// Incoming revision equals the projection's already applied revision.
    DuplicateRevision,
}

/// Applies the pure revision decision for a live versioned task invalidation.
///
/// The invalidation event supplies `(company_id, task_id, revision)` and `current`
/// provides the current company-bound state queried from Projects.
pub fn decide_invalidation(
    expected_company_id: Uuid,
    invalidation: TaskInvalidation,
    current: CurrentTaskState,
    existing: Option<&ProjectionState>,
) -> Result<ProjectionUpdate, RejectionReason> {
    if invalidation.company_id.is_nil() || invalidation.company_id != expected_company_id {
        return Err(RejectionReason::CompanyMismatch);
    }
    if invalidation.task_id.is_nil() {
        return Err(RejectionReason::TaskMismatch);
    }
    decide_with_source(
        expected_company_id,
        invalidation.task_id,
        Some(invalidation.revision),
        current,
        existing,
    )
}

/// Applies the pure revision decision for legacy reconciliation without an event revision.
///
/// Used when backfilling legacy tasks via a paged company-bound query or handling
/// legacy empty-payload events once tasks carry positive revisions.
pub fn decide_reconciliation(
    expected_company_id: Uuid,
    expected_task_id: Uuid,
    current: CurrentTaskState,
    existing: Option<&ProjectionState>,
) -> Result<ProjectionUpdate, RejectionReason> {
    decide_with_source(
        expected_company_id,
        expected_task_id,
        None,
        current,
        existing,
    )
}

fn decide_with_source(
    expected_company_id: Uuid,
    expected_task_id: Uuid,
    event_revision: Option<i64>,
    current: CurrentTaskState,
    existing: Option<&ProjectionState>,
) -> Result<ProjectionUpdate, RejectionReason> {
    if expected_company_id.is_nil() {
        return Err(RejectionReason::CompanyMismatch);
    }
    if expected_task_id.is_nil() {
        return Err(RejectionReason::TaskMismatch);
    }

    // Verify existing projection identity and invariants before comparing revisions so
    // cross-company or cross-task mismatches are never masked by revision checks.
    if let Some(prev) = existing {
        if prev.company_id() != expected_company_id {
            return Err(RejectionReason::CompanyMismatch);
        }
        if prev.task_id() != expected_task_id {
            return Err(RejectionReason::TaskMismatch);
        }
        if prev.revision() < 1 {
            return Err(RejectionReason::InvalidRevision);
        }
        if let ProjectionState::Active(active) = prev
            && active.assignee_id.is_nil()
        {
            return Err(RejectionReason::InvalidAssignee);
        }
    }

    if let Some(rev) = event_revision
        && rev < 1
    {
        return Err(RejectionReason::InvalidRevision);
    }

    let snapshot = match current {
        CurrentTaskState::Present(snapshot) => {
            if snapshot.company_id.is_nil() || snapshot.company_id != expected_company_id {
                return Err(RejectionReason::CompanyMismatch);
            }
            if snapshot.task_id.is_nil() || snapshot.task_id != expected_task_id {
                return Err(RejectionReason::TaskMismatch);
            }
            if snapshot.revision < 1 {
                return Err(RejectionReason::InvalidRevision);
            }
            if !snapshot.completed && snapshot.assignee_id.is_nil() {
                return Err(RejectionReason::InvalidAssignee);
            }
            Some(snapshot)
        }
        CurrentTaskState::Deleted => None,
    };

    if let Some(prev) = existing
        && let Some(ev_rev) = event_revision
    {
        compare_revision(ev_rev, prev.revision())?;
    }

    let effective_revision = match (event_revision, snapshot) {
        (Some(ev_rev), Some(snap)) => {
            // A snapshot older than the invalidation cannot be trusted as current state.
            if snap.revision < ev_rev {
                return Err(RejectionReason::StaleRevision);
            }
            snap.revision
        }
        (Some(ev_rev), None) => ev_rev,
        (None, Some(snap)) => snap.revision,
        // Legacy reconciliation has no event revision, so a missing task has no revision.
        (None, None) => return Err(RejectionReason::InvalidRevision),
    };

    if let Some(prev) = existing {
        compare_revision(effective_revision, prev.revision())?;
    }

    Ok(match snapshot {
        Some(snap) if !snap.completed => ProjectionUpdate::Upsert(ProjectedTask {
            company_id: expected_company_id,
            task_id: expected_task_id,
            assignee_id: snap.assignee_id,
            due_on: snap.due_on,
            revision: effective_revision,
        }),
        Some(_) | None => ProjectionUpdate::Remove(RemovedTask {
            company_id: expected_company_id,
            task_id: expected_task_id,
            revision: effective_revision,
        }),
    })
}

fn compare_revision(incoming: i64, current: i64) -> Result<(), RejectionReason> {
    match incoming.cmp(&current) {
        Ordering::Greater => Ok(()),
        Ordering::Equal => Err(RejectionReason::DuplicateRevision),
        Ordering::Less => Err(RejectionReason::StaleRevision),
    }
}

#[cfg(test)]
mod tests;
