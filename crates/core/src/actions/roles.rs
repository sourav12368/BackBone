//! Role cards, the permission grid and role assignment.
//!
//! A role is a card with a name and one grid. Each grid cell is `off` (a
//! deliberate refusal, stored in `role_deny`), or `own`, `team` or `all` (a
//! grant, stored in `role_grant`). A capability with no cell is unset and
//! neutral, as decision 0018 requires. Effective access is always computed from
//! these rows on the server (`person_capability`); nothing here trusts a screen.

use super::*;
use crate::plugin::registry;
use serde::Deserialize;
use std::collections::BTreeSet;

const NAME_MAX: usize = 60;
const CORE_CAPABILITIES: &[&str] = &["admin.people", "admin.roles", "admin.settings"];

/// Every capability that may appear in a grid: core ones, then each plugin's.
pub fn catalogue() -> Result<Vec<String>, ActionError> {
    let mut all: Vec<String> = CORE_CAPABILITIES.iter().map(|c| (*c).to_owned()).collect();
    for plugin in registry().map_err(|_| ActionError::Storage)?.values() {
        all.extend(plugin.capabilities.iter().map(|c| c.id.clone()));
    }
    Ok(all)
}

#[derive(Deserialize, Serialize, Debug, Clone, Copy, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum Level {
    Off,
    Own,
    Team,
    All,
}

impl Level {
    fn from_scope(scope: &str) -> Option<Self> {
        match scope {
            "own" => Some(Self::Own),
            "team" => Some(Self::Team),
            "all" => Some(Self::All),
            _ => None,
        }
    }

    fn scope(self) -> Option<&'static str> {
        match self {
            Self::Off => None,
            Self::Own => Some("own"),
            Self::Team => Some("team"),
            Self::All => Some("all"),
        }
    }
}

#[derive(Deserialize, Serialize, Debug, Clone, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Cell {
    pub capability: String,
    pub level: Level,
}

#[derive(Deserialize, Debug, Clone)]
#[serde(deny_unknown_fields)]
pub struct RoleInput {
    /// `None` creates a new role card; `Some` edits that card.
    pub id: Option<Uuid>,
    pub name: String,
    /// The whole grid. Capabilities left out are unset.
    pub grid: Vec<Cell>,
}

impl Validate for RoleInput {
    fn validate(&self) -> Result<(), ActionError> {
        let name = self.name.trim();
        if name.is_empty() || name.chars().count() > NAME_MAX || name.chars().any(char::is_control)
        {
            return Err(ActionError::Invalid);
        }
        let known: BTreeSet<String> = catalogue()?.into_iter().collect();
        let mut seen = BTreeSet::new();
        for cell in &self.grid {
            if !known.contains(&cell.capability) || !seen.insert(cell.capability.as_str()) {
                return Err(ActionError::Invalid);
            }
        }
        Ok(())
    }
}

pub struct Save;

impl Action for Save {
    const NAME: &'static str = "core.role_save";
    const CAPABILITY: &'static str = "admin.roles";
    const AUTHORITY: AuthorityKind = AuthorityKind::Session;
    const CHANGES_ACCESS: bool = true;
    type Input = RoleInput;
    type Output = Uuid;

    async fn authorize(
        access: &Access,
        _: &RoleInput,
        _: &mut Tx<'_>,
    ) -> Result<Scope, ActionError> {
        if access.scope != Scope::All {
            return Err(ActionError::Denied);
        }
        Ok(Scope::All)
    }

