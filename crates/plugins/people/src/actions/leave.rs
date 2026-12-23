//! Leave balances, requests and decisions. Days are whole working days: weekdays that are not
//! a public holiday in the person's country. A person's pending and approved requests together
//! can never exceed their allowance for the year, and a request that overlaps another pending
//! or approved one is refused.
use super::*;
use serde::Serialize;

/// Working days from `starts` to `ends` inclusive for `person`: Monday to Friday, minus the
/// public holidays of the person's country (their profile's, else the company's).
pub(crate) async fn working_days(
    person: Uuid,
    company: Uuid,
    starts: &str,
    ends: &str,
    tx: &mut Tx<'_>,
) -> Result<i32, ActionError> {
    Ok(sqlx::query_scalar!(
        r#"SELECT count(*)::int AS "n!"
           FROM generate_series($3::text::date, $4::text::date, interval '1 day') AS d(day)
           CROSS JOIN (
               SELECT COALESCE(e.country, c.country) AS country
               FROM company c LEFT JOIN people_employee e ON e.person_id=$1 AND e.company_id=c.id
               WHERE c.id=$2) home
           WHERE extract(isodow FROM d.day) < 6
             AND NOT EXISTS (SELECT 1 FROM people_holiday h
                             WHERE h.company_id=$2 AND h.country=home.country AND h.on_date=d.day::date)"#,
        person,
        company,
        starts,
        ends
    )
    .fetch_one(&mut **tx)
    .await?)
}

/// Serialise one person's leave changes, so two requests cannot both fit the same allowance.
async fn lock_person(person: Uuid, tx: &mut Tx<'_>) -> Result<(), ActionError> {
    sqlx::query!(
        "SELECT 1 AS locked FROM person WHERE id=$1 FOR UPDATE",
        person
    )
    .fetch_one(&mut **tx)
    .await?;
    Ok(())
}

#[derive(Deserialize, Debug, Clone)]
#[serde(deny_unknown_fields)]
pub struct BalanceInput {
    pub person: Uuid,
    pub leave_type: Uuid,
    pub year: u16,
    pub allowance_days: u16,
}

impl Validate for BalanceInput {
    fn validate(&self) -> Result<(), ActionError> {
        if self.person.is_nil()
            || self.leave_type.is_nil()
            || !(2000..=2100).contains(&self.year)
            || self.allowance_days > 366
        {
            return Err(ActionError::Invalid);
        }
        Ok(())
    }
}

/// Sets a person's yearly allowance for one leave type. It cannot go below what is already
/// pending or approved.
pub struct BalanceSet;

impl Action for BalanceSet {
    const NAME: &'static str = "people.leave_balance_set";
    const CAPABILITY: &'static str = "people.edit";
    const AUTHORITY: AuthorityKind = AuthorityKind::Session;
    const CHANGES_ACCESS: bool = false;
    type Input = BalanceInput;
    type Output = Uuid;

    async fn authorize(
        access: &Access,
        input: &BalanceInput,
        tx: &mut Tx<'_>,
    ) -> Result<Scope, ActionError> {
        let company = actor_company(access.actor, tx).await?;
        employee_of(input.person, company, tx).await?;
        sqlx::query_scalar!(
            "SELECT id FROM people_leave_type WHERE id=$1 AND company_id=$2",
            input.leave_type,
            company
        )
        .fetch_optional(&mut **tx)
        .await?
        .ok_or(ActionError::NotFound)?;
        if !access.covers(input.person, tx).await? {
            return Err(ActionError::Denied);
        }
        lock_person(input.person, tx).await?;
        if i32::from(input.allowance_days)
            < committed(input.person, input.leave_type, input.year, tx).await?
        {
            return Err(ActionError::Conflict);
        }
        Ok(access.scope)
    }

    async fn execute(
        access: &Access,
        input: BalanceInput,
        tx: &mut Tx<'_>,
    ) -> Result<(Uuid, Vec<Event>), ActionError> {
        let company = actor_company(access.actor, tx).await?;
        let id = sqlx::query_scalar!(
            "INSERT INTO people_leave_balance
               (id, created_by, company_id, person_id, leave_type_id, year, allowance_days)
             VALUES ($1,$2,$3,$4,$5,$6,$7)
             ON CONFLICT (person_id, leave_type_id, year)
             DO UPDATE SET allowance_days=EXCLUDED.allowance_days, updated_at=now()
             RETURNING id",
            Uuid::now_v7(),
            access.actor,
            company,
            input.person,
            input.leave_type,
            i32::from(input.year),
            i32::from(input.allowance_days)
        )
        .fetch_one(&mut **tx)
        .await?;
        Ok((
            id,
            vec![Event {
                kind: "leave_balance.set",
                subject: id,
            }],
        ))
    }
}

