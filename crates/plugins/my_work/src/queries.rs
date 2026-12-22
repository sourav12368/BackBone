//! Reads for `my_work` (ADR 0031).
//!
//! Provides bounded internal personal and team candidate pagination over
//! `my_work_task_projection` for live authorised sessions, bound strictly to the
//! caller's active company (and verified managed staff for team reads) on every
//! page. Returns only task IDs, revisions, and company-local `DateWindows` so
//! the caller's app layer can run mandatory live visibility checks against
//! `projects`; never exposed directly to HTTP or screens.

use crate::occurrences::LocalDate;
use crate::windows::{DateWindows, DueKey, DueWindow};
use backbone_core::actions::{
    Access, ActionError, Ctx, MAX_MANAGED_STAFF_IDS, Scope, Tx, Validate, authorize_read,
};
use serde::Deserialize;
use std::{collections::HashSet, fmt};
use uuid::Uuid;

/// Default number of projection candidates returned per page.
pub const DEFAULT_CANDIDATE_LIMIT: usize = 100;

/// Maximum number of projection candidates inspected per page.
pub const MAX_CANDIDATE_LIMIT: usize = 200;

const _: () = assert!(MAX_CANDIDATE_LIMIT <= MAX_MANAGED_STAFF_IDS);

mod optional_local_date {
    use crate::occurrences::LocalDate;
    use serde::{Deserialize, Deserializer, de::Error};

    pub fn deserialize<'de, D>(deserializer: D) -> Result<Option<LocalDate>, D::Error>
    where
        D: Deserializer<'de>,
    {
        let text: Option<String> = Option::deserialize(deserializer)?;
        text.map(|value| LocalDate::parse(&value).map_err(|_| D::Error::custom("invalid date")))
            .transpose()
    }
}

/// Opaque keyset cursor for [`personal_candidates`], ordered by due date then task ID.
#[derive(Deserialize, Debug, Clone, Copy, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct PersonalCandidateCursor {
    #[serde(default, with = "optional_local_date")]
    due_on: Option<LocalDate>,
    task_id: Uuid,
}

impl Validate for PersonalCandidateCursor {
    fn validate(&self) -> Result<(), ActionError> {
        self.task_id.validate()
    }
}

/// Keyset-paginated query for the caller's active personal My Work task candidates (ADR 0031).
#[derive(Deserialize, Debug, Clone, Copy, Default, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct PersonalCandidateQuery {
    /// Exclusive cursor from a previous page's `next_after`.
    pub after: Option<PersonalCandidateCursor>,
    /// Maximum candidates to return (`1..=MAX_CANDIDATE_LIMIT`), defaulting to
    /// [`DEFAULT_CANDIDATE_LIMIT`].
    pub limit: Option<usize>,
}

impl Validate for PersonalCandidateQuery {
    fn validate(&self) -> Result<(), ActionError> {
        validate_candidate_query(self.after.as_ref(), self.limit)
    }
}

/// Opaque keyset cursor for [`team_candidates`], ordered by due date then task ID.
///
/// Keeps internal projection keyset fields private and redacts `Debug` output so
/// cursors anchored on filtered-out rows never expose hidden task IDs or due dates.
#[derive(Deserialize, Clone, Copy, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct TeamCandidateCursor {
    #[serde(default, with = "optional_local_date")]
    due_on: Option<LocalDate>,
    task_id: Uuid,
}

impl fmt::Debug for TeamCandidateCursor {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("TeamCandidateCursor")
            .finish_non_exhaustive()
    }
}

impl Validate for TeamCandidateCursor {
    fn validate(&self) -> Result<(), ActionError> {
        self.task_id.validate()
    }
}

/// Keyset-paginated query for active managed-team My Work task candidates (ADR 0031).
#[derive(Deserialize, Debug, Clone, Copy, Default, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct TeamCandidateQuery {
    /// Exclusive cursor from a previous page's `next_after`.
    pub after: Option<TeamCandidateCursor>,
    /// Maximum projection rows to inspect (`1..=MAX_CANDIDATE_LIMIT`), defaulting
    /// to [`DEFAULT_CANDIDATE_LIMIT`].
    pub limit: Option<usize>,
}

impl Validate for TeamCandidateQuery {
    fn validate(&self) -> Result<(), ActionError> {
        validate_candidate_query(self.after.as_ref(), self.limit)
    }
}

fn validate_candidate_query<C: Validate>(
    after: Option<&C>,
    limit: Option<usize>,
) -> Result<(), ActionError> {
    if let Some(after) = after {
        after.validate()?;
    }
    if let Some(limit) = limit
        && (limit == 0 || limit > MAX_CANDIDATE_LIMIT)
    {
        return Err(ActionError::Invalid);
    }
    Ok(())
}

