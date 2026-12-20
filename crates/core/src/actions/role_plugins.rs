//! Role-scoped plugin switches.
//!
//! A restriction is a `role_deny` row for `<plugin>.view`. The permission check in
//! `access` already turns a plugin off for everyone holding such a role, so the
//! switch is enforced on the server and not only hidden in the menu.
use super::*;
use crate::plugin::registry;
use serde::Deserialize;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RoleSwitch {
    pub role_id: Uuid,
    pub plugin: String,
    pub available: bool,
    /// The caller has seen the dependency warning and wants to go ahead.
    #[serde(default)]
    pub acknowledged: bool,
}

impl Validate for RoleSwitch {
    fn validate(&self) -> Result<(), ActionError> {
        if !registry()
            .map_err(|_| ActionError::Storage)?
            .contains_key(&self.plugin)
        {
            return Err(ActionError::Invalid);
        }
        Ok(())
    }
}

#[derive(Serialize, Debug, PartialEq, Eq)]
pub struct RolePlugin {
    pub plugin: String,
    pub available: bool,
}

/// Plugins that would stop working for the role if `plugin` were switched.
async fn warnings(
    role_id: Uuid,
    plugin: &str,
    available: bool,
    tx: &mut Tx<'_>,
) -> Result<Vec<String>, ActionError> {
    let plugins = registry().map_err(|_| ActionError::Storage)?;
    let restricted: Vec<String> =
        sqlx::query_scalar!("SELECT capability FROM role_deny WHERE role_id=$1", role_id)
            .fetch_all(&mut **tx)
            .await?
            .into_iter()
            .filter_map(|c| c.strip_suffix(".view").map(String::from))
            .collect();
    let switched_on = sqlx::query_scalar!("SELECT plugin FROM plugin_state WHERE enabled")
        .fetch_all(&mut **tx)
        .await?;
    // A plugin the owner has not switched on for the company cannot break.
    let usable = |id: &str| !restricted.iter().any(|r| r == id);
    let live = |id: &str| switched_on.iter().any(|p| p == id);
    let mut found: Vec<String> = if available {
        plugins[plugin]
            .prerequisites()
            .filter(|id| live(id) && !usable(id))
            .map(String::from)
            .collect()
    } else {
        plugins
            .values()
            .filter(|p| live(&p.id) && usable(&p.id) && p.prerequisites().any(|id| id == plugin))
            .map(|p| p.id.clone())
            .collect()
    };
    found.sort();
    Ok(found)
}

async fn editable_role(role_id: Uuid, tx: &mut Tx<'_>) -> Result<(), ActionError> {
    let superadmin = sqlx::query_scalar!("SELECT superadmin FROM role WHERE id=$1", role_id)
        .fetch_optional(&mut **tx)
        .await?
        .ok_or(ActionError::NotFound)?;
    if superadmin {
        // The owner role always reaches every plugin; restricting it would do nothing.
        return Err(ActionError::Invalid);
    }
    Ok(())
}

pub struct SetForRole;

impl Action for SetForRole {
    const NAME: &'static str = "core.plugin_role_set";
    const CAPABILITY: &'static str = "superadmin";
    const AUTHORITY: AuthorityKind = AuthorityKind::Session;
    const CHANGES_ACCESS: bool = true;
    type Input = RoleSwitch;
    type Output = ();

    async fn authorize(
        access: &Access,
        input: &RoleSwitch,
        tx: &mut Tx<'_>,
    ) -> Result<Scope, ActionError> {
        if access.scope != Scope::All {
            return Err(ActionError::Denied);
        }
        editable_role(input.role_id, tx).await?;
        let blockers = warnings(input.role_id, &input.plugin, input.available, tx).await?;
        if !blockers.is_empty() && !input.acknowledged {
            return Err(ActionError::Dependencies(blockers));
        }
        Ok(Scope::All)
    }

    async fn execute(
        access: &Access,
        input: RoleSwitch,
        tx: &mut Tx<'_>,
    ) -> Result<((), Vec<Event>), ActionError> {
        let capability = format!("{}.view", input.plugin);
        if input.available {
            sqlx::query!(
                "DELETE FROM role_deny WHERE role_id=$1 AND capability=$2",
                input.role_id,
                capability
            )
            .execute(&mut **tx)
            .await?;
        } else {
            sqlx::query!(
                "INSERT INTO role_deny (id,created_by,role_id,capability)
                VALUES ($1,$2,$3,$4) ON CONFLICT (role_id,capability) DO NOTHING",
                Uuid::now_v7(),
                access.actor,
                input.role_id,
                capability
            )
            .execute(&mut **tx)
            .await?;
        }
        Ok((
            (),
            vec![Event {
                kind: "plugin.role_changed",
                subject: input.role_id,
            }],
        ))
    }
}

/// Every plugin and whether the role can reach it.
pub async fn for_role(ctx: &Ctx<'_>, role_id: Uuid) -> Result<Vec<RolePlugin>, ActionError> {
    let mut tx = ctx.pool.begin().await?;
    let access = authorize_read(ctx, "core", SetForRole::CAPABILITY, &mut tx).await?;
    if access.scope != Scope::All {
        return Err(ActionError::Denied);
    }
    sqlx::query_scalar!("SELECT 1 FROM role WHERE id=$1", role_id)
        .fetch_optional(&mut *tx)
        .await?
        .ok_or(ActionError::NotFound)?;
    let denied: Vec<String> =
        sqlx::query_scalar!("SELECT capability FROM role_deny WHERE role_id=$1", role_id)
            .fetch_all(&mut *tx)
            .await?;
    tx.commit().await?;
    Ok(registry()
        .map_err(|_| ActionError::Storage)?
        .keys()
        .map(|id| RolePlugin {
            plugin: id.clone(),
            available: !denied.contains(&format!("{id}.view")),
        })
        .collect())
}

/// What the dependency warning would say, so the screen can ask before saving.
pub async fn preview(
    ctx: &Ctx<'_>,
    role_id: Uuid,
    plugin: &str,
    available: bool,
) -> Result<Vec<String>, ActionError> {
    if !registry()
        .map_err(|_| ActionError::Storage)?
        .contains_key(plugin)
    {
        return Err(ActionError::Invalid);
    }
    let mut tx = ctx.pool.begin().await?;
    let access = authorize_read(ctx, "core", SetForRole::CAPABILITY, &mut tx).await?;
    if access.scope != Scope::All {
        return Err(ActionError::Denied);
    }
    editable_role(role_id, &mut tx).await?;
    let found = warnings(role_id, plugin, available, &mut tx).await?;
    tx.commit().await?;
    Ok(found)
}
