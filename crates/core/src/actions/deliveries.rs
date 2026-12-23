//! Durable per-subscriber event fan-out and delivery leasing (ADR 0032).
//!
//! Core actions persist one `event_delivery` row per `(event_id, subscriber)`
//! with a unique pair key for the complete trusted subscriber list derived from
//! the plugin registry, mark fan-out complete atomically, and claim bounded
//! batches with `FOR UPDATE SKIP LOCKED` under a tokenised lease.

use super::*;
use crate::plugin;
use std::collections::{BTreeMap, BTreeSet};

pub(super) const EVENT_WORKER: Uuid = Uuid::from_u128(0x0000_0000_0000_7000_8000_0000_0000_0002);

/// Default number of un-fanned events processed in one `core.event_fan_out` call.
pub const DEFAULT_FAN_OUT_LIMIT: usize = 100;
/// Maximum number of un-fanned events allowed in one `core.event_fan_out` call.
pub const MAX_FAN_OUT_LIMIT: usize = 500;
/// Default number of deliveries leased in one `core.event_delivery_claim` call.
pub const DEFAULT_CLAIM_LIMIT: usize = 50;
/// Maximum number of deliveries allowed in one `core.event_delivery_claim` call.
pub const MAX_CLAIM_LIMIT: usize = 200;
/// Default lease duration in milliseconds.
pub const DEFAULT_LEASE_TTL_MS: i64 = 60_000;
/// Minimum lease duration in milliseconds.
pub const MIN_LEASE_TTL_MS: i64 = 10;
/// Maximum lease duration in milliseconds.
pub const MAX_LEASE_TTL_MS: i64 = 300_000;
/// Maximum claim/delivery attempts before a delivery is quarantined.
pub const MAX_DELIVERY_ATTEMPTS: i16 = 8;
/// Base backoff in milliseconds for the first transient retry.
pub const BASE_RETRY_BACKOFF_MS: i64 = 1_000;
/// Maximum capped retry backoff in milliseconds.
pub const MAX_RETRY_BACKOFF_MS: i64 = 300_000;
/// Code-only error stored when a final-attempt delivery is released without completion.
pub const ERROR_ATTEMPTS_EXHAUSTED: &str = "delivery.attempts_exhausted";
/// Code-only error stored when a final-attempt lease expires without acknowledgement.
pub const ERROR_LEASE_EXPIRED_EXHAUSTED: &str = "delivery.lease_expired";
/// Code-only error stored on generic transient handler failures.
pub const ERROR_TRANSIENT_FAILURE: &str = "delivery.transient_failure";
/// Code-only error stored on permanent/poison delivery failures.
pub const ERROR_POISON_EVENT: &str = "delivery.poison_event";
/// Code-only error stored when an event payload carries an unknown version.
pub const ERROR_UNKNOWN_PAYLOAD_VERSION: &str = "delivery.unknown_payload_version";
/// Code-only error stored when an event payload fails validation or envelope consistency.
pub const ERROR_INVALID_PAYLOAD: &str = "delivery.invalid_payload";
/// Code-only error stored when no registered handler matches the delivery.
pub const ERROR_UNREGISTERED_HANDLER: &str = "delivery.unregistered_handler";
/// Code-only error stored when a handler returns without a committed receipt.
pub const ERROR_MISSING_RECEIPT: &str = "delivery.missing_receipt";

/// Compute capped exponential retry backoff in milliseconds from `attempts`.
pub fn retry_backoff_ms(attempts: i16) -> i64 {
    let shift = u32::try_from(attempts.saturating_sub(1))
        .unwrap_or(0)
        .min(20);
    BASE_RETRY_BACKOFF_MS
        .saturating_mul(1_i64 << shift)
        .min(MAX_RETRY_BACKOFF_MS)
}

/// Returns whether `value` satisfies the code-only error token format.
pub fn is_valid_error_code(value: &str) -> bool {
    is_valid_code_token(value)
}

fn is_valid_action_name(value: &str) -> bool {
    let Some((plugin, name)) = value.split_once('.') else {
        return false;
    };
    let valid_part = |part: &str| {
        !part.is_empty()
            && part.len() <= 64
            && part.as_bytes()[0].is_ascii_lowercase()
            && part
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
    };
    valid_part(plugin) && valid_part(name)
}

fn is_valid_code_token(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 64
        && value.as_bytes()[0].is_ascii_lowercase()
        && value.bytes().all(|b| {
            b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'_' | b'.' | b':' | b'-')
        })
}

fn is_valid_segment(seg: &str) -> bool {
    !seg.is_empty()
        && seg.len() <= 48
        && seg.as_bytes()[0].is_ascii_lowercase()
        && seg
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
        && !seg.ends_with('_')
        && !seg.contains("__")
}

fn is_valid_event_kind(kind: &str) -> bool {
    let Some((noun, verb)) = kind.split_once('.') else {
        return false;
    };
    is_valid_segment(noun) && is_valid_segment(verb)
}

/// Registered event subscriber derived from a plugin manifest.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Subscriber {
    id: String,
    plugin: String,
    kinds: Vec<String>,
}

impl Subscriber {
    pub fn id(&self) -> &str {
        &self.id
    }

    pub fn plugin(&self) -> &str {
        &self.plugin
    }

    pub fn kinds(&self) -> &[String] {
        &self.kinds
    }

    fn from_manifest(manifest: &plugin::Manifest) -> Result<Self, ActionError> {
        let sub = Self {
            id: manifest.id.clone(),
            plugin: manifest.id.clone(),
            kinds: manifest.events.listens.clone(),
        };
        sub.validate_against_manifest(manifest)?;
        Ok(sub)
    }

    #[cfg(test)]
    pub(super) fn synthetic(
        id: impl Into<String>,
        plugin: impl Into<String>,
        kinds: impl IntoIterator<Item = impl Into<String>>,
    ) -> Result<Self, ActionError> {
        let sub = Self {
            id: id.into(),
            plugin: plugin.into(),
            kinds: kinds.into_iter().map(Into::into).collect(),
        };
        sub.validate_synthetic()?;
        Ok(sub)
    }

    #[cfg(test)]
    fn validate_synthetic(&self) -> Result<(), ActionError> {
        if !is_valid_code_token(&self.id) || self.kinds.is_empty() {
            return Err(ActionError::Invalid);
        }
        let registry = plugin::registry().map_err(|_| ActionError::Storage)?;
        let manifest = if self.plugin == "core" {
            None
        } else {
            Some(registry.get(&self.plugin).ok_or(ActionError::Invalid)?)
        };
        let mut seen_kinds = BTreeSet::new();
        for kind in &self.kinds {
            if !is_valid_event_kind(kind) || !seen_kinds.insert(kind.as_str()) {
                return Err(ActionError::Invalid);
            }
            if let Some(m) = manifest
                && m.events.publishes.iter().any(|p| p == kind)
            {
                return Err(ActionError::Invalid);
            }
        }
        Ok(())
    }

    fn validate_against_declared(
        &self,
        plugin_id: &str,
        listens: &[String],
        publishes: &[String],
    ) -> Result<(), ActionError> {
        if self.plugin == "core"
            || self.id != plugin_id
            || self.plugin != plugin_id
            || !is_valid_code_token(&self.id)
            || self.kinds.is_empty()
        {
            return Err(ActionError::Invalid);
        }
        let declared_listens: BTreeSet<&str> = listens.iter().map(String::as_str).collect();
        let mut seen_kinds = BTreeSet::new();
        for kind in &self.kinds {
            if !is_valid_event_kind(kind)
                || !seen_kinds.insert(kind.as_str())
                || !declared_listens.contains(kind.as_str())
                || publishes.iter().any(|p| p == kind)
            {
                return Err(ActionError::Invalid);
            }
        }
        if seen_kinds.len() != declared_listens.len() {
            return Err(ActionError::Invalid);
        }
        Ok(())
    }

    fn validate_against_manifest(&self, manifest: &plugin::Manifest) -> Result<(), ActionError> {
        self.validate_against_declared(
            &manifest.id,
            &manifest.events.listens,
            &manifest.events.publishes,
        )
    }
}

fn subscribers_from_registry(registry: &plugin::Registry) -> Result<Vec<Subscriber>, ActionError> {
    let mut subscribers = Vec::new();
    for manifest in registry.values() {
        if manifest.events.listens.is_empty() {
            continue;
        }
        subscribers.push(Subscriber::from_manifest(manifest)?);
    }
    Ok(subscribers)
}

fn validate_subscriber_entries<'a>(
    subscribers: &[Subscriber],
    declared: impl Iterator<Item = (&'a str, &'a [String], &'a [String])>,
) -> Result<(), ActionError> {
    let expected: BTreeMap<&str, (&[String], &[String])> = declared
        .filter(|(_, listens, _)| !listens.is_empty())
        .map(|(id, listens, publishes)| (id, (listens, publishes)))
        .collect();
    let mut seen = BTreeSet::new();
    for sub in subscribers {
        if sub.plugin == "core" {
            return Err(ActionError::Invalid);
        }
        let (listens, publishes) = expected
            .get(sub.plugin.as_str())
            .ok_or(ActionError::Invalid)?;
        sub.validate_against_declared(&sub.plugin, listens, publishes)?;
        if !seen.insert(sub.id.as_str()) {
            return Err(ActionError::Invalid);
        }
    }
    if seen.len() != expected.len() {
        return Err(ActionError::Invalid);
    }
    Ok(())
}

fn validate_subscriber_set(
    subscribers: &[Subscriber],
    registry: &plugin::Registry,
) -> Result<(), ActionError> {
    validate_subscriber_entries(
        subscribers,
        registry.values().map(|m| {
            (
                m.id.as_str(),
                m.events.listens.as_slice(),
                m.events.publishes.as_slice(),
            )
        }),
    )
}

/// Build the complete trusted subscriber list declared by loaded plugin manifests.
pub fn registered_subscribers() -> Result<Vec<Subscriber>, ActionError> {
    let registry = plugin::registry().map_err(|_| ActionError::Storage)?;
    subscribers_from_registry(registry)
}

