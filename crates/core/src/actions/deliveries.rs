//! Durable per-subscriber event fan-out and delivery leasing (ADR 0032).
//!
//! Core actions persist one `event_delivery` row per `(event_id, subscriber)`
//! with a unique pair key, mark fan-out complete atomically, and claim bounded
//! batches with `FOR UPDATE SKIP LOCKED` under a tokenised lease.

use super::*;
use crate::plugin;
use std::collections::BTreeSet;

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
/// Maximum claim/delivery attempts before a delivery stops being claimable.
pub const MAX_DELIVERY_ATTEMPTS: i16 = 8;

fn is_valid_subscriber_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 64
        && id.as_bytes()[0].is_ascii_lowercase()
        && id.bytes().all(|b| {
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

/// Registered event subscriber descriptor validated against the plugin registry.
#[derive(Debug, Clone, PartialEq, Eq, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Subscriber {
    pub id: String,
    pub plugin: String,
    pub kinds: Vec<String>,
}

impl Subscriber {
    /// Construct and validate a registered subscriber descriptor.
    pub fn new(
        id: impl Into<String>,
        plugin: impl Into<String>,
        kinds: impl IntoIterator<Item = impl Into<String>>,
    ) -> Result<Self, ActionError> {
        let sub = Self {
            id: id.into(),
            plugin: plugin.into(),
            kinds: kinds.into_iter().map(Into::into).collect(),
        };
        sub.validate()?;
        Ok(sub)
    }
}

impl Validate for Subscriber {
    fn validate(&self) -> Result<(), ActionError> {
        if !is_valid_subscriber_id(&self.id) || self.kinds.is_empty() {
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
}

/// Build the registered subscribers declared by loaded plugin manifests.
pub fn registered_subscribers() -> Result<Vec<Subscriber>, ActionError> {
    let registry = plugin::registry().map_err(|_| ActionError::Storage)?;
    let mut subscribers = Vec::new();
    for manifest in registry.values() {
        if manifest.events.listens.is_empty() {
            continue;
        }
        subscribers.push(Subscriber::new(
            manifest.id.clone(),
            manifest.id.clone(),
            manifest.events.listens.clone(),
        )?);
    }
    Ok(subscribers)
}

async fn authorize_worker(
    access: &Access,
    company_id: Uuid,
    tx: &mut Tx<'_>,
) -> Result<Scope, ActionError> {
    if access.actor != EVENT_WORKER {
        return Err(ActionError::Denied);
    }
    let exists = sqlx::query_scalar!("SELECT id FROM company WHERE id = $1", company_id)
        .fetch_optional(&mut **tx)
        .await?;
    if exists.is_none() {
        return Err(ActionError::Denied);
    }
    Ok(Scope::Own)
}

async fn lock_active_lease(
    company_id: Uuid,
    delivery_id: Uuid,
    lease_token: Uuid,
    tx: &mut Tx<'_>,
) -> Result<(), ActionError> {
    let row = sqlx::query!(
        r#"
        SELECT company_id, status, lease_token,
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
    Ok(())
}

/// Input for [`EventFanOut`].
#[derive(Debug, Clone, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FanOutInput {
    pub company_id: Uuid,
    pub subscribers: Vec<Subscriber>,
    pub limit: Option<usize>,
}

impl Validate for FanOutInput {
    fn validate(&self) -> Result<(), ActionError> {
        self.company_id.validate()?;
        if self.subscribers.is_empty() {
            return Err(ActionError::Invalid);
        }
        if let Some(limit) = self.limit
            && (limit == 0 || limit > MAX_FAN_OUT_LIMIT)
        {
            return Err(ActionError::Invalid);
        }
        let mut seen = BTreeSet::new();
        for sub in &self.subscribers {
            sub.validate()?;
            if !seen.insert(sub.id.as_str()) {
                return Err(ActionError::Invalid);
            }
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
/// registered subscriber, and stamp `event.fanned_out_at`.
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
        let limit = i64::try_from(input.limit.unwrap_or(DEFAULT_FAN_OUT_LIMIT))
            .map_err(|_| ActionError::Invalid)?;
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
            input.company_id,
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
            for sub in &input.subscribers {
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
                access.actor,
                input.company_id,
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
            input.company_id
        )
        .execute(&mut **tx)
        .await?;
        if updated.rows_affected() != fanned_ids.len() as u64 {
            return Err(ActionError::Conflict);
        }

        Ok((
            FanOutOutcome {
                company_id: input.company_id,
                events_fanned_out: fanned_ids.len(),
                deliveries_created,
            },
            Vec::new(),
        ))
    }

    fn audit_subject(_access: &Access, output: &Self::Output) -> Option<Uuid> {
        Some(output.company_id)
    }
}

/// Fan out pending company events into per-subscriber deliveries.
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

/// Input for [`EventDeliveryClaim`].
#[derive(Debug, Clone, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ClaimInput {
    pub company_id: Uuid,
    pub subscribers: Option<Vec<String>>,
    pub limit: Option<usize>,
    pub lease_ttl_ms: Option<i64>,
}

impl Validate for ClaimInput {
    fn validate(&self) -> Result<(), ActionError> {
        self.company_id.validate()?;
        if let Some(limit) = self.limit
            && (limit == 0 || limit > MAX_CLAIM_LIMIT)
        {
            return Err(ActionError::Invalid);
        }
        if let Some(ttl_ms) = self.lease_ttl_ms
            && !(MIN_LEASE_TTL_MS..=MAX_LEASE_TTL_MS).contains(&ttl_ms)
        {
            return Err(ActionError::Invalid);
        }
        if let Some(subs) = &self.subscribers {
            if subs.is_empty() {
                return Err(ActionError::Invalid);
            }
            let mut seen = BTreeSet::new();
            for sub in subs {
                if !is_valid_subscriber_id(sub) || !seen.insert(sub.as_str()) {
                    return Err(ActionError::Invalid);
                }
            }
        }
        Ok(())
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

/// Claim a bounded batch of pending or expired-lease deliveries using `SKIP LOCKED`.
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
        let limit = i64::try_from(input.limit.unwrap_or(DEFAULT_CLAIM_LIMIT))
            .map_err(|_| ActionError::Invalid)?;
        let ttl_ms = input.lease_ttl_ms.unwrap_or(DEFAULT_LEASE_TTL_MS);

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
            return Err(ActionError::NotFound);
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

    fn audit_subject(_access: &Access, output: &Self::Output) -> Option<Uuid> {
        output.first().map(|d| d.company_id)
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

    fn audit_subject(_access: &Access, output: &Self::Output) -> Option<Uuid> {
        Some(output.company_id)
    }
}

/// Renew an active delivery lease; refuses expired, stale, or foreign-company leases.
pub async fn renew(pool: &PgPool, input: RenewInput) -> Result<RenewedLease, ActionError> {
    dispatch::<EventDeliveryRenew>(pool, Authority::EventWorker, input).await
}

/// Input for [`EventDeliveryRelease`].
#[derive(Debug, Clone, Copy, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ReleaseInput {
    pub company_id: Uuid,
    pub delivery_id: Uuid,
    pub lease_token: Uuid,
}

impl Validate for ReleaseInput {
    fn validate(&self) -> Result<(), ActionError> {
        self.company_id.validate()?;
        self.delivery_id.validate()?;
        self.lease_token.validate()?;
        Ok(())
    }
}

/// Release an active delivery lease back to pending without advancing retries.
pub struct EventDeliveryRelease;

impl Action for EventDeliveryRelease {
    const NAME: &'static str = "core.event_delivery_release";
    const CAPABILITY: &'static str = "system";
    const AUTHORITY: AuthorityKind = AuthorityKind::EventWorker;
    const CHANGES_ACCESS: bool = false;
    type Input = ReleaseInput;
    type Output = Uuid;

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
        lock_active_lease(input.company_id, input.delivery_id, input.lease_token, tx).await?;
        let updated = sqlx::query!(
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
        Ok((input.company_id, Vec::new()))
    }

    fn audit_subject(_access: &Access, output: &Self::Output) -> Option<Uuid> {
        Some(*output)
    }
}

/// Release an active delivery lease back to pending; refuses stale or expired leases.
pub async fn release(pool: &PgPool, input: ReleaseInput) -> Result<(), ActionError> {
    dispatch::<EventDeliveryRelease>(pool, Authority::EventWorker, input)
        .await
        .map(|_| ())
}
