//! My Work actions. Every write goes through `backbone_core::actions::run`.
use backbone_core::actions::{
    Access, Action, ActionError, AuthorityKind, Event, Scope, Tx, Validate,
};
use serde::Deserialize;
use uuid::Uuid;

const TITLE_MAX: usize = 120;

#[derive(Deserialize, Debug, Clone, Copy, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Cadence {
    Daily,
    /// On this day of the week, 1 (Monday) to 7 (Sunday).
    Weekly {
        weekday: u8,
    },
    /// On this day of the month, 1 to 31. A shorter month runs on its last day.
    Monthly {
        day: u8,
    },
}

impl Cadence {
    /// Checks that weekly weekday is `1..=7` and monthly day is `1..=31`.
    pub fn validate(self) -> Result<(), ActionError> {
        match self {
            Self::Daily => Ok(()),
            Self::Weekly { weekday } if (1..=7).contains(&weekday) => Ok(()),
            Self::Monthly { day } if (1..=31).contains(&day) => Ok(()),
            Self::Weekly { .. } | Self::Monthly { .. } => Err(ActionError::Invalid),
        }
    }

    fn columns(self) -> (&'static str, Option<i16>, Option<i16>) {
        match self {
            Self::Daily => ("daily", None, None),
            Self::Weekly { weekday } => ("weekly", Some(weekday.into()), None),
            Self::Monthly { day } => ("monthly", None, Some(day.into())),
        }
    }
}

#[derive(Deserialize, Debug, Clone)]
#[serde(deny_unknown_fields)]
pub struct DutyInput {
    /// `None` creates a duty; `Some` edits that duty.
    pub id: Option<Uuid>,
    pub title: String,
    /// Who receives the tasks this duty creates.
    pub assignee: Uuid,
    pub cadence: Cadence,
    /// `YYYY-MM-DD`
    pub starts_on: String,
    /// `YYYY-MM-DD`, not before `starts_on`. Empty means it never stops.
    pub ends_on: Option<String>,
    /// Where its tasks will go. A duty without one is never scheduled (decision 0036).
    #[serde(default)]
    pub project: Option<Uuid>,
    /// The person saving says the duty may create its tasks on schedule, as them. Needs a
    /// project, and that they may edit it. Any later change to what the duty does ends it.
    #[serde(default)]
    pub go_ahead: bool,
}

impl Validate for DutyInput {
    fn validate(&self) -> Result<(), ActionError> {
        let title = self.title.trim();
        if title.is_empty()
            || title.chars().count() > TITLE_MAX
            || title.chars().any(char::is_control)
        {
            return Err(ActionError::Invalid);
        }
        crate::occurrences::DutySchedule::parse(
            self.cadence,
            &self.starts_on,
            self.ends_on.as_deref(),
        )?;
        if self.assignee.is_nil()
            || self.project.is_some_and(|project| project.is_nil())
            || (self.go_ahead && self.project.is_none())
        {
            return Err(ActionError::Invalid);
        }
        Ok(())
    }
}

pub struct DutySave;

impl Action for DutySave {
    const NAME: &'static str = "my_work.duty_save";
    const CAPABILITY: &'static str = "my_work.duties";
    const AUTHORITY: AuthorityKind = AuthorityKind::Session;
    const CHANGES_ACCESS: bool = false;
    type Input = DutyInput;
    type Output = Uuid;

