//! App-level composition for personal and team My Work tasks and reconciliation (ADR 0031).
//!
//! Intersects bounded `my_work` candidate pagination with live `projects`
//! visibility checks (and `Access::managed_staff` for team reads), maps bounded
//! `projects` reconciliation pages to `my_work` [`TaskSnapshot`] values, and
//! reconciles bounded legacy pages through [`ReconcileTask`] without adding
//! plugin-to-plugin dependencies, direct SQL queries, or screen activation.

use backbone_core::{
    actions::{
        ActionError, Ctx, EventPayload, MAX_MANAGED_STAFF_IDS, Scope, TaskEventPayload, Validate,
        authorize_read,
        deliveries::{
            ConsumerLease, LeasedEventReference, authorize_consumer_read, read_leased_payload,
        },
        run,
    },
    db::PgPool,
};
use backbone_plugin_my_work::{
    actions::reconcile::{ReconcileInput, ReconcileOutcome, ReconcileTask},
    occurrences::LocalDate,
    projection::{
        CurrentTaskState, ProjectionState, ProjectionUpdate, RejectionReason, TaskInvalidation,
        TaskSnapshot, decide_invalidation, decide_reconciliation,
    },
    queries::{
        DEFAULT_CANDIDATE_LIMIT, MAX_CANDIDATE_LIMIT, PersonalCandidateCursor,
        PersonalCandidatePage, PersonalCandidateQuery, TeamCandidateCursor, TeamCandidatePage,
        TeamCandidateQuery, group_due_windows, personal_candidates, team_candidates,
    },
    windows::{DateWindows, DueKey},
};
use backbone_plugin_projects::{
    actions::board::Column,
    queries::{
        DEFAULT_TASK_REFERENCE_LIMIT, MAX_TASK_REFERENCE_LIMIT, MAX_VISIBLE_TASK_IDS,
        TaskReference, TaskReferenceQuery, VisibleTaskReferenceQuery, leased_task_reference,
        task_references, visible_task_references,
    },
};
use std::{
    collections::{HashMap, HashSet},
    fmt,
};
use uuid::Uuid;

/// Default number of personal task candidates inspected per page.
pub const DEFAULT_PERSONAL_TASK_LIMIT: usize = DEFAULT_CANDIDATE_LIMIT;

/// Maximum number of personal task candidates inspected per page.
pub const MAX_PERSONAL_TASK_LIMIT: usize = MAX_CANDIDATE_LIMIT;

/// Default number of team task candidates inspected per page.
pub const DEFAULT_TEAM_TASK_LIMIT: usize = DEFAULT_CANDIDATE_LIMIT;

/// Maximum number of team task candidates inspected per page.
pub const MAX_TEAM_TASK_LIMIT: usize = MAX_CANDIDATE_LIMIT;

/// Default number of task snapshots returned per reconciliation page.
pub const DEFAULT_RECONCILIATION_LIMIT: usize = DEFAULT_TASK_REFERENCE_LIMIT;

/// Maximum number of task snapshots allowed in a single reconciliation page.
pub const MAX_RECONCILIATION_LIMIT: usize = MAX_TASK_REFERENCE_LIMIT;

const _: () = assert!(MAX_PERSONAL_TASK_LIMIT <= MAX_VISIBLE_TASK_IDS);
const _: () = assert!(MAX_TEAM_TASK_LIMIT <= MAX_VISIBLE_TASK_IDS);
const _: () = assert!(MAX_TEAM_TASK_LIMIT <= MAX_MANAGED_STAFF_IDS);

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

/// Already visibility-checked, current-revision, unfinished personal task
/// references grouped into the four active My Work due windows.
///
/// Within each bucket, tasks follow [`DateWindows::compare`] (earliest due date
/// first, then task ID). Tasks due beyond the current company week and month
/// are omitted.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PersonalTaskGroups {
    pub overdue: Vec<TaskReference>,
    pub today: Vec<TaskReference>,
    pub this_week: Vec<TaskReference>,
    pub this_month: Vec<TaskReference>,
}

