//! The `payroll` plugin. Its manifest is `plugin.toml`; its tables live in `migrations/payroll`.
pub mod actions;
#[cfg(test)]
mod app_role_tests;
pub mod calc;
pub mod formula;
pub mod pdf;
pub mod queries;
pub mod screens;
#[cfg(test)]
mod testing;

use backbone_core::db;
use sqlx::PgPool;

pub const ID: &str = "payroll";

static MIGRATIONS: sqlx::migrate::Migrator = sqlx::migrate!("../../../migrations/payroll");

/// Create or update this plugin's own tables.
pub async fn migrate(pool: &PgPool) -> Result<(), sqlx::migrate::MigrateError> {
    db::migrate_plugin(pool, ID, &MIGRATIONS).await
}

#[cfg(test)]
mod tests {
    #[test]
    fn id_matches_the_manifest() {
        let plugins = backbone_core::plugin::registry().unwrap();
        assert_eq!(plugins[super::ID].id, super::ID);
    }
}
