use serde::{Serialize, de::DeserializeOwned};
use sqlx::{PgPool, Postgres, Transaction};
use uuid::Uuid;

pub mod activity;
pub mod brand;
pub mod breach;
mod breach_pdf;
pub mod consent;
mod deactivate;
pub mod deliveries;
pub mod dpia;
pub mod erase;
pub mod events;
pub mod files;
pub mod gdpr;
pub mod groups;
pub mod install;
pub mod intake;
pub mod invitation;
pub mod outbox;
pub mod people;
pub mod plugins;
pub mod processing;
pub mod reset;
pub mod retention;
pub mod role_plugins;
pub mod roles;
pub mod scheduler;
pub mod sessions;
pub mod system;
pub mod view_as;
pub use deactivate::Deactivate;
pub use erase::{Erase, SetHold};
pub use events::{ActionEvent, EventPayload, EventPayloadError, TaskEventPayload, TaskReferenceV1};

pub type Tx<'a> = Transaction<'a, Postgres>;

#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum ActionError {
    #[error("action.invalid")]
    Invalid,
    #[error("action.denied")]
    Denied,
    #[error("action.plugin_disabled")]
    PluginDisabled,
    #[error("action.dependencies")]
    Dependencies(Vec<String>),
    #[error("action.not_found")]
    NotFound,
    #[error("action.too_large")]
    TooLarge,
    #[error("action.conflict")]
    Conflict,
    #[error("action.confirmation")]
    Confirmation,
    #[error("action.reason")]
    Reason,
    #[error("action.step_up")]
    StepUp,
    #[error("action.held")]
    Held,
    #[error("action.retention")]
    Retention(String),
    #[error("action.storage")]
    Storage,
    /// A plugin's own plain reason for refusing a posted form, as a label key the shared
    /// refusal page shows instead of the generic one. The page answers 400, so it is for
    /// "check what you entered" cases, never for permission refusals.
    #[error("action.refused")]
    Refused(&'static str),
}

/// Which entry point may run an action.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AuthorityKind {
    /// A live session; `CAPABILITY` and its scope decide access.
    Session,
    /// A live session limited to the caller's own records; `CAPABILITY` is `self`.
    SelfSession,
    /// The password-reset system actor.
    ResetSystem,
    /// Narrow authority for background event fan-out and delivery leasing.
    EventWorker,
    /// Narrow authority for a registered event consumer holding an active delivery lease.
    EventConsumer,
    /// A recurring duty acting as the person who delegated it (decision 0037).
    Scheduled,
    /// Background work for the whole install, run by the system actor. Only the actions
    /// named in [`system::SYSTEM_ACTIONS`] may use it, and each derives its company from
    /// the rows it works on, never from the caller (decision 0046).
    System,
    /// A request signed by a connected intake source, acting as the person who connected it
    /// (decision 0043).
    SignedSource,
    /// A person proved by a reset code and a fresh authenticator code.
    ResetVerified,
    Invitation,
    /// First-run install for an empty company.
    Install,
    /// A person proved by password and authenticator code, before a session exists.
    Credentials,
    /// The session being ended, resolved from its own token.
    Revoke,
}

impl From<sqlx::Error> for ActionError {
    fn from(_: sqlx::Error) -> Self {
        Self::Storage
    }
}

pub struct Ctx<'a> {
    pub pool: &'a PgPool,
    pub session_hash: &'a [u8; 32],
}

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Scope {
    Own,
    Team,
    All,
}

/// Maximum number of staff IDs checked in a single [`Access::managed_staff`] call.
pub const MAX_MANAGED_STAFF_IDS: usize = 200;

/// Current company-local calendar date and configured ISO week start.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct CompanyDates {
    /// Current calendar date (`YYYY-MM-DD`) in the company's timezone.
    pub today: String,
    /// Configured ISO week start (`1` = Monday .. `7` = Sunday).
    pub week_start: u8,
}

pub struct Access {
    pub actor: Uuid,
    pub scope: Scope,
    session_id: Option<Uuid>,
    consumer: Option<deliveries::ConsumerLease>,
    signed_source: Option<Uuid>,
}

pub struct Event {
    pub kind: &'static str,
    pub subject: Uuid,
}

pub trait Validate {
    fn validate(&self) -> Result<(), ActionError>;
}

