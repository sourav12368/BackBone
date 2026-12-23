//! Digest actions. Every write goes through `backbone_core::actions::run`.
use crate::queries::{KINDS, count_events};
use backbone_core::actions::outbox::{self, Template};
use backbone_core::actions::{
    Access, Action, ActionError, ActionEvent, AuthorityKind, Event, Scope, Tx, Validate,
};
use backbone_core::calls;
use serde::{Deserialize, Serialize};
use serde_json::json;
use uuid::Uuid;

const FREQUENCIES: [&str; 3] = ["daily", "weekly", "monthly"];
const CHANNELS: [&str; 2] = ["email", "whatsapp"];

/// The scope `person` holds for `reports.view` right now. `None` when it is off or missing.
/// Read from the grants, never from input, so a digest can never show its reader more than
/// the dashboard would.
pub(crate) async fn view_scope(
    person: Uuid,
    company: Uuid,
    tx: &mut Tx<'_>,
) -> Result<Option<Scope>, ActionError> {
    match Access::scope_of(person, company, "reports.view", tx).await {
        Ok(scope) => Ok(Some(scope)),
        // Off, missing, inactive or the plugin switched off: nothing to count.
        Err(ActionError::Denied | ActionError::PluginDisabled) => Ok(None),
        Err(other) => Err(other),
    }
}

#[derive(Deserialize, Debug, Clone)]
#[serde(deny_unknown_fields)]
pub struct ScheduleInput {
    /// `None` creates a schedule; `Some` edits that schedule.
    pub id: Option<Uuid>,
    /// Whose digest it is. `None` means the caller. Only a caller with All scope may name
    /// someone else, and a schedule's person never changes.
    pub person: Option<Uuid>,
    /// `daily`, `weekly` or `monthly`.
    pub frequency: String,
    /// `email` or `whatsapp`.
    pub channel: String,
    /// `HH:MM`, company-local time of day.
    pub send_at: String,
    pub enabled: bool,
}

fn time_of_day(text: &str) -> bool {
    let bytes = text.as_bytes();
    bytes.len() == 5
        && bytes[2] == b':'
        && [0, 1, 3, 4].iter().all(|&i| bytes[i].is_ascii_digit())
        && text[..2].parse::<u8>().is_ok_and(|h| h < 24)
        && text[3..].parse::<u8>().is_ok_and(|m| m < 60)
}

impl Validate for ScheduleInput {
    fn validate(&self) -> Result<(), ActionError> {
        if !FREQUENCIES.contains(&self.frequency.as_str())
            || !CHANNELS.contains(&self.channel.as_str())
            || !time_of_day(&self.send_at)
            || self.id.is_some_and(|id| id.is_nil())
            || self.person.is_some_and(|p| p.is_nil())
        {
            return Err(ActionError::Invalid);
        }
        Ok(())
    }
}

/// Who a schedule belongs to, checked against the caller's company and scope.
async fn target_person(
    access: &Access,
    input: &ScheduleInput,
    tx: &mut Tx<'_>,
) -> Result<Uuid, ActionError> {
    let company = access.company_id(tx).await?;
    let person = match input.id {
        Some(id) => {
            let owner = sqlx::query_scalar!(
                "SELECT person_id FROM reports_digest_schedule
                 WHERE id=$1 AND company_id=$2 FOR UPDATE",
                id,
                company
            )
            .fetch_optional(&mut **tx)
            .await?
            .ok_or(ActionError::NotFound)?;
            if input.person.is_some_and(|p| p != owner) {
                return Err(ActionError::Invalid);
            }
            owner
        }
        None => input.person.unwrap_or(access.actor),
    };
    if person != access.actor {
        // Setting up someone else's summary is an everyone-in-the-company power.
        if access.scope != Scope::All {
            return Err(ActionError::Denied);
        }
        let active = sqlx::query_scalar!(
            r#"SELECT EXISTS(SELECT 1 FROM person
               WHERE id=$1 AND company_id=$2 AND status='active' AND anonymized_at IS NULL) AS "e!""#,
            person,
            company
        )
        .fetch_one(&mut **tx)
        .await?;
        if !active {
            return Err(ActionError::NotFound);
        }
    }
    Ok(person)
}

pub struct DigestSchedule;

