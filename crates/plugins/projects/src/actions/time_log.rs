//! Time logged against a task by the person it is assigned to.
use super::*;
use backbone_core::dates;

const DAY_MINUTES: i32 = 24 * 60;

#[derive(Deserialize, Debug, Clone)]
#[serde(deny_unknown_fields)]
pub struct LogInput {
    pub task: Uuid,
    /// `YYYY-MM-DD`, today or earlier
    pub worked_on: String,
    pub minutes: u32,
}

impl Validate for LogInput {
    fn validate(&self) -> Result<(), ActionError> {
        if self.task.is_nil()
            || dates::parse(&self.worked_on).is_none()
            || !(1..=DAY_MINUTES as u32).contains(&self.minutes)
        {
            return Err(ActionError::Invalid);
        }
        Ok(())
    }
}

pub struct Log;

impl Action for Log {
    const NAME: &'static str = "projects.time_log";
    /// Seeing projects is enough; the assignee check below is what limits who may log.
    const CAPABILITY: &'static str = "projects.view";
    const AUTHORITY: AuthorityKind = AuthorityKind::Session;
    const CHANGES_ACCESS: bool = false;
    type Input = LogInput;
    type Output = Uuid;

    async fn authorize(
        access: &Access,
        input: &LogInput,
        tx: &mut Tx<'_>,
    ) -> Result<Scope, ActionError> {
        let assignee = sqlx::query_scalar!(
            "SELECT assignee_id FROM projects_task WHERE id=$1",
            input.task
        )
        .fetch_optional(&mut **tx)
        .await?
        .ok_or(ActionError::NotFound)?;
        if assignee != access.actor {
            return Err(ActionError::Denied);
        }
        // One day of slack so a late-evening entry in a timezone ahead of UTC is not refused.
        let allowed = sqlx::query_scalar!(
            r#"SELECT $1::text::date <= current_date + 1 AS "ok!""#,
            input.worked_on
        )
        .fetch_one(&mut **tx)
        .await?;
        if !allowed {
            return Err(ActionError::Invalid);
        }
        // Serialise a person's logs so the daily total cannot be exceeded by two at once.
        sqlx::query!(
            "SELECT 1 AS locked FROM person WHERE id=$1 FOR UPDATE",
            access.actor
        )
        .fetch_one(&mut **tx)
        .await?;
        let logged = sqlx::query_scalar!(
            r#"SELECT COALESCE(sum(minutes),0)::int AS "m!" FROM projects_time_log
               WHERE person_id=$1 AND worked_on=$2::text::date"#,
            access.actor,
            input.worked_on
        )
        .fetch_one(&mut **tx)
        .await?;
        if logged + input.minutes as i32 > DAY_MINUTES {
            return Err(ActionError::Conflict);
        }
        Ok(Scope::Own)
    }

    async fn execute(
        access: &Access,
        input: LogInput,
        tx: &mut Tx<'_>,
    ) -> Result<(Uuid, Vec<Event>), ActionError> {
        let id = Uuid::now_v7();
        sqlx::query!(
            "INSERT INTO projects_time_log (id, created_by, task_id, person_id, worked_on, minutes)
             VALUES ($1,$2,$3,$2,$4::text::date,$5)",
            id,
            access.actor,
            input.task,
            input.worked_on,
            input.minutes as i32
        )
        .execute(&mut **tx)
        .await?;
        Ok((
            id,
            vec![Event {
                kind: "time.logged",
                subject: id,
            }],
        ))
    }
}

#[cfg(test)]
mod tests;
