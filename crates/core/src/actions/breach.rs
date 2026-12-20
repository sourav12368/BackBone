//! The company's personal-data breach register (GDPR Articles 33 and 34).
//!
//! The register records what happened in categories and aggregate counts. It
//! never holds data-subject identifiers: narrative fields are screened and an
//! email address, phone-like number or identifier is refused. Nothing here
//! notifies anyone; the record only says whether the company decided to.
//! Every change appends a revision and one audit entry.

use super::*;

/// The most incidents one register export may hold; a larger register is
/// refused rather than cut, so the file never looks complete when it is not.
pub const REGISTER_ROW_CAP: usize = 5_000;

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FollowUp {
    pub action: String,
    /// `YYYY-MM-DD`.
    pub due_on: String,
    pub done: bool,
}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BreachFields {
    /// When the company became aware, RFC 3339 with an explicit offset.
    pub aware_at: String,
    pub incident_started_at: Option<String>,
    pub incident_ended_at: Option<String>,
    pub title: String,
    pub nature: Vec<String>,
    pub description: String,
    pub systems_affected: Vec<String>,
    pub data_categories: Vec<String>,
    pub approx_data_subjects: Option<i32>,
    pub approx_records: Option<i32>,
    pub likely_consequences: String,
    pub containment: String,
    pub remediation: Option<String>,
    pub processing_role: String,
    pub controller_contact: Option<String>,
    pub privacy_contact: String,
    pub risk_assessment: String,
    pub authority_decision: String,
    pub authority_rationale: Option<String>,
    pub authority_notified_at: Option<String>,
    pub authority_reference: Option<String>,
    pub individuals_decision: String,
    pub individuals_rationale: Option<String>,
    pub individuals_notified_at: Option<String>,
    pub individuals_reference: Option<String>,
    pub status: String,
    pub owner_id: Uuid,
    pub review_due_on: Option<String>,
    pub follow_ups: Vec<FollowUp>,
}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ReviseInput {
    pub id: Uuid,
    pub fields: BreachFields,
}

fn valid_text(value: &str, max: usize) -> bool {
    let value = value.trim();
    !value.is_empty() && value.chars().count() <= max && !names_an_individual(value)
}

fn valid_optional(value: &Option<String>, max: usize) -> bool {
    value.as_deref().is_none_or(|text| valid_text(text, max))
}

fn valid_list(values: &[String], max_count: usize) -> bool {
    (1..=max_count).contains(&values.len()) && values.iter().all(|v| valid_text(v, 120))
}

/// A safety net, not a guarantee: refuse text that carries an email address, a
/// phone-like or account-like number, or a UUID. Those identify one person, and
/// the register may only hold categories and counts.
pub(crate) fn names_an_individual(text: &str) -> bool {
    if text.contains('@') {
        return true;
    }
    let mut digits = 0;
    for c in text.chars() {
        match c {
            '0'..='9' => {
                digits += 1;
                if digits >= 9 {
                    return true;
                }
            }
            ' ' | '-' | '(' | ')' | '+' | '.' if digits > 0 => {}
            _ => digits = 0,
        }
    }
    let bytes = text.as_bytes();
    bytes.windows(36).any(|w| {
        [8, 13, 18, 23].iter().all(|&i| w[i] == b'-')
            && w.iter()
                .enumerate()
                .all(|(i, b)| [8, 13, 18, 23].contains(&i) || b.is_ascii_hexdigit())
    })
}

/// `YYYY-MM-DDTHH:MM:SS[.fraction]` followed by `Z` or `±HH:MM`. The offset is
/// required so the stored instant never depends on a server time zone.
fn rfc3339_shape(value: &str) -> bool {
    let b = value.as_bytes();
    if b.len() < 20 || !value.is_ascii() {
        return false;
    }
    let digit = |i: usize| b[i].is_ascii_digit();
    let head = (0..4).all(digit)
        && b[4] == b'-'
        && (5..7).all(digit)
        && b[7] == b'-'
        && (8..10).all(digit)
        && b[10] == b'T'
        && (11..13).all(digit)
        && b[13] == b':'
        && (14..16).all(digit)
        && b[16] == b':'
        && (17..19).all(digit);
    if !head {
        return false;
    }
    let mut rest = &value[19..];
    if let Some(fraction) = rest.strip_prefix('.') {
        let n = fraction.bytes().take_while(u8::is_ascii_digit).count();
        if !(1..=6).contains(&n) {
            return false;
        }
        rest = &fraction[n..];
    }
    rest == "Z"
        || (rest.len() == 6
            && matches!(rest.as_bytes()[0], b'+' | b'-')
            && rest.as_bytes()[1..3].iter().all(u8::is_ascii_digit)
            && rest.as_bytes()[3] == b':'
            && rest.as_bytes()[4..6].iter().all(u8::is_ascii_digit))
}

