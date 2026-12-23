//! Leave reads: types, holidays, balances, a person's requests and the requests waiting for
//! the caller's decision.
use super::*;
use backbone_core::actions::current_person;

#[derive(Serialize, Debug, Clone, PartialEq, Eq)]
pub struct LeaveTypeRow {
    pub id: Uuid,
    pub name: String,
    pub paid: bool,
    pub default_days: i32,
}

/// Leave types by name. Anyone who may ask for leave sees them, and so does whoever
/// configures them.
pub async fn leave_types(ctx: &Ctx<'_>) -> Result<Vec<LeaveTypeRow>, ActionError> {
    let mut tx = ctx.pool.begin().await?;
    let access = match authorize_read(ctx, "people", "people.leave", &mut tx).await {
        Ok(access) => access,
        Err(_) => {
            tx.rollback().await?;
            tx = ctx.pool.begin().await?;
            authorize_read(ctx, "people", "people.configure", &mut tx).await?
        }
    };
    let rows = sqlx::query!(
        "SELECT t.id, t.name, t.paid, t.default_days FROM people_leave_type t
         JOIN person me ON me.id = $1 AND me.company_id = t.company_id
         ORDER BY lower(t.name), t.id LIMIT $2",
        access.actor,
        LIMIT
    )
    .fetch_all(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(rows
        .into_iter()
        .map(|r| LeaveTypeRow {
            id: r.id,
            name: r.name,
            paid: r.paid,
            default_days: r.default_days,
        })
        .collect())
}

#[derive(Serialize, Debug, Clone, PartialEq, Eq)]
pub struct HolidayRow {
    pub id: Uuid,
    pub country: String,
    /// `YYYY-MM-DD`
    pub on_date: String,
    pub name: String,
}

/// One page (from 0) of public holidays, latest date first. Needs `people.configure`.
pub async fn holidays(ctx: &Ctx<'_>, page: i64) -> Result<Paged<HolidayRow>, ActionError> {
    let skip = offset(page)?;
    let mut tx = ctx.pool.begin().await?;
    let access = authorize_read(ctx, "people", "people.configure", &mut tx).await?;
    let rows = sqlx::query!(
        r#"SELECT h.id, h.country::text AS "country!", h.on_date::text AS "on_date!", h.name
           FROM people_holiday h
           JOIN person me ON me.id = $1 AND me.company_id = h.company_id
           ORDER BY h.on_date DESC, h.country, h.id LIMIT $2 OFFSET $3"#,
        access.actor,
        PAGE + 1,
        skip
    )
    .fetch_all(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(paged(
        rows.into_iter()
            .map(|r| HolidayRow {
                id: r.id,
                country: r.country,
                on_date: r.on_date,
                name: r.name,
            })
            .collect(),
    ))
}

#[derive(Serialize, Debug, Clone, PartialEq, Eq)]
pub struct BalanceRow {
    pub leave_type: String,
    pub allowance: i32,
    /// Days in approved requests.
    pub taken: i32,
    /// Days in requests still waiting for a decision.
    pub pending: i32,
}

#[derive(Serialize, Debug, Clone, PartialEq, Eq)]
pub struct BalanceView {
    pub year: i32,
    pub rows: Vec<BalanceRow>,
}

/// A person's leave balances for a calendar year (the company's current year when `None`).
/// A person reads their own with `people.leave`; anyone else's needs `people.view` over them.
pub async fn balances(
    ctx: &Ctx<'_>,
    person: Uuid,
    year: Option<i32>,
) -> Result<BalanceView, ActionError> {
    if year.is_some_and(|y| !(2000..=2100).contains(&y)) {
        return Err(ActionError::Invalid);
    }
    let me = current_person(ctx).await?;
    let mut tx = ctx.pool.begin().await?;
    let capability = if person == me {
        "people.leave"
    } else {
        "people.view"
    };
    let access = authorize_read(ctx, "people", capability, &mut tx).await?;
    require_same_company(access.actor, person, &mut tx).await?;
    if !access.covers(person, &mut tx).await? {
        return Err(ActionError::NotFound);
    }
    let year = match year {
        Some(year) => year,
        None => {
            sqlx::query_scalar!(
                r#"SELECT extract(year FROM now() AT TIME ZONE c.timezone)::int AS "year!"
               FROM person me JOIN company c ON c.id = me.company_id WHERE me.id = $1"#,
                access.actor
            )
            .fetch_one(&mut *tx)
            .await?
        }
    };
    let rows = sqlx::query!(
        r#"SELECT t.name, b.allowance_days,
                  COALESCE(SUM(r.days) FILTER (WHERE r.status = 'approved'), 0)::int AS "taken!",
                  COALESCE(SUM(r.days) FILTER (WHERE r.status = 'pending'), 0)::int AS "pending!"
           FROM people_leave_balance b
           JOIN person me ON me.id = $1 AND me.company_id = b.company_id
           JOIN people_leave_type t ON t.id = b.leave_type_id
           LEFT JOIN people_leave_request r ON r.person_id = b.person_id
             AND r.leave_type_id = b.leave_type_id AND extract(year FROM r.starts_on) = b.year
           WHERE b.person_id = $2 AND b.year = $3
           GROUP BY b.id, t.name ORDER BY lower(t.name), b.id"#,
        access.actor,
        person,
        year
    )
    .fetch_all(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(BalanceView {
        year,
        rows: rows
            .into_iter()
            .map(|r| BalanceRow {
                leave_type: r.name,
                allowance: r.allowance_days,
                taken: r.taken,
                pending: r.pending,
            })
            .collect(),
    })
}

#[derive(Serialize, Debug, Clone, PartialEq, Eq)]
pub struct LeaveRow {
    pub id: Uuid,
    pub person: Uuid,
    pub person_name: String,
    pub leave_type: String,
    pub starts_on: String,
    pub ends_on: String,
    pub days: i32,
    /// `pending`, `approved` or `declined`.
    pub status: String,
}

/// One page (from 0) of the caller's own leave requests, latest first. Needs `people.leave`.
pub async fn my_requests(ctx: &Ctx<'_>, page: i64) -> Result<Paged<LeaveRow>, ActionError> {
    let skip = offset(page)?;
    let mut tx = ctx.pool.begin().await?;
    let access = authorize_read(ctx, "people", "people.leave", &mut tx).await?;
    let rows = sqlx::query!(
        r#"SELECT r.id, r.person_id, p.name AS person_name, t.name AS leave_type,
                  r.starts_on::text AS "starts_on!", r.ends_on::text AS "ends_on!", r.days, r.status
           FROM people_leave_request r
           JOIN person me ON me.id = $1 AND me.company_id = r.company_id
           JOIN person p ON p.id = r.person_id
           JOIN people_leave_type t ON t.id = r.leave_type_id
           WHERE r.person_id = $1
           ORDER BY r.starts_on DESC, r.id LIMIT $2 OFFSET $3"#,
        access.actor,
        PAGE + 1,
        skip
    )
    .fetch_all(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(paged(rows_to_leave(rows.into_iter().map(|r| {
        (
            r.id,
            r.person_id,
            r.person_name,
            r.leave_type,
            r.starts_on,
            r.ends_on,
            r.days,
            r.status,
        )
    }))))
}

type RawLeave = (Uuid, Uuid, String, String, String, String, i32, String);

fn rows_to_leave(rows: impl Iterator<Item = RawLeave>) -> Vec<LeaveRow> {
    rows.map(
        |(id, person, person_name, leave_type, starts_on, ends_on, days, status)| LeaveRow {
            id,
            person,
            person_name,
            leave_type,
            starts_on,
            ends_on,
            days,
            status,
        },
    )
    .collect()
}

/// One page (from 0) of pending requests that the caller may decide: people inside their
/// `people.approve` scope, never the caller's own. Earliest start first.
pub async fn pending_decisions(ctx: &Ctx<'_>, page: i64) -> Result<Paged<LeaveRow>, ActionError> {
    let skip = offset(page)?;
    let mut tx = ctx.pool.begin().await?;
    let access = authorize_read(ctx, "people", "people.approve", &mut tx).await?;
    let scope = scope_name(access.scope);
    let rows = sqlx::query!(
        r#"SELECT r.id, r.person_id, p.name AS person_name, t.name AS leave_type,
                  r.starts_on::text AS "starts_on!", r.ends_on::text AS "ends_on!", r.days, r.status
           FROM people_leave_request r
           JOIN person me ON me.id = $1 AND me.company_id = r.company_id
           JOIN person p ON p.id = r.person_id
           JOIN people_leave_type t ON t.id = r.leave_type_id
           WHERE r.status = 'pending' AND r.person_id <> $1
             AND ($2 = 'all'
               OR ($2 = 'team' AND EXISTS (
                    SELECT 1 FROM active_team_member a JOIN active_team_member b USING (team_id)
                    WHERE a.person_id = $1 AND b.person_id = r.person_id)))
           ORDER BY r.starts_on, r.id LIMIT $3 OFFSET $4"#,
        access.actor,
        scope,
        PAGE + 1,
        skip
    )
    .fetch_all(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(paged(rows_to_leave(rows.into_iter().map(|r| {
        (
            r.id,
            r.person_id,
            r.person_name,
            r.leave_type,
            r.starts_on,
            r.ends_on,
            r.days,
            r.status,
        )
    }))))
}

/// One public holiday, for the page that removes it. Needs `people.configure`.
pub async fn holiday(ctx: &Ctx<'_>, id: Uuid) -> Result<HolidayRow, ActionError> {
    let mut tx = ctx.pool.begin().await?;
    let access = authorize_read(ctx, "people", "people.configure", &mut tx).await?;
    let row = sqlx::query!(
        r#"SELECT h.id, h.country::text AS "country!", h.on_date::text AS "on_date!", h.name
           FROM people_holiday h
           JOIN person me ON me.id = $1 AND me.company_id = h.company_id
           WHERE h.id = $2"#,
        access.actor,
        id
    )
    .fetch_optional(&mut *tx)
    .await?
    .ok_or(ActionError::NotFound)?;
    tx.commit().await?;
    Ok(HolidayRow {
        id: row.id,
        country: row.country,
        on_date: row.on_date,
        name: row.name,
    })
}

/// Why a leave request would be turned down, as a label key for the refusal page, or `None`
/// when no plain reason fits. Only the caller's own balance and requests are read, and nothing
/// is changed. Needs `people.leave`.
pub async fn leave_refusal(
    ctx: &Ctx<'_>,
    leave_type: Uuid,
    starts_on: &str,
    ends_on: &str,
) -> Result<Option<&'static str>, ActionError> {
    let year: i32 = starts_on
        .get(..4)
        .and_then(|y| y.parse().ok())
        .ok_or(ActionError::Invalid)?;
    let mut tx = ctx.pool.begin().await?;
    let access = authorize_read(ctx, "people", "people.leave", &mut tx).await?;
    let has_balance = sqlx::query_scalar!(
        r#"SELECT EXISTS(SELECT 1 FROM people_leave_balance
           WHERE person_id=$1 AND leave_type_id=$2 AND year=$3) AS "e!""#,
        access.actor,
        leave_type,
        year
    )
    .fetch_one(&mut *tx)
    .await?;
    let overlap = sqlx::query_scalar!(
        r#"SELECT EXISTS(SELECT 1 FROM people_leave_request
           WHERE person_id=$1 AND status IN ('pending','approved')
             AND starts_on <= $3::text::date AND ends_on >= $2::text::date) AS "e!""#,
        access.actor,
        starts_on,
        ends_on
    )
    .fetch_one(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(Some(if !has_balance {
        "people-refuse-no-balance"
    } else if overlap {
        "people-refuse-overlap"
    } else {
        "people-refuse-over-allowance"
    }))
}
