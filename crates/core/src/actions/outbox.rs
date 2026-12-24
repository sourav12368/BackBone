//! The shared outgoing email queue (decision 0045). A plugin calls [`queue`] from inside its own
//! action, so the message commits with the change that caused it. The worker then [`claim`]s one
//! message at a time under a lease, sends it, and reports with [`finish_sent`] or
//! [`finish_failed`]. The recipient's address is read from `person.email` at claim time and is
//! never stored on the message. Payloads are sealed with the field key and blanked when the
//! message is done. Only short error codes are kept, never an address, token or server message.
use super::*;
use zeroize::Zeroizing;

const TABLE: &str = "outbox_message";
const COLUMN: &str = "payload_enc";
/// A message is tried this many times, then marked failed.
const MAX_ATTEMPTS: i16 = 3;
const SENT_DAYS: i32 = 30;
const FAILED_DAYS: i32 = 90;
const MAX_PATH: usize = 200;
/// Limits for [`Template::Rendered`]. Subject, one newline and body must fit the field seal's
/// 1024 plaintext bytes ([`crate::fields::MAX_PLAIN`]): 150 + 1 + 850 = 1001.
pub const MAX_SUBJECT: usize = 150;
pub const MAX_BODY: usize = 850;

/// The closed set of messages a plugin may queue. Adding one needs a variant here, a value in
/// the table's check constraint and a text in the worker's locale file.
#[derive(Clone, PartialEq, Eq)]
pub enum Template {
    /// Generated only while leasing a current invitation. Never accepted from a plugin.
    Invitation { code: Zeroizing<String> },
    /// Tells the named approver there is a leave request to decide. Carries only the relative
    /// path (with the one-time token) of the page; the worker adds the site address.
    ApprovalLink { path_with_token: String },
    /// Text the queuing plugin already wrote for the recipient, for example a digest. The
    /// subject is one line without control characters; the body may use CRLF or LF line
    /// breaks and no other control character. The worker sends it as it is.
    Rendered { subject: String, body: String },
}

impl std::fmt::Debug for Template {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Template")
            .field("key", &self.key())
            .finish_non_exhaustive()
    }
}

impl Template {
    pub const fn key(&self) -> &'static str {
        match self {
            Self::Invitation { .. } => "staff_invitation",
            Self::ApprovalLink { .. } => "approval_link",
            Self::Rendered { .. } => "rendered",
        }
    }

    pub(crate) fn validate(&self) -> Result<(), ActionError> {
        match self {
            Self::Invitation { .. } => Err(ActionError::Denied),
            Self::ApprovalLink { path_with_token } => {
                let ok = path_with_token.starts_with('/')
                    && !path_with_token.starts_with("//")
                    && path_with_token.len() <= MAX_PATH
                    && path_with_token
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b"/-_.".contains(&b));
                if ok {
                    Ok(())
                } else {
                    Err(ActionError::Invalid)
                }
            }
            Self::Rendered { subject, body } => {
                let subject_ok = !subject.trim().is_empty()
                    && subject.len() <= MAX_SUBJECT
                    && !subject.chars().any(char::is_control);
                let bytes = body.as_bytes();
                let body_ok = !body.trim().is_empty()
                    && body.len() <= MAX_BODY
                    && body.char_indices().all(|(i, c)| match c {
                        '\n' => true,
                        // A carriage return only as half of a CRLF line break.
                        '\r' => bytes.get(i + 1) == Some(&b'\n'),
                        c => !c.is_control(),
                    });
                if subject_ok && body_ok {
                    Ok(())
                } else {
                    Err(ActionError::Invalid)
                }
            }
        }
    }

    pub(crate) fn payload(&self) -> Zeroizing<Vec<u8>> {
        match self {
            Self::Invitation { .. } => Zeroizing::new(Vec::new()),
            Self::ApprovalLink { path_with_token } => {
                Zeroizing::new(path_with_token.as_bytes().to_vec())
            }
            // The subject has no line break, so the first one ends it.
            Self::Rendered { subject, body } => {
                Zeroizing::new(format!("{subject}\n{body}").into_bytes())
            }
        }
    }

    pub(crate) fn from_stored(key: &str, payload: &[u8]) -> Result<Self, ActionError> {
        let template = match key {
            "approval_link" => Self::ApprovalLink {
                path_with_token: String::from_utf8(payload.to_vec())
                    .map_err(|_| ActionError::Storage)?,
            },
            "rendered" => {
                let text = String::from_utf8(payload.to_vec()).map_err(|_| ActionError::Storage)?;
                let (subject, body) = text.split_once('\n').ok_or(ActionError::Storage)?;
                Self::Rendered {
                    subject: subject.to_owned(),
                    body: body.to_owned(),
                }
            }
            _ => return Err(ActionError::Invalid),
        };
        template.validate()?;
        Ok(template)
    }
}

