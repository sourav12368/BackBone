use super::*;
use backbone_core::actions::{Ctx, EventPayload, TaskEventPayload, TaskReferenceV1, run};
use serde::de::value::{Error as SerdeValueError, MapDeserializer};
use sqlx::{PgPool, Row, types::Json};

const COMPANY_A: Uuid = Uuid::from_u128(0x0190_0000_0000_7000_8000_0000_0000_00a1);
const COMPANY_B: Uuid = Uuid::from_u128(0x0190_0000_0000_7000_8000_0000_0000_00a2);

const ALICE: Uuid = Uuid::from_u128(0x0190_0000_0000_7000_8000_0000_0000_0011);
const BOB: Uuid = Uuid::from_u128(0x0190_0000_0000_7000_8000_0000_0000_0012);
const INACTIVE_STAFF: Uuid = Uuid::from_u128(0x0190_0000_0000_7000_8000_0000_0000_0013);
const ERASED_STAFF: Uuid = Uuid::from_u128(0x0190_0000_0000_7000_8000_0000_0000_0014);
const FOREIGN_STAFF: Uuid = Uuid::from_u128(0x0190_0000_0000_7000_8000_0000_0000_0021);

const TASK_1: Uuid = Uuid::from_u128(0x0190_0000_0000_7000_8000_0000_0000_1001);
const TASK_2: Uuid = Uuid::from_u128(0x0190_0000_0000_7000_8000_0000_0000_1002);
const TASK_3: Uuid = Uuid::from_u128(0x0190_0000_0000_7000_8000_0000_0000_1003);

const TOK_ALICE: [u8; 32] = [0x11; 32];
const TOK_BOB: [u8; 32] = [0x12; 32];
const TOK_INACTIVE: [u8; 32] = [0x13; 32];
const TOK_ERASED: [u8; 32] = [0x14; 32];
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
            &TOK_BOB,
        ),
        (
            INACTIVE_STAFF,
            COMPANY_A,
            "Inactive",
            "inactive@example.invalid",
            "inactive",
            false,
            &TOK_INACTIVE,
        ),
        (
            ERASED_STAFF,
            COMPANY_A,
            "Erased",
            "erased@example.invalid",
            "inactive",
            true,
            &TOK_ERASED,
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
                (gen_random_uuid(), $1, 'projects', true)",
    )
    .bind(ALICE)
    .execute(pool)
    .await
    .unwrap();
}

async fn grant(pool: &PgPool, person_id: Uuid, capability: &str, scope: &str) {
    sqlx::query(
        "INSERT INTO person_grant (id, created_by, person_id, capability, scope)
         VALUES (gen_random_uuid(), $1, $1, $2, $3)",
    )
    .bind(person_id)
    .bind(capability)
    .bind(scope)
    .execute(pool)
    .await
    .unwrap();
}

fn ctx<'a>(pool: &'a PgPool, token: &'a [u8; 32]) -> Ctx<'a> {
    Ctx {
        pool,
        session_hash: token,
    }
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
) -> ReconcileInput {
    ReconcileInput::from_snapshot(TaskSnapshot {
        company_id,
        task_id,
        assignee_id,
        due_on: due_on.map(d),
        completed,
        revision,
    })
}

