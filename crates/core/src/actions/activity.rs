//! Company-scoped activity log read (ADR 0027 reference-only projection).
//!
//! Returns bounded, keyset-paginated audit references for the caller company's
//! owner (`superadmin`). Every entry holds only opaque UUID references, an
//! allow-listed action classification (with an `unknown` fallback so raw text is
//! never exposed), and a UTC timestamp. Personal field values, `before`/`after`
//! snapshots, names, free text and event payloads are never read or returned.

use super::*;
use serde::Deserialize;

/// Default number of activity entries returned per page.
pub const DEFAULT_LIMIT: usize = 50;

/// Maximum number of activity entries allowed in a single page.
pub const MAX_LIMIT: usize = 100;

/// Bounded keyset query for reading company activity, newest first.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ActivityQuery {
    /// Opaque `ActivityEntry.id` cursor: returns entries strictly older than this row.
    pub before: Option<Uuid>,
    /// Maximum entries to return (`1..=MAX_LIMIT`), defaulting to [`DEFAULT_LIMIT`].
    pub limit: Option<usize>,
}

impl Validate for ActivityQuery {
    fn validate(&self) -> Result<(), ActionError> {
        if let Some(before) = self.before {
            before.validate()?;
        }
        if let Some(limit) = self.limit
            && (limit == 0 || limit > MAX_LIMIT)
        {
            return Err(ActionError::Invalid);
        }
        Ok(())
    }
}

/// Opaque actor reference for an activity entry.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(tag = "kind", content = "id", rename_all = "snake_case")]
pub enum ActorRef {
    Person(Uuid),
    System,
}

/// Closed allow-list of auditable core actions.
///
/// Unrecognised or future action strings collapse to [`ActivityAction::Unknown`]
/// so raw database text is never surfaced.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ActivityAction {
    CompanyInstalled,
    SessionStarted,
    SessionEnded,
    ResetRequested,
    ResetClaimed,
    ResetDelivered,
    ResetCleaned,
    PasswordChanged,
    PersonExportedSelf,
    PersonExportedAdmin,
    ConsentRecorded,
    ConsentWithdrawn,
    RegionalSaved,
    PersonInvited,
    InvitationResent,
    InvitationSetupStarted,
    InvitationAccepted,
    InvitationCleaned,
    PersonDeactivated,
    PersonErased,
    PersonHoldChanged,
    RetentionSaved,
    ProcessingActivitySaved,
    ProcessingRegisterExported,
    BreachRecorded,
    BreachRevised,
    BreachRegisterExported,
    DpiaRecorded,
    DpiaRevised,
    DpiaRegisterExported,
    RoleSaved,
    RoleAssigned,
    GroupSaved,
    GroupMemberChanged,
    ViewedAs,
    PluginToggled,
    PluginRoleChanged,
    BrandUpdated,
    Unknown,
}

impl ActivityAction {
    /// Classify a stored `audit_entry.action` string against the closed allow-list.
    pub fn from_action_name(action: &str) -> Self {
        match action {
            "core.install" => Self::CompanyInstalled,
            "core.sign_in" => Self::SessionStarted,
            "core.sign_out" => Self::SessionEnded,
            "core.reset_request" => Self::ResetRequested,
            "core.reset_claim" => Self::ResetClaimed,
            "core.reset_delivery" => Self::ResetDelivered,
            "core.reset_cleanup" => Self::ResetCleaned,
            "core.password_reset" => Self::PasswordChanged,
            "core.person_export" => Self::PersonExportedSelf,
            "core.person_export_admin" => Self::PersonExportedAdmin,
            "core.consent_record" => Self::ConsentRecorded,
            "core.consent_withdraw" => Self::ConsentWithdrawn,
            "core.regional_save" => Self::RegionalSaved,
            "core.person_invite" => Self::PersonInvited,
            "core.invitation_resend" => Self::InvitationResent,
            "core.invitation_start" => Self::InvitationSetupStarted,
            "core.invitation_accept" => Self::InvitationAccepted,
            "core.invitation_cleanup" => Self::InvitationCleaned,
            "core.person_deactivate" => Self::PersonDeactivated,
            "core.person_erase" => Self::PersonErased,
            "core.person_hold_set" => Self::PersonHoldChanged,
            "core.retention_save" => Self::RetentionSaved,
            "core.processing_activity_save" => Self::ProcessingActivitySaved,
            "core.processing_activity_export" => Self::ProcessingRegisterExported,
            "core.breach_record" => Self::BreachRecorded,
            "core.breach_revise" => Self::BreachRevised,
            "core.breach_export" => Self::BreachRegisterExported,
            "core.dpia_record" => Self::DpiaRecorded,
            "core.dpia_revise" => Self::DpiaRevised,
            "core.dpia_export" => Self::DpiaRegisterExported,
            "core.role_save" => Self::RoleSaved,
            "core.role_assign" => Self::RoleAssigned,
            "core.group_save" => Self::GroupSaved,
            "core.group_member_set" => Self::GroupMemberChanged,
            "core.view_as" => Self::ViewedAs,
            "core.plugin_toggle" => Self::PluginToggled,
            "core.plugin_role_set" => Self::PluginRoleChanged,
            "core.brand_update" => Self::BrandUpdated,
            _ => Self::Unknown,
        }
    }
}

