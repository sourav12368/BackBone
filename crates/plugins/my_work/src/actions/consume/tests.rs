use super::*;
use crate::occurrences::LocalDate;
use backbone_core::{
    actions::{
        ActionError, Ctx, EventPayload, TaskEventPayload, TaskReferenceV1,
        deliveries::{self, AckInput, ClaimInput, ClaimedDelivery, FanOutInput},
        run, run_consumer,
    },
    audit::{Metadata, record_system},
};
use serde::de::value::{Error as SerdeValueError, MapDeserializer};
use sqlx::{
    PgPool, Row,
    types::{Json, JsonValue},
};
use std::collections::BTreeSet;

const SYSTEM_ACTOR: Uuid = Uuid::from_u128(0x0000_0000_0000_7000_8000_0000_0000_0002);

const COMPANY_A: Uuid = Uuid::from_u128(0x0190_0000_0000_7000_8000_0000_0000_00a1);
const COMPANY_B: Uuid = Uuid::from_u128(0x0190_0000_0000_7000_8000_0000_0000_00a2);

const ALICE: Uuid = Uuid::from_u128(0x0190_0000_0000_7000_8000_0000_0000_0011);
const BOB: Uuid = Uuid::from_u128(0x0190_0000_0000_7000_8000_0000_0000_0012);
const INACTIVE_STAFF: Uuid = Uuid::from_u128(0x0190_0000_0000_7000_8000_0000_0000_0013);
const ERASED_STAFF: Uuid = Uuid::from_u128(0x0190_0000_0000_7000_8000_0000_0000_0014);
const FOREIGN_STAFF: Uuid = Uuid::from_u128(0x0190_0000_0000_7000_8000_0000_0000_0021);

const TASK_1: Uuid = Uuid::from_u128(0x0190_0000_0000_7000_8000_0000_0000_2001);
const TASK_2: Uuid = Uuid::from_u128(0x0190_0000_0000_7000_8000_0000_0000_2002);
const TASK_3: Uuid = Uuid::from_u128(0x0190_0000_0000_7000_8000_0000_0000_2003);

const TOK_ALICE: [u8; 32] = [0x11; 32];
const TOK_FOREIGN: [u8; 32] = [0x21; 32];

async fn apply_init_app_grants(pool: &PgPool) {
    let script = include_str!("../../../../../../deploy/init-app.sh");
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
}