pub trait Action {
    const NAME: &'static str;
    const CAPABILITY: &'static str;
    /// How the runner establishes who is calling. Declared, never inferred from the name.
    const AUTHORITY: AuthorityKind;
    const CHANGES_ACCESS: bool;
    type Input: Validate;
    type Output: Serialize;

    fn authorize(
        access: &Access,
        input: &Self::Input,
        tx: &mut Tx<'_>,
    ) -> impl Future<Output = Result<Scope, ActionError>> + Send;
    fn execute(
        access: &Access,
        input: Self::Input,
        tx: &mut Tx<'_>,
    ) -> impl Future<Output = Result<(Self::Output, Vec<Event>), ActionError>> + Send;
    fn execute_events(
        access: &Access,
        input: Self::Input,
        tx: &mut Tx<'_>,
    ) -> impl Future<Output = Result<(Self::Output, Vec<ActionEvent>), ActionError>> + Send {
        let fut = Self::execute(access, input, tx);
        async move {
            let (output, events) = fut.await?;
            Ok((
                output,
                events
                    .into_iter()
                    .map(|event| ActionEvent::legacy(event.kind, event.subject))
                    .collect(),
            ))
        }
    }
    fn audit_subject(_access: &Access, _input: &Self::Input) -> Option<Uuid> {
        None
    }
}

async fn lock(exclusive: bool, tx: &mut Tx<'_>) -> Result<(), ActionError> {
    // The next statement must see changes committed while we waited for the lock.
    sqlx::query!("SET TRANSACTION ISOLATION LEVEL READ COMMITTED")
        .execute(&mut **tx)
        .await?;
    if exclusive {
        sqlx::query!("SELECT 1 AS locked FROM pg_advisory_xact_lock(1)")
            .fetch_one(&mut **tx)
            .await?;
    } else {
        sqlx::query!("SELECT 1 AS locked FROM pg_advisory_xact_lock_shared(1)")
            .fetch_one(&mut **tx)
            .await?;
    }
    Ok(())
}

pub(crate) async fn require_plugin_enabled(
    plugin: &str,
    tx: &mut Tx<'_>,
) -> Result<(), ActionError> {
    if plugin != "core"
        && !sqlx::query_scalar!("SELECT enabled FROM plugin_state WHERE plugin = $1", plugin)
            .fetch_optional(&mut **tx)
            .await?
            .unwrap_or(false)
    {
        return Err(ActionError::PluginDisabled);
    }
    Ok(())
}

fn parse_scope(scope: &str) -> Result<Scope, ActionError> {
    match scope {
        "all" => Ok(Scope::All),
        "team" => Ok(Scope::Team),
        "own" => Ok(Scope::Own),
        _ => Err(ActionError::Denied),
    }
}

/// Tell the database which company the caller acts for, so the row-level security policies on
/// pay and personal tables (decision 0048) show only that company's rows. The setting lasts for
/// this transaction only. A caller with no company (the worker's own passes, a reset) sets it
/// to nothing, and those tables then show no rows to it.
pub(crate) async fn bind_row_security(access: &Access, tx: &mut Tx<'_>) -> Result<(), ActionError> {
    let company = access
        .company_id(tx)
        .await
        .map(|id| id.to_string())
        .unwrap_or_default();
    sqlx::query("SELECT set_config('app.company', $1, true)")
        .bind(company)
        .execute(&mut **tx)
        .await?;
    Ok(())
}

async fn access(
    plugin: &str,
    capability: &str,
    ctx: &Ctx<'_>,
    tx: &mut Tx<'_>,
) -> Result<Access, ActionError> {
    require_plugin_enabled(plugin, tx).await?;

    let row = sqlx::query!(
        r#"
        SELECT p.id, s.id AS session_id,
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
        FROM session s JOIN person p ON p.id=s.person_id
        WHERE s.token_hash=$1 AND s.expires_at>clock_timestamp() AND p.status='active'
        FOR SHARE OF s"#,
        &ctx.session_hash[..],
        capability,
        plugin
    )
    .fetch_optional(&mut **tx)
    .await?
    .ok_or(ActionError::Denied)?;
    let scope = parse_scope(row.scope.as_str())?;
    Ok(Access {
        actor: row.id,
        scope,
        session_id: Some(row.session_id),
        consumer: None,
        signed_source: None,
    })
}