impl Action for DigestSchedule {
    const NAME: &'static str = "reports.digest_schedule";
    const CAPABILITY: &'static str = "reports.edit";
    const AUTHORITY: AuthorityKind = AuthorityKind::Session;
    const CHANGES_ACCESS: bool = false;
    type Input = ScheduleInput;
    type Output = Uuid;

    async fn authorize(
        access: &Access,
        input: &ScheduleInput,
        tx: &mut Tx<'_>,
    ) -> Result<Scope, ActionError> {
        target_person(access, input, tx).await?;
        Ok(access.scope)
    }

    async fn execute(
        access: &Access,
        input: ScheduleInput,
        tx: &mut Tx<'_>,
    ) -> Result<(Uuid, Vec<Event>), ActionError> {
        let company = access.company_id(tx).await?;
        let person = target_person(access, &input, tx).await?;
        let id = input.id.unwrap_or_else(Uuid::now_v7);
        let clash = sqlx::query_scalar!(
            r#"SELECT EXISTS(SELECT 1 FROM reports_digest_schedule
               WHERE person_id=$1 AND frequency=$2 AND channel=$3 AND id<>$4) AS "e!""#,
            person,
            input.frequency,
            input.channel,
            id
        )
        .fetch_one(&mut **tx)
        .await?;
        if clash {
            return Err(ActionError::Conflict);
        }
        if input.id.is_some() {
            sqlx::query!(
                "UPDATE reports_digest_schedule
                 SET frequency=$1, channel=$2, send_at=$3::text::time, enabled=$4, updated_at=now()
                 WHERE id=$5",
                input.frequency,
                input.channel,
                input.send_at,
                input.enabled,
                id
            )
            .execute(&mut **tx)
            .await?;
        } else {
            sqlx::query!(
                "INSERT INTO reports_digest_schedule
                   (id, created_by, company_id, person_id, frequency, channel, send_at, enabled)
                 VALUES ($1,$2,$3,$4,$5,$6,$7::text::time,$8)",
                id,
                access.actor,
                company,
                person,
                input.frequency,
                input.channel,
                input.send_at,
                input.enabled
            )
            .execute(&mut **tx)
            .await?;
        }
        Ok((
            id,
            vec![Event {
                kind: "digest.scheduled",
                subject: id,
            }],
        ))
    }
}

#[derive(Deserialize, Debug, Clone)]
#[serde(deny_unknown_fields)]
pub struct BuildInput {
    pub schedule: Uuid,
}

impl Validate for BuildInput {
    fn validate(&self) -> Result<(), ActionError> {
        if self.schedule.is_nil() {
            return Err(ActionError::Invalid);
        }
        Ok(())
    }
}

/// A schedule and the latest finished period for its frequency, as the database sees them
/// right now in the company's timezone. `due` is false before the send time, for a period
/// that ended before the schedule existed, and for a schedule that is switched off.
struct Period {
    person: Uuid,
    start: String,
    end: String,
    due: bool,
}

async fn period(schedule: Uuid, company: Uuid, tx: &mut Tx<'_>) -> Result<Period, ActionError> {
    let row = sqlx::query!(
        r#"SELECT s.person_id, b.period_start::text AS "period_start!", b.period_end::text AS "period_end!",
                  (s.enabled AND l.t >= s.send_at
                   AND (s.created_at AT TIME ZONE c.timezone)::date <= b.period_end) AS "due!"
           FROM reports_digest_schedule s
           JOIN company c ON c.id = s.company_id
           CROSS JOIN LATERAL (SELECT (now() AT TIME ZONE c.timezone)::date AS d,
                                      (now() AT TIME ZONE c.timezone)::time AS t) l
           CROSS JOIN LATERAL (SELECT
               CASE s.frequency WHEN 'daily' THEN l.d - 1
                    WHEN 'weekly' THEN l.d - ((extract(isodow FROM l.d)::int - c.week_start + 7) % 7) - 7
                    ELSE (date_trunc('month', l.d::timestamp) - interval '1 month')::date END AS period_start,
               CASE s.frequency WHEN 'daily' THEN l.d - 1
                    WHEN 'weekly' THEN l.d - ((extract(isodow FROM l.d)::int - c.week_start + 7) % 7) - 1
                    ELSE date_trunc('month', l.d::timestamp)::date - 1 END AS period_end) b
           WHERE s.id = $1 AND s.company_id = $2
           FOR UPDATE OF s"#,
        schedule,
        company
    )
    .fetch_optional(&mut **tx)
    .await?
    .ok_or(ActionError::NotFound)?;
    Ok(Period {
        person: row.person_id,
        start: row.period_start,
        end: row.period_end,
        due: row.due,
    })
}