    async fn execute(
        access: &Access,
        input: RoleInput,
        tx: &mut Tx<'_>,
    ) -> Result<(Uuid, Vec<Event>), ActionError> {
        let name = input.name.trim();
        let id = match input.id {
            Some(id) => {
                let role = sqlx::query!("SELECT superadmin FROM role WHERE id=$1 FOR UPDATE", id)
                    .fetch_optional(&mut **tx)
                    .await?
                    .ok_or(ActionError::NotFound)?;
                if role.superadmin {
                    return Err(ActionError::Denied);
                }
                let clash = sqlx::query_scalar!(
                    r#"SELECT EXISTS(SELECT 1 FROM role WHERE lower(name)=lower($1) AND id<>$2) AS "e!""#,
                    name,
                    id
                )
                .fetch_one(&mut **tx)
                .await?;
                if clash {
                    return Err(ActionError::Conflict);
                }
                sqlx::query!(
                    "UPDATE role SET name=$1, updated_at=now() WHERE id=$2",
                    name,
                    id
                )
                .execute(&mut **tx)
                .await?;
                sqlx::query!("DELETE FROM role_grant WHERE role_id=$1", id)
                    .execute(&mut **tx)
                    .await?;
                sqlx::query!("DELETE FROM role_deny WHERE role_id=$1", id)
                    .execute(&mut **tx)
                    .await?;
                id
            }
            None => {
                let id = Uuid::now_v7();
                let clash = sqlx::query_scalar!(
                    r#"SELECT EXISTS(SELECT 1 FROM role WHERE lower(name)=lower($1)) AS "e!""#,
                    name
                )
                .fetch_one(&mut **tx)
                .await?;
                if clash {
                    return Err(ActionError::Conflict);
                }
                sqlx::query!(
                    "INSERT INTO role (id, created_by, name) VALUES ($1,$2,$3)",
                    id,
                    access.actor,
                    name
                )
                .execute(&mut **tx)
                .await?;
                id
            }
        };
        for cell in &input.grid {
            match cell.level.scope() {
                Some(scope) => {
                    sqlx::query!(
                        "INSERT INTO role_grant (id, created_by, role_id, capability, scope)
                         VALUES ($1,$2,$3,$4,$5)",
                        Uuid::now_v7(),
                        access.actor,
                        id,
                        cell.capability,
                        scope
                    )
                    .execute(&mut **tx)
                    .await?;
                }
                None => {
                    sqlx::query!(
                        "INSERT INTO role_deny (id, created_by, role_id, capability)
                         VALUES ($1,$2,$3,$4)",
                        Uuid::now_v7(),
                        access.actor,
                        id,
                        cell.capability
                    )
                    .execute(&mut **tx)
                    .await?;
                }
            }
        }
        Ok((
            id,
            vec![Event {
                kind: "role.changed",
                subject: id,
            }],
        ))
    }
}

#[derive(Deserialize, Debug, Clone, Copy)]
#[serde(deny_unknown_fields)]
pub struct AssignInput {
    pub person: Uuid,
    pub role: Uuid,
    /// `true` gives the role, `false` takes it away.
    pub assigned: bool,
}

impl Validate for AssignInput {
    fn validate(&self) -> Result<(), ActionError> {
        if self.person.is_nil() || self.role.is_nil() {
            return Err(ActionError::Invalid);
        }
        Ok(())
    }
}

pub struct Assign;

impl Action for Assign {
    const NAME: &'static str = "core.role_assign";
    const CAPABILITY: &'static str = "admin.roles";
    const AUTHORITY: AuthorityKind = AuthorityKind::Session;
    const CHANGES_ACCESS: bool = true;
    type Input = AssignInput;
    type Output = ();

    async fn authorize(
        access: &Access,
        input: &AssignInput,
        tx: &mut Tx<'_>,
    ) -> Result<Scope, ActionError> {
        if access.scope != Scope::All {
            return Err(ActionError::Denied);
        }
        let role = sqlx::query!("SELECT superadmin FROM role WHERE id=$1", input.role)
            .fetch_optional(&mut **tx)
            .await?
            .ok_or(ActionError::NotFound)?;
        // The owner role is never handed out or taken away from a screen.
        if role.superadmin {
            return Err(ActionError::Denied);
        }
        let exists = sqlx::query_scalar!(
            r#"SELECT EXISTS(SELECT 1 FROM person WHERE id=$1 AND anonymized_at IS NULL) AS "e!""#,
            input.person
        )
        .fetch_one(&mut **tx)
        .await?;
        if !exists {
            return Err(ActionError::NotFound);
        }
        Ok(Scope::All)
    }

