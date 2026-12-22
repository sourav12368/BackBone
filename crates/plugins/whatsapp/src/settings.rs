//! The connection to the WhatsApp Cloud API: which number, the sealed access token and the
//! signed webhook source. Only people who manage WhatsApp may read or change it.
use backbone_core::actions::{
    Access, Action, ActionError, AuthorityKind, Ctx, Event, Scope, Tx, Validate, authorize_read,
    intake::FieldKey, run,
};
use serde::Deserialize;
use uuid::Uuid;

pub const TOKEN_PURPOSE: &str = "whatsapp.token";
pub const VERIFY_PURPOSE: &str = "whatsapp.verify";

fn digits(text: &str, min: usize, max: usize) -> bool {
    (min..=max).contains(&text.len()) && text.bytes().all(|b| b.is_ascii_digit())
}

#[derive(Deserialize, Debug, Clone)]
#[serde(deny_unknown_fields)]
pub struct SaveInput {
    pub phone_number_id: String,
    pub business_account_id: String,
    /// The access token sealed with the field key for this company, or `None` to keep the
    /// token already stored.
    pub token_sealed: Option<Vec<u8>>,
    /// Keyed hash of the token Meta echoes when it checks the webhook address.
    pub verify_token_hash: Option<Vec<u8>>,
    /// The signed intake source of kind `whatsapp` that carries the webhook.
    pub intake_source: Option<Uuid>,
    /// `stand_in` or `live`. Live needs a token.
    pub mode: String,
}

impl Validate for SaveInput {
    fn validate(&self) -> Result<(), ActionError> {
        if !digits(&self.phone_number_id, 5, 30)
            || !digits(&self.business_account_id, 5, 30)
            || !matches!(self.mode.as_str(), "stand_in" | "live")
            || self.token_sealed.as_ref().is_some_and(|t| t.len() <= 24)
            || self
                .verify_token_hash
                .as_ref()
                .is_some_and(|h| h.len() != 32)
            || self.intake_source.is_some_and(|s| s.is_nil())
        {
            return Err(ActionError::Invalid);
        }
        Ok(())
    }
}

pub struct Save;

impl Action for Save {
    const NAME: &'static str = "whatsapp.settings_save";
    const CAPABILITY: &'static str = "whatsapp.manage";
    const AUTHORITY: AuthorityKind = AuthorityKind::Session;
    const CHANGES_ACCESS: bool = false;
    type Input = SaveInput;
    type Output = ();

    async fn authorize(
        access: &Access,
        input: &SaveInput,
        tx: &mut Tx<'_>,
    ) -> Result<Scope, ActionError> {
        if access.scope != Scope::All {
            return Err(ActionError::Denied);
        }
        let company = access.company_id(tx).await?;
        if let Some(source) = input.intake_source {
            sqlx::query_scalar!(
                "SELECT id FROM intake_source WHERE id=$1 AND company_id=$2
                 AND plugin='whatsapp' AND revoked_at IS NULL",
                source,
                company
            )
            .fetch_optional(&mut **tx)
            .await?
            .ok_or(ActionError::NotFound)?;
        }
        Ok(access.scope)
    }

    async fn execute(
        access: &Access,
        input: SaveInput,
        tx: &mut Tx<'_>,
    ) -> Result<((), Vec<Event>), ActionError> {
        let company = access.company_id(tx).await?;
        let stored = sqlx::query_scalar!(
            r#"SELECT token_sealed IS NOT NULL AS "has!" FROM whatsapp_setting
               WHERE company_id=$1 FOR UPDATE"#,
            company
        )
        .fetch_optional(&mut **tx)
        .await?;
        if input.mode == "live" && stored != Some(true) && input.token_sealed.is_none() {
            return Err(ActionError::Conflict);
        }
        if stored.is_some() {
            sqlx::query!(
                "UPDATE whatsapp_setting SET
                    phone_number_id=$2, business_account_id=$3,
                    token_sealed=COALESCE($4, token_sealed),
                    verify_token_hash=COALESCE($5, verify_token_hash),
                    intake_source_id=$6, mode=$7, updated_at=now()
                 WHERE company_id=$1",
                company,
                input.phone_number_id,
                input.business_account_id,
                input.token_sealed,
                input.verify_token_hash,
                input.intake_source,
                input.mode
            )
            .execute(&mut **tx)
            .await?;
        } else {
            sqlx::query!(
                "INSERT INTO whatsapp_setting
                    (company_id, created_by, phone_number_id, business_account_id, token_sealed,
                     verify_token_hash, intake_source_id, mode)
                 VALUES ($1,$2,$3,$4,$5,$6,$7,$8)",
                company,
                access.actor,
                input.phone_number_id,
                input.business_account_id,
                input.token_sealed,
                input.verify_token_hash,
                input.intake_source,
                input.mode
            )
            .execute(&mut **tx)
            .await?;
        }
        Ok((
            (),
            vec![Event {
                kind: "whatsapp.settings_saved",
                subject: company,
            }],
        ))
    }
}