async fn verify_company_exists(company_id: Uuid, tx: &mut Tx<'_>) -> Result<(), ActionError> {
    let exists = sqlx::query_scalar!("SELECT id FROM company WHERE id = $1", company_id)
        .fetch_optional(&mut **tx)
        .await?;
    if exists.is_none() {
        return Err(ActionError::Denied);
    }
    Ok(())
}

async fn authorize_worker(
    access: &Access,
    company_id: Uuid,
    tx: &mut Tx<'_>,
) -> Result<Scope, ActionError> {
    if access.actor != EVENT_WORKER {
        return Err(ActionError::Denied);
    }
    verify_company_exists(company_id, tx).await?;
    Ok(Scope::Own)
}

struct ActiveLease {
    attempts: i16,
    event_id: Uuid,
    subscriber: String,
    plugin: String,
}

async fn lock_active_lease_details(
    company_id: Uuid,
    delivery_id: Uuid,
    lease_token: Uuid,
    tx: &mut Tx<'_>,
) -> Result<ActiveLease, ActionError> {
    let row = sqlx::query!(
        r#"
        SELECT company_id, event_id, subscriber, plugin, status, attempts, lease_token,
               (lease_expires_at IS NOT NULL AND lease_expires_at > clock_timestamp()) AS active_lease
        FROM event_delivery
        WHERE id = $1
        FOR UPDATE
        "#,
        delivery_id
    )
    .fetch_optional(&mut **tx)
    .await?
    .ok_or(ActionError::NotFound)?;

    if row.company_id != company_id {
        return Err(ActionError::Denied);
    }
    if row.status != "pending"
        || row.lease_token != Some(lease_token)
        || row.active_lease != Some(true)
    {
        return Err(ActionError::Conflict);
    }
    Ok(ActiveLease {
        attempts: row.attempts,
        event_id: row.event_id,
        subscriber: row.subscriber,
        plugin: row.plugin,
    })
}

async fn lock_active_lease(
    company_id: Uuid,
    delivery_id: Uuid,
    lease_token: Uuid,
    tx: &mut Tx<'_>,
) -> Result<i16, ActionError> {
    Ok(
        lock_active_lease_details(company_id, delivery_id, lease_token, tx)
            .await?
            .attempts,
    )
}

async fn execute_fan_out_with_subscribers(
    actor: Uuid,
    company_id: Uuid,
    limit: Option<usize>,
    subscribers: &[Subscriber],
    tx: &mut Tx<'_>,
) -> Result<(FanOutOutcome, Vec<ActionEvent>), ActionError> {
    if subscribers.is_empty() {
        return Err(ActionError::NotFound);
    }
    let limit =
        i64::try_from(limit.unwrap_or(DEFAULT_FAN_OUT_LIMIT)).map_err(|_| ActionError::Invalid)?;
    let events = sqlx::query!(
        r#"
        SELECT id, kind
        FROM event
        WHERE company_id = $1
          AND fanned_out_at IS NULL
        ORDER BY created_at, id
        LIMIT $2
        FOR UPDATE SKIP LOCKED
        "#,
        company_id,
        limit
    )
    .fetch_all(&mut **tx)
    .await?;

    if events.is_empty() {
        return Err(ActionError::NotFound);
    }

    let mut delivery_ids = Vec::new();
    let mut event_ids_col = Vec::new();
    let mut subscribers_col = Vec::new();
    let mut plugins_col = Vec::new();

    for ev in &events {
        for sub in subscribers {
            if sub.kinds.iter().any(|k| k == &ev.kind) {
                delivery_ids.push(Uuid::now_v7());
                event_ids_col.push(ev.id);
                subscribers_col.push(sub.id.clone());
                plugins_col.push(sub.plugin.clone());
            }
        }
    }

    let deliveries_created = if delivery_ids.is_empty() {
        0
    } else {
        let res = sqlx::query!(
            r#"
            INSERT INTO event_delivery (id, created_by, company_id, event_id, subscriber, plugin)
            SELECT id, $1, $2, event_id, subscriber, plugin
            FROM unnest($3::uuid[], $4::uuid[], $5::text[], $6::text[])
                 AS d(id, event_id, subscriber, plugin)
            ON CONFLICT (event_id, subscriber) DO NOTHING
            "#,
            actor,
            company_id,
            &delivery_ids,
            &event_ids_col,
            &subscribers_col,
            &plugins_col
        )
        .execute(&mut **tx)
        .await?;
        usize::try_from(res.rows_affected()).map_err(|_| ActionError::Storage)?
    };

    let fanned_ids: Vec<Uuid> = events.iter().map(|e| e.id).collect();
    let updated = sqlx::query!(
        r#"
        UPDATE event
        SET fanned_out_at = clock_timestamp(),
            updated_at = clock_timestamp()
        WHERE id = ANY($1)
          AND company_id = $2
          AND fanned_out_at IS NULL
        "#,
        &fanned_ids,
        company_id
    )
    .execute(&mut **tx)
    .await?;
    if updated.rows_affected() != fanned_ids.len() as u64 {
        return Err(ActionError::Conflict);
    }

    Ok((
        FanOutOutcome {
            company_id,
            events_fanned_out: fanned_ids.len(),
            deliveries_created,
        },
        Vec::new(),
    ))
}

/// Input for [`EventFanOut`].
#[derive(Debug, Clone, Copy, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FanOutInput {
    pub company_id: Uuid,
    pub limit: Option<usize>,
}

impl Validate for FanOutInput {
    fn validate(&self) -> Result<(), ActionError> {
        self.company_id.validate()?;
        if let Some(limit) = self.limit
            && (limit == 0 || limit > MAX_FAN_OUT_LIMIT)
        {
            return Err(ActionError::Invalid);
        }
        Ok(())
    }
}

/// Summary returned by [`EventFanOut`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct FanOutOutcome {
    pub company_id: Uuid,
    pub events_fanned_out: usize,
    pub deliveries_created: usize,
}

/// Atomically create one `event_delivery` per un-fanned company event and matching
/// registered subscriber from the plugin registry, and stamp `event.fanned_out_at`.
pub struct EventFanOut;

impl Action for EventFanOut {
    const NAME: &'static str = "core.event_fan_out";
    const CAPABILITY: &'static str = "system";
    const AUTHORITY: AuthorityKind = AuthorityKind::EventWorker;
    const CHANGES_ACCESS: bool = false;
    type Input = FanOutInput;
    type Output = FanOutOutcome;

    async fn authorize(
        access: &Access,
        input: &Self::Input,
        tx: &mut Tx<'_>,
    ) -> Result<Scope, ActionError> {
        authorize_worker(access, input.company_id, tx).await
    }

    async fn execute(
        _: &Access,
        _: Self::Input,
        _: &mut Tx<'_>,
    ) -> Result<(Self::Output, Vec<Event>), ActionError> {
        unreachable!("EventFanOut uses execute_events")
    }

    async fn execute_events(
        access: &Access,
        input: Self::Input,
        tx: &mut Tx<'_>,
    ) -> Result<(Self::Output, Vec<ActionEvent>), ActionError> {
        let registry = plugin::registry().map_err(|_| ActionError::Storage)?;
        let subscribers = subscribers_from_registry(registry)?;
        if subscribers.is_empty() {
            return Err(ActionError::NotFound);
        }
        validate_subscriber_set(&subscribers, registry)?;
        execute_fan_out_with_subscribers(
            access.actor,
            input.company_id,
            input.limit,
            &subscribers,
            tx,
        )
        .await
    }

    fn audit_subject(_access: &Access, input: &Self::Input) -> Option<Uuid> {
        Some(input.company_id)
    }
}

/// Fan out pending company events into per-subscriber deliveries using the trusted plugin registry.
pub async fn fan_out(pool: &PgPool, input: FanOutInput) -> Result<FanOutOutcome, ActionError> {
    let company_id = input.company_id;
    match dispatch::<EventFanOut>(pool, Authority::EventWorker, input).await {
        Ok(outcome) => Ok(outcome),
        Err(ActionError::NotFound) => Ok(FanOutOutcome {
            company_id,
            events_fanned_out: 0,
            deliveries_created: 0,
        }),
        Err(err) => Err(err),
    }
}

#[cfg(test)]
struct ExpectedManifest {
    id: String,
    listens: Vec<String>,
    publishes: Vec<String>,
}

#[cfg(test)]
struct SyntheticFanOutInput {
    company_id: Uuid,
    subscribers: Vec<Subscriber>,
    limit: Option<usize>,
    expected_registry: Option<Vec<ExpectedManifest>>,
}

#[cfg(test)]
impl Validate for SyntheticFanOutInput {
    fn validate(&self) -> Result<(), ActionError> {
        self.company_id.validate()?;
        if let Some(limit) = self.limit
            && (limit == 0 || limit > MAX_FAN_OUT_LIMIT)
        {
            return Err(ActionError::Invalid);
        }
        if let Some(expected_list) = &self.expected_registry {
            if self.subscribers.is_empty() && expected_list.iter().all(|m| m.listens.is_empty()) {
                return Ok(());
            }
            return validate_subscriber_entries(
                &self.subscribers,
                expected_list
                    .iter()
                    .map(|m| (m.id.as_str(), m.listens.as_slice(), m.publishes.as_slice())),
            );
        }
        if self.subscribers.is_empty() {
            return Err(ActionError::Invalid);
        }
        let mut seen = BTreeSet::new();
        for sub in &self.subscribers {
            sub.validate_synthetic()?;
            if !seen.insert(sub.id.as_str()) {
                return Err(ActionError::Invalid);
            }
        }
        Ok(())
    }
}

#[cfg(test)]
struct SyntheticEventFanOut;

#[cfg(test)]
impl Action for SyntheticEventFanOut {
    const NAME: &'static str = "core.event_fan_out";
    const CAPABILITY: &'static str = "system";
    const AUTHORITY: AuthorityKind = AuthorityKind::EventWorker;
    const CHANGES_ACCESS: bool = false;
    type Input = SyntheticFanOutInput;
    type Output = FanOutOutcome;