    async fn execute(
        access: &Access,
        input: AssignInput,
        tx: &mut Tx<'_>,
    ) -> Result<((), Vec<Event>), ActionError> {
        let changed = if input.assigned {
            sqlx::query!(
                "INSERT INTO person_role (id, created_by, person_id, role_id)
                 VALUES ($1,$2,$3,$4) ON CONFLICT DO NOTHING",
                Uuid::now_v7(),
                access.actor,
                input.person,
                input.role
            )
            .execute(&mut **tx)
            .await?
        } else {
            sqlx::query!(
                "DELETE FROM person_role WHERE person_id=$1 AND role_id=$2",
                input.person,
                input.role
            )
            .execute(&mut **tx)
            .await?
        };
        if changed.rows_affected() != 1 {
            return Err(ActionError::Conflict);
        }
        Ok((
            (),
            vec![Event {
                kind: "person.role_changed",
                subject: input.person,
            }],
        ))
    }
}

#[derive(Serialize, Debug, PartialEq, Eq)]
pub struct RoleCard {
    pub id: Uuid,
    pub name: String,
    pub superadmin: bool,
    pub members: i64,
    pub grid: Vec<Cell>,
}

/// All role cards with their grids, owner role first.
pub async fn list(ctx: &Ctx<'_>) -> Result<Vec<RoleCard>, ActionError> {
    let mut tx = ctx.pool.begin().await?;
    let access = authorize_read(ctx, "core", Save::CAPABILITY, &mut tx).await?;
    if access.scope != Scope::All {
        return Err(ActionError::Denied);
    }
    let roles = sqlx::query!(
        r#"SELECT r.id, r.name, r.superadmin,
            (SELECT count(*) FROM person_role pr WHERE pr.role_id=r.id) AS "members!"
           FROM role r ORDER BY r.superadmin DESC, lower(r.name), r.id"#
    )
    .fetch_all(&mut *tx)
    .await?;
    let grants =
        sqlx::query!("SELECT role_id, capability, scope FROM role_grant ORDER BY capability")
            .fetch_all(&mut *tx)
            .await?;
    let denies = sqlx::query!("SELECT role_id, capability FROM role_deny ORDER BY capability")
        .fetch_all(&mut *tx)
        .await?;
    tx.commit().await?;
    let order: Vec<String> = catalogue()?;
    Ok(roles
        .into_iter()
        .map(|r| {
            let mut grid: Vec<Cell> = grants
                .iter()
                .filter(|g| g.role_id == r.id)
                .filter_map(|g| {
                    Some(Cell {
                        capability: g.capability.clone(),
                        level: Level::from_scope(&g.scope)?,
                    })
                })
                .chain(denies.iter().filter(|d| d.role_id == r.id).map(|d| Cell {
                    capability: d.capability.clone(),
                    level: Level::Off,
                }))
                .collect();
            grid.sort_by_key(|c| order.iter().position(|o| *o == c.capability));
            RoleCard {
                id: r.id,
                name: r.name,
                superadmin: r.superadmin,
                members: r.members,
                grid,
            }
        })
        .collect())
}

#[derive(Deserialize, Debug, Clone)]
#[serde(deny_unknown_fields)]
pub struct PluginSwitchInput {
    pub role: Uuid,
    pub plugin: String,
    /// `false` refuses the plugin's `view` capability for the role.
    pub enabled: bool,
}

impl Validate for PluginSwitchInput {
    fn validate(&self) -> Result<(), ActionError> {
        if self.role.is_nil()
            || !registry()
                .map_err(|_| ActionError::Storage)?
                .contains_key(&self.plugin)
        {
            return Err(ActionError::Invalid);
        }
        Ok(())
    }
}

pub struct SetPlugin;