fn candidate_limits(limit: Option<usize>) -> Result<(usize, i64), ActionError> {
    let limit = limit.unwrap_or(DEFAULT_CANDIDATE_LIMIT);
    let fetch_limit = i64::try_from(limit + 1).map_err(|_| ActionError::Invalid)?;
    Ok((limit, fetch_limit))
}

async fn company_windows(
    access: &Access,
    tx: &mut Tx<'_>,
) -> Result<(Uuid, DateWindows), ActionError> {
    let company_id = access.company_id(tx).await?;
    let company_dates = access.company_dates(tx).await?;
    let windows = DateWindows::parse(&company_dates.today, company_dates.week_start)?;
    Ok((company_id, windows))
}

fn cursor_params(
    cursor: Option<(Option<LocalDate>, Uuid)>,
) -> (bool, Option<String>, Option<Uuid>) {
    match cursor {
        Some((due_on, task_id)) => (true, due_on.map(|date| date.to_string()), Some(task_id)),
        None => (false, None, None),
    }
}

/// Reference-only personal projection candidate for mandatory Projects visibility checks.
///
/// Contains only `task_id` and `revision`; titles, due dates, and assignees are
/// omitted so display data always comes from live Projects checks.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PersonalCandidate {
    pub task_id: Uuid,
    pub revision: i64,
}

/// One bounded page of personal projection candidates, the cursor for the next page,
/// and the caller's authorised company-local calendar windows.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PersonalCandidatePage {
    pub items: Vec<PersonalCandidate>,
    pub next_after: Option<PersonalCandidateCursor>,
    pub windows: DateWindows,
}

/// Reference-only team projection candidate verified via `Access::managed_staff`
/// for mandatory Projects visibility checks.
///
/// Contains only `task_id` and `revision`; titles, due dates, and assignees are
/// omitted so display data and live assignment checks always come from Projects.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TeamCandidate {
    pub task_id: Uuid,
    pub revision: i64,
}

/// One bounded page of managed-team projection candidates, the opaque cursor for
/// the next page, and the caller's authorised company-local calendar windows.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TeamCandidatePage {
    pub items: Vec<TeamCandidate>,
    pub next_after: Option<TeamCandidateCursor>,
    pub windows: DateWindows,
}

/// Already visibility-checked due items grouped into the four active My Work
/// windows (`Overdue`, `Today`, `ThisWeek`, `ThisMonth`).
///
/// Within each bucket, items are sorted deterministically via [`DateWindows::compare`]
/// (earliest due date first, then `tie`). Items classified as `Later`, `NoDate`,
/// or `Completed` are omitted.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DueWindowGroups<T> {
    pub overdue: Vec<DueKey<T>>,
    pub today: Vec<DueKey<T>>,
    pub this_week: Vec<DueKey<T>>,
    pub this_month: Vec<DueKey<T>>,
}

impl<T> Default for DueWindowGroups<T> {
    fn default() -> Self {
        Self {
            overdue: Vec::new(),
            today: Vec::new(),
            this_week: Vec::new(),
            this_month: Vec::new(),
        }
    }
}

/// Groups already visibility-checked due items into `Overdue`, `Today`,
/// `ThisWeek`, and `ThisMonth` using server-derived [`DateWindows`].
///
/// Sorts each non-empty bucket deterministically with [`DateWindows::compare`]
/// and ignores `Later`, `NoDate`, and `Completed` items.
pub fn group_due_windows<T: Ord>(
    windows: DateWindows,
    items: impl IntoIterator<Item = DueKey<T>>,
) -> DueWindowGroups<T> {
    let mut groups = DueWindowGroups::default();
    for item in items {
        match windows.classify(item.due_on, item.completed) {
            DueWindow::Overdue => groups.overdue.push(item),
            DueWindow::Today => groups.today.push(item),
            DueWindow::ThisWeek => groups.this_week.push(item),
            DueWindow::ThisMonth => groups.this_month.push(item),
            DueWindow::Later | DueWindow::NoDate | DueWindow::Completed => {}
        }
    }
    for bucket in [
        &mut groups.overdue,
        &mut groups.today,
        &mut groups.this_week,
        &mut groups.this_month,
    ] {
        bucket.sort_by(|a, b| windows.compare(a, b));
    }
    groups
}

impl PersonalCandidatePage {
    /// Groups already visibility-checked due items using this page's authorised
    /// company-local [`DateWindows`].
    pub fn group_due_windows<T: Ord>(
        &self,
        items: impl IntoIterator<Item = DueKey<T>>,
    ) -> DueWindowGroups<T> {
        group_due_windows(self.windows, items)
    }
}

impl TeamCandidatePage {
    /// Groups already visibility-checked due items using this page's authorised
    /// company-local [`DateWindows`].
    pub fn group_due_windows<T: Ord>(
        &self,
        items: impl IntoIterator<Item = DueKey<T>>,
    ) -> DueWindowGroups<T> {
        group_due_windows(self.windows, items)
    }
}

