//! The company's DPIA register (GDPR Article 35): a screening record linked to a
//! processing activity and, when screening says one is required, the assessment
//! and the decision. Narrative fields describe processing in categories and
//! refuse individual identifiers. Every change appends a revision and one audit
//! entry. Nothing is sent to anyone.

use super::breach::names_an_individual;
use super::*;

/// The most records one register export may hold; larger is refused, never cut.
pub const REGISTER_ROW_CAP: usize = 5_000;

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DpiaFields {
    /// `data_type` of the processing activity this record is about.
    pub activity_data_type: String,
    pub title: String,
    pub triggers_considered: Vec<String>,
    pub triggers_present: Vec<String>,
    pub screening_outcome: String,
    pub screening_rationale: String,
    pub purpose: Option<String>,
    pub necessity_proportionality: Option<String>,
    pub data_flows: Option<String>,
    pub risks_to_individuals: Option<String>,
    pub mitigations: Option<String>,
    pub residual_risk: Option<String>,
    pub dpo_consulted: bool,
    pub dpo_advice: Option<String>,
    pub decision: String,
    pub decision_rationale: Option<String>,
    /// Stamp the caller and the server time as the approval. Left false, any
    /// earlier approval is cleared: a changed record needs approving again.
    pub approve: bool,
    pub owner_id: Uuid,
    /// `YYYY-MM-DD`.
    pub review_due_on: String,
    pub status: String,
}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ReviseInput {
    pub id: Uuid,
    pub fields: DpiaFields,
}

fn slug(value: &str) -> bool {
    let mut bytes = value.bytes();
    matches!(bytes.next(), Some(b'a'..=b'z'))
        && value.len() <= 64
        && bytes.all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
}

fn text(value: &str, max: usize) -> bool {
    let value = value.trim();
    !value.is_empty() && value.chars().count() <= max && !names_an_individual(value)
}

fn optional(value: &Option<String>, max: usize) -> bool {
    value.as_deref().is_none_or(|v| text(v, max))
}