impl Access {
    /// Active delivery lease when dispatched under [`AuthorityKind::EventConsumer`].
    pub fn consumer(&self) -> Option<&deliveries::ConsumerLease> {
        self.consumer.as_ref()
    }

    /// Derive the caller's company from their active, non-erased person record,
    /// or from the verified delivery lease for [`AuthorityKind::EventConsumer`].
    pub async fn company_id(&self, tx: &mut Tx<'_>) -> Result<Uuid, ActionError> {
        if let Some(consumer) = &self.consumer
            && self.actor == deliveries::EVENT_WORKER
        {
            return Ok(consumer.company_id());
        }
        sqlx::query_scalar!(
            "SELECT company_id FROM person WHERE id=$1 AND status='active' AND anonymized_at IS NULL",
            self.actor
        )
        .fetch_optional(&mut **tx)
        .await?
        .ok_or(ActionError::Denied)
    }

    /// The scope this actor holds for `capability` right now, read from current grants and
    /// never from anything a caller passes in (decision 0041). A plugin that is switched off,
    /// an inactive or erased person, a capability or its plugin's `.view` set to off, and a
    /// missing grant are all `Denied` or `PluginDisabled`.
    pub async fn scope_for(&self, capability: &str, tx: &mut Tx<'_>) -> Result<Scope, ActionError> {
        let company = self.company_id(tx).await?;
        Self::scope_of(self.actor, company, capability, tx).await
    }

