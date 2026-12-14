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
    pub controller_name: String,
    pub controller_contact: String,
    pub privacy_contact: String,
    pub processing_role: String,
    pub subprocessor_categories: Vec<String>,
    pub special_category_data: bool,
    pub special_category_condition: Option<String>,
    pub consent_purpose: Option<String>,
    pub legitimate_interest_reference: Option<String>,
    pub review_interval_days: i32,
    pub mark_reviewed: bool,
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
    (1..=20).contains(&values.len()) && values.iter().all(|value| valid_text(value, 120))
}

fn valid_optional_categories(values: &[String]) -> bool {
    values.len() <= 20 && values.iter().all(|value| valid_text(value, 120))
}

impl ProcessingActivityInput {
    fn normalize(&mut self) {
        self.data_type = self.data_type.trim().to_owned();
        self.name = self.name.trim().to_owned();
        self.purpose = self.purpose.trim().to_owned();
        self.lawful_basis = self.lawful_basis.trim().to_owned();
        self.retention_criteria = self.retention_criteria.trim().to_owned();
        self.security_measures = self.security_measures.trim().to_owned();
        self.controller_name = self.controller_name.trim().to_owned();
        self.controller_contact = self.controller_contact.trim().to_owned();
        self.privacy_contact = self.privacy_contact.trim().to_owned();
        self.processing_role = self.processing_role.trim().to_owned();
        for value in &mut self.data_subject_categories {
            *value = value.trim().to_owned();
        }
        for value in &mut self.personal_data_categories {
            *value = value.trim().to_owned();
        }
        for value in &mut self.recipient_categories {
            *value = value.trim().to_owned();
        }
        for value in &mut self.subprocessor_categories {
            *value = value.trim().to_owned();
        }
        for value in [
            &mut self.transfer_details,
            &mut self.transfer_safeguards,
            &mut self.retention_data_type,
            &mut self.special_category_condition,
            &mut self.consent_purpose,
            &mut self.legitimate_interest_reference,
        ]
        .into_iter()
        .flatten()
        {
            *value = value.trim().to_owned();
        }
    }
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
        let special_category_pair = match (
            self.special_category_data,
            self.special_category_condition.as_deref(),
        ) {
            (false, None) => true,
            (true, Some(condition)) => valid_text(condition, 500),
            _ => false,
        };
        let consent_basis = match (
            self.lawful_basis.as_str(),
            self.consent_purpose.as_deref(),
        ) {
            ("consent", Some(purpose)) => valid_slug(purpose),
            ("consent", None) => false,
            (_, None) => true,
            (_, Some(_)) => false,
        };
        let legitimate_interest_basis = match (
            self.lawful_basis.as_str(),
            self.legitimate_interest_reference.as_deref(),
        ) {
            ("legitimate_interests", Some(reference)) => valid_text(reference, 500),
            ("legitimate_interests", None) => false,
            (_, None) => true,
            (_, Some(_)) => false,
        };

        if !valid_slug(&self.data_type)
            || !valid_text(&self.name, 120)
            || !valid_text(&self.purpose, 1000)
            || !lawful_basis
            || !valid_categories(&self.data_subject_categories)
            || !valid_categories(&self.personal_data_categories)
            || !valid_categories(&self.recipient_categories)
            || !valid_optional_categories(&self.subprocessor_categories)
            || !transfer_pair
            || !special_category_pair
            || !consent_basis
            || !legitimate_interest_basis
            || !matches!(
                self.processing_role.as_str(),
                "controller" | "processor" | "joint_controller"
            )
            || !valid_text(&self.controller_name, 254)
            || !valid_text(&self.controller_contact, 254)
            || !valid_text(&self.privacy_contact, 254)
            || self
                .retention_data_type
                .as_deref()
                .is_some_and(|value| !valid_slug(value))
            || !valid_text(&self.retention_criteria, 500)
            || !valid_text(&self.security_measures, 1000)
            || !(1..=3650).contains(&self.review_interval_days)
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
    pub controller_name: String,
    pub controller_contact: String,
    pub privacy_contact: String,
    pub processing_role: String,
    pub subprocessor_categories: Vec<String>,
    pub special_category_data: bool,
    pub special_category_condition: Option<String>,
    pub consent_purpose: Option<String>,
    pub legitimate_interest_reference: Option<String>,
    pub reviewed_at: Option<String>,
    pub next_review_at: String,
    pub updated_at: String,
}

