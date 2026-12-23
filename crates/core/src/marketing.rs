//! Marketing permission and suppression for leads, customers and WhatsApp contacts
//! (decision 0024). These are helpers inside the caller's transaction, not actions: the
//! action that uses them is the one that checks the caller, writes the audit entry and
//! publishes the event. The tables hold a keyed hash of the identifier for matching and a
//! sealed copy for display; callers build both with the install's field key.
use crate::actions::{ActionError, Tx};
use uuid::Uuid;

/// Which way a message reaches a person.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Channel {
    Email,
    Sms,
    Whatsapp,
    Phone,
}

impl Channel {
    fn as_str(self) -> &'static str {
        match self {
            Self::Email => "email",
            Self::Sms => "sms",
            Self::Whatsapp => "whatsapp",
            Self::Phone => "phone",
        }
    }
}

/// How the recipient is known, for the soft opt-in and corporate rules in decision 0024.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EntityKind {
    Individual,
    SoleTrader,
    Corporate,
}

impl EntityKind {
    fn as_str(self) -> &'static str {
        match self {
            Self::Individual => "individual",
            Self::SoleTrader => "sole_trader",
            Self::Corporate => "corporate",
        }
    }
}

/// Why a number or address may not be contacted at all.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SuppressionReason {
    Withdrawn,
    Complaint,
    HardBounce,
    Manual,
}

impl SuppressionReason {
    fn as_str(self) -> &'static str {
        match self {
            Self::Withdrawn => "withdrawn",
            Self::Complaint => "complaint",
            Self::HardBounce => "hard_bounce",
            Self::Manual => "manual",
        }
    }
}

/// One consent given by a contact, as the sender records it.
pub struct Consent<'a> {
    pub contact_kind: &'a str,
    pub contact_id: Uuid,
    pub entity_kind: EntityKind,
    pub channel: Channel,
    pub identifier_hash: [u8; 32],
    pub identifier_sealed: &'a [u8],
    /// Where the consent was captured, such as `whatsapp_inbound` or `in_person`.
    pub source: &'a str,
    pub notice_version: &'a str,
}

/// Whether the identifier is on the company's suppression list for this channel.
pub async fn is_suppressed(
    tx: &mut Tx<'_>,
    company: Uuid,
    channel: Channel,
    hash: &[u8; 32],
) -> Result<bool, ActionError> {
    Ok(sqlx::query_scalar!(
        r#"SELECT EXISTS(SELECT 1 FROM marketing_suppression
           WHERE company_id=$1 AND channel=$2 AND identifier_hash=$3) AS "e!""#,
        company,
        channel.as_str(),
        &hash[..]
    )
    .fetch_one(&mut **tx)
    .await?)
}

/// Whether a live permission exists for this identifier and channel and nothing suppresses it.
pub async fn may_contact(
    tx: &mut Tx<'_>,
    company: Uuid,
    channel: Channel,
    hash: &[u8; 32],
) -> Result<bool, ActionError> {
    Ok(sqlx::query_scalar!(
        r#"SELECT (EXISTS(SELECT 1 FROM marketing_permission
                  WHERE company_id=$1 AND channel=$2 AND identifier_hash=$3 AND withdrawn_at IS NULL)
               AND NOT EXISTS(SELECT 1 FROM marketing_suppression
                  WHERE company_id=$1 AND channel=$2 AND identifier_hash=$3)) AS "ok!""#,
        company,
        channel.as_str(),
        &hash[..]
    )
    .fetch_one(&mut **tx)
    .await?)
}

/// Record a consent. A suppressed identifier cannot be consented again (`Conflict`), and a
/// second live consent for the same contact, channel and identifier is `Conflict` too.
pub async fn grant(
    tx: &mut Tx<'_>,
    actor: Uuid,
    company: Uuid,
    consent: &Consent<'_>,
) -> Result<Uuid, ActionError> {
    if is_suppressed(tx, company, consent.channel, &consent.identifier_hash).await? {
        return Err(ActionError::Conflict);
    }
    let id = Uuid::now_v7();
    let inserted = sqlx::query!(
        "INSERT INTO marketing_permission
            (id, created_by, company_id, contact_kind, contact_id, entity_kind, channel,
             identifier_hash, identifier_enc, basis, source, notice_version)
         VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9,'consent',$10,$11)
         ON CONFLICT DO NOTHING",
        id,
        actor,
        company,
        consent.contact_kind,
        consent.contact_id,
        consent.entity_kind.as_str(),
        consent.channel.as_str(),
        &consent.identifier_hash[..],
        consent.identifier_sealed,
        consent.source,
        consent.notice_version
    )
    .execute(&mut **tx)
    .await?
    .rows_affected();
    if inserted == 0 {
        return Err(ActionError::Conflict);
    }
    Ok(id)
}

/// Withdraw every live permission for the identifier and suppress it for good, in this
/// transaction (decision 0024, point 7). Suppressing twice is not an error.
pub async fn withdraw_and_suppress(
    tx: &mut Tx<'_>,
    actor: Uuid,
    company: Uuid,
    channel: Channel,
    hash: &[u8; 32],
    reason: SuppressionReason,
    source: &str,
) -> Result<(), ActionError> {
    sqlx::query!(
        "UPDATE marketing_permission SET withdrawn_at=now(), updated_at=now()
         WHERE company_id=$1 AND channel=$2 AND identifier_hash=$3 AND withdrawn_at IS NULL",
        company,
        channel.as_str(),
        &hash[..]
    )
    .execute(&mut **tx)
    .await?;
    sqlx::query!(
        "INSERT INTO marketing_suppression (id, created_by, company_id, channel, identifier_hash, reason, source)
         VALUES ($1,$2,$3,$4,$5,$6,$7) ON CONFLICT DO NOTHING",
        Uuid::now_v7(),
        actor,
        company,
        channel.as_str(),
        &hash[..],
        reason.as_str(),
        source
    )
    .execute(&mut **tx)
    .await?;
    Ok(())
}
