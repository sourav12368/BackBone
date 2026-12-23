//! The `whatsapp` plugin. Its manifest is `plugin.toml`; its tables live in
//! `migrations/whatsapp`. Nothing here talks to Meta: sending goes through a [`outbound::Sender`]
//! and only the stand-in exists until the owner supplies credentials (decision 0046).
use backbone_core::db;
use sqlx::PgPool;

pub mod calls;
pub mod contacts;
pub mod inbound;
pub mod outbound;
pub mod phone;
pub mod queries;
#[cfg(test)]
mod scenarios;
pub mod screens;
pub mod send;
pub mod settings;
pub mod templates;
#[cfg(test)]
mod testing;

pub const ID: &str = "whatsapp";

static MIGRATIONS: sqlx::migrate::Migrator = sqlx::migrate!("../../../migrations/whatsapp");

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
