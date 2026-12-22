//! Staff profiles and their sealed identity fields. Identity numbers are personal data: they
//! are sealed with core's field encryption, never written to events or the audit trail, and
//! only `identity_reveal` returns one in the clear.
use super::*;
use backbone_core::fields;
use serde::Serialize;

const TABLE: &str = "people_employee";
const IDENTITY_MAX: usize = 40;

#[derive(Deserialize, Debug, Clone)]
#[serde(deny_unknown_fields)]
pub struct EmployeeInput {
    /// The person this profile is for. A profile is created the first time, updated after.
    pub person: Uuid,
    pub job_title: String,
    pub manager: Option<Uuid>,
    /// Two capital letters, e.g. `GB`. Empty means the company's own country.
    pub country: Option<String>,
    /// `YYYY-MM-DD`
    pub start_date: String,
}

impl Validate for EmployeeInput {
    fn validate(&self) -> Result<(), ActionError> {
        let country_ok = self
            .country
            .as_deref()
            .is_none_or(|c| c.len() == 2 && c.bytes().all(|b| b.is_ascii_uppercase()));
        if self.person.is_nil()
            || self.manager.is_some_and(|m| m.is_nil() || m == self.person)
            || !line_ok(&self.job_title, 80)
            || !country_ok
            || !date_ok(&self.start_date)
        {
            return Err(ActionError::Invalid);
        }
        Ok(())
    }
}

pub struct Save;

impl Action for Save {
    const NAME: &'static str = "people.employee_save";
    const CAPABILITY: &'static str = "people.edit";
    const AUTHORITY: AuthorityKind = AuthorityKind::Session;
    const CHANGES_ACCESS: bool = false;
    type Input = EmployeeInput;
    type Output = Uuid;

    async fn authorize(
        access: &Access,
        input: &EmployeeInput,
        tx: &mut Tx<'_>,
    ) -> Result<Scope, ActionError> {
        let company = actor_company(access.actor, tx).await?;
        require_person(input.person, company, tx).await?;
        if let Some(manager) = input.manager {
            require_person(manager, company, tx).await?;
        }
        if !access.covers(input.person, tx).await? {
            return Err(ActionError::Denied);
        }
        Ok(access.scope)
    }

    async fn execute(
        access: &Access,
        input: EmployeeInput,
        tx: &mut Tx<'_>,
    ) -> Result<(Uuid, Vec<Event>), ActionError> {
        let company = actor_company(access.actor, tx).await?;
        // Serialise two first saves for one person; the unique key is the second line of defence.
        sqlx::query!(
            "SELECT 1 AS locked FROM person WHERE id=$1 FOR UPDATE",
            input.person
        )
        .fetch_one(&mut **tx)
        .await?;
        let title = input.job_title.trim();
        let existing = sqlx::query_scalar!(
            "SELECT id FROM people_employee WHERE person_id=$1 AND company_id=$2",
            input.person,
            company
        )
        .fetch_optional(&mut **tx)
        .await?;
        let (id, kind) = match existing {
            Some(id) => {
                sqlx::query!(
                    "UPDATE people_employee SET job_title=$2, manager_id=$3, country=$4,
                     start_date=$5::text::date, updated_at=now() WHERE id=$1",
                    id,
                    title,
                    input.manager,
                    input.country,
                    input.start_date
                )
                .execute(&mut **tx)
                .await?;
                (id, "employee.updated")
            }
            None => {
                let id = Uuid::now_v7();
                sqlx::query!(
                    "INSERT INTO people_employee
                       (id, created_by, company_id, person_id, job_title, manager_id, country, start_date)
                     VALUES ($1,$2,$3,$4,$5,$6,$7,$8::text::date)",
                    id,
                    access.actor,
                    company,
                    input.person,
                    title,
                    input.manager,
                    input.country,
                    input.start_date
                )
                .execute(&mut **tx)
                .await?;
                (id, "employee.joined")
            }
        };
        Ok((id, vec![Event { kind, subject: id }]))
    }
}