fn date_shape(value: &str) -> bool {
    let b = value.as_bytes();
    b.len() == 10
        && b[4] == b'-'
        && b[7] == b'-'
        && b.iter()
            .enumerate()
            .all(|(i, c)| i == 4 || i == 7 || c.is_ascii_digit())
}

fn valid_time(value: &str) -> bool {
    rfc3339_shape(value.trim())
}

fn valid_optional_time(value: &Option<String>) -> bool {
    value.as_deref().is_none_or(valid_time)
}

fn decision(value: &str) -> bool {
    matches!(value, "pending" | "notify" | "no_notify")
}

impl BreachFields {
    fn normalize(&mut self) {
        for value in [
            &mut self.aware_at,
            &mut self.title,
            &mut self.description,
            &mut self.likely_consequences,
            &mut self.containment,
            &mut self.processing_role,
            &mut self.privacy_contact,
            &mut self.risk_assessment,
            &mut self.authority_decision,
            &mut self.individuals_decision,
            &mut self.status,
        ] {
            *value = value.trim().to_owned();
        }
        for list in [
            &mut self.nature,
            &mut self.systems_affected,
            &mut self.data_categories,
        ] {
            for value in list.iter_mut() {
                *value = value.trim().to_owned();
            }
        }
        for value in [
            &mut self.incident_started_at,
            &mut self.incident_ended_at,
            &mut self.remediation,
            &mut self.controller_contact,
            &mut self.authority_rationale,
            &mut self.authority_notified_at,
            &mut self.authority_reference,
            &mut self.individuals_rationale,
            &mut self.individuals_notified_at,
            &mut self.individuals_reference,
            &mut self.review_due_on,
        ]
        .into_iter()
        .flatten()
        {
            *value = value.trim().to_owned();
        }
        for follow_up in &mut self.follow_ups {
            follow_up.action = follow_up.action.trim().to_owned();
            follow_up.due_on = follow_up.due_on.trim().to_owned();
        }
    }
}

impl Validate for BreachFields {
    fn validate(&self) -> Result<(), ActionError> {
        let nature_ok = (1..=3).contains(&self.nature.len())
            && self.nature.iter().enumerate().all(|(i, n)| {
                matches!(n.as_str(), "confidentiality" | "integrity" | "availability")
                    && !self.nature[..i].contains(n)
            });
        // Contacts are company contacts, so an address is expected there; they are
        // checked for length only.
        let contact = |v: &str| !v.trim().is_empty() && v.trim().chars().count() <= 254;
        let controller_ok = match (&self.controller_contact, self.processing_role.as_str()) {
            (Some(c), _) => contact(c),
            (None, "controller") => true,
            (None, _) => false,
        };
        let decided = |d: &str, rationale: &Option<String>| d == "pending" || rationale.is_some();
        let authority_ok = decision(&self.authority_decision)
            && decided(&self.authority_decision, &self.authority_rationale)
            && valid_optional_time(&self.authority_notified_at)
            && (self.authority_notified_at.is_none() || self.authority_decision == "notify")
            && (self.authority_reference.is_none() || self.authority_notified_at.is_some())
            && valid_optional(&self.authority_reference, 120);
        let individuals_ok = decision(&self.individuals_decision)
            && decided(&self.individuals_decision, &self.individuals_rationale)
            && valid_optional_time(&self.individuals_notified_at)
            && (self.individuals_notified_at.is_none() || self.individuals_decision == "notify")
            && (self.individuals_reference.is_none() || self.individuals_notified_at.is_some())
            && valid_optional(&self.individuals_reference, 120);
        let follow_ups_ok = self.follow_ups.len() <= 20
            && self
                .follow_ups
                .iter()
                .all(|f| valid_text(&f.action, 300) && date_shape(&f.due_on));
        if !valid_time(&self.aware_at)
            || !valid_optional_time(&self.incident_started_at)
            || !valid_optional_time(&self.incident_ended_at)
            || !valid_text(&self.title, 120)
            || !nature_ok
            || !valid_text(&self.description, 2000)
            || !valid_list(&self.systems_affected, 20)
            || !valid_list(&self.data_categories, 20)
            || self.approx_data_subjects.is_some_and(|n| n < 0)
            || self.approx_records.is_some_and(|n| n < 0)
            || !valid_text(&self.likely_consequences, 2000)
            || !valid_text(&self.containment, 2000)
            || !valid_optional(&self.remediation, 2000)
            || !matches!(
                self.processing_role.as_str(),
                "controller" | "processor" | "joint_controller"
            )
            || !controller_ok
            || !contact(&self.privacy_contact)
            || !matches!(
                self.risk_assessment.as_str(),
                "unlikely" | "risk" | "high_risk"
            )
            || !authority_ok
            || !valid_optional(&self.authority_rationale, 2000)
            || !individuals_ok
            || !valid_optional(&self.individuals_rationale, 2000)
            || !matches!(self.status.as_str(), "open" | "under_review" | "closed")
            || self
                .review_due_on
                .as_deref()
                .is_some_and(|d| !date_shape(d))
            || !follow_ups_ok
        {
            return Err(ActionError::Invalid);
        }
        Ok(())
    }
}

