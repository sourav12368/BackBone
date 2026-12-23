//! Narrow authority for scheduled work (decisions 0033 and 0037).
//!
//! A scheduled action runs as the person who delegated it, with that person's grants and
//! scope as they are at the moment it runs. No session exists on this path and no HTTP input
//! can reach it. Only the two operations named in decision 0033 may run this way.

use super::*;

/// The only actions that may declare [`AuthorityKind::Scheduled`] (decision 0033).
pub const SCHEDULED_ACTIONS: [&str; 2] =
    ["my_work.duty_occurrence", "projects.task_create_scheduled"];

/// A live, persisted delegation. Only this module builds one, from a stored row, so a caller
/// cannot invent one. The runner reloads the row and refuses unless it still matches.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Delegation {
    id: Uuid,
    company_id: Uuid,
    delegator: Uuid,
    plugin: String,
    subject: Uuid,
    revision: i32,
    project: Uuid,
    assignee: Uuid,
}

impl Delegation {
    pub fn id(&self) -> Uuid {
        self.id
    }
    pub fn company_id(&self) -> Uuid {
        self.company_id
    }
    pub fn delegator(&self) -> Uuid {
        self.delegator
    }
    pub fn plugin(&self) -> &str {
        &self.plugin
    }
    pub fn subject(&self) -> Uuid {
        self.subject
    }
    pub fn revision(&self) -> i32 {
        self.revision
    }
    pub fn project(&self) -> Uuid {
        self.project
    }
    pub fn assignee(&self) -> Uuid {
        self.assignee
    }

    /// The live delegation for one subject, if any. The scheduling plugin compares its own
    /// current revision, project and assignee with this before running anything.
    pub async fn live(
        pool: &PgPool,
        plugin: &str,
        subject: Uuid,
    ) -> Result<Option<Self>, ActionError> {
        let row = sqlx::query!(
            "SELECT id, company_id, delegator, plugin, subject, revision, project_id, assignee_id
             FROM scheduler_delegation
             WHERE plugin = $1 AND subject = $2 AND revoked_at IS NULL",
            plugin,
            subject
        )
        .fetch_optional(pool)
        .await?;
        Ok(row.map(|r| Self {
            id: r.id,
            company_id: r.company_id,
            delegator: r.delegator,
            plugin: r.plugin,
            subject: r.subject,
            revision: r.revision,
            project: r.project_id,
            assignee: r.assignee_id,
        }))
    }
}

/// A person with a live session says that `subject` may act as them. Any earlier delegation
/// for the same subject is revoked first. The scheduling plugin calls this from its own
/// authorised action, so the explicit choice and the write share one transaction.
pub async fn delegate(
    access: &Access,
    tx: &mut Tx<'_>,
    plugin: &str,
    subject: Uuid,
    revision: i32,
    project: Uuid,
    assignee: Uuid,
) -> Result<Uuid, ActionError> {
    if access.session_id.is_none() || access.consumer.is_some() || access.actor.is_nil() {
        return Err(ActionError::Denied);
    }
    if revision < 1 || subject.is_nil() || project.is_nil() || assignee.is_nil() {
        return Err(ActionError::Invalid);
    }
    if !crate::plugin::registry()
        .map_err(|_| ActionError::Storage)?
        .contains_key(plugin)
    {
        return Err(ActionError::Invalid);
    }
    let company = access.company_id(tx).await?;
    let same_company = sqlx::query_scalar!(
        r#"SELECT EXISTS(SELECT 1 FROM person
           WHERE id=$1 AND company_id=$2 AND status='active' AND anonymized_at IS NULL) AS "ok!""#,
        assignee,
        company
    )
    .fetch_one(&mut **tx)
    .await?;
    if !same_company {
        return Err(ActionError::NotFound);
    }
    revoke(access, tx, plugin, subject).await?;
    let id = Uuid::now_v7();
    sqlx::query!(
        "INSERT INTO scheduler_delegation
            (id, created_by, company_id, delegator, plugin, subject, revision, project_id, assignee_id)
         VALUES ($1, $2, $3, $2, $4, $5, $6, $7, $8)",
        id,
        access.actor,
        company,
        plugin,
        subject,
        revision,
        project,
        assignee
    )
    .execute(&mut **tx)
    .await?;
    Ok(id)
}