/// One bounded page of grouped visible, unfinished personal task references
/// alongside the authorised company-local [`DateWindows`] from the same
/// candidate query.
///
/// Empty groups with `next_after = Some(...)` preserve pagination across hidden,
/// stale, completed, reassigned, or later-due intermediate pages without
/// leaking raw candidates.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PersonalTaskGroupPage {
    pub groups: PersonalTaskGroups,
    pub windows: DateWindows,
    pub next_after: Option<PersonalTaskCursor>,
}

/// Opaque pagination cursor for [`team_tasks`] and [`team_task_groups`].
///
/// Keeps the underlying candidate keyset cursor private so internal projection
/// positions and hidden task identifiers are never exposed.
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct TeamTaskCursor {
    inner: TeamCandidateCursor,
}

impl fmt::Debug for TeamTaskCursor {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("TeamTaskCursor").finish_non_exhaustive()
    }
}

/// Bounded paginated query for visible unfinished tasks assigned to managed staff.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct TeamTaskQuery {
    /// Exclusive cursor from a previous page's `next_after`.
    pub after: Option<TeamTaskCursor>,
    /// Maximum candidates to inspect (`1..=MAX_TEAM_TASK_LIMIT`), defaulting
    /// to [`DEFAULT_TEAM_TASK_LIMIT`].
    pub limit: Option<usize>,
}

impl Validate for TeamTaskQuery {
    fn validate(&self) -> Result<(), ActionError> {
        validate_limit(self.limit, MAX_TEAM_TASK_LIMIT)
    }
}

/// One bounded page of currently visible, unfinished team task references
/// assigned to staff actively managed by the caller.
///
/// Empty `items` with `next_after = Some(...)` preserves pagination across
/// filtered-out or hidden intermediate candidate pages without leaking raw
/// candidates.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TeamTaskPage {
    pub items: Vec<TaskReference>,
    pub next_after: Option<TeamTaskCursor>,
}

/// Already visibility-checked, current-revision, unfinished team task
/// references grouped into the four active My Work due windows.
///
/// Within each bucket, tasks follow [`DateWindows::compare`] (earliest due date
/// first, then task ID). Tasks due beyond the current company week and month
/// are omitted.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TeamTaskGroups {
    pub overdue: Vec<TaskReference>,
    pub today: Vec<TaskReference>,
    pub this_week: Vec<TaskReference>,
    pub this_month: Vec<TaskReference>,
}

/// One bounded page of grouped visible, unfinished team task references
/// alongside the authorised company-local [`DateWindows`] from the same
/// candidate query.
///
/// Empty groups with `next_after = Some(...)` preserve pagination across hidden,
/// stale, completed, reassigned, unmanaged, or later-due intermediate pages
/// without leaking raw candidates.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TeamTaskGroupPage {
    pub groups: TeamTaskGroups,
    pub windows: DateWindows,
    pub next_after: Option<TeamTaskCursor>,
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

#[derive(Clone, Copy)]
enum CallerScopeRule {
    Any,
    TeamOrAllMyWork,
    AllBoth,
}

async fn authenticate_caller(
    ctx: &Ctx<'_>,
    rule: CallerScopeRule,
) -> Result<(Uuid, Uuid), ActionError> {
    let my_work_capability = match rule {
        CallerScopeRule::TeamOrAllMyWork => "my_work.team",
        CallerScopeRule::Any | CallerScopeRule::AllBoth => "my_work.view",
    };
    let mut tx = ctx.pool.begin().await?;
    let my_work = authorize_read(
        ctx,
        backbone_plugin_my_work::ID,
        my_work_capability,
        &mut tx,
    )
    .await?;
    let company_id = my_work.company_id(&mut tx).await?;
    let projects =
        authorize_read(ctx, backbone_plugin_projects::ID, "projects.view", &mut tx).await?;
    if projects.actor != my_work.actor {
        return Err(ActionError::Denied);
    }
    match rule {
        CallerScopeRule::Any => {}
        CallerScopeRule::TeamOrAllMyWork => {
            if my_work.scope == Scope::Own {
                return Err(ActionError::Denied);
            }
        }
        CallerScopeRule::AllBoth => {
            if my_work.scope != Scope::All || projects.scope != Scope::All {
                return Err(ActionError::Denied);
            }
        }
    }
    tx.commit().await?;
    Ok((my_work.actor, company_id))
}

