use super::*;

/// How consent was captured. The server sets this value, so a caller cannot
/// describe its own provenance, and a record always means the same thing.
pub const SOURCE: &str = "web_self_service";

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ConsentInput {
    pub purpose: String,
    pub notice_version: String,
}

impl Validate for ConsentInput {
    fn validate(&self) -> Result<(), ActionError> {
        if !valid_purpose(&self.purpose) || !valid_version(&self.notice_version) {
            return Err(ActionError::Invalid);
        }
        Ok(())
    }
}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WithdrawInput {
    pub purpose: String,
}

impl Validate for WithdrawInput {
    fn validate(&self) -> Result<(), ActionError> {
        if !valid_purpose(&self.purpose) {
            return Err(ActionError::Invalid);
        }
        Ok(())
    }
}

fn valid_purpose(value: &str) -> bool {
    let mut bytes = value.bytes();
    matches!(bytes.next(), Some(b'a'..=b'z'))
        && value.len() <= 64
        && bytes.all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'_')
}

/// A notice version names a published notice, such as `2026-01-v1`.
fn valid_version(value: &str) -> bool {
    let mut bytes = value.bytes();
    matches!(bytes.next(), Some(b'a'..=b'z' | b'0'..=b'9'))
        && value.len() <= 32
        && bytes.all(|byte| {
            byte.is_ascii_lowercase()
                || byte.is_ascii_digit()
                || byte == b'.'
                || byte == b'_'
                || byte == b'-'
        })
}

/// One row the caller gave, as the screen and the export show it.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, sqlx::FromRow)]
pub struct ConsentRecord {
    pub id: String,
    pub purpose: String,
    pub source: String,
    pub notice_version: String,
    pub given_at: String,
    pub withdrawn_at: Option<String>,
}

struct Record;
impl Action for Record {
    const NAME: &'static str = "core.consent_record";
    const CAPABILITY: &'static str = "self";
    const AUTHORITY: AuthorityKind = AuthorityKind::SelfSession;
    const CHANGES_ACCESS: bool = false;
    type Input = ConsentInput;
    type Output = ();

    async fn authorize(
        access: &Access,
        _: &ConsentInput,
        _: &mut Tx<'_>,
    ) -> Result<Scope, ActionError> {
        if access.scope != Scope::Own {
            return Err(ActionError::Denied);
        }
        Ok(Scope::Own)
    }

    async fn execute(
        access: &Access,
        input: ConsentInput,
        tx: &mut Tx<'_>,
    ) -> Result<((), Vec<Event>), ActionError> {
        let id = sqlx::query_scalar::<_, Uuid>(
            "INSERT INTO consent (id,created_by,person_id,purpose,source,notice_version)
             VALUES ($1,$2,$2,$3,$4,$5)
             ON CONFLICT (person_id,purpose)
                 WHERE person_id IS NOT NULL AND withdrawn_at IS NULL
             DO NOTHING
             RETURNING id",
        )
        .bind(Uuid::now_v7())
        .bind(access.actor)
        .bind(input.purpose)
        .bind(SOURCE)
        .bind(input.notice_version)
        .fetch_optional(&mut **tx)
        .await?
        .ok_or(ActionError::Conflict)?;
        Ok((
            (),
            vec![Event {
                kind: "consent.given",
                subject: id,
            }],
        ))
    }
}

struct Withdraw;
impl Action for Withdraw {
    const NAME: &'static str = "core.consent_withdraw";
    const CAPABILITY: &'static str = "self";
    const AUTHORITY: AuthorityKind = AuthorityKind::SelfSession;
    const CHANGES_ACCESS: bool = false;
    type Input = WithdrawInput;
    type Output = ();

    async fn authorize(
        access: &Access,
        _: &WithdrawInput,
        _: &mut Tx<'_>,
    ) -> Result<Scope, ActionError> {
        if access.scope != Scope::Own {
            return Err(ActionError::Denied);
        }
        Ok(Scope::Own)
    }

    async fn execute(
        access: &Access,
        input: WithdrawInput,
        tx: &mut Tx<'_>,
    ) -> Result<((), Vec<Event>), ActionError> {
        let id = sqlx::query_scalar::<_, Uuid>(
            "UPDATE consent SET withdrawn_at=clock_timestamp(),updated_at=clock_timestamp()
             WHERE person_id=$1 AND purpose=$2 AND withdrawn_at IS NULL
             RETURNING id",
        )
        .bind(access.actor)
        .bind(input.purpose)
        .fetch_optional(&mut **tx)
        .await?
        .ok_or(ActionError::NotFound)?;
        Ok((
            (),
            vec![Event {
                kind: "consent.withdrawn",
                subject: id,
            }],
        ))
    }
}

pub async fn record(ctx: &Ctx<'_>, input: ConsentInput) -> Result<(), ActionError> {
    run::<Record>(ctx, input).await
}

pub async fn withdraw(ctx: &Ctx<'_>, input: WithdrawInput) -> Result<(), ActionError> {
    run::<Withdraw>(ctx, input).await
}

/// The caller's own consent records, newest first. Never another person's.
pub async fn list(ctx: &Ctx<'_>) -> Result<Vec<ConsentRecord>, ActionError> {
    let mut tx = ctx.pool.begin().await?;
    let actor = self_actor(ctx, &mut tx).await?;
    let rows = sqlx::query_as::<_, ConsentRecord>(
        "SELECT id::text AS id,purpose,source,notice_version,
                given_at::text AS given_at,withdrawn_at::text AS withdrawn_at
         FROM consent WHERE person_id=$1 ORDER BY given_at DESC, id DESC",
    )
    .bind(actor)
    .fetch_all(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(rows)
}
