use super::super::deliveries::{
    self, AckInput, AckOutcome, BASE_RETRY_BACKOFF_MS, ClaimInput, ClaimedDelivery,
    DeferDisabledInput, DeferDisabledOutcome, ERROR_ATTEMPTS_EXHAUSTED,
    ERROR_LEASE_EXPIRED_EXHAUSTED, ERROR_POISON_EVENT, EventDeliveryAck, EventDeliveryClaim,
    EventDeliveryDeferDisabled, EventDeliveryQuarantine, EventDeliveryRelease, EventDeliveryRenew,
    EventDeliveryReplay, EventDeliveryRetry, EventFanOut, EventReceiptRecord, FanOutInput,
    FanOutOutcome, LeasedEventReference, MAX_CLAIM_LIMIT, MAX_DELIVERY_ATTEMPTS, MAX_FAN_OUT_LIMIT,
    MAX_LEASE_TTL_MS, MAX_RETRY_BACKOFF_MS, MIN_LEASE_TTL_MS, QuarantineInput, QuarantineOutcome,
    ReceiptRecordInput, ReceiptState, ReleaseInput, ReleaseOutcome, RenewInput, ReplayInput,
    ReplayOutcome, RetryInput, RetryOutcome, Subscriber, authorize_consumer_read,
    authorize_consumer_read_with_payload,
    authorize_consumer_read_with_payload_in_registry_for_test, claim_receipt_in_tx,
    claim_synthetic, fan_out_checked_against_registry, fan_out_synthetic, registered_subscribers,
    retry_backoff_ms, save_receipt_in_tx, subscribers_from_registry_for_test,
};
use super::super::{
    Access, Action, ActionError, ActionEvent, Authority, AuthorityKind, Ctx, Event, EventPayload,
    Scope, Tx, Validate, dispatch, run, run_consumer,
};
use super::{ACTOR, as_app, counts, fixture};
use crate::plugin;
use serde_json::json;
use sqlx::PgPool;
use std::collections::BTreeSet;
use uuid::Uuid;

const FOREIGN_COMPANY: Uuid = Uuid::from_u128(0x0000_0000_0000_7000_8000_0000_0000_2001);
const FOREIGN_PERSON: Uuid = Uuid::from_u128(0x0000_0000_0000_7000_8000_0000_0000_2002);

async fn company_id(pool: &PgPool) -> Uuid {
    sqlx::query_scalar("SELECT company_id FROM person WHERE id=$1")
        .bind(ACTOR)
        .fetch_one(pool)
        .await
        .unwrap()
}

async fn insert_event(
    pool: &PgPool,
    created_by: Uuid,
    kind: &str,
    subject: Uuid,
    payload: serde_json::Value,
) -> Uuid {
    let id = Uuid::now_v7();
    sqlx::query(
        "INSERT INTO event (id, created_by, kind, subject, payload) VALUES ($1,$2,$3,$4,$5)",
    )
    .bind(id)
    .bind(created_by)
    .bind(kind)
    .bind(subject)
    .bind(payload)
    .execute(pool)
    .await
    .unwrap();
    id
}

async fn seed_foreign_company(pool: &PgPool) {
    sqlx::raw_sql(
        "DROP INDEX company_single_install;
         INSERT INTO company (id,created_by,name,timezone,currency,week_start,country)
         VALUES ('00000000-0000-7000-8000-000000002001','00000000-0000-7000-8000-000000002002','Foreign Co','UTC','GBP',1,'GB');
         INSERT INTO person (id,company_id,created_by,name,email,status)
         VALUES ('00000000-0000-7000-8000-000000002002','00000000-0000-7000-8000-000000002001','00000000-0000-7000-8000-000000002002','Foreign','foreign@example.invalid','active');",
    )
    .execute(pool)
    .await
    .unwrap();
}

#[test]
fn subscriber_validation_and_feedback_suppression() {
    assert!(Subscriber::synthetic("", "core", ["task.updated"]).is_err());
    assert!(Subscriber::synthetic("Bad_Upper", "core", ["task.updated"]).is_err());
    assert!(Subscriber::synthetic("sub", "unknown_plugin", ["task.updated"]).is_err());
    assert!(Subscriber::synthetic("sub", "core", Vec::<&str>::new()).is_err());
    assert!(Subscriber::synthetic("sub", "core", ["invalid"]).is_err());
    assert!(Subscriber::synthetic("sub", "core", ["task.updated", "task.updated"]).is_err());

    // Feedback suppression: a plugin may not subscribe to an event kind it publishes.
    assert_eq!(
        Subscriber::synthetic("my_work", "my_work", ["task.completed"]),
        Err(ActionError::Invalid)
    );
    assert_eq!(
        Subscriber::synthetic("projects", "projects", ["task.updated"]),
        Err(ActionError::Invalid)
    );

    assert!(Subscriber::synthetic("my_work", "my_work", ["task.updated"]).is_ok());
    assert!(Subscriber::synthetic("core_audit", "core", ["task.updated"]).is_ok());

    let registered = registered_subscribers().unwrap();
    assert!(
        registered
            .iter()
            .any(|s| s.id() == "leads" && s.kinds() == ["whatsapp.message_received"])
    );
    assert!(
        subscribers_from_registry_for_test(&plugin::Registry::new())
            .unwrap()
            .is_empty()
    );
}

#[sqlx::test(migrations = "../../migrations/core")]
async fn production_fan_out_derives_trusted_registry_and_refuses_invented_omitted_or_empty(
    pool: PgPool,
) {
    fixture(&pool).await;
    let company = company_id(&pool).await;
    sqlx::raw_sql(
        "INSERT INTO plugin_state (id,created_by,plugin,enabled)
         VALUES (gen_random_uuid(),'00000000-0000-0000-0000-000000000001','leads',true)",
    )
    .execute(&pool)
    .await
    .unwrap();

    let ev_wa = insert_event(
        &pool,
        ACTOR,
        "whatsapp.message_received",
        Uuid::now_v7(),
        json!({}),
    )
    .await;
    let app = as_app(&pool).await;
    let registry = plugin::registry().unwrap();

    // 1. Invented listeners (including `core`, unknown plugin, or undeclared kind) are refused
    //    without marking any event fanned out or writing deliveries/audits.
    for invented in [
        vec![
            Subscriber::synthetic("leads", "leads", ["whatsapp.message_received"]).unwrap(),
            Subscriber::synthetic("core_sink", "core", ["whatsapp.message_received"]).unwrap(),
        ],
        vec![
            Subscriber::synthetic("leads", "leads", ["whatsapp.message_received"]).unwrap(),
            Subscriber::synthetic("my_work", "my_work", ["task.updated"]).unwrap(),
        ],
        vec![Subscriber::synthetic("leads_alias", "leads", ["whatsapp.message_received"]).unwrap()],
    ] {
        assert_eq!(
            fan_out_checked_against_registry(&app, company, invented, registry, None).await,
            Err(ActionError::Invalid)
        );
    }

    // 2. Omitted real listeners are refused without marking any event fanned out.
    assert_eq!(
        fan_out_checked_against_registry(&app, company, Vec::new(), registry, None).await,
        Err(ActionError::Invalid)
    );

    // 3. Empty registry never marks events fanned out, so zero events are lost.
    let empty_registry = plugin::Registry::new();
    let empty_outcome =
        fan_out_checked_against_registry(&app, company, Vec::new(), &empty_registry, None)
            .await
            .unwrap();
    assert_eq!(
        empty_outcome,
        FanOutOutcome {
            company_id: company,
            events_fanned_out: 0,
            deliveries_created: 0,
        }
    );

    let still_unfanned: bool =
        sqlx::query_scalar("SELECT fanned_out_at IS NULL FROM event WHERE id=$1")
            .bind(ev_wa)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert!(still_unfanned);
    assert_eq!(counts(&pool).await.3, 0);

    // 4. Production `fan_out` derives the full registry subscriber list directly on the server.
    let prod_outcome = deliveries::fan_out(
        &app,
        FanOutInput {
            company_id: company,
            limit: None,
        },
    )
    .await
    .unwrap();
    assert_eq!(
        prod_outcome,
        FanOutOutcome {
            company_id: company,
            events_fanned_out: 1,
            deliveries_created: 1,
        }
    );

    // Production `claim` rejects invented subscriber filters and accepts registered ones.
    assert_eq!(
        deliveries::claim(
            &app,
            ClaimInput {
                company_id: company,
                subscribers: Some(vec!["invented".into()]),
                limit: None,
                lease_ttl_ms: None,
            },
        )
        .await,
        Err(ActionError::Invalid)
    );
    let claimed = deliveries::claim(
        &app,
        ClaimInput {
            company_id: company,
            subscribers: Some(vec!["leads".into()]),
            limit: Some(5),
            lease_ttl_ms: Some(60_000),
        },
    )
    .await
    .unwrap();
    assert_eq!(claimed.len(), 1);
    assert_eq!(claimed[0].event_id, ev_wa);
    assert_eq!(claimed[0].subscriber, "leads");
}

#[sqlx::test(migrations = "../../migrations/core")]
async fn atomic_fan_out_creates_one_delivery_per_subscriber_and_unique_pair_keys(pool: PgPool) {
    fixture(&pool).await;
    seed_foreign_company(&pool).await;
    let company = company_id(&pool).await;

    let task_1 = Uuid::now_v7();
    let task_2 = Uuid::now_v7();
    let task_3 = Uuid::now_v7();
    let foreign_task = Uuid::now_v7();

    let ev_1 = insert_event(
        &pool,
        ACTOR,
        "task.updated",
        task_1,
        json!({"version": 1, "company_id": company, "revision": 1}),
    )
    .await;
    let ev_2 = insert_event(
        &pool,
        ACTOR,
        "task.updated",
        task_2,
        json!({"version": 1, "company_id": company, "revision": 1}),
    )
    .await;
    let ev_other = insert_event(&pool, ACTOR, "company.installed", company, json!({})).await;
    let ev_foreign = insert_event(
        &pool,
        FOREIGN_PERSON,
        "task.updated",
        foreign_task,
        json!({"version": 1, "company_id": FOREIGN_COMPANY, "revision": 1}),
    )
    .await;

    let subscribers = vec![
        Subscriber::synthetic("core_proj", "core", ["task.updated"]).unwrap(),
        Subscriber::synthetic("my_work", "my_work", ["task.updated"]).unwrap(),
    ];

    let app = as_app(&pool).await;
    let outcome = fan_out_synthetic(&app, company, subscribers.clone(), None)
        .await
        .unwrap();
    assert_eq!(
        outcome,
        FanOutOutcome {
            company_id: company,
            events_fanned_out: 3,
            deliveries_created: 4,
        }
    );

    // Every company event (even unmatched kinds) is marked fanned_out_at; foreign event stays NULL.
    let fanned: Vec<(Uuid, bool)> =
        sqlx::query_as("SELECT id, fanned_out_at IS NOT NULL FROM event ORDER BY id")
            .fetch_all(&pool)
            .await
            .unwrap();
    assert!(fanned.iter().any(|(id, done)| *id == ev_1 && *done));
    assert!(fanned.iter().any(|(id, done)| *id == ev_2 && *done));
    assert!(fanned.iter().any(|(id, done)| *id == ev_other && *done));
    assert!(fanned.iter().any(|(id, done)| *id == ev_foreign && !*done));

    let pairs: Vec<(Uuid, String, String, String)> = sqlx::query_as(
        "SELECT event_id, subscriber, plugin, status FROM event_delivery ORDER BY event_id, subscriber",
    )
    .fetch_all(&pool)
    .await
    .unwrap();
    assert_eq!(pairs.len(), 4);
    assert_eq!(
        pairs,
        vec![
            (ev_1, "core_proj".into(), "core".into(), "pending".into()),
            (ev_1, "my_work".into(), "my_work".into(), "pending".into()),
            (ev_2, "core_proj".into(), "core".into(), "pending".into()),
            (ev_2, "my_work".into(), "my_work".into(), "pending".into()),
        ]
    );

    // Exactly one system audit entry for the fan-out batch.
    let audits: Vec<(String, String, Option<Uuid>, Uuid)> =
        sqlx::query_as("SELECT action, actor_kind, actor, subject FROM audit_entry")
            .fetch_all(&pool)
            .await
            .unwrap();
    assert_eq!(
        audits,
        vec![("core.event_fan_out".into(), "system".into(), None, company)]
    );

    // Re-running fan-out on already-fanned events is a silent no-op (no duplicate deliveries or audits).
    let second = fan_out_synthetic(&app, company, subscribers.clone(), None)
        .await
        .unwrap();
    assert_eq!(
        second,
        FanOutOutcome {
            company_id: company,
            events_fanned_out: 0,
            deliveries_created: 0,
        }
    );
    let audit_count: i64 = sqlx::query_scalar("SELECT count(*) FROM audit_entry")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(audit_count, 1);

    // Unique pair constraint refuses duplicate (event_id, subscriber) rows at the DB level.
    assert!(
        sqlx::query(
            "INSERT INTO event_delivery (id, created_by, company_id, event_id, subscriber, plugin)
             VALUES ($1,$2,$3,$4,'core_proj','core')",
        )
        .bind(Uuid::now_v7())
        .bind(ACTOR)
        .bind(company)
        .bind(ev_1)
        .execute(&pool)
        .await
        .is_err()
    );

    // If one subscriber row already existed before fan-out, ON CONFLICT creates only the missing one.
    let ev_3 = insert_event(
        &pool,
        ACTOR,
        "task.updated",
        task_3,
        json!({"version": 1, "company_id": company, "revision": 1}),
    )
    .await;
    sqlx::query(
        "INSERT INTO event_delivery (id, created_by, company_id, event_id, subscriber, plugin)
         VALUES ($1,$2,$3,$4,'core_proj','core')",
    )
    .bind(Uuid::now_v7())
    .bind(ACTOR)
    .bind(company)
    .bind(ev_3)
    .execute(&pool)
    .await
    .unwrap();

    let partial = fan_out_synthetic(&app, company, subscribers, None)
        .await
        .unwrap();
    assert_eq!(
        partial,
        FanOutOutcome {
            company_id: company,
            events_fanned_out: 1,
            deliveries_created: 1,
        }
    );
}