#[derive(Deserialize, Debug, Clone)]
#[serde(deny_unknown_fields)]
pub struct EndInput {
    pub person: Uuid,
    /// `YYYY-MM-DD`, the last day of employment
    pub end_date: String,
}

impl Validate for EndInput {
    fn validate(&self) -> Result<(), ActionError> {
        if self.person.is_nil() || !date_ok(&self.end_date) {
            return Err(ActionError::Invalid);
        }
        Ok(())
    }
}

/// Records the last day of employment. The profile stays for history.
pub struct End;

impl Action for End {
    const NAME: &'static str = "people.employee_end";
    const CAPABILITY: &'static str = "people.edit";
    const AUTHORITY: AuthorityKind = AuthorityKind::Session;
    const CHANGES_ACCESS: bool = false;
    type Input = EndInput;
    type Output = Uuid;

    async fn authorize(
        access: &Access,
        input: &EndInput,
        tx: &mut Tx<'_>,
    ) -> Result<Scope, ActionError> {
        let company = actor_company(access.actor, tx).await?;
        let row = sqlx::query!(
            r#"SELECT end_date IS NOT NULL AS "ended!",
                      $3::text::date >= start_date AS "after_start!"
               FROM people_employee WHERE person_id=$1 AND company_id=$2 FOR UPDATE"#,
            input.person,
            company,
            input.end_date
        )
        .fetch_optional(&mut **tx)
        .await?
        .ok_or(ActionError::NotFound)?;
        if !access.covers(input.person, tx).await? {
            return Err(ActionError::Denied);
        }
        if !row.after_start {
            return Err(ActionError::Invalid);
        }
        if row.ended {
            return Err(ActionError::Conflict);
        }
        Ok(access.scope)
    }

    async fn execute(
        access: &Access,
        input: EndInput,
        tx: &mut Tx<'_>,
    ) -> Result<(Uuid, Vec<Event>), ActionError> {
        let company = actor_company(access.actor, tx).await?;
        let id = sqlx::query_scalar!(
            "UPDATE people_employee SET end_date=$3::text::date, updated_at=now()
             WHERE person_id=$1 AND company_id=$2 RETURNING id",
            input.person,
            company,
            input.end_date
        )
        .fetch_one(&mut **tx)
        .await?;
        Ok((
            id,
            vec![Event {
                kind: "employee.left",
                subject: id,
            }],
        ))
    }
}

#[derive(Deserialize, Clone)]
#[serde(deny_unknown_fields)]
pub struct IdentityInput {
    pub person: Uuid,
    /// `None` leaves the stored value as it is.
    pub id_number: Option<String>,
    pub national_insurance: Option<String>,
}

// Never print the values: a debug line must not become a leak.
impl std::fmt::Debug for IdentityInput {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("IdentityInput")
            .field("person", &self.person)
            .finish_non_exhaustive()
    }
}

impl Validate for IdentityInput {
    fn validate(&self) -> Result<(), ActionError> {
        let fields = [&self.id_number, &self.national_insurance];
        if self.person.is_nil()
            || fields.iter().all(|f| f.is_none())
            || fields
                .iter()
                .any(|f| f.as_deref().is_some_and(|v| !line_ok(v, IDENTITY_MAX)))
        {
            return Err(ActionError::Invalid);
        }
        Ok(())
    }
}

/// Seals identity numbers onto a profile. Needs `people.identity`, which is separate from
/// editing a profile so a manager can run the team without seeing anyone's numbers.
pub struct IdentitySet;

impl Action for IdentitySet {
    const NAME: &'static str = "people.identity_set";
    const CAPABILITY: &'static str = "people.identity";
    const AUTHORITY: AuthorityKind = AuthorityKind::Session;
    const CHANGES_ACCESS: bool = false;
    type Input = IdentityInput;
    type Output = Uuid;