impl Validate for ReviseInput {
    fn validate(&self) -> Result<(), ActionError> {
        self.fields.validate()
    }
}

#[derive(Debug, Serialize, sqlx::FromRow)]
pub struct BreachIncident {
    pub id: String,
    pub title: String,
    pub status: String,
    pub aware_at_original: String,
    pub aware_at: String,
    pub recorded_at: String,
    /// `aware_at` plus 72 hours: when the authority notification window ends.
    pub review_due_at: String,
    /// The server stored the incident after the 72-hour window had closed.
    pub late_entry: bool,
    pub incident_started_at: Option<String>,
    pub incident_ended_at: Option<String>,
    pub nature: Vec<String>,
    pub description: String,
    pub systems_affected: Vec<String>,
    pub data_categories: Vec<String>,
    pub approx_data_subjects: Option<i32>,
    pub approx_records: Option<i32>,
    pub likely_consequences: String,
    pub containment: String,
    pub remediation: Option<String>,
    pub processing_role: String,
    pub controller_contact: Option<String>,
    pub privacy_contact: String,
    pub risk_assessment: String,
    pub authority_decision: String,
    pub authority_rationale: Option<String>,
    pub authority_notified_at: Option<String>,
    pub authority_reference: Option<String>,
    pub individuals_decision: String,
    pub individuals_rationale: Option<String>,
    pub individuals_notified_at: Option<String>,
    pub individuals_reference: Option<String>,
    pub owner_id: String,
    pub review_due_on: Option<String>,
    pub follow_ups: String,
    pub updated_at: String,
}

#[derive(Debug, Serialize, sqlx::FromRow)]
pub struct BreachRevision {
    pub revision_no: i32,
    pub created_at: String,
    pub snapshot: String,
}

fn follow_ups_json(fields: &BreachFields) -> String {
    let items: Vec<_> = fields
        .follow_ups
        .iter()
        .map(|f| serde_json::json!({"action": f.action, "due_on": f.due_on, "done": f.done}))
        .collect();
    serde_json::Value::Array(items).to_string()
}

/// Refuse an instant or date the database cannot read (for example 2026-02-30).
async fn check_dates(fields: &BreachFields, tx: &mut Tx<'_>) -> Result<(), ActionError> {
    let times = [
        Some(fields.aware_at.as_str()),
        fields.incident_started_at.as_deref(),
        fields.incident_ended_at.as_deref(),
        fields.authority_notified_at.as_deref(),
        fields.individuals_notified_at.as_deref(),
    ];
    let mut dates: Vec<&str> = fields
        .follow_ups
        .iter()
        .map(|f| f.due_on.as_str())
        .collect();
    dates.extend(fields.review_due_on.as_deref());
    for value in times.into_iter().flatten() {
        match sqlx::query("SELECT $1::timestamptz")
            .bind(value)
            .execute(&mut **tx)
            .await
        {
            Ok(_) => {}
            Err(sqlx::Error::Database(e)) if e.code().is_some_and(|c| c.starts_with("22")) => {
                return Err(ActionError::Invalid);
            }
            Err(e) => return Err(e.into()),
        }
    }
    // Awareness cannot be in the future (a few minutes of clock skew are allowed),
    // and an incident cannot end before it starts.
    let in_order = sqlx::query_scalar::<_, bool>(
        "SELECT $1::timestamptz <= clock_timestamp() + interval '5 minutes'
            AND ($2::timestamptz IS NULL OR $3::timestamptz IS NULL OR $2::timestamptz <= $3::timestamptz)",
    )
    .bind(&fields.aware_at)
    .bind(&fields.incident_started_at)
    .bind(&fields.incident_ended_at)
    .fetch_one(&mut **tx)
    .await?;
    if !in_order {
        return Err(ActionError::Invalid);
    }
    for value in dates {
        match sqlx::query("SELECT $1::date")
            .bind(value)
            .execute(&mut **tx)
            .await
        {
            Ok(_) => {}
            Err(sqlx::Error::Database(e)) if e.code().is_some_and(|c| c.starts_with("22")) => {
                return Err(ActionError::Invalid);
            }
            Err(e) => return Err(e.into()),
        }
    }
    Ok(())
}