    /// The same rule for another person of `company`, for work done on their behalf (a digest
    /// counts what its reader may see, decision 0046). It is the one definition of a person's
    /// scope, so the two callers cannot drift.
    pub async fn scope_of(
        person: Uuid,
        company: Uuid,
        capability: &str,
        tx: &mut Tx<'_>,
    ) -> Result<Scope, ActionError> {
        let (plugin, _) = capability.split_once('.').ok_or(ActionError::Invalid)?;
        require_plugin_enabled(plugin, tx).await?;
        let scope = sqlx::query_scalar!(
            r#"
            SELECT CASE WHEN EXISTS (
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
            person,
            capability,
            plugin,
            company
        )
        .fetch_optional(&mut **tx)
        .await?
        .ok_or(ActionError::Denied)?;
        parse_scope(scope.as_str())
    }

    /// The same caller, with the scope they hold for `capability` instead of the scope they
    /// were dispatched with. Used by cross-plugin calls, which run under the caller's own
    /// authority but are checked against the called plugin's grant (decision 0041).
    pub async fn narrowed_to(
        &self,
        capability: &str,
        tx: &mut Tx<'_>,
    ) -> Result<Access, ActionError> {
        let scope = self.scope_for(capability, tx).await?;
        Ok(Access {
            actor: self.actor,
            scope,
            session_id: self.session_id,
            consumer: self.consumer.clone(),
            signed_source: self.signed_source,
        })
    }

    /// The access `creator` holds for `capability` right now, for a rule that runs as them
    /// (decision 0042). Only the event worker may ask, and a consumer's lease must be for the
    /// same company. The scope is read from the creator's current grants, never from the rule,
    /// so a creator who lost the grant, was deactivated, left the company or whose plugin is
    /// switched off is refused and nothing runs.
    pub async fn acting_for_rule(
        &self,
        company: Uuid,
        creator: Uuid,
        capability: &str,
        tx: &mut Tx<'_>,
    ) -> Result<Access, ActionError> {
        if self.actor != deliveries::EVENT_WORKER || creator.is_nil() || company.is_nil() {
            return Err(ActionError::Denied);
        }
        if let Some(lease) = &self.consumer
            && lease.company_id() != company
        {
            return Err(ActionError::Denied);
        }
        let probe = Access {
            actor: creator,
            scope: Scope::Own,
            session_id: None,
            consumer: None,
            signed_source: None,
        };
        if probe.company_id(tx).await? != company {
            return Err(ActionError::Denied);
        }
        let scope = probe.scope_for(capability, tx).await?;
        Ok(Access { scope, ..probe })
    }

    /// Resolve the current company-local calendar date and ISO week start inside
    /// the caller's transaction, deriving the company from the verified authority.
    pub async fn company_dates(&self, tx: &mut Tx<'_>) -> Result<CompanyDates, ActionError> {
        let company_id = self.company_id(tx).await?;
        let row = sqlx::query!(
            r#"
            SELECT to_char((now() AT TIME ZONE timezone)::date, 'YYYY-MM-DD') AS "today!",
                   week_start
            FROM company
            WHERE id = $1
            "#,
            company_id
        )
        .fetch_optional(&mut **tx)
        .await?
        .ok_or(ActionError::Denied)?;
        if crate::dates::parse(&row.today).is_none() {
            return Err(ActionError::Invalid);
        }
        let week_start = u8::try_from(row.week_start)
            .ok()
            .filter(|&w| (1..=7).contains(&w))
            .ok_or(ActionError::Invalid)?;
        Ok(CompanyDates {
            today: row.today,
            week_start,
        })
    }

    /// Resolve which of the supplied staff IDs are active, non-erased members of
    /// active teams actually managed by the authenticated actor in the same
    /// company.
    ///
    /// Enforces live `my_work` plugin state and `my_work.team` authorization
    /// (`team` or `all` scope) inside the caller's transaction, with no
    /// shared-team fallback, no `all`-scope bypass, no self-inclusion, and no
    /// client-supplied manager ID. Returns deduplicated verified IDs only.
    pub async fn managed_staff(
        &self,
        staff_ids: &[Uuid],
        tx: &mut Tx<'_>,
    ) -> Result<Vec<Uuid>, ActionError> {
        if staff_ids.len() > MAX_MANAGED_STAFF_IDS || staff_ids.iter().any(Uuid::is_nil) {
            return Err(ActionError::Invalid);
        }
        if self.consumer.is_some() || self.actor.is_nil() {
            return Err(ActionError::Denied);
        }
        if !sqlx::query_scalar!("SELECT enabled FROM plugin_state WHERE plugin = 'my_work'")
            .fetch_optional(&mut **tx)
            .await?
            .unwrap_or(false)
        {
            return Err(ActionError::PluginDisabled);
        }
        if self.scope == Scope::Own {
            return Err(ActionError::Denied);
        }
        let auth = sqlx::query!(
            r#"
            SELECT p.company_id,
                CASE WHEN EXISTS (
                    SELECT 1 FROM person_role pr JOIN role r ON r.id = pr.role_id
                    WHERE pr.person_id = p.id AND r.superadmin
                ) THEN 'all'
                WHEN EXISTS (
                    SELECT 1 FROM person_capability c
                    WHERE c.person_id = p.id AND c.scope = 'off'
                      AND (c.capability = 'my_work.team' OR c.capability = 'my_work.view')
                ) THEN 'off'
                ELSE COALESCE((
                    SELECT c.scope FROM person_capability c
                    WHERE c.person_id = p.id AND c.capability = 'my_work.team'
                    ORDER BY CASE c.scope WHEN 'all' THEN 1 WHEN 'team' THEN 2 ELSE 3 END
                    LIMIT 1
                ), 'off') END AS "scope!"
            FROM person p
            WHERE p.id = $1
              AND p.status = 'active'
              AND p.anonymized_at IS NULL
            "#,
            self.actor
        )
        .fetch_optional(&mut **tx)
        .await?
        .ok_or(ActionError::Denied)?;
        if !matches!(auth.scope.as_str(), "team" | "all") {
            return Err(ActionError::Denied);
        }
        if staff_ids.is_empty() {
            return Ok(Vec::new());
        }
        Ok(sqlx::query_scalar!(
            r#"
            SELECT DISTINCT p.id
            FROM team t
            JOIN team_member tm ON tm.team_id = t.id
            JOIN person p ON p.id = tm.person_id
            WHERE NOT t.archived
              AND t.manager_id = $1
              AND p.id = ANY($2::uuid[])
              AND p.id <> $1
              AND p.company_id = $3
              AND p.status = 'active'
              AND p.anonymized_at IS NULL
            ORDER BY p.id ASC
            "#,
            self.actor,
            staff_ids,
            auth.company_id
        )
        .fetch_all(&mut **tx)
        .await?)
    }

    /// Verify inside the caller's transaction that an already session-authorised
    /// [`Access`] holds live `projects.view` (`All` scope) for that exact initiating
    /// session and actor, with the `projects` plugin enabled and an active, non-erased
    /// company binding.
    ///
    /// Returns the verified company ID without mutating or escalating [`Access`].
    pub async fn verify_projects_view_all(&self, tx: &mut Tx<'_>) -> Result<Uuid, ActionError> {
        let Some(session_id) = self.session_id.filter(|id| !id.is_nil()) else {
            return Err(ActionError::Denied);
        };
        if self.consumer.is_some() || self.actor.is_nil() {
            return Err(ActionError::Denied);
        }
        require_plugin_enabled("projects", tx).await?;
        let row = sqlx::query!(
            r#"
            SELECT p.company_id,
                CASE WHEN EXISTS (
                    SELECT 1 FROM person_role pr JOIN role r ON r.id = pr.role_id
                    WHERE pr.person_id = p.id AND r.superadmin
                ) THEN 'all'
                WHEN EXISTS (
                    SELECT 1 FROM person_capability c
                    WHERE c.person_id = p.id
                      AND c.scope = 'off'
                      AND c.capability = 'projects.view'
                ) THEN 'off'
                ELSE COALESCE((
                    SELECT c.scope FROM person_capability c
                    WHERE c.person_id = p.id AND c.capability = 'projects.view'
                    ORDER BY CASE c.scope WHEN 'all' THEN 1 WHEN 'team' THEN 2 ELSE 3 END
                    LIMIT 1
                ), 'off') END AS "scope!"
            FROM session s
            JOIN person p ON p.id = s.person_id
            JOIN company co ON co.id = p.company_id
            WHERE s.id = $1
              AND p.id = $2
              AND s.expires_at > clock_timestamp()
              AND p.status = 'active'
              AND p.anonymized_at IS NULL
            "#,
            session_id,
            self.actor
        )
        .fetch_optional(&mut **tx)
        .await?
        .ok_or(ActionError::Denied)?;
        if parse_scope(row.scope.as_str())? != Scope::All {
            return Err(ActionError::Denied);
        }
        Ok(row.company_id)
    }

    pub async fn covers(&self, owner: Uuid, tx: &mut Tx<'_>) -> Result<bool, ActionError> {
        if self.actor == owner || self.scope == Scope::All {
            return Ok(true);
        }
        if self.scope == Scope::Own {
            return Ok(false);
        }
        Ok(sqlx::query_scalar!(
            r#"SELECT EXISTS(
            SELECT 1 FROM active_team_member a JOIN active_team_member b USING(team_id)
            WHERE a.person_id=$1 AND b.person_id=$2
        ) AS "shared!""#,
            self.actor,
            owner
        )
        .fetch_one(&mut **tx)
        .await?)
    }
}

