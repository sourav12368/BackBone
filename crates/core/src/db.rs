use sqlx::postgres::PgPoolOptions;
use std::time::Duration;

pub use sqlx::PgPool;

pub async fn connect(url: &str) -> Result<PgPool, sqlx::Error> {
    PgPoolOptions::new()
        .acquire_timeout(Duration::from_secs(3))
        .connect(url)
        .await
}

pub async fn migrate(pool: &PgPool) -> Result<(), sqlx::migrate::MigrateError> {
    sqlx::migrate!("../../migrations/core").run(pool).await
}

/// Apply one plugin's migrations. Each plugin records its own progress in
/// `_sqlx_migrations_<id>`, so its version numbers never collide with core's
/// or another plugin's. Run core first, then plugins in dependency order.
pub async fn migrate_plugin(
    pool: &PgPool,
    id: &str,
    migrator: &sqlx::migrate::Migrator,
) -> Result<(), sqlx::migrate::MigrateError> {
    if id.is_empty() || !id.bytes().all(|b| b.is_ascii_lowercase() || b == b'_') {
        return Err(sqlx::migrate::MigrateError::Execute(sqlx::Error::Protocol(
            "plugin id".into(),
        )));
    }
    let mut own = sqlx::migrate::Migrator::with_migrations(migrator.migrations.to_vec());
    own.dangerous_set_table_name(format!("_sqlx_migrations_{id}"));
    own.run(pool).await
}

pub async fn ready(pool: &PgPool) -> bool {
    sqlx::query!("SELECT id FROM company LIMIT 0")
        .fetch_optional(pool)
        .await
        .is_ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use sqlx::SqlSafeStr;
    use sqlx::migrate::{Migration, MigrationType, Migrator};

    fn one(version: i64, sql: &'static str) -> Migrator {
        Migrator::with_migrations(vec![Migration::new(
            version,
            "t".into(),
            MigrationType::Simple,
            sqlx::AssertSqlSafe(sql).into_sql_str(),
            false,
        )])
    }

    #[sqlx::test(migrations = "../../migrations/core")]
    async fn plugin_migrations_use_their_own_table_and_rerun_safely(pool: PgPool) {
        let m = one(1, "CREATE TABLE my_work_probe (id int)");
        migrate_plugin(&pool, "my_work", &m).await.unwrap();
        migrate_plugin(&pool, "my_work", &m).await.unwrap();
        // Same version number in another plugin does not collide with the first.
        migrate_plugin(
            &pool,
            "projects",
            &one(1, "CREATE TABLE projects_probe (id int)"),
        )
        .await
        .unwrap();
        let tables: Vec<String> = sqlx::query_scalar(
            "SELECT table_name::text FROM information_schema.tables
             WHERE table_schema = current_schema() AND table_name LIKE '\\_sqlx\\_migrations%' ORDER BY 1",
        )
        .fetch_all(&pool)
        .await
        .unwrap();
        assert_eq!(
            tables,
            [
                "_sqlx_migrations",
                "_sqlx_migrations_my_work",
                "_sqlx_migrations_projects"
            ]
        );
        let core: i64 = sqlx::query_scalar("SELECT count(*) FROM _sqlx_migrations")
            .fetch_one(&pool)
            .await
            .unwrap();
        assert!(core >= 20);
    }

    #[sqlx::test(migrations = "../../migrations/core")]
    async fn refuses_an_unsafe_plugin_id_and_leaves_no_table(pool: PgPool) {
        let bad = migrate_plugin(&pool, "x\"; DROP TABLE company; --", &one(1, "SELECT 1")).await;
        assert!(bad.is_err());
        assert!(
            sqlx::query("SELECT 1 FROM company LIMIT 0")
                .execute(&pool)
                .await
                .is_ok()
        );
    }
}
