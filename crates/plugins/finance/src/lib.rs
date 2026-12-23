//! The `finance` plugin. Its manifest is `plugin.toml`; its tables live in `migrations/finance`.
pub mod actions;
pub mod calls;
pub mod mail;
pub mod pdf;
pub mod queries;
pub mod screens;
#[cfg(test)]
#[allow(dead_code)]
mod testing;
pub mod totals;

use backbone_core::db;
use sqlx::PgPool;

pub const ID: &str = "finance";

static KIT: std::sync::OnceLock<backbone_core::brand::Kit> = std::sync::OnceLock::new();

/// Hand the brand kit to the plugin once at start-up; invoice PDFs are drawn from it.
pub fn set_kit(kit: backbone_core::brand::Kit) {
    let _ = KIT.set(kit);
}

pub(crate) fn kit() -> Option<&'static backbone_core::brand::Kit> {
    KIT.get()
}

static MIGRATIONS: sqlx::migrate::Migrator = sqlx::migrate!("../../../migrations/finance");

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
