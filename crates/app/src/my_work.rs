//! App-level composition for personal My Work tasks and reconciliation reads (ADR 0031).
//!
//! Intersects bounded `my_work` candidate pagination with live `projects`
//! visibility checks and maps bounded `projects` reconciliation pages to
//! `my_work` [`TaskSnapshot`] values without adding plugin-to-plugin
//! dependencies, direct SQL queries, database writes, or screen activation.

use backbone_core::actions::{ActionError, Ctx, Scope, Validate, authorize_read};
use backbone_plugin_my_work::{
    occurrences::LocalDate,
    projection::TaskSnapshot,
    queries::{
        DEFAULT_CANDIDATE_LIMIT, MAX_CANDIDATE_LIMIT, PersonalCandidateCursor,
        PersonalCandidateQuery, personal_candidates,
    },
};
use backbone_plugin_projects::{
    actions::board::Column,
    queries::{
        DEFAULT_TASK_REFERENCE_LIMIT, MAX_TASK_REFERENCE_LIMIT, MAX_VISIBLE_TASK_IDS,
        TaskReference, TaskReferenceQuery, VisibleTaskReferenceQuery, task_references,
        visible_task_references,
    },
};
use std::{collections::HashMap, fmt};
use uuid::Uuid;

/// Default number of personal task candidates inspected per page.
pub const DEFAULT_PERSONAL_TASK_LIMIT: usize = DEFAULT_CANDIDATE_LIMIT;

/// Maximum number of personal task candidates inspected per page.
pub const MAX_PERSONAL_TASK_LIMIT: usize = MAX_CANDIDATE_LIMIT;

/// Default number of task snapshots returned per reconciliation page.
pub const DEFAULT_RECONCILIATION_LIMIT: usize = DEFAULT_TASK_REFERENCE_LIMIT;

/// Maximum number of task snapshots allowed in a single reconciliation page.
pub const MAX_RECONCILIATION_LIMIT: usize = MAX_TASK_REFERENCE_LIMIT;

const _: () = assert!(MAX_PERSONAL_TASK_LIMIT <= MAX_VISIBLE_TASK_IDS);

fn validate_limit(limit: Option<usize>, max: usize) -> Result<(), ActionError> {
    if let Some(limit) = limit
        && (limit == 0 || limit > max)
    {
        return Err(ActionError::Invalid);
    }
    Ok(())
}

/// Opaque pagination cursor for [`personal_tasks`].
///
/// Keeps the underlying candidate keyset cursor private so internal projection
/// positions and hidden task identifiers are never exposed.
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct PersonalTaskCursor {
    inner: PersonalCandidateCursor,
}

impl fmt::Debug for PersonalTaskCursor {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PersonalTaskCursor").finish_non_exhaustive()
    }
}

/// Bounded paginated query for the caller's visible unfinished personal tasks.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct PersonalTaskQuery {
    /// Exclusive cursor from a previous page's `next_after`.
    pub after: Option<PersonalTaskCursor>,
    /// Maximum candidates to inspect (`1..=MAX_PERSONAL_TASK_LIMIT`), defaulting
    /// to [`DEFAULT_PERSONAL_TASK_LIMIT`].
    pub limit: Option<usize>,
}

impl Validate for PersonalTaskQuery {
    fn validate(&self) -> Result<(), ActionError> {
        validate_limit(self.limit, MAX_PERSONAL_TASK_LIMIT)
    }
}

/// One bounded page of currently visible, unfinished personal task references.
///
/// Empty `items` with `next_after = Some(...)` preserves pagination across an
/// entirely hidden intermediate candidate page without leaking raw candidates.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PersonalTaskPage {
    pub items: Vec<TaskReference>,
    pub next_after: Option<PersonalTaskCursor>,
}

/// Opaque pagination cursor for [`reconciliation_tasks`].
///
/// Keeps the underlying Projects keyset cursor private so callers cannot forge
/// arbitrary positions or observe internal task identifiers in debug output.
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct ReconciliationCursor {
    inner: Uuid,
}

impl fmt::Debug for ReconciliationCursor {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ReconciliationCursor")
            .finish_non_exhaustive()
    }
}

/// Bounded paginated query for company-wide My Work reconciliation snapshots.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ReconciliationQuery {
    /// Exclusive cursor from a previous page's `next_after`.
    pub after: Option<ReconciliationCursor>,
    /// Maximum snapshots to return (`1..=MAX_RECONCILIATION_LIMIT`), defaulting
    /// to [`DEFAULT_RECONCILIATION_LIMIT`].
    pub limit: Option<usize>,
}

