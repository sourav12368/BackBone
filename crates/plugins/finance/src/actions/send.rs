//! Queue an issued invoice for email. The message is built and sent later by
//! `crate::mail::deliver_queued`, so a slow or failing mail server never blocks an action.
use super::actor_company;
use backbone_core::actions::{
    Access, Action, ActionError, AuthorityKind, Event, Scope, Tx, Validate,
};
use serde::Deserialize;
use uuid::Uuid;

const ADDRESS_MAX: usize = 254;

#[derive(Deserialize, Debug, Clone)]
#[serde(deny_unknown_fields)]
pub struct SendInput {
    pub invoice: Uuid,
    /// Defaults to the customer's email address.
    pub to: Option<String>,
}

fn address_ok(address: &str) -> bool {
    address.len() <= ADDRESS_MAX
        && !address.chars().any(char::is_control)
        && address.parse::<lettre::Address>().is_ok()
}

impl Validate for SendInput {
    fn validate(&self) -> Result<(), ActionError> {
        if self.invoice.is_nil() || self.to.as_deref().is_some_and(|a| !address_ok(a.trim())) {
            return Err(ActionError::Invalid);
        }
        Ok(())
    }
}

/// Who the invoice goes to: the address typed, else the customer's, else nobody.
fn recipient(input: &SendInput, customer_email: Option<String>) -> Result<String, ActionError> {
    let address = input
        .to
        .as_deref()
        .map(str::trim)
        .map(str::to_owned)
        .or(customer_email)
        .map(|a| a.trim().to_owned())
        .ok_or(ActionError::Invalid)?;
    if address_ok(&address) {
        Ok(address)
    } else {
        Err(ActionError::Invalid)
    }
}

async fn check(access: &Access, input: &SendInput, tx: &mut Tx<'_>) -> Result<String, ActionError> {
    let company = actor_company(access.actor, tx).await?;
    let (owner, status, email): (Uuid, String, Option<String>) = sqlx::query_as(
        "SELECT i.owner_id, i.status, c.email FROM finance_invoice i
         JOIN finance_customer c ON c.id = i.customer_id
         WHERE i.id=$1 AND i.company_id=$2 FOR SHARE OF i",
    )
    .bind(input.invoice)
    .bind(company)
    .fetch_optional(&mut **tx)
    .await?
    .ok_or(ActionError::NotFound)?;
    if !access.covers(owner, tx).await? {
        return Err(ActionError::Denied);
    }
    if status != "issued" {
        return Err(ActionError::Conflict);
    }
    recipient(input, email)
}

/// Queue an issued invoice or credit note for email. Drafts are refused. Returns the id of
/// the queued email.
pub struct Send;

impl Action for Send {
    const NAME: &'static str = "finance.invoice_send";
    const CAPABILITY: &'static str = "finance.edit";
    const AUTHORITY: AuthorityKind = AuthorityKind::Session;
    const CHANGES_ACCESS: bool = false;
    type Input = SendInput;
    type Output = Uuid;

    async fn authorize(
        access: &Access,
        input: &SendInput,
        tx: &mut Tx<'_>,
    ) -> Result<Scope, ActionError> {
        check(access, input, tx).await?;
        Ok(access.scope)
    }

    async fn execute(
        access: &Access,
        input: SendInput,
        tx: &mut Tx<'_>,
    ) -> Result<(Uuid, Vec<Event>), ActionError> {
        let to = check(access, &input, tx).await?;
        let id = Uuid::now_v7();
        sqlx::query(
            "INSERT INTO finance_invoice_email (id, created_by, invoice_id, to_address)
             VALUES ($1,$2,$3,$4)",
        )
        .bind(id)
        .bind(access.actor)
        .bind(input.invoice)
        .bind(&to)
        .execute(&mut **tx)
        .await?;
        Ok((
            id,
            vec![Event {
                kind: "invoice.sent",
                subject: input.invoice,
            }],
        ))
    }
}