async fn actor_company(actor: Uuid, tx: &mut Tx<'_>) -> Result<Uuid, ActionError> {
    Ok(sqlx::query_scalar::<_, Uuid>(
        "SELECT company_id FROM person WHERE id=$1 AND status='active'",
    )
    .bind(actor)
    .fetch_one(&mut **tx)
    .await?)
}

/// The owner must be an active person of the same company.
async fn check_owner(company: Uuid, owner: Uuid, tx: &mut Tx<'_>) -> Result<(), ActionError> {
    let ok = sqlx::query_scalar::<_, bool>(
        "SELECT EXISTS (SELECT 1 FROM person WHERE id=$1 AND company_id=$2 AND status='active')",
    )
    .bind(owner)
    .bind(company)
    .fetch_one(&mut **tx)
    .await?;
    if ok {
        Ok(())
    } else {
        Err(ActionError::Invalid)
    }
}

async fn snapshot_revision(id: Uuid, actor: Uuid, tx: &mut Tx<'_>) -> Result<(), ActionError> {
    sqlx::query(
        "INSERT INTO breach_incident_revision (id,incident_id,revision_no,created_by,snapshot)
         SELECT $1, b.id,
                COALESCE((SELECT MAX(revision_no)+1 FROM breach_incident_revision
                          WHERE incident_id=b.id),1),
                $2,
                to_jsonb(b) - ARRAY['id','created_at','updated_at','created_by','company_id']::text[]
         FROM breach_incident b WHERE b.id=$3",
    )
    .bind(Uuid::now_v7())
    .bind(actor)
    .bind(id)
    .execute(&mut **tx)
    .await?;
    Ok(())
}

struct Record;
impl Action for Record {
    const NAME: &'static str = "core.breach_record";
    const CAPABILITY: &'static str = "admin.settings";
    const AUTHORITY: AuthorityKind = AuthorityKind::Session;
    const CHANGES_ACCESS: bool = false;
    type Input = BreachFields;
    type Output = String;

    async fn authorize(
        access: &Access,
        _: &BreachFields,
        _: &mut Tx<'_>,
    ) -> Result<Scope, ActionError> {
        if access.scope != Scope::All {
            return Err(ActionError::Denied);
        }
        Ok(Scope::All)
    }

    async fn execute(
        access: &Access,
        mut fields: BreachFields,
        tx: &mut Tx<'_>,
    ) -> Result<(String, Vec<Event>), ActionError> {
        fields.normalize();
        fields.validate()?;
        check_dates(&fields, tx).await?;
        let company = actor_company(access.actor, tx).await?;
        check_owner(company, fields.owner_id, tx).await?;
        let id = Uuid::now_v7();
        insert(id, access.actor, company, &fields, tx).await?;
        snapshot_revision(id, access.actor, tx).await?;
        Ok((
            id.to_string(),
            vec![Event {
                kind: "breach.recorded",
                subject: id,
            }],
        ))
    }
}

async fn insert(
    id: Uuid,
    actor: Uuid,
    company: Uuid,
    f: &BreachFields,
    tx: &mut Tx<'_>,
) -> Result<(), ActionError> {
    sqlx::query(
        "INSERT INTO breach_incident (
            id,created_by,company_id,aware_at_original,aware_at,incident_started_at,
            incident_ended_at,title,nature,description,systems_affected,data_categories,
            approx_data_subjects,approx_records,likely_consequences,containment,remediation,
            processing_role,controller_contact,privacy_contact,risk_assessment,
            authority_decision,authority_rationale,authority_notified_at,authority_reference,
            individuals_decision,individuals_rationale,individuals_notified_at,
            individuals_reference,status,owner_id,review_due_on,follow_ups
         ) VALUES (
            $1,$2,$3,$4::timestamptz,$4::timestamptz,$5::timestamptz,$6::timestamptz,$7,$8,$9,$10,
            $11,$12,$13,$14,$15,$16,$17,$18,$19,$20,$21,$22,$23::timestamptz,$24,$25,$26,
            $27::timestamptz,$28,$29,$30,$31::date,$32::jsonb
         )",
    )
    .bind(id)
    .bind(actor)
    .bind(company)
    .bind(&f.aware_at)
    .bind(&f.incident_started_at)
    .bind(&f.incident_ended_at)
    .bind(&f.title)
    .bind(&f.nature)
    .bind(&f.description)
    .bind(&f.systems_affected)
    .bind(&f.data_categories)
    .bind(f.approx_data_subjects)
    .bind(f.approx_records)
    .bind(&f.likely_consequences)
    .bind(&f.containment)
    .bind(&f.remediation)
    .bind(&f.processing_role)
    .bind(&f.controller_contact)
    .bind(&f.privacy_contact)
    .bind(&f.risk_assessment)
    .bind(&f.authority_decision)
    .bind(&f.authority_rationale)
    .bind(&f.authority_notified_at)
    .bind(&f.authority_reference)
    .bind(&f.individuals_decision)
    .bind(&f.individuals_rationale)
    .bind(&f.individuals_notified_at)
    .bind(&f.individuals_reference)
    .bind(&f.status)
    .bind(f.owner_id)
    .bind(&f.review_due_on)
    .bind(follow_ups_json(f))
    .execute(&mut **tx)
    .await?;
    Ok(())
}