#[sqlx::test(migrations = "../../migrations/core")]
async fn concurrent_claims_use_skip_locked_and_respect_disabled_plugins_and_max_attempts(
    pool: PgPool,
) {
    fixture(&pool).await;
    let company = company_id(&pool).await;

    sqlx::raw_sql(
        "INSERT INTO plugin_state (id,created_by,plugin,enabled)
         VALUES (gen_random_uuid(),'00000000-0000-0000-0000-000000000001','my_work',false)",
    )
    .execute(&pool)
    .await
    .unwrap();

    for rev in 1..=4 {
        insert_event(
            &pool,
            ACTOR,
            "task.updated",
            Uuid::now_v7(),
            json!({"version": 1, "company_id": company, "revision": rev}),
        )
        .await;
    }

    let subscribers = vec![
        Subscriber::synthetic("core_proj", "core", ["task.updated"]).unwrap(),
        Subscriber::synthetic("my_work", "my_work", ["task.updated"]).unwrap(),
    ];

    let app = as_app(&pool).await;
    let fanned = fan_out_synthetic(&app, company, subscribers, None)
        .await
        .unwrap();
    assert_eq!(fanned.deliveries_created, 8);

    // Concurrent claims of size 2 each split the 4 enabled `core_proj` deliveries cleanly;
    // disabled `my_work` deliveries remain pending and unleased.
    let (batch_a, batch_b) = tokio::join!(
        deliveries::claim(
            &app,
            ClaimInput {
                company_id: company,
                subscribers: None,
                limit: Some(2),
                lease_ttl_ms: Some(60_000),
            }
        ),
        deliveries::claim(
            &app,
            ClaimInput {
                company_id: company,
                subscribers: None,
                limit: Some(2),
                lease_ttl_ms: Some(60_000),
            }
        )
    );
    let batch_a = batch_a.unwrap();
    let batch_b = batch_b.unwrap();
    assert_eq!(batch_a.len(), 2);
    assert_eq!(batch_b.len(), 2);

    let claimed_ids: BTreeSet<Uuid> = batch_a.iter().chain(batch_b.iter()).map(|d| d.id).collect();
    assert_eq!(claimed_ids.len(), 4);
    assert!(
        batch_a
            .iter()
            .chain(batch_b.iter())
            .all(|d| d.subscriber == "core_proj" && d.attempts == 1)
    );
    let lease_tokens: BTreeSet<Uuid> = batch_a
        .iter()
        .chain(batch_b.iter())
        .map(|d| d.lease_token)
        .collect();
    assert_eq!(lease_tokens.len(), 4);

    // No more claimable deliveries while `my_work` is disabled and `core_proj` leases are active.
    let empty_claim = deliveries::claim(
        &app,
        ClaimInput {
            company_id: company,
            subscribers: None,
            limit: None,
            lease_ttl_ms: None,
        },
    )
    .await
    .unwrap();
    assert!(empty_claim.is_empty());

    let disabled_state: Vec<(String, i16, Option<Uuid>)> = sqlx::query_as(
        "SELECT status, attempts, lease_token FROM event_delivery WHERE subscriber='my_work'",
    )
    .fetch_all(&pool)
    .await
    .unwrap();
    assert_eq!(disabled_state, vec![("pending".into(), 0, None); 4]);

    // Once `my_work` is enabled, its pending deliveries become claimable.
    sqlx::raw_sql("UPDATE plugin_state SET enabled=true WHERE plugin='my_work'")
        .execute(&pool)
        .await
        .unwrap();
    let my_work_batch = claim_synthetic(
        &app,
        ClaimInput {
            company_id: company,
            subscribers: Some(vec!["my_work".into()]),
            limit: Some(10),
            lease_ttl_ms: Some(60_000),
        },
    )
    .await
    .unwrap();
    assert_eq!(my_work_batch.len(), 4);
    assert!(my_work_batch.iter().all(|d| d.subscriber == "my_work"));

    // Unleased deliveries already at MAX_DELIVERY_ATTEMPTS are not claimed again.
    let exhausted = my_work_batch[0].id;
    sqlx::query(
        "UPDATE event_delivery
         SET lease_token=NULL, lease_expires_at=NULL, attempts=$2
         WHERE id=$1",
    )
    .bind(exhausted)
    .bind(MAX_DELIVERY_ATTEMPTS)
    .execute(&pool)
    .await
    .unwrap();
    let none_left = deliveries::claim(
        &app,
        ClaimInput {
            company_id: company,
            subscribers: None,
            limit: None,
            lease_ttl_ms: None,
        },
    )
    .await
    .unwrap();
    assert!(none_left.is_empty());
}

#[sqlx::test(migrations = "../../migrations/core")]
async fn exhausted_release_and_expired_final_leases_quarantine_atomically_with_concurrency(
    pool: PgPool,
) {
    fixture(&pool).await;
    let company = company_id(&pool).await;
    sqlx::raw_sql(
        "INSERT INTO plugin_state (id,created_by,plugin,enabled)
         VALUES (gen_random_uuid(),'00000000-0000-0000-0000-000000000001','my_work',true)",
    )
    .execute(&pool)
    .await
    .unwrap();

    for rev in 1..=6 {
        insert_event(
            &pool,
            ACTOR,
            "task.updated",
            Uuid::now_v7(),
            json!({"version": 1, "company_id": company, "revision": rev}),
        )
        .await;
    }

    let app = as_app(&pool).await;
    fan_out_synthetic(
        &app,
        company,
        vec![Subscriber::synthetic("my_work", "my_work", ["task.updated"]).unwrap()],
        None,
    )
    .await
    .unwrap();

    // Claim 4 deliveries with a long TTL and set them to final attempt (attempts = 8).
    let batch = deliveries::claim(
        &app,
        ClaimInput {
            company_id: company,
            subscribers: None,
            limit: Some(4),
            lease_ttl_ms: Some(60_000),
        },
    )
    .await
    .unwrap();
    assert_eq!(batch.len(), 4);
    let ids: Vec<Uuid> = batch.iter().map(|d| d.id).collect();
    sqlx::query("UPDATE event_delivery SET attempts=$2 WHERE id = ANY($1)")
        .bind(&ids)
        .bind(MAX_DELIVERY_ATTEMPTS)
        .execute(&pool)
        .await
        .unwrap();

    // Path A: Releasing an active final-attempt delivery quarantines it with code-only error state.
    // Non-code error text (personal data / spaces / uppercase) is refused without changes.
    let counts_before_bad_code = counts(&pool).await;
    assert_eq!(
        deliveries::release(
            &app,
            ReleaseInput {
                company_id: company,
                delivery_id: batch[0].id,
                lease_token: batch[0].lease_token,
                error_code: Some("Alice Smith <alice@example.invalid>".into()),
            },
        )
        .await,
        Err(ActionError::Invalid)
    );
    assert_eq!(counts(&pool).await, counts_before_bad_code);

    let rel_outcome = deliveries::release(
        &app,
        ReleaseInput {
            company_id: company,
            delivery_id: batch[0].id,
            lease_token: batch[0].lease_token,
            error_code: None,
        },
    )
    .await
    .unwrap();
    assert_eq!(
        rel_outcome,
        ReleaseOutcome {
            delivery_id: batch[0].id,
            company_id: company,
            quarantined: true,
        }
    );
    let q0: (String, Option<Uuid>, Option<String>, bool) = sqlx::query_as(
        "SELECT status, lease_token, error_code, quarantined_at IS NOT NULL
         FROM event_delivery WHERE id=$1",
    )
    .bind(batch[0].id)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(
        q0,
        (
            "quarantined".into(),
            None,
            Some(ERROR_ATTEMPTS_EXHAUSTED.into()),
            true,
        )
    );

    // Explicitly expire batch[1..=3] (attempts = 8) without relying on wall-clock sleeps.
    sqlx::query(
        "UPDATE event_delivery
         SET lease_expires_at = clock_timestamp() - interval '1 second'
         WHERE id = ANY($1)",
    )
    .bind(&ids[1..=3])
    .execute(&pool)
    .await
    .unwrap();

    // Disable `my_work` temporarily for batch[3] by leaving batch[1..=2] on `core` plugin and
    // keeping batch[3] on `my_work` (disabled): disabled plugin stays pending!
    sqlx::query("UPDATE event_delivery SET plugin='core' WHERE id = ANY($1)")
        .bind(&ids[1..=2])
        .execute(&pool)
        .await
        .unwrap();
    sqlx::raw_sql("UPDATE plugin_state SET enabled=false WHERE plugin='my_work'")
        .execute(&pool)
        .await
        .unwrap();

    // Path B + Concurrency: two concurrent `claim` calls recover expired final leases on `core`
    // atomically while claiming the 2 remaining fresh `my_work`? Wait: `my_work` is disabled so
    // only the 2 remaining deliveries if switched to `core` are claimable; let's move the 2 fresh
    // deliveries (ids not in `batch`) to `core` so concurrent claims both recover AND claim!
    sqlx::query("UPDATE event_delivery SET plugin='core' WHERE NOT (id = ANY($1))")
        .bind(&ids)
        .execute(&pool)
        .await
        .unwrap();

    let (res_a, res_b) = tokio::join!(
        deliveries::claim(
            &app,
            ClaimInput {
                company_id: company,
                subscribers: None,
                limit: Some(1),
                lease_ttl_ms: Some(60_000),
            },
        ),
        deliveries::claim(
            &app,
            ClaimInput {
                company_id: company,
                subscribers: None,
                limit: Some(1),
                lease_ttl_ms: Some(60_000),
            },
        )
    );
    let claimed_a = res_a.unwrap();
    let claimed_b = res_b.unwrap();
    assert_eq!(claimed_a.len(), 1);
    assert_eq!(claimed_b.len(), 1);
    assert_ne!(claimed_a[0].id, claimed_b[0].id);

    // Expired final `core` leases batch[1] and batch[2] were both atomically quarantined.
    let q_final: Vec<(String, Option<Uuid>, Option<String>, bool)> = sqlx::query_as(
        "SELECT status, lease_token, error_code, quarantined_at IS NOT NULL
         FROM event_delivery WHERE id = ANY($1) ORDER BY id",
    )
    .bind(&ids[1..=2])
    .fetch_all(&pool)
    .await
    .unwrap();
    assert_eq!(
        q_final,
        vec![
            (
                "quarantined".into(),
                None,
                Some(ERROR_LEASE_EXPIRED_EXHAUSTED.into()),
                true,
            ),
            (
                "quarantined".into(),
                None,
                Some(ERROR_LEASE_EXPIRED_EXHAUSTED.into()),
                true,
            ),
        ]
    );

    // Disabled `my_work` expired final lease batch[3] stayed pending while disabled.
    let disabled_final: (String, i16, Option<String>) =
        sqlx::query_as("SELECT status, attempts, error_code FROM event_delivery WHERE id=$1")
            .bind(batch[3].id)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(
        disabled_final,
        ("pending".into(), MAX_DELIVERY_ATTEMPTS, None)
    );

    // Once `my_work` is re-enabled, a claim with zero other claimable rows still recovers batch[3]
    // into `quarantined` and records 1 audit entry.
    sqlx::raw_sql("UPDATE plugin_state SET enabled=true WHERE plugin='my_work'")
        .execute(&pool)
        .await
        .unwrap();
    let audits_before_recover = counts(&pool).await.3;
    let recovered_only = deliveries::claim(
        &app,
        ClaimInput {
            company_id: company,
            subscribers: None,
            limit: Some(10),
            lease_ttl_ms: Some(60_000),
        },
    )
    .await
    .unwrap();
    assert!(recovered_only.is_empty());
    assert_eq!(counts(&pool).await.3, audits_before_recover + 1);

    let reenabled_final: (String, Option<Uuid>, Option<String>) =
        sqlx::query_as("SELECT status, lease_token, error_code FROM event_delivery WHERE id=$1")
            .bind(batch[3].id)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(
        reenabled_final,
        (
            "quarantined".into(),
            None,
            Some(ERROR_LEASE_EXPIRED_EXHAUSTED.into()),
        )
    );

    // Stale token for the now-quarantined delivery is refused without changes or audits.
    let audits_before_stale = counts(&pool).await.3;
    assert_eq!(
        deliveries::release(
            &app,
            ReleaseInput {
                company_id: company,
                delivery_id: batch[3].id,
                lease_token: batch[3].lease_token,
                error_code: None,
            },
        )
        .await,
        Err(ActionError::Conflict)
    );
    assert_eq!(counts(&pool).await.3, audits_before_stale);
}