/// Resolve permissions inside the caller's query transaction, before fetching any records.
pub async fn authorize_read(
    ctx: &Ctx<'_>,
    plugin: &str,
    capability: &str,
    tx: &mut Tx<'_>,
) -> Result<Access, ActionError> {
    lock(false, tx).await?;
    let access = access(plugin, capability, ctx, tx).await?;
    bind_row_security(&access, tx).await?;
    Ok(access)
}

/// Resolve the caller from a live session, for reads limited to their own records.
pub(crate) async fn self_actor(ctx: &Ctx<'_>, tx: &mut Tx<'_>) -> Result<Uuid, ActionError> {
    sqlx::query_scalar::<_, Uuid>(
        "SELECT p.id FROM session s JOIN person p ON p.id=s.person_id
         WHERE s.token_hash=$1 AND s.expires_at>clock_timestamp() AND p.status='active'
         FOR SHARE OF s",
    )
    .bind(&ctx.session_hash[..])
    .fetch_optional(&mut **tx)
    .await?
    .ok_or(ActionError::Denied)
}

/// The signed-in person's own id, for screens that fill a form for "me". `Denied` without a
/// live session.
pub async fn current_person(ctx: &Ctx<'_>) -> Result<Uuid, ActionError> {
    let mut tx = ctx.pool.begin().await?;
    let id = self_actor(ctx, &mut tx).await?;
    tx.commit().await?;
    Ok(id)
}