#[derive(Debug, Serialize, sqlx::FromRow)]
pub struct ProcessingActivityRevision {
    pub revision_no: i32,
    pub created_at: String,
    pub snapshot: String,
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
        mut input: ProcessingActivityInput,
        tx: &mut Tx<'_>,
    ) -> Result<((), Vec<Event>), ActionError> {
        input.normalize();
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
        if let Some(purpose) = input.consent_purpose.as_deref() {
            let configured = sqlx::query_scalar::<_, bool>(
                "SELECT EXISTS (SELECT 1 FROM consent WHERE purpose=$1)",
            )
            .bind(purpose)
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
                retention_criteria,security_measures,enabled,controller_name,
                controller_contact,privacy_contact,processing_role,subprocessor_categories,
                special_category_data,special_category_condition,consent_purpose,
                legitimate_interest_reference,next_review_at,reviewed_at
             ) VALUES (
                $1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,$12,$13,$14,$15,$16,$17,$18,
                $19,$20,$21,$22,$23,$24,$25,CURRENT_DATE + $26::integer,
                CASE WHEN $27 THEN clock_timestamp() ELSE NULL END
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
                controller_name=EXCLUDED.controller_name,
                controller_contact=EXCLUDED.controller_contact,
                privacy_contact=EXCLUDED.privacy_contact,
                processing_role=EXCLUDED.processing_role,
                subprocessor_categories=EXCLUDED.subprocessor_categories,
                special_category_data=EXCLUDED.special_category_data,
                special_category_condition=EXCLUDED.special_category_condition,
                consent_purpose=EXCLUDED.consent_purpose,
                legitimate_interest_reference=EXCLUDED.legitimate_interest_reference,
                next_review_at=EXCLUDED.next_review_at,
                reviewed_at=CASE WHEN $27 THEN clock_timestamp()
                    ELSE processing_activity.reviewed_at END,
                updated_at=clock_timestamp()
             RETURNING id",
        )
        .bind(Uuid::now_v7())
        .bind(access.actor)
        .bind(company_id)
        .bind(&input.data_type)
        .bind(&input.name)
        .bind(&input.purpose)
        .bind(&input.lawful_basis)
        .bind(&input.data_subject_categories)
        .bind(&input.personal_data_categories)
        .bind(&input.recipient_categories)
        .bind(&input.transfer_details)
        .bind(&input.transfer_safeguards)
        .bind(&input.retention_data_type)
        .bind(&input.retention_criteria)
        .bind(&input.security_measures)
        .bind(input.enabled)
        .bind(&input.controller_name)
        .bind(&input.controller_contact)
        .bind(&input.privacy_contact)
        .bind(&input.processing_role)
        .bind(&input.subprocessor_categories)
        .bind(input.special_category_data)
        .bind(&input.special_category_condition)
        .bind(&input.consent_purpose)
        .bind(&input.legitimate_interest_reference)
        .bind(input.review_interval_days)
        .bind(input.mark_reviewed)
        .fetch_one(&mut **tx)
        .await?;

        sqlx::query(
            "INSERT INTO processing_activity_revision
                (id,activity_id,revision_no,created_by,snapshot)
             SELECT $1, pa.id,
                    COALESCE((
                        SELECT MAX(revision_no) + 1
                        FROM processing_activity_revision
                        WHERE activity_id=pa.id
                    ),1),
                    $2,
                    jsonb_build_object(
                        'data_type',pa.data_type,
                        'name',pa.name,
                        'purpose',pa.purpose,
                        'lawful_basis',pa.lawful_basis,
                        'data_subject_categories',pa.data_subject_categories,
                        'personal_data_categories',pa.personal_data_categories,
                        'recipient_categories',pa.recipient_categories,
                        'transfer_details',pa.transfer_details,
                        'transfer_safeguards',pa.transfer_safeguards,
                        'retention_data_type',pa.retention_data_type,
                        'retention_criteria',pa.retention_criteria,
                        'security_measures',pa.security_measures,
                        'enabled',pa.enabled,
                        'controller_name',pa.controller_name,
                        'controller_contact',pa.controller_contact,
                        'privacy_contact',pa.privacy_contact,
                        'processing_role',pa.processing_role,
                        'subprocessor_categories',pa.subprocessor_categories,
                        'special_category_data',pa.special_category_data,
                        'special_category_condition',pa.special_category_condition,
                        'consent_purpose',pa.consent_purpose,
                        'legitimate_interest_reference',pa.legitimate_interest_reference,
                        'reviewed_at',pa.reviewed_at,
                        'next_review_at',pa.next_review_at
                    )
             FROM processing_activity pa
             WHERE pa.id=$3",
        )
        .bind(Uuid::now_v7())
        .bind(access.actor)
        .bind(id)
        .execute(&mut **tx)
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

pub async fn save(ctx: &Ctx<'_>, input: ProcessingActivityInput) -> Result<(), ActionError> {
    run::<Save>(ctx, input).await
}

async fn company_for_read(ctx: &Ctx<'_>, tx: &mut Tx<'_>) -> Result<Uuid, ActionError> {
    let access = authorize_read(ctx, "core", "admin.settings", tx).await?;
    if access.scope != Scope::All {
        return Err(ActionError::Denied);
    }
    Ok(sqlx::query_scalar::<_, Uuid>(
        "SELECT company_id FROM person WHERE id=$1 AND status='active'",
    )
    .bind(access.actor)
    .fetch_one(&mut **tx)
    .await?)
}

pub async fn list(ctx: &Ctx<'_>) -> Result<Vec<ProcessingActivity>, ActionError> {
    let mut tx = ctx.pool.begin().await?;
    let company_id = company_for_read(ctx, &mut tx).await?;
    let activities = sqlx::query_as::<_, ProcessingActivity>(
        "SELECT id::text AS id,data_type,name,purpose,lawful_basis,
                data_subject_categories,personal_data_categories,recipient_categories,
                transfer_details,transfer_safeguards,retention_data_type,retention_criteria,
                security_measures,enabled,controller_name,controller_contact,privacy_contact,
                processing_role,subprocessor_categories,special_category_data,
                special_category_condition,consent_purpose,legitimate_interest_reference,
                reviewed_at::text AS reviewed_at,next_review_at::text AS next_review_at,
                updated_at::text AS updated_at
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

pub async fn history(
    ctx: &Ctx<'_>,
    data_type: &str,
) -> Result<Vec<ProcessingActivityRevision>, ActionError> {
    if !valid_slug(data_type) {
        return Err(ActionError::Invalid);
    }
    let mut tx = ctx.pool.begin().await?;
    let company_id = company_for_read(ctx, &mut tx).await?;
    let revisions = sqlx::query_as::<_, ProcessingActivityRevision>(
        "SELECT r.revision_no,r.created_at::text AS created_at,r.snapshot::text AS snapshot
         FROM processing_activity_revision r
         JOIN processing_activity pa ON pa.id=r.activity_id
         WHERE pa.company_id=$1 AND pa.data_type=$2
         ORDER BY r.revision_no DESC",
    )
    .bind(company_id)
    .bind(data_type)
    .fetch_all(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(revisions)
}

fn csv_field(value: &str) -> String {
    format!("\"{}\"", value.replace('"', "\"\""))
}

fn csv_for(activities: Vec<ProcessingActivity>) -> String {
    let headers = [
        "data_type",
        "name",
        "purpose",
        "lawful_basis",
        "controller_name",
        "controller_contact",
        "privacy_contact",
        "processing_role",
        "data_subject_categories",
        "personal_data_categories",
        "recipient_categories",
        "subprocessor_categories",
        "transfer_details",
        "transfer_safeguards",
        "special_category_data",
        "special_category_condition",
        "consent_purpose",
        "legitimate_interest_reference",
        "retention_data_type",
        "retention_criteria",
        "security_measures",
        "enabled",
        "reviewed_at",
        "next_review_at",
    ];
    let mut output = headers
        .iter()
        .map(|field| csv_field(field))
        .collect::<Vec<_>>()
        .join(",");
    output.push_str("\r\n");
    for item in activities {
        let fields = [
            item.data_type,
            item.name,
            item.purpose,
            item.lawful_basis,
            item.controller_name,
            item.controller_contact,
            item.privacy_contact,
            item.processing_role,
            item.data_subject_categories.join("; "),
            item.personal_data_categories.join("; "),
            item.recipient_categories.join("; "),
            item.subprocessor_categories.join("; "),
            item.transfer_details.unwrap_or_default(),
            item.transfer_safeguards.unwrap_or_default(),
            item.special_category_data.to_string(),
            item.special_category_condition.unwrap_or_default(),
            item.consent_purpose.unwrap_or_default(),
            item.legitimate_interest_reference.unwrap_or_default(),
            item.retention_data_type.unwrap_or_default(),
            item.retention_criteria,
            item.security_measures,
            item.enabled.to_string(),
            item.reviewed_at.unwrap_or_default(),
            item.next_review_at,
        ];
        output.push_str(
            &fields
                .iter()
                .map(|field| csv_field(field))
                .collect::<Vec<_>>()
                .join(","),
        );
        output.push_str("\r\n");
    }
    output
}

struct ExportInput;
impl Validate for ExportInput {
    fn validate(&self) -> Result<(), ActionError> {
        Ok(())
    }
}

struct Export;
impl Action for Export {
    const NAME: &'static str = "core.processing_activity_export";
    const CAPABILITY: &'static str = "admin.settings";
    const CHANGES_ACCESS: bool = false;
    type Input = ExportInput;
    type Output = String;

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
        _: ExportInput,
        tx: &mut Tx<'_>,
    ) -> Result<(String, Vec<Event>), ActionError> {
        let company_id = sqlx::query_scalar::<_, Uuid>(
            "SELECT company_id FROM person WHERE id=$1 AND status='active'",
        )
        .bind(access.actor)
        .fetch_one(&mut **tx)
        .await?;
        let activities = sqlx::query_as::<_, ProcessingActivity>(
            "SELECT id::text AS id,data_type,name,purpose,lawful_basis,
                    data_subject_categories,personal_data_categories,recipient_categories,
                    transfer_details,transfer_safeguards,retention_data_type,retention_criteria,
                    security_measures,enabled,controller_name,controller_contact,privacy_contact,
                    processing_role,subprocessor_categories,special_category_data,
                    special_category_condition,consent_purpose,legitimate_interest_reference,
                    reviewed_at::text AS reviewed_at,next_review_at::text AS next_review_at,
                    updated_at::text AS updated_at
             FROM processing_activity
             WHERE company_id=$1
             ORDER BY data_type",
        )
        .bind(company_id)
        .fetch_all(&mut **tx)
        .await?;
        Ok((csv_for(activities), Vec::new()))
    }
}

pub async fn export_csv(ctx: &Ctx<'_>) -> Result<String, ActionError> {
    run::<Export>(ctx, ExportInput).await
}