#[cfg(test)]
impl Template {
    pub(crate) fn from_stored_for_test(key: &str) -> Result<Self, ActionError> {
        Self::from_stored(key, b"/x")
    }
}

/// Queue one message for `recipient` inside the caller's transaction. The recipient must be an
/// active, non-erased person of the caller's company with an address. Returns the message id.
/// The caller's own action writes the event and audit entry for the change; nothing here
/// records an address.
pub async fn queue(
    access: &Access,
    tx: &mut Tx<'_>,
    recipient: Uuid,
    template: &Template,
) -> Result<Uuid, ActionError> {
    let company = access.company_id(tx).await?;
    insert(tx, access.actor, company, recipient, template).await
}

/// [`queue`] for a system action, which has no person and so no company of its own: the
/// caller names the company (read from the rows it works on) and the recipient must belong
/// to it. Refused for any caller but the system actor, so a person's action cannot pick a
/// company.
pub async fn queue_system(
    access: &Access,
    tx: &mut Tx<'_>,
    company: Uuid,
    recipient: Uuid,
    template: &Template,
) -> Result<Uuid, ActionError> {
    if access.actor != system::ACTOR {
        return Err(ActionError::Denied);
    }
    insert(tx, access.actor, company, recipient, template).await
}

async fn insert(
    tx: &mut Tx<'_>,
    created_by: Uuid,
    company: Uuid,
    recipient: Uuid,
    template: &Template,
) -> Result<Uuid, ActionError> {
    template.validate()?;
    let usable = sqlx::query_scalar!(
        "SELECT email <> '' AS \"usable!\" FROM person
         WHERE id=$1 AND company_id=$2 AND status='active' AND anonymized_at IS NULL FOR SHARE",
        recipient,
        company
    )
    .fetch_optional(&mut **tx)
    .await?;
    if usable != Some(true) {
        return Err(ActionError::Invalid);
    }
    let id = Uuid::now_v7();
    let sealed = crate::fields::seal(TABLE, COLUMN, id, &template.payload())?;
    sqlx::query!(
        "INSERT INTO outbox_message (id,created_by,company_id,recipient_id,template,payload_enc)
         VALUES ($1,$2,$3,$4,$5,$6)",
        id,
        created_by,
        company,
        recipient,
        template.key(),
        sealed
    )
    .execute(&mut **tx)
    .await?;
    Ok(id)
}

/// Where a queued message stands, as far as the queuing plugin needs to know.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Status {
    /// Waiting, being sent, or waiting for another try.
    Pending,
    Sent,
    Failed,
}

/// The state of one message of `company`, or `None` when there is no such message (it may
/// have been cleaned up after 30 or 90 days). Reads only the state: no address, no payload.
pub async fn status(pool: &PgPool, company: Uuid, id: Uuid) -> Result<Option<Status>, ActionError> {
    let state = sqlx::query_scalar!(
        "SELECT state FROM outbox_message WHERE id=$1 AND company_id=$2",
        id,
        company
    )
    .fetch_optional(pool)
    .await?;
    Ok(state.map(|s| match s.as_str() {
        "sent" => Status::Sent,
        "failed" => Status::Failed,
        _ => Status::Pending,
    }))
}

/// A message leased to the worker, ready to send.
pub struct Delivery {
    pub email: Zeroizing<String>,
    pub template: Template,
    lease: Uuid,
}

impl std::fmt::Debug for Delivery {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Delivery")
            .field("template", &self.template)
            .finish_non_exhaustive()
    }
}

#[derive(Serialize)]
struct Claimed {
    #[serde(skip)]
    invitation: Option<Zeroizing<String>>,
    id: Uuid,
    lease: Uuid,
    email: String,
    template: String,
    payload: Vec<u8>,
}

/// Lease the next due message, failing any whose recipient is gone on the way. `None` means
/// nothing is due.
pub async fn claim(pool: &PgPool) -> Result<Option<Delivery>, ActionError> {
    let row = match dispatch::<Claim>(pool, Authority::ResetSystem, Uuid::now_v7()).await {
        Ok(Some(row)) => row,
        Ok(None) | Err(ActionError::Denied) => return Ok(None),
        Err(e) => return Err(e),
    };
    let lease = row.lease;
    if let Some(code) = row.invitation {
        return Ok(Some(Delivery {
            email: Zeroizing::new(row.email),
            template: Template::Invitation { code },
            lease,
        }));
    }
    let opened = crate::fields::open(TABLE, COLUMN, row.id, &row.payload)
        .and_then(|plain| Template::from_stored(&row.template, &plain));
    match opened {
        Ok(template) => Ok(Some(Delivery {
            email: Zeroizing::new(row.email),
            template,
            lease,
        })),
        Err(_) => {
            settle(pool, lease, Settle::Failed("payload_unreadable")).await?;
            Ok(None)
        }
    }
}