    async fn authorize(
        access: &Access,
        input: &Self::Input,
        tx: &mut Tx<'_>,
    ) -> Result<Scope, ActionError> {
        authorize_worker(access, input.company_id, tx).await
    }

    async fn execute(
        _: &Access,
        _: Self::Input,
        _: &mut Tx<'_>,
    ) -> Result<(Self::Output, Vec<Event>), ActionError> {
        unreachable!("SyntheticEventFanOut uses execute_events")
    }

    async fn execute_events(
        access: &Access,
        input: Self::Input,
        tx: &mut Tx<'_>,
    ) -> Result<(Self::Output, Vec<ActionEvent>), ActionError> {
        execute_fan_out_with_subscribers(
            access.actor,
            input.company_id,
            input.limit,
            &input.subscribers,
            tx,
        )
        .await
    }

    fn audit_subject(_access: &Access, input: &Self::Input) -> Option<Uuid> {
        Some(input.company_id)
    }
}

#[cfg(test)]
pub(super) async fn fan_out_synthetic(
    pool: &PgPool,
    company_id: Uuid,
    subscribers: Vec<Subscriber>,
    limit: Option<usize>,
) -> Result<FanOutOutcome, ActionError> {
    match dispatch::<SyntheticEventFanOut>(
        pool,
        Authority::EventWorker,
        SyntheticFanOutInput {
            company_id,
            subscribers,
            limit,
            expected_registry: None,
        },
    )
    .await
    {
        Ok(outcome) => Ok(outcome),
        Err(ActionError::NotFound) => Ok(FanOutOutcome {
            company_id,
            events_fanned_out: 0,
            deliveries_created: 0,
        }),
        Err(err) => Err(err),
    }
}

#[cfg(test)]
pub(super) async fn fan_out_checked_against_registry(
    pool: &PgPool,
    company_id: Uuid,
    subscribers: Vec<Subscriber>,
    registry: &plugin::Registry,
    limit: Option<usize>,
) -> Result<FanOutOutcome, ActionError> {
    let expected = registry
        .values()
        .map(|m| ExpectedManifest {
            id: m.id.clone(),
            listens: m.events.listens.clone(),
            publishes: m.events.publishes.clone(),
        })
        .collect();
    match dispatch::<SyntheticEventFanOut>(
        pool,
        Authority::EventWorker,
        SyntheticFanOutInput {
            company_id,
            subscribers,
            limit,
            expected_registry: Some(expected),
        },
    )
    .await
    {
        Ok(outcome) => Ok(outcome),
        Err(ActionError::NotFound) => Ok(FanOutOutcome {
            company_id,
            events_fanned_out: 0,
            deliveries_created: 0,
        }),
        Err(err) => Err(err),
    }
}

#[cfg(test)]
pub(super) fn subscribers_from_registry_for_test(
    registry: &plugin::Registry,
) -> Result<Vec<Subscriber>, ActionError> {
    subscribers_from_registry(registry)
}

/// Input for [`EventDeliveryClaim`].
#[derive(Debug, Clone, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ClaimInput {
    pub company_id: Uuid,
    pub subscribers: Option<Vec<String>>,
    pub limit: Option<usize>,
    pub lease_ttl_ms: Option<i64>,
}

fn validate_claim_fields(input: &ClaimInput, enforce_registered: bool) -> Result<(), ActionError> {
    input.company_id.validate()?;
    if let Some(limit) = input.limit
        && (limit == 0 || limit > MAX_CLAIM_LIMIT)
    {
        return Err(ActionError::Invalid);
    }
    if let Some(ttl_ms) = input.lease_ttl_ms
        && !(MIN_LEASE_TTL_MS..=MAX_LEASE_TTL_MS).contains(&ttl_ms)
    {
        return Err(ActionError::Invalid);
    }
    if let Some(subs) = &input.subscribers {
        if subs.is_empty() {
            return Err(ActionError::Invalid);
        }
        let registered: Option<BTreeSet<String>> = if enforce_registered {
            Some(
                registered_subscribers()?
                    .into_iter()
                    .map(|s| s.id)
                    .collect(),
            )
        } else {
            None
        };
        let mut seen = BTreeSet::new();
        for sub in subs {
            if !is_valid_code_token(sub) || !seen.insert(sub.as_str()) {
                return Err(ActionError::Invalid);
            }
            if let Some(reg) = &registered
                && !reg.contains(sub.as_str())
            {
                return Err(ActionError::Invalid);
            }
        }
    }
    Ok(())
}

impl Validate for ClaimInput {
    fn validate(&self) -> Result<(), ActionError> {
        validate_claim_fields(self, true)
    }
}

/// A leased delivery returned by [`EventDeliveryClaim`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ClaimedDelivery {
    pub id: Uuid,
    pub company_id: Uuid,
    pub event_id: Uuid,
    pub kind: String,
    pub subject: Uuid,
    pub subscriber: String,
    pub plugin: String,
    pub attempts: i16,
    pub lease_token: Uuid,
    pub lease_expires_at: String,
}

/// Narrow authority proof binding a consumer call to one active leased delivery.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConsumerLease {
    company_id: Uuid,
    delivery_id: Uuid,
    event_id: Uuid,
    subscriber: String,
    plugin: String,
    lease_token: Uuid,
}

impl ConsumerLease {
    pub fn company_id(&self) -> Uuid {
        self.company_id
    }

    pub fn delivery_id(&self) -> Uuid {
        self.delivery_id
    }

    pub fn event_id(&self) -> Uuid {
        self.event_id
    }

    pub fn subscriber(&self) -> &str {
        &self.subscriber
    }

    pub fn plugin(&self) -> &str {
        &self.plugin
    }

    pub fn lease_token(&self) -> Uuid {
        self.lease_token
    }

    pub(super) fn validate(&self) -> Result<(), ActionError> {
        self.company_id.validate()?;
        self.delivery_id.validate()?;
        self.event_id.validate()?;
        self.lease_token.validate()?;
        if !is_valid_code_token(&self.subscriber) || !is_valid_segment(&self.plugin) {
            return Err(ActionError::Invalid);
        }
        Ok(())
    }
}

impl ClaimedDelivery {
    /// Extract the narrow consumer lease handle for dispatching a registered consumer action.
    pub fn lease(&self) -> ConsumerLease {
        ConsumerLease {
            company_id: self.company_id,
            delivery_id: self.id,
            event_id: self.event_id,
            subscriber: self.subscriber.clone(),
            plugin: self.plugin.clone(),
            lease_token: self.lease_token,
        }
    }
}

fn verify_registered_subscription_in_registry(
    subscriber: &str,
    plugin_id: &str,
    kind: &str,
    registry: &plugin::Registry,
) -> Result<(), ActionError> {
    let manifest = registry.get(plugin_id).ok_or(ActionError::Denied)?;
    if subscriber != manifest.id
        || !manifest.events.listens.iter().any(|k| k == kind)
        || manifest.events.publishes.iter().any(|k| k == kind)
    {
        return Err(ActionError::Denied);
    }
    Ok(())
}

fn verify_registered_subscription(
    subscriber: &str,
    plugin_id: &str,
    kind: &str,
) -> Result<(), ActionError> {
    let registry = plugin::registry().map_err(|_| ActionError::Storage)?;
    verify_registered_subscription_in_registry(subscriber, plugin_id, kind, registry)
}

async fn require_plugin_enabled(plugin: &str, tx: &mut Tx<'_>) -> Result<(), ActionError> {
    let enabled = sqlx::query_scalar!("SELECT enabled FROM plugin_state WHERE plugin = $1", plugin)
        .fetch_optional(&mut **tx)
        .await?
        .unwrap_or(false);
    if !enabled {
        return Err(ActionError::PluginDisabled);
    }
    Ok(())
}

/// Non-sensitive verified event references derived from a live consumer lease
/// inside the caller transaction (ADR 0031, ADR 0032).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct LeasedEventReference {
    pub company_id: Uuid,
    pub delivery_id: Uuid,
    pub event_id: Uuid,
    pub kind: String,
    pub subject: Uuid,
}

async fn authorize_consumer_read_in_registry(
    lease: &ConsumerLease,
    reader_plugin: &str,
    registry: &plugin::Registry,
    tx: &mut Tx<'_>,
) -> Result<(LeasedEventReference, EventPayload), ActionError> {
    lease.validate()?;
    if !is_valid_segment(reader_plugin) {
        return Err(ActionError::Invalid);
    }
    let reader_manifest = registry.get(reader_plugin).ok_or(ActionError::Denied)?;

    sqlx::query!("SELECT 1 AS locked FROM pg_advisory_xact_lock_shared(1)")
        .fetch_one(&mut **tx)
        .await?;
    verify_company_exists(lease.company_id(), tx).await?;

    let row = sqlx::query!(
        r#"
        SELECT d.company_id, d.event_id, d.subscriber, d.plugin, d.status, d.lease_token,
               (d.lease_expires_at IS NOT NULL AND d.lease_expires_at > clock_timestamp()) AS active_lease,
               e.company_id AS event_company_id,
               e.kind,
               e.subject,
               event_delivery_payload(d.id, $2) AS payload
        FROM event_delivery d
        JOIN event e ON e.id = d.event_id
        WHERE d.id = $1
        FOR SHARE OF d
        "#,
        lease.delivery_id(),
        lease.lease_token()
    )
    .fetch_optional(&mut **tx)
    .await?
    .ok_or(ActionError::NotFound)?;

    if row.company_id != lease.company_id()
        || row.event_company_id != Some(row.company_id)
        || row.event_id != lease.event_id()
        || row.subscriber != lease.subscriber()
        || row.plugin != lease.plugin()
    {
        return Err(ActionError::Denied);
    }
    if row.status != "pending"
        || row.lease_token != Some(lease.lease_token())
        || row.active_lease != Some(true)
    {
        return Err(ActionError::Conflict);
    }
    let raw_payload = row.payload.ok_or(ActionError::Conflict)?;

    verify_registered_subscription_in_registry(&row.subscriber, &row.plugin, &row.kind, registry)?;
    if !reader_manifest
        .events
        .publishes
        .iter()
        .any(|k| k == &row.kind)
    {
        return Err(ActionError::Denied);
    }
    require_plugin_enabled(&row.plugin, tx).await?;
    require_plugin_enabled(reader_plugin, tx).await?;

    if row.subject.is_nil() || !is_valid_event_kind(&row.kind) {
        return Err(ActionError::Invalid);
    }
    let payload =
        EventPayload::decode_for_company(&row.kind, row.subject, row.company_id, &raw_payload)?;

    Ok((
        LeasedEventReference {
            company_id: row.company_id,
            delivery_id: lease.delivery_id(),
            event_id: row.event_id,
            kind: row.kind,
            subject: row.subject,
        },
        payload,
    ))
}