impl Validate for ReconciliationQuery {
    fn validate(&self) -> Result<(), ActionError> {
        if let Some(after) = self.after {
            after.inner.validate()?;
        }
        validate_limit(self.limit, MAX_RECONCILIATION_LIMIT)
    }
}

/// One bounded page of server-derived task snapshots for My Work reconciliation.
///
/// Includes completed tasks (`completed = true`) and server revisions, never
/// titles or caller-supplied snapshots.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReconciliationPage {
    pub items: Vec<TaskSnapshot>,
    pub next_after: Option<ReconciliationCursor>,
}

async fn authenticate_caller(
    ctx: &Ctx<'_>,
    required_scope: Option<Scope>,
) -> Result<(Uuid, Uuid), ActionError> {
    let mut tx = ctx.pool.begin().await?;
    let my_work = authorize_read(ctx, backbone_plugin_my_work::ID, "my_work.view", &mut tx).await?;
    let company_id = my_work.company_id(&mut tx).await?;
    let projects =
        authorize_read(ctx, backbone_plugin_projects::ID, "projects.view", &mut tx).await?;
    if projects.actor != my_work.actor {
        return Err(ActionError::Denied);
    }
    if let Some(required) = required_scope
        && (my_work.scope != required || projects.scope != required)
    {
        return Err(ActionError::Denied);
    }
    tx.commit().await?;
    Ok((my_work.actor, company_id))
}

/// Return currently visible, unfinished task references assigned to the actual
/// authenticated caller whose live revision matches the projection candidate.
pub async fn personal_tasks(
    ctx: &Ctx<'_>,
    query: PersonalTaskQuery,
) -> Result<PersonalTaskPage, ActionError> {
    query.validate()?;

    let (caller_id, company_id) = authenticate_caller(ctx, None).await?;

    let candidates = personal_candidates(
        ctx,
        PersonalCandidateQuery {
            after: query.after.map(|cursor| cursor.inner),
            limit: query.limit,
        },
    )
    .await?;

    let task_ids: Vec<Uuid> = candidates.items.iter().map(|item| item.task_id).collect();
    let visible = visible_task_references(ctx, VisibleTaskReferenceQuery { task_ids }).await?;
    let visible_by_id: HashMap<Uuid, TaskReference> =
        visible.into_iter().map(|task| (task.id, task)).collect();

    let items = candidates
        .items
        .into_iter()
        .filter_map(|candidate| {
            let reference = visible_by_id.get(&candidate.task_id)?;
            if reference.company_id != company_id
                || reference.assignee != caller_id
                || reference.revision != candidate.revision
                || reference.status == Column::Done
            {
                return None;
            }
            Some(reference.clone())
        })
        .collect();

    Ok(PersonalTaskPage {
        items,
        next_after: candidates
            .next_after
            .map(|inner| PersonalTaskCursor { inner }),
    })
}

fn snapshot_from_reference(
    company_id: Uuid,
    reference: TaskReference,
) -> Result<TaskSnapshot, ActionError> {
    if reference.company_id != company_id {
        return Err(ActionError::Denied);
    }
    if reference.id.is_nil() || reference.assignee.is_nil() || reference.revision < 1 {
        return Err(ActionError::Storage);
    }
    Ok(TaskSnapshot {
        company_id: reference.company_id,
        task_id: reference.id,
        assignee_id: reference.assignee,
        due_on: Some(LocalDate::parse(&reference.due_on)?),
        completed: reference.status == Column::Done,
        revision: reference.revision,
    })
}

/// Read one bounded page of current company task snapshots for My Work
/// reconciliation under live `all`-scope Projects and My Work authority.
///
/// Includes completed tasks (`completed = true`) and server revisions, preserves
/// an opaque keyset cursor across pages, and performs no database writes.
pub async fn reconciliation_tasks(
    ctx: &Ctx<'_>,
    query: ReconciliationQuery,
) -> Result<ReconciliationPage, ActionError> {
    query.validate()?;

    let (_caller_id, company_id) = authenticate_caller(ctx, Some(Scope::All)).await?;

    let page = task_references(
        ctx,
        TaskReferenceQuery {
            after: query.after.map(|cursor| cursor.inner),
            limit: query.limit,
        },
    )
    .await?;

    let items = page
        .items
        .into_iter()
        .map(|reference| snapshot_from_reference(company_id, reference))
        .collect::<Result<Vec<_>, ActionError>>()?;

    Ok(ReconciliationPage {
        items,
        next_after: page.next_after.map(|inner| ReconciliationCursor { inner }),
    })
}

#[cfg(test)]
mod tests;