/// Whether the caller may act on a digest of `person`: their own, or anyone's with All scope.
fn may_act_for(access: &Access, person: Uuid) -> bool {
    person == access.actor || access.scope == Scope::All
}

/// The `digest.built` event for a digest that was just made, none otherwise.
fn built_events(built: Option<Uuid>) -> Vec<Event> {
    built
        .map(|subject| Event {
            kind: "digest.built",
            subject,
        })
        .into_iter()
        .collect()
}

/// Build the latest finished period of one schedule of `company`, once, for both the session
/// action and the system one. `created_by` must be a person. Returns the new digest's id, or
/// `None` when it is not due or already exists. The counts follow the schedule person's own
/// current `reports.view` scope; without it the period is recorded as skipped.
async fn build_period(
    created_by: Uuid,
    schedule: Uuid,
    company: Uuid,
    tx: &mut Tx<'_>,
) -> Result<Option<Uuid>, ActionError> {
    let found = period(schedule, company, tx).await?;
    if !found.due {
        return Ok(None);
    }
    let id = Uuid::now_v7();
    let (status, counts) = match view_scope(found.person, company, tx).await? {
        Some(scope) => (
            "queued",
            count_events(tx, company, found.person, scope, &found.start, &found.end).await?,
        ),
        None => ("skipped", Vec::new()),
    };
    let map: serde_json::Map<String, serde_json::Value> = counts
        .iter()
        .map(|c| (c.kind.to_owned(), json!(c.total)))
        .collect();
    let body = KINDS
        .iter()
        .filter_map(|(kind, _)| {
            let n = counts.iter().find(|c| c.kind == *kind)?.total;
            Some(format!("{kind} {n}"))
        })
        .collect::<Vec<_>>()
        .join("\n");
    let inserted = sqlx::query_scalar!(
        "INSERT INTO reports_digest
           (id, created_by, schedule_id, period_start, period_end, counts, body, status)
         VALUES ($1,$2,$3,$4::text::date,$5::text::date,$6::text::jsonb,$7,$8)
         ON CONFLICT (schedule_id, period_start) DO NOTHING
         RETURNING id",
        id,
        created_by,
        schedule,
        found.start,
        found.end,
        serde_json::Value::Object(map).to_string(),
        body,
        status
    )
    .fetch_optional(&mut **tx)
    .await?;
    Ok(inserted)
}

/// Build the latest finished period of one schedule, once. Returns the new digest's id, or
/// `None` when it was already built or is not due yet. The counts follow the schedule
/// person's own `reports.view` scope; if they no longer hold it the period is recorded as
/// skipped, so it is not retried.
///
/// This is the manual path, under a session. Unattended building is [`DigestBuildDue`].
pub struct DigestBuild;

impl Action for DigestBuild {
    const NAME: &'static str = "reports.digest_build";
    const CAPABILITY: &'static str = "reports.edit";
    const AUTHORITY: AuthorityKind = AuthorityKind::Session;
    const CHANGES_ACCESS: bool = false;
    type Input = BuildInput;
    type Output = Option<Uuid>;

    async fn authorize(
        access: &Access,
        input: &BuildInput,
        tx: &mut Tx<'_>,
    ) -> Result<Scope, ActionError> {
        let company = access.company_id(tx).await?;
        let found = period(input.schedule, company, tx).await?;
        if !may_act_for(access, found.person) {
            return Err(ActionError::Denied);
        }
        Ok(access.scope)
    }

    async fn execute(
        access: &Access,
        input: BuildInput,
        tx: &mut Tx<'_>,
    ) -> Result<(Option<Uuid>, Vec<Event>), ActionError> {
        let company = access.company_id(tx).await?;
        let built = build_period(access.actor, input.schedule, company, tx).await?;
        Ok((built, built_events(built)))
    }

    fn audit_subject(_: &Access, input: &BuildInput) -> Option<Uuid> {
        Some(input.schedule)
    }
}