struct Revise;
impl Action for Revise {
    const NAME: &'static str = "core.breach_revise";
    const CAPABILITY: &'static str = "admin.settings";
    const AUTHORITY: AuthorityKind = AuthorityKind::Session;
    const CHANGES_ACCESS: bool = false;
    type Input = ReviseInput;
    type Output = ();

    async fn authorize(
        access: &Access,
        _: &ReviseInput,
        _: &mut Tx<'_>,
    ) -> Result<Scope, ActionError> {
        if access.scope != Scope::All {
            return Err(ActionError::Denied);
        }
        Ok(Scope::All)
    }

    async fn execute(
        access: &Access,
        mut input: ReviseInput,
        tx: &mut Tx<'_>,
    ) -> Result<((), Vec<Event>), ActionError> {
        input.fields.normalize();
        input.fields.validate()?;
        check_dates(&input.fields, tx).await?;
        let company = actor_company(access.actor, tx).await?;
        // A record of another company looks the same as one that does not exist.
        let current = sqlx::query_scalar::<_, bool>(
            "SELECT aware_at = $3::timestamptz FROM breach_incident
             WHERE id=$1 AND company_id=$2 FOR UPDATE",
        )
        .bind(input.id)
        .bind(company)
        .bind(&input.fields.aware_at)
        .fetch_optional(&mut **tx)
        .await?
        .ok_or(ActionError::NotFound)?;
        check_owner(company, input.fields.owner_id, tx).await?;
        let f = &input.fields;
        sqlx::query(
            "UPDATE breach_incident SET
                aware_at=$2::timestamptz,incident_started_at=$3::timestamptz,
                incident_ended_at=$4::timestamptz,title=$5,nature=$6,description=$7,
                systems_affected=$8,data_categories=$9,approx_data_subjects=$10,
                approx_records=$11,likely_consequences=$12,containment=$13,remediation=$14,
                processing_role=$15,controller_contact=$16,privacy_contact=$17,
                risk_assessment=$18,authority_decision=$19,authority_rationale=$20,
                authority_notified_at=$21::timestamptz,authority_reference=$22,
                individuals_decision=$23,individuals_rationale=$24,
                individuals_notified_at=$25::timestamptz,individuals_reference=$26,
                status=$27,owner_id=$28,review_due_on=$29::date,follow_ups=$30::jsonb,
                updated_at=clock_timestamp()
             WHERE id=$1",
        )
        .bind(input.id)
        .bind(&f.aware_at)
        .bind(&f.incident_started_at)
        .bind(&f.incident_ended_at)
        .bind(&f.title)
        .bind(&f.nature)
        .bind(&f.description)
        .bind(&f.systems_affected)
        .bind(&f.data_categories)
        .bind(f.approx_data_subjects)
        .bind(f.approx_records)
        .bind(&f.likely_consequences)
        .bind(&f.containment)
        .bind(&f.remediation)
        .bind(&f.processing_role)
        .bind(&f.controller_contact)
        .bind(&f.privacy_contact)
        .bind(&f.risk_assessment)
        .bind(&f.authority_decision)
        .bind(&f.authority_rationale)
        .bind(&f.authority_notified_at)
        .bind(&f.authority_reference)
        .bind(&f.individuals_decision)
        .bind(&f.individuals_rationale)
        .bind(&f.individuals_notified_at)
        .bind(&f.individuals_reference)
        .bind(&f.status)
        .bind(f.owner_id)
        .bind(&f.review_due_on)
        .bind(follow_ups_json(f))
        .execute(&mut **tx)
        .await?;
        snapshot_revision(input.id, access.actor, tx).await?;
        let mut events = vec![Event {
            kind: "breach.revised",
            subject: input.id,
        }];
        if !current {
            // The original awareness time stays on the record; the correction is its own event.
            events.push(Event {
                kind: "breach.awareness_corrected",
                subject: input.id,
            });
        }
        Ok(((), events))
    }
}