/// Verify a live consumer lease in the caller's transaction against the stored
/// delivery and event, company, current subscriber registration, subscription
/// kind, reader publication of the stored kind, and plugin switches, returning
/// both the verified [`LeasedEventReference`] and decoded [`EventPayload`]
/// derived solely from the stored event.
pub async fn authorize_consumer_read_with_payload(
    lease: &ConsumerLease,
    reader_plugin: &str,
    tx: &mut Tx<'_>,
) -> Result<(LeasedEventReference, EventPayload), ActionError> {
    let registry = plugin::registry().map_err(|_| ActionError::Storage)?;
    authorize_consumer_read_in_registry(lease, reader_plugin, registry, tx).await
}

/// Verify a live consumer lease in the caller's transaction against the stored
/// delivery and event, company, current subscriber registration, subscription
/// kind, reader publication of the stored kind, and plugin switches, deriving
/// `subject` and `kind` solely from the stored event.
pub async fn authorize_consumer_read(
    lease: &ConsumerLease,
    reader_plugin: &str,
    tx: &mut Tx<'_>,
) -> Result<LeasedEventReference, ActionError> {
    Ok(
        authorize_consumer_read_with_payload(lease, reader_plugin, tx)
            .await?
            .0,
    )
}

#[cfg(test)]
pub(super) async fn authorize_consumer_read_with_payload_in_registry_for_test(
    lease: &ConsumerLease,
    reader_plugin: &str,
    registry: &plugin::Registry,
    tx: &mut Tx<'_>,
) -> Result<(LeasedEventReference, EventPayload), ActionError> {
    authorize_consumer_read_in_registry(lease, reader_plugin, registry, tx).await
}

pub(super) async fn authorize_consumer_dispatch(
    action_name: &str,
    lease: &ConsumerLease,
    tx: &mut Tx<'_>,
) -> Result<(), ActionError> {
    lease.validate()?;
    let (action_plugin, _) = action_name.split_once('.').ok_or(ActionError::Invalid)?;
    if action_plugin != "core" && action_plugin != lease.plugin() {
        return Err(ActionError::Denied);
    }
    verify_company_exists(lease.company_id(), tx).await?;

    let row = sqlx::query!(
        r#"
        SELECT d.company_id, d.event_id, d.subscriber, d.plugin, d.status, d.lease_token,
               (d.lease_expires_at IS NOT NULL AND d.lease_expires_at > clock_timestamp()) AS active_lease,
               e.kind
        FROM event_delivery d
        JOIN event e ON e.id = d.event_id
        WHERE d.id = $1
        FOR UPDATE OF d
        "#,
        lease.delivery_id()
    )
    .fetch_optional(&mut **tx)
    .await?
    .ok_or(ActionError::NotFound)?;

    if row.company_id != lease.company_id()
        || row.event_id != lease.event_id()
        || row.subscriber != lease.subscriber()
        || row.plugin != lease.plugin()
    {
        return Err(ActionError::Denied);
    }
    if row.status != "pending"
        || row.lease_token != Some(lease.lease_token())
        || row.active_lease != Some(true)
    {
        return Err(ActionError::Conflict);
    }

    if row.plugin == "core" {
        #[cfg(not(test))]
        return Err(ActionError::Denied);
        #[cfg(test)]
        return Ok(());
    }

    verify_registered_subscription(&row.subscriber, &row.plugin, &row.kind)?;
    require_plugin_enabled(&row.plugin, tx).await
}

/// List company IDs visible to the background worker using least-privilege grants.
pub async fn list_companies(pool: &PgPool) -> Result<Vec<Uuid>, ActionError> {
    Ok(sqlx::query_scalar!("SELECT id FROM company ORDER BY id")
        .fetch_all(pool)
        .await?)
}

/// Check whether `plugin` is currently enabled in `plugin_state`.
pub async fn is_plugin_enabled(pool: &PgPool, plugin: &str) -> Result<bool, ActionError> {
    if !is_valid_segment(plugin) {
        return Err(ActionError::Invalid);
    }
    Ok(
        sqlx::query_scalar!("SELECT enabled FROM plugin_state WHERE plugin = $1", plugin)
            .fetch_optional(pool)
            .await?
            .unwrap_or(false),
    )
}

/// Read the raw event payload for an active leased delivery via `event_delivery_payload`,
/// without requiring `SELECT (payload)` on `event`.
pub async fn read_leased_payload(
    pool: &PgPool,
    lease: &ConsumerLease,
) -> Result<Option<serde_json::Value>, ActionError> {
    lease.validate()?;
    Ok(sqlx::query_scalar!(
        r#"
        SELECT event_delivery_payload($1, $2)
        FROM event_delivery
        WHERE id = $1
          AND company_id = $3
          AND event_id = $4
          AND subscriber = $5
          AND plugin = $6
          AND status = 'pending'
          AND lease_token = $2
          AND lease_expires_at > clock_timestamp()
        "#,
        lease.delivery_id(),
        lease.lease_token(),
        lease.company_id(),
        lease.event_id(),
        lease.subscriber(),
        lease.plugin()
    )
    .fetch_optional(pool)
    .await?
    .flatten())
}

async fn execute_claim(
    input: ClaimInput,
    tx: &mut Tx<'_>,
) -> Result<(Vec<ClaimedDelivery>, Vec<ActionEvent>), ActionError> {
    let limit = i64::try_from(input.limit.unwrap_or(DEFAULT_CLAIM_LIMIT))
        .map_err(|_| ActionError::Invalid)?;
    let ttl_ms = input.lease_ttl_ms.unwrap_or(DEFAULT_LEASE_TTL_MS);

    // Recover expired final-attempt leases atomically into `quarantined` with a
    // code-only error state while keeping disabled plugins pending.
    let recovered_ids = sqlx::query_scalar!(
        r#"
        WITH expired_final AS (
            SELECT d.id
            FROM event_delivery d
            WHERE d.company_id = $1
              AND d.status = 'pending'
              AND d.attempts >= $2
              AND d.lease_expires_at IS NOT NULL
              AND d.lease_expires_at <= clock_timestamp()
              AND (
                  d.plugin = 'core'
                  OR EXISTS (
                      SELECT 1
                      FROM plugin_state ps
                      WHERE ps.plugin = d.plugin AND ps.enabled
                  )
              )
              AND ($3::text[] IS NULL OR d.subscriber = ANY($3))
            ORDER BY d.lease_expires_at, d.created_at, d.id
            LIMIT $4
            FOR UPDATE OF d SKIP LOCKED
        )
        UPDATE event_delivery d
        SET status = 'quarantined',
            lease_token = NULL,
            lease_expires_at = NULL,
            quarantined_at = clock_timestamp(),
            error_code = $5,
            updated_at = clock_timestamp()
        FROM expired_final
        WHERE d.id = expired_final.id
        RETURNING d.id
        "#,
        input.company_id,
        MAX_DELIVERY_ATTEMPTS,
        input.subscribers.as_deref(),
        limit,
        ERROR_LEASE_EXPIRED_EXHAUSTED
    )
    .fetch_all(&mut **tx)
    .await?;

    let picked_ids = sqlx::query_scalar!(
        r#"
        SELECT d.id
        FROM event_delivery d
        WHERE d.company_id = $1
          AND d.status = 'pending'
          AND d.attempts < $2
          AND d.next_attempt_at <= clock_timestamp()
          AND (d.lease_expires_at IS NULL OR d.lease_expires_at <= clock_timestamp())
          AND (
              d.plugin = 'core'
              OR EXISTS (
                  SELECT 1
                  FROM plugin_state ps
                  WHERE ps.plugin = d.plugin AND ps.enabled
              )
          )
          AND ($3::text[] IS NULL OR d.subscriber = ANY($3))
        ORDER BY d.next_attempt_at, d.created_at, d.id
        LIMIT $4
        FOR UPDATE OF d SKIP LOCKED
        "#,
        input.company_id,
        MAX_DELIVERY_ATTEMPTS,
        input.subscribers.as_deref(),
        limit
    )
    .fetch_all(&mut **tx)
    .await?;

    if picked_ids.is_empty() {
        if recovered_ids.is_empty() {
            return Err(ActionError::NotFound);
        }
        return Ok((Vec::new(), Vec::new()));
    }

    let lease_tokens: Vec<Uuid> = (0..picked_ids.len()).map(|_| Uuid::now_v7()).collect();
    let rows = sqlx::query!(
        r#"
        WITH picked AS (
            SELECT id, lease_token, ord
            FROM unnest($1::uuid[], $2::uuid[]) WITH ORDINALITY AS p(id, lease_token, ord)
        )
        UPDATE event_delivery d
        SET lease_token = picked.lease_token,
            lease_expires_at = clock_timestamp() + ($3::bigint * interval '1 millisecond'),
            attempts = d.attempts + 1,
            updated_at = clock_timestamp()
        FROM picked, event e
        WHERE d.id = picked.id
          AND e.id = d.event_id
          AND d.company_id = $4
          AND d.status = 'pending'
          AND d.attempts < $5
          AND (d.lease_expires_at IS NULL OR d.lease_expires_at <= clock_timestamp())
        RETURNING
            d.id,
            d.company_id,
            d.event_id,
            e.kind,
            e.subject,
            d.subscriber,
            d.plugin,
            d.attempts,
            d.lease_token AS "lease_token!",
            to_char(d.lease_expires_at AT TIME ZONE 'UTC', 'YYYY-MM-DD"T"HH24:MI:SS.US"Z"') AS "lease_expires_at!"
        "#,
        &picked_ids,
        &lease_tokens,
        ttl_ms,
        input.company_id,
        MAX_DELIVERY_ATTEMPTS
    )
    .fetch_all(&mut **tx)
    .await?;

    if rows.len() != picked_ids.len() {
        return Err(ActionError::Conflict);
    }

    let deliveries = rows
        .into_iter()
        .map(|r| ClaimedDelivery {
            id: r.id,
            company_id: r.company_id,
            event_id: r.event_id,
            kind: r.kind,
            subject: r.subject,
            subscriber: r.subscriber,
            plugin: r.plugin,
            attempts: r.attempts,
            lease_token: r.lease_token,
            lease_expires_at: r.lease_expires_at,
        })
        .collect();

    Ok((deliveries, Vec::new()))
}

