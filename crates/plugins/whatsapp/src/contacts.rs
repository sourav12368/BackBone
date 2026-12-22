//! Contacts and their permission to be messaged on WhatsApp. A contact is a number; consent
//! lives in the core marketing tables (decision 0024), keyed by the same hash.
use crate::phone::Number;
use backbone_core::actions::{
    Access, Action, ActionError, AuthorityKind, Event, Scope, Tx, Validate,
};
use backbone_core::marketing::{self, Channel, Consent, EntityKind, SuppressionReason};
use serde::Deserialize;
use uuid::Uuid;

const NOTICE_OK: fn(&str) -> bool = |v| {
    !v.is_empty()
        && v.len() <= 32
        && v.bytes().all(|b| {
            b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'.' | b'_' | b'-')
        })
};
const SOURCE_OK: fn(&str) -> bool = |v| {
    !v.is_empty()
        && v.len() <= 64
        && v.as_bytes()[0].is_ascii_lowercase()
        && v.bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'_' | b'-'))
};

fn clean_name(name: &Option<String>) -> Result<Option<String>, ActionError> {
    match name.as_deref().map(str::trim) {
        None | Some("") => Ok(None),
        Some(n) if n.chars().count() > 120 || n.chars().any(char::is_control) => {
            Err(ActionError::Invalid)
        }
        Some(n) => Ok(Some(n.to_owned())),
    }
}

/// The contact for this number in this company, made if it does not exist. Returns its id.
pub(crate) async fn find_or_create(
    number: &Number,
    company: Uuid,
    actor: Uuid,
    name: Option<&str>,
    person: Option<Uuid>,
    tx: &mut Tx<'_>,
) -> Result<Uuid, ActionError> {
    let id = sqlx::query_scalar!(
        "INSERT INTO whatsapp_contact
            (id, created_by, company_id, phone_hash, phone_sealed, phone_tail, display_name, person_id)
         VALUES ($1,$2,$3,$4,$5,$6,$7,$8)
         ON CONFLICT (company_id, phone_hash) DO UPDATE SET
            display_name=COALESCE(whatsapp_contact.display_name, EXCLUDED.display_name),
            person_id=COALESCE(whatsapp_contact.person_id, EXCLUDED.person_id),
            updated_at=now()
         RETURNING id",
        number.id,
        actor,
        company,
        &number.hash[..],
        number.sealed,
        number.tail,
        name,
        person
    )
    .fetch_one(&mut **tx)
    .await?;
    Ok(id)
}

#[derive(Deserialize, Debug, Clone)]
#[serde(deny_unknown_fields)]
pub struct OptInInput {
    pub number: Number,
    pub display_name: Option<String>,
    /// Set when the number belongs to a member of staff, so owner digests can find it.
    pub person: Option<Uuid>,
    /// `individual`, `sole_trader` or `corporate`.
    pub entity_kind: String,
    /// Where the person agreed: `web_form`, `in_person`, `whatsapp_inbound`...
    pub source: String,
    pub notice_version: String,
}

impl Validate for OptInInput {
    fn validate(&self) -> Result<(), ActionError> {
        self.number.check()?;
        clean_name(&self.display_name)?;
        if !matches!(
            self.entity_kind.as_str(),
            "individual" | "sole_trader" | "corporate"
        ) || !SOURCE_OK(&self.source)
            || !NOTICE_OK(&self.notice_version)
            || self.person.is_some_and(|p| p.is_nil())
        {
            return Err(ActionError::Invalid);
        }
        Ok(())
    }
}

/// Record that a number agreed to hear from the company on WhatsApp.
pub struct OptIn;

impl Action for OptIn {
    const NAME: &'static str = "whatsapp.optin_record";
    const CAPABILITY: &'static str = "whatsapp.send";
    const AUTHORITY: AuthorityKind = AuthorityKind::Session;
    const CHANGES_ACCESS: bool = false;
    type Input = OptInInput;
    type Output = Uuid;

