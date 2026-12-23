//! Single-use approval links. A link lets one named approver decide one leave request. Only the
//! SHA-256 of the random token is stored. Using it takes three things at once: the token is
//! consumed in one `UPDATE ... WHERE used_at IS NULL AND expires_at > now() RETURNING`, the
//! person using it is signed in as the named approver, and that approver still holds
//! `people.approve` over the request's person right now. If any of these fail, nothing is
//! written and the link stays usable. Unknown, expired, used and someone else's links all
//! look the same: `NotFound`.
use super::leave::{Decision, apply_decision, check_decidable};
use super::*;
use backbone_core::actions::outbox::Template;
use serde::Serialize;
use sha2::{Digest, Sha256};

const TOKEN_BYTES: usize = 32;
const MAX_HOURS: u16 = 24 * 7;

pub(crate) fn hash(token: &str) -> Result<[u8; 32], ActionError> {
    let mut bytes = [0u8; TOKEN_BYTES];
    hex::decode_to_slice(token, &mut bytes).map_err(|_| ActionError::Invalid)?;
    Ok(Sha256::digest(bytes).into())
}

#[derive(Deserialize, Debug, Clone)]
#[serde(deny_unknown_fields)]
pub struct IssueInput {
    pub request: Uuid,
    /// The one person who may use the link.
    pub approver: Uuid,
    /// How long the link works, 1 to 168 hours.
    pub valid_hours: u16,
}

impl Validate for IssueInput {
    fn validate(&self) -> Result<(), ActionError> {
        if self.request.is_nil()
            || self.approver.is_nil()
            || !(1..=MAX_HOURS).contains(&self.valid_hours)
        {
            return Err(ActionError::Invalid);
        }
        Ok(())
    }
}

#[derive(Serialize, PartialEq, Eq)]
pub struct Issued {
    pub link: Uuid,
    /// Shown once, here. It cannot be read back later.
    pub token: String,
}

impl std::fmt::Debug for Issued {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Issued")
            .field("link", &self.link)
            .finish_non_exhaustive()
    }
}

/// Makes a link for one approver to decide one pending request and queues the email that
/// delivers it. The issuer must be able to decide that request themselves.
pub struct Issue;

impl Action for Issue {
    const NAME: &'static str = "people.approval_link_issue";
    const CAPABILITY: &'static str = "people.approve";
    const AUTHORITY: AuthorityKind = AuthorityKind::Session;
    const CHANGES_ACCESS: bool = false;
    type Input = IssueInput;
    type Output = Issued;

    async fn authorize(
        access: &Access,
        input: &IssueInput,
        tx: &mut Tx<'_>,
    ) -> Result<Scope, ActionError> {
        let company = actor_company(access.actor, tx).await?;
        let pending = check_decidable(access, input.request, tx).await?;
        require_person(input.approver, company, tx).await?;
        if input.approver == pending.person {
            return Err(ActionError::Invalid);
        }
        Ok(access.scope)
    }

    async fn execute(
        access: &Access,
        input: IssueInput,
        tx: &mut Tx<'_>,
    ) -> Result<(Issued, Vec<Event>), ActionError> {
        let company = actor_company(access.actor, tx).await?;
        let mut bytes = [0u8; TOKEN_BYTES];
        getrandom::fill(&mut bytes).map_err(|_| ActionError::Storage)?;
        let digest: [u8; 32] = Sha256::digest(bytes).into();
        let link = Uuid::now_v7();
        sqlx::query!(
            "INSERT INTO people_approval_link
               (id, created_by, company_id, request_id, approver_id, token_hash, expires_at)
             VALUES ($1,$2,$3,$4,$5,$6, clock_timestamp() + make_interval(hours => $7))",
            link,
            access.actor,
            company,
            input.request,
            input.approver,
            &digest[..],
            i32::from(input.valid_hours)
        )
        .execute(&mut **tx)
        .await?;
        // The email goes into the same transaction, so the link and its message commit or roll
        // back together (decision 0045). An approver with no usable address refuses the issue.
        // The token is lower-case hex, so it always passes the outbox's path check.
        let token = hex::encode(bytes);
        backbone_core::actions::outbox::queue(
            access,
            tx,
            input.approver,
            &Template::ApprovalLink {
                path_with_token: format!("/app/people/approve/{token}"),
            },
        )
        .await?;
        Ok((
            Issued { link, token },
            vec![Event {
                kind: "approval_link.issued",
                subject: link,
            }],
        ))
    }
}

#[derive(Deserialize, Clone)]
#[serde(deny_unknown_fields)]
pub struct UseInput {
    /// The 64-digit token from the link.
    pub token: String,
    pub approve: bool,
}

impl std::fmt::Debug for UseInput {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("UseInput")
            .field("approve", &self.approve)
            .finish_non_exhaustive()
    }
}

impl Validate for UseInput {
    fn validate(&self) -> Result<(), ActionError> {
        hash(&self.token).map(|_| ())
    }
}

/// The request a live link points to, for the approver who is signed in. Anything else is
/// `NotFound`, whether the token is unknown, expired, used or meant for someone else.
async fn live_request(access: &Access, token: &str, tx: &mut Tx<'_>) -> Result<Uuid, ActionError> {
    let digest = hash(token).map_err(|_| ActionError::NotFound)?;
    let company = actor_company(access.actor, tx).await?;
    sqlx::query_scalar!(
        "SELECT request_id FROM people_approval_link
         WHERE token_hash=$1 AND company_id=$2 AND approver_id=$3
           AND used_at IS NULL AND expires_at > clock_timestamp()",
        &digest[..],
        company,
        access.actor
    )
    .fetch_optional(&mut **tx)
    .await?
    .ok_or(ActionError::NotFound)
}

pub struct Use;

impl Action for Use {
    const NAME: &'static str = "people.approval_link_use";
    const CAPABILITY: &'static str = "people.approve";
    const AUTHORITY: AuthorityKind = AuthorityKind::Session;
    const CHANGES_ACCESS: bool = false;
    type Input = UseInput;
    type Output = Decision;

    async fn authorize(
        access: &Access,
        input: &UseInput,
        tx: &mut Tx<'_>,
    ) -> Result<Scope, ActionError> {
        let request = live_request(access, &input.token, tx).await?;
        check_decidable(access, request, tx).await?;
        Ok(access.scope)
    }

    async fn execute(
        access: &Access,
        input: UseInput,
        tx: &mut Tx<'_>,
    ) -> Result<(Decision, Vec<Event>), ActionError> {
        let digest = hash(&input.token)?;
        let company = actor_company(access.actor, tx).await?;
        // The one place a link is spent. A second use, or a concurrent one that lost the race,
        // matches no row.
        let request = sqlx::query_scalar!(
            "UPDATE people_approval_link SET used_at=clock_timestamp(), used_by=$3
             WHERE token_hash=$1 AND company_id=$2 AND approver_id=$3
               AND used_at IS NULL AND expires_at > clock_timestamp()
             RETURNING request_id",
            &digest[..],
            company,
            access.actor
        )
        .fetch_optional(&mut **tx)
        .await?
        .ok_or(ActionError::NotFound)?;
        let pending = check_decidable(access, request, tx).await?;
        let decision = if input.approve {
            Decision::Approved
        } else {
            Decision::Declined
        };
        apply_decision(access, request, &pending, decision, tx).await?;
        Ok((
            decision,
            vec![Event {
                kind: "leave.decided",
                subject: request,
            }],
        ))
    }
}

#[cfg(test)]
mod tests;