#[derive(Deserialize, Debug, Clone, Default)]
#[serde(deny_unknown_fields)]
pub struct BuildDueInput {}

impl Validate for BuildDueInput {
    fn validate(&self) -> Result<(), ActionError> {
        Ok(())
    }
}

/// Build every digest that is due, across the enabled schedules of every company, once per
/// schedule and period. Runs as the system (decision 0046): the company of each digest is
/// read from its schedule row, and the counts follow the schedule person's own current
/// `reports.view` scope, exactly as [`DigestBuild`] does. `CAPABILITY` is a label only.
/// Returns how many digests were made, skipped periods included.
pub struct DigestBuildDue;

impl Action for DigestBuildDue {
    const NAME: &'static str = "reports.digest_build_due";
    const CAPABILITY: &'static str = "reports.view";
    const AUTHORITY: AuthorityKind = AuthorityKind::System;
    const CHANGES_ACCESS: bool = false;
    type Input = BuildDueInput;
    type Output = usize;

    async fn authorize(
        _: &Access,
        _: &BuildDueInput,
        _: &mut Tx<'_>,
    ) -> Result<Scope, ActionError> {
        Ok(Scope::Own)
    }

    async fn execute(
        _: &Access,
        _: BuildDueInput,
        tx: &mut Tx<'_>,
    ) -> Result<(usize, Vec<Event>), ActionError> {
        let schedules = sqlx::query!(
            "SELECT id, company_id, person_id FROM reports_digest_schedule
             WHERE enabled ORDER BY id"
        )
        .fetch_all(&mut **tx)
        .await?;
        let mut events = Vec::new();
        for s in schedules {
            // The digest is recorded against the person it is for: the system is no person.
            let built = build_period(s.person_id, s.id, s.company_id, tx).await?;
            events.extend(built_events(built));
        }
        Ok((events.len(), events))
    }
}

#[derive(Deserialize, Serialize, Debug, Clone, Copy, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum Outcome {
    Sent,
    Failed,
}

#[derive(Deserialize, Debug, Clone)]
#[serde(deny_unknown_fields)]
pub struct MarkInput {
    pub digest: Uuid,
    pub outcome: Outcome,
}

impl Validate for MarkInput {
    fn validate(&self) -> Result<(), ActionError> {
        if self.digest.is_nil() {
            return Err(ActionError::Invalid);
        }
        Ok(())
    }
}

/// Record how delivering a digest went. Only a `queued` digest (WhatsApp, or an email one the
/// queue refused) or a `handed_over` one (the shared outgoing queue has settled the message)
/// changes, so a second worker that raced this one gets `NotFound` and changes nothing. A
/// failed digest is not retried.
pub struct DigestMark;

impl Action for DigestMark {
    const NAME: &'static str = "reports.digest_mark";
    const CAPABILITY: &'static str = "reports.view";
    const AUTHORITY: AuthorityKind = AuthorityKind::System;
    const CHANGES_ACCESS: bool = false;
    type Input = MarkInput;
    type Output = ();

    async fn authorize(_: &Access, _: &MarkInput, _: &mut Tx<'_>) -> Result<Scope, ActionError> {
        Ok(Scope::Own)
    }

    async fn execute(
        _: &Access,
        input: MarkInput,
        tx: &mut Tx<'_>,
    ) -> Result<((), Vec<Event>), ActionError> {
        let sent = input.outcome == Outcome::Sent;
        let done = sqlx::query!(
            "UPDATE reports_digest
             SET status=CASE WHEN $2 THEN 'sent' ELSE 'failed' END,
                 sent_at=CASE WHEN $2 THEN now() END, updated_at=now()
             WHERE id=$1 AND status IN ('queued','handed_over')",
            input.digest,
            sent
        )
        .execute(&mut **tx)
        .await?;
        if done.rows_affected() != 1 {
            return Err(ActionError::NotFound);
        }
        let events = if sent {
            vec![Event {
                kind: "digest.sent",
                subject: input.digest,
            }]
        } else {
            Vec::new()
        };
        Ok(((), events))
    }

    fn audit_subject(_: &Access, input: &MarkInput) -> Option<Uuid> {
        Some(input.digest)
    }
}

#[derive(Deserialize, Debug, Clone)]
#[serde(deny_unknown_fields)]
pub struct WhatsappInput {
    pub digest: Uuid,
}

