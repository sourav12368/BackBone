use super::*;
use serde::Deserialize;

pub const ZONES: &[&str] = &[
    "UTC",
    "Europe/London",
    "Europe/Dublin",
    "Europe/Paris",
    "Europe/Berlin",
    "Europe/Amsterdam",
    "Europe/Brussels",
    "Europe/Luxembourg",
    "Europe/Madrid",
    "Atlantic/Canary",
    "Europe/Lisbon",
    "Atlantic/Azores",
    "Atlantic/Madeira",
    "Europe/Rome",
    "Europe/Stockholm",
    "Europe/Helsinki",
    "Europe/Tallinn",
    "Europe/Riga",
    "Europe/Vilnius",
    "Europe/Warsaw",
    "Europe/Prague",
    "Europe/Bratislava",
    "Europe/Vienna",
    "Europe/Budapest",
    "Europe/Bucharest",
    "Europe/Sofia",
    "Europe/Athens",
    "Europe/Ljubljana",
    "Europe/Zagreb",
    "Europe/Copenhagen",
    "Europe/Malta",
    "Asia/Nicosia",
];

#[derive(Deserialize, Serialize, Debug, PartialEq, Eq, Clone)]
#[serde(deny_unknown_fields)]
pub struct Regional {
    pub locale: String,
    pub timezone: String,
    pub currency: String,
    pub week_start: i16,
}

impl Validate for Regional {
    fn validate(&self) -> Result<(), ActionError> {
        if self.locale != "en-GB"
            || !ZONES.contains(&self.timezone.as_str())
            || !matches!(self.currency.as_str(), "GBP" | "EUR")
            || !(1..=7).contains(&self.week_start)
        {
            return Err(ActionError::Invalid);
        }
        Ok(())
    }
}

pub async fn read(ctx: &Ctx<'_>) -> Result<Regional, ActionError> {
    let mut tx = ctx.pool.begin().await?;
    let access = authorize_read(ctx, "core", Save::CAPABILITY, &mut tx).await?;
    if access.scope != Scope::All {
        return Err(ActionError::Denied);
    }
    let current = sqlx::query_as!(
        Regional,
        "SELECT locale,timezone,currency,week_start FROM company"
    )
    .fetch_one(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(current)
}

pub struct Save;

impl Action for Save {
    const NAME: &'static str = "core.regional_save";
    const CAPABILITY: &'static str = "admin.settings";
    const AUTHORITY: AuthorityKind = AuthorityKind::Session;
    const CHANGES_ACCESS: bool = false;
    type Input = Regional;
    type Output = ();

    async fn authorize(
        access: &Access,
        _: &Regional,
        _: &mut Tx<'_>,
    ) -> Result<Scope, ActionError> {
        if access.scope != Scope::All {
            return Err(ActionError::Denied);
        }
        Ok(Scope::All)
    }

    async fn execute(
        _: &Access,
        input: Regional,
        tx: &mut Tx<'_>,
    ) -> Result<((), Vec<Event>), ActionError> {
        let id = sqlx::query_scalar!("SELECT id FROM company FOR UPDATE")
            .fetch_one(&mut **tx)
            .await?;
        sqlx::query!("UPDATE company SET locale=$1,timezone=$2,currency=$3,week_start=$4,updated_at=now() WHERE id=$5",
            input.locale,input.timezone,input.currency,input.week_start,id).execute(&mut **tx).await?;
        Ok((
            (),
            vec![Event {
                kind: "settings.changed",
                subject: id,
            }],
        ))
    }
}