/// Claim a bounded batch of pending or expired-lease deliveries using `SKIP LOCKED`,
/// recovering any expired final-attempt leases into `quarantined` atomically.
pub struct EventDeliveryClaim;

impl Action for EventDeliveryClaim {
    const NAME: &'static str = "core.event_delivery_claim";
    const CAPABILITY: &'static str = "system";
    const AUTHORITY: AuthorityKind = AuthorityKind::EventWorker;
    const CHANGES_ACCESS: bool = false;
    type Input = ClaimInput;
    type Output = Vec<ClaimedDelivery>;

    async fn authorize(
        access: &Access,
        input: &Self::Input,
        tx: &mut Tx<'_>,
    ) -> Result<Scope, ActionError> {
        authorize_worker(access, input.company_id, tx).await
    }

    async fn execute(
        _: &Access,
        _: Self::Input,
        _: &mut Tx<'_>,
    ) -> Result<(Self::Output, Vec<Event>), ActionError> {
        unreachable!("EventDeliveryClaim uses execute_events")
    }

    async fn execute_events(
        _: &Access,
        input: Self::Input,
        tx: &mut Tx<'_>,
    ) -> Result<(Self::Output, Vec<ActionEvent>), ActionError> {
        execute_claim(input, tx).await
    }

    fn audit_subject(_access: &Access, input: &Self::Input) -> Option<Uuid> {
        Some(input.company_id)
    }
}

/// Claim a bounded batch of pending or expired-lease deliveries.
pub async fn claim(pool: &PgPool, input: ClaimInput) -> Result<Vec<ClaimedDelivery>, ActionError> {
    match dispatch::<EventDeliveryClaim>(pool, Authority::EventWorker, input).await {
        Ok(rows) => Ok(rows),
        Err(ActionError::NotFound) => Ok(Vec::new()),
        Err(err) => Err(err),
    }
}

#[cfg(test)]
struct SyntheticClaimInput(ClaimInput);

#[cfg(test)]
impl Validate for SyntheticClaimInput {
    fn validate(&self) -> Result<(), ActionError> {
        validate_claim_fields(&self.0, false)
    }
}

#[cfg(test)]
struct SyntheticEventDeliveryClaim;

#[cfg(test)]
impl Action for SyntheticEventDeliveryClaim {
    const NAME: &'static str = "core.event_delivery_claim";
    const CAPABILITY: &'static str = "system";
    const AUTHORITY: AuthorityKind = AuthorityKind::EventWorker;
    const CHANGES_ACCESS: bool = false;
    type Input = SyntheticClaimInput;
    type Output = Vec<ClaimedDelivery>;

    async fn authorize(
        access: &Access,
        input: &Self::Input,
        tx: &mut Tx<'_>,
    ) -> Result<Scope, ActionError> {
        authorize_worker(access, input.0.company_id, tx).await
    }

    async fn execute(
        _: &Access,
        _: Self::Input,
        _: &mut Tx<'_>,
    ) -> Result<(Self::Output, Vec<Event>), ActionError> {
        unreachable!("SyntheticEventDeliveryClaim uses execute_events")
    }

    async fn execute_events(
        _: &Access,
        input: Self::Input,
        tx: &mut Tx<'_>,
    ) -> Result<(Self::Output, Vec<ActionEvent>), ActionError> {
        execute_claim(input.0, tx).await
    }

    fn audit_subject(_access: &Access, input: &Self::Input) -> Option<Uuid> {
        Some(input.0.company_id)
    }
}

#[cfg(test)]
pub(super) async fn claim_synthetic(
    pool: &PgPool,
    input: ClaimInput,
) -> Result<Vec<ClaimedDelivery>, ActionError> {
    match dispatch::<SyntheticEventDeliveryClaim>(
        pool,
        Authority::EventWorker,
        SyntheticClaimInput(input),
    )
    .await
    {
        Ok(rows) => Ok(rows),
        Err(ActionError::NotFound) => Ok(Vec::new()),
        Err(err) => Err(err),
    }
}

/// Input for [`EventDeliveryRenew`].
#[derive(Debug, Clone, Copy, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RenewInput {
    pub company_id: Uuid,
    pub delivery_id: Uuid,
    pub lease_token: Uuid,
    pub lease_ttl_ms: Option<i64>,
}

impl Validate for RenewInput {
    fn validate(&self) -> Result<(), ActionError> {
        self.company_id.validate()?;
        self.delivery_id.validate()?;
        self.lease_token.validate()?;
        if let Some(ttl_ms) = self.lease_ttl_ms
            && !(MIN_LEASE_TTL_MS..=MAX_LEASE_TTL_MS).contains(&ttl_ms)
        {
            return Err(ActionError::Invalid);
        }
        Ok(())
    }
}

/// Updated lease details returned by [`EventDeliveryRenew`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct RenewedLease {
    pub delivery_id: Uuid,
    pub company_id: Uuid,
    pub lease_token: Uuid,
    pub expires_updated: bool,
}

/// Extend an active delivery lease only when the matching token is still unexpired.
pub struct EventDeliveryRenew;

impl Action for EventDeliveryRenew {
    const NAME: &'static str = "core.event_delivery_renew";
    const CAPABILITY: &'static str = "system";
    const AUTHORITY: AuthorityKind = AuthorityKind::EventWorker;
    const CHANGES_ACCESS: bool = false;
    type Input = RenewInput;
    type Output = RenewedLease;

    async fn authorize(
        access: &Access,
        input: &Self::Input,
        tx: &mut Tx<'_>,
    ) -> Result<Scope, ActionError> {
        authorize_worker(access, input.company_id, tx).await
    }

    async fn execute(
        _: &Access,
        _: Self::Input,
        _: &mut Tx<'_>,
    ) -> Result<(Self::Output, Vec<Event>), ActionError> {
        unreachable!("EventDeliveryRenew uses execute_events")
    }

    async fn execute_events(
        _: &Access,
        input: Self::Input,
        tx: &mut Tx<'_>,
    ) -> Result<(Self::Output, Vec<ActionEvent>), ActionError> {
        lock_active_lease(input.company_id, input.delivery_id, input.lease_token, tx).await?;
        let ttl_ms = input.lease_ttl_ms.unwrap_or(DEFAULT_LEASE_TTL_MS);
        let updated = sqlx::query!(
            r#"
            UPDATE event_delivery
            SET lease_expires_at = clock_timestamp() + ($1::bigint * interval '1 millisecond'),
                updated_at = clock_timestamp()
            WHERE id = $2
              AND company_id = $3
              AND status = 'pending'
              AND lease_token = $4
              AND lease_expires_at > clock_timestamp()
            "#,
            ttl_ms,
            input.delivery_id,
            input.company_id,
            input.lease_token
        )
        .execute(&mut **tx)
        .await?;
        if updated.rows_affected() != 1 {
            return Err(ActionError::Conflict);
        }
        Ok((
            RenewedLease {
                delivery_id: input.delivery_id,
                company_id: input.company_id,
                lease_token: input.lease_token,
                expires_updated: true,
            },
            Vec::new(),
        ))
    }

    fn audit_subject(_access: &Access, input: &Self::Input) -> Option<Uuid> {
        Some(input.company_id)
    }
}

/// Renew an active delivery lease; refuses expired, stale, or foreign-company leases.
pub async fn renew(pool: &PgPool, input: RenewInput) -> Result<RenewedLease, ActionError> {
    dispatch::<EventDeliveryRenew>(pool, Authority::EventWorker, input).await
}

/// Input for [`EventDeliveryRelease`].
#[derive(Debug, Clone, PartialEq, Eq, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ReleaseInput {
    pub company_id: Uuid,
    pub delivery_id: Uuid,
    pub lease_token: Uuid,
    #[serde(default)]
    pub error_code: Option<String>,
}

impl Validate for ReleaseInput {
    fn validate(&self) -> Result<(), ActionError> {
        self.company_id.validate()?;
        self.delivery_id.validate()?;
        self.lease_token.validate()?;
        if let Some(code) = &self.error_code
            && !is_valid_code_token(code)
        {
            return Err(ActionError::Invalid);
        }
        Ok(())
    }
}

/// Outcome returned by [`EventDeliveryRelease`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct ReleaseOutcome {
    pub delivery_id: Uuid,
    pub company_id: Uuid,
    pub quarantined: bool,
}

/// Release an active delivery lease back to pending, or quarantine exhausted work
/// (`attempts >= MAX_DELIVERY_ATTEMPTS`) with a code-only error state.
pub struct EventDeliveryRelease;

impl Action for EventDeliveryRelease {
    const NAME: &'static str = "core.event_delivery_release";
    const CAPABILITY: &'static str = "system";
    const AUTHORITY: AuthorityKind = AuthorityKind::EventWorker;
    const CHANGES_ACCESS: bool = false;
    type Input = ReleaseInput;
    type Output = ReleaseOutcome;

    async fn authorize(
        access: &Access,
        input: &Self::Input,
        tx: &mut Tx<'_>,
    ) -> Result<Scope, ActionError> {
        authorize_worker(access, input.company_id, tx).await
    }