struct ResolvedPersonalTasks {
    candidates: PersonalCandidatePage,
    items: Vec<TaskReference>,
}

async fn resolve_personal_tasks(
    ctx: &Ctx<'_>,
    query: PersonalTaskQuery,
) -> Result<ResolvedPersonalTasks, ActionError> {
    query.validate()?;

    let (caller_id, company_id) = authenticate_caller(ctx, CallerScopeRule::Any).await?;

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
        .iter()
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

    Ok(ResolvedPersonalTasks { candidates, items })
}

struct ResolvedTeamTasks {
    candidates: TeamCandidatePage,
    items: Vec<TaskReference>,
}

async fn resolve_team_tasks(
    ctx: &Ctx<'_>,
    query: TeamTaskQuery,
) -> Result<ResolvedTeamTasks, ActionError> {
    query.validate()?;

    let (caller_id, company_id) =
        authenticate_caller(ctx, CallerScopeRule::TeamOrAllMyWork).await?;

    let candidates = team_candidates(
        ctx,
        TeamCandidateQuery {
            after: query.after.map(|cursor| cursor.inner),
            limit: query.limit,
        },
    )
    .await?;

    let task_ids: Vec<Uuid> = candidates.items.iter().map(|item| item.task_id).collect();
    let visible = visible_task_references(ctx, VisibleTaskReferenceQuery { task_ids }).await?;
    let visible_by_id: HashMap<Uuid, TaskReference> =
        visible.into_iter().map(|task| (task.id, task)).collect();

    let mut preliminary = Vec::with_capacity(candidates.items.len());
    let mut seen_assignees = HashSet::with_capacity(candidates.items.len());
    let mut live_assignees = Vec::with_capacity(candidates.items.len());
    for candidate in &candidates.items {
        let Some(reference) = visible_by_id.get(&candidate.task_id) else {
            continue;
        };
        if reference.company_id != company_id
            || reference.assignee == caller_id
            || reference.revision != candidate.revision
            || reference.status == Column::Done
        {
            continue;
        }
        if seen_assignees.insert(reference.assignee) {
            live_assignees.push(reference.assignee);
        }
        preliminary.push(reference.clone());
    }

    let mut tx = ctx.pool.begin().await?;
    let my_work = authorize_read(ctx, backbone_plugin_my_work::ID, "my_work.team", &mut tx).await?;
    if my_work.scope == Scope::Own
        || my_work.actor != caller_id
        || my_work.company_id(&mut tx).await? != company_id
    {
        return Err(ActionError::Denied);
    }
    let managed: HashSet<Uuid> = my_work
        .managed_staff(&live_assignees, &mut tx)
        .await?
        .into_iter()
        .collect();
    tx.commit().await?;

    let items = preliminary
        .into_iter()
        .filter(|reference| managed.contains(&reference.assignee))
        .collect();

    Ok(ResolvedTeamTasks { candidates, items })
}

struct GroupedTaskReferences {
    overdue: Vec<TaskReference>,
    today: Vec<TaskReference>,
    this_week: Vec<TaskReference>,
    this_month: Vec<TaskReference>,
}

