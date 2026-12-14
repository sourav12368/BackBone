use super::*;

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RetentionInput {
    pub data_type: String,
    pub retention_days: i32,
    pub enabled: bool,
}

impl Validate for RetentionInput {
    fn validate(&self) -> Result<(), ActionError> {
        let mut bytes = self.data_type.bytes();
        let valid_slug = matches!(bytes.next(), Some(b'a'..=b'z'))
            && self.data_type.len() <= 64
            && bytes.all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'_');
        if !valid_slug || !(1..=36500).contains(&self.retention_days) {
            return Err(ActionError::Invalid);
        }
        Ok(())
    }
}

#[derive(Debug, Serialize, sqlx::FromRow)]
pub struct RetentionRule {
    pub id: String,
    pub data_type: String,
    pub retention_days: i32,
    pub enabled: bool,
    pub updated_at: String,
}

struct Save;
impl Action for Save {
    const NAME: &'static str = "core.retention_save";
    const CAPABILITY: &'static str = "admin.settings";
    const AUTHORITY: AuthorityKind = AuthorityKind::Session;
    const CHANGES_ACCESS: bool = false;
    type Input = RetentionInput;
    type Output = ();

    async fn authorize(
        access: &Access,
        _: &RetentionInput,
        _: &mut Tx<'_>,
    ) -> Result<Scope, ActionError> {
        if access.scope != Scope::All {
            return Err(ActionError::Denied);
        }
        Ok(Scope::All)
    }

    async fn execute(
        access: &Access,
        input: RetentionInput,
        tx: &mut Tx<'_>,
    ) -> Result<((), Vec<Event>), ActionError> {
        let id = sqlx::query_scalar::<_, Uuid>(
            "INSERT INTO retention_rule (id,created_by,data_type,retention_days,enabled)
             VALUES ($1,$2,$3,$4,$5)
             ON CONFLICT (data_type) DO UPDATE
                 SET retention_days=EXCLUDED.retention_days,
                     enabled=EXCLUDED.enabled,
                     updated_at=clock_timestamp()
             RETURNING id",
        )
        .bind(Uuid::now_v7())
        .bind(access.actor)
        .bind(input.data_type)
        .bind(input.retention_days)
        .bind(input.enabled)
        .fetch_one(&mut **tx)
        .await?;
        Ok((
            (),
            vec![Event {
                kind: "retention.changed",
                subject: id,
            }],
        ))
    }
}

pub async fn save(ctx: &Ctx<'_>, input: RetentionInput) -> Result<(), ActionError> {
    run::<Save>(ctx, input).await
}

pub async fn list(ctx: &Ctx<'_>) -> Result<Vec<RetentionRule>, ActionError> {
    let mut tx = ctx.pool.begin().await?;
    let access = authorize_read(ctx, "core", "admin.settings", &mut tx).await?;
    if access.scope != Scope::All {
        return Err(ActionError::Denied);
    }
    let rules = sqlx::query_as::<_, RetentionRule>(
        "SELECT id::text AS id,data_type,retention_days,enabled,updated_at::text AS updated_at
         FROM retention_rule ORDER BY data_type",
    )
    .fetch_all(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(rules)
}
