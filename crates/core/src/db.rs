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

pub async fn ready(pool: &PgPool) -> bool {
    sqlx::query!("SELECT id FROM company LIMIT 0")
        .fetch_optional(pool)
        .await
        .is_ok()
}