impl Validate for WhatsappInput {
    fn validate(&self) -> Result<(), ActionError> {
        if self.digest.is_nil() {
            return Err(ActionError::Invalid);
        }
        Ok(())
    }
}

struct Queued {
    company: Uuid,
    person: Uuid,
    frequency: String,
    period_start: String,
    period_end: String,
    counts: serde_json::Value,
    body: String,
}

/// Refuse (`Invalid`) a built digest whose schedule was switched off, or whose reader lost
/// `reports.view` or would now see different counts: grants and teams can change after the
/// build, and a digest must never show more than the dashboard does at handoff.
async fn still_allowed(digest: Uuid, tx: &mut Tx<'_>) -> Result<(), ActionError> {
    let row = sqlx::query!(
        r#"SELECT s.company_id, s.person_id, d.period_start::text AS "period_start!",
                  d.period_end::text AS "period_end!", d.counts::text AS "counts!"
           FROM reports_digest d JOIN reports_digest_schedule s ON s.id = d.schedule_id
           WHERE d.id=$1 AND s.enabled
           FOR SHARE OF s"#,
        digest
    )
    .fetch_optional(&mut **tx)
    .await?
    .ok_or(ActionError::Invalid)?;
    let scope = view_scope(row.person_id, row.company_id, tx)
        .await?
        .ok_or(ActionError::Invalid)?;
    let now = count_events(
        tx,
        row.company_id,
        row.person_id,
        scope,
        &row.period_start,
        &row.period_end,
    )
    .await?;
    // Only the kinds this digest holds: a release may add kinds while it waits.
    let built: std::collections::HashMap<String, i64> =
        serde_json::from_str(&row.counts).map_err(|_| ActionError::Storage)?;
    let same = built.iter().all(|(kind, total)| {
        now.iter()
            .any(|c| c.kind == kind.as_str() && c.total == *total)
    });
    if !same {
        return Err(ActionError::Invalid);
    }
    Ok(())
}

/// The queued WhatsApp digest and, from its schedule row, the company it belongs to.
async fn queued_whatsapp(digest: Uuid, tx: &mut Tx<'_>) -> Result<Queued, ActionError> {
    let row = sqlx::query!(
        r#"SELECT s.company_id, s.person_id, s.frequency, d.period_start::text AS "period_start!",
                  d.period_end::text AS "period_end!", d.counts::text AS "counts!", d.body
           FROM reports_digest d JOIN reports_digest_schedule s ON s.id = d.schedule_id
           WHERE d.id=$1 AND s.channel='whatsapp' AND d.status='queued'
           FOR UPDATE OF d"#,
        digest
    )
    .fetch_optional(&mut **tx)
    .await?
    .ok_or(ActionError::NotFound)?;
    Ok(Queued {
        company: row.company_id,
        person: row.person_id,
        frequency: row.frequency,
        period_start: row.period_start,
        period_end: row.period_end,
        counts: serde_json::from_str(&row.counts).map_err(|_| ActionError::Storage)?,
        body: row.body,
    })
}

/// Hand one queued WhatsApp digest to the WhatsApp plugin, which sends its template to a
/// number that has opted in and refuses any other. Runs as the system (decision 0046): the
/// company comes from the digest's schedule row and is passed to the call, which a person's
/// own call must match. The digest is marked sent in the same transaction, so a refusal
/// leaves it queued. Nothing here talks to the network.
pub struct DigestWhatsappSend;

impl Action for DigestWhatsappSend {
    const NAME: &'static str = "reports.digest_whatsapp_send";
    const CAPABILITY: &'static str = "reports.view";
    const AUTHORITY: AuthorityKind = AuthorityKind::System;
    const CHANGES_ACCESS: bool = false;
    type Input = WhatsappInput;
    type Output = ();

    async fn authorize(
        _: &Access,
        input: &WhatsappInput,
        tx: &mut Tx<'_>,
    ) -> Result<Scope, ActionError> {
        queued_whatsapp(input.digest, tx).await?;
        Ok(Scope::Own)
    }

    async fn execute(
        _: &Access,
        _: WhatsappInput,
        _: &mut Tx<'_>,
    ) -> Result<((), Vec<Event>), ActionError> {
        unreachable!("reports.digest_whatsapp_send uses execute_events")
    }