    async fn authorize(
        access: &Access,
        input: &OptInInput,
        tx: &mut Tx<'_>,
    ) -> Result<Scope, ActionError> {
        if let Some(person) = input.person {
            let company = access.company_id(tx).await?;
            sqlx::query_scalar!(
                "SELECT id FROM person WHERE id=$1 AND company_id=$2 AND status='active'
                 AND anonymized_at IS NULL",
                person,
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
        input: OptInInput,
        tx: &mut Tx<'_>,
    ) -> Result<(Uuid, Vec<Event>), ActionError> {
        let company = access.company_id(tx).await?;
        let name = clean_name(&input.display_name)?;
        let contact = find_or_create(
            &input.number,
            company,
            access.actor,
            name.as_deref(),
            input.person,
            tx,
        )
        .await?;
        let entity = match input.entity_kind.as_str() {
            "sole_trader" => EntityKind::SoleTrader,
            "corporate" => EntityKind::Corporate,
            _ => EntityKind::Individual,
        };
        marketing::grant(
            tx,
            access.actor,
            company,
            &Consent {
                contact_kind: "whatsapp_contact",
                contact_id: contact,
                entity_kind: entity,
                channel: Channel::Whatsapp,
                identifier_hash: input.number.hash32()?,
                identifier_sealed: &input.number.sealed,
                source: &input.source,
                notice_version: &input.notice_version,
            },
        )
        .await?;
        Ok((
            contact,
            vec![Event {
                kind: "whatsapp.optin",
                subject: contact,
            }],
        ))
    }
}

#[derive(Deserialize, Debug, Clone)]
#[serde(deny_unknown_fields)]
pub struct OptOutInput {
    pub contact: Uuid,
    pub source: String,
}

impl Validate for OptOutInput {
    fn validate(&self) -> Result<(), ActionError> {
        if self.contact.is_nil() || !SOURCE_OK(&self.source) {
            return Err(ActionError::Invalid);
        }
        Ok(())
    }
}

/// Stop messaging a number for good: withdraws consent and suppresses the number.
pub struct OptOut;

impl Action for OptOut {
    const NAME: &'static str = "whatsapp.optout_record";
    const CAPABILITY: &'static str = "whatsapp.send";
    const AUTHORITY: AuthorityKind = AuthorityKind::Session;
    const CHANGES_ACCESS: bool = false;
    type Input = OptOutInput;
    type Output = ();

    async fn authorize(
        access: &Access,
        input: &OptOutInput,
        tx: &mut Tx<'_>,
    ) -> Result<Scope, ActionError> {
        let company = access.company_id(tx).await?;
        sqlx::query_scalar!(
            "SELECT id FROM whatsapp_contact WHERE id=$1 AND company_id=$2",
            input.contact,
            company
        )
        .fetch_optional(&mut **tx)
        .await?
        .ok_or(ActionError::NotFound)?;
        Ok(access.scope)
    }

    async fn execute(
        access: &Access,
        input: OptOutInput,
        tx: &mut Tx<'_>,
    ) -> Result<((), Vec<Event>), ActionError> {
        let company = access.company_id(tx).await?;
        suppress_contact(tx, access.actor, company, input.contact, &input.source).await?;
        Ok((
            (),
            vec![Event {
                kind: "whatsapp.optout",
                subject: input.contact,
            }],
        ))
    }
}

/// Withdraw and suppress the number of one contact of this company.
pub(crate) async fn suppress_contact(
    tx: &mut Tx<'_>,
    actor: Uuid,
    company: Uuid,
    contact: Uuid,
    source: &str,
) -> Result<(), ActionError> {
    let hash = sqlx::query_scalar!(
        "SELECT phone_hash FROM whatsapp_contact WHERE id=$1 AND company_id=$2",
        contact,
        company
    )
    .fetch_optional(&mut **tx)
    .await?
    .ok_or(ActionError::NotFound)?;
    let hash: [u8; 32] = hash
        .as_slice()
        .try_into()
        .map_err(|_| ActionError::Storage)?;
    marketing::withdraw_and_suppress(
        tx,
        actor,
        company,
        Channel::Whatsapp,
        &hash,
        SuppressionReason::Withdrawn,
        source,
    )
    .await
}
