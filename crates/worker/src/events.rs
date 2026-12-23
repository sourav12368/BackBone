//! Durable per-subscriber event consumer worker (ADR 0031, ADR 0032).
//!
//! Fans out company events, claims bounded batches under `SKIP LOCKED` leases,
//! dispatches only registered handlers after checking company, plugin switches,
//! and payload validity, and acknowledges, retries with capped backoff, or
//! quarantines using code-only diagnostics without ever logging payloads.

use backbone_core::{
    actions::{
        ActionError, EventPayload, EventPayloadError,
        deliveries::{
            self, AckInput, ClaimInput, ClaimedDelivery, ConsumerLease, DEFAULT_CLAIM_LIMIT,
            DEFAULT_LEASE_TTL_MS, DeferDisabledInput, FanOutInput, QuarantineInput, RetryInput,
        },
    },
    db::PgPool,
    plugin,
};
use std::{
    collections::{BTreeMap, BTreeSet},
    fmt, io,
    pin::Pin,
    sync::Arc,
    time::Duration,
};
use uuid::Uuid;

/// Outcome returned by an event consumer handler.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HandlerError {
    /// Transient failure: release lease for capped-backoff retry up to max attempts.
    Transient(&'static str),
    /// Permanent or poison failure: quarantine immediately with code-only error.
    Poison(&'static str),
    /// Plugin was switched off: release lease back to pending without fault.
    PluginDisabled,
}

impl From<ActionError> for HandlerError {
    fn from(err: ActionError) -> Self {
        match err {
            ActionError::PluginDisabled => Self::PluginDisabled,
            // A refusal with a plain reason is a permanent answer, like an invalid payload;
            // retrying it would never change it.
            ActionError::Invalid | ActionError::Refused(_) => {
                Self::Poison(deliveries::ERROR_INVALID_PAYLOAD)
            }
            ActionError::Denied => Self::Poison("delivery.consumer_denied"),
            ActionError::Conflict
            | ActionError::NotFound
            | ActionError::TooLarge
            | ActionError::Confirmation
            | ActionError::Reason
            | ActionError::StepUp
            | ActionError::Held
            | ActionError::Retention(_)
            | ActionError::Dependencies(_)
            | ActionError::Storage => Self::Transient(deliveries::ERROR_TRANSIENT_FAILURE),
        }
    }
}

/// Validated event delivery passed to a registered handler.
#[derive(Clone)]
pub struct DeliveryEnvelope {
    pub company_id: Uuid,
    pub delivery_id: Uuid,
    pub event_id: Uuid,
    pub kind: String,
    pub subject: Uuid,
    pub subscriber: String,
    pub plugin: String,
    pub attempts: i16,
    pub payload: EventPayload,
    pub lease: ConsumerLease,
}

impl fmt::Debug for DeliveryEnvelope {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("DeliveryEnvelope")
            .field("company_id", &self.company_id)
            .field("delivery_id", &self.delivery_id)
            .field("event_id", &self.event_id)
            .field("kind", &self.kind)
            .field("subscriber", &self.subscriber)
            .field("plugin", &self.plugin)
            .field("attempts", &self.attempts)
            .finish()
    }
}

/// Async handler callback registered for one `(subscriber, event_kind)` pair.
pub type HandlerFn = Arc<
    dyn Fn(
            &PgPool,
            DeliveryEnvelope,
        ) -> Pin<Box<dyn Future<Output = Result<(), HandlerError>> + Send>>
        + Send
        + Sync,
>;

#[derive(Clone)]
struct RegisteredHandler {
    plugin: String,
    handler: HandlerFn,
}

/// Closed registry of event consumer handlers validated against plugin manifests.
#[derive(Default, Clone)]
pub struct HandlerRegistry {
    handlers: BTreeMap<(String, String), RegisteredHandler>,
}

impl HandlerRegistry {
    pub fn new() -> Self {
        Self::default()
    }

    /// Register a handler for a plugin subscriber declared in `plugin.toml`, enforcing
    /// feedback suppression (cannot subscribe to an event kind the plugin publishes).
    pub fn register(
        &mut self,
        subscriber: &str,
        plugin: &str,
        kind: &str,
        handler: HandlerFn,
    ) -> Result<(), ActionError> {
        if plugin == "core" || subscriber != plugin {
            return Err(ActionError::Invalid);
        }
        let registry = plugin::registry().map_err(|_| ActionError::Storage)?;
        let manifest = registry.get(plugin).ok_or(ActionError::Invalid)?;
        if !manifest.events.listens.iter().any(|k| k == kind)
            || manifest.events.publishes.iter().any(|k| k == kind)
        {
            return Err(ActionError::Invalid);
        }
        let key = (subscriber.to_owned(), kind.to_owned());
        if self.handlers.contains_key(&key) {
            return Err(ActionError::Conflict);
        }
        self.handlers.insert(
            key,
            RegisteredHandler {
                plugin: plugin.to_owned(),
                handler,
            },
        );
        Ok(())
    }

    #[cfg(test)]
    pub(crate) fn register_for_test(
        &mut self,
        subscriber: &str,
        plugin: &str,
        kind: &str,
        handler: HandlerFn,
    ) -> Result<(), ActionError> {
        if subscriber.is_empty() || plugin.is_empty() || kind.is_empty() {
            return Err(ActionError::Invalid);
        }
        if plugin != "core" {
            return self.register(subscriber, plugin, kind, handler);
        }
        let key = (subscriber.to_owned(), kind.to_owned());
        if self.handlers.contains_key(&key) {
            return Err(ActionError::Conflict);
        }
        self.handlers.insert(
            key,
            RegisteredHandler {
                plugin: plugin.to_owned(),
                handler,
            },
        );
        Ok(())
    }

    pub fn is_empty(&self) -> bool {
        self.handlers.is_empty()
    }

    pub fn subscriber_ids(&self) -> Vec<String> {
        self.handlers
            .keys()
            .map(|(sub, _)| sub.clone())
            .collect::<BTreeSet<_>>()
            .into_iter()
            .collect()
    }

    fn get(&self, subscriber: &str, kind: &str) -> Option<&RegisteredHandler> {
        self.handlers.get(&(subscriber.to_owned(), kind.to_owned()))
    }
}

/// Configuration for one worker poll pass.
#[derive(Debug, Clone, Copy)]
pub struct WorkerConfig {
    pub batch_limit: usize,
    pub lease_ttl_ms: i64,
    pub retry_backoff_ms: Option<i64>,
}

impl Default for WorkerConfig {
    fn default() -> Self {
        Self {
            batch_limit: DEFAULT_CLAIM_LIMIT,
            lease_ttl_ms: DEFAULT_LEASE_TTL_MS,
            retry_backoff_ms: None,
        }
    }
}

/// Result of dispatching one claimed delivery.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DispatchOutcome {
    Acked,
    Retried,
    Quarantined,
    Released,
    LeaseLost,
    Refused,
}

/// Summary of one company consumer step.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct StepSummary {
    pub events_fanned_out: usize,
    pub deliveries_created: usize,
    pub claimed: usize,
    pub acked: usize,
    pub retried: usize,
    pub quarantined: usize,
    pub released: usize,
    pub lease_lost: usize,
    pub refused: usize,
}