/// One reference-only activity entry.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct ActivityEntry {
    pub id: Uuid,
    pub actor: ActorRef,
    pub action: ActivityAction,
    pub subject: Uuid,
    pub occurred_at: String,
}

/// One bounded page of activity references and the cursor for older entries.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct ActivityPage {
    pub items: Vec<ActivityEntry>,
    pub next_before: Option<Uuid>,
}

/// Read one bounded page of the caller company's activity references (owner only).
///
/// Ordered newest-first by `(at DESC, id DESC)`. Never reads values, snapshots,
/// names, free text or event payloads, and writes no audit entry.
pub async fn list(ctx: &Ctx<'_>, query: ActivityQuery) -> Result<ActivityPage, ActionError> {
    query.validate()?;
    let limit = query.limit.unwrap_or(DEFAULT_LIMIT);
    let fetch_limit = i64::try_from(limit + 1).map_err(|_| ActionError::Invalid)?;

    let mut tx = ctx.pool.begin().await?;
    let access = authorize_read(ctx, "core", "superadmin", &mut tx).await?;
    if access.scope != Scope::All {
        return Err(ActionError::Denied);
    }

    let company_id = sqlx::query_scalar!(
        "SELECT company_id FROM person WHERE id=$1 AND status='active' AND anonymized_at IS NULL",
        access.actor
    )
    .fetch_optional(&mut *tx)
    .await?
    .ok_or(ActionError::Denied)?;

    if let Some(cursor_id) = query.before {
        let visible_anchor = sqlx::query_scalar!(
            r#"
            SELECT 1 AS "present!"
            FROM audit_entry a
            LEFT JOIN person actor_p ON actor_p.id = a.actor
            LEFT JOIN person subject_p ON subject_p.id = a.subject
            WHERE a.id = $1
              AND (
                  (a.actor IS NOT NULL AND actor_p.company_id = $2
                   AND (subject_p.id IS NULL OR subject_p.company_id = $2))
                  OR
                  (a.actor IS NULL AND (subject_p.company_id = $2 OR a.subject = $2))
              )
            "#,
            cursor_id,
            company_id
        )
        .fetch_optional(&mut *tx)
        .await?;
        if visible_anchor.is_none() {
            return Err(ActionError::NotFound);
        }
    }

    let rows = sqlx::query!(
        r#"
        SELECT a.id,
               a.actor,
               a.action,
               a.subject,
               to_char(a.at AT TIME ZONE 'UTC', 'YYYY-MM-DD"T"HH24:MI:SS.US"Z"') AS "occurred_at!"
        FROM audit_entry a
        LEFT JOIN person actor_p ON actor_p.id = a.actor
        LEFT JOIN person subject_p ON subject_p.id = a.subject
        WHERE (
            (a.actor IS NOT NULL AND actor_p.company_id = $1
             AND (subject_p.id IS NULL OR subject_p.company_id = $1))
            OR
            (a.actor IS NULL AND (subject_p.company_id = $1 OR a.subject = $1))
        )
        AND (
            $2::uuid IS NULL
            OR (a.at, a.id) < (
                (SELECT anchor.at FROM audit_entry anchor WHERE anchor.id = $2::uuid),
                $2::uuid
            )
        )
        ORDER BY a.at DESC, a.id DESC
        LIMIT $3
        "#,
        company_id,
        query.before,
        fetch_limit
    )
    .fetch_all(&mut *tx)
    .await?;
    tx.commit().await?;

    let has_more = rows.len() > limit;
    let items: Vec<ActivityEntry> = rows
        .into_iter()
        .take(limit)
        .map(|row| ActivityEntry {
            id: row.id,
            actor: row.actor.map_or(ActorRef::System, ActorRef::Person),
            action: ActivityAction::from_action_name(&row.action),
            subject: row.subject,
            occurred_at: row.occurred_at,
        })
        .collect();
    let next_before = if has_more {
        items.last().map(|entry| entry.id)
    } else {
        None
    };

    Ok(ActivityPage { items, next_before })
}