fn group_visible_task_buckets(
    windows: DateWindows,
    items: Vec<TaskReference>,
) -> Result<GroupedTaskReferences, ActionError> {
    let mut by_id = HashMap::with_capacity(items.len());
    let mut keys = Vec::with_capacity(items.len());
    for reference in items {
        let due_on = LocalDate::parse(&reference.due_on)?;
        let key = DueKey {
            due_on: Some(due_on),
            completed: reference.status == Column::Done,
            tie: reference.id,
        };
        if by_id.insert(reference.id, reference).is_some() {
            return Err(ActionError::Storage);
        }
        keys.push(key);
    }

    let grouped = group_due_windows(windows, keys);
    let take_bucket = |bucket: Vec<DueKey<Uuid>>, by_id: &mut HashMap<Uuid, TaskReference>| {
        bucket
            .into_iter()
            .map(|key| by_id.remove(&key.tie).ok_or(ActionError::Storage))
            .collect::<Result<Vec<_>, ActionError>>()
    };

    Ok(GroupedTaskReferences {
        overdue: take_bucket(grouped.overdue, &mut by_id)?,
        today: take_bucket(grouped.today, &mut by_id)?,
        this_week: take_bucket(grouped.this_week, &mut by_id)?,
        this_month: take_bucket(grouped.this_month, &mut by_id)?,
    })
}

fn group_visible_personal_tasks(
    windows: DateWindows,
    items: Vec<TaskReference>,
) -> Result<PersonalTaskGroups, ActionError> {
    let grouped = group_visible_task_buckets(windows, items)?;
    Ok(PersonalTaskGroups {
        overdue: grouped.overdue,
        today: grouped.today,
        this_week: grouped.this_week,
        this_month: grouped.this_month,
    })
}

fn group_visible_team_tasks(
    windows: DateWindows,
    items: Vec<TaskReference>,
) -> Result<TeamTaskGroups, ActionError> {
    let grouped = group_visible_task_buckets(windows, items)?;
    Ok(TeamTaskGroups {
        overdue: grouped.overdue,
        today: grouped.today,
        this_week: grouped.this_week,
        this_month: grouped.this_month,
    })
}

/// Return currently visible, unfinished task references assigned to the actual
/// authenticated caller whose live revision matches the projection candidate.
pub async fn personal_tasks(
    ctx: &Ctx<'_>,
    query: PersonalTaskQuery,
) -> Result<PersonalTaskPage, ActionError> {
    let resolved = resolve_personal_tasks(ctx, query).await?;

    Ok(PersonalTaskPage {
        items: resolved.items,
        next_after: resolved
            .candidates
            .next_after
            .map(|inner| PersonalTaskCursor { inner }),
    })
}

/// Return currently visible, unfinished personal task references grouped into
/// `overdue`, `today`, `this_week`, and `this_month` using the authorised
/// company-local [`DateWindows`] from the same `personal_candidates` page.
pub async fn personal_task_groups(
    ctx: &Ctx<'_>,
    query: PersonalTaskQuery,
) -> Result<PersonalTaskGroupPage, ActionError> {
    let resolved = resolve_personal_tasks(ctx, query).await?;
    let groups = group_visible_personal_tasks(resolved.candidates.windows, resolved.items)?;

    Ok(PersonalTaskGroupPage {
        groups,
        windows: resolved.candidates.windows,
        next_after: resolved
            .candidates
            .next_after
            .map(|inner| PersonalTaskCursor { inner }),
    })
}

/// Return currently visible, unfinished task references assigned to staff
/// actively managed by the authenticated caller whose live revision matches the
/// projection candidate.
pub async fn team_tasks(ctx: &Ctx<'_>, query: TeamTaskQuery) -> Result<TeamTaskPage, ActionError> {
    let resolved = resolve_team_tasks(ctx, query).await?;

    Ok(TeamTaskPage {
        items: resolved.items,
        next_after: resolved
            .candidates
            .next_after
            .map(|inner| TeamTaskCursor { inner }),
    })
}

