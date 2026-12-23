//! Leads that arrive without a person at the keyboard: a signed web form and Meta lead
//! ads (decision 0043). The request is verified in core, then one action files the lead
//! as the person who connected the source.
use crate::lead::{NewLead, insert_lead};
use crate::pipeline::clean_name;
use backbone_core::actions::intake::{self, FieldKey, claim_delivery};
use backbone_core::actions::{
    Access, Action, ActionError, AuthorityKind, Event, Scope, Tx, Validate,
};
use backbone_core::db::PgPool;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use uuid::Uuid;

use crate::contact;

const DELIVERY_MAX: usize = 200;

/// Where a connected source files its leads. Company-wide scope only.
#[derive(Deserialize, Debug, Clone)]
#[serde(deny_unknown_fields)]
pub struct TargetInput {
    pub intake_source: Uuid,
    pub pipeline: Uuid,
    pub lead_source: Option<Uuid>,
}

impl Validate for TargetInput {
    fn validate(&self) -> Result<(), ActionError> {
        if self.intake_source.is_nil()
            || self.pipeline.is_nil()
            || self.lead_source.is_some_and(|s| s.is_nil())
        {
            return Err(ActionError::Invalid);
        }
        Ok(())
    }
}

pub struct TargetSave;

impl Action for TargetSave {
    const NAME: &'static str = "leads.intake_target_save";
    const CAPABILITY: &'static str = "leads.edit";
    const AUTHORITY: AuthorityKind = AuthorityKind::Session;
    const CHANGES_ACCESS: bool = false;
    type Input = TargetInput;
    type Output = ();

    async fn authorize(
        access: &Access,
        input: &TargetInput,
        tx: &mut Tx<'_>,
    ) -> Result<Scope, ActionError> {
        if access.scope != Scope::All {
            return Err(ActionError::Denied);
        }
        let company = access.company_id(tx).await?;
        sqlx::query_scalar!(
            "SELECT id FROM intake_source WHERE id=$1 AND company_id=$2 AND plugin='leads'
             AND revoked_at IS NULL",
            input.intake_source,
            company
        )
        .fetch_optional(&mut **tx)
        .await?
        .ok_or(ActionError::NotFound)?;
        sqlx::query_scalar!(
            "SELECT id FROM leads_pipeline WHERE id=$1 AND company_id=$2",
            input.pipeline,
            company
        )
        .fetch_optional(&mut **tx)
        .await?
        .ok_or(ActionError::NotFound)?;
        if let Some(source) = input.lead_source {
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
        input: TargetInput,
        tx: &mut Tx<'_>,
    ) -> Result<((), Vec<Event>), ActionError> {
        sqlx::query!(
            "INSERT INTO leads_intake_target (intake_source_id, created_by, pipeline_id, lead_source_id)
             VALUES ($1,$2,$3,$4)
             ON CONFLICT (intake_source_id) DO UPDATE
             SET pipeline_id=EXCLUDED.pipeline_id, lead_source_id=EXCLUDED.lead_source_id, updated_at=now()",
            input.intake_source,
            access.actor,
            input.pipeline,
            input.lead_source
        )
        .execute(&mut **tx)
        .await?;
        Ok((
            (),
            vec![Event {
                kind: "intake_target.saved",
                subject: input.intake_source,
            }],
        ))
    }
}

/// One lead as an outside system hands it over.
#[derive(Deserialize, Debug, Clone)]
#[serde(deny_unknown_fields)]
pub struct IntakeInput {
    /// Unique per delivery from this source. A repeat is acknowledged and changes nothing.
    pub delivery_id: String,
    pub name: String,
    pub email: Option<String>,
    pub phone: Option<String>,
}

impl Validate for IntakeInput {
    fn validate(&self) -> Result<(), ActionError> {
        let email = self.email.as_deref().filter(|t| !t.trim().is_empty());
        let phone = self.phone.as_deref().filter(|t| !t.trim().is_empty());
        if self.delivery_id.is_empty()
            || self.delivery_id.len() > DELIVERY_MAX
            || self.delivery_id.chars().any(char::is_control)
            || clean_name(&self.name).is_err()
            || email.is_some_and(|e| contact::email(e).is_none())
            || phone.is_some_and(|p| contact::phone(p).is_none())
            || (email.is_none() && phone.is_none())
        {
            return Err(ActionError::Invalid);
        }
        Ok(())
    }
}

pub struct Intake;

impl Action for Intake {
    const NAME: &'static str = "leads.intake";
    const CAPABILITY: &'static str = "leads.edit";
    const AUTHORITY: AuthorityKind = AuthorityKind::SignedSource;
    const CHANGES_ACCESS: bool = false;
    type Input = IntakeInput;
    /// The new lead, or `None` when this delivery was handled before.
    type Output = Option<Uuid>;

