//! Salary and bank details. All three are sealed with core's field encryption, bound to table,
//! column and row. They never appear in events, audit entries or `Debug` output, and only
//! `salary_reveal` returns one in the clear (an action, so every reveal is audited).
use super::*;
use backbone_core::fields;
use serde::Serialize;

pub(crate) const TABLE: &str = "payroll_salary";
const BANK_MAX: usize = 40;
const SALARY_MAX: i64 = 1_000_000_000_000;

#[derive(Deserialize, Clone)]
#[serde(deny_unknown_fields)]
pub struct SalaryInput {
    pub person: Uuid,
    /// Monthly salary in whole minor units (pence, cents).
    pub salary: i64,
    /// `None` leaves the stored value as it is.
    pub bank_account: Option<String>,
    pub bank_sort_code: Option<String>,
}

// Never print the values: a debug line must not become a leak.
impl std::fmt::Debug for SalaryInput {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SalaryInput")
            .field("person", &self.person)
            .finish_non_exhaustive()
    }
}

impl Validate for SalaryInput {
    fn validate(&self) -> Result<(), ActionError> {
        let bank = [&self.bank_account, &self.bank_sort_code];
        if self.person.is_nil()
            || !(1..=SALARY_MAX).contains(&self.salary)
            || bank
                .iter()
                .any(|b| b.as_deref().is_some_and(|v| !line_ok(v, BANK_MAX)))
        {
            return Err(ActionError::Invalid);
        }
        Ok(())
    }
}

pub struct Set;

impl Action for Set {
    const NAME: &'static str = "payroll.salary_set";
    const CAPABILITY: &'static str = "payroll.setup";
    const AUTHORITY: AuthorityKind = AuthorityKind::Session;
    const CHANGES_ACCESS: bool = false;
    type Input = SalaryInput;
    type Output = Uuid;

    async fn authorize(
        access: &Access,
        input: &SalaryInput,
        tx: &mut Tx<'_>,
    ) -> Result<Scope, ActionError> {
        let company = actor_company(access.actor, tx).await?;
        require_person(input.person, company, tx).await?;
        Ok(Scope::All)
    }

    async fn execute(
        access: &Access,
        input: SalaryInput,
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
        let existing = sqlx::query_scalar!(
            "SELECT id FROM payroll_salary WHERE person_id=$1 AND company_id=$2",
            input.person,
            company
        )
        .fetch_optional(&mut **tx)
        .await?;
        let id = existing.unwrap_or_else(Uuid::now_v7);
        let seal = |column: &str, value: Option<&str>| {
            value
                .map(|v| fields::seal_text(TABLE, column, id, v.trim()))
                .transpose()
        };
        let salary = fields::seal_text(TABLE, "salary_enc", id, &input.salary.to_string())?;
        let account = seal("bank_account_enc", input.bank_account.as_deref())?;
        let sort_code = seal("bank_sort_code_enc", input.bank_sort_code.as_deref())?;
        if existing.is_some() {
            sqlx::query!(
                "UPDATE payroll_salary SET salary_enc=$2,
                 bank_account_enc=COALESCE($3, bank_account_enc),
                 bank_sort_code_enc=COALESCE($4, bank_sort_code_enc), updated_at=now()
                 WHERE id=$1",
                id,
                salary,
                account,
                sort_code
            )
            .execute(&mut **tx)
            .await?;
        } else {
            sqlx::query!(
                "INSERT INTO payroll_salary (id, created_by, company_id, person_id, salary_enc, bank_account_enc, bank_sort_code_enc)
                 VALUES ($1,$2,$3,$4,$5,$6,$7)",
                id,
                access.actor,
                company,
                input.person,
                salary,
                account,
                sort_code
            )
            .execute(&mut **tx)
            .await?;
        }
        Ok((
            id,
            vec![Event {
                kind: "salary.changed",
                subject: id,
            }],
        ))
    }
}

#[derive(Deserialize, Debug, Clone, Copy, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Field {
    Salary,
    BankAccount,
    BankSortCode,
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

/// Shows one pay detail in the clear to a holder of `payroll.setup`. It is an action, not a
/// read, so every reveal is audited.
pub struct Reveal;

impl Action for Reveal {
    const NAME: &'static str = "payroll.salary_reveal";
    const CAPABILITY: &'static str = "payroll.setup";
    const AUTHORITY: AuthorityKind = AuthorityKind::Session;
    const CHANGES_ACCESS: bool = false;
    type Input = RevealInput;
    type Output = Revealed;

    async fn authorize(
        access: &Access,
        _input: &RevealInput,
        tx: &mut Tx<'_>,
    ) -> Result<Scope, ActionError> {
        actor_company(access.actor, tx).await?;
        Ok(Scope::All)
    }

    async fn execute(
        access: &Access,
        input: RevealInput,
        tx: &mut Tx<'_>,
    ) -> Result<(Revealed, Vec<Event>), ActionError> {
        let company = actor_company(access.actor, tx).await?;
        let row = sqlx::query!(
            "SELECT id, salary_enc, bank_account_enc, bank_sort_code_enc FROM payroll_salary
             WHERE person_id=$1 AND company_id=$2",
            input.person,
            company
        )
        .fetch_optional(&mut **tx)
        .await?
        .ok_or(ActionError::NotFound)?;
        let (column, sealed) = match input.field {
            Field::Salary => ("salary_enc", Some(row.salary_enc)),
            Field::BankAccount => ("bank_account_enc", row.bank_account_enc),
            Field::BankSortCode => ("bank_sort_code_enc", row.bank_sort_code_enc),
        };
        let sealed = sealed.ok_or(ActionError::NotFound)?;
        let value = fields::open_text(TABLE, column, row.id, &sealed)?;
        Ok((
            Revealed {
                value: value.to_string(),
            },
            vec![Event {
                kind: "salary.revealed",
                subject: row.id,
            }],
        ))
    }
}
