//! The `my_work` plugin. Its manifest is `plugin.toml`; its tables live in `migrations/my_work`.
use backbone_core::db;
use sqlx::PgPool;

pub mod actions;
pub mod occurrences;
pub mod projection;
pub mod queries;
pub mod scheduled;
pub mod windows;

pub const ID: &str = "my_work";

static MIGRATIONS: sqlx::migrate::Migrator = sqlx::migrate!("../../../migrations/my_work");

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
