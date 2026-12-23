//! Company settings for leave: leave types and public holidays by country. Both change what
//! everyone can request, so they need `people.configure` at scope `all`.
use super::*;

const NAME_MAX_TYPE: usize = 40;
const NAME_MAX_HOLIDAY: usize = 80;

pub(crate) fn country_ok(country: &str) -> bool {
    country.len() == 2 && country.bytes().all(|b| b.is_ascii_uppercase())
}

#[derive(Deserialize, Debug, Clone)]
#[serde(deny_unknown_fields)]
pub struct LeaveTypeInput {
    /// `None` creates a leave type; `Some` edits that one.
    pub id: Option<Uuid>,
    pub name: String,
    pub paid: bool,
    pub default_days: u16,
}

impl Validate for LeaveTypeInput {
    fn validate(&self) -> Result<(), ActionError> {
        if self.id.is_some_and(|id| id.is_nil())
            || !line_ok(&self.name, NAME_MAX_TYPE)
            || self.default_days > 366
        {
            return Err(ActionError::Invalid);
        }
        Ok(())
    }
}

pub struct LeaveTypeSave;

impl Action for LeaveTypeSave {
    const NAME: &'static str = "people.leave_type_save";
    const CAPABILITY: &'static str = "people.configure";
    const AUTHORITY: AuthorityKind = AuthorityKind::Session;
    const CHANGES_ACCESS: bool = false;
    type Input = LeaveTypeInput;
    type Output = Uuid;

    async fn authorize(
        _: &Access,
        _: &LeaveTypeInput,
        _: &mut Tx<'_>,
    ) -> Result<Scope, ActionError> {
        Ok(Scope::All)
    }

    async fn execute(
        access: &Access,
        input: LeaveTypeInput,
        tx: &mut Tx<'_>,
    ) -> Result<(Uuid, Vec<Event>), ActionError> {
        let company = actor_company(access.actor, tx).await?;
        let name = input.name.trim();
        let id = input.id.unwrap_or_else(Uuid::now_v7);
        let clash = sqlx::query_scalar!(
            r#"SELECT EXISTS(SELECT 1 FROM people_leave_type
               WHERE company_id=$1 AND lower(name)=lower($2) AND id<>$3) AS "e!""#,
            company,
            name,
            id
        )
        .fetch_one(&mut **tx)
        .await?;
        if clash {
            return Err(ActionError::Conflict);
        }
        if input.id.is_some() {
            let updated = sqlx::query!(
                "UPDATE people_leave_type SET name=$3, paid=$4, default_days=$5, updated_at=now()
                 WHERE id=$1 AND company_id=$2",
                id,
                company,
                name,
                input.paid,
                i32::from(input.default_days)
            )
            .execute(&mut **tx)
            .await?;
            if updated.rows_affected() == 0 {
                return Err(ActionError::NotFound);
            }
        } else {
            sqlx::query!(
                "INSERT INTO people_leave_type (id, created_by, company_id, name, paid, default_days)
                 VALUES ($1,$2,$3,$4,$5,$6)",
                id,
                access.actor,
                company,
                name,
                input.paid,
                i32::from(input.default_days)
            )
            .execute(&mut **tx)
            .await?;
        }
        Ok((
            id,
            vec![Event {
                kind: "leave_type.saved",
                subject: id,
            }],
        ))
    }
}

#[derive(Deserialize, Debug, Clone)]
#[serde(deny_unknown_fields)]
pub struct HolidayInput {
    /// Two capital letters, e.g. `GB`.
    pub country: String,
    /// `YYYY-MM-DD`
    pub on_date: String,
    pub name: String,
}

impl Validate for HolidayInput {
    fn validate(&self) -> Result<(), ActionError> {
        if !country_ok(&self.country)
            || !date_ok(&self.on_date)
            || !line_ok(&self.name, NAME_MAX_HOLIDAY)
        {
            return Err(ActionError::Invalid);
        }
        Ok(())
    }
}