fn verify_manifest_subscription(delivery: &ClaimedDelivery) -> Result<(), ActionError> {
    if delivery.plugin == "core" {
        #[cfg(not(test))]
        return Err(ActionError::Denied);
        #[cfg(test)]
        return Ok(());
    }
    let registry = plugin::registry().map_err(|_| ActionError::Storage)?;
    let manifest = registry.get(&delivery.plugin).ok_or(ActionError::Denied)?;
    if delivery.subscriber != manifest.id
        || !manifest.events.listens.iter().any(|k| k == &delivery.kind)
        || manifest
            .events
            .publishes
            .iter()
            .any(|k| k == &delivery.kind)
    {
        return Err(ActionError::Denied);
    }
    Ok(())
}

async fn quarantine_delivery(
    pool: &PgPool,
    delivery: &ClaimedDelivery,
    error_code: &str,
    sink: &mut (dyn FnMut(&'static str) + Send),
    conflict_code: &'static str,
    fail_code: &'static str,
) -> Result<DispatchOutcome, ActionError> {
    match deliveries::quarantine(
        pool,
        QuarantineInput {
            company_id: delivery.company_id,
            delivery_id: delivery.id,
            lease_token: delivery.lease_token,
            error_code: error_code.to_owned(),
        },
    )
    .await
    {
        Ok(_) => Ok(DispatchOutcome::Quarantined),
        Err(ActionError::Conflict) => {
            sink(conflict_code);
            Ok(DispatchOutcome::LeaseLost)
        }
        Err(err) => {
            sink(fail_code);
            Err(err)
        }
    }
}

async fn defer_disabled_delivery(
    pool: &PgPool,
    delivery: &ClaimedDelivery,
    sink: &mut (dyn FnMut(&'static str) + Send),
) -> Result<DispatchOutcome, ActionError> {
    match deliveries::defer_disabled(
        pool,
        DeferDisabledInput {
            company_id: delivery.company_id,
            delivery_id: delivery.id,
            lease_token: delivery.lease_token,
        },
    )
    .await
    {
        Ok(_) => Ok(DispatchOutcome::Released),
        Err(ActionError::Conflict) => {
            sink("event.defer_conflict");
            Ok(DispatchOutcome::LeaseLost)
        }
        Err(err) => {
            sink("event.defer_failed");
            Err(err)
        }
    }
}

/// Dispatch one already-leased delivery through the closed handler registry after
/// checking company, manifest subscription, plugin switch, and payload validity.
pub async fn dispatch_delivery(
    pool: &PgPool,
    registry: &HandlerRegistry,
    expected_company_id: Uuid,
    delivery: ClaimedDelivery,
    retry_backoff_ms: Option<i64>,
    sink: &mut (dyn FnMut(&'static str) + Send),
) -> Result<DispatchOutcome, ActionError> {
    if delivery.company_id != expected_company_id {
        sink("event.company_mismatch");
        return Ok(DispatchOutcome::Refused);
    }

    let Some(registered) = registry.get(&delivery.subscriber, &delivery.kind) else {
        sink("event.unregistered_handler");
        return quarantine_delivery(
            pool,
            &delivery,
            deliveries::ERROR_UNREGISTERED_HANDLER,
            sink,
            "event.quarantine_conflict",
            "event.quarantine_failed",
        )
        .await;
    };

    if registered.plugin != delivery.plugin || verify_manifest_subscription(&delivery).is_err() {
        sink("event.unregistered_handler");
        return quarantine_delivery(
            pool,
            &delivery,
            deliveries::ERROR_UNREGISTERED_HANDLER,
            sink,
            "event.quarantine_conflict",
            "event.quarantine_failed",
        )
        .await;
    }

    if delivery.plugin != "core" && !deliveries::is_plugin_enabled(pool, &delivery.plugin).await? {
        sink("event.plugin_disabled");
        return defer_disabled_delivery(pool, &delivery, sink).await;
    }

    let lease = delivery.lease();
    let Some(raw_payload) = deliveries::read_leased_payload(pool, &lease).await? else {
        sink("event.lease_lost");
        return Ok(DispatchOutcome::LeaseLost);
    };

    let payload = match EventPayload::decode_for_company(
        &delivery.kind,
        delivery.subject,
        delivery.company_id,
        &raw_payload,
    ) {
        Ok(payload) => payload,
        Err(EventPayloadError::UnknownVersion(_)) => {
            sink("event.unknown_payload_version");
            return quarantine_delivery(
                pool,
                &delivery,
                deliveries::ERROR_UNKNOWN_PAYLOAD_VERSION,
                sink,
                "event.quarantine_conflict",
                "event.quarantine_failed",
            )
            .await;
        }
        Err(_) => {
            sink("event.invalid_payload");
            return quarantine_delivery(
                pool,
                &delivery,
                deliveries::ERROR_INVALID_PAYLOAD,
                sink,
                "event.quarantine_conflict",
                "event.quarantine_failed",
            )
            .await;
        }
    };

    let envelope = DeliveryEnvelope {
        company_id: delivery.company_id,
        delivery_id: delivery.id,
        event_id: delivery.event_id,
        kind: delivery.kind.clone(),
        subject: delivery.subject,
        subscriber: delivery.subscriber.clone(),
        plugin: delivery.plugin.clone(),
        attempts: delivery.attempts,
        payload,
        lease,
    };

    match (registered.handler)(pool, envelope).await {
        Ok(()) => match deliveries::ack(
            pool,
            AckInput {
                company_id: delivery.company_id,
                delivery_id: delivery.id,
                lease_token: delivery.lease_token,
            },
        )
        .await
        {
            Ok(_) => Ok(DispatchOutcome::Acked),
            Err(ActionError::NotFound) => {
                sink("event.missing_receipt");
                match deliveries::retry(
                    pool,
                    RetryInput {
                        company_id: delivery.company_id,
                        delivery_id: delivery.id,
                        lease_token: delivery.lease_token,
                        error_code: deliveries::ERROR_MISSING_RECEIPT.to_owned(),
                        backoff_ms: retry_backoff_ms,
                    },
                )
                .await
                {
                    Ok(out) if out.quarantined => {
                        sink("event.quarantined");
                        Ok(DispatchOutcome::Quarantined)
                    }
                    Ok(_) => Ok(DispatchOutcome::Retried),
                    Err(ActionError::Conflict) => {
                        sink("event.retry_conflict");
                        Ok(DispatchOutcome::LeaseLost)
                    }
                    Err(err) => {
                        sink("event.retry_failed");
                        Err(err)
                    }
                }
            }
            Err(ActionError::Denied) => {
                sink("event.missing_receipt");
                quarantine_delivery(
                    pool,
                    &delivery,
                    deliveries::ERROR_MISSING_RECEIPT,
                    sink,
                    "event.quarantine_conflict",
                    "event.quarantine_failed",
                )
                .await
            }
            Err(ActionError::Conflict) => {
                sink("event.ack_conflict");
                Ok(DispatchOutcome::LeaseLost)
            }
            Err(err) => {
                sink("event.ack_failed");
                Err(err)
            }
        },
        Err(HandlerError::PluginDisabled) => {
            sink("event.plugin_disabled");
            defer_disabled_delivery(pool, &delivery, sink).await
        }
        Err(HandlerError::Poison(code)) => {
            let safe_code = if deliveries::is_valid_error_code(code) {
                code
            } else {
                deliveries::ERROR_POISON_EVENT
            };
            sink("event.poison");
            quarantine_delivery(
                pool,
                &delivery,
                safe_code,
                sink,
                "event.quarantine_conflict",
                "event.quarantine_failed",
            )
            .await
        }
        Err(HandlerError::Transient(code)) => {
            let safe_code = if deliveries::is_valid_error_code(code) {
                code
            } else {
                deliveries::ERROR_TRANSIENT_FAILURE
            };
            sink("event.retry");
            match deliveries::retry(
                pool,
                RetryInput {
                    company_id: delivery.company_id,
                    delivery_id: delivery.id,
                    lease_token: delivery.lease_token,
                    error_code: safe_code.to_owned(),
                    backoff_ms: retry_backoff_ms,
                },
            )
            .await
            {
                Ok(out) if out.quarantined => {
                    sink("event.quarantined");
                    Ok(DispatchOutcome::Quarantined)
                }
                Ok(_) => Ok(DispatchOutcome::Retried),
                Err(ActionError::Conflict) => {
                    sink("event.retry_conflict");
                    Ok(DispatchOutcome::LeaseLost)
                }
                Err(err) => {
                    sink("event.retry_failed");
                    Err(err)
                }
            }
        }
    }
}

async fn step_company_with_filter(
    pool: &PgPool,
    registry: &HandlerRegistry,
    company_id: Uuid,
    subscribers: Option<Vec<String>>,
    config: &WorkerConfig,
    sink: &mut (dyn FnMut(&'static str) + Send),
) -> Result<StepSummary, ActionError> {
    let fanned = deliveries::fan_out(
        pool,
        FanOutInput {
            company_id,
            limit: None,
        },
    )
    .await?;
    let mut summary = StepSummary {
        events_fanned_out: fanned.events_fanned_out,
        deliveries_created: fanned.deliveries_created,
        ..StepSummary::default()
    };

    if matches!(&subscribers, Some(list) if list.is_empty()) {
        return Ok(summary);
    }

    let claimed = deliveries::claim(
        pool,
        ClaimInput {
            company_id,
            subscribers,
            limit: Some(config.batch_limit),
            lease_ttl_ms: Some(config.lease_ttl_ms),
        },
    )
    .await?;

    summary.claimed = claimed.len();
    for delivery in claimed {
        match dispatch_delivery(
            pool,
            registry,
            company_id,
            delivery,
            config.retry_backoff_ms,
            sink,
        )
        .await?
        {
            DispatchOutcome::Acked => summary.acked += 1,
            DispatchOutcome::Retried => summary.retried += 1,
            DispatchOutcome::Quarantined => summary.quarantined += 1,
            DispatchOutcome::Released => summary.released += 1,
            DispatchOutcome::LeaseLost => summary.lease_lost += 1,
            DispatchOutcome::Refused => summary.refused += 1,
        }
    }
    Ok(summary)
}

/// Fan out pending events and consume one bounded batch for `company_id` using
/// only subscribers registered in `registry`.
pub async fn step_company(
    pool: &PgPool,
    registry: &HandlerRegistry,
    company_id: Uuid,
    config: &WorkerConfig,
    sink: &mut (dyn FnMut(&'static str) + Send),
) -> Result<StepSummary, ActionError> {
    let subs = registry.subscriber_ids();
    step_company_with_filter(pool, registry, company_id, Some(subs), config, sink).await
}

/// Run one fan-out and claim/dispatch pass across every visible company.
pub async fn poll_once(
    pool: &PgPool,
    registry: &HandlerRegistry,
    config: &WorkerConfig,
    sink: &mut (dyn FnMut(&'static str) + Send),
) -> Result<StepSummary, ActionError> {
    let mut total = StepSummary::default();
    for company_id in deliveries::list_companies(pool).await? {
        let step = step_company(pool, registry, company_id, config, sink).await?;
        total.events_fanned_out += step.events_fanned_out;
        total.deliveries_created += step.deliveries_created;
        total.claimed += step.claimed;
        total.acked += step.acked;
        total.retried += step.retried;
        total.quarantined += step.quarantined;
        total.released += step.released;
        total.lease_lost += step.lease_lost;
        total.refused += step.refused;
    }
    Ok(total)
}

/// Default closed handler registry (empty until plugin consumers register handlers).
pub fn default_registry() -> io::Result<HandlerRegistry> {
    backbone_core::plugin::registry().map_err(io::Error::other)?;
    Ok(HandlerRegistry::new())
}

/// Start the background event fan-out and delivery consumer loop with an explicit
/// handler registry and worker configuration.
pub fn start_with(
    pool: PgPool,
    registry: HandlerRegistry,
    config: WorkerConfig,
) -> io::Result<tokio::task::JoinHandle<()>> {
    backbone_core::plugin::registry().map_err(io::Error::other)?;
    Ok(tokio::spawn(async move {
        let mut sink = |code: &'static str| eprintln!("{code}");
        loop {
            match poll_once(&pool, &registry, &config, &mut sink).await {
                Ok(summary) if summary.claimed >= config.batch_limit => continue,
                Ok(_) => {}
                Err(_) => eprintln!("event.poll_failed"),
            }
            tokio::time::sleep(Duration::from_secs(2)).await;
        }
    }))
}

/// Start the background event fan-out and delivery consumer loop using the default registry.
pub fn start(pool: PgPool) -> io::Result<()> {
    start_with(pool, default_registry()?, WorkerConfig::default()).map(|_| ())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_refusal_with_a_reason_is_permanent_like_an_invalid_payload() {
        assert_eq!(
            HandlerError::from(ActionError::Refused("any-key")),
            HandlerError::Poison(deliveries::ERROR_INVALID_PAYLOAD)
        );
        assert_eq!(
            HandlerError::from(ActionError::Storage),
            HandlerError::Transient(deliveries::ERROR_TRANSIENT_FAILURE)
        );
    }
    use backbone_core::actions::{
        Ctx,
        deliveries::{ReceiptRecordInput, ReplayInput},
    };
    use serde_json::json;
    use std::sync::atomic::{AtomicUsize, Ordering};

    const ACTOR: Uuid = Uuid::from_u128(1);
    const COMPANY: Uuid = Uuid::from_u128(2);

    async fn seed_company(pool: &PgPool) {
        sqlx::raw_sql(
            r#"
            INSERT INTO company (id,created_by,name,timezone,currency,week_start,country)
            VALUES ('00000000-0000-0000-0000-000000000002',
                    '00000000-0000-7000-8000-000000000001','Worker Event Co','UTC','GBP',1,'GB');
            INSERT INTO person (id,company_id,created_by,name,email,status)
            VALUES ('00000000-0000-0000-0000-000000000001',
                    '00000000-0000-0000-0000-000000000002',
                    '00000000-0000-7000-8000-000000000001',
                    'Worker Admin','worker-admin@example.invalid','active');
            INSERT INTO role (id,created_by,name,superadmin)
            VALUES ('00000000-0000-0000-0000-000000000010',
                    '00000000-0000-0000-0000-000000000001','Owner',true);
            INSERT INTO person_role (id,created_by,person_id,role_id)
            VALUES (gen_random_uuid(),'00000000-0000-0000-0000-000000000001',
                    '00000000-0000-0000-0000-000000000001',
                    '00000000-0000-0000-0000-000000000010');
            INSERT INTO session (id,created_by,person_id,token_hash,expires_at)
            VALUES (gen_random_uuid(),'00000000-0000-0000-0000-000000000001',
                    '00000000-0000-0000-0000-000000000001',decode(repeat('01',32),'hex'),
                    now()+interval '1 hour');
            "#,
        )
        .execute(pool)
        .await
        .unwrap();
    }

    async fn as_app(pool: &PgPool) -> PgPool {
        let script = include_str!("../../../deploy/init-app.sh");
        let body = script
            .split("<<'SQL'\n")
            .nth(1)
            .and_then(|rest| rest.split("\nSQL\n").next())
            .unwrap();
        let grants: String = body
            .lines()
            .filter(|l| {
                !l.contains("\\getenv") && !l.contains("\\gexec") && !l.contains("ALTER ROLE app")
            })
            .collect::<Vec<_>>()
            .join("\n");
        sqlx::raw_sql(
            "DO $$ BEGIN CREATE ROLE app LOGIN; EXCEPTION WHEN duplicate_object OR unique_violation THEN NULL; END $$",
        )
        .execute(pool)
        .await
        .unwrap();
        sqlx::raw_sql(sqlx::AssertSqlSafe(grants))
            .execute(pool)
            .await
            .unwrap();
        sqlx::postgres::PgPoolOptions::new()
            .max_connections(4)
            .after_connect(|conn, _| {
                Box::pin(async move {
                    sqlx::query("SET ROLE app").execute(conn).await?;
                    Ok(())
                })
            })
            .connect_with((*pool.connect_options()).clone())
            .await
            .unwrap()
    }

    async fn insert_event(
        pool: &PgPool,
        kind: &str,
        subject: Uuid,
        payload: serde_json::Value,
    ) -> Uuid {
        let id = Uuid::now_v7();
        sqlx::query(
            "INSERT INTO event (id, created_by, kind, subject, payload) VALUES ($1,$2,$3,$4,$5)",
        )
        .bind(id)
        .bind(ACTOR)
        .bind(kind)
        .bind(subject)
        .bind(payload)
        .execute(pool)
        .await
        .unwrap();
        id
    }

    #[test]
    fn registry_restricts_to_declared_listens_and_suppresses_feedback() {
        let noop: HandlerFn = Arc::new(|_, _| Box::pin(async { Ok(()) }));
        let mut reg = HandlerRegistry::new();

        // Rejects core, unregistered plugins, undeclared kinds, and published kinds (feedback).
        assert_eq!(
            reg.register("core", "core", "whatsapp.message_received", noop.clone()),
            Err(ActionError::Invalid)
        );
        assert_eq!(
            reg.register(
                "unknown",
                "unknown",
                "whatsapp.message_received",
                noop.clone()
            ),
            Err(ActionError::Invalid)
        );
        assert_eq!(
            reg.register(
                "leads_alias",
                "leads",
                "whatsapp.message_received",
                noop.clone()
            ),
            Err(ActionError::Invalid)
        );
        assert_eq!(
            reg.register("leads", "leads", "lead.created", noop.clone()),
            Err(ActionError::Invalid)
        );
        assert_eq!(
            reg.register("projects", "projects", "task.updated", noop.clone()),
            Err(ActionError::Invalid)
        );
        assert_eq!(
            reg.register("my_work", "my_work", "task.completed", noop.clone()),
            Err(ActionError::Invalid)
        );

        // Accepts declared listener in `leads/plugin.toml`.
        reg.register("leads", "leads", "whatsapp.message_received", noop.clone())
            .unwrap();
        assert_eq!(reg.subscriber_ids(), vec!["leads".to_owned()]);

        // Rejects duplicate registration.
        assert_eq!(
            reg.register("leads", "leads", "whatsapp.message_received", noop),
            Err(ActionError::Conflict)
        );
    }

    #[sqlx::test(migrations = "../../migrations/core")]
    async fn disabled_plugins_stay_pending_and_enabled_delivery_records_receipt_and_acks(
        pool: PgPool,
    ) {
        seed_company(&pool).await;
        sqlx::raw_sql(
            "INSERT INTO plugin_state (id,created_by,plugin,enabled)
             VALUES (gen_random_uuid(),'00000000-0000-0000-0000-000000000001','leads',false)",
        )
        .execute(&pool)
        .await
        .unwrap();

        let subject = Uuid::now_v7();
        let ev = insert_event(&pool, "whatsapp.message_received", subject, json!({})).await;
        let app = as_app(&pool).await;

        let invocations = Arc::new(AtomicUsize::new(0));
        let inv_clone = invocations.clone();
        let mut reg = HandlerRegistry::new();
        reg.register(
            "leads",
            "leads",
            "whatsapp.message_received",
            Arc::new(move |pool, env| {
                let inv = inv_clone.clone();
                let pool = pool.clone();
                Box::pin(async move {
                    inv.fetch_add(1, Ordering::SeqCst);
                    deliveries::record_receipt(
                        &pool,
                        &env.lease,
                        ReceiptRecordInput {
                            action: "leads.ingest_whatsapp".into(),
                            subject: env.subject,
                            result: json!({"ok": true}),
                        },
                    )
                    .await
                    .map(|_| ())
                    .map_err(HandlerError::from)
                })
            }),
        )
        .unwrap();

        let config = WorkerConfig {
            batch_limit: 10,
            lease_ttl_ms: 60_000,
            retry_backoff_ms: Some(0),
        };
        let mut logs = Vec::new();
        let mut sink = |code: &'static str| logs.push(code);

        // 1. Disabled plugin: fan-out creates delivery, claim leaves it pending, handler never runs.
        let s1 = poll_once(&app, &reg, &config, &mut sink).await.unwrap();
        assert_eq!(s1.events_fanned_out, 1);
        assert_eq!(s1.deliveries_created, 1);
        assert_eq!(s1.claimed, 0);
        assert_eq!(invocations.load(Ordering::SeqCst), 0);

        let state_1: (String, i16) =
            sqlx::query_as("SELECT status, attempts FROM event_delivery WHERE event_id=$1")
                .bind(ev)
                .fetch_one(&pool)
                .await
                .unwrap();
        assert_eq!(state_1, ("pending".into(), 0));

        // 2. If disabled mid-flight after claim, dispatch_delivery releases without quarantining.
        sqlx::raw_sql("UPDATE plugin_state SET enabled=true WHERE plugin='leads'")
            .execute(&pool)
            .await
            .unwrap();
        let claimed = deliveries::claim(
            &app,
            ClaimInput {
                company_id: COMPANY,
                subscribers: Some(vec!["leads".into()]),
                limit: Some(1),
                lease_ttl_ms: Some(60_000),
            },
        )
        .await
        .unwrap();
        assert_eq!(claimed.len(), 1);

        sqlx::raw_sql("UPDATE plugin_state SET enabled=false WHERE plugin='leads'")
            .execute(&pool)
            .await
            .unwrap();
        let mid = dispatch_delivery(
            &app,
            &reg,
            COMPANY,
            claimed.into_iter().next().unwrap(),
            Some(0),
            &mut sink,
        )
        .await
        .unwrap();
        assert_eq!(mid, DispatchOutcome::Released);
        assert_eq!(invocations.load(Ordering::SeqCst), 0);

        let state_2: (String, i16, Option<Uuid>) = sqlx::query_as(
            "SELECT status, attempts, lease_token FROM event_delivery WHERE event_id=$1",
        )
        .bind(ev)
        .fetch_one(&pool)
        .await
        .unwrap();
        assert_eq!(state_2, ("pending".into(), 0, None));

        // 3. Re-enabled: poll_once dispatches, records receipt atomically, and acks to delivered.
        sqlx::raw_sql("UPDATE plugin_state SET enabled=true WHERE plugin='leads'")
            .execute(&pool)
            .await
            .unwrap();
        let s3 = poll_once(&app, &reg, &config, &mut sink).await.unwrap();
        assert_eq!(s3.claimed, 1);
        assert_eq!(s3.acked, 1);
        assert_eq!(invocations.load(Ordering::SeqCst), 1);

        let state_3: (String, i16, bool) = sqlx::query_as(
            "SELECT status, attempts, delivered_at IS NOT NULL FROM event_delivery WHERE event_id=$1",
        )
        .bind(ev)
        .fetch_one(&pool)
        .await
        .unwrap();
        assert_eq!(state_3, ("delivered".into(), 1, true));

        let receipt_count: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM event_receipt WHERE event_id=$1 AND subscriber='leads'",
        )
        .bind(ev)
        .fetch_one(&pool)
        .await
        .unwrap();
        assert_eq!(receipt_count, 1);
    }

    #[sqlx::test(migrations = "../../migrations/core")]
    async fn crash_after_effect_duplicate_receipt_and_two_consumers(pool: PgPool) {
        seed_company(&pool).await;
        sqlx::raw_sql(
            "INSERT INTO plugin_state (id,created_by,plugin,enabled)
             VALUES (gen_random_uuid(),'00000000-0000-0000-0000-000000000001','leads',true)",
        )
        .execute(&pool)
        .await
        .unwrap();

        let subject = Uuid::now_v7();
        let ev = insert_event(&pool, "whatsapp.message_received", subject, json!({})).await;
        let app = as_app(&pool).await;

        // Seed two independent deliveries for the same event: `leads` and `core_obs`.
        sqlx::query(
            "INSERT INTO event_delivery (id, created_by, company_id, event_id, subscriber, plugin)
             VALUES ($1,$2,$3,$4,'leads','leads'), ($5,$2,$3,$4,'core_obs','core')",
        )
        .bind(Uuid::now_v7())
        .bind(ACTOR)
        .bind(COMPANY)
        .bind(ev)
        .bind(Uuid::now_v7())
        .execute(&pool)
        .await
        .unwrap();

        // Simulate crash on `leads` AFTER recording receipt: claim with a long lease, record
        // receipt directly via `run_consumer`, then expire the lease before `ack`.
        let leads_claim = deliveries::claim(
            &app,
            ClaimInput {
                company_id: COMPANY,
                subscribers: Some(vec!["leads".into()]),
                limit: Some(1),
                lease_ttl_ms: Some(60_000),
            },
        )
        .await
        .unwrap();
        let first_receipt = deliveries::record_receipt(
            &app,
            &leads_claim[0].lease(),
            ReceiptRecordInput {
                action: "leads.ingest_whatsapp".into(),
                subject,
                result: json!({"lead_id": subject}),
            },
        )
        .await
        .unwrap();
        assert!(!first_receipt.duplicate);
        sqlx::query(
            "UPDATE event_delivery
             SET lease_expires_at = clock_timestamp() - interval '1 second'
             WHERE id = $1",
        )
        .bind(leads_claim[0].id)
        .execute(&pool)
        .await
        .unwrap();

        let duplicate_seen = Arc::new(AtomicUsize::new(0));
        let dup_clone = duplicate_seen.clone();
        let obs_calls = Arc::new(AtomicUsize::new(0));
        let obs_clone = obs_calls.clone();

        let mut reg = HandlerRegistry::new();
        reg.register(
            "leads",
            "leads",
            "whatsapp.message_received",
            Arc::new(move |pool, env| {
                let dup = dup_clone.clone();
                let pool = pool.clone();
                Box::pin(async move {
                    let outcome = deliveries::record_receipt(
                        &pool,
                        &env.lease,
                        ReceiptRecordInput {
                            action: "leads.ingest_whatsapp".into(),
                            subject: env.subject,
                            result: json!({"lead_id": Uuid::now_v7()}),
                        },
                    )
                    .await
                    .map_err(HandlerError::from)?;
                    if outcome.duplicate {
                        dup.fetch_add(1, Ordering::SeqCst);
                        assert_eq!(outcome.result, json!({"lead_id": env.subject}));
                    }
                    Ok(())
                })
            }),
        )
        .unwrap();
        reg.register_for_test(
            "core_obs",
            "core",
            "whatsapp.message_received",
            Arc::new(move |pool, env| {
                let calls = obs_clone.clone();
                let pool = pool.clone();
                Box::pin(async move {
                    if calls.fetch_add(1, Ordering::SeqCst) == 0 {
                        Err(HandlerError::Transient("delivery.obs_temp"))
                    } else {
                        sqlx::query(
                            "INSERT INTO event_receipt (id, created_by, company_id, event_id, subscriber, delivery_id, action, subject, result)
                             VALUES ($1,$2,$3,$4,$5,$6,'core.observe',$7,'{}')
                             ON CONFLICT (event_id, subscriber) DO NOTHING",
                        )
                        .bind(Uuid::now_v7())
                        .bind(ACTOR)
                        .bind(env.company_id)
                        .bind(env.event_id)
                        .bind(env.subscriber)
                        .bind(env.delivery_id)
                        .bind(env.subject)
                        .execute(&pool)
                        .await
                        .map(|_| ())
                        .map_err(|_| HandlerError::Transient("delivery.obs_db"))
                    }
                })
            }),
        )
        .unwrap();

        let mut logs = Vec::new();
        let mut sink = |code: &'static str| logs.push(code);
        let config = WorkerConfig {
            batch_limit: 10,
            lease_ttl_ms: 60_000,
            retry_backoff_ms: Some(0),
        };

        // Pass 1: `leads` sees duplicate receipt and acks; `core_obs` fails transiently and retries.
        let s1 = step_company_with_filter(&app, &reg, COMPANY, None, &config, &mut sink)
            .await
            .unwrap();
        assert_eq!(s1.claimed, 2);
        assert_eq!(s1.acked, 1);
        assert_eq!(s1.retried, 1);
        assert_eq!(duplicate_seen.load(Ordering::SeqCst), 1);

        // Pass 2: `core_obs` succeeds on retry and acks independently.
        let s2 = step_company_with_filter(&app, &reg, COMPANY, None, &config, &mut sink)
            .await
            .unwrap();
        assert_eq!(s2.claimed, 1);
        assert_eq!(s2.acked, 1);

        let statuses: Vec<(String, String, i16)> = sqlx::query_as(
            "SELECT subscriber, status, attempts FROM event_delivery ORDER BY subscriber",
        )
        .fetch_all(&pool)
        .await
        .unwrap();
        assert_eq!(
            statuses,
            vec![
                ("core_obs".into(), "delivered".into(), 2),
                ("leads".into(), "delivered".into(), 2),
            ]
        );
    }

    #[sqlx::test(migrations = "../../migrations/core")]
    async fn poison_events_unregistered_handlers_and_replay_without_logging_payloads(pool: PgPool) {
        seed_company(&pool).await;
        sqlx::raw_sql(
            "INSERT INTO plugin_state (id,created_by,plugin,enabled)
             VALUES (gen_random_uuid(),'00000000-0000-0000-0000-000000000001','leads',true)",
        )
        .execute(&pool)
        .await
        .unwrap();

        let secret_sentinel = "SECRET_PAYLOAD_TEXT_DO_NOT_LOG";
        let ev_unknown_ver = insert_event(
            &pool,
            "task.updated",
            Uuid::now_v7(),
            json!({"version": 2, "company_id": COMPANY, "revision": 1, "secret": secret_sentinel}),
        )
        .await;
        let ev_bad_shape = insert_event(
            &pool,
            "task.updated",
            Uuid::now_v7(),
            json!({"title": secret_sentinel, "extra": true}),
        )
        .await;
        let ev_unregistered = insert_event(
            &pool,
            "whatsapp.message_received",
            Uuid::now_v7(),
            json!({}),
        )
        .await;

        let app = as_app(&pool).await;
        // Seed deliveries directly for the poison/unregistered cases.
        let d_unknown = Uuid::now_v7();
        let d_bad = Uuid::now_v7();
        let d_unreg = Uuid::now_v7();
        sqlx::query(
            "INSERT INTO event_delivery (id, created_by, company_id, event_id, subscriber, plugin)
             VALUES
               ($1,$2,$3,$4,'core_proj','core'),
               ($5,$2,$3,$6,'core_proj','core'),
               ($7,$2,$3,$8,'leads','leads')",
        )
        .bind(d_unknown)
        .bind(ACTOR)
        .bind(COMPANY)
        .bind(ev_unknown_ver)
        .bind(d_bad)
        .bind(ev_bad_shape)
        .bind(d_unreg)
        .bind(ev_unregistered)
        .execute(&pool)
        .await
        .unwrap();

        let handler_calls = Arc::new(AtomicUsize::new(0));
        let calls_clone = handler_calls.clone();
        let mut reg = HandlerRegistry::new();
        reg.register_for_test(
            "core_proj",
            "core",
            "task.updated",
            Arc::new(move |_, _| {
                let c = calls_clone.clone();
                Box::pin(async move {
                    c.fetch_add(1, Ordering::SeqCst);
                    Ok(())
                })
            }),
        )
        .unwrap();
        // Intentionally do NOT register `leads` handler to test unregistered-handler refusal.

        let mut logs = Vec::new();
        let config = WorkerConfig {
            batch_limit: 10,
            lease_ttl_ms: 60_000,
            retry_backoff_ms: Some(0),
        };

        let summary = {
            let mut sink = |code: &'static str| logs.push(code);
            step_company_with_filter(&app, &reg, COMPANY, None, &config, &mut sink)
                .await
                .unwrap()
        };
        assert_eq!(summary.claimed, 3);
        assert_eq!(summary.quarantined, 3);
        // None of the three poison/unregistered deliveries invoked the handler!
        assert_eq!(handler_calls.load(Ordering::SeqCst), 0);

        let rows: Vec<(Uuid, String, Option<String>)> =
            // My Work now also subscribes to task events; its fan-out rows are not under test.
            sqlx::query_as(
                "SELECT id, status, error_code FROM event_delivery
                 WHERE subscriber <> 'my_work' ORDER BY id",
            )
            .fetch_all(&pool)
                .await
                .unwrap();
        // The same events also fan out to My Work, which listens to task events: those rows
        // exist and stay pending because this registry has no handler for them.
        let my_work: Vec<String> =
            sqlx::query_scalar("SELECT status FROM event_delivery WHERE subscriber = 'my_work'")
                .fetch_all(&pool)
                .await
                .unwrap();
        assert!(!my_work.is_empty() && my_work.iter().all(|s| s == "pending"));
        for (id, status, err_code) in &rows {
            assert_eq!(status, "quarantined");
            if *id == d_unknown {
                assert_eq!(
                    err_code.as_deref(),
                    Some(deliveries::ERROR_UNKNOWN_PAYLOAD_VERSION)
                );
            } else if *id == d_bad {
                assert_eq!(err_code.as_deref(), Some(deliveries::ERROR_INVALID_PAYLOAD));
            } else if *id == d_unreg {
                assert_eq!(
                    err_code.as_deref(),
                    Some(deliveries::ERROR_UNREGISTERED_HANDLER)
                );
            }
        }

        // Neither logs nor error_code nor audit_entry contain payload text or secrets.
        let audit_data: Vec<(Option<String>, Option<String>)> =
            sqlx::query_as("SELECT before::text, after::text FROM audit_entry")
                .fetch_all(&pool)
                .await
                .unwrap();
        let all_diagnostics = format!("{logs:?}{rows:?}{audit_data:?}");
        assert!(!all_diagnostics.contains(secret_sentinel));
        assert!(!all_diagnostics.contains("title"));

        // Authorised admin replays `d_unreg` once `leads` handler is registered.
        let admin_ctx = Ctx {
            pool: &app,
            session_hash: &[1; 32],
        };
        deliveries::replay(
            &admin_ctx,
            ReplayInput {
                delivery_id: d_unreg,
            },
        )
        .await
        .unwrap();
        let mut replay_reg = HandlerRegistry::new();
        replay_reg
            .register(
                "leads",
                "leads",
                "whatsapp.message_received",
                Arc::new(|pool, env| {
                    let pool = pool.clone();
                    Box::pin(async move {
                        deliveries::record_receipt(
                            &pool,
                            &env.lease,
                            ReceiptRecordInput {
                                action: "leads.ingest_whatsapp".into(),
                                subject: env.subject,
                                result: json!({"replayed": true}),
                            },
                        )
                        .await
                        .map(|_| ())
                        .map_err(HandlerError::from)
                    })
                }),
            )
            .unwrap();

        let after_replay = {
            let mut sink = |code: &'static str| logs.push(code);
            step_company(&app, &replay_reg, COMPANY, &config, &mut sink)
                .await
                .unwrap()
        };
        assert_eq!(after_replay.claimed, 1);
        assert_eq!(after_replay.acked, 1);

        let replayed_status: String =
            sqlx::query_scalar("SELECT status FROM event_delivery WHERE id=$1")
                .bind(d_unreg)
                .fetch_one(&pool)
                .await
                .unwrap();
        assert_eq!(replayed_status, "delivered");
    }

    #[sqlx::test(migrations = "../../migrations/core")]
    async fn concurrent_workers_exhaust_transient_retries_to_quarantine(pool: PgPool) {
        seed_company(&pool).await;
        sqlx::raw_sql(
            "INSERT INTO plugin_state (id,created_by,plugin,enabled)
             VALUES (gen_random_uuid(),'00000000-0000-0000-0000-000000000001','leads',true)",
        )
        .execute(&pool)
        .await
        .unwrap();

        for _ in 0..4 {
            insert_event(
                &pool,
                "whatsapp.message_received",
                Uuid::now_v7(),
                json!({}),
            )
            .await;
        }
        let app = as_app(&pool).await;
        let seen_ids = Arc::new(tokio::sync::Mutex::new(Vec::new()));
        let seen_clone = seen_ids.clone();

        let mut reg = HandlerRegistry::new();
        reg.register(
            "leads",
            "leads",
            "whatsapp.message_received",
            Arc::new(move |_, env| {
                let seen = seen_clone.clone();
                Box::pin(async move {
                    seen.lock().await.push(env.delivery_id);
                    Err(HandlerError::Transient("delivery.upstream_503"))
                })
            }),
        )
        .unwrap();

        let config = WorkerConfig {
            batch_limit: 2,
            lease_ttl_ms: 60_000,
            retry_backoff_ms: Some(0),
        };
        let mut logs_a = Vec::new();
        let mut logs_b = Vec::new();
        let mut sink_a = |code: &'static str| logs_a.push(code);
        let mut sink_b = |code: &'static str| logs_b.push(code);

        // Two concurrent workers claim 2 deliveries each without overlap.
        deliveries::fan_out(
            &app,
            FanOutInput {
                company_id: COMPANY,
                limit: None,
            },
        )
        .await
        .unwrap();
        let (res_a, res_b) = tokio::join!(
            step_company(&app, &reg, COMPANY, &config, &mut sink_a),
            step_company(&app, &reg, COMPANY, &config, &mut sink_b),
        );
        let res_a = res_a.unwrap();
        let res_b = res_b.unwrap();
        assert_eq!(res_a.claimed + res_b.claimed, 4);
        assert_eq!(res_a.retried + res_b.retried, 4);

        let unique: BTreeSet<Uuid> = seen_ids.lock().await.iter().copied().collect();
        assert_eq!(unique.len(), 4);

        // Exhaust attempts to MAX_DELIVERY_ATTEMPTS (8) -> quarantined automatically.
        for attempt in 2..=8 {
            let mut logs = Vec::new();
            let mut sink = |code: &'static str| logs.push(code);
            let full = WorkerConfig {
                batch_limit: 10,
                lease_ttl_ms: 60_000,
                retry_backoff_ms: Some(0),
            };
            let step = step_company(&app, &reg, COMPANY, &full, &mut sink)
                .await
                .unwrap();
            assert_eq!(step.claimed, 4);
            if attempt < 8 {
                assert_eq!(step.retried, 4);
            } else {
                assert_eq!(step.quarantined, 4);
            }
        }

        let final_rows: Vec<(String, i16, Option<String>)> =
            sqlx::query_as("SELECT status, attempts, error_code FROM event_delivery")
                .fetch_all(&pool)
                .await
                .unwrap();
        assert_eq!(
            final_rows,
            vec![
                (
                    "quarantined".into(),
                    8,
                    Some("delivery.upstream_503".into())
                );
                4
            ]
        );
    }

    #[sqlx::test(migrations = "../../migrations/core")]
    async fn handler_returning_ok_without_receipt_never_marks_delivery_delivered(pool: PgPool) {
        seed_company(&pool).await;
        sqlx::raw_sql(
            "INSERT INTO plugin_state (id,created_by,plugin,enabled)
             VALUES (gen_random_uuid(),'00000000-0000-0000-0000-000000000001','leads',true)",
        )
        .execute(&pool)
        .await
        .unwrap();

        let ev = insert_event(
            &pool,
            "whatsapp.message_received",
            Uuid::now_v7(),
            json!({}),
        )
        .await;
        let app = as_app(&pool).await;

        let mut reg = HandlerRegistry::new();
        reg.register(
            "leads",
            "leads",
            "whatsapp.message_received",
            Arc::new(|_, _| Box::pin(async { Ok(()) })),
        )
        .unwrap();

        let config = WorkerConfig {
            batch_limit: 5,
            lease_ttl_ms: 60_000,
            retry_backoff_ms: Some(0),
        };
        let mut logs = Vec::new();
        let mut sink = |code: &'static str| logs.push(code);
        let summary = step_company(&app, &reg, COMPANY, &config, &mut sink)
            .await
            .unwrap();

        assert_eq!(summary.claimed, 1);
        assert_eq!(summary.acked, 0);
        assert!(logs.contains(&"event.missing_receipt"));

        let row: (String, Option<Uuid>, Option<String>) = sqlx::query_as(
            "SELECT status, lease_token, error_code FROM event_delivery WHERE event_id=$1",
        )
        .bind(ev)
        .fetch_one(&pool)
        .await
        .unwrap();
        assert_ne!(row.0, "delivered");
        assert_eq!(row.1, None);
        assert_eq!(row.2.as_deref(), Some("delivery.missing_receipt"));
    }

    #[sqlx::test(migrations = "../../migrations/core")]
    async fn disable_and_reenable_on_final_attempt_keeps_pending_without_charging_attempt(
        pool: PgPool,
    ) {
        seed_company(&pool).await;
        sqlx::raw_sql(
            "INSERT INTO plugin_state (id,created_by,plugin,enabled)
             VALUES (gen_random_uuid(),'00000000-0000-0000-0000-000000000001','leads',true)",
        )
        .execute(&pool)
        .await
        .unwrap();

        let ev = insert_event(
            &pool,
            "whatsapp.message_received",
            Uuid::now_v7(),
            json!({}),
        )
        .await;
        let app = as_app(&pool).await;
        deliveries::fan_out(
            &app,
            FanOutInput {
                company_id: COMPANY,
                limit: None,
            },
        )
        .await
        .unwrap();

        // Advance delivery to attempts = 7 (so next claim is attempt 8 = MAX_DELIVERY_ATTEMPTS).
        sqlx::query("UPDATE event_delivery SET attempts=7 WHERE event_id=$1")
            .bind(ev)
            .execute(&pool)
            .await
            .unwrap();

        let claimed = deliveries::claim(
            &app,
            ClaimInput {
                company_id: COMPANY,
                subscribers: Some(vec!["leads".into()]),
                limit: Some(1),
                lease_ttl_ms: Some(60_000),
            },
        )
        .await
        .unwrap();
        assert_eq!(claimed.len(), 1);
        assert_eq!(claimed[0].attempts, 8);

        // Disable plugin mid-flight after claim on final attempt.
        sqlx::raw_sql("UPDATE plugin_state SET enabled=false WHERE plugin='leads'")
            .execute(&pool)
            .await
            .unwrap();

        let mut reg = HandlerRegistry::new();
        reg.register(
            "leads",
            "leads",
            "whatsapp.message_received",
            Arc::new(|pool, env| {
                let pool = pool.clone();
                Box::pin(async move {
                    deliveries::record_receipt(
                        &pool,
                        &env.lease,
                        ReceiptRecordInput {
                            action: "leads.ingest_whatsapp".into(),
                            subject: env.subject,
                            result: json!({"ok": true}),
                        },
                    )
                    .await
                    .map(|_| ())
                    .map_err(HandlerError::from)
                })
            }),
        )
        .unwrap();

        let mut logs = Vec::new();
        let mut sink = |code: &'static str| logs.push(code);
        let outcome = dispatch_delivery(
            &app,
            &reg,
            COMPANY,
            claimed.into_iter().next().unwrap(),
            Some(0),
            &mut sink,
        )
        .await
        .unwrap();
        assert_eq!(outcome, DispatchOutcome::Released);

        // Must stay pending with attempts refunded back to 7 (no attempt charged, not quarantined).
        let after_disable: (String, i16, Option<Uuid>, bool) = sqlx::query_as(
            "SELECT status, attempts, lease_token, quarantined_at IS NULL
             FROM event_delivery WHERE event_id=$1",
        )
        .bind(ev)
        .fetch_one(&pool)
        .await
        .unwrap();
        assert_eq!(after_disable, ("pending".into(), 7, None, true));

        // Re-enable plugin -> claimed on final attempt 8, records receipt, and acks to delivered.
        sqlx::raw_sql("UPDATE plugin_state SET enabled=true WHERE plugin='leads'")
            .execute(&pool)
            .await
            .unwrap();
        let config = WorkerConfig {
            batch_limit: 5,
            lease_ttl_ms: 60_000,
            retry_backoff_ms: Some(0),
        };
        let summary = step_company(&app, &reg, COMPANY, &config, &mut sink)
            .await
            .unwrap();
        assert_eq!(summary.claimed, 1);
        assert_eq!(summary.acked, 1);

        let after_reenable: (String, i16, bool) = sqlx::query_as(
            "SELECT status, attempts, delivered_at IS NOT NULL FROM event_delivery WHERE event_id=$1",
        )
        .bind(ev)
        .fetch_one(&pool)
        .await
        .unwrap();
        assert_eq!(after_reenable, ("delivered".into(), 8, true));

        // Also verify HandlerError::PluginDisabled mid-handler on final attempt refunds attempt.
        let ev_mid = insert_event(
            &pool,
            "whatsapp.message_received",
            Uuid::now_v7(),
            json!({}),
        )
        .await;
        deliveries::fan_out(
            &app,
            FanOutInput {
                company_id: COMPANY,
                limit: None,
            },
        )
        .await
        .unwrap();
        sqlx::query("UPDATE event_delivery SET attempts=7 WHERE event_id=$1")
            .bind(ev_mid)
            .execute(&pool)
            .await
            .unwrap();
        let claimed_mid = deliveries::claim(
            &app,
            ClaimInput {
                company_id: COMPANY,
                subscribers: Some(vec!["leads".into()]),
                limit: Some(1),
                lease_ttl_ms: Some(60_000),
            },
        )
        .await
        .unwrap();
        assert_eq!(claimed_mid[0].attempts, 8);

        let pool_for_disable = pool.clone();
        let mut mid_reg = HandlerRegistry::new();
        mid_reg
            .register(
                "leads",
                "leads",
                "whatsapp.message_received",
                Arc::new(move |app_pool, env| {
                    let super_pool = pool_for_disable.clone();
                    let app_pool = app_pool.clone();
                    Box::pin(async move {
                        sqlx::raw_sql("UPDATE plugin_state SET enabled=false WHERE plugin='leads'")
                            .execute(&super_pool)
                            .await
                            .unwrap();
                        deliveries::record_receipt(
                            &app_pool,
                            &env.lease,
                            ReceiptRecordInput {
                                action: "leads.ingest_whatsapp".into(),
                                subject: env.subject,
                                result: json!({}),
                            },
                        )
                        .await
                        .map(|_| ())
                        .map_err(HandlerError::from)
                    })
                }),
            )
            .unwrap();
        let out_mid = dispatch_delivery(
            &app,
            &mid_reg,
            COMPANY,
            claimed_mid.into_iter().next().unwrap(),
            Some(0),
            &mut sink,
        )
        .await
        .unwrap();
        assert_eq!(out_mid, DispatchOutcome::Released);
        let mid_row: (String, i16, bool) = sqlx::query_as(
            "SELECT status, attempts, quarantined_at IS NULL FROM event_delivery WHERE event_id=$1",
        )
        .bind(ev_mid)
        .fetch_one(&pool)
        .await
        .unwrap();
        assert_eq!(mid_row, ("pending".into(), 7, true));
    }

    #[sqlx::test(migrations = "../../migrations/core")]
    async fn startup_path_accepts_registered_handlers_and_preserves_empty_default(pool: PgPool) {
        seed_company(&pool).await;
        sqlx::raw_sql(
            "INSERT INTO plugin_state (id,created_by,plugin,enabled)
             VALUES (gen_random_uuid(),'00000000-0000-0000-0000-000000000001','leads',true)",
        )
        .execute(&pool)
        .await
        .unwrap();

        let ev = insert_event(
            &pool,
            "whatsapp.message_received",
            Uuid::now_v7(),
            json!({}),
        )
        .await;
        let app = as_app(&pool).await;

        // Default registry stays empty until real plugin consumers exist; start() fans out
        // and leaves deliveries pending.
        let default_reg = default_registry().unwrap();
        assert!(default_reg.is_empty());

        let handle_default = start_with(app.clone(), default_reg, WorkerConfig::default()).unwrap();
        let mut fanned = false;
        for _ in 0..20 {
            let count: i64 =
                sqlx::query_scalar("SELECT count(*) FROM event_delivery WHERE event_id=$1")
                    .bind(ev)
                    .fetch_one(&pool)
                    .await
                    .unwrap();
            if count == 1 {
                fanned = true;
                break;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
        handle_default.abort();
        assert!(fanned);
        let pending_status: String =
            sqlx::query_scalar("SELECT status FROM event_delivery WHERE event_id=$1")
                .bind(ev)
                .fetch_one(&pool)
                .await
                .unwrap();
        assert_eq!(pending_status, "pending");

        // Startup with registered handlers delivers via the real spawned worker loop.
        let mut reg = HandlerRegistry::new();
        reg.register(
            "leads",
            "leads",
            "whatsapp.message_received",
            Arc::new(|pool, env| {
                let pool = pool.clone();
                Box::pin(async move {
                    deliveries::record_receipt(
                        &pool,
                        &env.lease,
                        ReceiptRecordInput {
                            action: "leads.ingest_whatsapp".into(),
                            subject: env.subject,
                            result: json!({"started": true}),
                        },
                    )
                    .await
                    .map(|_| ())
                    .map_err(HandlerError::from)
                })
            }),
        )
        .unwrap();

        let handle_real = start_with(
            app,
            reg,
            WorkerConfig {
                batch_limit: 5,
                lease_ttl_ms: 60_000,
                retry_backoff_ms: Some(0),
            },
        )
        .unwrap();
        let mut delivered = false;
        for _ in 0..40 {
            let status: String =
                sqlx::query_scalar("SELECT status FROM event_delivery WHERE event_id=$1")
                    .bind(ev)
                    .fetch_one(&pool)
                    .await
                    .unwrap();
            if status == "delivered" {
                delivered = true;
                break;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
        handle_real.abort();
        assert!(delivered);

        let receipt_exists: bool = sqlx::query_scalar(
            "SELECT EXISTS(SELECT 1 FROM event_receipt WHERE event_id=$1 AND subscriber='leads')",
        )
        .bind(ev)
        .fetch_one(&pool)
        .await
        .unwrap();
        assert!(receipt_exists);
    }
}