async fn counts(pool: &PgPool) -> (i64, i64, i64) {
    sqlx::query_as(
        "SELECT
            (SELECT count(*) FROM my_work_task_projection),
            (SELECT count(*) FROM event),
            (SELECT count(*) FROM audit_entry)",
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
async fn applies_upsert_reassignment_completion_reopen_and_writes_single_reference_audit_and_event(
    pool: PgPool,
) {
    seed(&pool).await;
    grant(&pool, ALICE, "my_work.view", "all").await;
    grant(&pool, ALICE, "projects.view", "all").await;
    let app = as_app(&pool).await;
    let c = ctx(&app, &TOK_ALICE);

    // 1. First active write with due date.
    let out1 = run::<ReconcileTask>(
        &c,
        snap(COMPANY_A, TASK_1, ALICE, Some("2027-01-15"), false, 1),
    )
    .await
    .unwrap();
    assert_eq!(
        out1,
        ReconcileOutcome::Upserted {
            task_id: TASK_1,
            revision: 1,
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

    // 2. Reassignment and cleared due date at higher revision.
    let out2 = run::<ReconcileTask>(&c, snap(COMPANY_A, TASK_1, BOB, None, false, 2))
        .await
        .unwrap();
    assert_eq!(
        out2,
        ReconcileOutcome::Upserted {
            task_id: TASK_1,
            revision: 2,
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

    // 3. Completion clears assignment and due date while retaining removal revision.
    let out3 = run::<ReconcileTask>(
        &c,
        snap(COMPANY_A, TASK_1, BOB, Some("2027-01-20"), true, 3),
    )
    .await
    .unwrap();
    assert_eq!(
        out3,
        ReconcileOutcome::Removed {
            task_id: TASK_1,
            revision: 3,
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

    // 4. Reopen at higher revision restores active projection row.
    let out4 = run::<ReconcileTask>(
        &c,
        snap(COMPANY_A, TASK_1, ALICE, Some("2027-02-01"), false, 4),
    )
    .await
    .unwrap();
    assert_eq!(
        out4,
        ReconcileOutcome::Upserted {
            task_id: TASK_1,
            revision: 4,
        }
    );
    assert_eq!(
        projection_row(&app, COMPANY_A, TASK_1).await,
        Some(ProjectionRow {
            company_id: COMPANY_A,
            task_id: TASK_1,
            revision: 4,
            assignee_id: Some(ALICE),
            due_on: Some("2027-02-01".to_owned()),
            removed: false,
        })
    );

    // 5. Direct first-write completion (including formerly active in-company assignee) and i64::MAX boundary.
    let out5 = run::<ReconcileTask>(
        &c,
        snap(
            COMPANY_A,
            TASK_2,
            INACTIVE_STAFF,
            Some("2027-02-05"),
            true,
            1,
        ),
    )
    .await
    .unwrap();
    assert_eq!(
        out5,
        ReconcileOutcome::Removed {
            task_id: TASK_2,
            revision: 1,
        }
    );
    assert_eq!(
        projection_row(&app, COMPANY_A, TASK_2).await,
        Some(ProjectionRow {
            company_id: COMPANY_A,
            task_id: TASK_2,
            revision: 1,
            assignee_id: None,
            due_on: None,
            removed: true,
        })
    );

    let out6 = run::<ReconcileTask>(&c, snap(COMPANY_A, TASK_3, BOB, None, false, i64::MAX))
        .await
        .unwrap();
    assert_eq!(
        out6,
        ReconcileOutcome::Upserted {
            task_id: TASK_3,
            revision: i64::MAX,
        }
    );

    // Verify exact counts and reference-only event + audit rows (6 successful changes).
    assert_eq!(counts(&pool).await, (3, 6, 6));

    let events: Vec<(String, Uuid, Json<EventPayload>)> =
        sqlx::query_as("SELECT kind, subject, payload FROM event ORDER BY id ASC")
            .fetch_all(&pool)
            .await
            .unwrap();
    assert_eq!(events.len(), 6);
    for (idx, (kind, subject, Json(payload))) in events.iter().enumerate() {
        assert_eq!(kind, "task.reconciled");
        let expected_rev = match idx {
            0 => 1,
            1 => 2,
            2 => 3,
            3 => 4,
            4 => 1,
            5 => i64::MAX,
            _ => unreachable!(),
        };
        let expected_subject = match idx {
            0..=3 => TASK_1,
            4 => TASK_2,
            5 => TASK_3,
            _ => unreachable!(),
        };
        assert_eq!(*subject, expected_subject);
        assert_eq!(
            *payload,
            EventPayload::Task(TaskEventPayload::V1(
                TaskReferenceV1::new(COMPANY_A, expected_rev).unwrap()
            ))
        );
    }

    type AuditRow = (Option<Uuid>, String, Uuid, Option<String>, Option<String>);
    let audits: Vec<AuditRow> = sqlx::query_as(
        "SELECT actor, action, subject, before::text, after::text FROM audit_entry ORDER BY id ASC",
    )
    .fetch_all(&pool)
    .await
    .unwrap();
    assert_eq!(audits.len(), 6);
    for (idx, (actor, action, subject, before, after)) in audits.iter().enumerate() {
        assert_eq!(*actor, Some(ALICE));
        assert_eq!(action, "my_work.task_reconcile");
        assert!(before.is_none());
        assert!(after.is_none());
        let expected_subject = match idx {
            0..=3 => TASK_1,
            4 => TASK_2,
            5 => TASK_3,
            _ => unreachable!(),
        };
        assert_eq!(*subject, expected_subject);
    }
}

#[sqlx::test(migrations = "../../../migrations/core")]
async fn refuses_duplicate_stale_and_non_positive_revisions_without_writes(pool: PgPool) {
    seed(&pool).await;
    grant(&pool, ALICE, "my_work.view", "all").await;
    grant(&pool, ALICE, "projects.view", "all").await;
    let app = as_app(&pool).await;
    let c = ctx(&app, &TOK_ALICE);

    run::<ReconcileTask>(
        &c,
        snap(COMPANY_A, TASK_1, ALICE, Some("2027-01-15"), false, 2),
    )
    .await
    .unwrap();

    let before = counts(&pool).await;

    // Duplicate and stale against active row.
    for bad in [
        snap(COMPANY_A, TASK_1, BOB, Some("2027-01-18"), false, 2),
        snap(COMPANY_A, TASK_1, BOB, Some("2027-01-18"), false, 1),
        snap(COMPANY_A, TASK_1, BOB, None, true, 2),
        snap(COMPANY_A, TASK_1, BOB, None, true, 1),
    ] {
        assert_eq!(
            run::<ReconcileTask>(&c, bad).await,
            Err(ActionError::Conflict)
        );
    }
    assert_eq!(counts(&pool).await, before);
    assert_eq!(
        projection_row(&app, COMPANY_A, TASK_1).await,
        Some(ProjectionRow {
            company_id: COMPANY_A,
            task_id: TASK_1,
            revision: 2,
            assignee_id: Some(ALICE),
            due_on: Some("2027-01-15".to_owned()),
            removed: false,
        })
    );

    // Advance to removed tombstone at revision 4, then refuse duplicate/stale active resurrection.
    run::<ReconcileTask>(&c, snap(COMPANY_A, TASK_1, ALICE, None, true, 4))
        .await
        .unwrap();
    let before_tombstone = counts(&pool).await;

    for bad in [
        snap(COMPANY_A, TASK_1, BOB, Some("2027-01-19"), false, 4),
        snap(COMPANY_A, TASK_1, BOB, Some("2027-01-19"), false, 3),
        snap(COMPANY_A, TASK_1, ALICE, None, true, 4),
        snap(COMPANY_A, TASK_1, ALICE, None, true, 2),
    ] {
        assert_eq!(
            run::<ReconcileTask>(&c, bad).await,
            Err(ActionError::Conflict)
        );
    }
    assert_eq!(counts(&pool).await, before_tombstone);
    assert_eq!(
        projection_row(&app, COMPANY_A, TASK_1).await,
        Some(ProjectionRow {
            company_id: COMPANY_A,
            task_id: TASK_1,
            revision: 4,
            assignee_id: None,
            due_on: None,
            removed: true,
        })
    );

    // Non-positive revisions on fresh task are invalid.
    for rev in [0_i64, -1, i64::MIN] {
        assert_eq!(
            run::<ReconcileTask>(&c, snap(COMPANY_A, TASK_2, ALICE, None, false, rev)).await,
            Err(ActionError::Invalid)
        );
    }
    assert_eq!(counts(&pool).await, before_tombstone);
}

#[sqlx::test(migrations = "../../../migrations/core")]
async fn enforces_all_scope_on_both_plugins_switches_denies_and_live_session(pool: PgPool) {
    seed(&pool).await;
    let app = as_app(&pool).await;
    let valid = snap(COMPANY_A, TASK_1, ALICE, Some("2027-01-15"), false, 1);

    // Neither grant.
    assert_eq!(
        run::<ReconcileTask>(&ctx(&app, &TOK_ALICE), valid).await,
        Err(ActionError::Denied)
    );

    // Only my_work.view All (missing projects.view).
    grant(&pool, ALICE, "my_work.view", "all").await;
    assert_eq!(
        run::<ReconcileTask>(&ctx(&app, &TOK_ALICE), valid).await,
        Err(ActionError::Denied)
    );

    // projects.view at own or team, and projects.edit All without projects.view All -> all denied.
    for (cap, scope) in [
        ("projects.view", "own"),
        ("projects.view", "team"),
        ("projects.edit", "all"),
    ] {
        grant(&pool, ALICE, cap, scope).await;
        assert_eq!(
            run::<ReconcileTask>(&ctx(&app, &TOK_ALICE), valid).await,
            Err(ActionError::Denied)
        );
        sqlx::query("DELETE FROM person_grant WHERE person_id = $1 AND capability = $2")
            .bind(ALICE)
            .bind(cap)
            .execute(&pool)
            .await
            .unwrap();
    }

    // projects.view All, but my_work.view downgraded to own or team -> denied.
    grant(&pool, ALICE, "projects.view", "all").await;
    for scope in ["own", "team"] {
        sqlx::query("UPDATE person_grant SET scope = $2 WHERE person_id = $1 AND capability = 'my_work.view'")
            .bind(ALICE)
            .bind(scope)
            .execute(&pool)
            .await
            .unwrap();
        assert_eq!(
            run::<ReconcileTask>(&ctx(&app, &TOK_ALICE), valid).await,
            Err(ActionError::Denied)
        );
    }

    // Restore my_work.view All, then verify role_deny overrides on either capability.
    sqlx::query("UPDATE person_grant SET scope = 'all' WHERE person_id = $1 AND capability = 'my_work.view'")
        .bind(ALICE)
        .execute(&pool)
        .await
        .unwrap();
    let role_id = Uuid::now_v7();
    sqlx::query(
        "INSERT INTO role (id, created_by, name, superadmin) VALUES ($1, $2, 'Ops', false)",
    )
    .bind(role_id)
    .bind(ALICE)
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query("INSERT INTO person_role (id, created_by, person_id, role_id) VALUES (gen_random_uuid(), $1, $1, $2)")
        .bind(ALICE)
        .bind(role_id)
        .execute(&pool)
        .await
        .unwrap();

    for (denied_cap, source) in [
        ("my_work.view", "owner_switch"),
        ("projects.view", "owner_switch"),
        ("projects.view", "grid"),
    ] {
        sqlx::query(
            "INSERT INTO role_deny (id, created_by, role_id, capability, source)
             VALUES (gen_random_uuid(), $1, $2, $3, $4)",
        )
        .bind(ALICE)
        .bind(role_id)
        .bind(denied_cap)
        .bind(source)
        .execute(&pool)
        .await
        .unwrap();
        assert_eq!(
            run::<ReconcileTask>(&ctx(&app, &TOK_ALICE), valid).await,
            Err(ActionError::Denied)
        );
        sqlx::query("DELETE FROM role_deny WHERE role_id = $1")
            .bind(role_id)
            .execute(&pool)
            .await
            .unwrap();
    }

    // Either plugin disabled returns PluginDisabled without writes.
    for plugin in ["my_work", "projects"] {
        sqlx::query("UPDATE plugin_state SET enabled = false WHERE plugin = $1")
            .bind(plugin)
            .execute(&pool)
            .await
            .unwrap();
        assert_eq!(
            run::<ReconcileTask>(&ctx(&app, &TOK_ALICE), valid).await,
            Err(ActionError::PluginDisabled)
        );
        sqlx::query("UPDATE plugin_state SET enabled = true WHERE plugin = $1")
            .bind(plugin)
            .execute(&pool)
            .await
            .unwrap();
    }

    // Inactive, erased, unknown, and expired callers are denied.
    grant(&pool, INACTIVE_STAFF, "my_work.view", "all").await;
    grant(&pool, INACTIVE_STAFF, "projects.view", "all").await;
    grant(&pool, ERASED_STAFF, "my_work.view", "all").await;
    grant(&pool, ERASED_STAFF, "projects.view", "all").await;
    assert_eq!(
        run::<ReconcileTask>(&ctx(&app, &TOK_INACTIVE), valid).await,
        Err(ActionError::Denied)
    );
    assert_eq!(
        run::<ReconcileTask>(&ctx(&app, &TOK_ERASED), valid).await,
        Err(ActionError::Denied)
    );
    assert_eq!(
        run::<ReconcileTask>(&ctx(&app, &[0x99; 32]), valid).await,
        Err(ActionError::Denied)
    );

    sqlx::query("UPDATE session SET expires_at = now() - interval '1 minute' WHERE person_id = $1")
        .bind(ALICE)
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(
        run::<ReconcileTask>(&ctx(&app, &TOK_ALICE), valid).await,
        Err(ActionError::Denied)
    );
    assert_eq!(counts(&pool).await, (0, 0, 0));

    // Restoring live session succeeds.
    sqlx::query("UPDATE session SET expires_at = now() + interval '1 hour' WHERE person_id = $1")
        .bind(ALICE)
        .execute(&pool)
        .await
        .unwrap();
    run::<ReconcileTask>(&ctx(&app, &TOK_ALICE), valid)
        .await
        .unwrap();
    assert_eq!(counts(&pool).await, (1, 1, 1));

    // Superadmin role satisfies All scope on both capabilities when both plugins are enabled,
    // and still returns PluginDisabled when either plugin is disabled.
    let super_role = Uuid::now_v7();
    sqlx::query(
        "INSERT INTO role (id, created_by, name, superadmin) VALUES ($1, $2, 'Owner', true)",
    )
    .bind(super_role)
    .bind(ALICE)
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO person_role (id, created_by, person_id, role_id)
         VALUES (gen_random_uuid(), $1, $2, $3)",
    )
    .bind(ALICE)
    .bind(BOB)
    .bind(super_role)
    .execute(&pool)
    .await
    .unwrap();
    run::<ReconcileTask>(
        &ctx(&app, &TOK_BOB),
        snap(COMPANY_A, TASK_2, ALICE, Some("2027-01-16"), false, 1),
    )
    .await
    .unwrap();
    assert_eq!(counts(&pool).await, (2, 2, 2));

    sqlx::query("UPDATE plugin_state SET enabled = false WHERE plugin = 'projects'")
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(
        run::<ReconcileTask>(
            &ctx(&app, &TOK_BOB),
            snap(COMPANY_A, TASK_3, ALICE, None, false, 1),
        )
        .await,
        Err(ActionError::PluginDisabled)
    );
    assert_eq!(counts(&pool).await, (2, 2, 2));
}

#[sqlx::test(migrations = "../../../migrations/core")]
async fn enforces_company_isolation_assignee_validity_and_server_only_deserialization(
    pool: PgPool,
) {
    seed(&pool).await;
    grant(&pool, ALICE, "my_work.view", "all").await;
    grant(&pool, ALICE, "projects.view", "all").await;
    grant(&pool, FOREIGN_STAFF, "my_work.view", "all").await;
    grant(&pool, FOREIGN_STAFF, "projects.view", "all").await;
    let app = as_app(&pool).await;
    let c_alice = ctx(&app, &TOK_ALICE);

    // Arbitrary snapshots cannot be deserialized from JSON/HTTP/API/automation inputs.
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
    assert!(ReconcileInput::deserialize(raw).is_err());

    // My Work declares task.reconciled in publishes and never subscribes to it (no activation).
    let my_work_manifest = &backbone_core::plugin::registry().unwrap()[crate::ID];
    assert!(
        my_work_manifest
            .events
            .publishes
            .iter()
            .any(|kind| kind == "task.reconciled")
    );
    assert_eq!(
        my_work_manifest.events.listens,
        ["task.created", "task.updated", "task.moved"]
    );
    assert!(
        !my_work_manifest
            .events
            .listens
            .iter()
            .any(|kind| kind == "task.reconciled")
    );

    // Foreign snapshot company_id is refused even with All scope.
    assert_eq!(
        run::<ReconcileTask>(
            &c_alice,
            snap(COMPANY_B, TASK_1, FOREIGN_STAFF, None, false, 1),
        )
        .await,
        Err(ActionError::Denied)
    );

    // Nil IDs / open nil assignee are invalid.
    for invalid in [
        snap(Uuid::nil(), TASK_1, ALICE, None, false, 1),
        snap(COMPANY_A, Uuid::nil(), ALICE, None, false, 1),
        snap(COMPANY_A, TASK_1, Uuid::nil(), None, false, 1),
    ] {
        assert_eq!(
            run::<ReconcileTask>(&c_alice, invalid).await,
            Err(ActionError::Invalid)
        );
    }

    // Foreign, unknown, inactive, and erased assignees are refused for active snapshots.
    for bad_assignee in [FOREIGN_STAFF, Uuid::now_v7(), INACTIVE_STAFF, ERASED_STAFF] {
        assert_eq!(
            run::<ReconcileTask>(
                &c_alice,
                snap(
                    COMPANY_A,
                    TASK_1,
                    bad_assignee,
                    Some("2027-01-15"),
                    false,
                    1
                ),
            )
            .await,
            Err(ActionError::NotFound)
        );
    }

    // Foreign and unknown assignees are also refused on completed snapshots.
    for bad_assignee in [FOREIGN_STAFF, Uuid::now_v7()] {
        assert_eq!(
            run::<ReconcileTask>(
                &c_alice,
                snap(COMPANY_A, TASK_1, bad_assignee, None, true, 1),
            )
            .await,
            Err(ActionError::NotFound)
        );
    }

    assert_eq!(counts(&pool).await, (0, 0, 0));

    // Foreign company actor can only write inside COMPANY_B; COMPANY_A remains isolated.
    run::<ReconcileTask>(
        &ctx(&app, &TOK_FOREIGN),
        snap(
            COMPANY_B,
            TASK_1,
            FOREIGN_STAFF,
            Some("2027-03-01"),
            false,
            1,
        ),
    )
    .await
    .unwrap();
    assert_eq!(projection_row(&app, COMPANY_A, TASK_1).await, None);
    assert_eq!(
        projection_row(&app, COMPANY_B, TASK_1).await,
        Some(ProjectionRow {
            company_id: COMPANY_B,
            task_id: TASK_1,
            revision: 1,
            assignee_id: Some(FOREIGN_STAFF),
            due_on: Some("2027-03-01".to_owned()),
            removed: false,
        })
    );
}

struct ReconcileRollbackProbe;

impl Action for ReconcileRollbackProbe {
    const NAME: &'static str = "my_work.task_reconcile";
    const CAPABILITY: &'static str = "my_work.view";
    const AUTHORITY: AuthorityKind = AuthorityKind::Session;
    const CHANGES_ACCESS: bool = false;
    type Input = ReconcileInput;
    type Output = ReconcileOutcome;

    async fn authorize(
        access: &Access,
        input: &ReconcileInput,
        tx: &mut Tx<'_>,
    ) -> Result<Scope, ActionError> {
        ReconcileTask::authorize(access, input, tx).await
    }

    async fn execute(
        _: &Access,
        _: ReconcileInput,
        _: &mut Tx<'_>,
    ) -> Result<(ReconcileOutcome, Vec<Event>), ActionError> {
        unreachable!()
    }

    async fn execute_events(
        access: &Access,
        input: ReconcileInput,
        tx: &mut Tx<'_>,
    ) -> Result<(ReconcileOutcome, Vec<ActionEvent>), ActionError> {
        let _ = ReconcileTask::execute_events(access, input, tx).await?;
        Err(ActionError::Conflict)
    }
}

#[sqlx::test(migrations = "../../../migrations/core")]
async fn rollback_and_concurrent_first_write_and_edit_races_preserve_monotonic_revisions(
    pool: PgPool,
) {
    seed(&pool).await;
    grant(&pool, ALICE, "my_work.view", "all").await;
    grant(&pool, ALICE, "projects.view", "all").await;
    let app = as_app(&pool).await;

    // 0. Runner transaction rollback after projection write leaves zero projection/event/audit rows.
    assert_eq!(
        run::<ReconcileRollbackProbe>(
            &ctx(&app, &TOK_ALICE),
            snap(COMPANY_A, TASK_1, ALICE, Some("2027-01-10"), false, 1),
        )
        .await,
        Err(ActionError::Conflict)
    );
    assert_eq!(counts(&pool).await, (0, 0, 0));

    // 1. Rollback of a staged conflicting insert allows the waiting action to succeed cleanly.
    let mut held_tx = app.begin().await.unwrap();
    sqlx::query(
        "INSERT INTO my_work_task_projection
         (id, created_by, company_id, task_id, revision, assignee_id, due_on, removed_at)
         VALUES ($1, $2, $3, $4, 5, $5, NULL, NULL)",
    )
    .bind(Uuid::now_v7())
    .bind(ALICE)
    .bind(COMPANY_A)
    .bind(TASK_1)
    .bind(BOB)
    .execute(&mut *held_tx)
    .await
    .unwrap();

    let app_clone = app.clone();
    let waiter = tokio::spawn(async move {
        run::<ReconcileTask>(
            &ctx(&app_clone, &TOK_ALICE),
            snap(COMPANY_A, TASK_1, ALICE, Some("2027-01-10"), false, 1),
        )
        .await
    });

    tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    held_tx.rollback().await.unwrap();

    assert_eq!(
        waiter.await.unwrap(),
        Ok(ReconcileOutcome::Upserted {
            task_id: TASK_1,
            revision: 1,
        })
    );
    assert_eq!(counts(&pool).await, (1, 1, 1));

    // 2. Concurrent first-write race at identical revision (rev=1 on TASK_2):
    // exactly one succeeds and one fails with Conflict; 1 row, 1 event, 1 audit.
    let c1 = ctx(&app, &TOK_ALICE);
    let c2 = ctx(&app, &TOK_ALICE);
    let (r1, r2) = tokio::join!(
        run::<ReconcileTask>(
            &c1,
            snap(COMPANY_A, TASK_2, ALICE, Some("2027-01-15"), false, 1)
        ),
        run::<ReconcileTask>(
            &c2,
            snap(COMPANY_A, TASK_2, BOB, Some("2027-01-16"), false, 1)
        ),
    );
    match (&r1, &r2) {
        (Ok(_), Err(ActionError::Conflict)) | (Err(ActionError::Conflict), Ok(_)) => {}
        other => panic!("expected one winner and one conflict, got {other:?}"),
    }
    assert_eq!(counts(&pool).await, (2, 2, 2));

    // 3. Staged first-write race where higher revision (rev=3) commits first and
    // slower lower revision (rev=2) fails closed with Conflict and zero extra writes.
    let mut first_tx = app.begin().await.unwrap();
    sqlx::query(
        "INSERT INTO my_work_task_projection
         (id, created_by, company_id, task_id, revision, assignee_id, due_on, removed_at)
         VALUES ($1, $2, $3, $4, 3, $5, '2027-02-01'::date, NULL)",
    )
    .bind(Uuid::now_v7())
    .bind(ALICE)
    .bind(COMPANY_A)
    .bind(TASK_3)
    .bind(BOB)
    .execute(&mut *first_tx)
    .await
    .unwrap();

    let app_clone = app.clone();
    let stale_racer = tokio::spawn(async move {
        run::<ReconcileTask>(
            &ctx(&app_clone, &TOK_ALICE),
            snap(COMPANY_A, TASK_3, ALICE, Some("2027-01-20"), false, 2),
        )
        .await
    });

    tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    first_tx.commit().await.unwrap();

    assert_eq!(stale_racer.await.unwrap(), Err(ActionError::Conflict));
    assert_eq!(
        projection_row(&app, COMPANY_A, TASK_3).await,
        Some(ProjectionRow {
            company_id: COMPANY_A,
            task_id: TASK_3,
            revision: 3,
            assignee_id: Some(BOB),
            due_on: Some("2027-02-01".to_owned()),
            removed: false,
        })
    );
    // Counts unchanged (no extra event or audit from the rejected rev=2 racer).
    assert_eq!(counts(&pool).await, (3, 2, 2));

    // 4. Concurrent edit race on existing TASK_3 (rev=3 -> rev=4 vs rev=4):
    // one updates/completes and one fails with Conflict.
    let (e1, e2) = tokio::join!(
        run::<ReconcileTask>(
            &c1,
            snap(COMPANY_A, TASK_3, ALICE, Some("2027-02-10"), false, 4)
        ),
        run::<ReconcileTask>(
            &c2,
            snap(COMPANY_A, TASK_3, BOB, Some("2027-02-10"), true, 4)
        ),
    );
    match (&e1, &e2) {
        (Ok(ReconcileOutcome::Upserted { revision: 4, .. }), Err(ActionError::Conflict)) => {
            assert_eq!(
                projection_row(&app, COMPANY_A, TASK_3).await,
                Some(ProjectionRow {
                    company_id: COMPANY_A,
                    task_id: TASK_3,
                    revision: 4,
                    assignee_id: Some(ALICE),
                    due_on: Some("2027-02-10".to_owned()),
                    removed: false,
                })
            );
        }
        (Err(ActionError::Conflict), Ok(ReconcileOutcome::Removed { revision: 4, .. })) => {
            assert_eq!(
                projection_row(&app, COMPANY_A, TASK_3).await,
                Some(ProjectionRow {
                    company_id: COMPANY_A,
                    task_id: TASK_3,
                    revision: 4,
                    assignee_id: None,
                    due_on: None,
                    removed: true,
                })
            );
        }
        other => panic!("expected one winner and one conflict on edit race, got {other:?}"),
    }
    assert_eq!(counts(&pool).await, (3, 3, 3));

    // 5. Concurrent out-of-order edit race (rev=5 vs rev=6 on TASK_3):
    // revision never regresses below 6.
    let (o1, o2) = tokio::join!(
        run::<ReconcileTask>(
            &c1,
            snap(COMPANY_A, TASK_3, ALICE, Some("2027-03-01"), false, 5)
        ),
        run::<ReconcileTask>(&c2, snap(COMPANY_A, TASK_3, BOB, None, true, 6)),
    );
    assert!(o2.is_ok(), "highest revision must always succeed: {o2:?}");
    assert!(
        matches!(o1, Ok(_) | Err(ActionError::Conflict)),
        "lower revision either commits first or conflicts: {o1:?}"
    );
    assert_eq!(
        projection_row(&app, COMPANY_A, TASK_3).await,
        Some(ProjectionRow {
            company_id: COMPANY_A,
            task_id: TASK_3,
            revision: 6,
            assignee_id: None,
            due_on: None,
            removed: true,
        })
    );
}
