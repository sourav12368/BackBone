//! Attendance reads. A person reads their own with `people.attend`; anyone else's needs
//! `people.view` over that person.
use super::*;
use backbone_core::actions::current_person;

#[derive(Serialize, Debug, Clone, PartialEq, Eq)]
pub struct AttendanceRow {
    pub id: Uuid,
    /// `YYYY-MM-DD`, the company's local day of the check-in.
    pub work_date: String,
    /// `HH:MM` in the company's timezone.
    pub checked_in: String,
    /// `None` while the person is still checked in.
    pub checked_out: Option<String>,
}

/// One page (from 0) of a person's attendance, newest first. Another company's person, and a
/// person outside the caller's scope, are `NotFound`.
pub async fn recent_attendance(
    ctx: &Ctx<'_>,
    person: Uuid,
    page: i64,
) -> Result<Paged<AttendanceRow>, ActionError> {
    let skip = offset(page)?;
    let me = current_person(ctx).await?;
    let mut tx = ctx.pool.begin().await?;
    let capability = if person == me {
        "people.attend"
    } else {
        "people.view"
    };
    let access = authorize_read(ctx, "people", capability, &mut tx).await?;
    require_same_company(access.actor, person, &mut tx).await?;
    if !access.covers(person, &mut tx).await? {
        return Err(ActionError::NotFound);
    }
    let rows = sqlx::query!(
        r#"SELECT a.id, a.work_date::text AS "work_date!",
                  to_char(a.checked_in_at AT TIME ZONE c.timezone, 'HH24:MI') AS "checked_in!",
                  to_char(a.checked_out_at AT TIME ZONE c.timezone, 'HH24:MI') AS checked_out
           FROM people_attendance a
           JOIN person me ON me.id = $1 AND me.company_id = a.company_id
           JOIN company c ON c.id = a.company_id
           WHERE a.person_id = $2
           ORDER BY a.checked_in_at DESC, a.id
           LIMIT $3 OFFSET $4"#,
        access.actor,
        person,
        PAGE + 1,
        skip
    )
    .fetch_all(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(paged(
        rows.into_iter()
            .map(|r| AttendanceRow {
                id: r.id,
                work_date: r.work_date,
                checked_in: r.checked_in,
                checked_out: r.checked_out,
            })
            .collect(),
    ))
}

/// Whether the caller is checked in right now, so the page offers the right button.
pub async fn is_checked_in(ctx: &Ctx<'_>) -> Result<bool, ActionError> {
    let mut tx = ctx.pool.begin().await?;
    let access = authorize_read(ctx, "people", "people.attend", &mut tx).await?;
    let open = sqlx::query_scalar!(
        r#"SELECT EXISTS(SELECT 1 FROM people_attendance
           WHERE person_id = $1 AND checked_out_at IS NULL) AS "open!""#,
        access.actor
    )
    .fetch_one(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(open)
}