struct Claim;
impl Action for Claim {
    const NAME: &'static str = "core.outbox_claim";
    const CAPABILITY: &'static str = "system";
    const AUTHORITY: AuthorityKind = AuthorityKind::ResetSystem;
    const CHANGES_ACCESS: bool = false;
    type Input = Uuid;
    type Output = Option<Claimed>;
    async fn authorize(access: &Access, _: &Uuid, _: &mut Tx<'_>) -> Result<Scope, ActionError> {
        if access.actor != reset::SYSTEM {
            return Err(ActionError::Denied);
        }
        Ok(Scope::Own)
    }
    async fn execute(
        _: &Access,
        lease: Uuid,
        tx: &mut Tx<'_>,
    ) -> Result<(Self::Output, Vec<Event>), ActionError> {
        let row = sqlx::query!(
            "SELECT m.id,m.recipient_id,m.attempts,m.template,m.payload_enc,m.state,p.email,
                    (p.status=CASE WHEN m.template='staff_invitation' THEN 'invited' ELSE 'active' END
                     AND p.anonymized_at IS NULL AND p.email<>'' AND p.company_id=m.company_id) AS \"usable!\"
             FROM outbox_message m JOIN person p ON p.id=m.recipient_id
             WHERE (m.state='queued' AND m.next_attempt<=clock_timestamp())
                OR (m.state='sending' AND m.lease_until<=clock_timestamp())
             ORDER BY m.next_attempt LIMIT 1 FOR UPDATE OF m SKIP LOCKED"
        )
        .fetch_optional(&mut **tx)
        .await?
        .ok_or(ActionError::Denied)?;
        // A lease that ran out after the last allowed attempt is the end of the road.
        let failure = if !row.usable {
            Some("recipient_inactive")
        } else if row.attempts >= MAX_ATTEMPTS {
            Some(if row.state == "sending" {
                "lease_expired"
            } else {
                "attempts"
            })
        } else {
            None
        };
        let invitation = if failure.is_none() && row.template == "staff_invitation" {
            invitation::issue_code(tx, row.id, row.recipient_id).await?
        } else {
            None
        };
        let failure = failure.or_else(|| {
            (row.template == "staff_invitation" && invitation.is_none())
                .then_some("invitation_closed")
        });
        if let Some(code) = failure {
            sqlx::query!(
                "UPDATE outbox_message SET state='failed',lease=NULL,lease_until=NULL,payload_enc='\\x'::bytea,
                 last_error_code=$2,updated_at=clock_timestamp() WHERE id=$1",
                row.id,
                code
            )
            .execute(&mut **tx)
            .await?;
            return Ok((
                None,
                vec![Event {
                    kind: "outbox.failed",
                    subject: row.recipient_id,
                }],
            ));
        }
        sqlx::query!(
            "UPDATE outbox_message SET state='sending',attempts=attempts+1,lease=$2,
             lease_until=clock_timestamp()+interval '10 minutes',updated_at=clock_timestamp()
             WHERE id=$1",
            row.id,
            lease
        )
        .execute(&mut **tx)
        .await?;
        Ok((
            Some(Claimed {
                invitation,
                id: row.id,
                lease,
                email: row.email,
                template: row.template,
                payload: row.payload_enc,
            }),
            vec![Event {
                kind: "outbox.claimed",
                subject: row.recipient_id,
            }],
        ))
    }
}

