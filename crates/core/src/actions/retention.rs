use super::*;

/// The closed set of data types a retention rule may cover.
///
/// The database keeps `data_type` as text because `processing_activity` links to
/// it by slug; this enum is the authority on what a rule may name, so a typo
/// cannot invent a category and save it. A new category is a code change plus a
/// migration for the seeded rule, never a free-text value.
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Deserialize, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum DataType {
    StaffAccounts,
    Sessions,
    PasswordResetCodes,
    AuditLog,
    PersonalDataExports,
    ConsentRecords,
    ErasureRecords,
    ProcessingRegister,
    IntakeDeliveries,
    FinanceInvoices,
    FinanceEmailAddresses,
    FinanceUnusedCustomers,
    FinanceDrafts,
    PayrollRuns,
    PayrollExports,
}

impl DataType {
    /// Every data type, in the order the screens list them.
    pub const ALL: [Self; 15] = [
        Self::StaffAccounts,
        Self::Sessions,
        Self::PasswordResetCodes,
        Self::AuditLog,
        Self::PersonalDataExports,
        Self::ConsentRecords,
        Self::ErasureRecords,
        Self::ProcessingRegister,
        Self::IntakeDeliveries,
        Self::FinanceInvoices,
        Self::FinanceEmailAddresses,
        Self::FinanceUnusedCustomers,
        Self::FinanceDrafts,
        Self::PayrollRuns,
        Self::PayrollExports,
    ];

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::StaffAccounts => "staff_accounts",
            Self::Sessions => "sessions",
            Self::PasswordResetCodes => "password_reset_codes",
            Self::AuditLog => "audit_log",
            Self::PersonalDataExports => "personal_data_exports",
            Self::ConsentRecords => "consent_records",
            Self::ErasureRecords => "erasure_records",
            Self::ProcessingRegister => "processing_register",
            Self::IntakeDeliveries => "intake_deliveries",
            Self::FinanceInvoices => "finance_invoices",
            Self::FinanceEmailAddresses => "finance_email_addresses",
            Self::FinanceUnusedCustomers => "finance_unused_customers",
            Self::FinanceDrafts => "finance_drafts",
            Self::PayrollRuns => "payroll_runs",
            Self::PayrollExports => "payroll_exports",
        }
    }

    /// A period to show next to the rule as a suggestion, in days. It is never saved or
    /// applied by itself: a rule stays out of force until someone saves a period.
    pub const fn suggested_days(self) -> Option<i32> {
        match self {
            // Six years: the usual record-keeping period for tax records. The owner or their
            // accountant must confirm it; it is a suggestion only.
            Self::FinanceInvoices | Self::PayrollRuns => Some(2192),
            Self::FinanceEmailAddresses => Some(2192),
            Self::FinanceUnusedCustomers | Self::FinanceDrafts => Some(730),
            Self::PayrollExports => Some(365),
            _ => None,
        }
    }

    pub fn from_slug(slug: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|kind| kind.as_str() == slug)
    }
}

impl TryFrom<&str> for DataType {
    type Error = ActionError;

    fn try_from(slug: &str) -> Result<Self, Self::Error> {
        Self::from_slug(slug).ok_or(ActionError::Invalid)
    }
}

impl std::fmt::Display for DataType {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(self.as_str())
    }
}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RetentionInput {
    /// A value outside [`DataType`] fails to deserialize, before any write.
    pub data_type: DataType,
    pub retention_days: i32,
    /// Whether the rule is in force. Not "delete now": saving never deletes.
    pub in_force: bool,
    pub justification: String,
}

impl Validate for RetentionInput {
    fn validate(&self) -> Result<(), ActionError> {
        if !(1..=36500).contains(&self.retention_days)
            || !(3..=500).contains(&self.justification.trim().chars().count())
        {
            return Err(ActionError::Invalid);
        }
        Ok(())
    }
}

