use super::super::deliveries::{
    self, ClaimInput, ERROR_ATTEMPTS_EXHAUSTED, ERROR_LEASE_EXPIRED_EXHAUSTED, EventDeliveryClaim,
    EventDeliveryRelease, EventDeliveryRenew, EventFanOut, FanOutInput, FanOutOutcome,
    MAX_CLAIM_LIMIT, MAX_DELIVERY_ATTEMPTS, MAX_FAN_OUT_LIMIT, MAX_LEASE_TTL_MS, MIN_LEASE_TTL_MS,
    ReleaseInput, ReleaseOutcome, RenewInput, Subscriber, claim_synthetic,
    fan_out_checked_against_registry, fan_out_synthetic, registered_subscribers,
    subscribers_from_registry_for_test,
};
use super::super::{ActionError, Authority, Ctx, dispatch, run};
use super::{ACTOR, as_app, counts, fixture};
use crate::plugin;
use serde_json::json;
use sqlx::PgPool;
use std::collections::BTreeSet;
use std::time::Duration;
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

    // Claim 4 deliveries with 25ms TTL and set them to final attempt (attempts = 8).
    let batch = deliveries::claim(
        &app,
        ClaimInput {
            company_id: company,
            subscribers: None,
            limit: Some(4),
            lease_ttl_ms: Some(25),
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

    // Wait past the 25ms TTL for batch[1..=3] (attempts = 8).
    tokio::time::sleep(Duration::from_millis(50)).await;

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

    // Claim with a short 25 ms lease so real database clock expiry can be observed.
    let claimed_1 = deliveries::claim(
        &app,
        ClaimInput {
            company_id: company,
            subscribers: None,
            limit: Some(1),
            lease_ttl_ms: Some(25),
        },
    )
    .await
    .unwrap();
    assert_eq!(claimed_1.len(), 1);
    let delivery_id = claimed_1[0].id;
    let lease_1 = claimed_1[0].lease_token;

    // Wait past the 25 ms lease expiry.
    tokio::time::sleep(Duration::from_millis(50)).await;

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