    async fn execute(
        _: &Access,
        _: Self::Input,
        _: &mut Tx<'_>,
    ) -> Result<(Self::Output, Vec<Event>), ActionError> {
        unreachable!("EventDeliveryRelease uses execute_events")
    }

    async fn execute_events(
        _: &Access,
        input: Self::Input,
        tx: &mut Tx<'_>,
    ) -> Result<(Self::Output, Vec<ActionEvent>), ActionError> {
        let attempts =
            lock_active_lease(input.company_id, input.delivery_id, input.lease_token, tx).await?;
        let exhausted = attempts >= MAX_DELIVERY_ATTEMPTS;
        let updated = if exhausted {
            let error_code = input
                .error_code
                .as_deref()
                .unwrap_or(ERROR_ATTEMPTS_EXHAUSTED);
            sqlx::query!(
                r#"
                UPDATE event_delivery
                SET status = 'quarantined',
                    lease_token = NULL,
                    lease_expires_at = NULL,
                    quarantined_at = clock_timestamp(),
                    error_code = $5,
                    updated_at = clock_timestamp()
                WHERE id = $1
                  AND company_id = $2
                  AND status = 'pending'
                  AND lease_token = $3
                  AND lease_expires_at > clock_timestamp()
                  AND attempts >= $4
                "#,
                input.delivery_id,
                input.company_id,
                input.lease_token,
                MAX_DELIVERY_ATTEMPTS,
                error_code
            )
            .execute(&mut **tx)
            .await?
        } else {
            sqlx::query!(
                r#"
                UPDATE event_delivery
                SET lease_token = NULL,
                    lease_expires_at = NULL,
                    updated_at = clock_timestamp()
                WHERE id = $1
                  AND company_id = $2
                  AND status = 'pending'
                  AND lease_token = $3
                  AND lease_expires_at > clock_timestamp()
                  AND attempts < $4
                "#,
                input.delivery_id,
                input.company_id,
                input.lease_token,
                MAX_DELIVERY_ATTEMPTS
            )
            .execute(&mut **tx)
            .await?
        };
        if updated.rows_affected() != 1 {
            return Err(ActionError::Conflict);
        }
        Ok((
            ReleaseOutcome {
                delivery_id: input.delivery_id,
                company_id: input.company_id,
                quarantined: exhausted,
            },
            Vec::new(),
        ))
    }

    fn audit_subject(_access: &Access, input: &Self::Input) -> Option<Uuid> {
        Some(input.company_id)
    }
}

/// Release an active delivery lease back to pending, or quarantine it if final
/// attempt (`MAX_DELIVERY_ATTEMPTS`) has been reached; refuses stale or expired leases.
pub async fn release(pool: &PgPool, input: ReleaseInput) -> Result<ReleaseOutcome, ActionError> {
    dispatch::<EventDeliveryRelease>(pool, Authority::EventWorker, input).await
}

/// Input for [`EventDeliveryAck`].
#[derive(Debug, Clone, Copy, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AckInput {
    pub company_id: Uuid,
    pub delivery_id: Uuid,
    pub lease_token: Uuid,
}

impl Validate for AckInput {
    fn validate(&self) -> Result<(), ActionError> {
        self.company_id.validate()?;
        self.delivery_id.validate()?;
        self.lease_token.validate()?;
        Ok(())
    }
}

/// Outcome returned by [`EventDeliveryAck`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct AckOutcome {
    pub delivery_id: Uuid,
    pub company_id: Uuid,
    pub delivered: bool,
}

/// Acknowledge a leased pending delivery as delivered when the matching lease is active.
pub struct EventDeliveryAck;

impl Action for EventDeliveryAck {
    const NAME: &'static str = "core.event_delivery_ack";
    const CAPABILITY: &'static str = "system";
    const AUTHORITY: AuthorityKind = AuthorityKind::EventWorker;
    const CHANGES_ACCESS: bool = false;
    type Input = AckInput;
    type Output = AckOutcome;

    async fn authorize(
        access: &Access,
        input: &Self::Input,
        tx: &mut Tx<'_>,
    ) -> Result<Scope, ActionError> {
        authorize_worker(access, input.company_id, tx).await
    }

    async fn execute(
        _: &Access,
        _: Self::Input,
        _: &mut Tx<'_>,
    ) -> Result<(Self::Output, Vec<Event>), ActionError> {
        unreachable!("EventDeliveryAck uses execute_events")
    }

    async fn execute_events(
        _: &Access,
        input: Self::Input,
        tx: &mut Tx<'_>,
    ) -> Result<(Self::Output, Vec<ActionEvent>), ActionError> {
        let lease =
            lock_active_lease_details(input.company_id, input.delivery_id, input.lease_token, tx)
                .await?;
        let receipt_company = sqlx::query_scalar!(
            "SELECT company_id FROM event_receipt WHERE event_id = $1 AND subscriber = $2",
            lease.event_id,
            lease.subscriber
        )
        .fetch_optional(&mut **tx)
        .await?
        .ok_or(ActionError::NotFound)?;
        if receipt_company != input.company_id {
            return Err(ActionError::Denied);
        }

        let updated = sqlx::query!(
            r#"
            UPDATE event_delivery
            SET status = 'delivered',
                lease_token = NULL,
                lease_expires_at = NULL,
                delivered_at = clock_timestamp(),
                error_code = NULL,
                updated_at = clock_timestamp()
            WHERE id = $1
              AND company_id = $2
              AND status = 'pending'
              AND lease_token = $3
              AND lease_expires_at > clock_timestamp()
              AND EXISTS (
                  SELECT 1
                  FROM event_receipt r
                  WHERE r.event_id = event_delivery.event_id
                    AND r.subscriber = event_delivery.subscriber
                    AND r.company_id = event_delivery.company_id
              )
            "#,
            input.delivery_id,
            input.company_id,
            input.lease_token
        )
        .execute(&mut **tx)
        .await?;
        if updated.rows_affected() != 1 {
            return Err(ActionError::Conflict);
        }
        Ok((
            AckOutcome {
                delivery_id: input.delivery_id,
                company_id: input.company_id,
                delivered: true,
            },
            Vec::new(),
        ))
    }

    fn audit_subject(_access: &Access, input: &Self::Input) -> Option<Uuid> {
        Some(input.delivery_id)
    }
}

/// Acknowledge a leased pending delivery as delivered once a matching receipt exists.
pub async fn ack(pool: &PgPool, input: AckInput) -> Result<AckOutcome, ActionError> {
    dispatch::<EventDeliveryAck>(pool, Authority::EventWorker, input).await
}

/// Input for [`EventDeliveryDeferDisabled`].
#[derive(Debug, Clone, Copy, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DeferDisabledInput {
    pub company_id: Uuid,
    pub delivery_id: Uuid,
    pub lease_token: Uuid,
}

impl Validate for DeferDisabledInput {
    fn validate(&self) -> Result<(), ActionError> {
        self.company_id.validate()?;
        self.delivery_id.validate()?;
        self.lease_token.validate()?;
        Ok(())
    }
}

/// Outcome returned by [`EventDeliveryDeferDisabled`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct DeferDisabledOutcome {
    pub delivery_id: Uuid,
    pub company_id: Uuid,
    pub attempts: i16,
}

/// Release a leased delivery for a currently disabled plugin back to pending
/// without charging an attempt or quarantining on final attempt.
pub struct EventDeliveryDeferDisabled;

impl Action for EventDeliveryDeferDisabled {
    const NAME: &'static str = "core.event_delivery_defer_disabled";
    const CAPABILITY: &'static str = "system";
    const AUTHORITY: AuthorityKind = AuthorityKind::EventWorker;
    const CHANGES_ACCESS: bool = false;
    type Input = DeferDisabledInput;
    type Output = DeferDisabledOutcome;

    async fn authorize(
        access: &Access,
        input: &Self::Input,
        tx: &mut Tx<'_>,
    ) -> Result<Scope, ActionError> {
        authorize_worker(access, input.company_id, tx).await
    }

    async fn execute(
        _: &Access,
        _: Self::Input,
        _: &mut Tx<'_>,
    ) -> Result<(Self::Output, Vec<Event>), ActionError> {
        unreachable!("EventDeliveryDeferDisabled uses execute_events")
    }

    async fn execute_events(
        _: &Access,
        input: Self::Input,
        tx: &mut Tx<'_>,
    ) -> Result<(Self::Output, Vec<ActionEvent>), ActionError> {
        let lease =
            lock_active_lease_details(input.company_id, input.delivery_id, input.lease_token, tx)
                .await?;
        if lease.plugin == "core" {
            return Err(ActionError::Conflict);
        }
        let enabled = sqlx::query_scalar!(
            "SELECT enabled FROM plugin_state WHERE plugin = $1",
            lease.plugin
        )
        .fetch_optional(&mut **tx)
        .await?
        .unwrap_or(false);
        if enabled {
            return Err(ActionError::Conflict);
        }

        let attempts = sqlx::query_scalar!(
            r#"
            UPDATE event_delivery
            SET lease_token = NULL,
                lease_expires_at = NULL,
                attempts = GREATEST(attempts - 1, 0),
                updated_at = clock_timestamp()
            WHERE id = $1
              AND company_id = $2
              AND status = 'pending'
              AND lease_token = $3
              AND lease_expires_at > clock_timestamp()
            RETURNING attempts
            "#,
            input.delivery_id,
            input.company_id,
            input.lease_token
        )
        .fetch_optional(&mut **tx)
        .await?
        .ok_or(ActionError::Conflict)?;

        Ok((
            DeferDisabledOutcome {
                delivery_id: input.delivery_id,
                company_id: input.company_id,
                attempts,
            },
            Vec::new(),
        ))
    }

    fn audit_subject(_access: &Access, input: &Self::Input) -> Option<Uuid> {
        Some(input.delivery_id)
    }
}

/// Release a leased delivery for a disabled plugin back to pending without charging an attempt.
pub async fn defer_disabled(
    pool: &PgPool,
    input: DeferDisabledInput,
) -> Result<DeferDisabledOutcome, ActionError> {
    dispatch::<EventDeliveryDeferDisabled>(pool, Authority::EventWorker, input).await
}