    async fn authorize(
        access: &Access,
        _input: &IntakeInput,
        tx: &mut Tx<'_>,
    ) -> Result<Scope, ActionError> {
        let source = access.signed_source().ok_or(ActionError::Denied)?;
        // A source nobody has pointed at a pipeline files nothing.
        sqlx::query_scalar!(
            "SELECT intake_source_id FROM leads_intake_target WHERE intake_source_id=$1",
            source
        )
        .fetch_optional(&mut **tx)
        .await?
        .ok_or(ActionError::NotFound)?;
        Ok(access.scope)
    }

    async fn execute(
        access: &Access,
        input: IntakeInput,
        tx: &mut Tx<'_>,
    ) -> Result<(Option<Uuid>, Vec<Event>), ActionError> {
        if !claim_delivery(access, &input.delivery_id, tx).await? {
            return Ok((None, Vec::new()));
        }
        let source = access.signed_source().ok_or(ActionError::Denied)?;
        let company = intake::source_company(access, tx).await?;
        let target = sqlx::query!(
            "SELECT t.pipeline_id, t.lead_source_id FROM leads_intake_target t
             JOIN leads_pipeline p ON p.id=t.pipeline_id
             WHERE t.intake_source_id=$1 AND p.company_id=$2",
            source,
            company
        )
        .fetch_optional(&mut **tx)
        .await?
        .ok_or(ActionError::NotFound)?;
        // Leads go to staff in turn when the connecting person has company-wide scope;
        // otherwise they stay with that person.
        let owner = if access.scope == Scope::All {
            match crate::assign::next_owner(company, target.pipeline_id, tx).await {
                Ok(owner) => owner,
                Err(ActionError::NotFound) => access.actor,
                Err(other) => return Err(other),
            }
        } else {
            access.actor
        };
        let today = access.company_dates(tx).await?.today;
        let email = input.email.as_deref().filter(|t| !t.trim().is_empty());
        let phone = input.phone.as_deref().filter(|t| !t.trim().is_empty());
        let new = NewLead {
            company,
            pipeline: target.pipeline_id,
            source: target.lead_source_id,
            owner,
            name: clean_name(&input.name)?,
            email,
            phone,
            next_follow_up_on: &today,
        };
        let (id, flagged) = insert_lead(access.actor, &new, tx).await?;
        let mut events = vec![Event {
            kind: "lead.created",
            subject: id,
        }];
        if flagged {
            events.push(Event {
                kind: "lead.duplicate_flagged",
                subject: id,
            });
        }
        Ok((Some(id), events))
    }
}

#[derive(Serialize, Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct IntakeReport {
    pub filed: usize,
    /// Deliveries seen before.
    pub repeated: usize,
    /// Deliveries that were understood but could not be filed (for example no way to reach them).
    pub rejected: usize,
}

/// Verify and file one web-form submission. The body is JSON:
/// `{"delivery_id": "...", "name": "...", "email": "...", "phone": "..."}`.
pub async fn file_form(
    pool: &PgPool,
    key: &FieldKey,
    source: Uuid,
    body: &[u8],
    signature: &str,
) -> Result<IntakeReport, ActionError> {
    let verified = intake::verify(pool, key, source, body, signature).await?;
    if verified.kind() != "web_form" {
        return Err(ActionError::Denied);
    }
    let input: IntakeInput = serde_json::from_slice(body).map_err(|_| ActionError::Invalid)?;
    let filed = intake::run_signed::<Intake>(pool, &verified, input).await?;
    Ok(IntakeReport {
        filed: usize::from(filed.is_some()),
        repeated: usize::from(filed.is_none()),
        rejected: 0,
    })
}

