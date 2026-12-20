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

#[derive(Serialize, Clone, Debug, PartialEq, Eq)]
pub struct RoleChoice {
    pub id: Uuid,
    pub name: String,
    pub superadmin: bool,
    pub members: i64,
}

#[derive(Serialize, Clone, Debug, PartialEq, Eq)]
pub struct RolePluginStatus {
    pub plugin: String,
    pub company_enabled: bool,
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

async fn editable_role(actor: Uuid, role_id: Uuid, tx: &mut Tx<'_>) -> Result<(), ActionError> {
    let superadmin = sqlx::query_scalar!(
        "SELECT r.superadmin
         FROM role r
         JOIN person creator ON creator.id = r.created_by
         WHERE r.id = $1
           AND creator.company_id = (
               SELECT company_id FROM person
               WHERE id = $2 AND status = 'active' AND anonymized_at IS NULL
           )",
        role_id,
        actor
    )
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
        editable_role(access.actor, input.role_id, tx).await?;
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
                "DELETE FROM role_deny WHERE role_id=$1 AND capability=$2 AND source='grid'",
                input.role_id,
                capability
            )
            .execute(&mut **tx)
            .await?;
            sqlx::query!(
                "INSERT INTO role_deny (id,created_by,role_id,capability,source)
                VALUES ($1,$2,$3,$4,'owner_switch') ON CONFLICT (role_id,capability) DO NOTHING",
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

/// Same-company roles and their same-company member counts, owner role first.
pub async fn roles(ctx: &Ctx<'_>) -> Result<Vec<RoleChoice>, ActionError> {
    let mut tx = ctx.pool.begin().await?;
    let access = authorize_read(ctx, "core", SetForRole::CAPABILITY, &mut tx).await?;
    if access.scope != Scope::All {
        return Err(ActionError::Denied);
    }
    let company_id = sqlx::query_scalar!(
        "SELECT company_id FROM person WHERE id=$1 AND status='active' AND anonymized_at IS NULL",
        access.actor
    )
    .fetch_one(&mut *tx)
    .await?;
    let rows = sqlx::query!(
        r#"SELECT r.id, r.name, r.superadmin,
            (SELECT count(*) FROM person_role pr
             JOIN person p ON p.id=pr.person_id
             WHERE pr.role_id=r.id AND p.company_id=$1 AND p.anonymized_at IS NULL) AS "members!"
           FROM role r
           JOIN person creator ON creator.id=r.created_by
           WHERE creator.company_id=$1
           ORDER BY r.superadmin DESC, lower(r.name), r.id"#,
        company_id
    )
    .fetch_all(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(rows
        .into_iter()
        .map(|r| RoleChoice {
            id: r.id,
            name: r.name,
            superadmin: r.superadmin,
            members: r.members,
        })
        .collect())
}

/// Every plugin, its company switch state, and whether an editable role can reach it.
pub async fn board(ctx: &Ctx<'_>, role_id: Uuid) -> Result<Vec<RolePluginStatus>, ActionError> {
    let mut tx = ctx.pool.begin().await?;
    let access = authorize_read(ctx, "core", SetForRole::CAPABILITY, &mut tx).await?;
    if access.scope != Scope::All {
        return Err(ActionError::Denied);
    }
    editable_role(access.actor, role_id, &mut tx).await?;
    let denied: Vec<String> =
        sqlx::query_scalar!("SELECT capability FROM role_deny WHERE role_id=$1", role_id)
            .fetch_all(&mut *tx)
            .await?;
    let switched_on = sqlx::query_scalar!("SELECT plugin FROM plugin_state WHERE enabled")
        .fetch_all(&mut *tx)
        .await?;
    tx.commit().await?;
    Ok(registry()
        .map_err(|_| ActionError::Storage)?
        .keys()
        .map(|id| RolePluginStatus {
            plugin: id.clone(),
            company_enabled: switched_on.iter().any(|p| p == id),
            available: !denied.contains(&format!("{id}.view")),
        })
        .collect())
}

/// Every plugin and whether the role can reach it.
pub async fn for_role(ctx: &Ctx<'_>, role_id: Uuid) -> Result<Vec<RolePlugin>, ActionError> {
    let mut tx = ctx.pool.begin().await?;
    let access = authorize_read(ctx, "core", SetForRole::CAPABILITY, &mut tx).await?;
    if access.scope != Scope::All {
        return Err(ActionError::Denied);
    }
    sqlx::query_scalar!(
        "SELECT 1
         FROM role r
         JOIN person creator ON creator.id = r.created_by
         WHERE r.id = $1
           AND creator.company_id = (
               SELECT company_id FROM person
               WHERE id = $2 AND status = 'active' AND anonymized_at IS NULL
           )",
        role_id,
        access.actor
    )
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
    editable_role(access.actor, role_id, &mut tx).await?;
    let found = warnings(role_id, plugin, available, &mut tx).await?;
    tx.commit().await?;
    Ok(found)
}