/// Input for [`EventDeliveryRetry`].
#[derive(Debug, Clone, PartialEq, Eq, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RetryInput {
    pub company_id: Uuid,
    pub delivery_id: Uuid,
    pub lease_token: Uuid,
    pub error_code: String,
    #[serde(default)]
    pub backoff_ms: Option<i64>,
}

impl Validate for RetryInput {
    fn validate(&self) -> Result<(), ActionError> {
        self.company_id.validate()?;
        self.delivery_id.validate()?;
        self.lease_token.validate()?;
        if !is_valid_code_token(&self.error_code) {
            return Err(ActionError::Invalid);
        }
        if let Some(backoff) = self.backoff_ms
            && !(0..=MAX_RETRY_BACKOFF_MS).contains(&backoff)
        {
            return Err(ActionError::Invalid);
        }
        Ok(())
    }
}

/// Outcome returned by [`EventDeliveryRetry`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct RetryOutcome {
    pub delivery_id: Uuid,
    pub company_id: Uuid,
    pub attempts: i16,
    pub quarantined: bool,
    pub backoff_ms: i64,
}

/// Schedule a leased delivery for retry with capped exponential backoff and a code-only
/// error code, or quarantine it once `MAX_DELIVERY_ATTEMPTS` is reached.
pub struct EventDeliveryRetry;

impl Action for EventDeliveryRetry {
    const NAME: &'static str = "core.event_delivery_retry";
    const CAPABILITY: &'static str = "system";
    const AUTHORITY: AuthorityKind = AuthorityKind::EventWorker;
    const CHANGES_ACCESS: bool = false;
    type Input = RetryInput;
    type Output = RetryOutcome;

    async fn authorize(
        access: &Access,
        input: &Self::Input,
        tx: &mut Tx<'_>,
    ) -> Result<Scope, ActionError> {
        authorize_worker(access, input.company_id, tx).await
    }

    async fn execute(
        _: &Access,
        _: Self::Input,
        _: &mut Tx<'_>,
    ) -> Result<(Self::Output, Vec<Event>), ActionError> {
        unreachable!("EventDeliveryRetry uses execute_events")
    }

    async fn execute_events(
        _: &Access,
        input: Self::Input,
        tx: &mut Tx<'_>,
    ) -> Result<(Self::Output, Vec<ActionEvent>), ActionError> {
        let attempts =
            lock_active_lease(input.company_id, input.delivery_id, input.lease_token, tx).await?;
        let exhausted = attempts >= MAX_DELIVERY_ATTEMPTS;
        let backoff_ms = if exhausted {
            0
        } else {
            input
                .backoff_ms
                .unwrap_or_else(|| retry_backoff_ms(attempts))
        };
        let updated = if exhausted {
            sqlx::query!(
                r#"
                UPDATE event_delivery
                SET status = 'quarantined',
                    lease_token = NULL,
                    lease_expires_at = NULL,
                    quarantined_at = clock_timestamp(),
                    error_code = $5,
                    updated_at = clock_timestamp()
                WHERE id = $1
                  AND company_id = $2
                  AND status = 'pending'
                  AND lease_token = $3
                  AND lease_expires_at > clock_timestamp()
                  AND attempts >= $4
                "#,
                input.delivery_id,
                input.company_id,
                input.lease_token,
                MAX_DELIVERY_ATTEMPTS,
                input.error_code
            )
            .execute(&mut **tx)
            .await?
        } else {
            sqlx::query!(
                r#"
                UPDATE event_delivery
                SET lease_token = NULL,
                    lease_expires_at = NULL,
                    next_attempt_at = clock_timestamp() + ($5::bigint * interval '1 millisecond'),
                    error_code = $6,
                    updated_at = clock_timestamp()
                WHERE id = $1
                  AND company_id = $2
                  AND status = 'pending'
                  AND lease_token = $3
                  AND lease_expires_at > clock_timestamp()
                  AND attempts < $4
                "#,
                input.delivery_id,
                input.company_id,
                input.lease_token,
                MAX_DELIVERY_ATTEMPTS,
                backoff_ms,
                input.error_code
            )
            .execute(&mut **tx)
            .await?
        };
        if updated.rows_affected() != 1 {
            return Err(ActionError::Conflict);
        }
        Ok((
            RetryOutcome {
                delivery_id: input.delivery_id,
                company_id: input.company_id,
                attempts,
                quarantined: exhausted,
                backoff_ms,
            },
            Vec::new(),
        ))
    }

    fn audit_subject(_access: &Access, input: &Self::Input) -> Option<Uuid> {
        Some(input.delivery_id)
    }
}

/// Schedule a retry with capped backoff or quarantine on final attempt.
pub async fn retry(pool: &PgPool, input: RetryInput) -> Result<RetryOutcome, ActionError> {
    dispatch::<EventDeliveryRetry>(pool, Authority::EventWorker, input).await
}

/// Input for [`EventDeliveryQuarantine`].
#[derive(Debug, Clone, PartialEq, Eq, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct QuarantineInput {
    pub company_id: Uuid,
    pub delivery_id: Uuid,
    pub lease_token: Uuid,
    pub error_code: String,
}

impl Validate for QuarantineInput {
    fn validate(&self) -> Result<(), ActionError> {
        self.company_id.validate()?;
        self.delivery_id.validate()?;
        self.lease_token.validate()?;
        if !is_valid_code_token(&self.error_code) {
            return Err(ActionError::Invalid);
        }
        Ok(())
    }
}

/// Outcome returned by [`EventDeliveryQuarantine`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct QuarantineOutcome {
    pub delivery_id: Uuid,
    pub company_id: Uuid,
    pub quarantined: bool,
}

/// Immediately quarantine a leased delivery (e.g., poison or unknown-version event)
/// with a code-only `error_code`.
pub struct EventDeliveryQuarantine;

impl Action for EventDeliveryQuarantine {
    const NAME: &'static str = "core.event_delivery_quarantine";
    const CAPABILITY: &'static str = "system";
    const AUTHORITY: AuthorityKind = AuthorityKind::EventWorker;
    const CHANGES_ACCESS: bool = false;
    type Input = QuarantineInput;
    type Output = QuarantineOutcome;

    async fn authorize(
        access: &Access,
        input: &Self::Input,
        tx: &mut Tx<'_>,
    ) -> Result<Scope, ActionError> {
        authorize_worker(access, input.company_id, tx).await
    }

    async fn execute(
        _: &Access,
        _: Self::Input,
        _: &mut Tx<'_>,
    ) -> Result<(Self::Output, Vec<Event>), ActionError> {
        unreachable!("EventDeliveryQuarantine uses execute_events")
    }

    async fn execute_events(
        _: &Access,
        input: Self::Input,
        tx: &mut Tx<'_>,
    ) -> Result<(Self::Output, Vec<ActionEvent>), ActionError> {
        lock_active_lease(input.company_id, input.delivery_id, input.lease_token, tx).await?;
        let updated = sqlx::query!(
            r#"
            UPDATE event_delivery
            SET status = 'quarantined',
                lease_token = NULL,
                lease_expires_at = NULL,
                quarantined_at = clock_timestamp(),
                error_code = $4,
                updated_at = clock_timestamp()
            WHERE id = $1
              AND company_id = $2
              AND status = 'pending'
              AND lease_token = $3
              AND lease_expires_at > clock_timestamp()
            "#,
            input.delivery_id,
            input.company_id,
            input.lease_token,
            input.error_code
        )
        .execute(&mut **tx)
        .await?;
        if updated.rows_affected() != 1 {
            return Err(ActionError::Conflict);
        }
        Ok((
            QuarantineOutcome {
                delivery_id: input.delivery_id,
                company_id: input.company_id,
                quarantined: true,
            },
            Vec::new(),
        ))
    }

    fn audit_subject(_access: &Access, input: &Self::Input) -> Option<Uuid> {
        Some(input.delivery_id)
    }
}

/// Immediately quarantine a leased delivery with a code-only error.
pub async fn quarantine(
    pool: &PgPool,
    input: QuarantineInput,
) -> Result<QuarantineOutcome, ActionError> {
    dispatch::<EventDeliveryQuarantine>(pool, Authority::EventWorker, input).await
}

/// Previously recorded idempotent receipt for `(event_id, subscriber)`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, serde::Deserialize)]
pub struct PriorReceipt {
    pub id: Uuid,
    pub delivery_id: Option<Uuid>,
    pub action: String,
    pub subject: Uuid,
    pub result: serde_json::Value,
}

/// Result of claiming an idempotent receipt slot inside an action transaction.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ReceiptState {
    /// No prior receipt exists; the caller holds the per-`(event_id, subscriber)` lock
    /// and should apply its effect then call [`save_receipt_in_tx`].
    Fresh,
    /// A receipt already committed; the caller should return the prior result without
    /// applying another effect or emitting duplicate events.
    Duplicate(PriorReceipt),
}

fn receipt_lock_key(event_id: Uuid, subscriber: &str) -> (i32, i32) {
    use sha2::{Digest, Sha256};
    let mut hasher = Sha256::new();
    hasher.update(event_id.as_bytes());
    hasher.update([0]);
    hasher.update(subscriber.as_bytes());
    let digest = hasher.finalize();
    (
        i32::from_be_bytes([digest[0], digest[1], digest[2], digest[3]]),
        i32::from_be_bytes([digest[4], digest[5], digest[6], digest[7]]),
    )
}

/// Acquire the per-`(event_id, subscriber)` transaction lock and check for a prior receipt.
pub async fn claim_receipt_in_tx(
    tx: &mut Tx<'_>,
    company_id: Uuid,
    event_id: Uuid,
    subscriber: &str,
) -> Result<ReceiptState, ActionError> {
    company_id.validate()?;
    event_id.validate()?;
    if !is_valid_code_token(subscriber) {
        return Err(ActionError::Invalid);
    }
    let (k1, k2) = receipt_lock_key(event_id, subscriber);
    sqlx::query!("SELECT pg_advisory_xact_lock($1, $2)", k1, k2)
        .execute(&mut **tx)
        .await?;

    let existing = sqlx::query!(
        r#"
        SELECT id, company_id, delivery_id, action, subject, result
        FROM event_receipt
        WHERE event_id = $1 AND subscriber = $2
        "#,
        event_id,
        subscriber
    )
    .fetch_optional(&mut **tx)
    .await?;

    let Some(row) = existing else {
        return Ok(ReceiptState::Fresh);
    };
    if row.company_id != company_id {
        return Err(ActionError::Denied);
    }
    Ok(ReceiptState::Duplicate(PriorReceipt {
        id: row.id,
        delivery_id: row.delivery_id,
        action: row.action,
        subject: row.subject,
        result: row.result,
    }))
}

