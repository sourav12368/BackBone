//! Customer records. A customer belongs to the person who added it; scope decides who else may edit.
use super::{actor_company, plain};
use backbone_core::actions::{
    Access, Action, ActionError, AuthorityKind, Event, Scope, Tx, Validate,
};
use serde::Deserialize;
use uuid::Uuid;

#[derive(Deserialize, Debug, Clone)]
#[serde(deny_unknown_fields)]
pub struct CustomerInput {
    /// `None` adds a customer owned by the caller; `Some` edits that customer.
    pub id: Option<Uuid>,
    pub name: String,
    pub email: Option<String>,
    pub address: String,
    /// Two capital letters, such as `GB` or `IE`.
    pub country: String,
    pub vat_number: Option<String>,
    /// VAT is not charged to this customer; the customer accounts for it.
    pub reverse_charge: bool,
}

fn email_ok(email: &str) -> bool {
    let mut parts = email.split('@');
    matches!((parts.next(), parts.next(), parts.next()), (Some(l), Some(d), None)
        if !l.is_empty() && d.contains('.') && !email.chars().any(|c| c.is_whitespace() || c.is_control()))
        && email.len() <= 254
}

impl Validate for CustomerInput {
    fn validate(&self) -> Result<(), ActionError> {
        let country_ok =
            self.country.len() == 2 && self.country.bytes().all(|b| b.is_ascii_uppercase());
        let vat_ok = self.vat_number.as_deref().is_none_or(|v| {
            (4..=20).contains(&v.len()) && v.bytes().all(|b| b.is_ascii_alphanumeric())
        });
        let email_ok = self.email.as_deref().is_none_or(email_ok);
        let address_ok = self.address.chars().count() <= 400
            && !self.address.chars().any(|c| c.is_control() && c != '\n');
        if plain(&self.name, 120) && country_ok && vat_ok && email_ok && address_ok {
            Ok(())
        } else {
            Err(ActionError::Invalid)
        }
    }
}

pub struct Save;

impl Action for Save {
    const NAME: &'static str = "finance.customer_save";
    const CAPABILITY: &'static str = "finance.edit";
    const AUTHORITY: AuthorityKind = AuthorityKind::Session;
    const CHANGES_ACCESS: bool = false;
    type Input = CustomerInput;
    type Output = Uuid;

    async fn authorize(
        access: &Access,
        input: &CustomerInput,
        tx: &mut Tx<'_>,
    ) -> Result<Scope, ActionError> {
        let company = actor_company(access.actor, tx).await?;
        if let Some(id) = input.id {
            let owner: Uuid = sqlx::query_scalar(
                "SELECT owner_id FROM finance_customer
                 WHERE id=$1 AND company_id=$2 AND erased_at IS NULL FOR UPDATE",
            )
            .bind(id)
            .bind(company)
            .fetch_optional(&mut **tx)
            .await?
            .ok_or(ActionError::NotFound)?;
            if !access.covers(owner, tx).await? {
                return Err(ActionError::Denied);
            }
        }
        Ok(access.scope)
    }

    async fn execute(
        access: &Access,
        input: CustomerInput,
        tx: &mut Tx<'_>,
    ) -> Result<(Uuid, Vec<Event>), ActionError> {
        let company = actor_company(access.actor, tx).await?;
        let id = input.id.unwrap_or_else(Uuid::now_v7);
        let name = input.name.trim();
        let clash: bool = sqlx::query_scalar(
            "SELECT EXISTS(SELECT 1 FROM finance_customer
             WHERE company_id=$1 AND lower(name)=lower($2) AND id<>$3)",
        )
        .bind(company)
        .bind(name)
        .bind(id)
        .fetch_one(&mut **tx)
        .await?;
        if clash {
            return Err(ActionError::Conflict);
        }
        if input.id.is_some() {
            sqlx::query(
                "UPDATE finance_customer SET name=$1, email=$2, address=$3, country=$4,
                 vat_number=$5, reverse_charge=$6, updated_at=now() WHERE id=$7",
            )
            .bind(name)
            .bind(&input.email)
            .bind(&input.address)
            .bind(&input.country)
            .bind(&input.vat_number)
            .bind(input.reverse_charge)
            .bind(id)
            .execute(&mut **tx)
            .await?;
        } else {
            sqlx::query(
                "INSERT INTO finance_customer
                 (id, created_by, company_id, owner_id, name, email, address, country, vat_number, reverse_charge)
                 VALUES ($1,$2,$3,$2,$4,$5,$6,$7,$8,$9)",
            )
            .bind(id)
            .bind(access.actor)
            .bind(company)
            .bind(name)
            .bind(&input.email)
            .bind(&input.address)
            .bind(&input.country)
            .bind(&input.vat_number)
            .bind(input.reverse_charge)
            .execute(&mut **tx)
            .await?;
        }
        Ok((
            id,
            vec![Event {
                kind: "customer.saved",
                subject: id,
            }],
        ))
    }
}
