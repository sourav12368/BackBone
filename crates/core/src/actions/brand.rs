//! Run-time company brand overrides (decision 0029).

use super::*;
use crate::brand::{
    BrandOverride, Kit, clean_logo, validate_default_accent, validate_display_name,
};
use serde::Deserialize;

#[derive(Deserialize, Serialize, Debug, Clone, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum LogoUpdate {
    Keep,
    Remove,
    Replace(Vec<u8>),
}

#[derive(Deserialize, Debug, Clone, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct BrandUpdate {
    pub display_name: String,
    pub accent_colour: String,
    pub logo: LogoUpdate,
}

impl BrandUpdate {
    /// Validate all fields together against the loaded kit, returning a plain-worded
    /// Fluent key on the first failure so callers can surface actionable feedback.
    pub fn validate_with_kit(&self, kit: &Kit) -> Result<(), &'static str> {
        validate_display_name(&self.display_name).map_err(|_| "brand-name-invalid")?;
        match kit.validate_accent(&self.accent_colour) {
            Ok(_) => {}
            Err("brand-colour") => return Err("brand-colour-invalid"),
            Err(_) => return Err("brand-colour-contrast"),
        }
        if let LogoUpdate::Replace(bytes) = &self.logo {
            clean_logo(bytes).map_err(|_| "brand-logo-invalid")?;
        }
        Ok(())
    }
}

impl Validate for BrandUpdate {
    fn validate(&self) -> Result<(), ActionError> {
        validate_display_name(&self.display_name).map_err(|_| ActionError::Invalid)?;
        validate_default_accent(&self.accent_colour).map_err(|_| ActionError::Invalid)?;
        if let LogoUpdate::Replace(bytes) = &self.logo {
            clean_logo(bytes).map_err(|_| ActionError::Invalid)?;
        }
        Ok(())
    }
}

/// Read the current brand overrides for the caller's company (owner only).
pub async fn read(ctx: &Ctx<'_>) -> Result<BrandOverride, ActionError> {
    let mut tx = ctx.pool.begin().await?;
    let access = authorize_read(ctx, "core", Update::CAPABILITY, &mut tx).await?;
    if access.scope != Scope::All {
        return Err(ActionError::Denied);
    }
    let company_id = sqlx::query_scalar!(
        "SELECT company_id FROM person WHERE id=$1 AND status='active'",
        access.actor
    )
    .fetch_one(&mut *tx)
    .await?;
    let row = sqlx::query!(
        "SELECT display_name, accent_colour, logo_png, logo_removed
         FROM brand_override WHERE company_id=$1",
        company_id
    )
    .fetch_optional(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(row
        .map(|r| BrandOverride {
            display_name: r.display_name,
            accent_colour: r.accent_colour,
            logo_png: r.logo_png,
            logo_removed: r.logo_removed,
        })
        .unwrap_or_default())
}

async fn single_company_id(pool: &PgPool) -> Result<Option<Uuid>, ActionError> {
    let ids = sqlx::query_scalar!("SELECT id FROM company LIMIT 2")
        .fetch_all(pool)
        .await?;
    Ok((ids.len() == 1).then(|| ids[0]))
}

/// Read effective brand overrides for rendering the shell and public assets.
/// Scoped to the active session's company when present, or the single install company
/// when unambiguous (never exposes another company when multiple companies exist).
pub async fn effective(
    pool: &PgPool,
    session_hash: Option<&[u8; 32]>,
) -> Result<BrandOverride, ActionError> {
    let company_id = match session_hash {
        Some(hash) => {
            let from_session = sqlx::query_scalar!(
                "SELECT p.company_id FROM session s JOIN person p ON p.id=s.person_id
                 WHERE s.token_hash=$1 AND s.expires_at>clock_timestamp() AND p.status='active'",
                &hash[..]
            )
            .fetch_optional(pool)
            .await?;
            match from_session {
                Some(id) => Some(id),
                None => single_company_id(pool).await?,
            }
        }
        None => single_company_id(pool).await?,
    };
    let Some(company_id) = company_id else {
        return Ok(BrandOverride::default());
    };
    let row = sqlx::query!(
        "SELECT display_name, accent_colour, logo_png, logo_removed
         FROM brand_override WHERE company_id=$1",
        company_id
    )
    .fetch_optional(pool)
    .await?;
    Ok(row
        .map(|r| BrandOverride {
            display_name: r.display_name,
            accent_colour: r.accent_colour,
            logo_png: r.logo_png,
            logo_removed: r.logo_removed,
        })
        .unwrap_or_default())
}

pub struct Update;

impl Action for Update {
    const NAME: &'static str = "core.brand_update";
    const CAPABILITY: &'static str = "superadmin";
    const AUTHORITY: AuthorityKind = AuthorityKind::Session;
    const CHANGES_ACCESS: bool = false;
    type Input = BrandUpdate;
    type Output = ();

    async fn authorize(
        access: &Access,
        _: &BrandUpdate,
        _: &mut Tx<'_>,
    ) -> Result<Scope, ActionError> {
        if access.scope != Scope::All {
            return Err(ActionError::Denied);
        }
        Ok(Scope::All)
    }

    async fn execute(
        access: &Access,
        input: BrandUpdate,
        tx: &mut Tx<'_>,
    ) -> Result<((), Vec<Event>), ActionError> {
        let display_name =
            validate_display_name(&input.display_name).map_err(|_| ActionError::Invalid)?;
        let accent_colour =
            validate_default_accent(&input.accent_colour).map_err(|_| ActionError::Invalid)?;
        let (logo_mode, logo_bytes, logo_removed) = match &input.logo {
            LogoUpdate::Keep => ("keep", None, false),
            LogoUpdate::Remove => ("remove", None, true),
            LogoUpdate::Replace(bytes) => (
                "replace",
                Some(clean_logo(bytes).map_err(|_| ActionError::Invalid)?),
                false,
            ),
        };
        let company_id = sqlx::query_scalar!(
            "SELECT company_id FROM person WHERE id=$1 AND status='active'",
            access.actor
        )
        .fetch_one(&mut **tx)
        .await?;
        sqlx::query_scalar!("SELECT id FROM company WHERE id=$1 FOR UPDATE", company_id)
            .fetch_one(&mut **tx)
            .await?;
        let id = sqlx::query_scalar!(
            "INSERT INTO brand_override (
                id, created_by, company_id, display_name, accent_colour, logo_png, logo_removed
             )
             VALUES ($1, $2, $3, $4, $5, $6, $7)
             ON CONFLICT (company_id) DO UPDATE SET
                display_name = EXCLUDED.display_name,
                accent_colour = EXCLUDED.accent_colour,
                logo_png = CASE
                    WHEN $8 = 'keep' THEN brand_override.logo_png
                    WHEN $8 = 'remove' THEN NULL
                    ELSE EXCLUDED.logo_png
                END,
                logo_removed = CASE
                    WHEN $8 = 'keep' THEN brand_override.logo_removed
                    WHEN $8 = 'remove' THEN true
                    ELSE false
                END,
                updated_at = now()
             RETURNING id",
            Uuid::now_v7(),
            access.actor,
            company_id,
            display_name,
            accent_colour,
            logo_bytes,
            logo_removed,
            logo_mode
        )
        .fetch_one(&mut **tx)
        .await?;
        Ok((
            (),
            vec![Event {
                kind: "brand.changed",
                subject: id,
            }],
        ))
    }
}
