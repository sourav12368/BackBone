use serde::{Serialize, de::DeserializeOwned};
use sqlx::{PgPool, Postgres, Transaction};
use uuid::Uuid;

mod deactivate;
pub mod install;
pub mod sessions;
pub use deactivate::Deactivate;

type Tx<'a> = Transaction<'a, Postgres>;

#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum ActionError {
    #[error("action.invalid")]
    Invalid,
    #[error("action.denied")]
    Denied,
    #[error("action.plugin_disabled")]
    PluginDisabled,
    #[error("action.storage")]
    Storage,
}

impl From<sqlx::Error> for ActionError {
    fn from(_: sqlx::Error) -> Self {
        Self::Storage
    }
}

pub struct Ctx<'a> {
    pub pool: &'a PgPool,
    pub session_hash: &'a [u8; 32],
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Scope {
    Own,
    Team,
    All,
}

pub struct Access {
    pub actor: Uuid,
    pub scope: Scope,
}

pub struct Event {
    pub kind: &'static str,
    pub subject: Uuid,
}

pub trait Validate {
    fn validate(&self) -> Result<(), ActionError>;
}

pub trait Action {
    const NAME: &'static str;
    const CAPABILITY: &'static str;
    const CHANGES_ACCESS: bool;
    type Input: Validate;
    type Output: Serialize;

    fn authorize(
        access: &Access,
        input: &Self::Input,
        tx: &mut Tx<'_>,
    ) -> impl Future<Output = Result<Scope, ActionError>> + Send;
    fn execute(
        access: &Access,
        input: Self::Input,
        tx: &mut Tx<'_>,
    ) -> impl Future<Output = Result<(Self::Output, Vec<Event>), ActionError>> + Send;
}

async fn lock<A: Action>(tx: &mut Tx<'_>) -> Result<(), ActionError> {
    // The next statement must see changes committed while we waited for the lock.
    sqlx::query!("SET TRANSACTION ISOLATION LEVEL READ COMMITTED")
        .execute(&mut **tx)
        .await?;
    if A::CHANGES_ACCESS {
        sqlx::query!("SELECT 1 AS locked FROM pg_advisory_xact_lock(1)")
            .fetch_one(&mut **tx)
            .await?;
    } else {
        sqlx::query!("SELECT 1 AS locked FROM pg_advisory_xact_lock_shared(1)")
            .fetch_one(&mut **tx)
            .await?;
    }
    Ok(())
}

async fn access<A: Action>(ctx: &Ctx<'_>, tx: &mut Tx<'_>) -> Result<Access, ActionError> {
    let (plugin, _) = A::NAME.split_once('.').ok_or(ActionError::Invalid)?;
    if plugin != "core"
        && !sqlx::query_scalar!("SELECT enabled FROM plugin_state WHERE plugin = $1", plugin)
            .fetch_optional(&mut **tx)
            .await?
            .unwrap_or(false)
    {
        return Err(ActionError::PluginDisabled);
    }

    let row = sqlx::query!(
        r#"
        SELECT p.id, CASE WHEN r.superadmin THEN 'all' ELSE g.scope END AS "scope!"
        FROM session s JOIN person p ON p.id = s.person_id
        JOIN person_role pr ON pr.person_id = p.id JOIN role r ON r.id = pr.role_id
        LEFT JOIN role_grant g ON g.role_id = r.id AND g.capability = $2
        WHERE s.token_hash = $1 AND s.expires_at > clock_timestamp() AND p.status = 'active'
          AND (r.superadmin OR g.scope IS NOT NULL)
        ORDER BY r.superadmin DESC, CASE g.scope WHEN 'all' THEN 1 WHEN 'team' THEN 2 ELSE 3 END
        LIMIT 1 FOR SHARE OF s"#,
        &ctx.session_hash[..],
        A::CAPABILITY
    )
    .fetch_optional(&mut **tx)
    .await?
    .ok_or(ActionError::Denied)?;
    let scope = match row.scope.as_str() {
        "all" => Scope::All,
        "team" => Scope::Team,
        "own" => Scope::Own,
        _ => return Err(ActionError::Denied),
    };
    Ok(Access {
        actor: row.id,
        scope,
    })
}

pub async fn run<A: Action>(ctx: &Ctx<'_>, input: A::Input) -> Result<A::Output, ActionError>
where
    A::Input: DeserializeOwned,
{
    dispatch::<A>(ctx.pool, Authority::Session(ctx), input).await
}

enum Authority<'a> {
    Session(&'a Ctx<'a>),
    Install(Uuid),
    Credentials(Uuid),
    Revoke(&'a [u8; 32]),
}

async fn dispatch<A: Action>(
    pool: &PgPool,
    authority: Authority<'_>,
    input: A::Input,
) -> Result<A::Output, ActionError> {
    let mut tx = pool.begin().await?;
    input.validate()?;
    lock::<A>(&mut tx).await?;
    let mut actor = match authority {
        Authority::Session(ctx) => access::<A>(ctx, &mut tx).await?,
        Authority::Install(actor) if A::NAME == install::NAME => Access {
            actor,
            scope: Scope::All,
        },
        Authority::Credentials(actor) if A::NAME == "core.sign_in" => Access {
            actor,
            scope: Scope::Own,
        },
        Authority::Revoke(hash) if A::NAME == "core.sign_out" => {
            let actor = sqlx::query_scalar!("SELECT person_id FROM session WHERE token_hash=$1 AND expires_at > clock_timestamp() FOR UPDATE", &hash[..])
                .fetch_optional(&mut *tx).await?.ok_or(ActionError::Denied)?;
            Access {
                actor,
                scope: Scope::Own,
            }
        }
        _ => return Err(ActionError::Denied),
    };
    actor.scope = A::authorize(&actor, &input, &mut tx).await?;
    let (output, events) = A::execute(&actor, input, &mut tx).await?;
    let subject = events.first().map_or(actor.actor, |e| e.subject);
    for event in events {
        sqlx::query!(
            "INSERT INTO event (id, created_by, kind, subject) VALUES ($1,$2,$3,$4)",
            Uuid::now_v7(),
            actor.actor,
            event.kind,
            event.subject
        )
        .execute(&mut *tx)
        .await?;
    }
    sqlx::query!(
        "INSERT INTO audit_entry (id, created_by, actor, action, subject) VALUES ($1,$2,$2,$3,$4)",
        Uuid::now_v7(),
        actor.actor,
        A::NAME,
        subject
    )
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(output)
}

#[cfg(test)]
mod tests;