async fn as_app(pool: &PgPool) -> PgPool {
    apply_init_app_grants(pool).await;
    sqlx::postgres::PgPoolOptions::new()
        .max_connections(8)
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

async fn seed(pool: &PgPool) {
    crate::migrate(pool).await.unwrap();
    sqlx::raw_sql("DROP INDEX company_single_install")
        .execute(pool)
        .await
        .unwrap();

    for (company_id, actor_id, name) in [
        (COMPANY_A, ALICE, "Alpha"),
        (COMPANY_B, FOREIGN_STAFF, "Beta"),
    ] {
        sqlx::query(
            "INSERT INTO company (id, created_by, name, timezone, currency, week_start, country)
             VALUES ($1, $2, $3, 'UTC', 'GBP', 1, 'GB')",
        )
        .bind(company_id)
        .bind(actor_id)
        .bind(name)
        .execute(pool)
        .await
        .unwrap();
    }

    for (person_id, company_id, name, email, status, anonymized, token) in [
        (
            ALICE,
            COMPANY_A,
            "Alice",
            "alice@example.invalid",
            "active",
            false,
            &TOK_ALICE,
        ),
        (
            BOB,
            COMPANY_A,
            "Bob",
            "bob@example.invalid",
            "active",
            false,
            &[0x12; 32],
        ),
        (
            INACTIVE_STAFF,
            COMPANY_A,
            "Inactive",
            "inactive@example.invalid",
            "inactive",
            false,
            &[0x13; 32],
        ),
        (
            ERASED_STAFF,
            COMPANY_A,
            "Erased",
            "erased@example.invalid",
            "inactive",
            true,
            &[0x14; 32],
        ),
        (
            FOREIGN_STAFF,
            COMPANY_B,
            "Foreign",
            "foreign@example.invalid",
            "active",
            false,
            &TOK_FOREIGN,
        ),
    ] {
        sqlx::query(
            "INSERT INTO person (id, company_id, created_by, name, email, status, anonymized_at)
             VALUES ($1, $2, $1, $3, $4, $5, CASE WHEN $6 THEN now() ELSE NULL END)",
        )
        .bind(person_id)
        .bind(company_id)
        .bind(name)
        .bind(email)
        .bind(status)
        .bind(anonymized)
        .execute(pool)
        .await
        .unwrap();

        sqlx::query(
            "INSERT INTO session (id, created_by, person_id, token_hash, expires_at)
             VALUES (gen_random_uuid(), $1, $1, $2, now() + interval '1 hour')",
        )
        .bind(person_id)
        .bind(&token[..])
        .execute(pool)
        .await
        .unwrap();
    }

    sqlx::query(
        "INSERT INTO plugin_state (id, created_by, plugin, enabled)
         VALUES (gen_random_uuid(), $1, 'my_work', true),
                (gen_random_uuid(), $1, 'projects', true),
                (gen_random_uuid(), $1, 'leads', true)",
    )
    .bind(ALICE)
    .execute(pool)
    .await
    .unwrap();
}

fn d(text: &str) -> LocalDate {
    LocalDate::parse(text).unwrap()
}

fn snap(
    company_id: Uuid,
    task_id: Uuid,
    assignee_id: Uuid,
    due_on: Option<&str>,
    completed: bool,
    revision: i64,
) -> TaskSnapshot {
    TaskSnapshot {
        company_id,
        task_id,
        assignee_id,
        due_on: due_on.map(d),
        completed,
        revision,
    }
}

fn v1_payload(company_id: Uuid, revision: i64) -> JsonValue {
    format!(r#"{{"version":1,"company_id":"{company_id}","revision":{revision}}}"#)
        .parse()
        .unwrap()
}

fn empty_payload() -> JsonValue {
    "{}".parse().unwrap()
}

async fn insert_event(
    pool: &PgPool,
    created_by: Uuid,
    company_id: Uuid,
    kind: &str,
    subject: Uuid,
    payload: JsonValue,
) -> Uuid {
    let event_id = Uuid::now_v7();
    sqlx::query(
        "INSERT INTO event (id, created_by, company_id, kind, subject, payload)
         VALUES ($1, $2, $3, $4, $5, $6)",
    )
    .bind(event_id)
    .bind(created_by)
    .bind(company_id)
    .bind(kind)
    .bind(subject)
    .bind(payload)
    .execute(pool)
    .await
    .unwrap();
    event_id
}

async fn insert_pending_delivery(
    pool: &PgPool,
    company_id: Uuid,
    event_id: Uuid,
    subscriber: &str,
    plugin: &str,
) -> Uuid {
    let delivery_id = Uuid::now_v7();
    sqlx::query(
        "INSERT INTO event_delivery
            (id, created_by, company_id, event_id, subscriber, plugin, status)
         VALUES ($1, $2, $3, $4, $5, $6, 'pending')",
    )
    .bind(delivery_id)
    .bind(ALICE)
    .bind(company_id)
    .bind(event_id)
    .bind(subscriber)
    .bind(plugin)
    .execute(pool)
    .await
    .unwrap();
    delivery_id
}

async fn insert_active_delivery(
    pool: &PgPool,
    company_id: Uuid,
    event_id: Uuid,
    subscriber: &str,
    plugin: &str,
    subject: Uuid,
    kind: &str,
) -> ClaimedDelivery {
    let lease_token = Uuid::now_v7();
    // My Work listens to task events now, so the fan-out may already have made this delivery:
    // take it over with a fresh lease instead of adding a second one.
    let delivery_id: Uuid = sqlx::query_scalar(
        "INSERT INTO event_delivery
            (id, created_by, company_id, event_id, subscriber, plugin, lease_token, lease_expires_at, attempts)
         VALUES ($1, $2, $3, $4, $5, $6, $7, clock_timestamp() + interval '60 seconds', 1)
         ON CONFLICT (event_id, subscriber) DO UPDATE
           SET lease_token = EXCLUDED.lease_token,
               lease_expires_at = EXCLUDED.lease_expires_at, attempts = 1
         RETURNING id",
    )
    .bind(Uuid::now_v7())
    .bind(ALICE)
    .bind(company_id)
    .bind(event_id)
    .bind(subscriber)
    .bind(plugin)
    .bind(lease_token)
    .fetch_one(pool)
    .await
    .unwrap();
    ClaimedDelivery {
        id: delivery_id,
        company_id,
        event_id,
        kind: kind.into(),
        subject,
        subscriber: subscriber.into(),
        plugin: plugin.into(),
        attempts: 1,
        lease_token,
        lease_expires_at: String::new(),
    }
}

/// Runs the post-registration consumer contract in a single transaction against `app` role
/// grants, matching `core::actions::dispatch` event and reference-only audit persistence.
async fn run_post_registration_consume(
    pool: &PgPool,
    lease: &ConsumerLease,
    input: ConsumeTaskInput,
) -> Result<ConsumeTaskOutcome, ActionError> {
    input.validate()?;
    let mut tx = pool.begin().await?;
    sqlx::query("SELECT 1 FROM pg_advisory_xact_lock_shared(1)")
        .execute(&mut *tx)
        .await?;
    let requested = authorize_leased_task_consume(lease, &input, &mut tx).await?;
    if requested > Scope::Own {
        return Err(ActionError::Denied);
    }
    let planned_subject = match input.current {
        CurrentTaskState::Present(s) => Some(s.task_id),
        CurrentTaskState::Deleted => Some(lease.event_id()),
    };
    let (outcome, events) =
        execute_leased_task_consume(SYSTEM_ACTOR, lease, input, &mut tx).await?;
    let subject = events
        .first()
        .map(|e| e.subject)
        .or(planned_subject)
        .unwrap_or(SYSTEM_ACTOR);
    for event in events {
        let payload_json = event.payload.to_json_value()?;
        EventPayload::decode_for_company(
            event.kind,
            event.subject,
            lease.company_id(),
            &payload_json,
        )?;
        sqlx::query(
            "INSERT INTO event (id, created_by, kind, subject, payload) VALUES ($1, $2, $3, $4, $5)",
        )
        .bind(Uuid::now_v7())
        .bind(SYSTEM_ACTOR)
        .bind(event.kind)
        .bind(event.subject)
        .bind(payload_json)
        .execute(&mut *tx)
        .await?;
    }
    record_system(
        &mut tx,
        SYSTEM_ACTOR,
        ConsumeTask::NAME,
        &Metadata::references([subject]),
    )
    .await?;
    tx.commit().await?;
    Ok(outcome)
}

async fn counts(pool: &PgPool) -> (i64, i64, i64, i64) {
    sqlx::query_as(
        "SELECT
            (SELECT count(*) FROM my_work_task_projection),
            (SELECT count(*) FROM event_receipt),
            (SELECT count(*) FROM event WHERE kind = 'task.reconciled'),
            (SELECT count(*) FROM audit_entry WHERE action = 'my_work.task_consume')",
    )
    .fetch_one(pool)
    .await
    .unwrap()
}

#[derive(Debug, PartialEq, Eq)]
struct ProjectionRow {
    company_id: Uuid,
    task_id: Uuid,
    revision: i64,
    assignee_id: Option<Uuid>,
    due_on: Option<String>,
    removed: bool,
}

async fn projection_row(pool: &PgPool, company_id: Uuid, task_id: Uuid) -> Option<ProjectionRow> {
    let row = sqlx::query(
        "SELECT company_id, task_id, revision, assignee_id,
                due_on::text AS due_on, removed_at IS NOT NULL AS removed
         FROM my_work_task_projection
         WHERE company_id = $1 AND task_id = $2",
    )
    .bind(company_id)
    .bind(task_id)
    .fetch_optional(pool)
    .await
    .unwrap()?;

    Some(ProjectionRow {
        company_id: row.get("company_id"),
        task_id: row.get("task_id"),
        revision: row.get("revision"),
        assignee_id: row.get("assignee_id"),
        due_on: row.get("due_on"),
        removed: row.get("removed"),
    })
}

#[sqlx::test(migrations = "../../../migrations/core")]
async fn run_consumer_refuses_unactivated_and_invalid_authority_leases_and_deserialization(
    pool: PgPool,
) {
    seed(&pool).await;

    // 1. Server-only deserialization fails closed and manifest has no activation.
    let raw = MapDeserializer::<_, SerdeValueError>::new(
        [
            ("company_id", COMPANY_A.to_string()),
            ("task_id", TASK_1.to_string()),
            ("assignee_id", ALICE.to_string()),
            ("due_on", "2027-01-15".to_owned()),
            ("completed", "false".to_owned()),
            ("revision", "1".to_owned()),
        ]
        .into_iter(),
    );
    assert!(ConsumeTaskInput::deserialize(raw).is_err());

    let my_work_manifest = &backbone_core::plugin::registry().unwrap()[crate::ID];
    assert!(
        my_work_manifest
            .events
            .publishes
            .iter()
            .any(|k| k == "task.reconciled")
    );
    assert_eq!(
        my_work_manifest.events.listens,
        ["task.created", "task.updated", "task.moved"]
    );

    assert!(is_supported_source_kind("task.created"));
    assert!(is_supported_source_kind("task.updated"));
    assert!(is_supported_source_kind("task.moved"));
    for bad_kind in [
        "",
        "project.created",
        "task.reconciled",
        "task.completed",
        "duty.changed",
        "whatsapp.message_received",
    ] {
        assert!(!is_supported_source_kind(bad_kind));
    }

    let ev_created = insert_event(
        &pool,
        ALICE,
        COMPANY_A,
        "task.created",
        TASK_1,
        v1_payload(COMPANY_A, 1),
    )
    .await;
    let ev_whatsapp = insert_event(
        &pool,
        ALICE,
        COMPANY_A,
        "whatsapp.message_received",
        Uuid::now_v7(),
        empty_payload(),
    )
    .await;

    let app = as_app(&pool).await;
    deliveries::fan_out(
        &app,
        FanOutInput {
            company_id: COMPANY_A,
            limit: None,
        },
    )
    .await
    .unwrap();
    let leads_claimed = deliveries::claim(
        &app,
        ClaimInput {
            company_id: COMPANY_A,
            subscribers: Some(vec!["leads".into()]),
            limit: Some(10),
            lease_ttl_ms: Some(60_000),
        },
    )
    .await
    .unwrap();
    assert_eq!(leads_claimed.len(), 1);

    let d_my_work = insert_active_delivery(
        &pool,
        COMPANY_A,
        ev_created,
        "my_work",
        "my_work",
        TASK_1,
        "task.created",
    )
    .await;

    let baseline_reconciled: i64 =
        sqlx::query_scalar("SELECT count(*) FROM event WHERE kind = 'task.reconciled'")
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(baseline_reconciled, 0);

    let valid_input = ConsumeTaskInput::from_snapshot(snap(
        COMPANY_A,
        TASK_1,
        ALICE,
        Some("2027-01-15"),
        false,
        1,
    ));
    let before = counts(&pool).await;

    // 2. Session authority cannot invoke an EventConsumer action.
    assert_eq!(
        run::<ConsumeTask>(
            &Ctx {
                pool: &app,
                session_hash: &TOK_ALICE,
            },
            valid_input,
        )
        .await,
        Err(ActionError::Denied)
    );

    // 3. Invalid inputs fail validation before dispatch.
    for invalid in [
        ConsumeTaskInput::from_snapshot(snap(Uuid::nil(), TASK_1, ALICE, None, false, 1)),
        ConsumeTaskInput::from_snapshot(snap(COMPANY_A, Uuid::nil(), ALICE, None, false, 1)),
        ConsumeTaskInput::from_snapshot(snap(COMPANY_A, TASK_1, Uuid::nil(), None, false, 1)),
        ConsumeTaskInput::from_snapshot(snap(COMPANY_A, TASK_1, ALICE, None, false, 0)),
    ] {
        assert_eq!(
            run_consumer::<ConsumeTask>(&app, &d_my_work.lease(), invalid).await,
            Err(ActionError::Invalid)
        );
    }

    // 4. Non-my_work lease, invalid token, missing delivery, swapped fields, and expired/acked/quarantined leases fail closed.
    assert_eq!(
        run_consumer::<ConsumeTask>(&app, &leads_claimed[0].lease(), valid_input).await,
        Err(ActionError::Denied)
    );

    let mut nil_tok = d_my_work.clone();
    nil_tok.lease_token = Uuid::nil();
    assert_eq!(
        run_consumer::<ConsumeTask>(&app, &nil_tok.lease(), valid_input).await,
        Err(ActionError::Invalid)
    );

    let mut missing = d_my_work.clone();
    missing.id = Uuid::now_v7();
    assert_eq!(
        run_consumer::<ConsumeTask>(&app, &missing.lease(), valid_input).await,
        Err(ActionError::NotFound)
    );

    let mut bad_tok = d_my_work.clone();
    bad_tok.lease_token = Uuid::now_v7();
    assert_eq!(
        run_consumer::<ConsumeTask>(&app, &bad_tok.lease(), valid_input).await,
        Err(ActionError::Conflict)
    );

    let mut bad_event = d_my_work.clone();
    bad_event.event_id = ev_whatsapp;
    assert_eq!(
        run_consumer::<ConsumeTask>(&app, &bad_event.lease(), valid_input).await,
        Err(ActionError::Denied)
    );

    let mut bad_company = d_my_work.clone();
    bad_company.company_id = COMPANY_B;
    assert_eq!(
        run_consumer::<ConsumeTask>(&app, &bad_company.lease(), valid_input).await,
        Err(ActionError::Denied)
    );

    // 5. The accepted path is covered end to end in the app crate; here every refusal above must
    //    leave the database untouched, including for an expired lease.
    sqlx::query(
        "UPDATE event_delivery SET lease_expires_at = clock_timestamp() - interval '1 second' WHERE id = $1",
    )
    .bind(d_my_work.id)
    .execute(&pool)
    .await
    .unwrap();
    assert_eq!(
        run_consumer::<ConsumeTask>(&app, &d_my_work.lease(), valid_input).await,
        Err(ActionError::Conflict)
    );

    assert_eq!(counts(&pool).await, before);
}

#[sqlx::test(migrations = "../../../migrations/core")]
async fn post_registration_consume_applies_projection_receipt_event_and_audit_atomically_under_app_role(
    pool: PgPool,
) {
    seed(&pool).await;
    let app = as_app(&pool).await;

    let ev_1 = insert_event(
        &pool,
        ALICE,
        COMPANY_A,
        "task.created",
        TASK_1,
        v1_payload(COMPANY_A, 1),
    )
    .await;
    let ev_2 = insert_event(
        &pool,
        ALICE,
        COMPANY_A,
        "task.updated",
        TASK_1,
        v1_payload(COMPANY_A, 2),
    )
    .await;
    let ev_3 = insert_event(
        &pool,
        ALICE,
        COMPANY_A,
        "task.moved",
        TASK_1,
        v1_payload(COMPANY_A, 3),
    )
    .await;
    let ev_4 = insert_event(
        &pool,
        ALICE,
        COMPANY_A,
        "task.updated",
        TASK_1,
        v1_payload(COMPANY_A, 4),
    )
    .await;
    let ev_5 = insert_event(
        &pool,
        ALICE,
        COMPANY_A,
        "task.updated",
        TASK_1,
        v1_payload(COMPANY_A, 5),
    )
    .await;
    // Coalesced invalidation: event carries rev 6 while current task snapshot is already rev 7.
    let ev_6 = insert_event(
        &pool,
        ALICE,
        COMPANY_A,
        "task.updated",
        TASK_1,
        v1_payload(COMPANY_A, 6),
    )
    .await;
    // Legacy empty payload event on TASK_2.
    let ev_legacy = insert_event(
        &pool,
        ALICE,
        COMPANY_A,
        "task.updated",
        TASK_2,
        empty_payload(),
    )
    .await;

    for ev in [ev_1, ev_2, ev_3, ev_4, ev_5, ev_6, ev_legacy] {
        insert_pending_delivery(&pool, COMPANY_A, ev, "my_work", "my_work").await;
    }

    let claimed = deliveries::claim(
        &app,
        ClaimInput {
            company_id: COMPANY_A,
            subscribers: None,
            limit: Some(20),
            lease_ttl_ms: Some(60_000),
        },
    )
    .await
    .unwrap();
    assert_eq!(claimed.len(), 7);
    let lease_for = |event_id: Uuid| {
        claimed
            .iter()
            .find(|d| d.event_id == event_id)
            .unwrap()
            .lease()
    };

    // 1. task.created rev=1 -> active projection row + receipt + task.reconciled + audit + ack.
    let l1 = lease_for(ev_1);
    let out1 = run_post_registration_consume(
        &app,
        &l1,
        ConsumeTaskInput::from_snapshot(snap(
            COMPANY_A,
            TASK_1,
            ALICE,
            Some("2027-01-15"),
            false,
            1,
        )),
    )
    .await
    .unwrap();
    assert_eq!(
        out1,
        ConsumeTaskOutcome {
            effect: ConsumeEffect::Upserted {
                task_id: TASK_1,
                revision: 1,
            },
            duplicate: false,
        }
    );
    assert_eq!(
        projection_row(&app, COMPANY_A, TASK_1).await,
        Some(ProjectionRow {
            company_id: COMPANY_A,
            task_id: TASK_1,
            revision: 1,
            assignee_id: Some(ALICE),
            due_on: Some("2027-01-15".to_owned()),
            removed: false,
        })
    );
    deliveries::ack(
        &app,
        AckInput {
            company_id: COMPANY_A,
            delivery_id: l1.delivery_id(),
            lease_token: l1.lease_token(),
        },
    )
    .await
    .unwrap();

    // 2. task.updated rev=2 -> reassignment + cleared due date.
    let l2 = lease_for(ev_2);
    let out2 = run_post_registration_consume(
        &app,
        &l2,
        ConsumeTaskInput::from_snapshot(snap(COMPANY_A, TASK_1, BOB, None, false, 2)),
    )
    .await
    .unwrap();
    assert_eq!(
        out2,
        ConsumeTaskOutcome {
            effect: ConsumeEffect::Upserted {
                task_id: TASK_1,
                revision: 2,
            },
            duplicate: false,
        }
    );
    assert_eq!(
        projection_row(&app, COMPANY_A, TASK_1).await,
        Some(ProjectionRow {
            company_id: COMPANY_A,
            task_id: TASK_1,
            revision: 2,
            assignee_id: Some(BOB),
            due_on: None,
            removed: false,
        })
    );

    // 3. task.moved to Done rev=3 -> clears assignee_id & due_on, retains removal revision.
    let l3 = lease_for(ev_3);
    let out3 = run_post_registration_consume(
        &app,
        &l3,
        ConsumeTaskInput::from_snapshot(snap(COMPANY_A, TASK_1, BOB, Some("2027-01-20"), true, 3)),
    )
    .await
    .unwrap();
    assert_eq!(
        out3,
        ConsumeTaskOutcome {
            effect: ConsumeEffect::Removed {
                task_id: TASK_1,
                revision: 3,
            },
            duplicate: false,
        }
    );
    assert_eq!(
        projection_row(&app, COMPANY_A, TASK_1).await,
        Some(ProjectionRow {
            company_id: COMPANY_A,
            task_id: TASK_1,
            revision: 3,
            assignee_id: None,
            due_on: None,
            removed: true,
        })
    );

    // 4. Reopen rev=4 -> active assignment restored.
    let l4 = lease_for(ev_4);
    let out4 = run_post_registration_consume(
        &app,
        &l4,
        ConsumeTaskInput::from_snapshot(snap(
            COMPANY_A,
            TASK_1,
            ALICE,
            Some("2027-02-01"),
            false,
            4,
        )),
    )
    .await
    .unwrap();
    assert_eq!(
        out4.effect,
        ConsumeEffect::Upserted {
            task_id: TASK_1,
            revision: 4,
        }
    );

    // 5. Deleted task rev=5 -> CurrentTaskState::Deleted clears assignment and retains tombstone.
    let l5 = lease_for(ev_5);
    let out5 = run_post_registration_consume(&app, &l5, ConsumeTaskInput::deleted())
        .await
        .unwrap();
    assert_eq!(
        out5.effect,
        ConsumeEffect::Removed {
            task_id: TASK_1,
            revision: 5,
        }
    );
    assert_eq!(
        projection_row(&app, COMPANY_A, TASK_1).await,
        Some(ProjectionRow {
            company_id: COMPANY_A,
            task_id: TASK_1,
            revision: 5,
            assignee_id: None,
            due_on: None,
            removed: true,
        })
    );

    // 6. Coalesced invalidation (event rev=6, current snapshot rev=7) advances directly to rev=7.
    let l6 = lease_for(ev_6);
    let out6 = run_post_registration_consume(
        &app,
        &l6,
        ConsumeTaskInput::from_snapshot(snap(COMPANY_A, TASK_1, BOB, Some("2027-02-10"), false, 7)),
    )
    .await
    .unwrap();
    assert_eq!(
        out6.effect,
        ConsumeEffect::Upserted {
            task_id: TASK_1,
            revision: 7,
        }
    );

    // 7. Legacy empty-payload event applies snapshot revision when Present.
    let l_legacy = lease_for(ev_legacy);
    let out_legacy = run_post_registration_consume(
        &app,
        &l_legacy,
        ConsumeTaskInput::from_snapshot(snap(
            COMPANY_A,
            TASK_2,
            ALICE,
            Some("2027-03-01"),
            false,
            3,
        )),
    )
    .await
    .unwrap();
    assert_eq!(
        out_legacy.effect,
        ConsumeEffect::Upserted {
            task_id: TASK_2,
            revision: 3,
        }
    );

    // All 7 deliveries applied, 7 receipts, 7 task.reconciled events, 7 reference-only audits.
    assert_eq!(counts(&pool).await, (2, 7, 7, 7));

    // Verify receipt shape contains only reference fields (no personal names/titles).
    type ReceiptRow = (Uuid, String, Option<Uuid>, String, Uuid, Json<JsonValue>);
    let receipt_rows: Vec<ReceiptRow> = sqlx::query_as(
        "SELECT company_id, subscriber, delivery_id, action, subject, result
         FROM event_receipt ORDER BY id ASC",
    )
    .fetch_all(&pool)
    .await
    .unwrap();
    assert_eq!(receipt_rows.len(), 7);
    for (cid, sub, did, action, subj, Json(res)) in &receipt_rows {
        assert_eq!(*cid, COMPANY_A);
        assert_eq!(sub, "my_work");
        assert!(did.is_some());
        assert_eq!(action, "my_work.task_consume");
        assert!(*subj == TASK_1 || *subj == TASK_2);
        let keys: BTreeSet<&str> = res
            .as_object()
            .unwrap()
            .keys()
            .map(String::as_str)
            .collect();
        assert_eq!(
            keys,
            BTreeSet::from(["duplicate", "outcome", "revision", "task_id"])
        );
    }

    // Verify audit rows are system reference-only.
    type AuditRow = (
        String,
        Option<Uuid>,
        String,
        Uuid,
        Option<String>,
        Option<String>,
    );
    let audits: Vec<AuditRow> = sqlx::query_as(
        "SELECT actor_kind, actor, action, subject, before::text, after::text
         FROM audit_entry WHERE action = 'my_work.task_consume' ORDER BY id ASC",
    )
    .fetch_all(&pool)
    .await
    .unwrap();
    assert_eq!(audits.len(), 7);
    for (actor_kind, actor, action, subject, before, after) in audits {
        assert_eq!(actor_kind, "system");
        assert!(actor.is_none());
        assert_eq!(action, "my_work.task_consume");
        assert!(subject == TASK_1 || subject == TASK_2);
        assert!(before.is_none());
        assert!(after.is_none());
    }

    // Verify task.reconciled events carry version 1 reference-only payload.
    let reconciled_events: Vec<(Uuid, Json<EventPayload>)> = sqlx::query_as(
        "SELECT subject, payload FROM event WHERE kind = 'task.reconciled' ORDER BY id ASC",
    )
    .fetch_all(&pool)
    .await
    .unwrap();
    assert_eq!(reconciled_events.len(), 7);
    assert_eq!(
        reconciled_events[5],
        (
            TASK_1,
            Json(EventPayload::Task(TaskEventPayload::V1(
                TaskReferenceV1::new(COMPANY_A, 7).unwrap()
            )))
        )
    );
}

#[sqlx::test(migrations = "../../../migrations/core")]
async fn handles_stale_and_duplicate_deliveries_without_losing_newer_revision(pool: PgPool) {
    seed(&pool).await;
    let app = as_app(&pool).await;

    // Seed an event rev=1 and rev=3 for TASK_1, plus an equal-revision rev=3 event.
    let ev_rev1 = insert_event(
        &pool,
        ALICE,
        COMPANY_A,
        "task.created",
        TASK_1,
        v1_payload(COMPANY_A, 1),
    )
    .await;
    let ev_rev3 = insert_event(
        &pool,
        ALICE,
        COMPANY_A,
        "task.moved",
        TASK_1,
        v1_payload(COMPANY_A, 3),
    )
    .await;
    let ev_dup_rev3 = insert_event(
        &pool,
        ALICE,
        COMPANY_A,
        "task.updated",
        TASK_1,
        v1_payload(COMPANY_A, 3),
    )
    .await;

    insert_pending_delivery(&pool, COMPANY_A, ev_rev3, "my_work", "my_work").await;
    insert_pending_delivery(&pool, COMPANY_A, ev_rev1, "my_work", "my_work").await;
    insert_pending_delivery(&pool, COMPANY_A, ev_dup_rev3, "my_work", "my_work").await;

    let claimed = deliveries::claim(
        &app,
        ClaimInput {
            company_id: COMPANY_A,
            subscribers: None,
            limit: Some(10),
            lease_ttl_ms: Some(60_000),
        },
    )
    .await
    .unwrap();
    let lease_rev3 = claimed
        .iter()
        .find(|d| d.event_id == ev_rev3)
        .unwrap()
        .lease();
    let lease_rev1 = claimed
        .iter()
        .find(|d| d.event_id == ev_rev1)
        .unwrap()
        .lease();
    let lease_dup3 = claimed
        .iter()
        .find(|d| d.event_id == ev_dup_rev3)
        .unwrap()
        .lease();

    // 1. Out-of-order rev=3 (completed=true) lands first and removes assignment.
    let applied = run_post_registration_consume(
        &app,
        &lease_rev3,
        ConsumeTaskInput::from_snapshot(snap(COMPANY_A, TASK_1, BOB, None, true, 3)),
    )
    .await
    .unwrap();
    assert_eq!(
        applied,
        ConsumeTaskOutcome {
            effect: ConsumeEffect::Removed {
                task_id: TASK_1,
                revision: 3,
            },
            duplicate: false,
        }
    );

    // 2. Stale rev=1 arrives afterwards -> does NOT resurrect TASK_1, records stale receipt, emits 0 task.reconciled.
    let stale_out = run_post_registration_consume(
        &app,
        &lease_rev1,
        ConsumeTaskInput::from_snapshot(snap(
            COMPANY_A,
            TASK_1,
            ALICE,
            Some("2027-01-15"),
            false,
            3,
        )),
    )
    .await
    .unwrap();
    assert_eq!(
        stale_out,
        ConsumeTaskOutcome {
            effect: ConsumeEffect::Stale {
                task_id: TASK_1,
                current_revision: 3,
            },
            duplicate: false,
        }
    );
    assert_eq!(
        projection_row(&app, COMPANY_A, TASK_1).await,
        Some(ProjectionRow {
            company_id: COMPANY_A,
            task_id: TASK_1,
            revision: 3,
            assignee_id: None,
            due_on: None,
            removed: true,
        })
    );
    // Acknowledge works for the stale delivery because its receipt was saved atomically!
    deliveries::ack(
        &app,
        AckInput {
            company_id: COMPANY_A,
            delivery_id: lease_rev1.delivery_id(),
            lease_token: lease_rev1.lease_token(),
        },
    )
    .await
    .unwrap();

    // 3. Another event carrying duplicate revision=3 also records a Stale receipt without touching tombstone.
    let dup_rev_out = run_post_registration_consume(
        &app,
        &lease_dup3,
        ConsumeTaskInput::from_snapshot(snap(
            COMPANY_A,
            TASK_1,
            ALICE,
            Some("2027-01-15"),
            false,
            3,
        )),
    )
    .await
    .unwrap();
    assert_eq!(
        dup_rev_out,
        ConsumeTaskOutcome {
            effect: ConsumeEffect::Stale {
                task_id: TASK_1,
                current_revision: 3,
            },
            duplicate: false,
        }
    );

    // Exactly 1 projection row, 3 receipts, 1 task.reconciled event, 3 audit entries.
    assert_eq!(counts(&pool).await, (1, 3, 1, 3));

    // 4. Duplicate redelivery of the exact same ev_rev3 (still pending before ack) returns prior outcome
    //    with duplicate=true and zero extra projection/receipt/event writes.
    let redelivered = run_post_registration_consume(
        &app,
        &lease_rev3,
        ConsumeTaskInput::from_snapshot(snap(COMPANY_A, TASK_1, BOB, None, true, 3)),
    )
    .await
    .unwrap();
    assert_eq!(
        redelivered,
        ConsumeTaskOutcome {
            effect: ConsumeEffect::Removed {
                task_id: TASK_1,
                revision: 3,
            },
            duplicate: true,
        }
    );
    assert_eq!(counts(&pool).await, (1, 3, 1, 4));
    deliveries::ack(
        &app,
        AckInput {
            company_id: COMPANY_A,
            delivery_id: lease_rev3.delivery_id(),
            lease_token: lease_rev3.lease_token(),
        },
    )
    .await
    .unwrap();
}

#[sqlx::test(migrations = "../../../migrations/core")]
async fn refuses_mismatches_lease_tampering_disabled_plugin_and_untrusted_stale_snapshots(
    pool: PgPool,
) {
    seed(&pool).await;
    let app = as_app(&pool).await;

    let ev_valid = insert_event(
        &pool,
        ALICE,
        COMPANY_A,
        "task.updated",
        TASK_1,
        v1_payload(COMPANY_A, 3),
    )
    .await;
    let ev_other = insert_event(
        &pool,
        ALICE,
        COMPANY_A,
        "task.created",
        TASK_2,
        v1_payload(COMPANY_A, 1),
    )
    .await;
    let ev_project = insert_event(
        &pool,
        ALICE,
        COMPANY_A,
        "project.created",
        Uuid::now_v7(),
        empty_payload(),
    )
    .await;
    let ev_reconciled = insert_event(
        &pool,
        ALICE,
        COMPANY_A,
        "task.reconciled",
        TASK_1,
        v1_payload(COMPANY_A, 3),
    )
    .await;
    let ev_v2 = insert_event(
        &pool,
        ALICE,
        COMPANY_A,
        "task.updated",
        TASK_1,
        format!(r#"{{"version":2,"company_id":"{COMPANY_A}","revision":3,"future":true}}"#)
            .parse()
            .unwrap(),
    )
    .await;
    let ev_legacy_deleted = insert_event(
        &pool,
        ALICE,
        COMPANY_A,
        "task.updated",
        TASK_3,
        empty_payload(),
    )
    .await;
    let ev_foreign = insert_event(
        &pool,
        FOREIGN_STAFF,
        COMPANY_B,
        "task.updated",
        TASK_1,
        v1_payload(COMPANY_B, 1),
    )
    .await;

    let d_valid = insert_active_delivery(
        &pool,
        COMPANY_A,
        ev_valid,
        "my_work",
        "my_work",
        TASK_1,
        "task.updated",
    )
    .await;
    let d_project = insert_active_delivery(
        &pool,
        COMPANY_A,
        ev_project,
        "my_work",
        "my_work",
        Uuid::now_v7(),
        "project.created",
    )
    .await;
    let d_reconciled = insert_active_delivery(
        &pool,
        COMPANY_A,
        ev_reconciled,
        "my_work",
        "my_work",
        TASK_1,
        "task.reconciled",
    )
    .await;
    let d_v2 = insert_active_delivery(
        &pool,
        COMPANY_A,
        ev_v2,
        "my_work",
        "my_work",
        TASK_1,
        "task.updated",
    )
    .await;
    let d_legacy_deleted = insert_active_delivery(
        &pool,
        COMPANY_A,
        ev_legacy_deleted,
        "my_work",
        "my_work",
        TASK_3,
        "task.updated",
    )
    .await;
    let d_cross_company = insert_active_delivery(
        &pool,
        COMPANY_A,
        ev_foreign,
        "my_work",
        "my_work",
        TASK_1,
        "task.updated",
    )
    .await;

    let baseline_reconciled: i64 =
        sqlx::query_scalar("SELECT count(*) FROM event WHERE kind = 'task.reconciled'")
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(baseline_reconciled, 1);

    let valid_input = ConsumeTaskInput::from_snapshot(snap(
        COMPANY_A,
        TASK_1,
        ALICE,
        Some("2027-01-15"),
        false,
        3,
    ));

    // 1. Company / subject / assignee / snapshot-older-than-event refusals.
    assert_eq!(
        run_post_registration_consume(
            &app,
            &d_valid.lease(),
            ConsumeTaskInput::from_snapshot(snap(COMPANY_B, TASK_1, FOREIGN_STAFF, None, false, 3)),
        )
        .await,
        Err(ActionError::Denied)
    );
    assert_eq!(
        run_post_registration_consume(
            &app,
            &d_valid.lease(),
            ConsumeTaskInput::from_snapshot(snap(COMPANY_A, TASK_2, ALICE, None, false, 3)),
        )
        .await,
        Err(ActionError::Invalid)
    );
    assert_eq!(
        run_post_registration_consume(
            &app,
            &d_valid.lease(),
            ConsumeTaskInput::from_snapshot(snap(COMPANY_A, TASK_1, ALICE, None, false, 2)),
        )
        .await,
        Err(ActionError::Conflict)
    );
    for bad_assignee in [FOREIGN_STAFF, Uuid::now_v7(), INACTIVE_STAFF, ERASED_STAFF] {
        assert_eq!(
            run_post_registration_consume(
                &app,
                &d_valid.lease(),
                ConsumeTaskInput::from_snapshot(snap(
                    COMPANY_A,
                    TASK_1,
                    bad_assignee,
                    None,
                    false,
                    3
                )),
            )
            .await,
            Err(ActionError::NotFound)
        );
    }

    // 2. Lease mismatches, unsupported source kinds (including feedback task.reconciled),
    //    unknown payload version, cross-company event, and empty-payload delete.
    let mut swapped_event = d_valid.clone();
    swapped_event.event_id = ev_other;
    assert_eq!(
        run_post_registration_consume(&app, &swapped_event.lease(), valid_input).await,
        Err(ActionError::Denied)
    );
    let mut swapped_sub = d_valid.clone();
    swapped_sub.subscriber = "leads".into();
    assert_eq!(
        run_post_registration_consume(&app, &swapped_sub.lease(), valid_input).await,
        Err(ActionError::Denied)
    );
    let mut bad_tok = d_valid.clone();
    bad_tok.lease_token = Uuid::now_v7();
    assert_eq!(
        run_post_registration_consume(&app, &bad_tok.lease(), valid_input).await,
        Err(ActionError::Conflict)
    );

    assert_eq!(
        run_post_registration_consume(&app, &d_project.lease(), ConsumeTaskInput::deleted()).await,
        Err(ActionError::Denied)
    );
    assert_eq!(
        run_post_registration_consume(&app, &d_reconciled.lease(), valid_input).await,
        Err(ActionError::Denied)
    );
    assert_eq!(
        run_post_registration_consume(&app, &d_v2.lease(), valid_input).await,
        Err(ActionError::Invalid)
    );
    assert_eq!(
        run_post_registration_consume(&app, &d_legacy_deleted.lease(), ConsumeTaskInput::deleted())
            .await,
        Err(ActionError::Invalid)
    );
    assert_eq!(
        run_post_registration_consume(&app, &d_cross_company.lease(), valid_input).await,
        Err(ActionError::Denied)
    );

    // 3. Disabled my_work plugin returns PluginDisabled without writes.
    sqlx::query("UPDATE plugin_state SET enabled = false WHERE plugin = 'my_work'")
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(
        run_post_registration_consume(&app, &d_valid.lease(), valid_input).await,
        Err(ActionError::PluginDisabled)
    );
    sqlx::query("UPDATE plugin_state SET enabled = true WHERE plugin = 'my_work'")
        .execute(&pool)
        .await
        .unwrap();

    // 4. Expired, delivered, and quarantined leases fail with Conflict.
    sqlx::query(
        "UPDATE event_delivery SET lease_expires_at = clock_timestamp() - interval '1 second' WHERE id = $1",
    )
    .bind(d_valid.id)
    .execute(&pool)
    .await
    .unwrap();
    assert_eq!(
        run_post_registration_consume(&app, &d_valid.lease(), valid_input).await,
        Err(ActionError::Conflict)
    );

    sqlx::query(
        "UPDATE event_delivery SET status = 'delivered', lease_token = NULL, lease_expires_at = NULL, delivered_at = clock_timestamp() WHERE id = $1",
    )
    .bind(d_valid.id)
    .execute(&pool)
    .await
    .unwrap();
    assert_eq!(
        run_post_registration_consume(&app, &d_valid.lease(), valid_input).await,
        Err(ActionError::Conflict)
    );

    sqlx::query(
        "UPDATE event_delivery SET status = 'quarantined', lease_token = NULL, lease_expires_at = NULL, delivered_at = NULL, quarantined_at = clock_timestamp(), error_code = 'delivery.poison_event' WHERE id = $1",
    )
    .bind(d_valid.id)
    .execute(&pool)
    .await
    .unwrap();
    assert_eq!(
        run_post_registration_consume(&app, &d_valid.lease(), valid_input).await,
        Err(ActionError::Conflict)
    );

    assert_eq!(counts(&pool).await, (0, 0, baseline_reconciled, 0));
}

#[sqlx::test(migrations = "../../../migrations/core")]
async fn rollback_concurrency_and_worker_restart_preserve_receipts_and_monotonic_revisions(
    pool: PgPool,
) {
    seed(&pool).await;
    let app = as_app(&pool).await;

    // 1. Transaction rollback after projection + receipt write leaves zero state and blocks ack.
    let ev_rb = insert_event(
        &pool,
        ALICE,
        COMPANY_A,
        "task.created",
        TASK_1,
        v1_payload(COMPANY_A, 1),
    )
    .await;
    insert_pending_delivery(&pool, COMPANY_A, ev_rb, "my_work", "my_work").await;
    let claimed_rb = deliveries::claim(
        &app,
        ClaimInput {
            company_id: COMPANY_A,
            subscribers: None,
            limit: Some(1),
            lease_ttl_ms: Some(60_000),
        },
    )
    .await
    .unwrap();
    let l_rb = claimed_rb[0].lease();

    {
        let mut tx = app.begin().await.unwrap();
        let (outcome, events) = execute_leased_task_consume(
            SYSTEM_ACTOR,
            &l_rb,
            ConsumeTaskInput::from_snapshot(snap(
                COMPANY_A,
                TASK_1,
                ALICE,
                Some("2027-01-10"),
                false,
                1,
            )),
            &mut tx,
        )
        .await
        .unwrap();
        assert_eq!(
            outcome.effect,
            ConsumeEffect::Upserted {
                task_id: TASK_1,
                revision: 1,
            }
        );
        assert_eq!(events.len(), 1);
        // Simulate crash before commit.
        tx.rollback().await.unwrap();
    }
    assert_eq!(counts(&pool).await, (0, 0, 0, 0));
    assert_eq!(
        deliveries::ack(
            &app,
            AckInput {
                company_id: COMPANY_A,
                delivery_id: l_rb.delivery_id(),
                lease_token: l_rb.lease_token(),
            },
        )
        .await,
        Err(ActionError::NotFound)
    );

    // 2. Restart after crash-before-commit: short lease expires, restarted worker reclaims and applies once.
    deliveries::release(
        &app,
        deliveries::ReleaseInput {
            company_id: COMPANY_A,
            delivery_id: l_rb.delivery_id(),
            lease_token: l_rb.lease_token(),
            error_code: None,
        },
    )
    .await
    .unwrap();
    let reclaimed_1 = deliveries::claim(
        &app,
        ClaimInput {
            company_id: COMPANY_A,
            subscribers: None,
            limit: Some(1),
            lease_ttl_ms: Some(60_000),
        },
    )
    .await
    .unwrap();
    assert_eq!(reclaimed_1.len(), 1);
    assert_eq!(reclaimed_1[0].attempts, 2);
    let l_restart_1 = reclaimed_1[0].lease();

    let applied_restart = run_post_registration_consume(
        &app,
        &l_restart_1,
        ConsumeTaskInput::from_snapshot(snap(
            COMPANY_A,
            TASK_1,
            ALICE,
            Some("2027-01-10"),
            false,
            1,
        )),
    )
    .await
    .unwrap();
    assert_eq!(
        applied_restart,
        ConsumeTaskOutcome {
            effect: ConsumeEffect::Upserted {
                task_id: TASK_1,
                revision: 1,
            },
            duplicate: false,
        }
    );
    assert_eq!(counts(&pool).await, (1, 1, 1, 1));

    // 3. Restart after crash-after-commit before ack: lease expires, worker reclaims (attempt 3),
    //    ConsumeTask returns duplicate=true with no second task effect, and ack succeeds.
    sqlx::query(
        "UPDATE event_delivery
         SET lease_expires_at = clock_timestamp() - interval '1 second'
         WHERE id = $1",
    )
    .bind(l_restart_1.delivery_id())
    .execute(&pool)
    .await
    .unwrap();
    let reclaimed_2 = deliveries::claim(
        &app,
        ClaimInput {
            company_id: COMPANY_A,
            subscribers: None,
            limit: Some(1),
            lease_ttl_ms: Some(60_000),
        },
    )
    .await
    .unwrap();
    assert_eq!(reclaimed_2.len(), 1);
    assert_eq!(reclaimed_2[0].attempts, 3);
    let l_restart_2 = reclaimed_2[0].lease();

    let dup_restart = run_post_registration_consume(
        &app,
        &l_restart_2,
        ConsumeTaskInput::from_snapshot(snap(
            COMPANY_A,
            TASK_1,
            ALICE,
            Some("2027-01-10"),
            false,
            1,
        )),
    )
    .await
    .unwrap();
    assert_eq!(
        dup_restart,
        ConsumeTaskOutcome {
            effect: ConsumeEffect::Upserted {
                task_id: TASK_1,
                revision: 1,
            },
            duplicate: true,
        }
    );
    assert_eq!(counts(&pool).await, (1, 1, 1, 2));
    deliveries::ack(
        &app,
        AckInput {
            company_id: COMPANY_A,
            delivery_id: l_restart_2.delivery_id(),
            lease_token: l_restart_2.lease_token(),
        },
    )
    .await
    .unwrap();

    // 4. Concurrent same-delivery execution serializes via delivery/receipt lock: one applies, one duplicates.
    let ev_same = insert_event(
        &pool,
        ALICE,
        COMPANY_A,
        "task.created",
        TASK_2,
        v1_payload(COMPANY_A, 1),
    )
    .await;
    let d_same = insert_active_delivery(
        &pool,
        COMPANY_A,
        ev_same,
        "my_work",
        "my_work",
        TASK_2,
        "task.created",
    )
    .await;
    let same_input =
        ConsumeTaskInput::from_snapshot(snap(COMPANY_A, TASK_2, BOB, Some("2027-02-01"), false, 1));
    let same_lease = d_same.lease();
    let (s1, s2) = tokio::join!(
        run_post_registration_consume(&app, &same_lease, same_input),
        run_post_registration_consume(&app, &same_lease, same_input),
    );
    let (r1, r2) = (s1.unwrap(), s2.unwrap());
    assert_ne!(r1.duplicate, r2.duplicate);
    assert_eq!(r1.effect, r2.effect);
    assert_eq!(counts(&pool).await, (2, 2, 2, 4));

    // 5. Concurrent out-of-order first-write race on TASK_3 (rev=1 vs rev=2):
    //    higher revision never lost and both deliveries receive durable receipts.
    let ev_low = insert_event(
        &pool,
        ALICE,
        COMPANY_A,
        "task.created",
        TASK_3,
        v1_payload(COMPANY_A, 1),
    )
    .await;
    let ev_high = insert_event(
        &pool,
        ALICE,
        COMPANY_A,
        "task.moved",
        TASK_3,
        v1_payload(COMPANY_A, 2),
    )
    .await;
    let d_low = insert_active_delivery(
        &pool,
        COMPANY_A,
        ev_low,
        "my_work",
        "my_work",
        TASK_3,
        "task.created",
    )
    .await;
    let d_high = insert_active_delivery(
        &pool,
        COMPANY_A,
        ev_high,
        "my_work",
        "my_work",
        TASK_3,
        "task.moved",
    )
    .await;

    let low_lease = d_low.lease();
    let high_lease = d_high.lease();
    let (o_low, o_high) = tokio::join!(
        run_post_registration_consume(
            &app,
            &low_lease,
            ConsumeTaskInput::from_snapshot(snap(
                COMPANY_A,
                TASK_3,
                ALICE,
                Some("2027-03-01"),
                false,
                1,
            )),
        ),
        run_post_registration_consume(
            &app,
            &high_lease,
            ConsumeTaskInput::from_snapshot(snap(COMPANY_A, TASK_3, BOB, None, true, 2)),
        ),
    );
    let o_low = o_low.unwrap();
    let o_high = o_high.unwrap();
    assert_eq!(
        o_high,
        ConsumeTaskOutcome {
            effect: ConsumeEffect::Removed {
                task_id: TASK_3,
                revision: 2,
            },
            duplicate: false,
        }
    );
    assert!(matches!(
        o_low.effect,
        ConsumeEffect::Upserted {
            task_id: TASK_3,
            revision: 1,
        } | ConsumeEffect::Stale {
            task_id: TASK_3,
            current_revision: 2,
        }
    ));
    assert_eq!(
        projection_row(&app, COMPANY_A, TASK_3).await,
        Some(ProjectionRow {
            company_id: COMPANY_A,
            task_id: TASK_3,
            revision: 2,
            assignee_id: None,
            due_on: None,
            removed: true,
        })
    );
    deliveries::ack(
        &app,
        AckInput {
            company_id: COMPANY_A,
            delivery_id: d_low.id,
            lease_token: d_low.lease_token,
        },
    )
    .await
    .unwrap();
    deliveries::ack(
        &app,
        AckInput {
            company_id: COMPANY_A,
            delivery_id: d_high.id,
            lease_token: d_high.lease_token,
        },
    )
    .await
    .unwrap();

    // 6. Concurrent out-of-order edit race on existing TASK_3 (rev=3 vs rev=4 active):
    //    never regresses below rev=4 and preserves valid active projection.
    let ev_e3 = insert_event(
        &pool,
        ALICE,
        COMPANY_A,
        "task.updated",
        TASK_3,
        v1_payload(COMPANY_A, 3),
    )
    .await;
    let ev_e4 = insert_event(
        &pool,
        ALICE,
        COMPANY_A,
        "task.updated",
        TASK_3,
        v1_payload(COMPANY_A, 4),
    )
    .await;
    let d_e3 = insert_active_delivery(
        &pool,
        COMPANY_A,
        ev_e3,
        "my_work",
        "my_work",
        TASK_3,
        "task.updated",
    )
    .await;
    let d_e4 = insert_active_delivery(
        &pool,
        COMPANY_A,
        ev_e4,
        "my_work",
        "my_work",
        TASK_3,
        "task.updated",
    )
    .await;
    let l_e3 = d_e3.lease();
    let l_e4 = d_e4.lease();
    let (res_e3, res_e4) = tokio::join!(
        run_post_registration_consume(
            &app,
            &l_e3,
            ConsumeTaskInput::from_snapshot(snap(
                COMPANY_A,
                TASK_3,
                ALICE,
                Some("2027-04-01"),
                false,
                3,
            )),
        ),
        run_post_registration_consume(
            &app,
            &l_e4,
            ConsumeTaskInput::from_snapshot(snap(
                COMPANY_A,
                TASK_3,
                BOB,
                Some("2027-04-05"),
                false,
                4,
            )),
        ),
    );
    assert_eq!(
        res_e4.unwrap(),
        ConsumeTaskOutcome {
            effect: ConsumeEffect::Upserted {
                task_id: TASK_3,
                revision: 4,
            },
            duplicate: false,
        }
    );
    assert!(matches!(
        res_e3.unwrap().effect,
        ConsumeEffect::Upserted {
            task_id: TASK_3,
            revision: 3,
        } | ConsumeEffect::Stale {
            task_id: TASK_3,
            current_revision: 4,
        }
    ));
    assert_eq!(
        projection_row(&app, COMPANY_A, TASK_3).await,
        Some(ProjectionRow {
            company_id: COMPANY_A,
            task_id: TASK_3,
            revision: 4,
            assignee_id: Some(BOB),
            due_on: Some("2027-04-05".to_owned()),
            removed: false,
        })
    );
    // 7. Staged first-write race: committed higher revision (rev=5) turns waiting rev=1
    //    into a durable Stale receipt without overwriting rev=5 or emitting task.reconciled;
    //    rolled-back staged insert lets waiting rev=1 apply cleanly.
    let task_4 = Uuid::from_u128(0x0190_0000_0000_7000_8000_0000_0000_2004);
    let task_5 = Uuid::from_u128(0x0190_0000_0000_7000_8000_0000_0000_2005);
    let ev_staged_commit = insert_event(
        &pool,
        ALICE,
        COMPANY_A,
        "task.created",
        task_4,
        v1_payload(COMPANY_A, 1),
    )
    .await;
    let d_staged_commit = insert_active_delivery(
        &pool,
        COMPANY_A,
        ev_staged_commit,
        "my_work",
        "my_work",
        task_4,
        "task.created",
    )
    .await;
    let mut commit_tx = app.begin().await.unwrap();
    sqlx::query(
        "INSERT INTO my_work_task_projection
         (id, created_by, company_id, task_id, revision, assignee_id, due_on, removed_at)
         VALUES ($1, $2, $3, $4, 5, $5, '2027-05-01'::date, NULL)",
    )
    .bind(Uuid::now_v7())
    .bind(ALICE)
    .bind(COMPANY_A)
    .bind(task_4)
    .bind(BOB)
    .execute(&mut *commit_tx)
    .await
    .unwrap();

    let app_clone = app.clone();
    let l_staged_commit = d_staged_commit.lease();
    let racer_commit = tokio::spawn(async move {
        run_post_registration_consume(
            &app_clone,
            &l_staged_commit,
            ConsumeTaskInput::from_snapshot(snap(
                COMPANY_A,
                task_4,
                ALICE,
                Some("2027-05-02"),
                false,
                1,
            )),
        )
        .await
    });
    tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    commit_tx.commit().await.unwrap();

    assert_eq!(
        racer_commit.await.unwrap().unwrap(),
        ConsumeTaskOutcome {
            effect: ConsumeEffect::Stale {
                task_id: task_4,
                current_revision: 5,
            },
            duplicate: false,
        }
    );
    assert_eq!(
        projection_row(&app, COMPANY_A, task_4).await,
        Some(ProjectionRow {
            company_id: COMPANY_A,
            task_id: task_4,
            revision: 5,
            assignee_id: Some(BOB),
            due_on: Some("2027-05-01".to_owned()),
            removed: false,
        })
    );
    deliveries::ack(
        &app,
        AckInput {
            company_id: COMPANY_A,
            delivery_id: d_staged_commit.id,
            lease_token: d_staged_commit.lease_token,
        },
    )
    .await
    .unwrap();

    let ev_staged_rb = insert_event(
        &pool,
        ALICE,
        COMPANY_A,
        "task.created",
        task_5,
        v1_payload(COMPANY_A, 1),
    )
    .await;
    let d_staged_rb = insert_active_delivery(
        &pool,
        COMPANY_A,
        ev_staged_rb,
        "my_work",
        "my_work",
        task_5,
        "task.created",
    )
    .await;
    let mut rb_tx = app.begin().await.unwrap();
    sqlx::query(
        "INSERT INTO my_work_task_projection
         (id, created_by, company_id, task_id, revision, assignee_id, due_on, removed_at)
         VALUES ($1, $2, $3, $4, 5, $5, NULL, NULL)",
    )
    .bind(Uuid::now_v7())
    .bind(ALICE)
    .bind(COMPANY_A)
    .bind(task_5)
    .bind(BOB)
    .execute(&mut *rb_tx)
    .await
    .unwrap();

    let app_clone = app.clone();
    let l_staged_rb = d_staged_rb.lease();
    let racer_rb = tokio::spawn(async move {
        run_post_registration_consume(
            &app_clone,
            &l_staged_rb,
            ConsumeTaskInput::from_snapshot(snap(
                COMPANY_A,
                task_5,
                ALICE,
                Some("2027-05-03"),
                false,
                1,
            )),
        )
        .await
    });
    tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    rb_tx.rollback().await.unwrap();

    assert_eq!(
        racer_rb.await.unwrap().unwrap(),
        ConsumeTaskOutcome {
            effect: ConsumeEffect::Upserted {
                task_id: task_5,
                revision: 1,
            },
            duplicate: false,
        }
    );
    assert_eq!(
        projection_row(&app, COMPANY_A, task_5).await,
        Some(ProjectionRow {
            company_id: COMPANY_A,
            task_id: task_5,
            revision: 1,
            assignee_id: Some(ALICE),
            due_on: Some("2027-05-03".to_owned()),
            removed: false,
        })
    );
}

#[test]
fn consume_outcome_round_trips_reference_fields_only() {
    for (outcome, duplicate) in [
        (
            ConsumeTaskOutcome {
                effect: ConsumeEffect::Upserted {
                    task_id: TASK_1,
                    revision: 1,
                },
                duplicate: false,
            },
            false,
        ),
        (
            ConsumeTaskOutcome {
                effect: ConsumeEffect::Removed {
                    task_id: TASK_2,
                    revision: 4,
                },
                duplicate: true,
            },
            true,
        ),
        (
            ConsumeTaskOutcome {
                effect: ConsumeEffect::Stale {
                    task_id: TASK_3,
                    current_revision: 9,
                },
                duplicate: false,
            },
            false,
        ),
    ] {
        let json = outcome.to_json_value().unwrap();
        let decoded = ConsumeTaskOutcome::deserialize(json).unwrap();
        assert_eq!(decoded, outcome);
        assert_eq!(decoded.duplicate, duplicate);
    }

    let s = snap(COMPANY_A, TASK_1, ALICE, None, false, 1);
    assert_eq!(
        ConsumeTaskInput::from(s),
        ConsumeTaskInput::from_current(CurrentTaskState::Present(s))
    );
    assert_eq!(
        ConsumeTaskInput::from(CurrentTaskState::Deleted),
        ConsumeTaskInput::deleted()
    );
}
