use super::*;

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ConsentInput {
    pub purpose: String,
    pub source: String,
}

impl Validate for ConsentInput {
    fn validate(&self) -> Result<(), ActionError> {
        if !valid_purpose(&self.purpose) || !valid_source(&self.source) {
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

fn valid_source(value: &str) -> bool {
    let mut bytes = value.bytes();
    matches!(bytes.next(), Some(b'a'..=b'z'))
        && value.len() <= 64
        && bytes.all(|byte| {
            byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'_' || byte == b'-'
        })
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
            "INSERT INTO consent (id,created_by,person_id,purpose,source)
             VALUES ($1,$2,$2,$3,$4)
             ON CONFLICT (person_id,purpose)
                 WHERE person_id IS NOT NULL AND withdrawn_at IS NULL
             DO NOTHING
             RETURNING id",
        )
        .bind(Uuid::now_v7())
        .bind(access.actor)
        .bind(input.purpose)
        .bind(input.source)
        .fetch_optional(&mut **tx)
        .await?
        .ok_or(ActionError::Denied)?;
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
        .ok_or(ActionError::Denied)?;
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