/// What the settings screen may show: never the token or its hash.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Status {
    pub phone_number_id: String,
    pub business_account_id: String,
    pub source: Option<Uuid>,
    pub has_token: bool,
    pub mode: String,
    pub webhook_connected: bool,
}

pub async fn status(ctx: &Ctx<'_>) -> Result<Option<Status>, ActionError> {
    let mut tx = ctx.pool.begin().await?;
    let access = authorize_read(ctx, "whatsapp", "whatsapp.view", &mut tx).await?;
    let company = access.company_id(&mut tx).await?;
    let row = sqlx::query!(
        r#"SELECT phone_number_id, business_account_id, token_sealed IS NOT NULL AS "has_token!", mode,
                  intake_source_id, intake_source_id IS NOT NULL AS "webhook!"
           FROM whatsapp_setting WHERE company_id=$1"#,
        company
    )
    .fetch_optional(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(row.map(|r| Status {
        phone_number_id: r.phone_number_id,
        business_account_id: r.business_account_id,
        source: r.intake_source_id,
        has_token: r.has_token,
        mode: r.mode,
        webhook_connected: r.webhook,
    }))
}

/// Save the connection. The caller supplies the clear token once; only the sealed form
/// reaches the action. `company` is the caller's company, which binds the sealed token.
pub async fn save(
    ctx: &Ctx<'_>,
    key: &FieldKey,
    company: Uuid,
    mut input: SaveInput,
    token: Option<&str>,
    verify_token: Option<&str>,
) -> Result<(), ActionError> {
    if let Some(token) = token {
        input.token_sealed = Some(key.seal(TOKEN_PURPOSE, company, token.as_bytes())?);
    }
    if let Some(verify) = verify_token {
        input.verify_token_hash = Some(key.hmac(VERIFY_PURPOSE, verify.as_bytes()).to_vec());
    }
    run::<Save>(ctx, input).await
}

/// Connect the webhook. `app_secret` is the secret Meta signs deliveries with; it is sealed
/// here and only the sealed form is stored. Returns the source id Meta's callback URL names.
pub async fn connect_webhook(
    ctx: &Ctx<'_>,
    key: &FieldKey,
    name: &str,
    app_secret: &str,
) -> Result<Uuid, ActionError> {
    use backbone_core::actions::intake::{Connect, ConnectInput};
    if app_secret.is_empty() || app_secret.len() > 200 {
        return Err(ActionError::Invalid);
    }
    let id = Uuid::now_v7();
    run::<Connect>(
        ctx,
        ConnectInput {
            id,
            plugin: "whatsapp".into(),
            kind: "whatsapp".into(),
            name: name.into(),
            sealed: key.seal("intake.secret", id, app_secret.as_bytes())?,
        },
    )
    .await
}

/// The caller's company, for sealing values bound to it. Needs `whatsapp.manage`.
pub async fn company(ctx: &Ctx<'_>) -> Result<Uuid, ActionError> {
    let mut tx = ctx.pool.begin().await?;
    let access = authorize_read(ctx, "whatsapp", "whatsapp.manage", &mut tx).await?;
    let company = access.company_id(&mut tx).await?;
    tx.commit().await?;
    Ok(company)
}
