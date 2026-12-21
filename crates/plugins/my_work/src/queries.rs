//! Reads for `my_work` (ADR 0031).
//!
//! Provides bounded internal candidate pagination over `my_work_task_projection`
//! for a live session with `my_work.view`, bound strictly to the caller's
//! active company and person ID on every page. Returns only task IDs and
//! revisions so the caller's app layer can run mandatory live visibility
//! checks against `projects`; never exposed directly to HTTP or screens.

use crate::occurrences::LocalDate;
use backbone_core::actions::{ActionError, Ctx, Validate, authorize_read};
use serde::Deserialize;
use uuid::Uuid;

/// Default number of personal projection candidates returned per page.
pub const DEFAULT_CANDIDATE_LIMIT: usize = 100;

/// Maximum number of personal projection candidates allowed per page.
pub const MAX_CANDIDATE_LIMIT: usize = 200;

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
        if let Some(after) = self.after {
            after.validate()?;
        }
        if let Some(limit) = self.limit
            && (limit == 0 || limit > MAX_CANDIDATE_LIMIT)
        {
            return Err(ActionError::Invalid);
        }
        Ok(())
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

/// One bounded page of personal projection candidates and the cursor for the next page.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PersonalCandidatePage {
    pub items: Vec<PersonalCandidate>,
    pub next_after: Option<PersonalCandidateCursor>,
}

/// Page active personal task projection candidates for the live caller (ADR 0031).
///
/// Requires a live session with `my_work.view` and re-checks plugin state,
/// session validity, role denials, active non-erased company membership, and
/// caller binding (`company_id` and `assignee_id`) on every page. Omits
/// tombstones, orders deterministically by `(due_on ASC NULLS LAST, task_id ASC)`,
/// applies the keyset cursor directly with no existence oracle, and returns only
/// task IDs and revisions.
pub async fn personal_candidates(
    ctx: &Ctx<'_>,
    query: PersonalCandidateQuery,
) -> Result<PersonalCandidatePage, ActionError> {
    query.validate()?;
    let limit = query.limit.unwrap_or(DEFAULT_CANDIDATE_LIMIT);
    let fetch_limit = i64::try_from(limit + 1).map_err(|_| ActionError::Invalid)?;

    let mut tx = ctx.pool.begin().await?;
    let access = authorize_read(ctx, crate::ID, "my_work.view", &mut tx).await?;
    let company_id = access.company_id(&mut tx).await?;

    let has_cursor = query.after.is_some();
    let cursor_due_on = query
        .after
        .and_then(|cursor| cursor.due_on)
        .map(|date| date.to_string());
    let cursor_task_id = query.after.map(|cursor| cursor.task_id);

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

    Ok(PersonalCandidatePage { items, next_after })
}

#[cfg(test)]
mod tests;