/// Return currently visible, unfinished team task references for managed staff
/// grouped into `overdue`, `today`, `this_week`, and `this_month` using the
/// authorised company-local [`DateWindows`] from the same `team_candidates` page.
pub async fn team_task_groups(
    ctx: &Ctx<'_>,
    query: TeamTaskQuery,
) -> Result<TeamTaskGroupPage, ActionError> {
    let resolved = resolve_team_tasks(ctx, query).await?;
    let groups = group_visible_team_tasks(resolved.candidates.windows, resolved.items)?;

    Ok(TeamTaskGroupPage {
        groups,
        windows: resolved.candidates.windows,
        next_after: resolved
            .candidates
            .next_after
            .map(|inner| TeamTaskCursor { inner }),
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

    let (_caller_id, company_id) = authenticate_caller(ctx, CallerScopeRule::AllBoth).await?;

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

/// Reference-only record of a task snapshot skipped during page reconciliation
/// because `my_work_task_projection` already holds the same or a newer
/// revision (`ActionError::Conflict`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ReconcileConflict {
    pub task_id: Uuid,
    pub revision: i64,
}

/// Outcome of reconciling one bounded legacy task page through
/// [`ReconcileTask`].
///
/// Reports applied outcomes and stale/duplicate conflicts separately, and
/// returns `next_after` only after every item on the page completes without a
/// non-conflict failure.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReconcilePage {
    pub applied: Vec<ReconcileOutcome>,
    pub conflicts: Vec<ReconcileConflict>,
    pub next_after: Option<ReconciliationCursor>,
}

/// Reconcile one bounded page of current company task snapshots from
/// [`reconciliation_tasks`] through the server-only [`ReconcileTask`] action.
///
/// Accepts only the authenticated context and opaque pagination controls,
/// rechecks both `all`-scope grants via [`reconciliation_tasks`] and per row
/// through `core::actions::run`, stops immediately without advancing past any
/// non-conflict failure, and reports stale or duplicate conflicts separately
/// without masking access or storage failures.
pub async fn reconcile_page(
    ctx: &Ctx<'_>,
    query: ReconciliationQuery,
) -> Result<ReconcilePage, ActionError> {
    let page = reconciliation_tasks(ctx, query).await?;
    let mut applied = Vec::with_capacity(page.items.len());
    let mut conflicts = Vec::new();

    for snap in page.items {
        match run::<ReconcileTask>(ctx, ReconcileInput::from_snapshot(snap)).await {
            Ok(outcome) => applied.push(outcome),
            Err(ActionError::Conflict) => conflicts.push(ReconcileConflict {
                task_id: snap.task_id,
                revision: snap.revision,
            }),
            Err(err) => return Err(err),
        }
    }

    Ok(ReconcilePage {
        applied,
        conflicts,
        next_after: page.next_after,
    })
}

fn is_supported_leased_task_kind(kind: &str) -> bool {
    matches!(kind, "task.created" | "task.updated" | "task.moved")
}

/// Verified current task snapshot and core-bound event metadata resolved from a
/// live My Work task invalidation lease (ADR 0031, ADR 0032).
///
/// Carries reference fields and validated event payload metadata only — never
/// task titles, names, comments, or lease tokens.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LeasedTaskSnapshot {
    company_id: Uuid,
    delivery_id: Uuid,
    event_id: Uuid,
    kind: String,
    task_id: Uuid,
    payload: EventPayload,
    current: CurrentTaskState,
}

impl LeasedTaskSnapshot {
    pub fn company_id(&self) -> Uuid {
        self.company_id
    }

    pub fn delivery_id(&self) -> Uuid {
        self.delivery_id
    }

    pub fn event_id(&self) -> Uuid {
        self.event_id
    }

    pub fn kind(&self) -> &str {
        &self.kind
    }

    pub fn task_id(&self) -> Uuid {
        self.task_id
    }

    pub fn payload(&self) -> EventPayload {
        self.payload
    }

    pub fn current(&self) -> CurrentTaskState {
        self.current
    }

    /// Validate and compute the pure My Work projection transition for this
    /// resolved snapshot against `existing` projection state.
    ///
    /// Uses `decide_invalidation` for live versioned payloads and
    /// `decide_reconciliation` for legacy empty `{}` payloads.
    pub fn decide(
        &self,
        existing: Option<&ProjectionState>,
    ) -> Result<ProjectionUpdate, RejectionReason> {
        if self.company_id.is_nil() {
            return Err(RejectionReason::CompanyMismatch);
        }
        if self.task_id.is_nil() {
            return Err(RejectionReason::TaskMismatch);
        }
        match self.payload {
            EventPayload::Task(TaskEventPayload::V1(reference)) => {
                if reference.company_id() != self.company_id {
                    return Err(RejectionReason::CompanyMismatch);
                }
                let invalidation = TaskInvalidation::from_reference(self.task_id, reference);
                decide_invalidation(self.company_id, invalidation, self.current, existing)
            }
            EventPayload::Empty => {
                decide_reconciliation(self.company_id, self.task_id, self.current, existing)
            }
        }
    }
}

