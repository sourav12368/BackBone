//! Reads. Every query resolves the caller's scope first and filters in SQL.
use backbone_core::actions::{Access, ActionError, Ctx, Scope, Tx, authorize_read};
use backbone_core::fields;
use serde::Serialize;
use uuid::Uuid;

const LIMIT: i64 = 500;

pub(crate) fn scope_name(scope: Scope) -> &'static str {
    match scope {
        Scope::Own => "own",
        Scope::Team => "team",
        Scope::All => "all",
    }
}

#[derive(Serialize, Debug, Clone, PartialEq, Eq)]
pub struct EmployeeRow {
    pub id: Uuid,
    pub person: Uuid,
    pub name: String,
    pub job_title: String,
    pub manager: Option<Uuid>,
    /// Two capital letters; the company's own country when the profile has none.
    pub country: String,
    /// `YYYY-MM-DD`
    pub start_date: String,
    pub end_date: Option<String>,
    /// Masked, and present only for a caller who holds `people.identity` for this profile.
    pub id_number: Option<String>,
    pub national_insurance: Option<String>,
}

/// Keep the last two characters, hide the rest. Short values are hidden entirely.
pub fn mask(value: &str) -> String {
    let count = value.chars().count();
    if count <= 4 {
        return "*".repeat(count);
    }
    let tail: String = value.chars().skip(count - 2).collect();
    format!("{}{tail}", "*".repeat(count - 2))
}

/// Staff the caller may see, by name. `own` sees only their own profile, `team` adds people
/// who share a team with them, `all` sees the company.
pub async fn list_employees(ctx: &Ctx<'_>) -> Result<Vec<EmployeeRow>, ActionError> {
    let mut tx = ctx.pool.begin().await?;
    let access = authorize_read(ctx, "people", "people.view", &mut tx).await?;
    let rows = fetch(&access, &mut tx, None).await?;
    tx.commit().await?;
    Ok(rows)
}

/// One profile, or `NotFound` when it does not exist, is in another company or is outside
/// the caller's scope. Identity numbers are masked and only shown to `people.identity`.
pub async fn get_employee(ctx: &Ctx<'_>, person: Uuid) -> Result<EmployeeRow, ActionError> {
    let mut tx = ctx.pool.begin().await?;
    let access = authorize_read(ctx, "people", "people.view", &mut tx).await?;
    let mut rows = fetch(&access, &mut tx, Some(person)).await?;
    let mut row = rows.pop().ok_or(ActionError::NotFound)?;
    let may_see_identity = match access.narrowed_to("people.identity", &mut tx).await {
        Ok(identity) => identity.covers(person, &mut tx).await?,
        Err(_) => false,
    };
    if may_see_identity {
        let sealed = sqlx::query!(
            "SELECT id_number_enc, national_insurance_enc FROM people_employee WHERE id=$1",
            row.id
        )
        .fetch_one(&mut *tx)
        .await?;
        let show = |column: &str, sealed: Option<Vec<u8>>| {
            sealed
                .map(|s| fields::open_text("people_employee", column, row.id, &s))
                .transpose()
                .map(|v| v.map(|v| mask(&v)))
        };
        row.id_number = show("id_number_enc", sealed.id_number_enc)?;
        row.national_insurance = show("national_insurance_enc", sealed.national_insurance_enc)?;
    }
    tx.commit().await?;
    Ok(row)
}

async fn fetch(
    access: &Access,
    tx: &mut Tx<'_>,
    person: Option<Uuid>,
) -> Result<Vec<EmployeeRow>, ActionError> {
    let scope = scope_name(access.scope);
    let rows = sqlx::query!(
        r#"SELECT e.id, e.person_id, p.name, e.job_title, e.manager_id,
                  COALESCE(e.country, c.country)::text AS "country!",
                  e.start_date::text AS "start_date!", e.end_date::text AS end_date
           FROM people_employee e
           JOIN person me ON me.id = $1
           JOIN company c ON c.id = me.company_id AND c.id = e.company_id
           JOIN person p ON p.id = e.person_id
           WHERE ($3::uuid IS NULL OR e.person_id = $3)
             AND ($2 = 'all' OR e.person_id = $1
               OR ($2 = 'team' AND EXISTS (
                    SELECT 1 FROM active_team_member a JOIN active_team_member b USING (team_id)
                    WHERE a.person_id = $1 AND b.person_id = e.person_id)))
           ORDER BY p.name, e.id
           LIMIT $4"#,
        access.actor,
        scope,
        person,
        LIMIT
    )
    .fetch_all(&mut **tx)
    .await?;
    Ok(rows
        .into_iter()
        .map(|r| EmployeeRow {
            id: r.id,
            person: r.person_id,
            name: r.name,
            job_title: r.job_title,
            manager: r.manager_id,
            country: r.country,
            start_date: r.start_date,
            end_date: r.end_date,
            id_number: None,
            national_insurance: None,
        })
        .collect())
}

#[cfg(test)]
mod tests;