#[sqlx::test(migrations = "../../migrations/core")]
async fn lease_expiry_allows_reclaim_and_refuses_stale_or_expired_leases(pool: PgPool) {
    fixture(&pool).await;
    let company = company_id(&pool).await;
    let task_id = Uuid::now_v7();
    let ev = insert_event(
        &pool,
        ACTOR,
        "task.updated",
        task_id,
        json!({"version": 1, "company_id": company, "revision": 1}),
    )
    .await;

    let app = as_app(&pool).await;
    fan_out_synthetic(
        &app,
        company,
        vec![Subscriber::synthetic("core_proj", "core", ["task.updated"]).unwrap()],
        None,
    )
    .await
    .unwrap();

    // Claim with a long lease, then expire it explicitly in the database.
    let claimed_1 = deliveries::claim(
        &app,
        ClaimInput {
            company_id: company,
            subscribers: None,
            limit: Some(1),
            lease_ttl_ms: Some(60_000),
        },
    )
    .await
    .unwrap();
    assert_eq!(claimed_1.len(), 1);
    let delivery_id = claimed_1[0].id;
    let lease_1 = claimed_1[0].lease_token;

    // Explicitly expire the lease without relying on wall-clock sleeps.
    sqlx::query(
        "UPDATE event_delivery
         SET lease_expires_at = clock_timestamp() - interval '1 second'
         WHERE id = $1",
    )
    .bind(delivery_id)
    .execute(&pool)
    .await
    .unwrap();

    // Expired lease cannot renew or release, and writes no events or success audits.
    let counts_before_expired = counts(&pool).await;
    assert_eq!(
        deliveries::renew(
            &app,
            RenewInput {
                company_id: company,
                delivery_id,
                lease_token: lease_1,
                lease_ttl_ms: Some(60_000),
            },
        )
        .await,
        Err(ActionError::Conflict)
    );
    assert_eq!(
        deliveries::release(
            &app,
            ReleaseInput {
                company_id: company,
                delivery_id,
                lease_token: lease_1,
                error_code: None,
            },
        )
        .await,
        Err(ActionError::Conflict)
    );
    assert_eq!(counts(&pool).await, counts_before_expired);

    // Another claim reclaims the expired delivery under a fresh lease token.
    let claimed_2 = deliveries::claim(
        &app,
        ClaimInput {
            company_id: company,
            subscribers: None,
            limit: Some(1),
            lease_ttl_ms: Some(60_000),
        },
    )
    .await
    .unwrap();
    assert_eq!(claimed_2.len(), 1);
    let lease_2 = claimed_2[0].lease_token;
    assert_ne!(lease_1, lease_2);
    assert_eq!(claimed_2[0].attempts, 2);

    // Stale lease_1 is refused for renew and release, leaving lease_2 intact.
    let counts_before_stale = counts(&pool).await;
    assert_eq!(
        deliveries::renew(
            &app,
            RenewInput {
                company_id: company,
                delivery_id,
                lease_token: lease_1,
                lease_ttl_ms: Some(60_000),
            },
        )
        .await,
        Err(ActionError::Conflict)
    );
    assert_eq!(
        deliveries::release(
            &app,
            ReleaseInput {
                company_id: company,
                delivery_id,
                lease_token: lease_1,
                error_code: None,
            },
        )
        .await,
        Err(ActionError::Conflict)
    );
    let current_lease: Option<Uuid> =
        sqlx::query_scalar("SELECT lease_token FROM event_delivery WHERE id=$1")
            .bind(delivery_id)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(current_lease, Some(lease_2));
    assert_eq!(counts(&pool).await, counts_before_stale);

    // Active lease_2 can renew, read its leased payload via the scoped function, and release.
    let renewed = deliveries::renew(
        &app,
        RenewInput {
            company_id: company,
            delivery_id,
            lease_token: lease_2,
            lease_ttl_ms: Some(60_000),
        },
    )
    .await
    .unwrap();
    assert!(renewed.expires_updated);

    let leased_payload: Option<serde_json::Value> =
        sqlx::query_scalar("SELECT event_delivery_payload($1, $2)")
            .bind(delivery_id)
            .bind(lease_2)
            .fetch_one(&app)
            .await
            .unwrap();
    assert_eq!(
        leased_payload,
        Some(json!({"version": 1, "company_id": company, "revision": 1}))
    );
    let stale_payload: Option<serde_json::Value> =
        sqlx::query_scalar("SELECT event_delivery_payload($1, $2)")
            .bind(delivery_id)
            .bind(lease_1)
            .fetch_one(&app)
            .await
            .unwrap();
    assert_eq!(stale_payload, None);

    let released = deliveries::release(
        &app,
        ReleaseInput {
            company_id: company,
            delivery_id,
            lease_token: lease_2,
            error_code: None,
        },
    )
    .await
    .unwrap();
    assert!(!released.quarantined);

    let after_release: (String, Option<Uuid>, i16) =
        sqlx::query_as("SELECT status, lease_token, attempts FROM event_delivery WHERE id=$1")
            .bind(delivery_id)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(after_release, ("pending".into(), None, 2));

    // Released delivery is immediately claimable again without waiting for expiry.
    let claimed_3 = deliveries::claim(
        &app,
        ClaimInput {
            company_id: company,
            subscribers: None,
            limit: Some(1),
            lease_ttl_ms: Some(60_000),
        },
    )
    .await
    .unwrap();
    assert_eq!(claimed_3.len(), 1);
    assert_eq!(claimed_3[0].event_id, ev);
    assert_eq!(claimed_3[0].attempts, 3);

    // One audit entry per successful action (1 fan_out + 3 claims + 1 renew + 1 release = 6).
    let audit_actions: Vec<(String, String, Option<Uuid>, Uuid)> = sqlx::query_as(
        "SELECT action, actor_kind, actor, subject FROM audit_entry ORDER BY at, id",
    )
    .fetch_all(&pool)
    .await
    .unwrap();
    assert_eq!(
        audit_actions,
        vec![
            ("core.event_fan_out".into(), "system".into(), None, company),
            (
                "core.event_delivery_claim".into(),
                "system".into(),
                None,
                company,
            ),
            (
                "core.event_delivery_claim".into(),
                "system".into(),
                None,
                company,
            ),
            (
                "core.event_delivery_renew".into(),
                "system".into(),
                None,
                company,
            ),
            (
                "core.event_delivery_release".into(),
                "system".into(),
                None,
                company,
            ),
            (
                "core.event_delivery_claim".into(),
                "system".into(),
                None,
                company,
            ),
        ]
    );
}

#[sqlx::test(migrations = "../../migrations/core")]
async fn permission_authority_company_and_deployed_app_grant_refusals_write_nothing(pool: PgPool) {
    fixture(&pool).await;
    seed_foreign_company(&pool).await;
    let company = company_id(&pool).await;

    // Give the session actor superadmin role to prove even superadmin sessions cannot bypass EventWorker authority.
    sqlx::raw_sql("UPDATE role SET superadmin=true")
        .execute(&pool)
        .await
        .unwrap();

    let ev_a = insert_event(
        &pool,
        ACTOR,
        "task.updated",
        Uuid::now_v7(),
        json!({"version": 1, "company_id": company, "revision": 1}),
    )
    .await;
    let ev_b = insert_event(
        &pool,
        FOREIGN_PERSON,
        "task.updated",
        Uuid::now_v7(),
        json!({"version": 1, "company_id": FOREIGN_COMPANY, "revision": 1}),
    )
    .await;

    let app = as_app(&pool).await;
    let session_ctx = Ctx {
        pool: &app,
        session_hash: &[1; 32],
    };

    let subs = vec![Subscriber::synthetic("core_proj", "core", ["task.updated"]).unwrap()];
    let (_, _, events_before, audits_before) = counts(&pool).await;
    assert_eq!((events_before, audits_before), (2, 0));

    // 1. Session and unrelated system authorities cannot invoke EventWorker actions.
    assert_eq!(
        dispatch::<EventFanOut>(
            &app,
            Authority::ResetSystem,
            FanOutInput {
                company_id: company,
                limit: None,
            },
        )
        .await,
        Err(ActionError::Denied)
    );
    assert_eq!(
        run::<EventFanOut>(
            &session_ctx,
            FanOutInput {
                company_id: company,
                limit: None,
            },
        )
        .await,
        Err(ActionError::Denied)
    );
    assert_eq!(
        run::<EventDeliveryClaim>(
            &session_ctx,
            ClaimInput {
                company_id: company,
                subscribers: None,
                limit: None,
                lease_ttl_ms: None,
            },
        )
        .await,
        Err(ActionError::Denied)
    );
    assert_eq!(
        run::<EventDeliveryRenew>(
            &session_ctx,
            RenewInput {
                company_id: company,
                delivery_id: Uuid::now_v7(),
                lease_token: Uuid::now_v7(),
                lease_ttl_ms: None,
            },
        )
        .await,
        Err(ActionError::Denied)
    );
    assert_eq!(
        run::<EventDeliveryRelease>(
            &session_ctx,
            ReleaseInput {
                company_id: company,
                delivery_id: Uuid::now_v7(),
                lease_token: Uuid::now_v7(),
                error_code: None,
            },
        )
        .await,
        Err(ActionError::Denied)
    );

    // 2. Unknown company and invalid inputs are refused before any write.
    let missing_company = Uuid::now_v7();
    assert_eq!(
        deliveries::fan_out(
            &app,
            FanOutInput {
                company_id: missing_company,
                limit: None,
            },
        )
        .await,
        Err(ActionError::Denied)
    );
    assert_eq!(
        deliveries::claim(
            &app,
            ClaimInput {
                company_id: missing_company,
                subscribers: None,
                limit: None,
                lease_ttl_ms: None,
            },
        )
        .await,
        Err(ActionError::Denied)
    );
    assert_eq!(
        deliveries::fan_out(
            &app,
            FanOutInput {
                company_id: company,
                limit: Some(MAX_FAN_OUT_LIMIT + 1),
            },
        )
        .await,
        Err(ActionError::Invalid)
    );
    assert_eq!(
        deliveries::claim(
            &app,
            ClaimInput {
                company_id: company,
                subscribers: None,
                limit: Some(MAX_CLAIM_LIMIT + 1),
                lease_ttl_ms: None,
            },
        )
        .await,
        Err(ActionError::Invalid)
    );
    assert_eq!(
        deliveries::claim(
            &app,
            ClaimInput {
                company_id: company,
                subscribers: None,
                limit: None,
                lease_ttl_ms: Some(MIN_LEASE_TTL_MS - 1),
            },
        )
        .await,
        Err(ActionError::Invalid)
    );
    assert_eq!(
        deliveries::claim(
            &app,
            ClaimInput {
                company_id: company,
                subscribers: None,
                limit: None,
                lease_ttl_ms: Some(MAX_LEASE_TTL_MS + 1),
            },
        )
        .await,
        Err(ActionError::Invalid)
    );

    let delivery_count: i64 = sqlx::query_scalar("SELECT count(*) FROM event_delivery")
        .fetch_one(&pool)
        .await
        .unwrap();
    let (_, _, events_after_refusal, audits_after_refusal) = counts(&pool).await;
    assert_eq!(delivery_count, 0);
    assert_eq!((events_after_refusal, audits_after_refusal), (2, 0));

    // 3. Cross-company lease operations are refused without changes or audits.
    fan_out_synthetic(&app, FOREIGN_COMPANY, subs, None)
        .await
        .unwrap();
    let foreign_claimed = deliveries::claim(
        &app,
        ClaimInput {
            company_id: FOREIGN_COMPANY,
            subscribers: None,
            limit: None,
            lease_ttl_ms: Some(60_000),
        },
    )
    .await
    .unwrap();
    assert_eq!(foreign_claimed.len(), 1);
    assert_eq!(foreign_claimed[0].event_id, ev_b);

    // Company A cannot claim Company B's delivery or fan out ev_a into Company B.
    assert!(
        deliveries::claim(
            &app,
            ClaimInput {
                company_id: company,
                subscribers: None,
                limit: None,
                lease_ttl_ms: None,
            },
        )
        .await
        .unwrap()
        .is_empty()
    );
    let ev_a_fanned: bool =
        sqlx::query_scalar("SELECT fanned_out_at IS NOT NULL FROM event WHERE id=$1")
            .bind(ev_a)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert!(!ev_a_fanned);

    let audits_before_cross = counts(&pool).await.3;
    assert_eq!(
        deliveries::renew(
            &app,
            RenewInput {
                company_id: company,
                delivery_id: foreign_claimed[0].id,
                lease_token: foreign_claimed[0].lease_token,
                lease_ttl_ms: Some(60_000),
            },
        )
        .await,
        Err(ActionError::Denied)
    );
    assert_eq!(
        deliveries::release(
            &app,
            ReleaseInput {
                company_id: company,
                delivery_id: foreign_claimed[0].id,
                lease_token: foreign_claimed[0].lease_token,
                error_code: None,
            },
        )
        .await,
        Err(ActionError::Denied)
    );
    assert_eq!(counts(&pool).await.3, audits_before_cross);

    // 4. Deployed app role cannot read event.payload, rewrite event, or delete/tamper delivery/receipt rows.
    for forbidden in [
        "SELECT payload FROM event",
        "UPDATE event SET kind='tampered'",
        "DELETE FROM event",
        "DELETE FROM event_delivery",
        "TRUNCATE event_delivery",
        "UPDATE event_delivery SET subscriber='tampered'",
        "UPDATE event_delivery SET company_id='00000000-0000-0000-0000-000000000000'",
        "UPDATE event_delivery SET event_id='00000000-0000-0000-0000-000000000000'",
        "UPDATE event_receipt SET subscriber='tampered'",
        "DELETE FROM event_receipt",
        "TRUNCATE event_receipt",
    ] {
        assert!(
            sqlx::query(forbidden).execute(&app).await.is_err(),
            "expected deployed app role to be denied: {forbidden}"
        );
    }
}

#[derive(Clone, serde::Deserialize)]
struct TestEffectInput {
    setting_key: String,
    subject: Uuid,
}

