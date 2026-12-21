//! App-level composition for personal My Work tasks (ADR 0031).
//!
//! Intersects bounded `my_work` candidate pagination with live `projects`
//! visibility checks without adding plugin-to-plugin dependencies, direct SQL
//! queries, or screen activation.

use backbone_core::actions::{ActionError, Ctx, Validate, authorize_read};
use backbone_plugin_my_work::queries::{
    DEFAULT_CANDIDATE_LIMIT, MAX_CANDIDATE_LIMIT, PersonalCandidateCursor, PersonalCandidateQuery,
    personal_candidates,
};
use backbone_plugin_projects::{
    actions::board::Column,
    queries::{
        MAX_VISIBLE_TASK_IDS, TaskReference, VisibleTaskReferenceQuery, visible_task_references,
    },
};
use std::{collections::HashMap, fmt};
use uuid::Uuid;

/// Default number of personal task candidates inspected per page.
pub const DEFAULT_PERSONAL_TASK_LIMIT: usize = DEFAULT_CANDIDATE_LIMIT;

/// Maximum number of personal task candidates inspected per page.
pub const MAX_PERSONAL_TASK_LIMIT: usize = MAX_CANDIDATE_LIMIT;

const _: () = assert!(MAX_PERSONAL_TASK_LIMIT <= MAX_VISIBLE_TASK_IDS);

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
        if let Some(limit) = self.limit
            && (limit == 0 || limit > MAX_PERSONAL_TASK_LIMIT)
        {
            return Err(ActionError::Invalid);
        }
        Ok(())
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

async fn authenticate_caller(ctx: &Ctx<'_>) -> Result<(Uuid, Uuid), ActionError> {
    let mut tx = ctx.pool.begin().await?;
    let my_work = authorize_read(ctx, backbone_plugin_my_work::ID, "my_work.view", &mut tx).await?;
    let company_id = my_work.company_id(&mut tx).await?;
    let projects =
        authorize_read(ctx, backbone_plugin_projects::ID, "projects.view", &mut tx).await?;
    if projects.actor != my_work.actor {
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

    let (caller_id, company_id) = authenticate_caller(ctx).await?;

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

#[cfg(test)]
mod tests;
