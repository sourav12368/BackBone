//! The `automation` plugin: WHEN / IF / THEN rules that run as their creator (decision 0042).
//! Its manifest is `plugin.toml`; its tables live in `migrations/automation`.
use backbone_core::db;
use sqlx::PgPool;

pub mod actions;
pub mod catalogue;
pub mod guard;
pub mod model;
pub mod queries;
pub mod scheduled;
pub mod templates;

#[cfg(test)]
mod testing;

pub const ID: &str = "automation";

static MIGRATIONS: sqlx::migrate::Migrator = sqlx::migrate!("../../../migrations/automation");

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