impl Validate for TestEffectInput {
    fn validate(&self) -> Result<(), ActionError> {
        self.subject.validate()?;
        if self.setting_key.is_empty() {
            return Err(ActionError::Invalid);
        }
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
struct TestEffectOutput {
    applied: bool,
    duplicate: bool,
    effect_count: i64,
}

struct TestConsumerEffect;

impl Action for TestConsumerEffect {
    const NAME: &'static str = "core.test_consumer_effect";
    const CAPABILITY: &'static str = "system";
    const AUTHORITY: AuthorityKind = AuthorityKind::EventConsumer;
    const CHANGES_ACCESS: bool = false;
    type Input = TestEffectInput;
    type Output = TestEffectOutput;

    async fn authorize(
        access: &Access,
        _: &Self::Input,
        _: &mut Tx<'_>,
    ) -> Result<Scope, ActionError> {
        if access.consumer().is_none() {
            return Err(ActionError::Denied);
        }
        Ok(Scope::Own)
    }

    async fn execute(
        _: &Access,
        _: Self::Input,
        _: &mut Tx<'_>,
    ) -> Result<(Self::Output, Vec<Event>), ActionError> {
        unreachable!("TestConsumerEffect uses execute_events")
    }

    async fn execute_events(
        access: &Access,
        input: Self::Input,
        tx: &mut Tx<'_>,
    ) -> Result<(Self::Output, Vec<ActionEvent>), ActionError> {
        let consumer = access.consumer().ok_or(ActionError::Denied)?;
        if let ReceiptState::Duplicate(prior) = claim_receipt_in_tx(
            tx,
            consumer.company_id(),
            consumer.event_id(),
            consumer.subscriber(),
        )
        .await?
        {
            let prior_out: TestEffectOutput = serde_json::from_value(prior.result).unwrap();
            return Ok((
                TestEffectOutput {
                    duplicate: true,
                    ..prior_out
                },
                Vec::new(),
            ));
        }

        let current: i64 =
            sqlx::query_scalar("SELECT count FROM test_consumer_effect WHERE key=$1")
                .bind(&input.setting_key)
                .fetch_optional(&mut **tx)
                .await?
                .unwrap_or(0);
        let next = current + 1;
        sqlx::query(
            "INSERT INTO test_consumer_effect (key, count)
             VALUES ($1, $2)
             ON CONFLICT (key) DO UPDATE SET count=EXCLUDED.count",
        )
        .bind(&input.setting_key)
        .bind(next)
        .execute(&mut **tx)
        .await?;

        let output = TestEffectOutput {
            applied: true,
            duplicate: false,
            effect_count: next,
        };
        save_receipt_in_tx(
            tx,
            access.actor,
            consumer.company_id(),
            consumer.event_id(),
            consumer.subscriber(),
            Some(consumer.delivery_id()),
            Self::NAME,
            input.subject,
            &serde_json::to_value(&output).unwrap(),
        )
        .await?;

        Ok((
            output,
            vec![ActionEvent::empty("consumer.effect_applied", input.subject)],
        ))
    }

    fn audit_subject(_access: &Access, input: &Self::Input) -> Option<Uuid> {
        Some(input.subject)
    }
}

#[test]
fn retry_backoff_schedule_is_exponential_and_capped() {
    assert_eq!(retry_backoff_ms(0), BASE_RETRY_BACKOFF_MS);
    assert_eq!(retry_backoff_ms(1), BASE_RETRY_BACKOFF_MS);
    assert_eq!(retry_backoff_ms(2), BASE_RETRY_BACKOFF_MS * 2);
    assert_eq!(retry_backoff_ms(3), BASE_RETRY_BACKOFF_MS * 4);
    assert_eq!(retry_backoff_ms(8), BASE_RETRY_BACKOFF_MS * 128);
    assert_eq!(retry_backoff_ms(9), BASE_RETRY_BACKOFF_MS * 256);
    assert_eq!(retry_backoff_ms(10), MAX_RETRY_BACKOFF_MS);
    assert_eq!(retry_backoff_ms(30), MAX_RETRY_BACKOFF_MS);
}

#[sqlx::test(migrations = "../../migrations/core")]
async fn ack_retry_backoff_quarantine_and_lease_enforcement(pool: PgPool) {
    fixture(&pool).await;
    seed_foreign_company(&pool).await;
    let company = company_id(&pool).await;

    let ev_ack = insert_event(
        &pool,
        ACTOR,
        "task.updated",
        Uuid::now_v7(),
        json!({"version": 1, "company_id": company, "revision": 1}),
    )
    .await;
    let ev_retry = insert_event(
        &pool,
        ACTOR,
        "task.updated",
        Uuid::now_v7(),
        json!({"version": 1, "company_id": company, "revision": 2}),
    )
    .await;
    let ev_poison = insert_event(
        &pool,
        ACTOR,
        "task.updated",
        Uuid::now_v7(),
        json!({"version": 1, "company_id": company, "revision": 3}),
    )
    .await;

    let app = as_app(&pool).await;
    fan_out_synthetic(
        &app,
        company,
        vec![Subscriber::synthetic("core_proj", "core", ["task.updated"]).unwrap()],
        None,
    )
    .await
    .unwrap();

    // Claim the events with a long lease, then expire it explicitly.
    let batch = deliveries::claim(
        &app,
        ClaimInput {
            company_id: company,
            subscribers: None,
            limit: Some(3),
            lease_ttl_ms: Some(60_000),
        },
    )
    .await
    .unwrap();
    assert_eq!(batch.len(), 3);
    let ack_d = batch.iter().find(|d| d.event_id == ev_ack).unwrap();
    let retry_d = batch.iter().find(|d| d.event_id == ev_retry).unwrap();
    let poison_d = batch.iter().find(|d| d.event_id == ev_poison).unwrap();

    let batch_ids: Vec<Uuid> = batch.iter().map(|d| d.id).collect();
    sqlx::query(
        "UPDATE event_delivery
         SET lease_expires_at = clock_timestamp() - interval '1 second'
         WHERE id = ANY($1)",
    )
    .bind(&batch_ids)
    .execute(&pool)
    .await
    .unwrap();
    let before_expired = counts(&pool).await;
    assert_eq!(
        deliveries::ack(
            &app,
            AckInput {
                company_id: company,
                delivery_id: ack_d.id,
                lease_token: ack_d.lease_token,
            },
        )
        .await,
        Err(ActionError::Conflict)
    );
    assert_eq!(
        deliveries::retry(
            &app,
            RetryInput {
                company_id: company,
                delivery_id: retry_d.id,
                lease_token: retry_d.lease_token,
                error_code: "delivery.transient_failure".into(),
                backoff_ms: None,
            },
        )
        .await,
        Err(ActionError::Conflict)
    );
    assert_eq!(
        deliveries::quarantine(
            &app,
            QuarantineInput {
                company_id: company,
                delivery_id: poison_d.id,
                lease_token: poison_d.lease_token,
                error_code: ERROR_POISON_EVENT.into(),
            },
        )
        .await,
        Err(ActionError::Conflict)
    );
    assert_eq!(counts(&pool).await, before_expired);

    // Reclaim with active leases.
    let reclaimed = deliveries::claim(
        &app,
        ClaimInput {
            company_id: company,
            subscribers: None,
            limit: Some(3),
            lease_ttl_ms: Some(60_000),
        },
    )
    .await
    .unwrap();
    assert_eq!(reclaimed.len(), 3);
    let ack_d = reclaimed.iter().find(|d| d.event_id == ev_ack).unwrap();
    let retry_d = reclaimed.iter().find(|d| d.event_id == ev_retry).unwrap();
    let poison_d = reclaimed.iter().find(|d| d.event_id == ev_poison).unwrap();

    // Non-code error text (personal data) is refused without changes or audits.
    let before_bad = counts(&pool).await;
    assert_eq!(
        deliveries::retry(
            &app,
            RetryInput {
                company_id: company,
                delivery_id: retry_d.id,
                lease_token: retry_d.lease_token,
                error_code: "Alice <alice@example.invalid>".into(),
                backoff_ms: None,
            },
        )
        .await,
        Err(ActionError::Invalid)
    );
    assert_eq!(
        deliveries::quarantine(
            &app,
            QuarantineInput {
                company_id: company,
                delivery_id: poison_d.id,
                lease_token: poison_d.lease_token,
                error_code: "bad payload with spaces".into(),
            },
        )
        .await,
        Err(ActionError::Invalid)
    );
    assert_eq!(
        deliveries::retry(
            &app,
            RetryInput {
                company_id: company,
                delivery_id: retry_d.id,
                lease_token: retry_d.lease_token,
                error_code: "delivery.transient_failure".into(),
                backoff_ms: Some(MAX_RETRY_BACKOFF_MS + 1),
            },
        )
        .await,
        Err(ActionError::Invalid)
    );
    // Foreign company refused.
    assert_eq!(
        deliveries::ack(
            &app,
            AckInput {
                company_id: FOREIGN_COMPANY,
                delivery_id: ack_d.id,
                lease_token: ack_d.lease_token,
            },
        )
        .await,
        Err(ActionError::Denied)
    );
    assert_eq!(counts(&pool).await, before_bad);

    // Ack without a receipt is refused without changing delivery state or audits.
    assert_eq!(
        deliveries::ack(
            &app,
            AckInput {
                company_id: company,
                delivery_id: ack_d.id,
                lease_token: ack_d.lease_token,
            },
        )
        .await,
        Err(ActionError::NotFound)
    );
    assert_eq!(counts(&pool).await, before_bad);

    // Record durable receipt first, then ack succeeds, clears lease, sets delivered_at.
    deliveries::record_receipt(
        &app,
        &ack_d.lease(),
        ReceiptRecordInput {
            action: "core.ack_fixture".into(),
            subject: ev_ack,
            result: json!({}),
        },
    )
    .await
    .unwrap();
    assert_eq!(
        deliveries::ack(
            &app,
            AckInput {
                company_id: company,
                delivery_id: ack_d.id,
                lease_token: ack_d.lease_token,
            },
        )
        .await
        .unwrap(),
        AckOutcome {
            delivery_id: ack_d.id,
            company_id: company,
            delivered: true,
        }
    );
    let ack_row: (String, Option<Uuid>, Option<String>, bool) = sqlx::query_as(
        "SELECT status, lease_token, error_code, delivered_at IS NOT NULL FROM event_delivery WHERE id=$1",
    )
    .bind(ack_d.id)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(ack_row, ("delivered".into(), None, None, true));

    // Poison quarantine succeeds immediately before attempt 8.
    assert_eq!(
        deliveries::quarantine(
            &app,
            QuarantineInput {
                company_id: company,
                delivery_id: poison_d.id,
                lease_token: poison_d.lease_token,
                error_code: ERROR_POISON_EVENT.into(),
            },
        )
        .await
        .unwrap(),
        QuarantineOutcome {
            delivery_id: poison_d.id,
            company_id: company,
            quarantined: true,
        }
    );
    let poison_row: (String, i16, Option<String>, bool) = sqlx::query_as(
        "SELECT status, attempts, error_code, quarantined_at IS NOT NULL FROM event_delivery WHERE id=$1",
    )
    .bind(poison_d.id)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(
        poison_row,
        (
            "quarantined".into(),
            2,
            Some(ERROR_POISON_EVENT.into()),
            true
        )
    );

    // Retry schedules capped backoff while attempts < 8, and quarantines on attempt 8.
    let retry_out = deliveries::retry(
        &app,
        RetryInput {
            company_id: company,
            delivery_id: retry_d.id,
            lease_token: retry_d.lease_token,
            error_code: "delivery.upstream_timeout".into(),
            backoff_ms: None,
        },
    )
    .await
    .unwrap();
    assert_eq!(
        retry_out,
        RetryOutcome {
            delivery_id: retry_d.id,
            company_id: company,
            attempts: 2,
            quarantined: false,
            backoff_ms: retry_backoff_ms(2),
        }
    );
    let retry_state: (String, Option<Uuid>, Option<String>, bool) = sqlx::query_as(
        "SELECT status, lease_token, error_code, next_attempt_at > clock_timestamp()
         FROM event_delivery WHERE id=$1",
    )
    .bind(retry_d.id)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(
        retry_state,
        (
            "pending".into(),
            None,
            Some("delivery.upstream_timeout".into()),
            true,
        )
    );

    // Backoff prevents immediate claim until next_attempt_at arrives.
    assert!(
        deliveries::claim(
            &app,
            ClaimInput {
                company_id: company,
                subscribers: None,
                limit: None,
                lease_ttl_ms: None,
            },
        )
        .await
        .unwrap()
        .is_empty()
    );

    // Advance retries to attempt 8 -> retry quarantines automatically.
    sqlx::query(
        "UPDATE event_delivery SET attempts=$2, next_attempt_at=clock_timestamp() WHERE id=$1",
    )
    .bind(retry_d.id)
    .bind(MAX_DELIVERY_ATTEMPTS - 1)
    .execute(&pool)
    .await
    .unwrap();
    let final_claim = deliveries::claim(
        &app,
        ClaimInput {
            company_id: company,
            subscribers: None,
            limit: Some(1),
            lease_ttl_ms: Some(60_000),
        },
    )
    .await
    .unwrap();
    assert_eq!(final_claim.len(), 1);
    assert_eq!(final_claim[0].attempts, MAX_DELIVERY_ATTEMPTS);

    let final_retry = deliveries::retry(
        &app,
        RetryInput {
            company_id: company,
            delivery_id: final_claim[0].id,
            lease_token: final_claim[0].lease_token,
            error_code: "delivery.upstream_timeout".into(),
            backoff_ms: None,
        },
    )
    .await
    .unwrap();
    assert_eq!(
        final_retry,
        RetryOutcome {
            delivery_id: retry_d.id,
            company_id: company,
            attempts: MAX_DELIVERY_ATTEMPTS,
            quarantined: true,
            backoff_ms: 0,
        }
    );

    // Each successful action recorded one audit entry.
    let audit_actions: Vec<String> =
        sqlx::query_scalar("SELECT action FROM audit_entry ORDER BY at, id")
            .fetch_all(&pool)
            .await
            .unwrap();
    assert_eq!(
        audit_actions,
        vec![
            "core.event_fan_out",
            "core.event_delivery_claim",
            "core.event_delivery_claim",
            "core.event_receipt_record",
            "core.event_delivery_ack",
            "core.event_delivery_quarantine",
            "core.event_delivery_retry",
            "core.event_delivery_claim",
            "core.event_delivery_retry",
        ]
    );
}

#[sqlx::test(migrations = "../../migrations/core")]
async fn crash_after_effect_duplicate_receipt_two_consumers_and_consumer_authority(pool: PgPool) {
    fixture(&pool).await;
    seed_foreign_company(&pool).await;
    let company = company_id(&pool).await;

    sqlx::raw_sql(
        "INSERT INTO plugin_state (id,created_by,plugin,enabled)
         VALUES (gen_random_uuid(),'00000000-0000-0000-0000-000000000001','leads',true)",
    )
    .execute(&pool)
    .await
    .unwrap();
    sqlx::raw_sql(
        "CREATE TABLE test_consumer_effect (key text PRIMARY KEY, count bigint NOT NULL);
         GRANT SELECT, INSERT, UPDATE ON test_consumer_effect TO app;",
    )
    .execute(&pool)
    .await
    .unwrap();

    let subject_1 = Uuid::now_v7();
    let _ev_1 = insert_event(
        &pool,
        ACTOR,
        "whatsapp.message_received",
        subject_1,
        json!({}),
    )
    .await;

    let app = as_app(&pool).await;
    let session_ctx = Ctx {
        pool: &app,
        session_hash: &[1; 32],
    };

    // Fan out with two independent subscribers (`leads` real plugin + `core_obs` synthetic observer).
    fan_out_synthetic(
        &app,
        company,
        vec![
            Subscriber::synthetic("leads", "leads", ["whatsapp.message_received"]).unwrap(),
            Subscriber::synthetic("core_obs", "core", ["whatsapp.message_received"]).unwrap(),
        ],
        None,
    )
    .await
    .unwrap();

    let claimed = claim_synthetic(
        &app,
        ClaimInput {
            company_id: company,
            subscribers: None,
            limit: Some(2),
            lease_ttl_ms: Some(60_000),
        },
    )
    .await
    .unwrap();
    assert_eq!(claimed.len(), 2);
    let leads_d = claimed
        .iter()
        .find(|d| d.subscriber == "leads")
        .unwrap()
        .clone();
    let obs_d = claimed
        .iter()
        .find(|d| d.subscriber == "core_obs")
        .unwrap()
        .clone();

    // 1. Narrow authority isolation:
    // Session (even superadmin) cannot call EventConsumer or EventWorker actions.
    sqlx::raw_sql("UPDATE role SET superadmin=true")
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(
        run::<EventReceiptRecord>(
            &session_ctx,
            ReceiptRecordInput {
                action: "leads.handle_whatsapp".into(),
                subject: subject_1,
                result: json!({}),
            },
        )
        .await,
        Err(ActionError::Denied)
    );
    assert_eq!(
        run::<EventDeliveryAck>(
            &session_ctx,
            AckInput {
                company_id: company,
                delivery_id: leads_d.id,
                lease_token: leads_d.lease_token,
            },
        )
        .await,
        Err(ActionError::Denied)
    );
    assert_eq!(
        run::<EventDeliveryRetry>(
            &session_ctx,
            RetryInput {
                company_id: company,
                delivery_id: leads_d.id,
                lease_token: leads_d.lease_token,
                error_code: "delivery.transient_failure".into(),
                backoff_ms: None,
            },
        )
        .await,
        Err(ActionError::Denied)
    );
    assert_eq!(
        run::<EventDeliveryQuarantine>(
            &session_ctx,
            QuarantineInput {
                company_id: company,
                delivery_id: leads_d.id,
                lease_token: leads_d.lease_token,
                error_code: ERROR_POISON_EVENT.into(),
            },
        )
        .await,
        Err(ActionError::Denied)
    );
    // Consumer authority cannot invoke Session or EventWorker actions.
    assert_eq!(
        run_consumer::<EventDeliveryReplay>(
            &app,
            &leads_d.lease(),
            ReplayInput {
                delivery_id: leads_d.id,
            },
        )
        .await,
        Err(ActionError::Denied)
    );
    assert_eq!(
        run_consumer::<EventDeliveryAck>(
            &app,
            &leads_d.lease(),
            AckInput {
                company_id: company,
                delivery_id: leads_d.id,
                lease_token: leads_d.lease_token,
            },
        )
        .await,
        Err(ActionError::Denied)
    );
    // EventWorker cannot invoke EventConsumer actions.
    assert_eq!(
        dispatch::<EventReceiptRecord>(
            &app,
            Authority::EventWorker,
            ReceiptRecordInput {
                action: "leads.handle_whatsapp".into(),
                subject: subject_1,
                result: json!({}),
            },
        )
        .await,
        Err(ActionError::Denied)
    );
    // Action belonging to another plugin (`my_work.x`) is refused on `leads` lease.
    assert_eq!(
        deliveries::record_receipt(
            &app,
            &leads_d.lease(),
            ReceiptRecordInput {
                action: "my_work.tamper".into(),
                subject: subject_1,
                result: json!({}),
            },
        )
        .await,
        Err(ActionError::Denied)
    );

    // 2. Crash after effect before ack:
    // Consumer `core_obs` commits its domain effect + receipt + event + audit, then "crashes"
    // before calling `ack`.
    let first_effect = run_consumer::<TestConsumerEffect>(
        &app,
        &obs_d.lease(),
        TestEffectInput {
            setting_key: "test.consumer_counter".into(),
            subject: subject_1,
        },
    )
    .await
    .unwrap();
    assert_eq!(
        first_effect,
        TestEffectOutput {
            applied: true,
            duplicate: false,
            effect_count: 1,
        }
    );

    // Also consumer `leads` records its own independent receipt for the same event_id.
    let leads_receipt = deliveries::record_receipt(
        &app,
        &leads_d.lease(),
        ReceiptRecordInput {
            action: "leads.handle_whatsapp".into(),
            subject: subject_1,
            result: json!({"accepted": true}),
        },
    )
    .await
    .unwrap();
    assert!(!leads_receipt.duplicate);
    deliveries::ack(
        &app,
        AckInput {
            company_id: company,
            delivery_id: leads_d.id,
            lease_token: leads_d.lease_token,
        },
    )
    .await
    .unwrap();

    // Explicitly expire `core_obs` lease (simulating worker crash before ack).
    sqlx::query(
        "UPDATE event_delivery
         SET lease_expires_at = clock_timestamp() - interval '1 second'
         WHERE id = $1",
    )
    .bind(obs_d.id)
    .execute(&pool)
    .await
    .unwrap();

    // Stale lease is refused by `run_consumer`.
    assert_eq!(
        run_consumer::<TestConsumerEffect>(
            &app,
            &obs_d.lease(),
            TestEffectInput {
                setting_key: "test.consumer_counter".into(),
                subject: subject_1,
            },
        )
        .await,
        Err(ActionError::Conflict)
    );

    // Forged foreign-company lease is refused.
    let mut forged = obs_d.clone();
    forged.company_id = FOREIGN_COMPANY;
    assert_eq!(
        run_consumer::<TestConsumerEffect>(
            &app,
            &forged.lease(),
            TestEffectInput {
                setting_key: "test.consumer_counter".into(),
                subject: subject_1,
            },
        )
        .await,
        Err(ActionError::Denied)
    );

    // New worker reclaims `core_obs` delivery under a fresh lease token.
    let reclaimed = claim_synthetic(
        &app,
        ClaimInput {
            company_id: company,
            subscribers: Some(vec!["core_obs".into()]),
            limit: Some(1),
            lease_ttl_ms: Some(60_000),
        },
    )
    .await
    .unwrap();
    assert_eq!(reclaimed.len(), 1);
    assert_ne!(reclaimed[0].lease_token, obs_d.lease_token);
    assert_eq!(reclaimed[0].attempts, 2);

    // Re-running effect action returns prior result without incrementing effect_count or adding events!
    let events_before_replay_effect: i64 = sqlx::query_scalar("SELECT count(*) FROM event")
        .fetch_one(&pool)
        .await
        .unwrap();
    let second_effect = run_consumer::<TestConsumerEffect>(
        &app,
        &reclaimed[0].lease(),
        TestEffectInput {
            setting_key: "test.consumer_counter".into(),
            subject: subject_1,
        },
    )
    .await
    .unwrap();
    assert_eq!(
        second_effect,
        TestEffectOutput {
            applied: true,
            duplicate: true,
            effect_count: 1,
        }
    );
    let events_after_replay_effect: i64 = sqlx::query_scalar("SELECT count(*) FROM event")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(events_after_replay_effect, events_before_replay_effect);

    let stored_count: i64 = sqlx::query_scalar(
        "SELECT count FROM test_consumer_effect WHERE key='test.consumer_counter'",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(stored_count, 1);

    // Acknowledge with the new lease token completes delivery.
    deliveries::ack(
        &app,
        AckInput {
            company_id: company,
            delivery_id: reclaimed[0].id,
            lease_token: reclaimed[0].lease_token,
        },
    )
    .await
    .unwrap();

    // Disabled plugin check at consumer dispatch time.
    let ev_2 = insert_event(
        &pool,
        ACTOR,
        "whatsapp.message_received",
        Uuid::now_v7(),
        json!({}),
    )
    .await;
    fan_out_synthetic(
        &app,
        company,
        vec![Subscriber::synthetic("leads", "leads", ["whatsapp.message_received"]).unwrap()],
        None,
    )
    .await
    .unwrap();
    let claimed_2 = deliveries::claim(
        &app,
        ClaimInput {
            company_id: company,
            subscribers: Some(vec!["leads".into()]),
            limit: Some(1),
            lease_ttl_ms: Some(60_000),
        },
    )
    .await
    .unwrap();
    assert_eq!(claimed_2.len(), 1);
    assert_eq!(claimed_2[0].event_id, ev_2);
    sqlx::raw_sql("UPDATE plugin_state SET enabled=false WHERE plugin='leads'")
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(
        deliveries::record_receipt(
            &app,
            &claimed_2[0].lease(),
            ReceiptRecordInput {
                action: "leads.handle_whatsapp".into(),
                subject: ev_2,
                result: json!({}),
            },
        )
        .await,
        Err(ActionError::PluginDisabled)
    );
}

#[sqlx::test(migrations = "../../migrations/core")]
async fn authorised_replay_checks_permission_scope_company_and_status(pool: PgPool) {
    fixture(&pool).await;
    seed_foreign_company(&pool).await;
    let company = company_id(&pool).await;

    // Set up session for TARGET (actor 2) and FOREIGN_PERSON (actor 3 = token 03..).
    sqlx::raw_sql(
        "INSERT INTO role (id,created_by,name) VALUES
            ('00000000-0000-7000-8000-000000003001','00000000-0000-0000-0000-000000000001','TeamAdmin'),
            ('00000000-0000-7000-8000-000000003002','00000000-0000-0000-0000-000000000001','AllAdmin'),
            ('00000000-0000-7000-8000-000000003003','00000000-0000-7000-8000-000000002002','ForeignAllAdmin');
         INSERT INTO role_grant (id,created_by,role_id,capability,scope) VALUES
            (gen_random_uuid(),'00000000-0000-0000-0000-000000000001','00000000-0000-7000-8000-000000003001','admin.settings','team'),
            (gen_random_uuid(),'00000000-0000-0000-0000-000000000001','00000000-0000-7000-8000-000000003002','admin.settings','all'),
            (gen_random_uuid(),'00000000-0000-7000-8000-000000002002','00000000-0000-7000-8000-000000003003','admin.settings','all');
         INSERT INTO person_role (id,created_by,person_id,role_id) VALUES
            (gen_random_uuid(),'00000000-0000-0000-0000-000000000001','00000000-0000-0000-0000-000000000002','00000000-0000-7000-8000-000000003001'),
            (gen_random_uuid(),'00000000-0000-7000-8000-000000002002','00000000-0000-7000-8000-000000002002','00000000-0000-7000-8000-000000003003');
         INSERT INTO session (id,created_by,person_id,token_hash,expires_at) VALUES
            (gen_random_uuid(),'00000000-0000-7000-8000-000000002002','00000000-0000-7000-8000-000000002002',decode(repeat('04',32),'hex'),now()+interval '1 hour');",
    )
    .execute(&pool)
    .await
    .unwrap();

    let ev_q = insert_event(&pool, ACTOR, "task.updated", Uuid::now_v7(), json!({})).await;
    let ev_p = insert_event(&pool, ACTOR, "task.updated", Uuid::now_v7(), json!({})).await;

    let app = as_app(&pool).await;
    fan_out_synthetic(
        &app,
        company,
        vec![Subscriber::synthetic("core_proj", "core", ["task.updated"]).unwrap()],
        None,
    )
    .await
    .unwrap();
    let claimed = deliveries::claim(
        &app,
        ClaimInput {
            company_id: company,
            subscribers: None,
            limit: Some(2),
            lease_ttl_ms: Some(60_000),
        },
    )
    .await
    .unwrap();
    let q_id = claimed.iter().find(|d| d.event_id == ev_q).unwrap().id;
    let q_tok = claimed
        .iter()
        .find(|d| d.event_id == ev_q)
        .unwrap()
        .lease_token;
    let p_id = claimed.iter().find(|d| d.event_id == ev_p).unwrap().id;

    deliveries::quarantine(
        &app,
        QuarantineInput {
            company_id: company,
            delivery_id: q_id,
            lease_token: q_tok,
            error_code: ERROR_POISON_EVENT.into(),
        },
    )
    .await
    .unwrap();

    let no_grant_ctx = Ctx {
        pool: &app,
        session_hash: &[1; 32],
    };
    let team_ctx = Ctx {
        pool: &app,
        session_hash: &[2; 32],
    };
    let foreign_ctx = Ctx {
        pool: &app,
        session_hash: &[4; 32],
    };

    let before_refusals = counts(&pool).await;
    // 1. Missing capability refused.
    assert_eq!(
        deliveries::replay(&no_grant_ctx, ReplayInput { delivery_id: q_id }).await,
        Err(ActionError::Denied)
    );
    // 2. Non-All scope (`team`) refused.
    assert_eq!(
        deliveries::replay(&team_ctx, ReplayInput { delivery_id: q_id }).await,
        Err(ActionError::Denied)
    );
    // 3. Foreign company All-scope admin refused.
    assert_eq!(
        deliveries::replay(&foreign_ctx, ReplayInput { delivery_id: q_id }).await,
        Err(ActionError::Denied)
    );
    // 4. Grant ACTOR `admin.settings` All, test invalid / missing / non-quarantined refusals.
    sqlx::raw_sql(
        "INSERT INTO person_role (id,created_by,person_id,role_id)
         VALUES (gen_random_uuid(),'00000000-0000-0000-0000-000000000001','00000000-0000-0000-0000-000000000001','00000000-0000-7000-8000-000000003002')",
    )
    .execute(&pool)
    .await
    .unwrap();
    assert_eq!(
        deliveries::replay(
            &no_grant_ctx,
            ReplayInput {
                delivery_id: Uuid::nil()
            },
        )
        .await,
        Err(ActionError::Invalid)
    );
    assert_eq!(
        deliveries::replay(
            &no_grant_ctx,
            ReplayInput {
                delivery_id: Uuid::now_v7()
            },
        )
        .await,
        Err(ActionError::NotFound)
    );
    assert_eq!(
        deliveries::replay(&no_grant_ctx, ReplayInput { delivery_id: p_id }).await,
        Err(ActionError::Conflict)
    );

    let q_still: (String, Option<String>) =
        sqlx::query_as("SELECT status, error_code FROM event_delivery WHERE id=$1")
            .bind(q_id)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(
        q_still,
        ("quarantined".into(), Some(ERROR_POISON_EVENT.into()))
    );
    assert_eq!(counts(&pool).await, before_refusals);

    // 5. Authorised All-scope company admin replays the quarantined delivery.
    let replayed = deliveries::replay(&no_grant_ctx, ReplayInput { delivery_id: q_id })
        .await
        .unwrap();
    assert_eq!(
        replayed,
        ReplayOutcome {
            delivery_id: q_id,
            company_id: company,
            status: "pending".into(),
        }
    );
    let q_after: (String, i16, Option<String>, bool, bool) = sqlx::query_as(
        "SELECT status, attempts, error_code, quarantined_at IS NULL, lease_token IS NULL
         FROM event_delivery WHERE id=$1",
    )
    .bind(q_id)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(q_after, ("pending".into(), 0, None, true, true));

    // Replaying an already-pending delivery is refused as Conflict.
    assert_eq!(
        deliveries::replay(&no_grant_ctx, ReplayInput { delivery_id: q_id }).await,
        Err(ActionError::Conflict)
    );

    // Exactly one person audit entry for the replay, and zero extra events.
    let replay_audits: Vec<(String, String, Option<Uuid>, Uuid)> = sqlx::query_as(
        "SELECT action, actor_kind, actor, subject FROM audit_entry WHERE action='core.event_delivery_replay'",
    )
    .fetch_all(&pool)
    .await
    .unwrap();
    assert_eq!(
        replay_audits,
        vec![(
            "core.event_delivery_replay".into(),
            "person".into(),
            Some(ACTOR),
            q_id,
        )]
    );
    assert_eq!(counts(&pool).await.2, before_refusals.2);
}

#[sqlx::test(migrations = "../../migrations/core")]
async fn ack_requires_matching_company_event_subscriber_receipt_and_preserves_duplicate_recovery(
    pool: PgPool,
) {
    fixture(&pool).await;
    seed_foreign_company(&pool).await;
    let company = company_id(&pool).await;
    sqlx::raw_sql(
        "INSERT INTO plugin_state (id,created_by,plugin,enabled)
         VALUES (gen_random_uuid(),'00000000-0000-0000-0000-000000000001','leads',true)",
    )
    .execute(&pool)
    .await
    .unwrap();

    let ev_1 = insert_event(
        &pool,
        ACTOR,
        "whatsapp.message_received",
        Uuid::now_v7(),
        json!({}),
    )
    .await;
    let ev_2 = insert_event(
        &pool,
        ACTOR,
        "whatsapp.message_received",
        Uuid::now_v7(),
        json!({}),
    )
    .await;

    let app = as_app(&pool).await;
    fan_out_synthetic(
        &app,
        company,
        vec![
            Subscriber::synthetic("leads", "leads", ["whatsapp.message_received"]).unwrap(),
            Subscriber::synthetic("core_obs", "core", ["whatsapp.message_received"]).unwrap(),
        ],
        None,
    )
    .await
    .unwrap();

    let claimed = claim_synthetic(
        &app,
        ClaimInput {
            company_id: company,
            subscribers: None,
            limit: Some(4),
            lease_ttl_ms: Some(60_000),
        },
    )
    .await
    .unwrap();
    let leads_ev1 = claimed
        .iter()
        .find(|d| d.event_id == ev_1 && d.subscriber == "leads")
        .unwrap()
        .clone();
    let obs_ev1 = claimed
        .iter()
        .find(|d| d.event_id == ev_1 && d.subscriber == "core_obs")
        .unwrap()
        .clone();
    let leads_ev2 = claimed
        .iter()
        .find(|d| d.event_id == ev_2 && d.subscriber == "leads")
        .unwrap()
        .clone();

    // 1. Missing receipt: ack is refused without marking delivered or writing events/audits.
    let before_missing = counts(&pool).await;
    assert_eq!(
        deliveries::ack(
            &app,
            AckInput {
                company_id: company,
                delivery_id: leads_ev1.id,
                lease_token: leads_ev1.lease_token,
            },
        )
        .await,
        Err(ActionError::NotFound)
    );
    let status_after_missing: String =
        sqlx::query_scalar("SELECT status FROM event_delivery WHERE id=$1")
            .bind(leads_ev1.id)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(status_after_missing, "pending");
    assert_eq!(counts(&pool).await, before_missing);

    // 2. Mismatched subscriber on same event, or mismatched event on same subscriber: refused.
    deliveries::record_receipt(
        &app,
        &obs_ev1.lease(),
        ReceiptRecordInput {
            action: "core.observe".into(),
            subject: ev_1,
            result: json!({}),
        },
    )
    .await
    .unwrap();
    deliveries::record_receipt(
        &app,
        &leads_ev2.lease(),
        ReceiptRecordInput {
            action: "leads.ingest_whatsapp".into(),
            subject: ev_2,
            result: json!({}),
        },
    )
    .await
    .unwrap();

    let before_mismatch = counts(&pool).await;
    assert_eq!(
        deliveries::ack(
            &app,
            AckInput {
                company_id: company,
                delivery_id: leads_ev1.id,
                lease_token: leads_ev1.lease_token,
            },
        )
        .await,
        Err(ActionError::NotFound)
    );
    assert_eq!(counts(&pool).await, before_mismatch);

    // 3. Mismatched company on receipt row: refused with Denied.
    let mut tx = pool.begin().await.unwrap();
    sqlx::query(
        "INSERT INTO event_receipt (id, created_by, company_id, event_id, subscriber, delivery_id, action, subject, result)
         VALUES ($1,$2,$3,$4,'leads',$5,'leads.ingest_whatsapp',$4,'{}')",
    )
    .bind(Uuid::now_v7())
    .bind(ACTOR)
    .bind(FOREIGN_COMPANY)
    .bind(ev_1)
    .bind(leads_ev1.id)
    .execute(&mut *tx)
    .await
    .unwrap();
    tx.commit().await.unwrap();

    let before_company_mismatch = counts(&pool).await;
    assert_eq!(
        deliveries::ack(
            &app,
            AckInput {
                company_id: company,
                delivery_id: leads_ev1.id,
                lease_token: leads_ev1.lease_token,
            },
        )
        .await,
        Err(ActionError::Denied)
    );
    assert_eq!(counts(&pool).await, before_company_mismatch);

    // Clean up mismatched receipt row via superuser and record genuine receipt on ev_1/leads.
    sqlx::raw_sql("ALTER TABLE event_receipt DISABLE TRIGGER event_receipt_append_only")
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query("DELETE FROM event_receipt WHERE event_id=$1 AND subscriber='leads'")
        .bind(ev_1)
        .execute(&pool)
        .await
        .unwrap();
    sqlx::raw_sql("ALTER TABLE event_receipt ENABLE TRIGGER event_receipt_append_only")
        .execute(&pool)
        .await
        .unwrap();

    let first_r = deliveries::record_receipt(
        &app,
        &leads_ev1.lease(),
        ReceiptRecordInput {
            action: "leads.ingest_whatsapp".into(),
            subject: ev_1,
            result: json!({"ok": true}),
        },
    )
    .await
    .unwrap();
    assert!(!first_r.duplicate);

    // Duplicate receipt check returns prior result and ack succeeds with matching receipt.
    let dup_r = deliveries::record_receipt(
        &app,
        &leads_ev1.lease(),
        ReceiptRecordInput {
            action: "leads.ingest_whatsapp".into(),
            subject: ev_1,
            result: json!({"ok": false}),
        },
    )
    .await
    .unwrap();
    assert!(dup_r.duplicate);
    assert_eq!(dup_r.result, json!({"ok": true}));

    let acked = deliveries::ack(
        &app,
        AckInput {
            company_id: company,
            delivery_id: leads_ev1.id,
            lease_token: leads_ev1.lease_token,
        },
    )
    .await
    .unwrap();
    assert!(acked.delivered);
}

#[sqlx::test(migrations = "../../migrations/core")]
async fn defer_disabled_refunds_attempt_without_quarantine_and_refuses_enabled_or_session(
    pool: PgPool,
) {
    fixture(&pool).await;
    let company = company_id(&pool).await;
    sqlx::raw_sql(
        "INSERT INTO plugin_state (id,created_by,plugin,enabled)
         VALUES (gen_random_uuid(),'00000000-0000-0000-0000-000000000001','leads',true);
         UPDATE role SET superadmin=true;",
    )
    .execute(&pool)
    .await
    .unwrap();

    let ev = insert_event(
        &pool,
        ACTOR,
        "whatsapp.message_received",
        Uuid::now_v7(),
        json!({}),
    )
    .await;
    let app = as_app(&pool).await;
    fan_out_synthetic(
        &app,
        company,
        vec![Subscriber::synthetic("leads", "leads", ["whatsapp.message_received"]).unwrap()],
        None,
    )
    .await
    .unwrap();
    sqlx::query("UPDATE event_delivery SET attempts=7 WHERE event_id=$1")
        .bind(ev)
        .execute(&pool)
        .await
        .unwrap();

    let claimed = deliveries::claim(
        &app,
        ClaimInput {
            company_id: company,
            subscribers: Some(vec!["leads".into()]),
            limit: Some(1),
            lease_ttl_ms: Some(60_000),
        },
    )
    .await
    .unwrap();
    assert_eq!(claimed[0].attempts, 8);

    // Session (even superadmin) cannot call EventDeliveryDeferDisabled.
    let session_ctx = Ctx {
        pool: &app,
        session_hash: &[1; 32],
    };
    assert_eq!(
        run::<EventDeliveryDeferDisabled>(
            &session_ctx,
            DeferDisabledInput {
                company_id: company,
                delivery_id: claimed[0].id,
                lease_token: claimed[0].lease_token,
            },
        )
        .await,
        Err(ActionError::Denied)
    );

    // Enabled plugin cannot refund an attempt via defer_disabled.
    let before_enabled = counts(&pool).await;
    assert_eq!(
        deliveries::defer_disabled(
            &app,
            DeferDisabledInput {
                company_id: company,
                delivery_id: claimed[0].id,
                lease_token: claimed[0].lease_token,
            },
        )
        .await,
        Err(ActionError::Conflict)
    );
    assert_eq!(counts(&pool).await, before_enabled);

    // Once disabled, defer_disabled refunds attempt 8 -> 7 and keeps delivery pending.
    sqlx::raw_sql("UPDATE plugin_state SET enabled=false WHERE plugin='leads'")
        .execute(&pool)
        .await
        .unwrap();
    let deferred = deliveries::defer_disabled(
        &app,
        DeferDisabledInput {
            company_id: company,
            delivery_id: claimed[0].id,
            lease_token: claimed[0].lease_token,
        },
    )
    .await
    .unwrap();
    assert_eq!(
        deferred,
        DeferDisabledOutcome {
            delivery_id: claimed[0].id,
            company_id: company,
            attempts: 7,
        }
    );
    let row: (String, i16, Option<Uuid>, bool) = sqlx::query_as(
        "SELECT status, attempts, lease_token, quarantined_at IS NULL
         FROM event_delivery WHERE id=$1",
    )
    .bind(claimed[0].id)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(row, ("pending".into(), 7, None, true));
}

async fn run_authorized_read(
    pool: &PgPool,
    lease: &deliveries::ConsumerLease,
    reader_plugin: &str,
) -> Result<LeasedEventReference, ActionError> {
    let mut tx = pool.begin().await.unwrap();
    let res = authorize_consumer_read(lease, reader_plugin, &mut tx).await;
    if res.is_ok() {
        tx.commit().await.unwrap();
    } else {
        tx.rollback().await.unwrap();
    }
    res
}

#[sqlx::test(migrations = "../../migrations/core")]
async fn authorized_consumer_read_verifies_lease_stored_event_registration_switches_and_grants(
    pool: PgPool,
) {
    fixture(&pool).await;
    seed_foreign_company(&pool).await;
    let company = company_id(&pool).await;

    sqlx::raw_sql(
        "INSERT INTO plugin_state (id,created_by,plugin,enabled) VALUES
            (gen_random_uuid(),'00000000-0000-0000-0000-000000000001','leads',true),
            (gen_random_uuid(),'00000000-0000-0000-0000-000000000001','whatsapp',true),
            (gen_random_uuid(),'00000000-0000-0000-0000-000000000001','projects',true)",
    )
    .execute(&pool)
    .await
    .unwrap();

    let subject_1 = Uuid::now_v7();
    let subject_2 = Uuid::now_v7();
    let ev_1 = insert_event(
        &pool,
        ACTOR,
        "whatsapp.message_received",
        subject_1,
        json!({}),
    )
    .await;
    let ev_2 = insert_event(
        &pool,
        ACTOR,
        "whatsapp.message_received",
        subject_2,
        json!({}),
    )
    .await;
    let ev_foreign = insert_event(
        &pool,
        FOREIGN_PERSON,
        "whatsapp.message_received",
        Uuid::now_v7(),
        json!({}),
    )
    .await;

    let app = as_app(&pool).await;
    deliveries::fan_out(
        &app,
        FanOutInput {
            company_id: company,
            limit: None,
        },
    )
    .await
    .unwrap();

    let claimed = deliveries::claim(
        &app,
        ClaimInput {
            company_id: company,
            subscribers: Some(vec!["leads".into()]),
            limit: Some(10),
            lease_ttl_ms: Some(60_000),
        },
    )
    .await
    .unwrap();
    assert_eq!(claimed.len(), 2);
    let d1 = claimed.iter().find(|d| d.event_id == ev_1).unwrap().clone();
    let d2 = claimed.iter().find(|d| d.event_id == ev_2).unwrap().clone();

    let before_reads = counts(&pool).await;
    let deliveries_before: i64 = sqlx::query_scalar("SELECT count(*) FROM event_delivery")
        .fetch_one(&pool)
        .await
        .unwrap();
    let receipts_before: i64 = sqlx::query_scalar("SELECT count(*) FROM event_receipt")
        .fetch_one(&pool)
        .await
        .unwrap();

    // 1. Valid live lease derives subject and kind from stored event inside caller tx under deployed `app` grants
    //    when the reader plugin (`whatsapp`) publishes the stored event kind.
    let verified = run_authorized_read(&app, &d1.lease(), "whatsapp")
        .await
        .unwrap();
    assert_eq!(
        verified,
        LeasedEventReference {
            company_id: company,
            delivery_id: d1.id,
            event_id: ev_1,
            kind: "whatsapp.message_received".into(),
            subject: subject_1,
        }
    );

    // 1b. A reader plugin that does not publish the stored event kind (`projects` enabled) is refused with no effects.
    assert_eq!(
        run_authorized_read(&app, &d1.lease(), "projects").await,
        Err(ActionError::Denied)
    );
    assert_eq!(counts(&pool).await, before_reads);
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT count(*) FROM event_delivery")
            .fetch_one(&pool)
            .await
            .unwrap(),
        deliveries_before
    );
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT count(*) FROM event_receipt")
            .fetch_one(&pool)
            .await
            .unwrap(),
        receipts_before
    );

    // 2. Subject substitution on caller-controlled ClaimedDelivery fields is ignored; stored event wins.
    let mut caller_substituted = d1.clone();
    caller_substituted.subject = Uuid::now_v7();
    caller_substituted.kind = "task.updated".into();
    let verified_after_sub = run_authorized_read(&app, &caller_substituted.lease(), "whatsapp")
        .await
        .unwrap();
    assert_eq!(verified_after_sub.subject, subject_1);
    assert_eq!(verified_after_sub.kind, "whatsapp.message_received");

    // 3. Event ID / subscriber / plugin substitution on the lease handle is refused.
    let mut swapped_event = d1.clone();
    swapped_event.event_id = ev_2;
    assert_eq!(
        run_authorized_read(&app, &swapped_event.lease(), "whatsapp").await,
        Err(ActionError::Denied)
    );
    let mut swapped_sub = d1.clone();
    swapped_sub.subscriber = "my_work".into();
    assert_eq!(
        run_authorized_read(&app, &swapped_sub.lease(), "whatsapp").await,
        Err(ActionError::Denied)
    );
    let mut swapped_plugin = d1.clone();
    swapped_plugin.plugin = "projects".into();
    assert_eq!(
        run_authorized_read(&app, &swapped_plugin.lease(), "whatsapp").await,
        Err(ActionError::Denied)
    );

    // 4. Mismatched lease token, nil token, and missing delivery are refused.
    let mut mismatched_token = d1.clone();
    mismatched_token.lease_token = Uuid::now_v7();
    assert_eq!(
        run_authorized_read(&app, &mismatched_token.lease(), "whatsapp").await,
        Err(ActionError::Conflict)
    );
    let mut nil_token = d1.clone();
    nil_token.lease_token = Uuid::nil();
    assert_eq!(
        run_authorized_read(&app, &nil_token.lease(), "whatsapp").await,
        Err(ActionError::Invalid)
    );
    let mut missing_delivery = d1.clone();
    missing_delivery.id = Uuid::now_v7();
    assert_eq!(
        run_authorized_read(&app, &missing_delivery.lease(), "whatsapp").await,
        Err(ActionError::NotFound)
    );

    // 5. Foreign company, unknown company, and cross-company event are refused.
    let mut foreign_company = d1.clone();
    foreign_company.company_id = FOREIGN_COMPANY;
    assert_eq!(
        run_authorized_read(&app, &foreign_company.lease(), "whatsapp").await,
        Err(ActionError::Denied)
    );
    let mut unknown_company = d1.clone();
    unknown_company.company_id = Uuid::now_v7();
    assert_eq!(
        run_authorized_read(&app, &unknown_company.lease(), "whatsapp").await,
        Err(ActionError::Denied)
    );

    let cross_delivery = Uuid::now_v7();
    let cross_token = Uuid::now_v7();
    sqlx::query(
        "INSERT INTO event_delivery
            (id, created_by, company_id, event_id, subscriber, plugin, lease_token, lease_expires_at, attempts)
         VALUES ($1,$2,$3,$4,'leads','leads',$5,clock_timestamp()+interval '60 seconds',1)",
    )
    .bind(cross_delivery)
    .bind(ACTOR)
    .bind(company)
    .bind(ev_foreign)
    .bind(cross_token)
    .execute(&pool)
    .await
    .unwrap();
    let cross_lease = ClaimedDelivery {
        id: cross_delivery,
        company_id: company,
        event_id: ev_foreign,
        kind: "whatsapp.message_received".into(),
        subject: Uuid::now_v7(),
        subscriber: "leads".into(),
        plugin: "leads".into(),
        attempts: 1,
        lease_token: cross_token,
        lease_expires_at: String::new(),
    }
    .lease();
    assert_eq!(
        run_authorized_read(&app, &cross_lease, "whatsapp").await,
        Err(ActionError::Denied)
    );

    // 6. Invalid, unregistered (`core` or unknown), and unsubscribed/published event kinds are refused (no bypass).
    for bad_reader in ["", "Bad_Plugin"] {
        assert_eq!(
            run_authorized_read(&app, &d1.lease(), bad_reader).await,
            Err(ActionError::Invalid)
        );
    }
    for unregistered_reader in ["core", "unknown_plugin"] {
        assert_eq!(
            run_authorized_read(&app, &d1.lease(), unregistered_reader).await,
            Err(ActionError::Denied)
        );
    }

    for (sub, plugin_name, kind, payload, reader) in [
        (
            "core_obs",
            "core",
            "whatsapp.message_received",
            json!({}),
            "whatsapp",
        ),
        (
            "payroll",
            "payroll",
            "task.updated",
            json!({"version": 1, "company_id": company, "revision": 1}),
            "projects",
        ),
        ("leads", "leads", "lead.created", json!({}), "leads"),
    ] {
        let ev_bad = insert_event(&pool, ACTOR, kind, Uuid::now_v7(), payload).await;
        let del_bad = Uuid::now_v7();
        let tok_bad = Uuid::now_v7();
        sqlx::query(
            "INSERT INTO event_delivery
                (id, created_by, company_id, event_id, subscriber, plugin, lease_token, lease_expires_at, attempts)
             VALUES ($1,$2,$3,$4,$5,$6,$7,clock_timestamp()+interval '60 seconds',1)",
        )
        .bind(del_bad)
        .bind(ACTOR)
        .bind(company)
        .bind(ev_bad)
        .bind(sub)
        .bind(plugin_name)
        .bind(tok_bad)
        .execute(&pool)
        .await
        .unwrap();
        let bad_lease = ClaimedDelivery {
            id: del_bad,
            company_id: company,
            event_id: ev_bad,
            kind: kind.into(),
            subject: Uuid::now_v7(),
            subscriber: sub.into(),
            plugin: plugin_name.into(),
            attempts: 1,
            lease_token: tok_bad,
            lease_expires_at: String::new(),
        }
        .lease();
        assert_eq!(
            run_authorized_read(&app, &bad_lease, reader).await,
            Err(ActionError::Denied)
        );
    }

    // 7. Disabled subscriber plugin (`leads`) or disabled publisher/reader plugin (`whatsapp`) returns PluginDisabled.
    sqlx::raw_sql("UPDATE plugin_state SET enabled=false WHERE plugin='leads'")
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(
        run_authorized_read(&app, &d1.lease(), "whatsapp").await,
        Err(ActionError::PluginDisabled)
    );
    sqlx::raw_sql(
        "UPDATE plugin_state SET enabled=true WHERE plugin='leads';
         UPDATE plugin_state SET enabled=false WHERE plugin='whatsapp';",
    )
    .execute(&pool)
    .await
    .unwrap();
    assert_eq!(
        run_authorized_read(&app, &d1.lease(), "whatsapp").await,
        Err(ActionError::PluginDisabled)
    );
    sqlx::raw_sql("UPDATE plugin_state SET enabled=true WHERE plugin='whatsapp'")
        .execute(&pool)
        .await
        .unwrap();

    // 8. Expired, delivered, and quarantined leases are refused with Conflict.
    sqlx::query(
        "UPDATE event_delivery
         SET lease_expires_at = clock_timestamp() - interval '1 second'
         WHERE id = ANY($1)",
    )
    .bind(&[d1.id, d2.id][..])
    .execute(&pool)
    .await
    .unwrap();
    assert_eq!(
        run_authorized_read(&app, &d1.lease(), "whatsapp").await,
        Err(ActionError::Conflict)
    );
    assert_eq!(
        run_authorized_read(&app, &d2.lease(), "whatsapp").await,
        Err(ActionError::Conflict)
    );

    // Zero events or audits were created by any of the read checks above.
    let after_reads = counts(&pool).await;
    assert_eq!(after_reads.3, before_reads.3);

    // Reclaim, verify delivered and quarantined states are refused.
    let reclaimed = deliveries::claim(
        &app,
        ClaimInput {
            company_id: company,
            subscribers: Some(vec!["leads".into()]),
            limit: Some(10),
            lease_ttl_ms: Some(60_000),
        },
    )
    .await
    .unwrap();
    assert_eq!(reclaimed.len(), 2);
    let r1 = reclaimed
        .iter()
        .find(|d| d.event_id == ev_1)
        .unwrap()
        .clone();
    let r2 = reclaimed
        .iter()
        .find(|d| d.event_id == ev_2)
        .unwrap()
        .clone();

    assert_eq!(
        run_authorized_read(&app, &r1.lease(), "whatsapp")
            .await
            .unwrap()
            .subject,
        subject_1
    );

    deliveries::record_receipt(
        &app,
        &r1.lease(),
        ReceiptRecordInput {
            action: "leads.handle_whatsapp".into(),
            subject: subject_1,
            result: json!({}),
        },
    )
    .await
    .unwrap();
    deliveries::ack(
        &app,
        AckInput {
            company_id: company,
            delivery_id: r1.id,
            lease_token: r1.lease_token,
        },
    )
    .await
    .unwrap();
    assert_eq!(
        run_authorized_read(&app, &r1.lease(), "whatsapp").await,
        Err(ActionError::Conflict)
    );

    deliveries::quarantine(
        &app,
        QuarantineInput {
            company_id: company,
            delivery_id: r2.id,
            lease_token: r2.lease_token,
            error_code: ERROR_POISON_EVENT.into(),
        },
    )
    .await
    .unwrap();
    assert_eq!(
        run_authorized_read(&app, &r2.lease(), "whatsapp").await,
        Err(ActionError::Conflict)
    );
}

async fn run_authorized_read_with_payload(
    pool: &PgPool,
    lease: &deliveries::ConsumerLease,
    reader_plugin: &str,
) -> Result<(LeasedEventReference, EventPayload), ActionError> {
    let mut tx = pool.begin().await.unwrap();
    let res = authorize_consumer_read_with_payload(lease, reader_plugin, &mut tx).await;
    if res.is_ok() {
        tx.commit().await.unwrap();
    } else {
        tx.rollback().await.unwrap();
    }
    res
}

async fn run_authorized_read_with_payload_in_registry(
    pool: &PgPool,
    lease: &deliveries::ConsumerLease,
    reader_plugin: &str,
    registry: &plugin::Registry,
) -> Result<(LeasedEventReference, EventPayload), ActionError> {
    let mut tx = pool.begin().await.unwrap();
    let res = authorize_consumer_read_with_payload_in_registry_for_test(
        lease,
        reader_plugin,
        registry,
        &mut tx,
    )
    .await;
    if res.is_ok() {
        tx.commit().await.unwrap();
    } else {
        tx.rollback().await.unwrap();
    }
    res
}

fn task_subscription_registry() -> plugin::Registry {
    let mut registry = plugin::Registry::new();
    let ver = semver::Version::new(1, 0, 0);
    registry.insert(
        "my_work".into(),
        plugin::Manifest {
            id: "my_work".into(),
            name: "plugin-my-work".into(),
            version: ver.clone(),
            requires: vec!["core>=1.0".into()],
            optional: Vec::new(),
            capabilities: vec![plugin::Capability {
                id: "my_work.view".into(),
            }],
            menu: plugin::Menu {
                section: "plugin-my-work".into(),
                icon: "my_work".into(),
            },
            events: plugin::Events {
                publishes: vec![
                    "task.completed".into(),
                    "task.overdue".into(),
                    "duty.changed".into(),
                    "task.reconciled".into(),
                ],
                listens: vec![
                    "task.created".into(),
                    "task.updated".into(),
                    "task.moved".into(),
                ],
            },
        },
    );
    registry.insert(
        "projects".into(),
        plugin::Manifest {
            id: "projects".into(),
            name: "plugin-projects".into(),
            version: ver,
            requires: vec!["core>=1.0".into(), "my_work>=1.0".into()],
            optional: Vec::new(),
            capabilities: vec![plugin::Capability {
                id: "projects.view".into(),
            }],
            menu: plugin::Menu {
                section: "plugin-projects".into(),
                icon: "projects".into(),
            },
            events: plugin::Events {
                publishes: vec![
                    "task.created".into(),
                    "task.updated".into(),
                    "task.moved".into(),
                ],
                listens: Vec::new(),
            },
        },
    );
    registry
}

#[sqlx::test(migrations = "../../migrations/core")]
async fn authorized_consumer_read_with_payload_verifies_typed_legacy_switches_leases_company_and_grants(
    pool: PgPool,
) {
    fixture(&pool).await;
    seed_foreign_company(&pool).await;
    let company = company_id(&pool).await;

    sqlx::raw_sql(
        "INSERT INTO plugin_state (id,created_by,plugin,enabled) VALUES
            (gen_random_uuid(),'00000000-0000-0000-0000-000000000001','leads',true),
            (gen_random_uuid(),'00000000-0000-0000-0000-000000000001','whatsapp',true),
            (gen_random_uuid(),'00000000-0000-0000-0000-000000000001','my_work',true),
            (gen_random_uuid(),'00000000-0000-0000-0000-000000000001','projects',true)",
    )
    .execute(&pool)
    .await
    .unwrap();

    let wa_subject = Uuid::now_v7();
    let ev_wa = insert_event(
        &pool,
        ACTOR,
        "whatsapp.message_received",
        wa_subject,
        json!({}),
    )
    .await;
    let ev_wa_bad_payload = insert_event(
        &pool,
        ACTOR,
        "whatsapp.message_received",
        Uuid::now_v7(),
        json!({"version": 1, "company_id": company, "revision": 1}),
    )
    .await;

    let app = as_app(&pool).await;
    deliveries::fan_out(
        &app,
        FanOutInput {
            company_id: company,
            limit: None,
        },
    )
    .await
    .unwrap();
    let wa_claimed = deliveries::claim(
        &app,
        ClaimInput {
            company_id: company,
            subscribers: Some(vec!["leads".into()]),
            limit: Some(10),
            lease_ttl_ms: Some(60_000),
        },
    )
    .await
    .unwrap();
    let d_wa = wa_claimed
        .iter()
        .find(|d| d.event_id == ev_wa)
        .unwrap()
        .clone();
    let d_wa_bad_payload = wa_claimed
        .iter()
        .find(|d| d.event_id == ev_wa_bad_payload)
        .unwrap()
        .clone();

    let task_typed_subject = Uuid::now_v7();
    let task_legacy_subject = Uuid::now_v7();
    let ev_task_typed = insert_event(
        &pool,
        ACTOR,
        "task.updated",
        task_typed_subject,
        json!({"version": 1, "company_id": company, "revision": 4}),
    )
    .await;
    let ev_task_legacy =
        insert_event(&pool, ACTOR, "task.updated", task_legacy_subject, json!({})).await;
    let ev_task_payload_company_mismatch = Uuid::now_v7();
    sqlx::query(
        "INSERT INTO event (id, created_by, company_id, kind, subject, payload)
         VALUES ($1,$2,$3,'task.updated',$4,$5)",
    )
    .bind(ev_task_payload_company_mismatch)
    .bind(ACTOR)
    .bind(company)
    .bind(Uuid::now_v7())
    .bind(json!({"version": 1, "company_id": FOREIGN_COMPANY, "revision": 2}))
    .execute(&pool)
    .await
    .unwrap();
    let ev_task_unknown_version = insert_event(
        &pool,
        ACTOR,
        "task.updated",
        Uuid::now_v7(),
        json!({"version": 2, "company_id": company, "revision": 1}),
    )
    .await;
    let ev_task_foreign = insert_event(
        &pool,
        FOREIGN_PERSON,
        "task.updated",
        Uuid::now_v7(),
        json!({"version": 1, "company_id": FOREIGN_COMPANY, "revision": 1}),
    )
    .await;

    let task_subs = vec![
        Subscriber::synthetic(
            "my_work",
            "my_work",
            ["task.created", "task.updated", "task.moved"],
        )
        .unwrap(),
    ];
    fan_out_synthetic(&app, company, task_subs, None)
        .await
        .unwrap();
    let task_claimed = claim_synthetic(
        &app,
        ClaimInput {
            company_id: company,
            subscribers: Some(vec!["my_work".into()]),
            limit: Some(10),
            lease_ttl_ms: Some(60_000),
        },
    )
    .await
    .unwrap();
    let d_task_typed = task_claimed
        .iter()
        .find(|d| d.event_id == ev_task_typed)
        .unwrap()
        .clone();
    let d_task_legacy = task_claimed
        .iter()
        .find(|d| d.event_id == ev_task_legacy)
        .unwrap()
        .clone();
    let d_task_payload_mismatch = task_claimed
        .iter()
        .find(|d| d.event_id == ev_task_payload_company_mismatch)
        .unwrap()
        .clone();
    let d_task_unknown_ver = task_claimed
        .iter()
        .find(|d| d.event_id == ev_task_unknown_version)
        .unwrap()
        .clone();

    let before_counts = counts(&pool).await;
    let deliveries_before: i64 = sqlx::query_scalar("SELECT count(*) FROM event_delivery")
        .fetch_one(&pool)
        .await
        .unwrap();
    let receipts_before: i64 = sqlx::query_scalar("SELECT count(*) FROM event_receipt")
        .fetch_one(&pool)
        .await
        .unwrap();

    // 1. Production helper returns verified reference + legacy Empty payload under deployed `app` grants,
    //    matching `authorize_consumer_read` exactly.
    let (wa_ref, wa_payload) = run_authorized_read_with_payload(&app, &d_wa.lease(), "whatsapp")
        .await
        .unwrap();
    let wa_ref_only = run_authorized_read(&app, &d_wa.lease(), "whatsapp")
        .await
        .unwrap();
    assert_eq!(wa_ref, wa_ref_only);
    assert_eq!(
        wa_ref,
        LeasedEventReference {
            company_id: company,
            delivery_id: d_wa.id,
            event_id: ev_wa,
            kind: "whatsapp.message_received".into(),
            subject: wa_subject,
        }
    );
    assert_eq!(wa_payload, EventPayload::Empty);

    // Caller-supplied subject/kind substitutions on ClaimedDelivery are ignored.
    let mut wa_sub = d_wa.clone();
    wa_sub.subject = Uuid::now_v7();
    wa_sub.kind = "task.updated".into();
    let (wa_sub_ref, wa_sub_payload) =
        run_authorized_read_with_payload(&app, &wa_sub.lease(), "whatsapp")
            .await
            .unwrap();
    assert_eq!(wa_sub_ref, wa_ref);
    assert_eq!(wa_sub_payload, EventPayload::Empty);

    // My Work's manifest now lists the task kinds it consumes, so the production check accepts
    // this lease; a subscriber that listens to nothing is still refused (case 6 above).
    assert!(
        run_authorized_read_with_payload(&app, &d_task_typed.lease(), "projects")
            .await
            .is_ok()
    );

    // 2. Typed V1 and legacy `{}` task payloads decode together inside the transaction under deployed `app` grants.
    let task_registry = task_subscription_registry();
    let (task_ref, task_payload) = run_authorized_read_with_payload_in_registry(
        &app,
        &d_task_typed.lease(),
        "projects",
        &task_registry,
    )
    .await
    .unwrap();
    assert_eq!(
        task_ref,
        LeasedEventReference {
            company_id: company,
            delivery_id: d_task_typed.id,
            event_id: ev_task_typed,
            kind: "task.updated".into(),
            subject: task_typed_subject,
        }
    );
    assert_eq!(task_payload, EventPayload::task_v1(company, 4).unwrap());

    let (task_legacy_ref, task_legacy_payload) = run_authorized_read_with_payload_in_registry(
        &app,
        &d_task_legacy.lease(),
        "projects",
        &task_registry,
    )
    .await
    .unwrap();
    assert_eq!(task_legacy_ref.subject, task_legacy_subject);
    assert_eq!(task_legacy_payload, EventPayload::Empty);

    // 3. Invalid / unknown-version / inconsistent-kind payloads are refused fail-closed.
    assert_eq!(
        run_authorized_read_with_payload(&app, &d_wa_bad_payload.lease(), "whatsapp").await,
        Err(ActionError::Invalid)
    );
    assert_eq!(
        run_authorized_read_with_payload_in_registry(
            &app,
            &d_task_unknown_ver.lease(),
            "projects",
            &task_registry,
        )
        .await,
        Err(ActionError::Invalid)
    );

    // 4. Company mismatch (lease company, cross-company event, and payload company_id) is refused with Denied.
    let mut foreign_company = d_task_typed.clone();
    foreign_company.company_id = FOREIGN_COMPANY;
    assert_eq!(
        run_authorized_read_with_payload_in_registry(
            &app,
            &foreign_company.lease(),
            "projects",
            &task_registry,
        )
        .await,
        Err(ActionError::Denied)
    );
    assert_eq!(
        run_authorized_read_with_payload_in_registry(
            &app,
            &d_task_payload_mismatch.lease(),
            "projects",
            &task_registry,
        )
        .await,
        Err(ActionError::Denied)
    );

    let cross_delivery = Uuid::now_v7();
    let cross_token = Uuid::now_v7();
    sqlx::query(
        "INSERT INTO event_delivery
            (id, created_by, company_id, event_id, subscriber, plugin, lease_token, lease_expires_at, attempts)
         VALUES ($1,$2,$3,$4,'my_work','my_work',$5,clock_timestamp()+interval '60 seconds',1)",
    )
    .bind(cross_delivery)
    .bind(ACTOR)
    .bind(company)
    .bind(ev_task_foreign)
    .bind(cross_token)
    .execute(&pool)
    .await
    .unwrap();
    let cross_lease = ClaimedDelivery {
        id: cross_delivery,
        company_id: company,
        event_id: ev_task_foreign,
        kind: "task.updated".into(),
        subject: Uuid::now_v7(),
        subscriber: "my_work".into(),
        plugin: "my_work".into(),
        attempts: 1,
        lease_token: cross_token,
        lease_expires_at: String::new(),
    }
    .lease();
    assert_eq!(
        run_authorized_read_with_payload_in_registry(
            &app,
            &cross_lease,
            "projects",
            &task_registry
        )
        .await,
        Err(ActionError::Denied)
    );

    // 5. Disabled publisher and subscriber return PluginDisabled on both production and typed paths.
    sqlx::raw_sql("UPDATE plugin_state SET enabled=false WHERE plugin='whatsapp'")
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(
        run_authorized_read_with_payload(&app, &d_wa.lease(), "whatsapp").await,
        Err(ActionError::PluginDisabled)
    );
    sqlx::raw_sql(
        "UPDATE plugin_state SET enabled=true WHERE plugin='whatsapp';
         UPDATE plugin_state SET enabled=false WHERE plugin='leads';",
    )
    .execute(&pool)
    .await
    .unwrap();
    assert_eq!(
        run_authorized_read_with_payload(&app, &d_wa.lease(), "whatsapp").await,
        Err(ActionError::PluginDisabled)
    );
    sqlx::raw_sql("UPDATE plugin_state SET enabled=true WHERE plugin='leads'")
        .execute(&pool)
        .await
        .unwrap();

    sqlx::raw_sql("UPDATE plugin_state SET enabled=false WHERE plugin='projects'")
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(
        run_authorized_read_with_payload_in_registry(
            &app,
            &d_task_typed.lease(),
            "projects",
            &task_registry,
        )
        .await,
        Err(ActionError::PluginDisabled)
    );
    sqlx::raw_sql(
        "UPDATE plugin_state SET enabled=true WHERE plugin='projects';
         UPDATE plugin_state SET enabled=false WHERE plugin='my_work';",
    )
    .execute(&pool)
    .await
    .unwrap();
    assert_eq!(
        run_authorized_read_with_payload_in_registry(
            &app,
            &d_task_typed.lease(),
            "projects",
            &task_registry,
        )
        .await,
        Err(ActionError::PluginDisabled)
    );
    sqlx::raw_sql("UPDATE plugin_state SET enabled=true WHERE plugin='my_work'")
        .execute(&pool)
        .await
        .unwrap();

    // 6. Wrong or expired lease is refused fail-closed.
    let mut wrong_token = d_task_typed.clone();
    wrong_token.lease_token = Uuid::now_v7();
    assert_eq!(
        run_authorized_read_with_payload_in_registry(
            &app,
            &wrong_token.lease(),
            "projects",
            &task_registry,
        )
        .await,
        Err(ActionError::Conflict)
    );
    let mut wrong_event = d_task_typed.clone();
    wrong_event.event_id = ev_task_legacy;
    assert_eq!(
        run_authorized_read_with_payload_in_registry(
            &app,
            &wrong_event.lease(),
            "projects",
            &task_registry,
        )
        .await,
        Err(ActionError::Denied)
    );
    let mut missing_delivery = d_task_typed.clone();
    missing_delivery.id = Uuid::now_v7();
    assert_eq!(
        run_authorized_read_with_payload_in_registry(
            &app,
            &missing_delivery.lease(),
            "projects",
            &task_registry,
        )
        .await,
        Err(ActionError::NotFound)
    );

    sqlx::query(
        "UPDATE event_delivery
         SET lease_expires_at = clock_timestamp() - interval '1 second'
         WHERE id = ANY($1)",
    )
    .bind(&[d_wa.id, d_task_typed.id][..])
    .execute(&pool)
    .await
    .unwrap();
    assert_eq!(
        run_authorized_read_with_payload(&app, &d_wa.lease(), "whatsapp").await,
        Err(ActionError::Conflict)
    );
    assert_eq!(
        run_authorized_read_with_payload_in_registry(
            &app,
            &d_task_typed.lease(),
            "projects",
            &task_registry,
        )
        .await,
        Err(ActionError::Conflict)
    );

    // Zero events, audit entries, deliveries, or receipts created by read checks.
    assert_eq!(counts(&pool).await, before_counts);
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT count(*) FROM event_delivery")
            .fetch_one(&pool)
            .await
            .unwrap(),
        deliveries_before + 1
    );
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT count(*) FROM event_receipt")
            .fetch_one(&pool)
            .await
            .unwrap(),
        receipts_before
    );
}