enum Settle {
    Sent,
    Failed(&'static str),
}

struct Outcome(Uuid, bool, &'static str);
impl Validate for Outcome {
    fn validate(&self) -> Result<(), ActionError> {
        self.0.validate()?;
        let code = self.2;
        if self.1
            || (!code.is_empty()
                && code.len() <= 40
                && code.bytes().all(|b| b.is_ascii_lowercase() || b == b'_'))
        {
            Ok(())
        } else {
            Err(ActionError::Invalid)
        }
    }
}

async fn settle(pool: &PgPool, lease: Uuid, how: Settle) -> Result<(), ActionError> {
    let outcome = match how {
        Settle::Sent => Outcome(lease, true, ""),
        Settle::Failed(code) => Outcome(lease, false, code),
    };
    dispatch::<Finish>(pool, Authority::ResetSystem, outcome).await
}

/// Record that the leased message was handed to the mail relay.
pub async fn finish_sent(pool: &PgPool, delivery: Delivery) -> Result<(), ActionError> {
    settle(pool, delivery.lease, Settle::Sent).await
}

/// Record a failed send with a short code (lower case letters and underscores). The message is
/// tried again later with a growing delay until it has had three attempts, then it is failed.
pub async fn finish_failed(
    pool: &PgPool,
    delivery: Delivery,
    code: &'static str,
) -> Result<(), ActionError> {
    settle(pool, delivery.lease, Settle::Failed(code)).await
}

struct Finish;
impl Action for Finish {
    const NAME: &'static str = "core.outbox_finish";
    const CAPABILITY: &'static str = "system";
    const AUTHORITY: AuthorityKind = AuthorityKind::ResetSystem;
    const CHANGES_ACCESS: bool = false;
    type Input = Outcome;
    type Output = ();
    async fn authorize(access: &Access, _: &Outcome, _: &mut Tx<'_>) -> Result<Scope, ActionError> {
        if access.actor != reset::SYSTEM {
            return Err(ActionError::Denied);
        }
        Ok(Scope::Own)
    }
    async fn execute(
        _: &Access,
        outcome: Outcome,
        tx: &mut Tx<'_>,
    ) -> Result<((), Vec<Event>), ActionError> {
        let Outcome(lease, sent, code) = outcome;
        // Retry later with a growing delay (1 minute, then 5), or give up after the last try.
        let row = sqlx::query!(
            "UPDATE outbox_message SET lease=NULL,lease_until=NULL,updated_at=clock_timestamp(),
               state=CASE WHEN $2 THEN 'sent' WHEN attempts>=$4 THEN 'failed' ELSE 'queued' END,
               sent_at=CASE WHEN $2 THEN clock_timestamp() END,
               payload_enc=CASE WHEN $2 OR attempts>=$4 THEN '\\x'::bytea ELSE payload_enc END,
               last_error_code=CASE WHEN $2 THEN NULL ELSE $3 END,
               next_attempt=CASE WHEN $2 THEN next_attempt
                   ELSE clock_timestamp()+interval '1 minute'*power(5,attempts-1) END
             WHERE lease=$1 AND state='sending' RETURNING recipient_id,state",
            lease,
            sent,
            code,
            MAX_ATTEMPTS
        )
        .fetch_optional(&mut **tx)
        .await?
        .ok_or(ActionError::Denied)?;
        Ok((
            (),
            vec![Event {
                kind: match row.state.as_str() {
                    "sent" => "outbox.sent",
                    "failed" => "outbox.failed",
                    _ => "outbox.retry",
                },
                subject: row.recipient_id,
            }],
        ))
    }
}

struct CleanupOne;
impl Action for CleanupOne {
    const NAME: &'static str = "core.outbox_cleanup";
    const CAPABILITY: &'static str = "system";
    const AUTHORITY: AuthorityKind = AuthorityKind::ResetSystem;
    const CHANGES_ACCESS: bool = false;
    type Input = Uuid;
    type Output = ();
    async fn authorize(access: &Access, id: &Uuid, tx: &mut Tx<'_>) -> Result<Scope, ActionError> {
        if access.actor != reset::SYSTEM {
            return Err(ActionError::Denied);
        }
        sqlx::query_scalar!(
            "SELECT id FROM outbox_message WHERE id=$1 AND (
               (state='sent' AND sent_at<clock_timestamp()-make_interval(days=>$2))
            OR (state='failed' AND updated_at<clock_timestamp()-make_interval(days=>$3))) FOR UPDATE",
            id,
            SENT_DAYS,
            FAILED_DAYS
        )
        .fetch_optional(&mut **tx)
        .await?
        .ok_or(ActionError::Denied)?;
        Ok(Scope::Own)
    }
    async fn execute(
        _: &Access,
        id: Uuid,
        tx: &mut Tx<'_>,
    ) -> Result<((), Vec<Event>), ActionError> {
        let recipient = sqlx::query_scalar!(
            "DELETE FROM outbox_message WHERE id=$1 RETURNING recipient_id",
            id
        )
        .fetch_optional(&mut **tx)
        .await?
        .ok_or(ActionError::Denied)?;
        Ok((
            (),
            vec![Event {
                kind: "outbox.cleaned",
                subject: recipient,
            }],
        ))
    }
}

/// Remove sent messages older than 30 days and failed ones older than 90, one at a time through
/// the system action, so each removal has its own event and audit entry. An empty pass is silent.
pub async fn cleanup(pool: &PgPool) -> Result<usize, ActionError> {
    let ids = sqlx::query_scalar!(
        "SELECT id FROM outbox_message WHERE
           (state='sent' AND sent_at<clock_timestamp()-make_interval(days=>$1))
        OR (state='failed' AND updated_at<clock_timestamp()-make_interval(days=>$2))
         ORDER BY updated_at LIMIT 100",
        SENT_DAYS,
        FAILED_DAYS
    )
    .fetch_all(pool)
    .await?;
    let mut removed = 0;
    for id in ids {
        match dispatch::<CleanupOne>(pool, Authority::ResetSystem, id).await {
            Ok(()) => removed += 1,
            Err(ActionError::Denied) => {}
            Err(error) => return Err(error),
        }
    }
    Ok(removed)
}
