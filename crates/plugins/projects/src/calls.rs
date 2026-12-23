//! The calls Projects offers other plugins (decision 0041). Each runs inside the caller's
//! transaction under the caller's own access, checked against the caller's current
//! `projects.edit` grant, and binds every query to the caller's company.
use crate::actions::tasks;
use backbone_core::actions::{Access, ActionError, ActionEvent, Tx};
use backbone_core::calls::{self, CallFuture, CallOutput};
use backbone_core::dates;
use serde::Deserialize;
use serde_json::{Value, json};
use uuid::Uuid;

const TITLE_MAX: usize = 120;

/// Hand the calls to core. Call once at start-up.
pub fn register() -> Result<(), ActionError> {
    calls::register("projects.destination_check", destination_check)?;
    calls::register("projects.task_create_scheduled", task_create_scheduled)?;
    calls::register("projects.task_create_automated", task_create_scheduled)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct CheckInput {
    project: Uuid,
    person: Uuid,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct CreateInput {
    key: Uuid,
    project: Uuid,
    assignee: Uuid,
    title: String,
    due_on: String,
}

fn parse<T: serde::de::DeserializeOwned>(input: Value) -> Result<T, ActionError> {
    serde_json::from_value(input).map_err(|_| ActionError::Invalid)
}

/// The project is in the caller's company, the caller holds `projects.edit` and works on it,
/// and `person` is an active member of it whom the caller's scope covers. Returns the company.
async fn check(
    access: &Access,
    project: Uuid,
    person: Uuid,
    tx: &mut Tx<'_>,
) -> Result<Uuid, ActionError> {
    if project.is_nil() || person.is_nil() {
        return Err(ActionError::Invalid);
    }
    let access = access.narrowed_to("projects.edit", tx).await?;
    let company = tasks::require_worker(&access, project, tx).await?;
    let active = sqlx::query_scalar!(
        r#"SELECT EXISTS(SELECT 1 FROM person
           WHERE id=$1 AND company_id=$2 AND status='active' AND anonymized_at IS NULL) AS "e!""#,
        person,
        company
    )
    .fetch_one(&mut **tx)
    .await?;
    if !active || !tasks::is_member(project, person, tx).await? {
        return Err(ActionError::Invalid);
    }
    if !access.covers(person, tx).await? {
        return Err(ActionError::Denied);
    }
    Ok(company)
}

fn destination_check<'a, 'b>(
    access: &'a Access,
    input: Value,
    tx: &'a mut Tx<'b>,
) -> CallFuture<'a> {
    Box::pin(async move {
        let input: CheckInput = parse(input)?;
        check(access, input.project, input.person, tx).await?;
        Ok(CallOutput {
            value: json!({ "ok": true }),
            events: Vec::new(),
        })
    })
}

/// Creates one task whose id is `key`. A second call with the same key and the same
/// destination returns the same task and writes nothing; one that disagrees is a conflict.
fn task_create_scheduled<'a, 'b>(
    access: &'a Access,
    input: Value,
    tx: &'a mut Tx<'b>,
) -> CallFuture<'a> {
    Box::pin(async move {
        let input: CreateInput = parse(input)?;
        let title = input.title.trim();
        if input.key.is_nil()
            || title.is_empty()
            || title.chars().count() > TITLE_MAX
            || title.chars().any(char::is_control)
            || dates::parse(&input.due_on).is_none()
        {
            return Err(ActionError::Invalid);
        }
        let company = check(access, input.project, input.assignee, tx).await?;
        let created = sqlx::query_scalar!(
            "INSERT INTO projects_task (id, created_by, project_id, assignee_id, title, due_on)
             VALUES ($1,$2,$3,$4,$5,$6::text::date)
             ON CONFLICT (id) DO NOTHING
             RETURNING revision",
            input.key,
            access.actor,
            input.project,
            input.assignee,
            title,
            input.due_on
        )
        .fetch_optional(&mut **tx)
        .await?;
        if let Some(revision) = created {
            return Ok(CallOutput {
                value: json!({ "task": input.key, "created": true }),
                events: vec![ActionEvent::task_v1(
                    "task.created",
                    input.key,
                    company,
                    revision,
                )?],
            });
        }
        let same = sqlx::query_scalar!(
            r#"SELECT EXISTS(
                SELECT 1 FROM projects_task t JOIN projects_project p ON p.id = t.project_id
                WHERE t.id=$1 AND p.company_id=$2 AND t.project_id=$3 AND t.assignee_id=$4
                  AND t.title=$5 AND t.due_on=$6::text::date) AS "e!""#,
            input.key,
            company,
            input.project,
            input.assignee,
            title,
            input.due_on
        )
        .fetch_one(&mut **tx)
        .await?;
        if !same {
            return Err(ActionError::Conflict);
        }
        Ok(CallOutput {
            value: json!({ "task": input.key, "created": false }),
            events: Vec::new(),
        })
    })
}

#[cfg(test)]
mod tests;