#[derive(Debug, Serialize)]
pub struct RetentionRule {
    pub id: String,
    pub data_type: DataType,
    pub retention_days: i32,
    pub in_force: bool,
    pub updated_at: String,
}

#[derive(sqlx::FromRow)]
struct RuleRow {
    id: String,
    data_type: String,
    retention_days: i32,
    in_force: bool,
    updated_at: String,
}

impl TryFrom<RuleRow> for RetentionRule {
    type Error = ActionError;

    fn try_from(row: RuleRow) -> Result<Self, Self::Error> {
        let data_type = DataType::try_from(row.data_type.as_str())
            // A stored type outside the closed set is a data problem to fix,
            // not a user error: the previous release accepted free-text slugs.
            .map_err(|_| ActionError::Storage)?;
        Ok(Self {
            id: row.id,
            data_type,
            retention_days: row.retention_days,
            in_force: row.in_force,
            updated_at: row.updated_at,
        })
    }
}

/// One saved change to a rule. Revisions are append-only; a correction is a new
/// revision with its own justification.
#[derive(Debug, Serialize, sqlx::FromRow)]
pub struct RetentionRevision {
    pub revision_no: i32,
    pub retention_days: i32,
    pub in_force: bool,
    pub justification: String,
    pub created_at: String,
}

struct Save;
impl Action for Save {
    const NAME: &'static str = "core.retention_save";
    const CAPABILITY: &'static str = "admin.settings";
    const AUTHORITY: AuthorityKind = AuthorityKind::Session;
    const CHANGES_ACCESS: bool = false;
    type Input = RetentionInput;
    type Output = ();

    async fn authorize(
        access: &Access,
        _: &RetentionInput,
        _: &mut Tx<'_>,
    ) -> Result<Scope, ActionError> {
        if access.scope != Scope::All {
            return Err(ActionError::Denied);
        }
        Ok(Scope::All)
    }

    async fn execute(
        access: &Access,
        input: RetentionInput,
        tx: &mut Tx<'_>,
    ) -> Result<((), Vec<Event>), ActionError> {
        let id = sqlx::query_scalar::<_, Uuid>(
            "INSERT INTO retention_rule (id,created_by,data_type,retention_days,in_force,enabled)
             VALUES ($1,$2,$3,$4,$5,$5)
             ON CONFLICT (data_type) DO UPDATE
                 SET retention_days=EXCLUDED.retention_days,
                     in_force=EXCLUDED.in_force,
                     enabled=EXCLUDED.enabled,
                     updated_at=clock_timestamp()
             RETURNING id",
        )
        .bind(Uuid::now_v7())
        .bind(access.actor)
        .bind(input.data_type.as_str())
        .bind(input.retention_days)
        .bind(input.in_force)
        .fetch_one(&mut **tx)
        .await?;
        // The rule row is locked by the upsert, so revision numbers for one data
        // type are serialised without another lock.
        sqlx::query(
            "INSERT INTO retention_rule_revision
                 (id,created_by,data_type,retention_days,in_force,justification,revision_no)
             SELECT $1,$2,$3,$4,$5,$6,COALESCE(MAX(revision_no),0)+1
             FROM retention_rule_revision WHERE data_type=$3",
        )
        .bind(Uuid::now_v7())
        .bind(access.actor)
        .bind(input.data_type.as_str())
        .bind(input.retention_days)
        .bind(input.in_force)
        .bind(input.justification.trim())
        .execute(&mut **tx)
        .await?;
        Ok((
            (),
            vec![Event {
                kind: "retention.changed",
                subject: id,
            }],
        ))
    }
}

pub async fn save(ctx: &Ctx<'_>, input: RetentionInput) -> Result<(), ActionError> {
    run::<Save>(ctx, input).await
}

