//! Provider export. Calculates nothing and files nothing: it writes the numbers a locked run
//! already holds into the CSV the company's own payroll provider imports. No tax, pension or
//! other statutory submission happens anywhere in Backbone. Bank details are opened for the
//! file, so every export is an action with an audit entry and an export record.
use super::run::{self, RunRef, load_run};
use super::*;
use crate::calc::money;
use backbone_core::{csv, fields};
use serde::Serialize;

/// The file formats the export can write. A statutory module would add a format here.
#[derive(Deserialize, Debug, Clone, Copy, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ExportFormat {
    ProviderCsv,
}

#[derive(Deserialize, Debug, Clone, Copy)]
#[serde(deny_unknown_fields)]
pub struct ExportInput {
    pub run: Uuid,
    pub format: ExportFormat,
}

impl Validate for ExportInput {
    fn validate(&self) -> Result<(), ActionError> {
        RunRef { run: self.run }.validate()
    }
}

#[derive(Serialize)]
pub struct Exported {
    pub file_name: String,
    pub rows: i32,
    pub csv: String,
}

impl std::fmt::Debug for Exported {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Exported")
            .field("file_name", &self.file_name)
            .field("rows", &self.rows)
            .finish_non_exhaustive()
    }
}

/// The header row of the provider CSV. Documented in `docs/plugins/payroll.md`.
pub const COLUMNS: [&str; 9] = [
    "employee_reference",
    "employee_name",
    "period",
    "currency",
    "gross",
    "deductions",
    "net",
    "bank_sort_code",
    "bank_account",
];

pub struct Csv;

impl Action for Csv {
    const NAME: &'static str = "payroll.export_csv";
    const CAPABILITY: &'static str = "payroll.run";
    const AUTHORITY: AuthorityKind = AuthorityKind::Session;
    const CHANGES_ACCESS: bool = false;
    type Input = ExportInput;
    type Output = Exported;

    async fn authorize(
        access: &Access,
        input: &ExportInput,
        tx: &mut Tx<'_>,
    ) -> Result<Scope, ActionError> {
        let company = actor_company(access.actor, tx).await?;
        if load_run(input.run, company, tx).await?.status != "locked" {
            return Err(ActionError::Conflict);
        }
        Ok(Scope::All)
    }

    async fn execute(
        access: &Access,
        input: ExportInput,
        tx: &mut Tx<'_>,
    ) -> Result<(Exported, Vec<Event>), ActionError> {
        let company = actor_company(access.actor, tx).await?;
        let run = load_run(input.run, company, tx).await?;
        if run.status != "locked" {
            return Err(ActionError::Conflict);
        }
        let currency = sqlx::query_scalar!(
            r#"SELECT currency::text AS "c!" FROM company WHERE id=$1"#,
            company
        )
        .fetch_one(&mut **tx)
        .await?;
        let lines = sqlx::query!(
            r#"SELECT l.id, l.person_id, p.name, l.workings_enc,
                    s.id AS "salary_id?", s.bank_account_enc, s.bank_sort_code_enc
             FROM payroll_run_line l
             JOIN person p ON p.id=l.person_id
             LEFT JOIN payroll_salary s ON s.person_id=l.person_id AND s.company_id=l.company_id
             WHERE l.run_id=$1 AND l.revision=$2 ORDER BY p.name, l.person_id"#,
            run.id,
            run.revision
        )
        .fetch_all(&mut **tx)
        .await?;
        let mut out = csv::row(COLUMNS);
        for line in &lines {
            let workings = run::open_workings(line.id, &line.workings_enc)?;
            let open = |column: &str, sealed: &Option<Vec<u8>>| -> Result<String, ActionError> {
                match (line.salary_id, sealed) {
                    (Some(id), Some(sealed)) => {
                        Ok(fields::open_text(salary::TABLE, column, id, sealed)?.to_string())
                    }
                    _ => Ok(String::new()),
                }
            };
            out.push_str(&csv::row([
                line.person_id.to_string(),
                line.name.clone(),
                run.period.clone(),
                currency.clone(),
                money(workings.gross),
                money(workings.deductions),
                money(workings.net),
                open("bank_sort_code_enc", &line.bank_sort_code_enc)?,
                open("bank_account_enc", &line.bank_account_enc)?,
            ]));
        }
        let rows = i32::try_from(lines.len()).map_err(|_| ActionError::TooLarge)?;
        let export = sqlx::query_scalar!(
            "INSERT INTO payroll_export (id, created_by, company_id, run_id, format, row_count)
             VALUES ($1,$2,$3,$4,'provider_csv',$5) RETURNING id",
            Uuid::now_v7(),
            access.actor,
            company,
            run.id,
            rows
        )
        .fetch_one(&mut **tx)
        .await?;
        Ok((
            Exported {
                file_name: format!("payroll-{}.csv", run.period),
                rows,
                csv: out,
            },
            vec![Event {
                kind: "payroll.exported",
                subject: export,
            }],
        ))
    }
}