/// Page active personal task projection candidates for the live caller (ADR 0031).
///
/// Requires a live session with `my_work.view` and re-checks plugin state,
/// session validity, role denials, active non-erased company membership, and
/// caller binding (`company_id` and `assignee_id`) on every page. Derives
/// company-local [`DateWindows`] from `Access::company_dates` inside the same
/// authorised transaction, omits tombstones, orders deterministically by
/// `(due_on ASC NULLS LAST, task_id ASC)`, applies the keyset cursor directly
/// with no existence oracle, and returns only task IDs, revisions, and
/// server-derived calendar windows.
pub async fn personal_candidates(
    ctx: &Ctx<'_>,
    query: PersonalCandidateQuery,
) -> Result<PersonalCandidatePage, ActionError> {
    query.validate()?;
    let (limit, fetch_limit) = candidate_limits(query.limit)?;

    let mut tx = ctx.pool.begin().await?;
    let access = authorize_read(ctx, crate::ID, "my_work.view", &mut tx).await?;
    let (company_id, windows) = company_windows(&access, &mut tx).await?;

    let (has_cursor, cursor_due_on, cursor_task_id) =
        cursor_params(query.after.map(|cursor| (cursor.due_on, cursor.task_id)));

    let rows = sqlx::query!(
        r#"SELECT p.task_id, p.revision, p.due_on::text AS due_on
           FROM my_work_task_projection p
           WHERE p.company_id = $1
             AND p.assignee_id = $2
             AND p.removed_at IS NULL
             AND (
                 NOT $3::bool
                 OR (
                     $4::text IS NOT NULL
                     AND (
                         p.due_on IS NULL
                         OR p.due_on > $4::text::date
                         OR (p.due_on = $4::text::date AND p.task_id > $5::uuid)
                     )
                 )
                 OR (
                     $4::text IS NULL
                     AND p.due_on IS NULL
                     AND p.task_id > $5::uuid
                 )
             )
           ORDER BY p.due_on ASC NULLS LAST, p.task_id ASC
           LIMIT $6"#,
        company_id,
        access.actor,
        has_cursor,
        cursor_due_on,
        cursor_task_id,
        fetch_limit
    )
    .fetch_all(&mut *tx)
    .await?;
    tx.commit().await?;

    let has_more = rows.len() > limit;
    let mut items = Vec::with_capacity(rows.len().min(limit));
    let mut next_after = None;
    let mut kept = rows.into_iter().take(limit).peekable();
    while let Some(row) = kept.next() {
        if has_more && kept.peek().is_none() {
            let due_on = row.due_on.as_deref().map(LocalDate::parse).transpose()?;
            next_after = Some(PersonalCandidateCursor {
                due_on,
                task_id: row.task_id,
            });
        }
        items.push(PersonalCandidate {
            task_id: row.task_id,
            revision: row.revision,
        });
    }

    Ok(PersonalCandidatePage {
        items,
        next_after,
        windows,
    })
}

