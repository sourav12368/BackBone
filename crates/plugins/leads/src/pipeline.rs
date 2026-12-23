//! Pipelines and the stages a client names. Stages are configuration, so only a caller
//! with company-wide scope may change them.
use backbone_core::actions::{
    Access, Action, ActionError, AuthorityKind, Event, Scope, Tx, Validate,
};
use serde::Deserialize;
use uuid::Uuid;

const NAME_MAX: usize = 60;
const STAGES_MAX: usize = 20;

#[derive(Deserialize, Debug, Clone, Copy, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum StageKind {
    Open,
    Won,
    Lost,
}

impl StageKind {
    pub(crate) fn name(self) -> &'static str {
        match self {
            Self::Open => "open",
            Self::Won => "won",
            Self::Lost => "lost",
        }
    }
}

#[derive(Deserialize, Debug, Clone)]
#[serde(deny_unknown_fields)]
pub struct StageInput {
    /// `Some` keeps (and renames) an existing stage; `None` adds one.
    pub id: Option<Uuid>,
    pub name: String,
    pub kind: StageKind,
}

#[derive(Deserialize, Debug, Clone)]
#[serde(deny_unknown_fields)]
pub struct PipelineInput {
    /// `None` creates a pipeline; `Some` edits that one.
    pub id: Option<Uuid>,
    pub name: String,
    /// In display order. Replaces the current stages.
    pub stages: Vec<StageInput>,
}

pub(crate) fn clean_name(text: &str) -> Result<&str, ActionError> {
    let name = text.trim();
    if name.is_empty() || name.chars().count() > NAME_MAX || name.chars().any(char::is_control) {
        return Err(ActionError::Invalid);
    }
    Ok(name)
}

impl Validate for PipelineInput {
    fn validate(&self) -> Result<(), ActionError> {
        clean_name(&self.name)?;
        if self.stages.is_empty() || self.stages.len() > STAGES_MAX {
            return Err(ActionError::Invalid);
        }
        let mut names = Vec::new();
        for stage in &self.stages {
            names.push(clean_name(&stage.name)?.to_lowercase());
            if stage.id.is_some_and(|id| id.is_nil()) {
                return Err(ActionError::Invalid);
            }
        }
        names.sort();
        if names.windows(2).any(|w| w[0] == w[1]) {
            return Err(ActionError::Invalid);
        }
        // A pipeline needs somewhere for a lead to start and an end for each way it can finish.
        let has = |k: StageKind| self.stages.iter().any(|s| s.kind == k);
        if self.stages[0].kind != StageKind::Open || !has(StageKind::Won) || !has(StageKind::Lost) {
            return Err(ActionError::Invalid);
        }
        Ok(())
    }
}

pub struct Save;

impl Action for Save {
    const NAME: &'static str = "leads.pipeline_save";
    const CAPABILITY: &'static str = "leads.edit";
    const AUTHORITY: AuthorityKind = AuthorityKind::Session;
    const CHANGES_ACCESS: bool = false;
    type Input = PipelineInput;
    type Output = Uuid;

    async fn authorize(
        access: &Access,
        input: &PipelineInput,
        tx: &mut Tx<'_>,
    ) -> Result<Scope, ActionError> {
        if access.scope != Scope::All {
            return Err(ActionError::Denied);
        }
        let company = access.company_id(tx).await?;
        if let Some(id) = input.id {
            sqlx::query_scalar!(
                "SELECT id FROM leads_pipeline WHERE id=$1 AND company_id=$2 FOR UPDATE",
                id,
                company
            )
            .fetch_optional(&mut **tx)
            .await?
            .ok_or(ActionError::NotFound)?;
            let ids: Vec<Uuid> = input.stages.iter().filter_map(|s| s.id).collect();
            let known = sqlx::query_scalar!(
                r#"SELECT count(*) AS "n!" FROM leads_stage WHERE pipeline_id=$1 AND id = ANY($2)"#,
                id,
                &ids
            )
            .fetch_one(&mut **tx)
            .await?;
            if usize::try_from(known).ok() != Some(ids.len()) {
                return Err(ActionError::NotFound);
            }
        }
        Ok(access.scope)
    }

    async fn execute(
        access: &Access,
        input: PipelineInput,
        tx: &mut Tx<'_>,
    ) -> Result<(Uuid, Vec<Event>), ActionError> {
        let company = access.company_id(tx).await?;
        let name = clean_name(&input.name)?;
        let id = input.id.unwrap_or_else(Uuid::now_v7);
        let clash = sqlx::query_scalar!(
            r#"SELECT EXISTS(SELECT 1 FROM leads_pipeline
               WHERE company_id=$1 AND lower(name)=lower($2) AND id<>$3) AS "e!""#,
            company,
            name,
            id
        )
        .fetch_one(&mut **tx)
        .await?;
        if clash {
            return Err(ActionError::Conflict);
        }
        if input.id.is_some() {
            sqlx::query!(
                "UPDATE leads_pipeline SET name=$1, updated_at=now() WHERE id=$2",
                name,
                id
            )
            .execute(&mut **tx)
            .await?;
        } else {
            sqlx::query!(
                "INSERT INTO leads_pipeline (id, created_by, company_id, name) VALUES ($1,$2,$3,$4)",
                id,
                access.actor,
                company,
                name
            )
            .execute(&mut **tx)
            .await?;
        }
        // Stages that are no longer listed go; a stage that still holds leads cannot.
        let keep: Vec<Uuid> = input.stages.iter().filter_map(|s| s.id).collect();
        let held = sqlx::query_scalar!(
            r#"SELECT EXISTS(SELECT 1 FROM leads_lead
               WHERE pipeline_id=$1 AND stage_id <> ALL($2)) AS "e!""#,
            id,
            &keep
        )
        .fetch_one(&mut **tx)
        .await?;
        if held {
            return Err(ActionError::Conflict);
        }
        sqlx::query!(
            "DELETE FROM leads_stage WHERE pipeline_id=$1 AND id <> ALL($2)",
            id,
            &keep
        )
        .execute(&mut **tx)
        .await?;
        for (i, stage) in input.stages.iter().enumerate() {
            let position = i32::try_from(i + 1).map_err(|_| ActionError::Invalid)?;
            let stage_name = clean_name(&stage.name)?;
            if let Some(stage_id) = stage.id {
                sqlx::query!(
                    "UPDATE leads_stage SET name=$1, kind=$2, position=$3, updated_at=now() WHERE id=$4",
                    stage_name,
                    stage.kind.name(),
                    position,
                    stage_id
                )
                .execute(&mut **tx)
                .await?;
            } else {
                sqlx::query!(
                    "INSERT INTO leads_stage (id, created_by, pipeline_id, name, position, kind)
                     VALUES ($1,$2,$3,$4,$5,$6)",
                    Uuid::now_v7(),
                    access.actor,
                    id,
                    stage_name,
                    position,
                    stage.kind.name()
                )
                .execute(&mut **tx)
                .await?;
            }
        }
        let kind = if input.id.is_some() {
            "pipeline.updated"
        } else {
            "pipeline.created"
        };
        Ok((id, vec![Event { kind, subject: id }]))
    }
}

#[cfg(test)]
mod tests;