pub async fn record(ctx: &Ctx<'_>, fields: BreachFields) -> Result<String, ActionError> {
    run::<Record>(ctx, fields).await
}

pub async fn revise(ctx: &Ctx<'_>, input: ReviseInput) -> Result<(), ActionError> {
    run::<Revise>(ctx, input).await
}

async fn company_for_read(ctx: &Ctx<'_>, tx: &mut Tx<'_>) -> Result<Uuid, ActionError> {
    let access = authorize_read(ctx, "core", "admin.settings", tx).await?;
    if access.scope != Scope::All {
        return Err(ActionError::Denied);
    }
    actor_company(access.actor, tx).await
}

async fn list_for_company(
    company: Uuid,
    tx: &mut Tx<'_>,
) -> Result<Vec<BreachIncident>, ActionError> {
    Ok(sqlx::query_as::<_, BreachIncident>(
        "SELECT * FROM breach_incident_read WHERE company_id=$1
         ORDER BY sort_at DESC, id DESC LIMIT $2",
    )
    .bind(company)
    .bind(REGISTER_ROW_CAP as i64 + 1)
    .fetch_all(&mut **tx)
    .await?)
}

pub async fn list(ctx: &Ctx<'_>) -> Result<Vec<BreachIncident>, ActionError> {
    let mut tx = ctx.pool.begin().await?;
    let company = company_for_read(ctx, &mut tx).await?;
    let rows = list_for_company(company, &mut tx).await?;
    tx.commit().await?;
    Ok(rows)
}

pub async fn history(ctx: &Ctx<'_>, id: Uuid) -> Result<Vec<BreachRevision>, ActionError> {
    let mut tx = ctx.pool.begin().await?;
    let company = company_for_read(ctx, &mut tx).await?;
    let revisions = sqlx::query_as::<_, BreachRevision>(
        "SELECT r.revision_no,
                to_char(r.created_at AT TIME ZONE 'UTC','YYYY-MM-DD\"T\"HH24:MI:SS\"Z\"') AS created_at,
                r.snapshot::text AS snapshot
         FROM breach_incident_revision r
         JOIN breach_incident b ON b.id=r.incident_id
         WHERE b.company_id=$1 AND b.id=$2
         ORDER BY r.revision_no DESC",
    )
    .bind(company)
    .bind(id)
    .fetch_all(&mut *tx)
    .await?;
    tx.commit().await?;
    if revisions.is_empty() {
        return Err(ActionError::NotFound);
    }
    Ok(revisions)
}

pub(crate) fn follow_ups_text(json: &str) -> String {
    let Ok(serde_json::Value::Array(items)) = serde_json::from_str(json) else {
        return String::new();
    };
    items
        .iter()
        .map(|item| {
            let text = |key: &str| item[key].as_str().unwrap_or_default().to_owned();
            let state = if item["done"].as_bool().unwrap_or(false) {
                "done"
            } else {
                "open"
            };
            format!("{} (due {}, {state})", text("action"), text("due_on"))
        })
        .collect::<Vec<_>>()
        .join("; ")
}

fn csv_for(incidents: Vec<BreachIncident>) -> String {
    let mut output = crate::csv::row([
        "id",
        "title",
        "status",
        "aware_at_original",
        "aware_at",
        "recorded_at",
        "review_due_at",
        "late_entry",
        "incident_started_at",
        "incident_ended_at",
        "nature",
        "description",
        "systems_affected",
        "data_categories",
        "approx_data_subjects",
        "approx_records",
        "likely_consequences",
        "containment",
        "remediation",
        "processing_role",
        "controller_contact",
        "privacy_contact",
        "risk_assessment",
        "authority_decision",
        "authority_rationale",
        "authority_notified_at",
        "authority_reference",
        "individuals_decision",
        "individuals_rationale",
        "individuals_notified_at",
        "individuals_reference",
        "review_due_on",
        "follow_ups",
    ]);
    for b in incidents {
        let count = |n: Option<i32>| n.map(|n| n.to_string()).unwrap_or_default();
        output.push_str(&crate::csv::row([
            b.id,
            b.title,
            b.status,
            b.aware_at_original,
            b.aware_at,
            b.recorded_at,
            b.review_due_at,
            b.late_entry.to_string(),
            b.incident_started_at.unwrap_or_default(),
            b.incident_ended_at.unwrap_or_default(),
            b.nature.join("; "),
            b.description,
            b.systems_affected.join("; "),
            b.data_categories.join("; "),
            count(b.approx_data_subjects),
            count(b.approx_records),
            b.likely_consequences,
            b.containment,
            b.remediation.unwrap_or_default(),
            b.processing_role,
            b.controller_contact.unwrap_or_default(),
            b.privacy_contact,
            b.risk_assessment,
            b.authority_decision,
            b.authority_rationale.unwrap_or_default(),
            b.authority_notified_at.unwrap_or_default(),
            b.authority_reference.unwrap_or_default(),
            b.individuals_decision,
            b.individuals_rationale.unwrap_or_default(),
            b.individuals_notified_at.unwrap_or_default(),
            b.individuals_reference.unwrap_or_default(),
            b.review_due_on.unwrap_or_default(),
            follow_ups_text(&b.follow_ups),
        ]));
    }
    output
}