pub struct HolidayAdd;

impl Action for HolidayAdd {
    const NAME: &'static str = "people.holiday_add";
    const CAPABILITY: &'static str = "people.configure";
    const AUTHORITY: AuthorityKind = AuthorityKind::Session;
    const CHANGES_ACCESS: bool = false;
    type Input = HolidayInput;
    type Output = Uuid;

    async fn authorize(
        access: &Access,
        input: &HolidayInput,
        tx: &mut Tx<'_>,
    ) -> Result<Scope, ActionError> {
        let company = actor_company(access.actor, tx).await?;
        let taken = sqlx::query_scalar!(
            r#"SELECT EXISTS(SELECT 1 FROM people_holiday
               WHERE company_id=$1 AND country=$2 AND on_date=$3::text::date) AS "e!""#,
            company,
            input.country,
            input.on_date
        )
        .fetch_one(&mut **tx)
        .await?;
        if taken {
            return Err(ActionError::Conflict);
        }
        Ok(Scope::All)
    }

    async fn execute(
        access: &Access,
        input: HolidayInput,
        tx: &mut Tx<'_>,
    ) -> Result<(Uuid, Vec<Event>), ActionError> {
        let company = actor_company(access.actor, tx).await?;
        let id = Uuid::now_v7();
        sqlx::query!(
            "INSERT INTO people_holiday (id, created_by, company_id, country, on_date, name)
             VALUES ($1,$2,$3,$4,$5::text::date,$6)",
            id,
            access.actor,
            company,
            input.country,
            input.on_date,
            input.name.trim()
        )
        .execute(&mut **tx)
        .await?;
        Ok((
            id,
            vec![Event {
                kind: "holiday.added",
                subject: id,
            }],
        ))
    }
}

#[derive(Deserialize, Debug, Clone)]
#[serde(deny_unknown_fields)]
pub struct HolidayRemoveInput {
    pub id: Uuid,
}

impl Validate for HolidayRemoveInput {
    fn validate(&self) -> Result<(), ActionError> {
        if self.id.is_nil() {
            return Err(ActionError::Invalid);
        }
        Ok(())
    }
}

/// Removes a holiday. Requests already counted keep the days they were counted with.
pub struct HolidayRemove;

impl Action for HolidayRemove {
    const NAME: &'static str = "people.holiday_remove";
    const CAPABILITY: &'static str = "people.configure";
    const AUTHORITY: AuthorityKind = AuthorityKind::Session;
    const CHANGES_ACCESS: bool = false;
    type Input = HolidayRemoveInput;
    type Output = ();

    async fn authorize(
        access: &Access,
        input: &HolidayRemoveInput,
        tx: &mut Tx<'_>,
    ) -> Result<Scope, ActionError> {
        let company = actor_company(access.actor, tx).await?;
        sqlx::query_scalar!(
            "SELECT id FROM people_holiday WHERE id=$1 AND company_id=$2",
            input.id,
            company
        )
        .fetch_optional(&mut **tx)
        .await?
        .ok_or(ActionError::NotFound)?;
        Ok(Scope::All)
    }

    async fn execute(
        access: &Access,
        input: HolidayRemoveInput,
        tx: &mut Tx<'_>,
    ) -> Result<((), Vec<Event>), ActionError> {
        let company = actor_company(access.actor, tx).await?;
        // A concurrent removal that won the race deleted the row first: nothing left to remove.
        let removed = sqlx::query!(
            "DELETE FROM people_holiday WHERE id=$1 AND company_id=$2",
            input.id,
            company
        )
        .execute(&mut **tx)
        .await?;
        if removed.rows_affected() == 0 {
            return Err(ActionError::NotFound);
        }
        Ok((
            (),
            vec![Event {
                kind: "holiday.removed",
                subject: input.id,
            }],
        ))
    }
}

#[cfg(test)]
mod tests;