/// Revoke the live delegation of a subject in the caller's company, if there is one.
/// Call it in the same transaction as any change that alters what the subject does.
pub async fn revoke(
    access: &Access,
    tx: &mut Tx<'_>,
    plugin: &str,
    subject: Uuid,
) -> Result<bool, ActionError> {
    if access.session_id.is_none() || access.consumer.is_some() || access.actor.is_nil() {
        return Err(ActionError::Denied);
    }
    let company = access.company_id(tx).await?;
    let revoked = sqlx::query!(
        "UPDATE scheduler_delegation SET revoked_at = clock_timestamp()
         WHERE plugin = $1 AND subject = $2 AND company_id = $3 AND revoked_at IS NULL",
        plugin,
        subject,
        company
    )
    .execute(&mut **tx)
    .await?;
    Ok(revoked.rows_affected() > 0)
}

/// Resolve the delegator's access for one scheduled run, inside the run's transaction.
pub(super) async fn authorize_dispatch(
    action_name: &str,
    capability: &str,
    delegation: &Delegation,
    tx: &mut Tx<'_>,
) -> Result<Access, ActionError> {
    if !SCHEDULED_ACTIONS.contains(&action_name) {
        return Err(ActionError::Denied);
    }
    let (action_plugin, _) = action_name.split_once('.').ok_or(ActionError::Invalid)?;
    // The row must still be live and exactly what the caller holds: a duty that was edited
    // after the go-ahead has a newer revision, and a revoked go-ahead has no live row.
    let row = sqlx::query!(
        "SELECT id, company_id, delegator, plugin, subject, revision, project_id, assignee_id
         FROM scheduler_delegation WHERE id = $1 AND revoked_at IS NULL FOR SHARE",
        delegation.id
    )
    .fetch_optional(&mut **tx)
    .await?
    .ok_or(ActionError::Denied)?;
    if row.company_id != delegation.company_id
        || row.delegator != delegation.delegator
        || row.plugin != delegation.plugin
        || row.subject != delegation.subject
        || row.revision != delegation.revision
        || row.project_id != delegation.project
        || row.assignee_id != delegation.assignee
    {
        return Err(ActionError::Denied);
    }
    // The scheduling plugin, the plugin that owns the action and every plugin the two
    // permitted operations belong to must be on, so switching either side off stops the run.
    require_plugin_enabled(&row.plugin, tx).await?;
    require_plugin_enabled(action_plugin, tx).await?;
    for name in SCHEDULED_ACTIONS {
        if let Some((plugin, _)) = name.split_once('.') {
            require_plugin_enabled(plugin, tx).await?;
        }
    }
    let found = sqlx::query!(
        r#"
        SELECT p.id,
            CASE WHEN EXISTS (
                SELECT 1 FROM person_role pr JOIN role r ON r.id=pr.role_id
                WHERE pr.person_id=p.id AND r.superadmin
            ) THEN 'all'
            WHEN EXISTS (
                SELECT 1 FROM person_capability c WHERE c.person_id=p.id AND c.scope='off'
                AND (c.capability=$2 OR ($3 <> 'core' AND c.capability=$3 || '.view'))
            ) THEN 'off'
            ELSE COALESCE((
                SELECT c.scope FROM person_capability c
                WHERE c.person_id=p.id AND c.capability=$2 AND $2 <> 'superadmin'
                ORDER BY CASE c.scope WHEN 'all' THEN 1 WHEN 'team' THEN 2 ELSE 3 END LIMIT 1
            ),'off') END AS "scope!"
        FROM person p
        WHERE p.id=$1 AND p.company_id=$4 AND p.status='active' AND p.anonymized_at IS NULL
        FOR SHARE OF p"#,
        row.delegator,
        capability,
        action_plugin,
        row.company_id
    )
    .fetch_optional(&mut **tx)
    .await?
    .ok_or(ActionError::Denied)?;
    Ok(Access {
        actor: found.id,
        scope: parse_scope(found.scope.as_str())?,
        session_id: None,
        consumer: None,
        signed_source: None,
    })
}