fn categories(values: &[String], min: usize) -> bool {
    (min..=20).contains(&values.len()) && values.iter().all(|v| text(v, 120))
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

impl DpiaFields {
    fn normalize(&mut self) {
        for v in [
            &mut self.activity_data_type,
            &mut self.title,
            &mut self.screening_outcome,
            &mut self.screening_rationale,
            &mut self.decision,
            &mut self.review_due_on,
            &mut self.status,
        ] {
            *v = v.trim().to_owned();
        }
        for list in [&mut self.triggers_considered, &mut self.triggers_present] {
            for v in list.iter_mut() {
                *v = v.trim().to_owned();
            }
        }
        for v in [
            &mut self.purpose,
            &mut self.necessity_proportionality,
            &mut self.data_flows,
            &mut self.risks_to_individuals,
            &mut self.mitigations,
            &mut self.residual_risk,
            &mut self.dpo_advice,
            &mut self.decision_rationale,
        ]
        .into_iter()
        .flatten()
        {
            *v = v.trim().to_owned();
        }
    }

    fn assessment_complete(&self) -> bool {
        self.purpose.is_some()
            && self.necessity_proportionality.is_some()
            && self.data_flows.is_some()
            && self.risks_to_individuals.is_some()
            && self.mitigations.is_some()
            && self.residual_risk.is_some()
    }

    fn assessment_empty(&self) -> bool {
        self.purpose.is_none()
            && self.necessity_proportionality.is_none()
            && self.data_flows.is_none()
            && self.risks_to_individuals.is_none()
            && self.mitigations.is_none()
            && self.residual_risk.is_none()
    }
}

impl Validate for DpiaFields {
    fn validate(&self) -> Result<(), ActionError> {
        let required = self.screening_outcome == "dpia_required";
        let decided = self.decision != "pending";
        let present_in_considered = self
            .triggers_present
            .iter()
            .all(|t| self.triggers_considered.contains(t));
        let screening_ok = matches!(
            self.screening_outcome.as_str(),
            "dpia_required" | "not_required"
        ) && present_in_considered
            && (self.triggers_present.is_empty() || required);
        let assessment_ok = if required {
            !decided || self.assessment_complete()
        } else {
            self.assessment_empty()
        };
        let residual_ok = self
            .residual_risk
            .as_deref()
            .is_none_or(|r| matches!(r, "low" | "medium" | "high"));
        // High residual risk cannot simply proceed.
        let proceed_ok =
            !(self.decision == "proceed" && self.residual_risk.as_deref() == Some("high"));
        let decision_ok = matches!(
            self.decision.as_str(),
            "pending" | "proceed" | "revise" | "prior_consultation"
        ) && (!decided || self.decision_rationale.is_some())
            && (!self.approve || decided)
            && proceed_ok;
        if !slug(&self.activity_data_type)
            || !text(&self.title, 120)
            || !categories(&self.triggers_considered, 1)
            || !categories(&self.triggers_present, 0)
            || !screening_ok
            || !text(&self.screening_rationale, 2000)
            || !optional(&self.purpose, 2000)
            || !optional(&self.necessity_proportionality, 2000)
            || !optional(&self.data_flows, 2000)
            || !optional(&self.risks_to_individuals, 2000)
            || !optional(&self.mitigations, 2000)
            || !residual_ok
            || !assessment_ok
            || !optional(&self.dpo_advice, 2000)
            || (self.dpo_advice.is_some() && !self.dpo_consulted)
            || !optional(&self.decision_rationale, 2000)
            || !decision_ok
            || !date_shape(&self.review_due_on)
            || !matches!(
                self.status.as_str(),
                "screening" | "in_assessment" | "decided" | "closed"
            )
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
pub struct DpiaRecord {
    pub id: String,
    pub activity_data_type: String,
    pub activity_name: String,
    pub title: String,
    pub triggers_considered: Vec<String>,
    pub triggers_present: Vec<String>,
    pub screening_outcome: String,
    pub screening_rationale: String,
    pub purpose: Option<String>,
    pub necessity_proportionality: Option<String>,
    pub data_flows: Option<String>,
    pub risks_to_individuals: Option<String>,
    pub mitigations: Option<String>,
    pub residual_risk: Option<String>,
    pub dpo_consulted: bool,
    pub dpo_advice: Option<String>,
    pub decision: String,
    pub decision_rationale: Option<String>,
    pub approved_by: Option<String>,
    pub approved_at: Option<String>,
    pub owner_id: String,
    pub review_due_on: String,
    pub status: String,
    pub recorded_at: String,
    pub updated_at: String,
}

#[derive(Debug, Serialize, sqlx::FromRow)]
pub struct DpiaRevision {
    pub revision_no: i32,
    pub created_at: String,
    pub snapshot: String,
}

async fn actor_company(actor: Uuid, tx: &mut Tx<'_>) -> Result<Uuid, ActionError> {
    Ok(sqlx::query_scalar::<_, Uuid>(
        "SELECT company_id FROM person WHERE id=$1 AND status='active'",
    )
    .bind(actor)
    .fetch_one(&mut **tx)
    .await?)
}

/// The linked activity and the owner must both belong to the caller's company.
async fn resolve(company: Uuid, f: &DpiaFields, tx: &mut Tx<'_>) -> Result<Uuid, ActionError> {
    let activity = sqlx::query_scalar::<_, Uuid>(
        "SELECT id FROM processing_activity WHERE company_id=$1 AND data_type=$2",
    )
    .bind(company)
    .bind(&f.activity_data_type)
    .fetch_optional(&mut **tx)
    .await?
    .ok_or(ActionError::Invalid)?;
    let owner_ok = sqlx::query_scalar::<_, bool>(
        "SELECT EXISTS (SELECT 1 FROM person WHERE id=$1 AND company_id=$2 AND status='active')",
    )
    .bind(f.owner_id)
    .bind(company)
    .fetch_one(&mut **tx)
    .await?;
    let date_ok = sqlx::query("SELECT $1::date")
        .bind(&f.review_due_on)
        .execute(&mut **tx)
        .await
        .is_ok();
    if !owner_ok || !date_ok {
        return Err(ActionError::Invalid);
    }
    Ok(activity)
}

async fn snapshot(id: Uuid, actor: Uuid, tx: &mut Tx<'_>) -> Result<(), ActionError> {
    sqlx::query(
        "INSERT INTO dpia_record_revision (id,dpia_id,revision_no,created_by,snapshot)
         SELECT $1, d.id,
                COALESCE((SELECT MAX(revision_no)+1 FROM dpia_record_revision WHERE dpia_id=d.id),1),
                $2,
                to_jsonb(d) - ARRAY['id','created_at','updated_at','created_by','company_id']::text[]
         FROM dpia_record d WHERE d.id=$3",
    )
    .bind(Uuid::now_v7())
    .bind(actor)
    .bind(id)
    .execute(&mut **tx)
    .await?;
    Ok(())
}

fn scope_all(access: &Access) -> Result<Scope, ActionError> {
    if access.scope == Scope::All {
        Ok(Scope::All)
    } else {
        Err(ActionError::Denied)
    }
}

struct Record;
impl Action for Record {
    const NAME: &'static str = "core.dpia_record";
    const CAPABILITY: &'static str = "admin.settings";
    const AUTHORITY: AuthorityKind = AuthorityKind::Session;
    const CHANGES_ACCESS: bool = false;
    type Input = DpiaFields;
    type Output = String;

    async fn authorize(a: &Access, _: &DpiaFields, _: &mut Tx<'_>) -> Result<Scope, ActionError> {
        scope_all(a)
    }

    async fn execute(
        access: &Access,
        mut f: DpiaFields,
        tx: &mut Tx<'_>,
    ) -> Result<(String, Vec<Event>), ActionError> {
        f.normalize();
        f.validate()?;
        let company = actor_company(access.actor, tx).await?;
        let activity = resolve(company, &f, tx).await?;
        let id = Uuid::now_v7();
        sqlx::query(
            "INSERT INTO dpia_record (
                id,created_by,company_id,activity_id,title,triggers_considered,triggers_present,
                screening_outcome,screening_rationale,purpose,necessity_proportionality,
                data_flows,risks_to_individuals,mitigations,residual_risk,dpo_consulted,
                dpo_advice,decision,decision_rationale,approved_by,approved_at,owner_id,
                review_due_on,status
             ) VALUES (
                $1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,$12,$13,$14,$15,$16,$17,$18,$19,
                CASE WHEN $20 THEN $2 END, CASE WHEN $20 THEN clock_timestamp() END,
                $21,$22::date,$23
             )",
        )
        .bind(id)
        .bind(access.actor)
        .bind(company)
        .bind(activity)
        .bind(&f.title)
        .bind(&f.triggers_considered)
        .bind(&f.triggers_present)
        .bind(&f.screening_outcome)
        .bind(&f.screening_rationale)
        .bind(&f.purpose)
        .bind(&f.necessity_proportionality)
        .bind(&f.data_flows)
        .bind(&f.risks_to_individuals)
        .bind(&f.mitigations)
        .bind(&f.residual_risk)
        .bind(f.dpo_consulted)
        .bind(&f.dpo_advice)
        .bind(&f.decision)
        .bind(&f.decision_rationale)
        .bind(f.approve)
        .bind(f.owner_id)
        .bind(&f.review_due_on)
        .bind(&f.status)
        .execute(&mut **tx)
        .await?;
        snapshot(id, access.actor, tx).await?;
        Ok((
            id.to_string(),
            vec![Event {
                kind: "dpia.recorded",
                subject: id,
            }],
        ))
    }
}

struct Revise;
impl Action for Revise {
    const NAME: &'static str = "core.dpia_revise";
    const CAPABILITY: &'static str = "admin.settings";
    const AUTHORITY: AuthorityKind = AuthorityKind::Session;
    const CHANGES_ACCESS: bool = false;
    type Input = ReviseInput;
    type Output = ();

    async fn authorize(a: &Access, _: &ReviseInput, _: &mut Tx<'_>) -> Result<Scope, ActionError> {
        scope_all(a)
    }

    async fn execute(
        access: &Access,
        mut input: ReviseInput,
        tx: &mut Tx<'_>,
    ) -> Result<((), Vec<Event>), ActionError> {
        input.fields.normalize();
        input.fields.validate()?;
        let company = actor_company(access.actor, tx).await?;
        // A record of another company looks the same as one that does not exist.
        sqlx::query_scalar::<_, Uuid>(
            "SELECT id FROM dpia_record WHERE id=$1 AND company_id=$2 FOR UPDATE",
        )
        .bind(input.id)
        .bind(company)
        .fetch_optional(&mut **tx)
        .await?
        .ok_or(ActionError::NotFound)?;
        let f = &input.fields;
        let activity = resolve(company, f, tx).await?;
        sqlx::query(
            "UPDATE dpia_record SET
                activity_id=$2,title=$3,triggers_considered=$4,triggers_present=$5,
                screening_outcome=$6,screening_rationale=$7,purpose=$8,
                necessity_proportionality=$9,data_flows=$10,risks_to_individuals=$11,
                mitigations=$12,residual_risk=$13,dpo_consulted=$14,dpo_advice=$15,
                decision=$16,decision_rationale=$17,
                approved_by=CASE WHEN $18 THEN $19 END,
                approved_at=CASE WHEN $18 THEN clock_timestamp() END,
                owner_id=$20,review_due_on=$21::date,status=$22,updated_at=clock_timestamp()
             WHERE id=$1",
        )
        .bind(input.id)
        .bind(activity)
        .bind(&f.title)
        .bind(&f.triggers_considered)
        .bind(&f.triggers_present)
        .bind(&f.screening_outcome)
        .bind(&f.screening_rationale)
        .bind(&f.purpose)
        .bind(&f.necessity_proportionality)
        .bind(&f.data_flows)
        .bind(&f.risks_to_individuals)
        .bind(&f.mitigations)
        .bind(&f.residual_risk)
        .bind(f.dpo_consulted)
        .bind(&f.dpo_advice)
        .bind(&f.decision)
        .bind(&f.decision_rationale)
        .bind(f.approve)
        .bind(access.actor)
        .bind(f.owner_id)
        .bind(&f.review_due_on)
        .bind(&f.status)
        .execute(&mut **tx)
        .await?;
        snapshot(input.id, access.actor, tx).await?;
        Ok((
            (),
            vec![Event {
                kind: "dpia.revised",
                subject: input.id,
            }],
        ))
    }
}

pub async fn record(ctx: &Ctx<'_>, fields: DpiaFields) -> Result<String, ActionError> {
    run::<Record>(ctx, fields).await
}

pub async fn revise(ctx: &Ctx<'_>, input: ReviseInput) -> Result<(), ActionError> {
    run::<Revise>(ctx, input).await
}

async fn company_for_read(ctx: &Ctx<'_>, tx: &mut Tx<'_>) -> Result<Uuid, ActionError> {
    let access = authorize_read(ctx, "core", "admin.settings", tx).await?;
    scope_all(&access)?;
    actor_company(access.actor, tx).await
}

pub async fn list(ctx: &Ctx<'_>) -> Result<Vec<DpiaRecord>, ActionError> {
    let mut tx = ctx.pool.begin().await?;
    let company = company_for_read(ctx, &mut tx).await?;
    let rows = sqlx::query_as::<_, DpiaRecord>(
        "SELECT * FROM dpia_record_read WHERE company_id=$1 ORDER BY sort_at DESC, id DESC LIMIT $2",
    )
    .bind(company)
    .bind(REGISTER_ROW_CAP as i64 + 1)
    .fetch_all(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(rows)
}

pub async fn history(ctx: &Ctx<'_>, id: Uuid) -> Result<Vec<DpiaRevision>, ActionError> {
    let mut tx = ctx.pool.begin().await?;
    let company = company_for_read(ctx, &mut tx).await?;
    let rows = sqlx::query_as::<_, DpiaRevision>(
        "SELECT r.revision_no,
                to_char(r.created_at AT TIME ZONE 'UTC','YYYY-MM-DD\"T\"HH24:MI:SS\"Z\"') AS created_at,
                r.snapshot::text AS snapshot
         FROM dpia_record_revision r JOIN dpia_record d ON d.id=r.dpia_id
         WHERE d.company_id=$1 AND d.id=$2 ORDER BY r.revision_no DESC",
    )
    .bind(company)
    .bind(id)
    .fetch_all(&mut *tx)
    .await?;
    tx.commit().await?;
    if rows.is_empty() {
        return Err(ActionError::NotFound);
    }
    Ok(rows)
}

fn csv_for(records: Vec<DpiaRecord>) -> String {
    let mut out = crate::csv::row([
        "id",
        "activity",
        "title",
        "status",
        "triggers_considered",
        "triggers_present",
        "screening_outcome",
        "screening_rationale",
        "purpose",
        "necessity_proportionality",
        "data_flows",
        "risks_to_individuals",
        "mitigations",
        "residual_risk",
        "dpo_consulted",
        "dpo_advice",
        "decision",
        "decision_rationale",
        "approved_by",
        "approved_at",
        "owner_id",
        "review_due_on",
        "recorded_at",
    ]);
    for d in records {
        out.push_str(&crate::csv::row([
            d.id,
            d.activity_data_type,
            d.title,
            d.status,
            d.triggers_considered.join("; "),
            d.triggers_present.join("; "),
            d.screening_outcome,
            d.screening_rationale,
            d.purpose.unwrap_or_default(),
            d.necessity_proportionality.unwrap_or_default(),
            d.data_flows.unwrap_or_default(),
            d.risks_to_individuals.unwrap_or_default(),
            d.mitigations.unwrap_or_default(),
            d.residual_risk.unwrap_or_default(),
            d.dpo_consulted.to_string(),
            d.dpo_advice.unwrap_or_default(),
            d.decision,
            d.decision_rationale.unwrap_or_default(),
            d.approved_by.unwrap_or_default(),
            d.approved_at.unwrap_or_default(),
            d.owner_id,
            d.review_due_on,
            d.recorded_at,
        ]));
    }
    out
}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct ExportInput {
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
    const NAME: &'static str = "core.dpia_export";
    const CAPABILITY: &'static str = "admin.settings";
    const AUTHORITY: AuthorityKind = AuthorityKind::Session;
    const CHANGES_ACCESS: bool = false;
    type Input = ExportInput;
    type Output = ();

    async fn authorize(a: &Access, _: &ExportInput, _: &mut Tx<'_>) -> Result<Scope, ActionError> {
        scope_all(a)
    }

    async fn execute(
        _: &Access,
        _: ExportInput,
        _: &mut Tx<'_>,
    ) -> Result<((), Vec<Event>), ActionError> {
        Ok(((), Vec::new()))
    }
}

/// The DPIA register as CSV. Nothing is sent to anyone.
pub async fn export_csv(ctx: &Ctx<'_>) -> Result<String, ActionError> {
    let records = list(ctx).await?;
    if records.len() > REGISTER_ROW_CAP {
        return Err(ActionError::TooLarge);
    }
    let row_count = i32::try_from(records.len()).map_err(|_| ActionError::Invalid)?;
    run::<Export>(ctx, ExportInput { row_count }).await?;
    Ok(csv_for(records))
}