pub async fn run<A: Action>(ctx: &Ctx<'_>, input: A::Input) -> Result<A::Output, ActionError>
where
    A::Input: DeserializeOwned,
{
    dispatch::<A>(ctx.pool, Authority::Session(ctx), input).await
}

/// Run a consumer action under the narrow [`AuthorityKind::EventConsumer`] authority
/// bound to an active delivery lease.
pub async fn run_consumer<A: Action>(
    pool: &PgPool,
    lease: &deliveries::ConsumerLease,
    input: A::Input,
) -> Result<A::Output, ActionError>
where
    A::Input: DeserializeOwned,
{
    dispatch::<A>(pool, Authority::EventConsumer(lease), input).await
}

/// Run an action under the narrow [`AuthorityKind::EventWorker`] authority, for the worker's own
/// scheduled passes. No person and no lease is involved, so the action must take everything it
/// needs from its input and check it, and may act for a person only through
/// [`Access::acting_for_rule`].
pub async fn run_worker<A: Action>(pool: &PgPool, input: A::Input) -> Result<A::Output, ActionError>
where
    A::Input: DeserializeOwned,
{
    dispatch::<A>(pool, Authority::EventWorker, input).await
}

/// Run a background action as the system actor. Only the operations named in
/// [`system::SYSTEM_ACTIONS`] may run this way, and only for an enabled plugin.
pub async fn run_system<A: Action>(pool: &PgPool, input: A::Input) -> Result<A::Output, ActionError>
where
    A::Input: DeserializeOwned,
{
    dispatch::<A>(pool, Authority::System, input).await
}

/// Run a scheduled action as the person who delegated it. Only the operations named in
/// [`scheduler::SCHEDULED_ACTIONS`] may run this way, and only with a delegation that is
/// still live, unchanged and held by an active person who still holds the grant.
pub async fn run_scheduled<A: Action>(
    pool: &PgPool,
    delegation: &scheduler::Delegation,
    input: A::Input,
) -> Result<A::Output, ActionError>
where
    A::Input: DeserializeOwned,
{
    dispatch::<A>(pool, Authority::Scheduled(delegation), input).await
}

#[derive(Clone, Copy)]
enum Authority<'a> {
    ResetSystem,
    EventWorker,
    EventConsumer(&'a deliveries::ConsumerLease),
    Scheduled(&'a scheduler::Delegation),
    SignedSource(&'a intake::Verified),
    System,
    ResetVerified(Uuid),
    Invitation(Uuid),
    Session(&'a Ctx<'a>),
    Install(Uuid),
    Credentials(Uuid),
    Revoke(&'a [u8; 32]),
}

async fn dispatch<A: Action>(
    pool: &PgPool,
    authority: Authority<'_>,
    input: A::Input,
) -> Result<A::Output, ActionError> {
    let mut tx = pool.begin().await?;
    input.validate()?;
    lock(A::CHANGES_ACCESS, &mut tx).await?;
    let system = matches!(
        authority,
        Authority::ResetSystem
            | Authority::EventWorker
            | Authority::EventConsumer(_)
            | Authority::System
    );
    let mut actor = match (authority, A::AUTHORITY) {
        (Authority::ResetSystem, AuthorityKind::ResetSystem) => Access {
            actor: reset::SYSTEM,
            scope: Scope::Own,
            session_id: None,
            consumer: None,
            signed_source: None,
        },
        (Authority::EventWorker, AuthorityKind::EventWorker) => Access {
            actor: deliveries::EVENT_WORKER,
            scope: Scope::Own,
            session_id: None,
            consumer: None,
            signed_source: None,
        },
        (Authority::EventConsumer(lease), AuthorityKind::EventConsumer) => {
            deliveries::authorize_consumer_dispatch(A::NAME, lease, &mut tx).await?;
            Access {
                actor: deliveries::EVENT_WORKER,
                scope: Scope::Own,
                session_id: None,
                consumer: Some(lease.clone()),
                signed_source: None,
            }
        }
        (Authority::Scheduled(delegation), AuthorityKind::Scheduled) => {
            scheduler::authorize_dispatch(A::NAME, A::CAPABILITY, delegation, &mut tx).await?
        }
        (Authority::System, AuthorityKind::System) => {
            system::authorize_dispatch(A::NAME, &mut tx).await?
        }
        (Authority::SignedSource(verified), AuthorityKind::SignedSource) => {
            intake::authorize_dispatch(A::NAME, A::CAPABILITY, verified, &mut tx).await?
        }
        (Authority::Invitation(actor), AuthorityKind::Invitation)
        | (Authority::ResetVerified(actor), AuthorityKind::ResetVerified) => Access {
            actor,
            scope: Scope::Own,
            session_id: None,
            consumer: None,
            signed_source: None,
        },
        (Authority::Session(ctx), AuthorityKind::SelfSession) => Access {
            actor: self_actor(ctx, &mut tx).await?,
            scope: Scope::Own,
            session_id: None,
            consumer: None,
            signed_source: None,
        },
        (Authority::Session(ctx), AuthorityKind::Session) => {
            let (plugin, _) = A::NAME.split_once('.').ok_or(ActionError::Invalid)?;
            access(plugin, A::CAPABILITY, ctx, &mut tx).await?
        }
        (Authority::Install(actor), AuthorityKind::Install) => Access {
            actor,
            scope: Scope::All,
            session_id: None,
            consumer: None,
            signed_source: None,
        },
        (Authority::Credentials(actor), AuthorityKind::Credentials) => Access {
            actor,
            scope: Scope::Own,
            session_id: None,
            consumer: None,
            signed_source: None,
        },
        (Authority::Revoke(hash), AuthorityKind::Revoke) => {
            let actor = sqlx::query_scalar!("SELECT person_id FROM session WHERE token_hash=$1 AND expires_at > clock_timestamp() FOR UPDATE", &hash[..])
                .fetch_optional(&mut *tx).await?.ok_or(ActionError::Denied)?;
            Access {
                actor,
                scope: Scope::Own,
                session_id: None,
                consumer: None,
                signed_source: None,
            }
        }
        _ => return Err(ActionError::Denied),
    };
    bind_row_security(&actor, &mut tx).await?;
    let requested = A::authorize(&actor, &input, &mut tx).await?;
    if requested > actor.scope {
        return Err(ActionError::Denied);
    }
    actor.scope = requested;
    let planned_subject = A::audit_subject(&actor, &input);
    let (output, events) = A::execute_events(&actor, input, &mut tx).await?;
    let subject = events
        .first()
        .map(|e| e.subject)
        .or(planned_subject)
        .unwrap_or(actor.actor);
    let mut actor_company_id = None;
    for event in events {
        if event.subject.is_nil() {
            return Err(ActionError::Invalid);
        }
        match event.payload {
            EventPayload::Empty => {
                if !event.is_legacy_empty() && events::is_task_event_kind(event.kind) {
                    return Err(ActionError::Invalid);
                }
                sqlx::query!(
                    "INSERT INTO event (id, created_by, kind, subject) VALUES ($1,$2,$3,$4)",
                    Uuid::now_v7(),
                    actor.actor,
                    event.kind,
                    event.subject
                )
                .execute(&mut *tx)
                .await?;
            }
            EventPayload::Task(_) => {
                if !events::is_task_event_kind(event.kind) {
                    return Err(ActionError::Invalid);
                }
                let company_id = match actor_company_id {
                    Some(id) => id,
                    None => {
                        let id = actor.company_id(&mut tx).await?;
                        actor_company_id = Some(id);
                        id
                    }
                };
                let payload_json = event.payload.to_json_value()?;
                EventPayload::decode_for_company(
                    event.kind,
                    event.subject,
                    company_id,
                    &payload_json,
                )?;
                sqlx::query!(
                    "INSERT INTO event (id, created_by, kind, subject, payload) VALUES ($1,$2,$3,$4,$5)",
                    Uuid::now_v7(),
                    actor.actor,
                    event.kind,
                    event.subject,
                    payload_json
                )
                .execute(&mut *tx)
                .await?;
            }
        }
    }
    let metadata = crate::audit::Metadata::references([subject]);
    if system {
        crate::audit::record_system(&mut tx, actor.actor, A::NAME, &metadata).await?;
    } else {
        crate::audit::record_person(&mut tx, actor.actor, A::NAME, &metadata).await?;
    }
    tx.commit().await?;
    Ok(output)
}

pub mod settings;
#[cfg(test)]
mod tests;
