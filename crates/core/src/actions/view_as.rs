//! "View as": a read-only preview of what another person can reach.
//!
//! It computes the same answer the server gives that person (decision 0018),
//! from the stored rows, and never signs in as them: no session, credential or
//! action runs with their identity, so nothing can be changed through it. Each
//! preview is an audited action with one event.

use super::{roles::Level, *};
use crate::plugin::registry;
use std::collections::BTreeMap;

#[derive(Clone, Serialize, Debug, PartialEq, Eq)]
pub struct PluginView {
    pub plugin: String,
    /// On for the company and not refused to this person.
    pub available: bool,
}

#[derive(Clone, Serialize, Debug, PartialEq, Eq)]
pub struct Preview {
    pub person: Uuid,
    pub name: String,
    pub status: String,
    pub owner: bool,
    pub roles: Vec<String>,
    pub plugins: Vec<PluginView>,
    /// Every capability with its effective level; `off` covers refused and unset.
    pub capabilities: Vec<super::roles::Cell>,
}

pub struct ViewAs;

impl Action for ViewAs {
    const NAME: &'static str = "core.view_as";
    const CAPABILITY: &'static str = "admin.roles";
    const AUTHORITY: AuthorityKind = AuthorityKind::Session;
    const CHANGES_ACCESS: bool = false;
    type Input = Uuid;
    type Output = Preview;

    async fn authorize(
        access: &Access,
        person: &Uuid,
        tx: &mut Tx<'_>,
    ) -> Result<Scope, ActionError> {
        if access.scope != Scope::All {
            return Err(ActionError::Denied);
        }
        let actor_company = sqlx::query_scalar!(
            "SELECT company_id FROM person WHERE id=$1 AND status='active' AND anonymized_at IS NULL",
            access.actor
        )
        .fetch_optional(&mut **tx)
        .await?
        .ok_or(ActionError::Denied)?;
        let exists = sqlx::query_scalar!(
            r#"SELECT EXISTS(
                SELECT 1 FROM person WHERE id=$1 AND company_id=$2 AND anonymized_at IS NULL
            ) AS "e!""#,
            person,
            actor_company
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
        person: Uuid,
        tx: &mut Tx<'_>,
    ) -> Result<(Preview, Vec<Event>), ActionError> {
        let preview = build(access.actor, person, tx).await?;
        Ok((
            preview,
            vec![Event {
                kind: "person.viewed_as",
                subject: person,
            }],
        ))
    }
}

/// Preview the app as `person` sees it. Needs All-scope `admin.roles`; audited.
pub async fn preview(ctx: &Ctx<'_>, person: Uuid) -> Result<Preview, ActionError> {
    run::<ViewAs>(ctx, person).await
}

async fn build(actor: Uuid, person: Uuid, tx: &mut Tx<'_>) -> Result<Preview, ActionError> {
    let who = sqlx::query!(
        "SELECT name, status FROM person
         WHERE id=$1
           AND company_id=(SELECT company_id FROM person WHERE id=$2 AND status='active' AND anonymized_at IS NULL)
           AND anonymized_at IS NULL",
        person,
        actor
    )
    .fetch_optional(&mut **tx)
    .await?
    .ok_or(ActionError::NotFound)?;
    let roles = sqlx::query!(
        "SELECT r.name, r.superadmin FROM person_role pr JOIN role r ON r.id=pr.role_id
         WHERE pr.person_id=$1 ORDER BY r.name",
        person
    )
    .fetch_all(&mut **tx)
    .await?;
    let rows = sqlx::query!(
        "SELECT capability, scope FROM person_capability WHERE person_id=$1",
        person
    )
    .fetch_all(&mut **tx)
    .await?;
    let plugins = registry().map_err(|_| ActionError::Storage)?;
    let on: Vec<String> = sqlx::query_scalar!("SELECT plugin FROM plugin_state WHERE enabled")
        .fetch_all(&mut **tx)
        .await?;

    let owner = roles.iter().any(|r| r.superadmin);
    let mut by_cap: BTreeMap<&str, Vec<&str>> = BTreeMap::new();
    for r in &rows {
        if let (Some(capability), Some(scope)) = (&r.capability, &r.scope) {
            by_cap.entry(capability).or_default().push(scope);
        }
    }
    // Which plugin owns each capability; core capabilities belong to no plugin.
    let capability_plugin: BTreeMap<&str, &str> = plugins
        .values()
        .flat_map(|p| {
            p.capabilities
                .iter()
                .map(move |c| (c.id.as_str(), p.id.as_str()))
        })
        .collect();
    // Same rule as the server: a disabled plugin is refused to everyone, the
    // owner included; then the owner sees everything, any explicit refusal (this
    // capability, or a plugin's view) wins, otherwise the widest grant,
    // otherwise nothing. An absent cell is unset, never a refusal.
    let effective = |cap: &str| -> Level {
        let plugin = capability_plugin.get(cap).copied().unwrap_or("core");
        if plugin != "core" && !on.iter().any(|p| *p == plugin) {
            return Level::Off;
        }
        if owner {
            return Level::All;
        }
        let denied = |c: &str| by_cap.get(c).is_some_and(|s| s.contains(&"off"));
        if denied(cap) || (plugin != "core" && denied(format!("{plugin}.view").as_str())) {
            return Level::Off;
        }
        let scopes = by_cap.get(cap).map_or(&[][..], Vec::as_slice);
        [
            ("all", Level::All),
            ("team", Level::Team),
            ("own", Level::Own),
        ]
        .into_iter()
        .find(|(s, _)| scopes.contains(s))
        .map_or(Level::Off, |(_, l)| l)
    };
    let plugins = plugins
        .values()
        .map(|p| PluginView {
            available: effective(format!("{}.view", p.id).as_str()) != Level::Off,
            plugin: p.id.clone(),
        })
        .collect();
    let capabilities = super::roles::catalogue()?
        .into_iter()
        .map(|capability| super::roles::Cell {
            level: effective(&capability),
            capability,
        })
        .collect();
    Ok(Preview {
        person,
        name: who.name,
        status: who.status,
        owner,
        roles: roles.into_iter().map(|r| r.name).collect(),
        plugins,
        capabilities,
    })
}