    async fn authorize(
        access: &Access,
        input: &IdentityInput,
        tx: &mut Tx<'_>,
    ) -> Result<Scope, ActionError> {
        let company = actor_company(access.actor, tx).await?;
        employee_of(input.person, company, tx).await?;
        if !access.covers(input.person, tx).await? {
            return Err(ActionError::Denied);
        }
        Ok(access.scope)
    }

    async fn execute(
        access: &Access,
        input: IdentityInput,
        tx: &mut Tx<'_>,
    ) -> Result<(Uuid, Vec<Event>), ActionError> {
        let company = actor_company(access.actor, tx).await?;
        let id = employee_of(input.person, company, tx).await?;
        let seal = |column: &str, value: &Option<String>| {
            value
                .as_deref()
                .map(|v| fields::seal_text(TABLE, column, id, v.trim()))
                .transpose()
        };
        let id_number = seal("id_number_enc", &input.id_number)?;
        let national_insurance = seal("national_insurance_enc", &input.national_insurance)?;
        sqlx::query!(
            "UPDATE people_employee SET id_number_enc=COALESCE($2, id_number_enc),
             national_insurance_enc=COALESCE($3, national_insurance_enc), updated_at=now()
             WHERE id=$1",
            id,
            id_number,
            national_insurance
        )
        .execute(&mut **tx)
        .await?;
        Ok((
            id,
            vec![Event {
                kind: "identity.changed",
                subject: id,
            }],
        ))
    }
}

#[derive(Deserialize, Debug, Clone, Copy, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Field {
    IdNumber,
    NationalInsurance,
}

#[derive(Deserialize, Debug, Clone)]
#[serde(deny_unknown_fields)]
pub struct RevealInput {
    pub person: Uuid,
    pub field: Field,
}

impl Validate for RevealInput {
    fn validate(&self) -> Result<(), ActionError> {
        if self.person.is_nil() {
            return Err(ActionError::Invalid);
        }
        Ok(())
    }
}

#[derive(Serialize)]
pub struct Revealed {
    pub value: String,
}

impl std::fmt::Debug for Revealed {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Revealed(..)")
    }
}

/// Shows one identity number in the clear to a person holding `people.identity` for that
/// profile. It is an action, not a read, so every reveal is audited.
pub struct IdentityReveal;

impl Action for IdentityReveal {
    const NAME: &'static str = "people.identity_reveal";
    const CAPABILITY: &'static str = "people.identity";
    const AUTHORITY: AuthorityKind = AuthorityKind::Session;
    const CHANGES_ACCESS: bool = false;
    type Input = RevealInput;
    type Output = Revealed;

    async fn authorize(
        access: &Access,
        input: &RevealInput,
        tx: &mut Tx<'_>,
    ) -> Result<Scope, ActionError> {
        let company = actor_company(access.actor, tx).await?;
        employee_of(input.person, company, tx).await?;
        if !access.covers(input.person, tx).await? {
            return Err(ActionError::Denied);
        }
        Ok(access.scope)
    }

    async fn execute(
        access: &Access,
        input: RevealInput,
        tx: &mut Tx<'_>,
    ) -> Result<(Revealed, Vec<Event>), ActionError> {
        let company = actor_company(access.actor, tx).await?;
        let id = employee_of(input.person, company, tx).await?;
        let (column, sealed) = match input.field {
            Field::IdNumber => (
                "id_number_enc",
                sqlx::query_scalar!("SELECT id_number_enc FROM people_employee WHERE id=$1", id)
                    .fetch_one(&mut **tx)
                    .await?,
            ),
            Field::NationalInsurance => (
                "national_insurance_enc",
                sqlx::query_scalar!(
                    "SELECT national_insurance_enc FROM people_employee WHERE id=$1",
                    id
                )
                .fetch_one(&mut **tx)
                .await?,
            ),
        };
        let sealed = sealed.ok_or(ActionError::NotFound)?;
        let value = fields::open_text(TABLE, column, id, &sealed)?;
        Ok((
            Revealed {
                value: value.to_string(),
            },
            vec![Event {
                kind: "identity.revealed",
                subject: id,
            }],
        ))
    }
}

#[cfg(test)]
mod tests;