/// Days already pending or approved for this person, type and year.
async fn committed(
    person: Uuid,
    leave_type: Uuid,
    year: u16,
    tx: &mut Tx<'_>,
) -> Result<i32, ActionError> {
    Ok(sqlx::query_scalar!(
        r#"SELECT COALESCE(sum(days),0)::int AS "n!" FROM people_leave_request
           WHERE person_id=$1 AND leave_type_id=$2 AND extract(year FROM starts_on)::int=$3
             AND status IN ('pending','approved')"#,
        person,
        leave_type,
        i32::from(year)
    )
    .fetch_one(&mut **tx)
    .await?)
}

#[derive(Deserialize, Debug, Clone)]
#[serde(deny_unknown_fields)]
pub struct RequestInput {
    pub leave_type: Uuid,
    /// `YYYY-MM-DD`
    pub starts_on: String,
    /// `YYYY-MM-DD`, in the same year as `starts_on`
    pub ends_on: String,
}

impl Validate for RequestInput {
    fn validate(&self) -> Result<(), ActionError> {
        let start = dates::parse(&self.starts_on);
        let end = dates::parse(&self.ends_on);
        match (self.leave_type.is_nil(), start, end) {
            (false, Some(s), Some(e)) if e >= s && e.0 == s.0 => Ok(()),
            _ => Err(ActionError::Invalid),
        }
    }
}

/// Asks for leave for the caller. Needs a balance for that year with enough days left.
pub struct Request;

impl Action for Request {
    const NAME: &'static str = "people.leave_request";
    const CAPABILITY: &'static str = "people.leave";
    const AUTHORITY: AuthorityKind = AuthorityKind::Session;
    const CHANGES_ACCESS: bool = false;
    type Input = RequestInput;
    type Output = Uuid;

    async fn authorize(
        access: &Access,
        input: &RequestInput,
        tx: &mut Tx<'_>,
    ) -> Result<Scope, ActionError> {
        let company = actor_company(access.actor, tx).await?;
        lock_person(access.actor, tx).await?;
        let current = sqlx::query_scalar!(
            r#"SELECT (e.end_date IS NULL OR e.end_date >= (now() AT TIME ZONE c.timezone)::date) AS "current!"
               FROM people_employee e JOIN company c ON c.id = e.company_id
               WHERE e.person_id=$1 AND e.company_id=$2"#,
            access.actor,
            company
        )
        .fetch_optional(&mut **tx)
        .await?
        .ok_or(ActionError::NotFound)?;
        if !current {
            return Err(ActionError::Denied);
        }
        sqlx::query_scalar!(
            "SELECT id FROM people_leave_type WHERE id=$1 AND company_id=$2",
            input.leave_type,
            company
        )
        .fetch_optional(&mut **tx)
        .await?
        .ok_or(ActionError::NotFound)?;
        let days =
            working_days(access.actor, company, &input.starts_on, &input.ends_on, tx).await?;
        if days == 0 {
            return Err(ActionError::Invalid);
        }
        let year = dates::parse(&input.starts_on)
            .ok_or(ActionError::Invalid)?
            .0;
        let allowance = sqlx::query_scalar!(
            "SELECT allowance_days FROM people_leave_balance
             WHERE person_id=$1 AND leave_type_id=$2 AND year=$3",
            access.actor,
            input.leave_type,
            i32::from(year)
        )
        .fetch_optional(&mut **tx)
        .await?
        .ok_or(ActionError::Conflict)?;
        if committed(access.actor, input.leave_type, year, tx).await? + days > allowance {
            return Err(ActionError::Conflict);
        }
        let overlap = sqlx::query_scalar!(
            r#"SELECT EXISTS(SELECT 1 FROM people_leave_request
               WHERE person_id=$1 AND status IN ('pending','approved')
                 AND starts_on <= $3::text::date AND ends_on >= $2::text::date) AS "e!""#,
            access.actor,
            input.starts_on,
            input.ends_on
        )
        .fetch_one(&mut **tx)
        .await?;
        if overlap {
            return Err(ActionError::Conflict);
        }
        Ok(Scope::Own)
    }

    async fn execute(
        access: &Access,
        input: RequestInput,
        tx: &mut Tx<'_>,
    ) -> Result<(Uuid, Vec<Event>), ActionError> {
        let company = actor_company(access.actor, tx).await?;
        let days =
            working_days(access.actor, company, &input.starts_on, &input.ends_on, tx).await?;
        let id = Uuid::now_v7();
        sqlx::query!(
            "INSERT INTO people_leave_request
               (id, created_by, company_id, person_id, leave_type_id, starts_on, ends_on, days)
             VALUES ($1,$2,$3,$2,$4,$5::text::date,$6::text::date,$7)",
            id,
            access.actor,
            company,
            input.leave_type,
            input.starts_on,
            input.ends_on,
            days
        )
        .execute(&mut **tx)
        .await?;
        Ok((
            id,
            vec![Event {
                kind: "leave.requested",
                subject: id,
            }],
        ))
    }
}

