use sqlx::migrate::{Migration, MigrationType, Migrator};
use sqlx::{PgPool, Row, SqlSafeStr};
use uuid::Uuid;

const COMPANY_A: Uuid = Uuid::from_u128(0xa1);
const COMPANY_B: Uuid = Uuid::from_u128(0xa2);
const ALICE: Uuid = Uuid::from_u128(0x11);
const BOB: Uuid = Uuid::from_u128(0x12);
const FOREIGN_USER: Uuid = Uuid::from_u128(0x21);
const TASK_1: Uuid = Uuid::from_u128(0x1001);
const TASK_2: Uuid = Uuid::from_u128(0x1002);
const TASK_3: Uuid = Uuid::from_u128(0x1003);

async fn seed_company_and_staff(pool: &PgPool) {
    sqlx::raw_sql(
        r#"
        INSERT INTO company (id, created_by, name, timezone, currency, week_start, country)
        VALUES ('00000000-0000-0000-0000-0000000000a1', '00000000-0000-0000-0000-000000000011', 'One', 'UTC', 'GBP', 1, 'GB');
        INSERT INTO person (id, company_id, created_by, name, email, status) VALUES
          ('00000000-0000-0000-0000-000000000011', '00000000-0000-0000-0000-0000000000a1', '00000000-0000-0000-0000-000000000011', 'Alice', 'alice@example.invalid', 'active'),
          ('00000000-0000-0000-0000-000000000012', '00000000-0000-0000-0000-0000000000a1', '00000000-0000-0000-0000-000000000011', 'Bob', 'bob@example.invalid', 'active');
        "#,
    )
    .execute(pool)
    .await
    .unwrap();
}

