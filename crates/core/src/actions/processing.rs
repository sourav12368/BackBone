use super::*;

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProcessingActivityInput {
    pub data_type: String,
    pub name: String,
    pub purpose: String,
    pub lawful_basis: String,
    pub data_subject_categories: Vec<String>,
    pub personal_data_categories: Vec<String>,
    pub recipient_categories: Vec<String>,
    pub transfer_details: Option<String>,
    pub transfer_safeguards: Option<String>,
    pub retention_data_type: Option<String>,
    pub retention_criteria: String,
    pub security_measures: String,
    pub enabled: bool,
}

fn valid_slug(value: &str) -> bool {
    let mut bytes = value.bytes();
    matches!(bytes.next(), Some(b'a'..=b'z'))
        && value.len() <= 64
        && bytes.all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'_')
}

fn valid_text(value: &str, max: usize) -> bool {
    let value = value.trim();
    !value.is_empty() && value.chars().count() <= max
}

fn valid_categories(values: &[String]) -> bool {
    (1..=20).contains(&values.len())
        && values.iter().all(|value| valid_text(value, 120))
}

impl Validate for ProcessingActivityInput {
    fn validate(&self) -> Result<(), ActionError> {
        let lawful_basis = matches!(
            self.lawful_basis.as_str(),
            "consent"
                | "contract"
                | "legal_obligation"
                | "vital_interests"
                | "public_task"
                | "legitimate_interests"
        );
        let transfer_pair = match (&self.transfer_details, &self.transfer_safeguards) {
            (None, None) => true,
            (Some(details), Some(safeguards)) => {
                valid_text(details, 1000) && valid_text(safeguards, 1000)
            }
            _ => false,
        };
        if !valid_slug(&self.data_type)
            || !valid_text(&self.name, 120)
            || !valid_text(&self.purpose, 1000)
            || !lawful_basis
            || !valid_categories(&self.data_subject_categories)
            || !valid_categories(&self.personal_data_categories)
            || !valid_categories(&self.recipient_categories)
            || !transfer_pair
            || self
                .retention_data_type
                .as_deref()
                .is_some_and(|value| !valid_slug(value))
            || !valid_text(&self.retention_criteria, 500)
            || !valid_text(&self.security_measures, 1000)
        {
            return Err(ActionError::Invalid);
        }
        Ok(())
    }
}

#[derive(Debug, Serialize, sqlx::FromRow)]
pub struct ProcessingActivity {
    pub id: String,
    pub data_type: String,
    pub name: String,
    pub purpose: String,
    pub lawful_basis: String,
    pub data_subject_categories: Vec<String>,
    pub personal_data_categories: Vec<String>,
    pub recipient_categories: Vec<String>,
    pub transfer_details: Option<String>,
    pub transfer_safeguards: Option<String>,
    pub retention_data_type: Option<String>,
    pub retention_criteria: String,
    pub security_measures: String,
    pub enabled: bool,
    pub updated_at: String,
}

struct Save;
impl Action for Save {
    const NAME: &'static str = "core.processing_activity_save";
    const CAPABILITY: &'static str = "admin.settings";
    const CHANGES_ACCESS: bool = false;
    type Input = ProcessingActivityInput;
    type Output = ();

    async fn authorize(
        access: &Access,
        _: &ProcessingActivityInput,
        _: &mut Tx<'_>,
    ) -> Result<Scope, ActionError> {
        if access.scope != Scope::All {
            return Err(ActionError::Denied);
        }
        Ok(Scope::All)
    }

    async fn execute(
        access: &Access,
        input: ProcessingActivityInput,
        tx: &mut Tx<'_>,
    ) -> Result<((), Vec<Event>), ActionError> {
        let company_id = sqlx::query_scalar::<_, Uuid>(
            "SELECT company_id FROM person WHERE id=$1 AND status='active'",
        )
        .bind(access.actor)
        .fetch_one(&mut **tx)
        .await?;
        if let Some(data_type) = input.retention_data_type.as_deref() {
            let configured = sqlx::query_scalar::<_, bool>(
                "SELECT EXISTS (SELECT 1 FROM retention_rule WHERE data_type=$1)",
            )
            .bind(data_type)
            .fetch_one(&mut **tx)
            .await?;
            if !configured {
                return Err(ActionError::Invalid);
            }
        }
        let id = sqlx::query_scalar::<_, Uuid>(
            "INSERT INTO processing_activity (
                id,created_by,company_id,data_type,name,purpose,lawful_basis,
                data_subject_categories,personal_data_categories,recipient_categories,
                transfer_details,transfer_safeguards,retention_data_type,
                retention_criteria,security_measures,enabled
             ) VALUES (
                $1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,$12,$13,$14,$15,$16
             )
             ON CONFLICT (company_id,data_type) DO UPDATE SET
                name=EXCLUDED.name,
                purpose=EXCLUDED.purpose,
                lawful_basis=EXCLUDED.lawful_basis,
                data_subject_categories=EXCLUDED.data_subject_categories,
                personal_data_categories=EXCLUDED.personal_data_categories,
                recipient_categories=EXCLUDED.recipient_categories,
                transfer_details=EXCLUDED.transfer_details,
                transfer_safeguards=EXCLUDED.transfer_safeguards,
                retention_data_type=EXCLUDED.retention_data_type,
                retention_criteria=EXCLUDED.retention_criteria,
                security_measures=EXCLUDED.security_measures,
                enabled=EXCLUDED.enabled,
                updated_at=clock_timestamp()
             RETURNING id",
        )
        .bind(Uuid::now_v7())
        .bind(access.actor)
        .bind(company_id)
        .bind(input.data_type)
        .bind(input.name)
        .bind(input.purpose)
        .bind(input.lawful_basis)
        .bind(input.data_subject_categories)
        .bind(input.personal_data_categories)
        .bind(input.recipient_categories)
        .bind(input.transfer_details)
        .bind(input.transfer_safeguards)
        .bind(input.retention_data_type)
        .bind(input.retention_criteria)
        .bind(input.security_measures)
        .bind(input.enabled)
        .fetch_one(&mut **tx)
        .await?;
        Ok((
            (),
            vec![Event {
                kind: "processing.activity_changed",
                subject: id,
            }],
        ))
    }
}

pub async fn save(
    ctx: &Ctx<'_>,
    input: ProcessingActivityInput,
) -> Result<(), ActionError> {
    run::<Save>(ctx, input).await
}

pub async fn list(ctx: &Ctx<'_>) -> Result<Vec<ProcessingActivity>, ActionError> {
    let mut tx = ctx.pool.begin().await?;
    let access = authorize_read(ctx, "core", "admin.settings", &mut tx).await?;
    if access.scope != Scope::All {
        return Err(ActionError::Denied);
    }
    let company_id = sqlx::query_scalar::<_, Uuid>(
        "SELECT company_id FROM person WHERE id=$1 AND status='active'",
    )
    .bind(access.actor)
    .fetch_one(&mut *tx)
    .await?;
    let activities = sqlx::query_as::<_, ProcessingActivity>(
        "SELECT id::text AS id,data_type,name,purpose,lawful_basis,
                data_subject_categories,personal_data_categories,recipient_categories,
                transfer_details,transfer_safeguards,retention_data_type,retention_criteria,
                security_measures,enabled,updated_at::text AS updated_at
         FROM processing_activity
         WHERE company_id=$1
         ORDER BY data_type",
    )
    .bind(company_id)
    .fetch_all(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(activities)
}