fn pdf_render_slots() -> &'static std::sync::Arc<tokio::sync::Semaphore> {
    static SLOTS: std::sync::OnceLock<std::sync::Arc<tokio::sync::Semaphore>> =
        std::sync::OnceLock::new();
    SLOTS.get_or_init(|| std::sync::Arc::new(tokio::sync::Semaphore::new(4)))
}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct ExportInput {
    company_id: Uuid,
    row_count: i32,
}

impl Validate for ExportInput {
    fn validate(&self) -> Result<(), ActionError> {
        if self.row_count < 0 {
            return Err(ActionError::Invalid);
        }
        Ok(())
    }
}

struct Export;
impl Action for Export {
    const NAME: &'static str = "core.breach_export";
    const CAPABILITY: &'static str = "admin.settings";
    const AUTHORITY: AuthorityKind = AuthorityKind::Session;
    const CHANGES_ACCESS: bool = false;
    type Input = ExportInput;
    type Output = ();

    async fn authorize(
        access: &Access,
        _: &ExportInput,
        _: &mut Tx<'_>,
    ) -> Result<Scope, ActionError> {
        if access.scope != Scope::All {
            return Err(ActionError::Denied);
        }
        Ok(Scope::All)
    }

    async fn execute(
        access: &Access,
        input: ExportInput,
        tx: &mut Tx<'_>,
    ) -> Result<((), Vec<Event>), ActionError> {
        let current_company = actor_company(access.actor, tx).await?;
        if current_company != input.company_id {
            return Err(ActionError::Denied);
        }
        Ok(((), Vec::new()))
    }
}

struct ExportSnapshot {
    company_id: Uuid,
    incidents: Vec<BreachIncident>,
    company_name: String,
    accent_colour: Option<String>,
    generated_at: String,
}

async fn authorize_export_read(ctx: &Ctx<'_>) -> Result<Uuid, ActionError> {
    let mut tx = ctx.pool.begin().await?;
    let company_id = company_for_read(ctx, &mut tx).await?;
    tx.commit().await?;
    Ok(company_id)
}

async fn load_for_export(ctx: &Ctx<'_>) -> Result<ExportSnapshot, ActionError> {
    let mut tx = ctx.pool.begin().await?;
    let company_id = company_for_read(ctx, &mut tx).await?;
    let incidents = list_for_company(company_id, &mut tx).await?;
    if incidents.len() > REGISTER_ROW_CAP {
        return Err(ActionError::TooLarge);
    }
    let (company_name, accent_colour, generated_at): (String, Option<String>, String) =
        sqlx::query_as(
            "SELECT COALESCE(bo.display_name, c.name),
                    bo.accent_colour,
                    to_char(clock_timestamp() AT TIME ZONE 'UTC', 'YYYY-MM-DD\"T\"HH24:MI:SS\"Z\"')
             FROM company c
             LEFT JOIN brand_override bo ON bo.company_id = c.id
             WHERE c.id = $1",
        )
        .bind(company_id)
        .fetch_one(&mut *tx)
        .await?;
    tx.commit().await?;
    Ok(ExportSnapshot {
        company_id,
        incidents,
        company_name,
        accent_colour,
        generated_at,
    })
}

/// The accountability record as CSV. Nothing is sent to anyone.
pub async fn export_csv(ctx: &Ctx<'_>) -> Result<String, ActionError> {
    let snapshot = load_for_export(ctx).await?;
    let row_count = i32::try_from(snapshot.incidents.len()).map_err(|_| ActionError::Invalid)?;
    let csv = csv_for(snapshot.incidents);
    run::<Export>(
        ctx,
        ExportInput {
            company_id: snapshot.company_id,
            row_count,
        },
    )
    .await?;
    Ok(csv)
}

/// The accountability record as a locally rendered PDF. Nothing is sent to anyone.
pub async fn export_pdf(ctx: &Ctx<'_>, kit: &crate::brand::Kit) -> Result<Vec<u8>, ActionError> {
    export_pdf_with_limits(
        ctx,
        kit,
        super::breach_pdf::MAX_PDF_PAGES,
        super::breach_pdf::MAX_PDF_BYTES,
    )
    .await
}