async fn apply_init_app_grants(pool: &PgPool) {
    let script = include_str!("../../../../deploy/init-app.sh");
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

fn sqlstate(err: &sqlx::Error) -> Option<String> {
    err.as_database_error()
        .and_then(|db| db.code().map(|c| c.into_owned()))
}

#[sqlx::test(migrations = "../../../migrations/core")]
async fn fresh_install_creates_reference_only_projection_table_and_grants(pool: PgPool) {
    // Fresh grants run cleanly before any my_work tables exist.
    apply_init_app_grants(&pool).await;

    backbone_plugin_my_work::migrate(&pool).await.unwrap();
    backbone_plugin_my_work::migrate(&pool).await.unwrap();

    let columns: Vec<String> = sqlx::query_scalar(
        "SELECT column_name::text
         FROM information_schema.columns
         WHERE table_schema = current_schema()
           AND table_name = 'my_work_task_projection'
         ORDER BY ordinal_position",
    )
    .fetch_all(&pool)
    .await
    .unwrap();
    assert_eq!(
        columns,
        [
            "id",
            "created_at",
            "updated_at",
            "created_by",
            "company_id",
            "task_id",
            "revision",
            "assignee_id",
            "due_on",
            "removed_at",
        ]
    );
    assert!(!columns.iter().any(|c| c == "title"));

    let referenced_tables: Vec<String> = sqlx::query_scalar(
        "SELECT DISTINCT ccu.table_name::text
         FROM information_schema.table_constraints tc
         JOIN information_schema.constraint_column_usage ccu
           ON ccu.constraint_name = tc.constraint_name
          AND ccu.constraint_schema = tc.constraint_schema
         WHERE tc.table_schema = current_schema()
           AND tc.table_name = 'my_work_task_projection'
           AND tc.constraint_type = 'FOREIGN KEY'
         ORDER BY 1",
    )
    .fetch_all(&pool)
    .await
    .unwrap();
    assert_eq!(referenced_tables, ["company", "person"]);

    let projects_tables: i64 = sqlx::query_scalar(
        "SELECT count(*)
         FROM information_schema.tables
         WHERE table_schema = current_schema()
           AND table_name LIKE 'projects\\_%'",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(projects_tables, 0);

    apply_init_app_grants(&pool).await;

    let table_privs: (bool, bool, bool) = sqlx::query_as(
        "SELECT
            has_table_privilege('app', 'my_work_task_projection', 'DELETE'),
            has_table_privilege('app', 'my_work_task_projection', 'TRUNCATE'),
            has_table_privilege('app', 'my_work_task_projection', 'REFERENCES')",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(table_privs, (false, false, false));
}

#[sqlx::test(migrations = "../../../migrations/core")]
async fn upgrade_from_duties_migration_preserves_data_and_revokes_excess_grants(pool: PgPool) {
    seed_company_and_staff(&pool).await;

    // Simulate an existing install that only applied 0001_duties.sql.
    let v1 = Migrator::with_migrations(vec![Migration::new(
        1,
        "duties".into(),
        MigrationType::Simple,
        sqlx::AssertSqlSafe(include_str!(
            "../../../../migrations/my_work/0001_duties.sql"
        ))
        .into_sql_str(),
        false,
    )]);
    backbone_core::db::migrate_plugin(&pool, backbone_plugin_my_work::ID, &v1)
        .await
        .unwrap();

    let duty_id = Uuid::now_v7();
    sqlx::query(
        "INSERT INTO my_work_duty (id, created_by, assignee_id, title, cadence, starts_on)
         VALUES ($1, $2, $2, 'Open the till', 'daily', '2027-01-04')",
    )
    .bind(duty_id)
    .bind(ALICE)
    .execute(&pool)
    .await
    .unwrap();

    apply_init_app_grants(&pool).await;

    // Upgrade by applying remaining my_work migrations (0002_task_projection.sql).
    backbone_plugin_my_work::migrate(&pool).await.unwrap();

    let preserved_title: String =
        sqlx::query_scalar("SELECT title FROM my_work_duty WHERE id = $1")
            .bind(duty_id)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(preserved_title, "Open the till");

    // Simulate overly broad grants before re-running deploy/init-app.sh on upgrade.
    sqlx::raw_sql("GRANT ALL ON my_work_task_projection TO app;")
        .execute(&pool)
        .await
        .unwrap();
    let app = as_app(&pool).await;

    for col in ["id", "created_at", "updated_at", "created_by"] {
        let can_select: bool = sqlx::query_scalar(
            "SELECT has_column_privilege('app', 'my_work_task_projection', $1, 'SELECT')",
        )
        .bind(col)
        .fetch_one(&pool)
        .await
        .unwrap();
        assert!(!can_select, "SELECT on {col} must be revoked on upgrade");
    }
    for col in [
        "company_id",
        "task_id",
        "revision",
        "assignee_id",
        "due_on",
        "removed_at",
    ] {
        let can_select: bool = sqlx::query_scalar(
            "SELECT has_column_privilege('app', 'my_work_task_projection', $1, 'SELECT')",
        )
        .bind(col)
        .fetch_one(&pool)
        .await
        .unwrap();
        assert!(can_select, "SELECT on {col} must be granted on upgrade");
    }

    let delete_err = sqlx::query("DELETE FROM my_work_task_projection")
        .execute(&app)
        .await
        .unwrap_err();
    assert_eq!(sqlstate(&delete_err).as_deref(), Some("42501"));

    let truncate_err = sqlx::query("TRUNCATE my_work_task_projection")
        .execute(&app)
        .await
        .unwrap_err();
    assert_eq!(sqlstate(&truncate_err).as_deref(), Some("42501"));
}

#[sqlx::test(migrations = "../../../migrations/core")]
async fn accepts_active_undated_reassigned_removed_and_reopened_rows_under_app_role(pool: PgPool) {
    seed_company_and_staff(&pool).await;
    backbone_plugin_my_work::migrate(&pool).await.unwrap();
    let app = as_app(&pool).await;

    // Minimum positive revision (1) with a due date.
    sqlx::query(
        "INSERT INTO my_work_task_projection
         (id, created_by, company_id, task_id, revision, assignee_id, due_on, removed_at)
         VALUES ($1, $2, $3, $4, 1, $5, '2027-01-15'::date, NULL)",
    )
    .bind(Uuid::now_v7())
    .bind(ALICE)
    .bind(COMPANY_A)
    .bind(TASK_1)
    .bind(ALICE)
    .execute(&app)
    .await
    .unwrap();

    // Upsert/update reassigns to Bob with an updated due date at revision 2.
    sqlx::query(
        "INSERT INTO my_work_task_projection
         (id, created_by, company_id, task_id, revision, assignee_id, due_on, removed_at)
         VALUES ($1, $2, $3, $4, 2, $5, '2027-02-01'::date, NULL)
         ON CONFLICT (company_id, task_id) DO UPDATE
         SET revision = EXCLUDED.revision,
             assignee_id = EXCLUDED.assignee_id,
             due_on = EXCLUDED.due_on,
             removed_at = EXCLUDED.removed_at,
             updated_at = now()
         WHERE my_work_task_projection.revision < EXCLUDED.revision",
    )
    .bind(Uuid::now_v7())
    .bind(BOB)
    .bind(COMPANY_A)
    .bind(TASK_1)
    .bind(BOB)
    .execute(&app)
    .await
    .unwrap();

    let row = sqlx::query(
        "SELECT company_id, task_id, revision, assignee_id, due_on::text AS due_on, removed_at IS NULL AS is_active
         FROM my_work_task_projection
         WHERE company_id = $1 AND task_id = $2",
    )
    .bind(COMPANY_A)
    .bind(TASK_1)
    .fetch_one(&app)
    .await
    .unwrap();
    assert_eq!(row.get::<Uuid, _>("company_id"), COMPANY_A);
    assert_eq!(row.get::<Uuid, _>("task_id"), TASK_1);
    assert_eq!(row.get::<i64, _>("revision"), 2);
    assert_eq!(row.get::<Option<Uuid>, _>("assignee_id"), Some(BOB));
    assert_eq!(
        row.get::<Option<String>, _>("due_on").as_deref(),
        Some("2027-02-01")
    );
    assert!(row.get::<bool, _>("is_active"));

    // Transition to removal marker clearing personal assignee and due_on.
    sqlx::query(
        "UPDATE my_work_task_projection
         SET revision = 3, assignee_id = NULL, due_on = NULL, removed_at = now(), updated_at = now()
         WHERE company_id = $1 AND task_id = $2",
    )
    .bind(COMPANY_A)
    .bind(TASK_1)
    .execute(&app)
    .await
    .unwrap();

    let tombstone = sqlx::query(
        "SELECT revision, assignee_id, due_on::text AS due_on, removed_at IS NOT NULL AS is_removed
         FROM my_work_task_projection
         WHERE company_id = $1 AND task_id = $2",
    )
    .bind(COMPANY_A)
    .bind(TASK_1)
    .fetch_one(&app)
    .await
    .unwrap();
    assert_eq!(tombstone.get::<i64, _>("revision"), 3);
    assert_eq!(tombstone.get::<Option<Uuid>, _>("assignee_id"), None);
    assert_eq!(tombstone.get::<Option<String>, _>("due_on"), None);
    assert!(tombstone.get::<bool, _>("is_removed"));

    // Reopen back to active at revision 4 with no due date.
    sqlx::query(
        "UPDATE my_work_task_projection
         SET revision = 4, assignee_id = $3, due_on = NULL, removed_at = NULL, updated_at = now()
         WHERE company_id = $1 AND task_id = $2",
    )
    .bind(COMPANY_A)
    .bind(TASK_1)
    .bind(ALICE)
    .execute(&app)
    .await
    .unwrap();

    // Direct out-of-order tombstone insert and undated task at i64::MAX revision boundary.
    sqlx::query(
        "INSERT INTO my_work_task_projection
         (id, created_by, company_id, task_id, revision, assignee_id, due_on, removed_at)
         VALUES ($1, $2, $3, $4, 4, NULL, NULL, now())",
    )
    .bind(Uuid::now_v7())
    .bind(ALICE)
    .bind(COMPANY_A)
    .bind(TASK_2)
    .execute(&app)
    .await
    .unwrap();

    sqlx::query(
        "INSERT INTO my_work_task_projection
         (id, created_by, company_id, task_id, revision, assignee_id, due_on, removed_at)
         VALUES ($1, $2, $3, $4, $5, $6, NULL, NULL)",
    )
    .bind(Uuid::now_v7())
    .bind(ALICE)
    .bind(COMPANY_A)
    .bind(TASK_3)
    .bind(i64::MAX)
    .bind(BOB)
    .execute(&app)
    .await
    .unwrap();
}

#[sqlx::test(migrations = "../../../migrations/core")]
async fn enforces_uniqueness_per_company_and_task(pool: PgPool) {
    seed_company_and_staff(&pool).await;
    sqlx::raw_sql(
        r#"
        DROP INDEX company_single_install;
        INSERT INTO company (id, created_by, name, timezone, currency, week_start, country)
        VALUES ('00000000-0000-0000-0000-0000000000a2', '00000000-0000-0000-0000-000000000021', 'Two', 'UTC', 'GBP', 1, 'GB');
        INSERT INTO person (id, company_id, created_by, name, email, status)
        VALUES ('00000000-0000-0000-0000-000000000021', '00000000-0000-0000-0000-0000000000a2', '00000000-0000-0000-0000-000000000021', 'Foreign', 'foreign@example.invalid', 'active');
        "#,
    )
    .execute(&pool)
    .await
    .unwrap();
    backbone_plugin_my_work::migrate(&pool).await.unwrap();
    let app = as_app(&pool).await;

    sqlx::query(
        "INSERT INTO my_work_task_projection
         (id, created_by, company_id, task_id, revision, assignee_id, due_on, removed_at)
         VALUES ($1, $2, $3, $4, 1, $2, '2027-01-15'::date, NULL)",
    )
    .bind(Uuid::now_v7())
    .bind(ALICE)
    .bind(COMPANY_A)
    .bind(TASK_1)
    .execute(&app)
    .await
    .unwrap();

    // Duplicate (company_a, task_1) is rejected even with a different state or revision.
    let dup = sqlx::query(
        "INSERT INTO my_work_task_projection
         (id, created_by, company_id, task_id, revision, assignee_id, due_on, removed_at)
         VALUES ($1, $2, $3, $4, 2, NULL, NULL, now())",
    )
    .bind(Uuid::now_v7())
    .bind(ALICE)
    .bind(COMPANY_A)
    .bind(TASK_1)
    .execute(&app)
    .await
    .unwrap_err();
    assert_eq!(sqlstate(&dup).as_deref(), Some("23505"));

    // Same task_id under company_b is distinct because the key is (company_id, task_id).
    sqlx::query(
        "INSERT INTO my_work_task_projection
         (id, created_by, company_id, task_id, revision, assignee_id, due_on, removed_at)
         VALUES ($1, $2, $3, $4, 1, $2, NULL, NULL)",
    )
    .bind(Uuid::now_v7())
    .bind(FOREIGN_USER)
    .bind(COMPANY_B)
    .bind(TASK_1)
    .execute(&app)
    .await
    .unwrap();
}

#[sqlx::test(migrations = "../../../migrations/core")]
async fn refuses_invalid_rows_and_forbidden_app_writes(pool: PgPool) {
    seed_company_and_staff(&pool).await;
    backbone_plugin_my_work::migrate(&pool).await.unwrap();
    let app = as_app(&pool).await;

    // Non-positive revisions on insert.
    for bad_rev in [0_i64, -1, i64::MIN] {
        let err = sqlx::query(
            "INSERT INTO my_work_task_projection
             (id, created_by, company_id, task_id, revision, assignee_id, due_on, removed_at)
             VALUES ($1, $2, $3, $4, $5, $2, NULL, NULL)",
        )
        .bind(Uuid::now_v7())
        .bind(ALICE)
        .bind(COMPANY_A)
        .bind(TASK_1)
        .bind(bad_rev)
        .execute(&app)
        .await
        .unwrap_err();
        assert_eq!(
            sqlstate(&err).as_deref(),
            Some("23514"),
            "revision {bad_rev} must fail check constraint"
        );
    }

    // Nil task_id.
    let nil_task = sqlx::query(
        "INSERT INTO my_work_task_projection
         (id, created_by, company_id, task_id, revision, assignee_id, due_on, removed_at)
         VALUES ($1, $2, $3, $4, 1, $2, NULL, NULL)",
    )
    .bind(Uuid::now_v7())
    .bind(ALICE)
    .bind(COMPANY_A)
    .bind(Uuid::nil())
    .execute(&app)
    .await
    .unwrap_err();
    assert_eq!(sqlstate(&nil_task).as_deref(), Some("23514"));

    // Active row without an assignee.
    let active_no_assignee = sqlx::query(
        "INSERT INTO my_work_task_projection
         (id, created_by, company_id, task_id, revision, assignee_id, due_on, removed_at)
         VALUES ($1, $2, $3, $4, 1, NULL, '2027-01-15'::date, NULL)",
    )
    .bind(Uuid::now_v7())
    .bind(ALICE)
    .bind(COMPANY_A)
    .bind(TASK_1)
    .execute(&app)
    .await
    .unwrap_err();
    assert_eq!(sqlstate(&active_no_assignee).as_deref(), Some("23514"));

    // Removed rows retaining assignee_id, due_on, or both.
    for (assignee, due) in [
        (Some(ALICE), None),
        (None, Some("2027-01-15")),
        (Some(ALICE), Some("2027-01-15")),
    ] {
        let err = sqlx::query(
            "INSERT INTO my_work_task_projection
             (id, created_by, company_id, task_id, revision, assignee_id, due_on, removed_at)
             VALUES ($1, $2, $3, $4, 1, $5, $6::text::date, now())",
        )
        .bind(Uuid::now_v7())
        .bind(ALICE)
        .bind(COMPANY_A)
        .bind(TASK_1)
        .bind(assignee)
        .bind(due)
        .execute(&app)
        .await
        .unwrap_err();
        assert_eq!(
            sqlstate(&err).as_deref(),
            Some("23514"),
            "removed row with assignee={assignee:?} due={due:?} must fail check constraint"
        );
    }

    // Foreign key failures for unknown company or unknown assignee.
    let unknown_company = sqlx::query(
        "INSERT INTO my_work_task_projection
         (id, created_by, company_id, task_id, revision, assignee_id, due_on, removed_at)
         VALUES ($1, $2, $3, $4, 1, $2, NULL, NULL)",
    )
    .bind(Uuid::now_v7())
    .bind(ALICE)
    .bind(Uuid::now_v7())
    .bind(TASK_1)
    .execute(&app)
    .await
    .unwrap_err();
    assert_eq!(sqlstate(&unknown_company).as_deref(), Some("23503"));

    let unknown_assignee = sqlx::query(
        "INSERT INTO my_work_task_projection
         (id, created_by, company_id, task_id, revision, assignee_id, due_on, removed_at)
         VALUES ($1, $2, $3, $4, 1, $5, NULL, NULL)",
    )
    .bind(Uuid::now_v7())
    .bind(ALICE)
    .bind(COMPANY_A)
    .bind(TASK_1)
    .bind(Uuid::now_v7())
    .execute(&app)
    .await
    .unwrap_err();
    assert_eq!(sqlstate(&unknown_assignee).as_deref(), Some("23503"));

    // Seed one valid active row, then test invalid updates and forbidden column privileges.
    sqlx::query(
        "INSERT INTO my_work_task_projection
         (id, created_by, company_id, task_id, revision, assignee_id, due_on, removed_at)
         VALUES ($1, $2, $3, $4, 1, $2, '2027-01-15'::date, NULL)",
    )
    .bind(Uuid::now_v7())
    .bind(ALICE)
    .bind(COMPANY_A)
    .bind(TASK_1)
    .execute(&app)
    .await
    .unwrap();

    for bad_update in [
        "UPDATE my_work_task_projection SET revision = 0 WHERE task_id = $1",
        "UPDATE my_work_task_projection SET removed_at = now() WHERE task_id = $1",
        "UPDATE my_work_task_projection SET removed_at = now(), assignee_id = NULL WHERE task_id = $1",
        "UPDATE my_work_task_projection SET removed_at = now(), due_on = NULL WHERE task_id = $1",
        "UPDATE my_work_task_projection SET assignee_id = NULL, due_on = NULL WHERE task_id = $1",
    ] {
        let err = sqlx::query(bad_update)
            .bind(TASK_1)
            .execute(&app)
            .await
            .unwrap_err();
        assert_eq!(
            sqlstate(&err).as_deref(),
            Some("23514"),
            "invalid update must fail check constraint: {bad_update}"
        );
    }

    for forbidden in [
        "SELECT id FROM my_work_task_projection",
        "SELECT created_at FROM my_work_task_projection",
        "SELECT updated_at FROM my_work_task_projection",
        "SELECT created_by FROM my_work_task_projection",
        "DELETE FROM my_work_task_projection",
        "TRUNCATE my_work_task_projection",
        "UPDATE my_work_task_projection SET id = id",
        "UPDATE my_work_task_projection SET created_at = now()",
        "UPDATE my_work_task_projection SET created_by = created_by",
        "UPDATE my_work_task_projection SET company_id = company_id",
        "UPDATE my_work_task_projection SET task_id = task_id",
    ] {
        let err = sqlx::query(forbidden).execute(&app).await.unwrap_err();
        assert_eq!(
            sqlstate(&err).as_deref(),
            Some("42501"),
            "expected insufficient_privilege for: {forbidden}"
        );
    }
}