/// Persist an append-only receipt row inside the same transaction as the consumer's effect.
#[allow(clippy::too_many_arguments)]
pub async fn save_receipt_in_tx(
    tx: &mut Tx<'_>,
    actor: Uuid,
    company_id: Uuid,
    event_id: Uuid,
    subscriber: &str,
    delivery_id: Option<Uuid>,
    action: &str,
    subject: Uuid,
    result: &serde_json::Value,
) -> Result<Uuid, ActionError> {
    actor.validate()?;
    company_id.validate()?;
    event_id.validate()?;
    subject.validate()?;
    if !is_valid_code_token(subscriber) || !is_valid_action_name(action) {
        return Err(ActionError::Invalid);
    }
    if let Some(did) = delivery_id {
        did.validate()?;
        let matches_delivery = sqlx::query_scalar!(
            r#"
            SELECT EXISTS(
                SELECT 1
                FROM event_delivery
                WHERE id = $1
                  AND company_id = $2
                  AND event_id = $3
                  AND subscriber = $4
            ) AS "ok!"
            "#,
            did,
            company_id,
            event_id,
            subscriber
        )
        .fetch_one(&mut **tx)
        .await?;
        if !matches_delivery {
            return Err(ActionError::Denied);
        }
    }

    let id = Uuid::now_v7();
    sqlx::query!(
        r#"
        INSERT INTO event_receipt
            (id, created_by, company_id, event_id, subscriber, delivery_id, action, subject, result)
        VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9)
        "#,
        id,
        actor,
        company_id,
        event_id,
        subscriber,
        delivery_id,
        action,
        subject,
        result
    )
    .execute(&mut **tx)
    .await?;
    Ok(id)
}

/// Input for [`EventReceiptRecord`].
#[derive(Debug, Clone, PartialEq, Eq, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ReceiptRecordInput {
    pub action: String,
    pub subject: Uuid,
    #[serde(default)]
    pub result: serde_json::Value,
}

impl Validate for ReceiptRecordInput {
    fn validate(&self) -> Result<(), ActionError> {
        if !is_valid_action_name(&self.action) {
            return Err(ActionError::Invalid);
        }
        self.subject.validate()?;
        Ok(())
    }
}

/// Outcome returned by [`EventReceiptRecord`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, serde::Deserialize)]
pub struct ReceiptRecordOutcome {
    pub receipt_id: Uuid,
    pub company_id: Uuid,
    pub event_id: Uuid,
    pub subscriber: String,
    pub delivery_id: Option<Uuid>,
    pub action: String,
    pub subject: Uuid,
    pub result: serde_json::Value,
    pub duplicate: bool,
}

/// Atomically record an idempotent consumer receipt bound to an active delivery lease,
/// or return the prior receipt when `(event_id, subscriber)` already committed.
pub struct EventReceiptRecord;

impl Action for EventReceiptRecord {
    const NAME: &'static str = "core.event_receipt_record";
    const CAPABILITY: &'static str = "system";
    const AUTHORITY: AuthorityKind = AuthorityKind::EventConsumer;
    const CHANGES_ACCESS: bool = false;
    type Input = ReceiptRecordInput;
    type Output = ReceiptRecordOutcome;

    async fn authorize(
        access: &Access,
        input: &Self::Input,
        _: &mut Tx<'_>,
    ) -> Result<Scope, ActionError> {
        let consumer = access.consumer().ok_or(ActionError::Denied)?;
        let (action_plugin, _) = input.action.split_once('.').ok_or(ActionError::Invalid)?;
        if action_plugin != consumer.plugin() {
            return Err(ActionError::Denied);
        }
        Ok(Scope::Own)
    }

    async fn execute(
        _: &Access,
        _: Self::Input,
        _: &mut Tx<'_>,
    ) -> Result<(Self::Output, Vec<Event>), ActionError> {
        unreachable!("EventReceiptRecord uses execute_events")
    }

    async fn execute_events(
        access: &Access,
        input: Self::Input,
        tx: &mut Tx<'_>,
    ) -> Result<(Self::Output, Vec<ActionEvent>), ActionError> {
        let consumer = access.consumer().ok_or(ActionError::Denied)?;
        match claim_receipt_in_tx(
            tx,
            consumer.company_id(),
            consumer.event_id(),
            consumer.subscriber(),
        )
        .await?
        {
            ReceiptState::Duplicate(prior) => Ok((
                ReceiptRecordOutcome {
                    receipt_id: prior.id,
                    company_id: consumer.company_id(),
                    event_id: consumer.event_id(),
                    subscriber: consumer.subscriber().to_owned(),
                    delivery_id: prior.delivery_id,
                    action: prior.action,
                    subject: prior.subject,
                    result: prior.result,
                    duplicate: true,
                },
                Vec::new(),
            )),
            ReceiptState::Fresh => {
                let receipt_id = save_receipt_in_tx(
                    tx,
                    access.actor,
                    consumer.company_id(),
                    consumer.event_id(),
                    consumer.subscriber(),
                    Some(consumer.delivery_id()),
                    &input.action,
                    input.subject,
                    &input.result,
                )
                .await?;
                Ok((
                    ReceiptRecordOutcome {
                        receipt_id,
                        company_id: consumer.company_id(),
                        event_id: consumer.event_id(),
                        subscriber: consumer.subscriber().to_owned(),
                        delivery_id: Some(consumer.delivery_id()),
                        action: input.action,
                        subject: input.subject,
                        result: input.result,
                        duplicate: false,
                    },
                    Vec::new(),
                ))
            }
        }
    }

    fn audit_subject(_access: &Access, input: &Self::Input) -> Option<Uuid> {
        Some(input.subject)
    }
}

/// Record an idempotent receipt under the narrow consumer authority, returning the prior
/// receipt if `(event_id, subscriber)` already succeeded.
pub async fn record_receipt(
    pool: &PgPool,
    lease: &ConsumerLease,
    input: ReceiptRecordInput,
) -> Result<ReceiptRecordOutcome, ActionError> {
    run_consumer::<EventReceiptRecord>(pool, lease, input).await
}

/// Input for [`EventDeliveryReplay`].
#[derive(Debug, Clone, Copy, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ReplayInput {
    pub delivery_id: Uuid,
}

impl Validate for ReplayInput {
    fn validate(&self) -> Result<(), ActionError> {
        self.delivery_id.validate()
    }
}

/// Outcome returned by [`EventDeliveryReplay`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ReplayOutcome {
    pub delivery_id: Uuid,
    pub company_id: Uuid,
    pub status: String,
}

/// Re-queue a quarantined delivery for an authorised company administrator (`admin.settings`, All).
pub struct EventDeliveryReplay;

impl Action for EventDeliveryReplay {
    const NAME: &'static str = "core.event_delivery_replay";
    const CAPABILITY: &'static str = "admin.settings";
    const AUTHORITY: AuthorityKind = AuthorityKind::Session;
    const CHANGES_ACCESS: bool = false;
    type Input = ReplayInput;
    type Output = ReplayOutcome;

    async fn authorize(
        access: &Access,
        input: &Self::Input,
        tx: &mut Tx<'_>,
    ) -> Result<Scope, ActionError> {
        if access.scope != Scope::All {
            return Err(ActionError::Denied);
        }
        let company_id = access.company_id(tx).await?;
        let row = sqlx::query!(
            r#"
            SELECT company_id, status
            FROM event_delivery
            WHERE id = $1
            FOR UPDATE
            "#,
            input.delivery_id
        )
        .fetch_optional(&mut **tx)
        .await?
        .ok_or(ActionError::NotFound)?;

        if row.company_id != company_id {
            return Err(ActionError::Denied);
        }
        if row.status != "quarantined" {
            return Err(ActionError::Conflict);
        }
        Ok(Scope::All)
    }

    async fn execute(
        _: &Access,
        _: Self::Input,
        _: &mut Tx<'_>,
    ) -> Result<(Self::Output, Vec<Event>), ActionError> {
        unreachable!("EventDeliveryReplay uses execute_events")
    }

    async fn execute_events(
        access: &Access,
        input: Self::Input,
        tx: &mut Tx<'_>,
    ) -> Result<(Self::Output, Vec<ActionEvent>), ActionError> {
        let company_id = access.company_id(tx).await?;
        let updated = sqlx::query!(
            r#"
            UPDATE event_delivery
            SET status = 'pending',
                attempts = 0,
                lease_token = NULL,
                lease_expires_at = NULL,
                next_attempt_at = clock_timestamp(),
                delivered_at = NULL,
                quarantined_at = NULL,
                error_code = NULL,
                updated_at = clock_timestamp()
            WHERE id = $1
              AND company_id = $2
              AND status = 'quarantined'
            "#,
            input.delivery_id,
            company_id
        )
        .execute(&mut **tx)
        .await?;
        if updated.rows_affected() != 1 {
            return Err(ActionError::Conflict);
        }
        Ok((
            ReplayOutcome {
                delivery_id: input.delivery_id,
                company_id,
                status: "pending".to_owned(),
            },
            Vec::new(),
        ))
    }

    fn audit_subject(_access: &Access, input: &Self::Input) -> Option<Uuid> {
        Some(input.delivery_id)
    }
}

/// Re-queue a quarantined delivery for replay as an authorised company administrator.
pub async fn replay(ctx: &Ctx<'_>, input: ReplayInput) -> Result<ReplayOutcome, ActionError> {
    run::<EventDeliveryReplay>(ctx, input).await
}
