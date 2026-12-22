//! CSV import. The caller names which columns hold the name, email and phone. Good rows
//! become leads through the same filing step as `leads.lead_capture`; bad rows are
//! reported by line with a reason and change nothing.
use crate::contact;
use crate::lead::{NewLead, check_follow_up, insert_lead};
use crate::pipeline::clean_name;
use backbone_core::actions::{
    Access, Action, ActionError, AuthorityKind, Event, Scope, Tx, Validate,
};
use backbone_core::dates;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

const CSV_MAX_BYTES: usize = 1_048_576;
const ROWS_MAX: usize = 1000;

#[derive(Deserialize, Debug, Clone)]
#[serde(deny_unknown_fields)]
pub struct ImportInput {
    pub pipeline: Uuid,
    pub source: Option<Uuid>,
    /// The whole file, with a header row.
    pub csv: String,
    /// Header names, matched ignoring case and surrounding spaces.
    pub name_column: String,
    pub email_column: Option<String>,
    pub phone_column: Option<String>,
    /// `YYYY-MM-DD`, today or later. Every imported lead gets it as its next follow-up.
    pub next_follow_up_on: String,
    /// Hand each lead to the next eligible person in turn; otherwise the caller owns them.
    #[serde(default)]
    pub round_robin: bool,
}

impl Validate for ImportInput {
    fn validate(&self) -> Result<(), ActionError> {
        if self.csv.len() > CSV_MAX_BYTES {
            return Err(ActionError::TooLarge);
        }
        if self.pipeline.is_nil()
            || self.source.is_some_and(|s| s.is_nil())
            || self.name_column.trim().is_empty()
            || (self.email_column.is_none() && self.phone_column.is_none())
            || dates::parse(&self.next_follow_up_on).is_none()
        {
            return Err(ActionError::Invalid);
        }
        Ok(())
    }
}

#[derive(Serialize, Debug, Clone, PartialEq, Eq)]
pub struct Rejected {
    /// Line number in the file; the header is line 1.
    pub line: usize,
    /// `missing_name`, `bad_email`, `bad_phone`, `no_contact` or `wrong_column_count`.
    pub reason: &'static str,
}

#[derive(Serialize, Debug, Clone, PartialEq, Eq)]
pub struct ImportReport {
    pub created: usize,
    pub rejected: Vec<Rejected>,
}

/// Split CSV text into rows of fields. Handles quoted fields with commas, doubled quotes
/// and line breaks, and both `\n` and `\r\n`. Blank lines are skipped. Each row carries
/// the line number where it starts. Returns `None` for an unterminated quote.
pub(crate) fn parse(text: &str) -> Option<Vec<(usize, Vec<String>)>> {
    let mut rows = Vec::new();
    let mut row: Vec<String> = Vec::new();
    let mut field = String::new();
    let mut quoted = false;
    let mut line = 1;
    let mut start = 1;
    let mut chars = text.trim_start_matches('\u{feff}').chars().peekable();
    while let Some(c) = chars.next() {
        match (c, quoted) {
            ('"', true) if chars.peek() == Some(&'"') => {
                field.push('"');
                chars.next();
            }
            ('"', true) => quoted = false,
            ('"', false) if field.is_empty() => quoted = true,
            (',', false) => row.push(std::mem::take(&mut field)),
            ('\r', false) if chars.peek() == Some(&'\n') => {}
            ('\n', false) => {
                row.push(std::mem::take(&mut field));
                if !(row.len() == 1 && row[0].is_empty()) {
                    rows.push((start, std::mem::take(&mut row)));
                }
                row.clear();
                line += 1;
                start = line;
            }
            ('\n', true) => {
                field.push(c);
                line += 1;
            }
            _ => field.push(c),
        }
    }
    if quoted {
        return None;
    }
    if !field.is_empty() || !row.is_empty() {
        row.push(field);
        rows.push((start, row));
    }
    Some(rows)
}

pub struct Import;

impl Action for Import {
    const NAME: &'static str = "leads.import_csv";
    const CAPABILITY: &'static str = "leads.edit";
    const AUTHORITY: AuthorityKind = AuthorityKind::Session;
    const CHANGES_ACCESS: bool = false;
    type Input = ImportInput;
    type Output = ImportReport;