    async fn execute_events(
        access: &Access,
        input: WhatsappInput,
        tx: &mut Tx<'_>,
    ) -> Result<((), Vec<ActionEvent>), ActionError> {
        let queued = queued_whatsapp(input.digest, tx).await?;
        still_allowed(input.digest, tx).await?;
        let out = calls::invoke(
            "reports",
            "whatsapp.digest_send",
            access,
            tx,
            json!({
                "company": queued.company,
                "person": queued.person,
                "digest": input.digest,
                "frequency": queued.frequency,
                "period_start": queued.period_start,
                "period_end": queued.period_end,
                "counts": queued.counts,
                "text": queued.body,
            }),
        )
        .await?;
        sqlx::query!(
            "UPDATE reports_digest SET status='sent', sent_at=now(), updated_at=now() WHERE id=$1",
            input.digest
        )
        .execute(&mut **tx)
        .await?;
        let mut events = out.events;
        events.push(ActionEvent::empty("digest.sent", input.digest));
        Ok(((), events))
    }

    fn audit_subject(_: &Access, input: &WhatsappInput) -> Option<Uuid> {
        Some(input.digest)
    }
}

#[derive(Deserialize, Debug, Clone)]
#[serde(deny_unknown_fields)]
pub struct EmailQueueInput {
    pub digest: Uuid,
    /// The rendered subject: one line.
    pub subject: String,
    /// The rendered plain-text body.
    pub body: String,
}

impl Validate for EmailQueueInput {
    fn validate(&self) -> Result<(), ActionError> {
        if self.digest.is_nil() {
            return Err(ActionError::Invalid);
        }
        Ok(())
    }
}

/// The queued email digest and, from its schedule row, the company and person it is for.
async fn queued_email(digest: Uuid, tx: &mut Tx<'_>) -> Result<(Uuid, Uuid), ActionError> {
    let row = sqlx::query!(
        "SELECT s.company_id, s.person_id
         FROM reports_digest d JOIN reports_digest_schedule s ON s.id = d.schedule_id
         WHERE d.id=$1 AND s.channel='email' AND d.status='queued'
         FOR UPDATE OF d",
        digest
    )
    .fetch_optional(&mut **tx)
    .await?
    .ok_or(ActionError::NotFound)?;
    Ok((row.company_id, row.person_id))
}

/// Hand one queued email digest to the shared outgoing queue (decision 0045): the rendered
/// subject and body go in as a `rendered` message to the schedule's person, and the digest
/// becomes `handed_over` and remembers the message, all in one transaction. A recipient who
/// is no longer active or has no address, or a digest that is no longer allowed, refuses
/// (`Invalid`) and the digest stays `queued`; the worker then marks it failed. A digest that is no longer `queued` is `NotFound`, so a
/// repeat pass queues nothing. No person can run it, and nothing here talks to the network.
pub struct DigestEmailQueue;

impl Action for DigestEmailQueue {
    const NAME: &'static str = "reports.digest_email_queue";
    const CAPABILITY: &'static str = "reports.view";
    const AUTHORITY: AuthorityKind = AuthorityKind::System;
    const CHANGES_ACCESS: bool = false;
    type Input = EmailQueueInput;
    type Output = Uuid;

    async fn authorize(
        _: &Access,
        input: &EmailQueueInput,
        tx: &mut Tx<'_>,
    ) -> Result<Scope, ActionError> {
        queued_email(input.digest, tx).await?;
        Ok(Scope::Own)
    }

    async fn execute(
        access: &Access,
        input: EmailQueueInput,
        tx: &mut Tx<'_>,
    ) -> Result<(Uuid, Vec<Event>), ActionError> {
        let (company, person) = queued_email(input.digest, tx).await?;
        still_allowed(input.digest, tx).await?;
        let message = outbox::queue_system(
            access,
            tx,
            company,
            person,
            &Template::Rendered {
                subject: input.subject,
                body: input.body,
            },
        )
        .await?;
        sqlx::query!(
            "UPDATE reports_digest SET status='handed_over', outbox_message_id=$2, updated_at=now()
             WHERE id=$1",
            input.digest,
            message
        )
        .execute(&mut **tx)
        .await?;
        Ok((message, Vec::new()))
    }

    fn audit_subject(_: &Access, input: &EmailQueueInput) -> Option<Uuid> {
        Some(input.digest)
    }
}
