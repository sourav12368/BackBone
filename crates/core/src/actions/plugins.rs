use super::*;
use crate::plugin::registry;
use serde::Deserialize;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Switch {
    pub plugin: String,
    pub enabled: bool,
}

impl Validate for Switch {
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

pub struct Toggle;

impl Action for Toggle {
    const NAME: &'static str = "core.plugin_toggle";
    const CAPABILITY: &'static str = "superadmin";
    const AUTHORITY: AuthorityKind = AuthorityKind::Session;
    const CHANGES_ACCESS: bool = true;
    type Input = Switch;
    type Output = ();

    async fn authorize(
        access: &Access,
        input: &Switch,
        tx: &mut Tx<'_>,
    ) -> Result<Scope, ActionError> {
        if access.scope != Scope::All {
            return Err(ActionError::Denied);
        }
        let plugins = registry().map_err(|_| ActionError::Storage)?;
        let active = sqlx::query_scalar!("SELECT plugin FROM plugin_state WHERE enabled")
            .fetch_all(&mut **tx)
            .await?;
        if active.contains(&input.plugin) == input.enabled {
            return Err(ActionError::Invalid);
        }
        let blockers: Vec<String> = if input.enabled {
            plugins[&input.plugin]
                .prerequisites()
                .filter(|id| !active.iter().any(|p| p == id))
                .map(String::from)
                .collect()
        } else {
            plugins
                .values()
                .filter(|p| {
                    active.contains(&p.id) && p.prerequisites().any(|id| id == input.plugin)
                })
                .map(|p| p.id.clone())
                .collect()
        };
        if !blockers.is_empty() {
            return Err(ActionError::Dependencies(blockers));
        }
        Ok(Scope::All)
    }

    async fn execute(
        access: &Access,
        input: Switch,
        tx: &mut Tx<'_>,
    ) -> Result<((), Vec<Event>), ActionError> {
        let id = sqlx::query_scalar!(
            "INSERT INTO plugin_state (id,created_by,plugin,enabled)
            VALUES ($1,$2,$3,$4) ON CONFLICT (plugin) DO UPDATE
            SET enabled=EXCLUDED.enabled,updated_at=now() RETURNING id",
            Uuid::now_v7(),
            access.actor,
            input.plugin,
            input.enabled
        )
        .fetch_one(&mut **tx)
        .await?;
        Ok((
            (),
            vec![Event {
                kind: "plugin.toggled",
                subject: id,
            }],
        ))
    }
}

type MenuRow = (bool, Vec<String>, Vec<String>, Vec<String>);

pub async fn menu(ctx: &Ctx<'_>) -> Result<Vec<&'static str>, ActionError> {
    let mut tx = ctx.pool.begin().await?;
    lock(false, &mut tx).await?;
    // Resolve the active session, enabled plugins, and capability sets in one query
    // (preserving the exact semantics of calling `access(id, "<id>.view", ...)` per plugin).
    let row: Option<MenuRow> = sqlx::query_as(
        "SELECT
            EXISTS (
                SELECT 1 FROM person_role pr JOIN role r ON r.id = pr.role_id
                WHERE pr.person_id = p.id AND r.superadmin
            ),
            COALESCE((SELECT array_agg(ps.plugin) FROM plugin_state ps WHERE ps.enabled), ARRAY[]::text[]),
            COALESCE((SELECT array_agg(DISTINCT c.capability) FROM person_capability c
                      WHERE c.person_id = p.id AND c.scope <> 'off'), ARRAY[]::text[]),
            COALESCE((SELECT array_agg(DISTINCT c.capability) FROM person_capability c
                      WHERE c.person_id = p.id AND c.scope = 'off'), ARRAY[]::text[])
         FROM session s JOIN person p ON p.id = s.person_id
         WHERE s.token_hash = $1 AND s.expires_at > clock_timestamp() AND p.status = 'active'
         FOR SHARE OF s",
    )
    .bind(&ctx.session_hash[..])
    .fetch_optional(&mut *tx)
    .await?;
    let (superadmin, enabled, allowed, denied) = row.ok_or(ActionError::Denied)?;
    tx.commit().await?;
    let mut visible = Vec::new();
    for id in registry().map_err(|_| ActionError::Storage)?.keys() {
        if !enabled.iter().any(|p| p == id) {
            continue;
        }
        if superadmin {
            visible.push(id.as_str());
            continue;
        }
        let view_cap = format!("{id}.view");
        if denied.iter().any(|c| c == &view_cap) {
            continue;
        }
        if allowed.iter().any(|c| c == &view_cap) {
            visible.push(id.as_str());
        }
    }
    Ok(visible)
}

pub async fn route(ctx: &Ctx<'_>, plugin: &str) -> Result<(), ActionError> {
    if !registry()
        .map_err(|_| ActionError::Storage)?
        .contains_key(plugin)
    {
        return Err(ActionError::PluginDisabled);
    }
    let mut tx = ctx.pool.begin().await?;
    authorize_read(ctx, plugin, &format!("{plugin}.view"), &mut tx).await?;
    tx.commit().await?;
    Ok(())
}