fn resolve_current_task_state(
    event: &LeasedEventReference,
    reference: Result<Option<TaskReference>, ActionError>,
) -> Result<CurrentTaskState, ActionError> {
    event.company_id.validate()?;
    event.subject.validate()?;

    // Propagate access, lease, plugin, or storage errors directly rather than
    // turning a refused lookup into a deleted task.
    match reference? {
        None => Ok(CurrentTaskState::Deleted),
        Some(reference) => {
            if reference.company_id != event.company_id {
                return Err(ActionError::Denied);
            }
            if reference.id != event.subject {
                return Err(ActionError::Storage);
            }
            Ok(CurrentTaskState::Present(snapshot_from_reference(
                event.company_id,
                reference,
            )?))
        }
    }
}

fn resolve_leased_task_snapshot_parts(
    event: &LeasedEventReference,
    payload: EventPayload,
    reference: Result<Option<TaskReference>, ActionError>,
) -> Result<LeasedTaskSnapshot, ActionError> {
    event.company_id.validate()?;
    event.delivery_id.validate()?;
    event.event_id.validate()?;
    event.subject.validate()?;
    if !is_supported_leased_task_kind(&event.kind) {
        return Err(ActionError::Denied);
    }
    if let EventPayload::Task(task_payload) = &payload
        && task_payload.company_id() != event.company_id
    {
        return Err(ActionError::Denied);
    }

    let current = resolve_current_task_state(event, reference)?;
    Ok(LeasedTaskSnapshot {
        company_id: event.company_id,
        delivery_id: event.delivery_id,
        event_id: event.event_id,
        kind: event.kind.clone(),
        task_id: event.subject,
        payload,
        current,
    })
}

/// Resolve a verified current task snapshot and projection-ready event payload
/// for a live My Work task invalidation lease without writing to the database
/// (ADR 0031, ADR 0032).
///
/// Binds strictly to the stored `company_id`, `subject`, and `kind` verified by
/// `core::actions::deliveries::authorize_consumer_read`, decodes the stored
/// payload via `EventPayload::decode_for_company`, and resolves the current
/// task via `projects::queries::leased_task_reference` and
/// `snapshot_from_reference`. Access, lease, plugin, or storage errors are
/// returned directly and never turned into deletions.
///
/// Note: while `my_work`'s `plugin.toml` has no activated `listens` entries,
/// `authorize_consumer_read` rejects `my_work` deliveries as `ActionError::Denied`;
/// the live end-to-end success path requires later manifest registration.
pub async fn leased_task_snapshot(
    pool: &PgPool,
    lease: &ConsumerLease,
) -> Result<LeasedTaskSnapshot, ActionError> {
    let mut tx = pool.begin().await?;
    let event = authorize_consumer_read(lease, backbone_plugin_projects::ID, &mut tx).await?;
    tx.commit().await?;

    if lease.subscriber() != backbone_plugin_my_work::ID
        || lease.plugin() != backbone_plugin_my_work::ID
        || !is_supported_leased_task_kind(&event.kind)
    {
        return Err(ActionError::Denied);
    }

    let raw_payload = read_leased_payload(pool, lease)
        .await?
        .ok_or(ActionError::Conflict)?;
    let payload = EventPayload::decode_for_company(
        &event.kind,
        event.subject,
        event.company_id,
        &raw_payload,
    )?;

    let reference = leased_task_reference(pool, lease).await;
    resolve_leased_task_snapshot_parts(&event, payload, reference)
}

pub mod duties;
pub mod screen;

#[cfg(test)]
mod tests;
