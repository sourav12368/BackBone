//! Web check-in and check-out. A person records only their own attendance, and cannot check
//! in again until they have checked out. The database holds at most one open row per person,
//! so two requests racing for the same check-in cannot both win.
use super::*;

#[derive(Deserialize, Debug, Clone, Default)]
#[serde(deny_unknown_fields)]
pub struct Mark {}

impl Validate for Mark {
    fn validate(&self) -> Result<(), ActionError> {
        Ok(())
    }
}

/// The caller's staff profile must exist and not have ended before today (company time).
async fn require_current_staff(
    actor: Uuid,
    company: Uuid,
    tx: &mut Tx<'_>,
) -> Result<(), ActionError> {
    let current = sqlx::query_scalar!(
        r#"SELECT (e.end_date IS NULL OR e.end_date >= (now() AT TIME ZONE c.timezone)::date) AS "current!"
           FROM people_employee e JOIN company c ON c.id = e.company_id
           WHERE e.person_id=$1 AND e.company_id=$2"#,
        actor,
        company
    )
    .fetch_optional(&mut **tx)
    .await?
    .ok_or(ActionError::NotFound)?;
    if current {
        Ok(())
    } else {
        Err(ActionError::Denied)
    }
}

/// Serialise one person's marks, then return their open attendance row, if any.
async fn open_row(actor: Uuid, tx: &mut Tx<'_>) -> Result<Option<Uuid>, ActionError> {
    sqlx::query!(
        "SELECT 1 AS locked FROM person WHERE id=$1 FOR UPDATE",
        actor
    )
    .fetch_one(&mut **tx)
    .await?;
    Ok(sqlx::query_scalar!(
        "SELECT id FROM people_attendance WHERE person_id=$1 AND checked_out_at IS NULL FOR UPDATE",
        actor
    )
    .fetch_optional(&mut **tx)
    .await?)
}

pub struct CheckIn;

impl Action for CheckIn {
    const NAME: &'static str = "people.check_in";
    const CAPABILITY: &'static str = "people.attend";
    const AUTHORITY: AuthorityKind = AuthorityKind::Session;
    const CHANGES_ACCESS: bool = false;
    type Input = Mark;
    type Output = Uuid;

    async fn authorize(access: &Access, _: &Mark, tx: &mut Tx<'_>) -> Result<Scope, ActionError> {
        let company = actor_company(access.actor, tx).await?;
        require_current_staff(access.actor, company, tx).await?;
        if open_row(access.actor, tx).await?.is_some() {
            return Err(ActionError::Conflict);
        }
        Ok(Scope::Own)
    }

    async fn execute(
        access: &Access,
        _: Mark,
        tx: &mut Tx<'_>,
    ) -> Result<(Uuid, Vec<Event>), ActionError> {
        let company = actor_company(access.actor, tx).await?;
        let id = Uuid::now_v7();
        sqlx::query!(
            "INSERT INTO people_attendance (id, created_by, company_id, person_id, work_date, checked_in_at)
             SELECT $1, $2, $3, $2, (clock_timestamp() AT TIME ZONE c.timezone)::date, clock_timestamp()
             FROM company c WHERE c.id = $3",
            id,
            access.actor,
            company
        )
        .execute(&mut **tx)
        .await?;
        Ok((
            id,
            vec![Event {
                kind: "attendance.marked",
                subject: id,
            }],
        ))
    }
}

pub struct CheckOut;

impl Action for CheckOut {
    const NAME: &'static str = "people.check_out";
    const CAPABILITY: &'static str = "people.attend";
    const AUTHORITY: AuthorityKind = AuthorityKind::Session;
    const CHANGES_ACCESS: bool = false;
    type Input = Mark;
    type Output = Uuid;

    async fn authorize(access: &Access, _: &Mark, tx: &mut Tx<'_>) -> Result<Scope, ActionError> {
        actor_company(access.actor, tx).await?;
        // Nothing to close is a conflict with the person's own state, not a missing record.
        open_row(access.actor, tx)
            .await?
            .ok_or(ActionError::Conflict)?;
        Ok(Scope::Own)
    }

    async fn execute(
        access: &Access,
        _: Mark,
        tx: &mut Tx<'_>,
    ) -> Result<(Uuid, Vec<Event>), ActionError> {
        let id = sqlx::query_scalar!(
            "UPDATE people_attendance SET checked_out_at=clock_timestamp()
             WHERE person_id=$1 AND checked_out_at IS NULL RETURNING id",
            access.actor
        )
        .fetch_one(&mut **tx)
        .await?;
        Ok((
            id,
            vec![Event {
                kind: "attendance.marked",
                subject: id,
            }],
        ))
    }
}

#[cfg(test)]
mod tests;