/// Page active managed-team task projection candidates for the live caller (ADR 0031).
///
/// Requires a live session with `my_work.team` (`team` or `all` scope; `own` is
/// refused) and verifies every candidate's projected assignee via
/// [`Access::managed_staff`] inside the same authorised transaction without
/// querying `team` or `projects_*` tables directly. Excludes tombstones, self,
/// peers, inactive/erased staff, archived teams, and foreign companies, derives
/// company-local [`DateWindows`] from `Access::company_dates`, orders
/// deterministically by `(due_on ASC NULLS LAST, task_id ASC)`, advances an
/// opaque redacted keyset cursor across filtered/hidden pages without an ID
/// oracle, and returns only verified task IDs, revisions, and calendar windows.
pub async fn team_candidates(
    ctx: &Ctx<'_>,
    query: TeamCandidateQuery,
) -> Result<TeamCandidatePage, ActionError> {
    query.validate()?;
    let (limit, fetch_limit) = candidate_limits(query.limit)?;

    let mut tx = ctx.pool.begin().await?;
    let access = authorize_read(ctx, crate::ID, "my_work.team", &mut tx).await?;
    if access.scope == Scope::Own {
        return Err(ActionError::Denied);
    }
    let (company_id, windows) = company_windows(&access, &mut tx).await?;

    let (has_cursor, cursor_due_on, cursor_task_id) =
        cursor_params(query.after.map(|cursor| (cursor.due_on, cursor.task_id)));

    let rows = sqlx::query!(
        r#"SELECT p.task_id, p.revision, p.assignee_id AS "assignee_id!", p.due_on::text AS due_on
           FROM my_work_task_projection p
           WHERE p.company_id = $1
             AND p.removed_at IS NULL
             AND p.assignee_id IS NOT NULL
             AND p.assignee_id <> $2
             AND (
                 NOT $3::bool
                 OR (
                     $4::text IS NOT NULL
                     AND (
                         p.due_on IS NULL
                         OR p.due_on > $4::text::date
                         OR (p.due_on = $4::text::date AND p.task_id > $5::uuid)
                     )
                 )
                 OR (
                     $4::text IS NULL
                     AND p.due_on IS NULL
                     AND p.task_id > $5::uuid
                 )
             )
           ORDER BY p.due_on ASC NULLS LAST, p.task_id ASC
           LIMIT $6"#,
        company_id,
        access.actor,
        has_cursor,
        cursor_due_on,
        cursor_task_id,
        fetch_limit
    )
    .fetch_all(&mut *tx)
    .await?;

    let has_more = rows.len() > limit;
    let kept: Vec<_> = rows.into_iter().take(limit).collect();

    let mut seen_assignees = HashSet::with_capacity(kept.len());
    let mut staff_ids = Vec::with_capacity(kept.len());
    for row in &kept {
        if seen_assignees.insert(row.assignee_id) {
            staff_ids.push(row.assignee_id);
        }
    }
    // Always run Access::managed_staff inside the same transaction so live
    // my_work.team authorization and company/team management checks execute
    // even when the inspected projection slice is empty.
    let managed: HashSet<Uuid> = access
        .managed_staff(&staff_ids, &mut tx)
        .await?
        .into_iter()
        .collect();
    tx.commit().await?;

    let mut items = Vec::with_capacity(kept.len());
    let mut next_after = None;
    let mut kept_iter = kept.into_iter().peekable();
    while let Some(row) = kept_iter.next() {
        if has_more && kept_iter.peek().is_none() {
            let due_on = row.due_on.as_deref().map(LocalDate::parse).transpose()?;
            next_after = Some(TeamCandidateCursor {
                due_on,
                task_id: row.task_id,
            });
        }
        if managed.contains(&row.assignee_id) {
            items.push(TeamCandidate {
                task_id: row.task_id,
                revision: row.revision,
            });
        }
    }

    Ok(TeamCandidatePage {
        items,
        next_after,
        windows,
    })
}

#[cfg(test)]
mod tests;

/// One duty as the duties screen shows it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DutyRow {
    pub id: Uuid,
    pub title: String,
    pub assignee: Uuid,
    /// `daily`, `weekly` or `monthly`
    pub cadence: String,
    pub weekday: Option<i16>,
    pub month_day: Option<i16>,
    /// `YYYY-MM-DD`
    pub starts_on: String,
    pub ends_on: Option<String>,
    pub project: Option<Uuid>,
    /// The day the go-ahead for this very revision was given, if it still stands.
    pub go_ahead_on: Option<String>,
}

/// Duties whose assignee is inside the caller's `my_work.duties` scope, in the caller's
/// company, most recently changed first, at most 200.
pub async fn duties(ctx: &Ctx<'_>) -> Result<Vec<DutyRow>, ActionError> {
    let mut tx = ctx.pool.begin().await?;
    let access = authorize_read(ctx, "my_work", "my_work.duties", &mut tx).await?;
    let scope = match access.scope {
        Scope::Own => "own",
        Scope::Team => "team",
        Scope::All => "all",
    };
    let rows = sqlx::query!(
        r#"SELECT d.id, d.title, d.assignee_id, d.cadence, d.weekday, d.month_day,
                  d.starts_on::text AS "starts_on!", d.ends_on::text AS ends_on, d.project_id,
                  (SELECT sd.created_at::date::text FROM scheduler_delegation sd
                   WHERE sd.plugin = 'my_work' AND sd.subject = d.id AND sd.revoked_at IS NULL
                     AND sd.revision = d.revision LIMIT 1) AS go_ahead_on
           FROM my_work_duty d
           JOIN person a ON a.id = d.assignee_id
           JOIN person me ON me.id = $1 AND me.company_id = a.company_id
           WHERE ($2 = 'all' OR d.assignee_id = $1
               OR ($2 = 'team' AND EXISTS (
                    SELECT 1 FROM active_team_member x JOIN active_team_member y USING (team_id)
                    WHERE x.person_id = $1 AND y.person_id = d.assignee_id)))
           ORDER BY d.updated_at DESC, d.id
           LIMIT 200"#,
        access.actor,
        scope
    )
    .fetch_all(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(rows
        .into_iter()
        .map(|r| DutyRow {
            id: r.id,
            title: r.title,
            assignee: r.assignee_id,
            cadence: r.cadence,
            weekday: r.weekday,
            month_day: r.month_day,
            starts_on: r.starts_on,
            ends_on: r.ends_on,
            project: r.project_id,
            go_ahead_on: r.go_ahead_on,
        })
        .collect())
}