/// The period of a rule that is in force, in days. A rule that is not in force, or does not
/// exist, is a `Conflict`: nothing may be erased under a period nobody has saved. Plugins
/// call this inside their own erase action before they remove anything.
pub async fn in_force_days(tx: &mut Tx<'_>, data_type: DataType) -> Result<i32, ActionError> {
    sqlx::query_scalar::<_, i32>(
        "SELECT retention_days FROM retention_rule WHERE data_type = $1 AND in_force FOR SHARE",
    )
    .bind(data_type.as_str())
    .fetch_optional(&mut **tx)
    .await?
    .ok_or(ActionError::Conflict)
}

pub async fn list(ctx: &Ctx<'_>) -> Result<Vec<RetentionRule>, ActionError> {
    let mut tx = ctx.pool.begin().await?;
    let access = authorize_read(ctx, "core", "admin.settings", &mut tx).await?;
    if access.scope != Scope::All {
        return Err(ActionError::Denied);
    }
    let rows = sqlx::query_as::<_, RuleRow>(
        "SELECT id::text AS id,data_type,retention_days,in_force,updated_at::text AS updated_at
         FROM retention_rule ORDER BY data_type",
    )
    .fetch_all(&mut *tx)
    .await?;
    let rules = rows
        .into_iter()
        .map(RetentionRule::try_from)
        .collect::<Result<Vec<_>, _>>()?;
    tx.commit().await?;
    Ok(rules)
}

/// The saved history of one data type's rule, newest first.
pub async fn history(
    ctx: &Ctx<'_>,
    data_type: DataType,
) -> Result<Vec<RetentionRevision>, ActionError> {
    let mut tx = ctx.pool.begin().await?;
    let access = authorize_read(ctx, "core", "admin.settings", &mut tx).await?;
    if access.scope != Scope::All {
        return Err(ActionError::Denied);
    }
    let revisions = sqlx::query_as::<_, RetentionRevision>(
        "SELECT revision_no,retention_days,in_force,justification,
                created_at::text AS created_at
         FROM retention_rule_revision WHERE data_type=$1
         ORDER BY revision_no DESC",
    )
    .bind(data_type.as_str())
    .fetch_all(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(revisions)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde::de::{IntoDeserializer, value::Error};

    #[test]
    fn data_types_round_trip_and_unknown_slugs_are_refused() {
        for kind in DataType::ALL {
            assert_eq!(DataType::from_slug(kind.as_str()), Some(kind));
            assert_eq!(DataType::try_from(kind.as_str()), Ok(kind));
        }
        assert_eq!(DataType::try_from("payroll"), Err(ActionError::Invalid));
        assert_eq!(
            DataType::try_from("Staff Accounts"),
            Err(ActionError::Invalid)
        );
    }

    #[test]
    fn suggestions_are_only_for_records_a_period_could_apply_to() {
        assert_eq!(DataType::FinanceInvoices.suggested_days(), Some(2192));
        assert_eq!(DataType::PayrollRuns.suggested_days(), Some(2192));
        assert_eq!(DataType::Sessions.suggested_days(), None);
        for kind in DataType::ALL {
            if let Some(days) = kind.suggested_days() {
                assert!((1..=36500).contains(&days), "{kind}");
            }
        }
    }

    #[test]
    fn a_data_type_outside_the_set_fails_to_deserialize() {
        let known: Result<DataType, Error> =
            serde::Deserialize::deserialize("sessions".into_deserializer());
        assert!(known.is_ok());
        let unknown: Result<DataType, Error> =
            serde::Deserialize::deserialize("payroll".into_deserializer());
        assert!(unknown.is_err());
    }

    #[test]
    fn a_rule_needs_a_days_value_and_a_justification() {
        let input = |retention_days, justification: &str| RetentionInput {
            data_type: DataType::Sessions,
            retention_days,
            in_force: true,
            justification: justification.to_owned(),
        };
        assert_eq!(
            input(0, "Annual review").validate(),
            Err(ActionError::Invalid)
        );
        assert_eq!(input(90, "  ").validate(), Err(ActionError::Invalid));
        assert_eq!(input(90, "Annual review").validate(), Ok(()));
    }
}
