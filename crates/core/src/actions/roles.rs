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

async fn actor_company(actor: Uuid, tx: &mut Tx<'_>) -> Result<Uuid, ActionError> {
    sqlx::query_scalar!(
        "SELECT company_id FROM person
         WHERE id=$1 AND status='active' AND anonymized_at IS NULL",
        actor
    )
    .fetch_optional(&mut **tx)
    .await?
    .ok_or(ActionError::Denied)
}

async fn owner_restricted_capabilities(
    role_id: Uuid,
    tx: &mut Tx<'_>,
) -> Result<BTreeSet<String>, ActionError> {
    let rows = sqlx::query_scalar!(
        "SELECT d.capability
         FROM role_deny d
         WHERE d.role_id = $1
           AND (
               d.source = 'owner_switch'
               OR EXISTS (
                   SELECT 1 FROM role_grant g
                   WHERE g.role_id = d.role_id AND g.capability = d.capability
               )
           )",
        role_id
    )
    .fetch_all(&mut **tx)
    .await?;
    Ok(rows.into_iter().collect())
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
        input: &RoleInput,
        tx: &mut Tx<'_>,
    ) -> Result<Scope, ActionError> {
        if access.scope != Scope::All {
            return Err(ActionError::Denied);
        }
        let company_id = actor_company(access.actor, tx).await?;
        if let Some(id) = input.id {
            let role = sqlx::query!(
                "SELECT r.superadmin
                 FROM role r
                 JOIN person creator ON creator.id = r.created_by
                 WHERE r.id = $1 AND creator.company_id = $2
                 FOR UPDATE OF r",
                id,
                company_id
            )
            .fetch_optional(&mut **tx)
            .await?
            .ok_or(ActionError::NotFound)?;
            if role.superadmin {
                return Err(ActionError::Denied);
            }
            let restricted = owner_restricted_capabilities(id, tx).await?;
            if input
                .grid
                .iter()
                .any(|cell| restricted.contains(&cell.capability) && cell.level != Level::Off)
            {
                return Err(ActionError::Denied);
            }
        }
        Ok(Scope::All)
    }

    async fn execute(
        access: &Access,
        input: RoleInput,
        tx: &mut Tx<'_>,
    ) -> Result<(Uuid, Vec<Event>), ActionError> {
        let name = input.name.trim();
        let (id, restricted) = match input.id {
            Some(id) => {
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
                let restricted = owner_restricted_capabilities(id, tx).await?;
                let restricted_list: Vec<String> = restricted.iter().cloned().collect();
                sqlx::query!(
                    "DELETE FROM role_grant WHERE role_id=$1 AND NOT (capability = ANY($2))",
                    id,
                    &restricted_list
                )
                .execute(&mut **tx)
                .await?;
                sqlx::query!(
                    "DELETE FROM role_deny WHERE role_id=$1 AND NOT (capability = ANY($2))",
                    id,
                    &restricted_list
                )
                .execute(&mut **tx)
                .await?;
                (id, restricted)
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
                (id, BTreeSet::new())
            }
        };
        for cell in &input.grid {
            if restricted.contains(&cell.capability) {
                continue;
            }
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
                        "INSERT INTO role_deny (id, created_by, role_id, capability, source)
                         VALUES ($1,$2,$3,$4,'grid')",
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
        let company_id = actor_company(access.actor, tx).await?;
        let role = sqlx::query!(
            "SELECT r.superadmin
             FROM role r
             JOIN person creator ON creator.id = r.created_by
             WHERE r.id = $1 AND creator.company_id = $2",
            input.role,
            company_id
        )
        .fetch_optional(&mut **tx)
        .await?
        .ok_or(ActionError::NotFound)?;
        // The owner role is never handed out or taken away from a screen.
        if role.superadmin {
            return Err(ActionError::Denied);
        }
        let exists = sqlx::query_scalar!(
            r#"SELECT EXISTS(
                SELECT 1 FROM person WHERE id=$1 AND company_id=$2 AND anonymized_at IS NULL
            ) AS "e!""#,
            input.person,
            company_id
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

#[derive(Serialize, Clone, Debug, PartialEq, Eq)]
pub struct RoleCard {
    pub id: Uuid,
    pub name: String,
    pub superadmin: bool,
    pub members: i64,
    pub grid: Vec<Cell>,
    /// Capabilities locked by an owner plugin switch (`core.plugin_role_set`).
    pub owner_restricted: Vec<String>,
}

#[derive(Serialize, Clone, Debug, PartialEq, Eq)]
pub struct RoleMember {
    pub id: Uuid,
    pub name: String,
    pub status: String,
    pub is_owner: bool,
    pub role_ids: Vec<Uuid>,
}

#[derive(Serialize, Clone, Debug, PartialEq, Eq)]
pub struct RolesBoard {
    pub roles: Vec<RoleCard>,
    pub people: Vec<RoleMember>,
}

async fn load_roles(company_id: Uuid, tx: &mut Tx<'_>) -> Result<Vec<RoleCard>, ActionError> {
    let roles = sqlx::query!(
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
    .fetch_all(&mut **tx)
    .await?;
    let role_ids: Vec<Uuid> = roles.iter().map(|r| r.id).collect();
    let grants = sqlx::query!(
        "SELECT role_id, capability, scope
         FROM role_grant
         WHERE role_id = ANY($1)
         ORDER BY capability",
        &role_ids
    )
    .fetch_all(&mut **tx)
    .await?;
    let denies = sqlx::query!(
        "SELECT role_id, capability, source
         FROM role_deny
         WHERE role_id = ANY($1)
         ORDER BY capability",
        &role_ids
    )
    .fetch_all(&mut **tx)
    .await?;
    let order: Vec<String> = catalogue()?;
    Ok(roles
        .into_iter()
        .map(|r| {
            let role_denies: Vec<_> = denies.iter().filter(|d| d.role_id == r.id).collect();
            let role_grants: Vec<_> = grants.iter().filter(|g| g.role_id == r.id).collect();
            let denied_caps: BTreeSet<&str> =
                role_denies.iter().map(|d| d.capability.as_str()).collect();
            // A role_deny overrides any underlying grant for the same capability so the
            // grid always shows the effective Off state without duplicate entries.
            let mut grid: Vec<Cell> = role_grants
                .iter()
                .filter(|g| !denied_caps.contains(g.capability.as_str()))
                .filter_map(|g| {
                    Some(Cell {
                        capability: g.capability.clone(),
                        level: Level::from_scope(&g.scope)?,
                    })
                })
                .chain(role_denies.iter().map(|d| Cell {
                    capability: d.capability.clone(),
                    level: Level::Off,
                }))
                .collect();
            grid.sort_by_key(|c| order.iter().position(|o| *o == c.capability));
            let mut owner_restricted: Vec<String> = role_denies
                .iter()
                .filter(|d| {
                    d.source == "owner_switch"
                        || role_grants.iter().any(|g| g.capability == d.capability)
                })
                .map(|d| d.capability.clone())
                .collect();
            owner_restricted.sort_by_key(|c| order.iter().position(|o| o == c));
            RoleCard {
                id: r.id,
                name: r.name,
                superadmin: r.superadmin,
                members: r.members,
                grid,
                owner_restricted,
            }
        })
        .collect())
}

async fn load_people(company_id: Uuid, tx: &mut Tx<'_>) -> Result<Vec<RoleMember>, ActionError> {
    let rows = sqlx::query!(
        r#"SELECT p.id, p.name, p.status,
            EXISTS (
                SELECT 1 FROM person_role pr
                JOIN role r ON r.id = pr.role_id
                JOIN person creator ON creator.id = r.created_by
                WHERE pr.person_id = p.id AND creator.company_id = $1 AND r.superadmin
            ) AS "is_owner!",
            COALESCE((
                SELECT array_agg(r.id ORDER BY lower(r.name), r.id)
                FROM person_role pr
                JOIN role r ON r.id = pr.role_id
                JOIN person creator ON creator.id = r.created_by
                WHERE pr.person_id = p.id AND creator.company_id = $1
            ), '{}') AS "role_ids!"
           FROM person p
           WHERE p.company_id = $1 AND p.anonymized_at IS NULL
           ORDER BY p.created_at DESC, p.id DESC
           LIMIT 1000"#,
        company_id
    )
    .fetch_all(&mut **tx)
    .await?;
    Ok(rows
        .into_iter()
        .map(|r| RoleMember {
            id: r.id,
            name: r.name,
            status: r.status,
            is_owner: r.is_owner,
            role_ids: r.role_ids,
        })
        .collect())
}

/// All same-company role cards with their grids, owner role first.
pub async fn list(ctx: &Ctx<'_>) -> Result<Vec<RoleCard>, ActionError> {
    let mut tx = ctx.pool.begin().await?;
    let access = authorize_read(ctx, "core", Save::CAPABILITY, &mut tx).await?;
    if access.scope != Scope::All {
        return Err(ActionError::Denied);
    }
    let company_id = actor_company(access.actor, &mut tx).await?;
    let cards = load_roles(company_id, &mut tx).await?;
    tx.commit().await?;
    Ok(cards)
}

/// Same-company role cards and same-company non-erased staff choices for `/admin/roles`.
pub async fn board(ctx: &Ctx<'_>) -> Result<RolesBoard, ActionError> {
    let mut tx = ctx.pool.begin().await?;
    let access = authorize_read(ctx, "core", Save::CAPABILITY, &mut tx).await?;
    if access.scope != Scope::All {
        return Err(ActionError::Denied);
    }
    let company_id = actor_company(access.actor, &mut tx).await?;
    let roles = load_roles(company_id, &mut tx).await?;
    let people = load_people(company_id, &mut tx).await?;
    tx.commit().await?;
    Ok(RolesBoard { roles, people })
}
