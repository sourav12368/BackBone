//! The `leads` plugin. Its manifest is `plugin.toml`; its tables live in `migrations/leads`.

pub mod assign;
pub mod calls;
pub mod contact;
pub mod contact_log;
pub mod duplicates;
pub mod erase;
pub mod followups;
pub mod import;
pub mod intake;
pub mod lead;
pub mod merge;
pub mod pipeline;
pub mod queries;
pub mod radar;
pub mod reassign;
pub mod screens;
pub mod stage_move;
// Shared fixtures; later lead actions use the parts the pipeline tests do not.
#[cfg(test)]
#[allow(dead_code)]
mod testing;
use backbone_core::db;
use sqlx::PgPool;

pub const ID: &str = "leads";

static MIGRATIONS: sqlx::migrate::Migrator = sqlx::migrate!("../../../migrations/leads");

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