pub(crate) async fn export_pdf_with_limits(
    ctx: &Ctx<'_>,
    kit: &crate::brand::Kit,
    max_pages: usize,
    max_bytes: usize,
) -> Result<Vec<u8>, ActionError> {
    export_pdf_inner(
        ctx,
        kit,
        pdf_render_slots(),
        max_pages,
        max_bytes,
        #[cfg(test)]
        None,
    )
    .await
}

#[cfg(test)]
pub(crate) async fn export_pdf_with_semaphore(
    ctx: &Ctx<'_>,
    kit: &crate::brand::Kit,
    slots: &std::sync::Arc<tokio::sync::Semaphore>,
    before_render: Option<Box<dyn FnOnce() + Send>>,
) -> Result<Vec<u8>, ActionError> {
    export_pdf_inner(
        ctx,
        kit,
        slots,
        super::breach_pdf::MAX_PDF_PAGES,
        super::breach_pdf::MAX_PDF_BYTES,
        before_render,
    )
    .await
}

async fn export_pdf_inner(
    ctx: &Ctx<'_>,
    kit: &crate::brand::Kit,
    slots: &std::sync::Arc<tokio::sync::Semaphore>,
    max_pages: usize,
    max_bytes: usize,
    #[cfg(test)] before_render: Option<Box<dyn FnOnce() + Send>>,
) -> Result<Vec<u8>, ActionError> {
    // Refuse unauthorized callers before waiting on or holding render capacity.
    authorize_export_read(ctx).await?;
    // Hold the render permit across both record materialization and blocking PDF
    // generation, moving ownership into `spawn_blocking` so future cancellation
    // cannot release capacity while blocking work is still running.
    let permit = std::sync::Arc::clone(slots)
        .acquire_owned()
        .await
        .map_err(|_| ActionError::Storage)?;
    let snapshot = load_for_export(ctx).await?;
    let display_name = if snapshot.company_name.trim().is_empty() {
        kit.effective_name(None).to_owned()
    } else {
        snapshot.company_name
    };
    let row_count = i32::try_from(snapshot.incidents.len()).map_err(|_| ActionError::Invalid)?;
    let labels = super::breach_pdf::PdfLabels::from_kit(
        kit,
        &snapshot.generated_at,
        snapshot.incidents.len(),
    )?;
    let palette = kit
        .print_palette(snapshot.accent_colour.as_deref())
        .or_else(|_| kit.print_palette(None))
        .map_err(|_| ActionError::Storage)?;
    let job = super::breach_pdf::RenderJob {
        company_name: display_name,
        incidents: snapshot.incidents,
        labels,
        palette,
        max_pages,
        max_bytes,
    };
    let pdf = tokio::task::spawn_blocking(move || {
        let _permit = permit;
        #[cfg(test)]
        if let Some(hook) = before_render {
            hook();
        }
        super::breach_pdf::render_job(job)
    })
    .await
    .map_err(|_| ActionError::Storage)??;

    // Record the export only after rendering succeeds, re-checking live
    // authorization and source company before releasing bytes.
    run::<Export>(
        ctx,
        ExportInput {
            company_id: snapshot.company_id,
            row_count,
        },
    )
    .await?;
    Ok(pdf)
}

#[cfg(test)]
pub(crate) async fn verify_export_action(
    ctx: &Ctx<'_>,
    company_id: Uuid,
    row_count: i32,
) -> Result<(), ActionError> {
    run::<Export>(
        ctx,
        ExportInput {
            company_id,
            row_count,
        },
    )
    .await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn individual_identifiers_are_refused_but_counts_and_dates_pass() {
        for refused in [
            "emailed jo.bloggs@example.com by mistake",
            "call 07700 900123 about it",
            "account 12345678901",
            "user 0190c3f2-7a4e-7c1a-9d3e-5b6f7a8b9c0d was affected",
        ] {
            assert!(names_an_individual(refused), "{refused}");
        }
        for allowed in [
            "about 1,200,000 customer records, 2026-12-20",
            "payroll spreadsheet sent to the wrong team",
            "12 employees in 3 offices",
        ] {
            assert!(!names_an_individual(allowed), "{allowed}");
        }
    }

    #[test]
    fn instants_need_an_explicit_offset() {
        assert!(rfc3339_shape("2026-12-20T06:45:00Z"));
        assert!(rfc3339_shape("2026-12-20T06:45:00.123+05:30"));
        assert!(!rfc3339_shape("2026-12-20T06:45:00"));
        assert!(!rfc3339_shape("2026-12-20 06:45:00Z"));
        assert!(!rfc3339_shape("20 December 2026"));
    }
}