    async fn authorize(
        access: &Access,
        input: &DutyInput,
        tx: &mut Tx<'_>,
    ) -> Result<Scope, ActionError> {
        // Everything is bound to the caller's company before scope is applied: scope `all`
        // means everyone in this company, never another one.
        let company = sqlx::query_scalar!(
            "SELECT company_id FROM person WHERE id=$1 AND status='active' AND anonymized_at IS NULL",
            access.actor
        )
        .fetch_optional(&mut **tx)
        .await?
        .ok_or(ActionError::Denied)?;
        if let Some(id) = input.id {
            let current = sqlx::query!(
                "SELECT d.assignee_id, p.company_id FROM my_work_duty d
                 JOIN person p ON p.id = d.assignee_id
                 WHERE d.id=$1 FOR UPDATE OF d",
                id
            )
            .fetch_optional(&mut **tx)
            .await?
            .filter(|row| row.company_id == company)
            .ok_or(ActionError::NotFound)?;
            if !access.covers(current.assignee_id, tx).await? {
                return Err(ActionError::Denied);
            }
        }
        let active = sqlx::query_scalar!(
            r#"SELECT EXISTS(SELECT 1 FROM person
               WHERE id=$1 AND company_id=$2 AND status='active' AND anonymized_at IS NULL) AS "e!""#,
            input.assignee,
            company
        )
        .fetch_one(&mut **tx)
        .await?;
        if !active {
            return Err(ActionError::NotFound);
        }
        if !access.covers(input.assignee, tx).await? {
            return Err(ActionError::Denied);
        }
        Ok(access.scope)
    }

    async fn execute(
        access: &Access,
        input: DutyInput,
        tx: &mut Tx<'_>,
    ) -> Result<(Uuid, Vec<Event>), ActionError> {
        let id = input.id.unwrap_or_else(Uuid::now_v7);
        let title = input.title.trim();
        let (cadence, weekday, month_day) = input.cadence.columns();
        if input.id.is_some() {
            // Anything that changes what the duty does starts a new revision and ends any
            // go-ahead given for the old one, in this same transaction. A title change does
            // neither (decision 0036).
            let changed = sqlx::query_scalar!(
                r#"SELECT (assignee_id IS DISTINCT FROM $2 OR cadence IS DISTINCT FROM $3
                    OR weekday IS DISTINCT FROM $4 OR month_day IS DISTINCT FROM $5
                    OR starts_on IS DISTINCT FROM $6::text::date
                    OR ends_on IS DISTINCT FROM $7::text::date
                    OR project_id IS DISTINCT FROM $8) AS "changed!"
                   FROM my_work_duty WHERE id=$1"#,
                id,
                input.assignee,
                cadence,
                weekday,
                month_day,
                input.starts_on,
                input.ends_on,
                input.project
            )
            .fetch_one(&mut **tx)
            .await?;
            if changed {
                backbone_core::actions::scheduler::revoke(access, tx, "my_work", id).await?;
            }
            sqlx::query!(
                "UPDATE my_work_duty SET assignee_id=$1, title=$2, cadence=$3, weekday=$4, month_day=$5,
                 starts_on=$6::text::date, ends_on=$7::text::date, project_id=$9,
                 revision = revision + $10, updated_at=now() WHERE id=$8",
                input.assignee,
                title,
                cadence,
                weekday,
                month_day,
                input.starts_on,
                input.ends_on,
                id,
                input.project,
                i32::from(changed)
            )
            .execute(&mut **tx)
            .await?;
        } else {
            sqlx::query!(
                "INSERT INTO my_work_duty
                 (id, created_by, assignee_id, title, cadence, weekday, month_day, starts_on, ends_on, project_id)
                 VALUES ($1,$2,$3,$4,$5,$6,$7,$8::text::date,$9::text::date,$10)",
                id,
                access.actor,
                input.assignee,
                title,
                cadence,
                weekday,
                month_day,
                input.starts_on,
                input.ends_on,
                input.project
            )
            .execute(&mut **tx)
            .await?;
        }
        if let (true, Some(project)) = (input.go_ahead, input.project) {
            // The destination is checked as the person saving, against their live grant,
            // before anything records that they allowed it.
            backbone_core::calls::invoke(
                "my_work",
                "projects.destination_check",
                access,
                tx,
                serde_json::json!({ "project": project, "person": input.assignee }),
            )
            .await?;
            let revision = sqlx::query_scalar!("SELECT revision FROM my_work_duty WHERE id=$1", id)
                .fetch_one(&mut **tx)
                .await?;
            backbone_core::actions::scheduler::delegate(
                access,
                tx,
                "my_work",
                id,
                revision,
                project,
                input.assignee,
            )
            .await?;
        }
        Ok((
            id,
            vec![Event {
                kind: "duty.changed",
                subject: id,
            }],
        ))
    }
}

#[derive(Deserialize, Debug, Clone)]
#[serde(deny_unknown_fields)]
pub struct WithdrawInput {
    pub id: Uuid,
}

impl Validate for WithdrawInput {
    fn validate(&self) -> Result<(), ActionError> {
        if self.id.is_nil() {
            return Err(ActionError::Invalid);
        }
        Ok(())
    }
}

/// Takes back the go-ahead for a duty: it stops creating tasks from the next pass. The duty
/// and the tasks it already made stay as they are. Needs the same reach over the duty's
/// assignee as saving it does.
pub struct DutyWithdraw;

impl Action for DutyWithdraw {
    const NAME: &'static str = "my_work.duty_withdraw";
    const CAPABILITY: &'static str = "my_work.duties";
    const AUTHORITY: AuthorityKind = AuthorityKind::Session;
    const CHANGES_ACCESS: bool = false;
    type Input = WithdrawInput;
    type Output = bool;

    async fn authorize(
        access: &Access,
        input: &WithdrawInput,
        tx: &mut Tx<'_>,
    ) -> Result<Scope, ActionError> {
        let company = access.company_id(tx).await?;
        let assignee = sqlx::query!(
            "SELECT d.assignee_id, p.company_id FROM my_work_duty d
             JOIN person p ON p.id = d.assignee_id WHERE d.id=$1 FOR UPDATE OF d",
            input.id
        )
        .fetch_optional(&mut **tx)
        .await?
        .filter(|row| row.company_id == company)
        .ok_or(ActionError::NotFound)?
        .assignee_id;
        if !access.covers(assignee, tx).await? {
            return Err(ActionError::Denied);
        }
        Ok(access.scope)
    }

    async fn execute(
        access: &Access,
        input: WithdrawInput,
        tx: &mut Tx<'_>,
    ) -> Result<(bool, Vec<Event>), ActionError> {
        let revoked =
            backbone_core::actions::scheduler::revoke(access, tx, "my_work", input.id).await?;
        Ok((
            revoked,
            vec![Event {
                kind: "duty.go_ahead_withdrawn",
                subject: input.id,
            }],
        ))
    }
}

pub mod consume;
pub mod reconcile;

#[cfg(test)]
pub(crate) mod tests;
