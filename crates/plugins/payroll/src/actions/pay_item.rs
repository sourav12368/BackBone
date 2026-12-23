//! Pay items: named formulas, validated with the formula parser when they are saved.
use super::*;
use crate::calc::SALARY;
use crate::formula::Formula;

#[derive(Deserialize, Debug, Clone, Copy, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    Earning,
    Deduction,
}

impl Kind {
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Kind::Earning => "earning",
            Kind::Deduction => "deduction",
        }
    }
}

#[derive(Deserialize, Debug, Clone)]
#[serde(deny_unknown_fields)]
pub struct PayItemInput {
    /// `None` adds a new item at the end; `Some` edits that item (its name never changes).
    pub id: Option<Uuid>,
    /// The variable later formulas use to read this item's result, e.g. `overtime`.
    pub name: String,
    pub label: String,
    pub kind: Kind,
    pub formula: String,
    pub active: bool,
}

impl Validate for PayItemInput {
    fn validate(&self) -> Result<(), ActionError> {
        if self.id.is_some_and(|id| id.is_nil())
            || !name_ok(&self.name)
            || self.name == SALARY
            || !line_ok(&self.label, 80)
            || Formula::parse(&self.formula).is_err()
        {
            return Err(ActionError::Invalid);
        }
        Ok(())
    }
}

pub struct Save;

impl Action for Save {
    const NAME: &'static str = "payroll.pay_item_save";
    const CAPABILITY: &'static str = "payroll.setup";
    const AUTHORITY: AuthorityKind = AuthorityKind::Session;
    const CHANGES_ACCESS: bool = false;
    type Input = PayItemInput;
    type Output = Uuid;

    async fn authorize(
        access: &Access,
        _input: &PayItemInput,
        tx: &mut Tx<'_>,
    ) -> Result<Scope, ActionError> {
        actor_company(access.actor, tx).await?;
        Ok(Scope::All)
    }

    async fn execute(
        access: &Access,
        input: PayItemInput,
        tx: &mut Tx<'_>,
    ) -> Result<(Uuid, Vec<Event>), ActionError> {
        let company = actor_company(access.actor, tx).await?;
        // One writer at a time per company keeps positions and names consistent.
        sqlx::query!(
            "SELECT 1 AS locked FROM company WHERE id=$1 FOR UPDATE",
            company
        )
        .fetch_one(&mut **tx)
        .await?;
        let name = input.name.trim();
        let label = input.label.trim();
        let formula = Formula::parse(&input.formula).map_err(|_| ActionError::Invalid)?;
        let own = match input.id {
            Some(id) => {
                let row = sqlx::query!(
                    "SELECT name, position FROM payroll_pay_item WHERE id=$1 AND company_id=$2",
                    id,
                    company
                )
                .fetch_optional(&mut **tx)
                .await?
                .ok_or(ActionError::NotFound)?;
                if row.name != name {
                    return Err(ActionError::Invalid);
                }
                Some((id, row.position))
            }
            None => None,
        };
        let position = match own {
            Some((_, position)) => position,
            None => sqlx::query_scalar!(
                r#"SELECT COALESCE(MAX(position), 0) + 1 AS "p!" FROM payroll_pay_item WHERE company_id=$1"#,
                company
            )
            .fetch_one(&mut **tx)
            .await?,
        };
        // A formula reads salary, an input, or an item before it; never itself or a later one.
        let later = sqlx::query_scalar!(
            "SELECT name FROM payroll_pay_item WHERE company_id=$1 AND position >= $2",
            company,
            position
        )
        .fetch_all(&mut **tx)
        .await?;
        let reads = formula.variables();
        if reads.iter().any(|v| v == name || later.contains(v)) {
            return Err(ActionError::Invalid);
        }
        let id = match own {
            Some((id, _)) => {
                sqlx::query!(
                    "UPDATE payroll_pay_item SET label=$2, kind=$3, formula=$4, active=$5, updated_at=now()
                     WHERE id=$1",
                    id,
                    label,
                    input.kind.as_str(),
                    input.formula.trim(),
                    input.active
                )
                .execute(&mut **tx)
                .await?;
                id
            }
            None => {
                let id = Uuid::now_v7();
                let inserted = sqlx::query!(
                    "INSERT INTO payroll_pay_item (id, created_by, company_id, name, label, kind, formula, position, active)
                     VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9) ON CONFLICT (company_id, name) DO NOTHING",
                    id,
                    access.actor,
                    company,
                    name,
                    label,
                    input.kind.as_str(),
                    input.formula.trim(),
                    position,
                    input.active
                )
                .execute(&mut **tx)
                .await?;
                if inserted.rows_affected() == 0 {
                    return Err(ActionError::Conflict);
                }
                id
            }
        };
        Ok((
            id,
            vec![Event {
                kind: "pay_item.saved",
                subject: id,
            }],
        ))
    }
}