    async fn authorize(
        access: &Access,
        input: &ImportInput,
        tx: &mut Tx<'_>,
    ) -> Result<Scope, ActionError> {
        // Importing files many leads at once, to the caller or, in turn, to staff.
        if input.round_robin && access.scope != Scope::All {
            return Err(ActionError::Denied);
        }
        let company = access.company_id(tx).await?;
        sqlx::query_scalar!(
            "SELECT id FROM leads_pipeline WHERE id=$1 AND company_id=$2",
            input.pipeline,
            company
        )
        .fetch_optional(&mut **tx)
        .await?
        .ok_or(ActionError::NotFound)?;
        if let Some(source) = input.source {
            sqlx::query_scalar!(
                "SELECT id FROM leads_source WHERE id=$1 AND company_id=$2",
                source,
                company
            )
            .fetch_optional(&mut **tx)
            .await?
            .ok_or(ActionError::NotFound)?;
        }
        Ok(access.scope)
    }

    async fn execute(
        access: &Access,
        input: ImportInput,
        tx: &mut Tx<'_>,
    ) -> Result<(ImportReport, Vec<Event>), ActionError> {
        check_follow_up(access, &input.next_follow_up_on, tx).await?;
        let company = access.company_id(tx).await?;
        let mut rows = parse(&input.csv).ok_or(ActionError::Invalid)?.into_iter();
        let (_, header) = rows.next().ok_or(ActionError::Invalid)?;
        let find = |wanted: &str| {
            header
                .iter()
                .position(|h| h.trim().eq_ignore_ascii_case(wanted.trim()))
        };
        let name_at = find(&input.name_column).ok_or(ActionError::Invalid)?;
        let email_at = input
            .email_column
            .as_deref()
            .map(|c| find(c).ok_or(ActionError::Invalid))
            .transpose()?;
        let phone_at = input
            .phone_column
            .as_deref()
            .map(|c| find(c).ok_or(ActionError::Invalid))
            .transpose()?;
        let rows: Vec<_> = rows.collect();
        if rows.len() > ROWS_MAX {
            return Err(ActionError::TooLarge);
        }
        let mut report = ImportReport {
            created: 0,
            rejected: Vec::new(),
        };
        let mut events = Vec::new();
        for (line, cells) in rows {
            let cell = |at: Option<usize>| {
                at.and_then(|i| cells.get(i))
                    .map(|c| c.trim())
                    .filter(|c| !c.is_empty())
            };
            let reject = |reason| Rejected { line, reason };
            if cells.len() != header.len() {
                report.rejected.push(reject("wrong_column_count"));
                continue;
            }
            let (name, email, phone) = (cell(Some(name_at)), cell(email_at), cell(phone_at));
            let Some(name) = name.and_then(|n| clean_name(n).ok()) else {
                report.rejected.push(reject("missing_name"));
                continue;
            };
            if email.is_some_and(|e| contact::email(e).is_none()) {
                report.rejected.push(reject("bad_email"));
                continue;
            }
            if phone.is_some_and(|p| contact::phone(p).is_none()) {
                report.rejected.push(reject("bad_phone"));
                continue;
            }
            if email.is_none() && phone.is_none() {
                report.rejected.push(reject("no_contact"));
                continue;
            }
            let owner = if input.round_robin {
                crate::assign::next_owner(company, input.pipeline, tx).await?
            } else {
                access.actor
            };
            let new = NewLead {
                company,
                pipeline: input.pipeline,
                source: input.source,
                owner,
                name,
                email,
                phone,
                next_follow_up_on: &input.next_follow_up_on,
            };
            let (id, flagged) = insert_lead(access.actor, &new, tx).await?;
            report.created += 1;
            events.push(Event {
                kind: "lead.created",
                subject: id,
            });
            if flagged {
                events.push(Event {
                    kind: "lead.duplicate_flagged",
                    subject: id,
                });
            }
        }
        Ok((report, events))
    }
}

#[cfg(test)]
mod tests;