#[derive(Serialize, Debug, Clone, Copy, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Decision {
    Approved,
    Declined,
}

/// What a decision needs to know about the request, read with the row locked.
pub(crate) struct Pending {
    pub person: Uuid,
    leave_type: Uuid,
    year: i32,
    days: i32,
}

/// Lock the request in the actor's company and check that it can be decided by them: still
/// pending, not their own, and its person is inside the actor's scope. Returns `Conflict` for
/// a request already decided.
pub(crate) async fn check_decidable(
    access: &Access,
    request: Uuid,
    tx: &mut Tx<'_>,
) -> Result<Pending, ActionError> {
    let company = actor_company(access.actor, tx).await?;
    let row = sqlx::query!(
        r#"SELECT person_id, leave_type_id, extract(year FROM starts_on)::int AS "year!", days, status
           FROM people_leave_request WHERE id=$1 AND company_id=$2 FOR UPDATE"#,
        request,
        company
    )
    .fetch_optional(&mut **tx)
    .await?
    .ok_or(ActionError::NotFound)?;
    // Nobody decides their own leave, whatever their scope.
    if row.person_id == access.actor || !access.covers(row.person_id, tx).await? {
        return Err(ActionError::Denied);
    }
    if row.status != "pending" {
        return Err(ActionError::Conflict);
    }
    Ok(Pending {
        person: row.person_id,
        leave_type: row.leave_type_id,
        year: row.year,
        days: row.days,
    })
}

/// Record the decision. Approval re-checks the allowance against approved days only, because
/// the pending days of this request were already held when it was made.
pub(crate) async fn apply_decision(
    access: &Access,
    request: Uuid,
    pending: &Pending,
    decision: Decision,
    tx: &mut Tx<'_>,
) -> Result<(), ActionError> {
    lock_person(pending.person, tx).await?;
    if decision == Decision::Approved {
        let allowance = sqlx::query_scalar!(
            "SELECT allowance_days FROM people_leave_balance
             WHERE person_id=$1 AND leave_type_id=$2 AND year=$3",
            pending.person,
            pending.leave_type,
            pending.year
        )
        .fetch_optional(&mut **tx)
        .await?
        .ok_or(ActionError::Conflict)?;
        let approved = sqlx::query_scalar!(
            r#"SELECT COALESCE(sum(days),0)::int AS "n!" FROM people_leave_request
               WHERE person_id=$1 AND leave_type_id=$2 AND extract(year FROM starts_on)::int=$3
                 AND status='approved'"#,
            pending.person,
            pending.leave_type,
            pending.year
        )
        .fetch_one(&mut **tx)
        .await?;
        if approved + pending.days > allowance {
            return Err(ActionError::Conflict);
        }
    }
    let status = match decision {
        Decision::Approved => "approved",
        Decision::Declined => "declined",
    };
    sqlx::query!(
        "UPDATE people_leave_request SET status=$2, decided_by=$3, decided_at=clock_timestamp(),
         updated_at=now() WHERE id=$1",
        request,
        status,
        access.actor
    )
    .execute(&mut **tx)
    .await?;
    Ok(())
}

#[derive(Deserialize, Debug, Clone)]
#[serde(deny_unknown_fields)]
pub struct DecideInput {
    pub request: Uuid,
    pub approve: bool,
}

impl Validate for DecideInput {
    fn validate(&self) -> Result<(), ActionError> {
        if self.request.is_nil() {
            return Err(ActionError::Invalid);
        }
        Ok(())
    }
}

/// Approves or declines a pending request of someone in the caller's scope. The decision is
/// final: a decided request is never reopened.
pub struct Decide;

impl Action for Decide {
    const NAME: &'static str = "people.leave_decide";
    const CAPABILITY: &'static str = "people.approve";
    const AUTHORITY: AuthorityKind = AuthorityKind::Session;
    const CHANGES_ACCESS: bool = false;
    type Input = DecideInput;
    type Output = Decision;

    async fn authorize(
        access: &Access,
        input: &DecideInput,
        tx: &mut Tx<'_>,
    ) -> Result<Scope, ActionError> {
        check_decidable(access, input.request, tx).await?;
        Ok(access.scope)
    }

    async fn execute(
        access: &Access,
        input: DecideInput,
        tx: &mut Tx<'_>,
    ) -> Result<(Decision, Vec<Event>), ActionError> {
        let pending = check_decidable(access, input.request, tx).await?;
        let decision = if input.approve {
            Decision::Approved
        } else {
            Decision::Declined
        };
        apply_decision(access, input.request, &pending, decision, tx).await?;
        Ok((
            decision,
            vec![Event {
                kind: "leave.decided",
                subject: input.request,
            }],
        ))
    }
}

#[cfg(test)]
mod tests;