/// The fields of a lead fetched from Meta by its id, as the Graph API returns them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FetchedLead {
    pub name: Option<String>,
    pub email: Option<String>,
    pub phone: Option<String>,
}

impl FetchedLead {
    /// Read `{"field_data": [{"name": "email", "values": ["..."]}, ...]}`.
    pub fn from_graph(value: &Value) -> Self {
        let field = |names: &[&str]| {
            value["field_data"].as_array().and_then(|fields| {
                fields.iter().find_map(|f| {
                    let name = f["name"].as_str()?;
                    names
                        .contains(&name)
                        .then(|| f["values"][0].as_str().map(str::to_owned))
                        .flatten()
                })
            })
        };
        Self {
            name: field(&["full_name", "name"]),
            email: field(&["email"]),
            phone: field(&["phone_number", "phone"]),
        }
    }
}

/// Meta lead-ads webhook ids in `{"entry":[{"changes":[{"field":"leadgen","value":{"leadgen_id":"..."}}]}]}`.
fn leadgen_ids(body: &Value) -> Vec<String> {
    body["entry"]
        .as_array()
        .into_iter()
        .flatten()
        .flat_map(|e| e["changes"].as_array().into_iter().flatten())
        .filter(|c| c["field"] == "leadgen")
        .filter_map(|c| c["value"]["leadgen_id"].as_str().map(str::to_owned))
        .collect()
}

/// A Meta delivery that passed its signature check: the ids of the leads it names.
pub struct MetaDelivery {
    verified: intake::Verified,
    pub lead_ids: Vec<String>,
}

/// Verify a Meta webhook delivery and read which leads it names. The delivery carries only
/// lead ids; each lead itself must be read from Meta and filed with [`file_meta_lead`], so
/// nothing a sender writes in the body is filed.
pub async fn read_meta_delivery(
    pool: &PgPool,
    key: &FieldKey,
    source: Uuid,
    body: &[u8],
    signature: &str,
) -> Result<MetaDelivery, ActionError> {
    let verified = intake::verify(pool, key, source, body, signature).await?;
    if verified.kind() != "meta_lead_ads" {
        return Err(ActionError::Denied);
    }
    let parsed: Value = serde_json::from_slice(body).map_err(|_| ActionError::Invalid)?;
    Ok(MetaDelivery {
        verified,
        lead_ids: leadgen_ids(&parsed),
    })
}

/// File one lead of a delivery, given what Meta returned for its id, and count the result.
pub async fn file_meta_lead(
    pool: &PgPool,
    delivery: &MetaDelivery,
    id: String,
    raw: &Value,
    report: &mut IntakeReport,
) -> Result<(), ActionError> {
    let lead = FetchedLead::from_graph(raw);
    let input = IntakeInput {
        delivery_id: id,
        name: lead.name.unwrap_or_default(),
        email: lead.email,
        phone: lead.phone,
    };
    match intake::run_signed::<Intake>(pool, &delivery.verified, input).await {
        Ok(Some(_)) => report.filed += 1,
        Ok(None) => report.repeated += 1,
        Err(ActionError::Invalid) => report.rejected += 1,
        Err(other) => return Err(other),
    }
    Ok(())
}

/// Verify a Meta webhook delivery and file each lead it names. `fetch` asks Meta for a lead
/// by its id. A lead that cannot be fetched is an error so Meta retries.
pub async fn file_meta(
    pool: &PgPool,
    key: &FieldKey,
    source: Uuid,
    body: &[u8],
    signature: &str,
    fetch: impl AsyncFn(String) -> Option<Value>,
) -> Result<IntakeReport, ActionError> {
    let delivery = read_meta_delivery(pool, key, source, body, signature).await?;
    let mut report = IntakeReport::default();
    for id in delivery.lead_ids.clone() {
        let raw = fetch(id.clone()).await.ok_or(ActionError::Storage)?;
        file_meta_lead(pool, &delivery, id, &raw, &mut report).await?;
    }
    Ok(report)
}

#[cfg(test)]
mod tests;