impl Action for SetPlugin {
    const NAME: &'static str = "core.role_plugin_set";
    const CAPABILITY: &'static str = "admin.roles";
    const AUTHORITY: AuthorityKind = AuthorityKind::Session;
    const CHANGES_ACCESS: bool = true;
    type Input = PluginSwitchInput;
    type Output = ();

    async fn authorize(
        access: &Access,
        input: &PluginSwitchInput,
        tx: &mut Tx<'_>,
    ) -> Result<Scope, ActionError> {
        if access.scope != Scope::All {
            return Err(ActionError::Denied);
        }
        let role = sqlx::query!("SELECT superadmin FROM role WHERE id=$1", input.role)
            .fetch_optional(&mut **tx)
            .await?
            .ok_or(ActionError::NotFound)?;
        if role.superadmin {
            return Err(ActionError::Denied);
        }
        Ok(Scope::All)
    }

    async fn execute(
        access: &Access,
        input: PluginSwitchInput,
        tx: &mut Tx<'_>,
    ) -> Result<((), Vec<Event>), ActionError> {
        let view = format!("{}.view", input.plugin);
        let changed = if input.enabled {
            sqlx::query!(
                "DELETE FROM role_deny WHERE role_id=$1 AND capability=$2",
                input.role,
                view
            )
            .execute(&mut **tx)
            .await?
        } else {
            sqlx::query!(
                "INSERT INTO role_deny (id, created_by, role_id, capability)
                 VALUES ($1,$2,$3,$4) ON CONFLICT DO NOTHING",
                Uuid::now_v7(),
                access.actor,
                input.role,
                view
            )
            .execute(&mut **tx)
            .await?
        };
        if changed.rows_affected() != 1 {
            return Err(ActionError::Conflict);
        }
        Ok((
            (),
            vec![Event {
                kind: "role.changed",
                subject: input.role,
            }],
        ))
    }
}

#[derive(Serialize, Debug, PartialEq, Eq)]
pub struct PluginSwitchRow {
    pub plugin: String,
    /// The plugin is switched on for the company.
    pub company_enabled: bool,
    /// The role is not refused this plugin's view capability.
    pub enabled_for_role: bool,
    /// Plugins that need this one and are still open to the role: the warning
    /// to show before the switch is turned off.
    pub affects: Vec<String>,
}

/// One row per plugin for a role, with the dependency warning for each.
pub async fn plugin_switches(
    ctx: &Ctx<'_>,
    role: Uuid,
) -> Result<Vec<PluginSwitchRow>, ActionError> {
    let mut tx = ctx.pool.begin().await?;
    let access = authorize_read(ctx, "core", Save::CAPABILITY, &mut tx).await?;
    if access.scope != Scope::All {
        return Err(ActionError::Denied);
    }
    sqlx::query_scalar!("SELECT id FROM role WHERE id=$1", role)
        .fetch_optional(&mut *tx)
        .await?
        .ok_or(ActionError::NotFound)?;
    let denied: BTreeSet<String> =
        sqlx::query_scalar!("SELECT capability FROM role_deny WHERE role_id=$1", role)
            .fetch_all(&mut *tx)
            .await?
            .into_iter()
            .collect();
    let on: BTreeSet<String> = sqlx::query_scalar!("SELECT plugin FROM plugin_state WHERE enabled")
        .fetch_all(&mut *tx)
        .await?
        .into_iter()
        .collect();
    tx.commit().await?;
    let plugins = registry().map_err(|_| ActionError::Storage)?;
    let open = |id: &str| !denied.contains(&format!("{id}.view"));
    Ok(plugins
        .values()
        .map(|p| PluginSwitchRow {
            plugin: p.id.clone(),
            company_enabled: on.contains(&p.id),
            enabled_for_role: open(&p.id),
            affects: plugins
                .values()
                .filter(|q| q.prerequisites().any(|id| id == p.id) && open(&q.id))
                .map(|q| q.id.clone())
                .collect(),
        })
        .collect())
}
