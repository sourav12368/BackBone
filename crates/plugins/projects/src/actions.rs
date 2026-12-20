//! Project actions. Every write goes through `backbone_core::actions::run`.
use backbone_core::actions::{
    Access, Action, ActionError, AuthorityKind, Event, Scope, Tx, Validate,
};
use serde::Deserialize;
use uuid::Uuid;

const NAME_MAX: usize = 80;
const MEMBERS_MAX: usize = 200;

#[derive(Deserialize, Debug, Clone)]
#[serde(deny_unknown_fields)]
pub struct ProjectInput {
    /// `None` creates a project owned by the caller; `Some` edits that project.
    pub id: Option<Uuid>,
    pub name: String,
    /// `YYYY-MM-DD`
    pub starts_on: Option<String>,
    /// `YYYY-MM-DD`, not before `starts_on`
    pub ends_on: Option<String>,
    /// Everyone who works on the project besides its owner. Replaces the current list.
    pub members: Vec<Uuid>,
}

/// Parses `YYYY-MM-DD` to a sortable `(year, month, day)`, rejecting dates that do not exist.
fn date(text: &str) -> Result<(u16, u8, u8), ActionError> {
    let b = text.as_bytes();
    if b.len() != 10 || b[4] != b'-' || b[7] != b'-' {
        return Err(ActionError::Invalid);
    }
    let number = |range: std::ops::Range<usize>| -> Result<u16, ActionError> {
        let part = &text[range];
        if !part.bytes().all(|c| c.is_ascii_digit()) {
            return Err(ActionError::Invalid);
        }
        part.parse().map_err(|_| ActionError::Invalid)
    };
    let (year, month, day) = (number(0..4)?, number(5..7)?, number(8..10)?);
    let leap = year % 4 == 0 && (year % 100 != 0 || year % 400 == 0);
    let longest = match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 if leap => 29,
        2 => 28,
        _ => return Err(ActionError::Invalid),
    };
    if year == 0 || day == 0 || day > longest {
        return Err(ActionError::Invalid);
    }
    Ok((year, month as u8, day as u8))
}

impl Validate for ProjectInput {
    fn validate(&self) -> Result<(), ActionError> {
        let name = self.name.trim();
        if name.is_empty() || name.chars().count() > NAME_MAX || name.chars().any(char::is_control)
        {
            return Err(ActionError::Invalid);
        }
        let start = self.starts_on.as_deref().map(date).transpose()?;
        let end = self.ends_on.as_deref().map(date).transpose()?;
        if matches!((start, end), (Some(s), Some(e)) if e < s) {
            return Err(ActionError::Invalid);
        }
        if self.members.len() > MEMBERS_MAX || self.members.iter().any(Uuid::is_nil) {
            return Err(ActionError::Invalid);
        }
        Ok(())
    }
}

/// The caller's company. Scope `all` means everyone in this company, never another one.
pub(crate) async fn actor_company(actor: Uuid, tx: &mut Tx<'_>) -> Result<Uuid, ActionError> {
    sqlx::query_scalar!(
        "SELECT company_id FROM person WHERE id=$1 AND status='active' AND anonymized_at IS NULL",
        actor
    )
    .fetch_optional(&mut **tx)
    .await?
    .ok_or(ActionError::Denied)
}

pub struct Save;

impl Action for Save {
    const NAME: &'static str = "projects.project_save";
    const CAPABILITY: &'static str = "projects.edit";
    const AUTHORITY: AuthorityKind = AuthorityKind::Session;
    const CHANGES_ACCESS: bool = false;
    type Input = ProjectInput;
    type Output = Uuid;

    async fn authorize(
        access: &Access,
        input: &ProjectInput,
        tx: &mut Tx<'_>,
    ) -> Result<Scope, ActionError> {
        let company = actor_company(access.actor, tx).await?;
        if let Some(id) = input.id {
            let owner = sqlx::query_scalar!(
                "SELECT owner_id FROM projects_project WHERE id=$1 AND company_id=$2 FOR UPDATE",
                id,
                company
            )
            .fetch_optional(&mut **tx)
            .await?
            .ok_or(ActionError::NotFound)?;
            if !access.covers(owner, tx).await? {
                return Err(ActionError::Denied);
            }
        }
        for member in &input.members {
            let active = sqlx::query_scalar!(
                r#"SELECT EXISTS(SELECT 1 FROM person
                   WHERE id=$1 AND company_id=$2 AND status='active' AND anonymized_at IS NULL) AS "e!""#,
                member,
                company
            )
            .fetch_one(&mut **tx)
            .await?;
            if !active {
                return Err(ActionError::NotFound);
            }
            if !access.covers(*member, tx).await? {
                return Err(ActionError::Denied);
            }
        }
        Ok(access.scope)
    }

    async fn execute(
        access: &Access,
        input: ProjectInput,
        tx: &mut Tx<'_>,
    ) -> Result<(Uuid, Vec<Event>), ActionError> {
        let company = actor_company(access.actor, tx).await?;
        let name = input.name.trim();
        let id = input.id.unwrap_or_else(Uuid::now_v7);
        let clash = sqlx::query_scalar!(
            r#"SELECT EXISTS(SELECT 1 FROM projects_project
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
        let owner = if input.id.is_some() {
            sqlx::query_scalar!(
                "UPDATE projects_project SET name=$1, starts_on=$2::text::date, ends_on=$3::text::date,
                 updated_at=now() WHERE id=$4 RETURNING owner_id",
                name,
                input.starts_on,
                input.ends_on,
                id
            )
            .fetch_one(&mut **tx)
            .await?
        } else {
            sqlx::query!(
                "INSERT INTO projects_project (id, created_by, company_id, owner_id, name, starts_on, ends_on)
                 VALUES ($1,$2,$3,$2,$4,$5::text::date,$6::text::date)",
                id,
                access.actor,
                company,
                name,
                input.starts_on,
                input.ends_on
            )
            .execute(&mut **tx)
            .await?;
            access.actor
        };
        // The owner is always a member; the list replaces everyone else.
        let mut wanted = input.members;
        wanted.push(owner);
        sqlx::query!(
            "DELETE FROM projects_member WHERE project_id=$1 AND person_id <> ALL($2)",
            id,
            &wanted
        )
        .execute(&mut **tx)
        .await?;
        for person in wanted {
            sqlx::query!(
                "INSERT INTO projects_member (id, created_by, project_id, person_id)
                 VALUES ($1,$2,$3,$4) ON CONFLICT DO NOTHING",
                Uuid::now_v7(),
                access.actor,
                id,
                person
            )
            .execute(&mut **tx)
            .await?;
        }
        let kind = if input.id.is_some() {
            "project.updated"
        } else {
            "project.created"
        };
        Ok((id, vec![Event { kind, subject: id }]))
    }
}

#[cfg(test)]
mod tests;
