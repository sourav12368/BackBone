//! The `reports` plugin. Its manifest is `plugin.toml`; its tables live in `migrations/reports`.
use backbone_core::db;
use sqlx::PgPool;

pub mod actions;
pub mod deliver;
pub mod queries;
#[cfg(test)]
mod scenarios;
pub mod screens;
#[cfg(test)]
mod testing;

pub const ID: &str = "reports";

static MIGRATIONS: sqlx::migrate::Migrator = sqlx::migrate!("../../../migrations/reports");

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
