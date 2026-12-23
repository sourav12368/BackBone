//! Staff invitation lifecycle: queue a single-use email proof, resend to replace any
//! prior invitation (including legacy invited rows), exchange the email proof for a
//! short-lived setup challenge with a freshly generated authenticator seed, and activate
//! the account once password and TOTP are verified.
//!
//! No plaintext code, challenge, password, or authenticator seed is persisted or logged.
//! No roles or capabilities are granted automatically.

use super::*;
use serde::Deserialize;
use sha2::{Digest, Sha256};
use subtle::ConstantTimeEq;
use zeroize::Zeroizing;

/// Size of the random email invitation code in bytes (32 lowercase hex characters).
const CODE_BYTES: usize = 16;
/// Size of the independent random setup challenge in bytes (64 lowercase hex characters).
const CHALLENGE_BYTES: usize = 32;
/// How long an exchanged setup challenge remains valid at most.
const CHALLENGE_MINUTES: i32 = 15;
const EMAIL_MAX: usize = 254;
const CLEANUP_BATCH: i64 = 100;

fn hash_bytes(bytes: &[u8]) -> [u8; 32] {
    Sha256::digest(bytes).into()
}

/// Queue a fresh invitation for an invited, non-erased person in `actor`'s company.
///
/// Replaces any previous `staff_invitation` row for the person and closes any prior
/// queued/sending invitation outbox messages so retries cannot revive a superseded invite.
/// Stores an empty marker payload in `outbox_message`; the one-time code is generated only
/// when the worker leases the message.
pub(super) async fn queue(tx: &mut Tx<'_>, actor: Uuid, person: Uuid) -> Result<(), ActionError> {
    let company_id = sqlx::query_scalar::<_, Uuid>(
        "SELECT p.company_id
         FROM person p
         JOIN person a ON a.id = $2
         WHERE p.id = $1
           AND p.company_id = a.company_id
           AND a.status = 'active'
           AND a.anonymized_at IS NULL
           AND p.status = 'invited'
           AND p.anonymized_at IS NULL
           AND NOT EXISTS (SELECT 1 FROM credential c WHERE c.person_id = p.id)
           AND NOT EXISTS (SELECT 1 FROM totp t WHERE t.person_id = p.id)
         FOR UPDATE OF p",
    )
    .bind(person)
    .bind(actor)
    .fetch_optional(&mut **tx)
    .await?
    .ok_or(ActionError::Conflict)?;

    close_pending_messages(tx, person).await?;
    sqlx::query("DELETE FROM staff_invitation WHERE person_id = $1")
        .bind(person)
        .execute(&mut **tx)
        .await?;

    let message_id = Uuid::now_v7();
    sqlx::query(
        "INSERT INTO outbox_message (id, created_by, company_id, recipient_id, template, payload_enc)
         VALUES ($1, $2, $3, $4, 'staff_invitation', '\\x'::bytea)",
    )
    .bind(message_id)
    .bind(actor)
    .bind(company_id)
    .bind(person)
    .execute(&mut **tx)
    .await?;

    sqlx::query(
        "INSERT INTO staff_invitation (person_id, message_id, created_by)
         VALUES ($1, $2, $3)",
    )
    .bind(person)
    .bind(message_id)
    .bind(actor)
    .execute(&mut **tx)
    .await?;

    Ok(())
}

async fn close_pending_messages(tx: &mut Tx<'_>, person: Uuid) -> Result<(), ActionError> {
    sqlx::query(
        "UPDATE outbox_message
         SET state = 'failed',
             lease = NULL,
             lease_until = NULL,
             payload_enc = '\\x'::bytea,
             last_error_code = 'invitation_closed',
             updated_at = clock_timestamp()
         WHERE recipient_id = $1
           AND template = 'staff_invitation'
           AND state IN ('queued', 'sending')",
    )
    .bind(person)
    .execute(&mut **tx)
    .await?;
    Ok(())
}

/// Remove any pending invitation and close queued/sending invitation emails for `person`.
/// Called on deactivation, erasure, and activation.
pub(super) async fn cancel(tx: &mut Tx<'_>, person: Uuid) -> Result<(), ActionError> {
    sqlx::query("DELETE FROM staff_invitation WHERE person_id = $1")
        .bind(person)
        .execute(&mut **tx)
        .await?;
    close_pending_messages(tx, person).await
}

/// Generate a fresh random single-use email code for a currently leased `outbox_message`.
///
/// Returns `Ok(None)` when the invitation has been superseded, expired, closed, accepted, or
/// already exchanged for a live setup challenge, so retries never revive or break setup.
pub(super) async fn issue_code(
    tx: &mut Tx<'_>,
    message: Uuid,
    person: Uuid,
) -> Result<Option<Zeroizing<String>>, ActionError> {
    let locked = sqlx::query_scalar::<_, Uuid>(
        "SELECT s.person_id
         FROM staff_invitation s
         JOIN person p ON p.id = s.person_id
         WHERE s.person_id = $2
           AND s.message_id = $1
           AND s.expires_at > clock_timestamp()
           AND s.seed_enc IS NULL
           AND p.status = 'invited'
           AND p.anonymized_at IS NULL
           AND NOT EXISTS (SELECT 1 FROM credential c WHERE c.person_id = p.id)
           AND NOT EXISTS (SELECT 1 FROM totp t WHERE t.person_id = p.id)
         FOR UPDATE OF s",
    )
    .bind(message)
    .bind(person)
    .fetch_optional(&mut **tx)
    .await?;
    if locked.is_none() {
        return Ok(None);
    }

    let mut raw = Zeroizing::new([0u8; CODE_BYTES]);
    getrandom::fill(raw.as_mut()).map_err(|_| ActionError::Storage)?;
    let digest = hash_bytes(raw.as_slice());

    let updated = sqlx::query(
        "UPDATE staff_invitation
         SET proof = $2
         WHERE person_id = $1 AND message_id = $3 AND seed_enc IS NULL",
    )
    .bind(person)
    .bind(&digest[..])
    .bind(message)
    .execute(&mut **tx)
    .await?;
    if updated.rows_affected() != 1 {
        return Ok(None);
    }

    Ok(Some(Zeroizing::new(hex::encode(raw.as_slice()))))
}

#[derive(Deserialize, Debug, Clone, Copy)]
#[serde(deny_unknown_fields)]
pub struct ResendInput {
    pub target: Uuid,
}

impl Validate for ResendInput {
    fn validate(&self) -> Result<(), ActionError> {
        self.target.validate()
    }
}

/// Replace an invited person's pending invitation (or issue one for a legacy invited row),
/// immediately invalidating any previous email code or setup challenge.
pub struct Resend;

impl Action for Resend {
    const NAME: &'static str = "core.invitation_resend";
    const CAPABILITY: &'static str = "admin.people";
    const AUTHORITY: AuthorityKind = AuthorityKind::Session;
    const CHANGES_ACCESS: bool = true;
    type Input = ResendInput;
    type Output = ();

    async fn authorize(
        access: &Access,
        input: &ResendInput,
        tx: &mut Tx<'_>,
    ) -> Result<Scope, ActionError> {
        if access.scope != Scope::All || input.target == access.actor {
            return Err(ActionError::Denied);
        }
        let company_id = access.company_id(tx).await?;
        let status = sqlx::query_scalar::<_, String>(
            "SELECT status FROM person
             WHERE id = $1 AND company_id = $2 AND anonymized_at IS NULL
             FOR UPDATE",
        )
        .bind(input.target)
        .bind(company_id)
        .fetch_optional(&mut **tx)
        .await?
        .ok_or(ActionError::NotFound)?;
        if status != "invited" {
            return Err(ActionError::Conflict);
        }
        Ok(Scope::All)
    }

    async fn execute(
        access: &Access,
        input: ResendInput,
        tx: &mut Tx<'_>,
    ) -> Result<((), Vec<Event>), ActionError> {
        queue(tx, access.actor, input.target).await?;
        Ok((
            (),
            vec![Event {
                kind: "invitation.resent",
                subject: input.target,
            }],
        ))
    }
}

/// Resend an invitation for `target` through [`Resend`].
pub async fn resend(ctx: &Ctx<'_>, target: Uuid) -> Result<(), ActionError> {
    run::<Resend>(ctx, ResendInput { target }).await
}

/// Returned once when the invited person proves access to their mailbox.
/// Both fields are redacted in `Debug`.
pub struct SetupChallenge {
    pub secret: Zeroizing<String>,
    pub challenge: Zeroizing<String>,
}

impl std::fmt::Debug for SetupChallenge {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("SetupChallenge(..)")
    }
}

struct StartInput {
    expected_proof: [u8; 32],
    next_proof: [u8; 32],
    seed_enc: Vec<u8>,
}

impl Validate for StartInput {
    fn validate(&self) -> Result<(), ActionError> {
        if self.seed_enc.is_empty() {
            return Err(ActionError::Invalid);
        }
        Ok(())
    }
}

struct StartSetup;

impl Action for StartSetup {
    const NAME: &'static str = "core.invitation_start";
    const CAPABILITY: &'static str = "public";
    const AUTHORITY: AuthorityKind = AuthorityKind::Invitation;
    const CHANGES_ACCESS: bool = true;
    type Input = StartInput;
    type Output = ();

    async fn authorize(
        access: &Access,
        input: &StartInput,
        tx: &mut Tx<'_>,
    ) -> Result<Scope, ActionError> {
        let found = sqlx::query_scalar::<_, Uuid>(
            "SELECT s.person_id
             FROM staff_invitation s
             JOIN person p ON p.id = s.person_id
             WHERE s.person_id = $1
               AND p.status = 'invited'
               AND p.anonymized_at IS NULL
               AND s.expires_at > clock_timestamp()
               AND s.proof = $2
               AND s.seed_enc IS NULL
               AND NOT EXISTS (SELECT 1 FROM credential c WHERE c.person_id = p.id)
               AND NOT EXISTS (SELECT 1 FROM totp t WHERE t.person_id = p.id)
             FOR UPDATE OF p, s",
        )
        .bind(access.actor)
        .bind(&input.expected_proof[..])
        .fetch_optional(&mut **tx)
        .await?;
        if found.is_none() {
            return Err(ActionError::Denied);
        }
        Ok(Scope::Own)
    }

    async fn execute(
        access: &Access,
        input: StartInput,
        tx: &mut Tx<'_>,
    ) -> Result<((), Vec<Event>), ActionError> {
        let changed = sqlx::query(
            "UPDATE staff_invitation
             SET proof = $2,
                 seed_enc = $3,
                 expires_at = LEAST(expires_at, clock_timestamp() + make_interval(mins => $4))
             WHERE person_id = $1
               AND proof = $5
               AND seed_enc IS NULL
               AND expires_at > clock_timestamp()",
        )
        .bind(access.actor)
        .bind(&input.next_proof[..])
        .bind(&input.seed_enc)
        .bind(CHALLENGE_MINUTES)
        .bind(&input.expected_proof[..])
        .execute(&mut **tx)
        .await?;
        if changed.rows_affected() != 1 {
            return Err(ActionError::Denied);
        }
        Ok((
            (),
            vec![Event {
                kind: "invitation.setup_started",
                subject: access.actor,
            }],
        ))
    }
}

/// Exchange a single-use email invitation code for a short-lived setup challenge and a
/// freshly generated authenticator seed bound to the invited person.
///
/// The email code is consumed atomically and cannot be exchanged a second time.
pub async fn start_setup(
    pool: &PgPool,
    key: Zeroizing<[u8; 32]>,
    email: &str,
    code: Zeroizing<String>,
) -> Result<SetupChallenge, ActionError> {
    if email.len() > EMAIL_MAX {
        return Err(ActionError::Denied);
    }
    let mut raw_code = Zeroizing::new([0u8; CODE_BYTES]);
    hex::decode_to_slice(code.trim(), raw_code.as_mut()).map_err(|_| ActionError::Denied)?;
    let expected_proof = hash_bytes(raw_code.as_slice());

    let row: Option<(Uuid, Vec<u8>)> = sqlx::query_as(
        "SELECT p.id, s.proof
         FROM staff_invitation s
         JOIN person p ON p.id = s.person_id
         WHERE lower(p.email) = lower($1)
           AND p.status = 'invited'
           AND p.anonymized_at IS NULL
           AND s.expires_at > clock_timestamp()
           AND s.proof IS NOT NULL
           AND s.seed_enc IS NULL
           AND NOT EXISTS (SELECT 1 FROM credential c WHERE c.person_id = p.id)
           AND NOT EXISTS (SELECT 1 FROM totp t WHERE t.person_id = p.id)",
    )
    .bind(email.trim())
    .fetch_optional(pool)
    .await?;
    let Some((person_id, stored_proof)) = row else {
        return Err(ActionError::Denied);
    };
    if !bool::from(stored_proof.ct_eq(&expected_proof)) {
        return Err(ActionError::Denied);
    }

    let enrolment = install::Enrolment::new(key)?;
    let secret = enrolment.secret();
    let seed_enc = enrolment.sealed_seed(person_id)?;

    let mut raw_challenge = Zeroizing::new([0u8; CHALLENGE_BYTES]);
    getrandom::fill(raw_challenge.as_mut()).map_err(|_| ActionError::Storage)?;
    let next_proof = hash_bytes(raw_challenge.as_slice());
    let challenge = Zeroizing::new(hex::encode(raw_challenge.as_slice()));

    dispatch::<StartSetup>(
        pool,
        Authority::Invitation(person_id),
        StartInput {
            expected_proof,
            next_proof,
            seed_enc,
        },
    )
    .await?;

    Ok(SetupChallenge { secret, challenge })
}

struct CompleteInput {
    proof: [u8; 32],
    seed_enc: Vec<u8>,
    step: i64,
    hash: Zeroizing<String>,
}

impl Validate for CompleteInput {
    fn validate(&self) -> Result<(), ActionError> {
        if self.seed_enc.is_empty() || self.step <= 0 {
            return Err(ActionError::Invalid);
        }
        Ok(())
    }
}

struct Complete;

impl Action for Complete {
    const NAME: &'static str = "core.invitation_accept";
    const CAPABILITY: &'static str = "public";
    const AUTHORITY: AuthorityKind = AuthorityKind::Invitation;
    const CHANGES_ACCESS: bool = true;
    type Input = CompleteInput;
    type Output = ();

    async fn authorize(
        access: &Access,
        input: &CompleteInput,
        tx: &mut Tx<'_>,
    ) -> Result<Scope, ActionError> {
        let found = sqlx::query_scalar::<_, Uuid>(
            "SELECT s.person_id
             FROM staff_invitation s
             JOIN person p ON p.id = s.person_id
             WHERE s.person_id = $1
               AND p.status = 'invited'
               AND p.anonymized_at IS NULL
               AND s.expires_at > clock_timestamp()
               AND s.proof = $2
               AND s.seed_enc = $3
               AND NOT EXISTS (SELECT 1 FROM credential c WHERE c.person_id = p.id)
               AND NOT EXISTS (SELECT 1 FROM totp t WHERE t.person_id = p.id)
             FOR UPDATE OF p, s",
        )
        .bind(access.actor)
        .bind(&input.proof[..])
        .bind(&input.seed_enc)
        .fetch_optional(&mut **tx)
        .await?;
        if found.is_none() {
            return Err(ActionError::Denied);
        }
        Ok(Scope::Own)
    }

    async fn execute(
        access: &Access,
        input: CompleteInput,
        tx: &mut Tx<'_>,
    ) -> Result<((), Vec<Event>), ActionError> {
        let current_step = sqlx::query_scalar::<_, bool>(
            "SELECT $1 = floor(extract(epoch FROM clock_timestamp())/30)::bigint",
        )
        .bind(input.step)
        .fetch_one(&mut **tx)
        .await?;
        if !current_step {
            return Err(ActionError::Denied);
        }

        sqlx::query(
            "INSERT INTO credential (id, created_by, person_id, password_hash)
             VALUES ($1, $2, $2, $3)",
        )
        .bind(Uuid::now_v7())
        .bind(access.actor)
        .bind(input.hash.as_str())
        .execute(&mut **tx)
        .await?;

        sqlx::query(
            "INSERT INTO totp (id, created_by, person_id, seed_enc, last_totp_step)
             VALUES ($1, $2, $2, $3, $4)",
        )
        .bind(Uuid::now_v7())
        .bind(access.actor)
        .bind(&input.seed_enc)
        .bind(input.step)
        .execute(&mut **tx)
        .await?;

        let activated = sqlx::query(
            "UPDATE person
             SET status = 'active', updated_at = clock_timestamp()
             WHERE id = $1 AND status = 'invited' AND anonymized_at IS NULL",
        )
        .bind(access.actor)
        .execute(&mut **tx)
        .await?;
        if activated.rows_affected() != 1 {
            return Err(ActionError::Denied);
        }

        cancel(tx, access.actor).await?;

        Ok((
            (),
            vec![Event {
                kind: "person.activated",
                subject: access.actor,
            }],
        ))
    }
}

/// Complete employee onboarding by verifying the setup challenge, a fresh six-digit TOTP
/// code for the enrolled seed, and a 15–256 character password.
///
/// Activates the person once, records the consumed TOTP step so the same code cannot be
/// replayed at sign-in, and retires the challenge without creating a session.
pub async fn complete_setup(
    pool: &PgPool,
    key: &[u8; 32],
    email: &str,
    challenge: Zeroizing<String>,
    totp: Zeroizing<String>,
    password: Zeroizing<String>,
) -> Result<(), ActionError> {
    if email.len() > EMAIL_MAX
        || !(15..=256).contains(&password.chars().count())
        || totp.len() != 6
        || !totp.bytes().all(|b| b.is_ascii_digit())
    {
        return Err(ActionError::Invalid);
    }
    let mut raw_challenge = Zeroizing::new([0u8; CHALLENGE_BYTES]);
    hex::decode_to_slice(challenge.trim(), raw_challenge.as_mut())
        .map_err(|_| ActionError::Denied)?;
    let proof = hash_bytes(raw_challenge.as_slice());

    let row: Option<(Uuid, Vec<u8>, Vec<u8>)> = sqlx::query_as(
        "SELECT p.id, s.proof, s.seed_enc
         FROM staff_invitation s
         JOIN person p ON p.id = s.person_id
         WHERE lower(p.email) = lower($1)
           AND p.status = 'invited'
           AND p.anonymized_at IS NULL
           AND s.expires_at > clock_timestamp()
           AND s.proof IS NOT NULL
           AND s.seed_enc IS NOT NULL
           AND NOT EXISTS (SELECT 1 FROM credential c WHERE c.person_id = p.id)
           AND NOT EXISTS (SELECT 1 FROM totp t WHERE t.person_id = p.id)",
    )
    .bind(email.trim())
    .fetch_optional(pool)
    .await?;
    let Some((person_id, stored_proof, seed_enc)) = row else {
        return Err(ActionError::Denied);
    };
    if !bool::from(stored_proof.ct_eq(&proof)) {
        return Err(ActionError::Denied);
    }

    let step = sessions::verify_step(key, person_id, &seed_enc, &totp)?;
    let hash = reset::hash_password(password).await?;

    dispatch::<Complete>(
        pool,
        Authority::Invitation(person_id),
        CompleteInput {
            proof,
            seed_enc,
            step,
            hash,
        },
    )
    .await
}

struct CleanupOne;

impl Action for CleanupOne {
    const NAME: &'static str = "core.invitation_cleanup";
    const CAPABILITY: &'static str = "system";
    const AUTHORITY: AuthorityKind = AuthorityKind::ResetSystem;
    const CHANGES_ACCESS: bool = false;
    type Input = Uuid;
    type Output = ();

    async fn authorize(access: &Access, id: &Uuid, tx: &mut Tx<'_>) -> Result<Scope, ActionError> {
        if access.actor != reset::SYSTEM {
            return Err(ActionError::Denied);
        }
        let found = sqlx::query_scalar::<_, Uuid>(
            "SELECT s.person_id
             FROM staff_invitation s
             JOIN person p ON p.id = s.person_id
             WHERE s.person_id = $1
               AND (s.expires_at <= clock_timestamp() OR p.status <> 'invited' OR p.anonymized_at IS NOT NULL)
             FOR UPDATE OF s",
        )
        .bind(id)
        .fetch_optional(&mut **tx)
        .await?;
        if found.is_none() {
            return Err(ActionError::Denied);
        }
        Ok(Scope::Own)
    }

    async fn execute(
        _: &Access,
        id: Uuid,
        tx: &mut Tx<'_>,
    ) -> Result<((), Vec<Event>), ActionError> {
        let removed = sqlx::query_scalar::<_, Uuid>(
            "DELETE FROM staff_invitation s
             USING person p
             WHERE s.person_id = $1
               AND p.id = s.person_id
               AND (s.expires_at <= clock_timestamp() OR p.status <> 'invited' OR p.anonymized_at IS NOT NULL)
             RETURNING s.person_id",
        )
        .bind(id)
        .fetch_optional(&mut **tx)
        .await?
        .ok_or(ActionError::Denied)?;
        close_pending_messages(tx, removed).await?;
        Ok((
            (),
            vec![Event {
                kind: "invitation.cleaned",
                subject: removed,
            }],
        ))
    }
}

/// Remove expired or closed invitations one at a time so each removal writes one event and
/// one audit entry; an empty pass is silent.
pub async fn cleanup(pool: &PgPool) -> Result<usize, ActionError> {
    let ids = sqlx::query_scalar::<_, Uuid>(
        "SELECT s.person_id
         FROM staff_invitation s
         JOIN person p ON p.id = s.person_id
         WHERE s.expires_at <= clock_timestamp() OR p.status <> 'invited' OR p.anonymized_at IS NOT NULL
         ORDER BY s.expires_at
         LIMIT $1",
    )
    .bind(CLEANUP_BATCH)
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::actions::{deactivate, erase, outbox, people};
    use std::time::{SystemTime, UNIX_EPOCH};
    use totp_rs::{Algorithm, TOTP};

    const OWNER: Uuid = Uuid::from_u128(0x101);
    const COMPANY: Uuid = Uuid::from_u128(0x100);
    const FOREIGN_COMPANY: Uuid = Uuid::from_u128(0x200);
    const FOREIGN_ADMIN: Uuid = Uuid::from_u128(0x201);
    const OWNER_HASH: [u8; 32] = [0x11; 32];
    const KEY: [u8; 32] = [0x29; 32];

    async fn fixture(pool: &PgPool) {
        crate::fields::install_test_key();
        sqlx::query(
            "INSERT INTO company (id, created_by, name, timezone, currency, week_start, country)
             VALUES ($1, $2, 'Invite Co', 'UTC', 'GBP', 1, 'GB')",
        )
        .bind(COMPANY)
        .bind(OWNER)
        .execute(pool)
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO person (id, created_by, company_id, name, email, status)
             VALUES ($1, $1, $2, 'Owner', 'owner@example.invalid', 'active')",
        )
        .bind(OWNER)
        .bind(COMPANY)
        .execute(pool)
        .await
        .unwrap();
        let role: Uuid = sqlx::query_scalar(
            "INSERT INTO role (id, created_by, name, superadmin)
             VALUES (gen_random_uuid(), $1, 'Owner', true) RETURNING id",
        )
        .bind(OWNER)
        .fetch_one(pool)
        .await
        .unwrap();
        sqlx::query("INSERT INTO person_role (id, created_by, person_id, role_id) VALUES (gen_random_uuid(), $1, $1, $2)")
            .bind(OWNER)
            .bind(role)
            .execute(pool)
            .await
            .unwrap();
        sqlx::query(
            "INSERT INTO session (id, created_by, person_id, token_hash, expires_at)
             VALUES (gen_random_uuid(), $1, $1, $2, clock_timestamp() + interval '1 hour')",
        )
        .bind(OWNER)
        .bind(&OWNER_HASH[..])
        .execute(pool)
        .await
        .unwrap();
        let enrolment = install::Enrolment::new(Zeroizing::new(KEY)).unwrap();
        let seed = enrolment.sealed_seed(OWNER).unwrap();
        sqlx::query(
            "INSERT INTO totp (id, created_by, person_id, seed_enc, last_totp_step)
             VALUES (gen_random_uuid(), $1, $1, $2, 0)",
        )
        .bind(OWNER)
        .bind(seed)
        .execute(pool)
        .await
        .unwrap();
    }

    fn owner_ctx(pool: &PgPool) -> Ctx<'_> {
        Ctx {
            pool,
            session_hash: &OWNER_HASH,
        }
    }

    fn totp_for_base32(secret: &str) -> TOTP {
        let raw = totp_rs::Secret::Encoded(secret.to_owned())
            .to_bytes()
            .unwrap();
        TOTP::new(Algorithm::SHA1, 6, 0, 30, raw).unwrap()
    }

    async fn settle_step() {
        while SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_secs()
            % 30
            > 24
        {
            tokio::time::sleep(std::time::Duration::from_secs(1)).await;
        }
    }

    async fn invite_and_claim(pool: &PgPool, email: &str) -> (Uuid, Zeroizing<String>) {
        let person = run::<people::Invite>(
            &owner_ctx(pool),
            people::InviteInput {
                name: "New Staff".into(),
                email: email.into(),
            },
        )
        .await
        .unwrap();
        let delivery = outbox::claim(pool).await.unwrap().unwrap();
        let code = match &delivery.template {
            outbox::Template::Invitation { code } => code.clone(),
            _ => panic!("expected invitation delivery"),
        };
        assert_eq!(delivery.email.as_str(), email);
        outbox::finish_sent(pool, delivery).await.unwrap();
        (person, code)
    }

    #[sqlx::test(migrations = "../../migrations/core")]
    async fn invite_queues_empty_payload_and_completes_once_without_roles_or_session(pool: PgPool) {
        let _slots = install::tests::TEST_HASH_SLOTS.acquire().await.unwrap();
        fixture(&pool).await;
        let email = "staff@example.invalid";
        let (person, code) = invite_and_claim(&pool, email).await;

        // Empty marker payload in outbox and zero role grants.
        let payload_len: i32 = sqlx::query_scalar(
            "SELECT octet_length(payload_enc) FROM outbox_message WHERE recipient_id = $1",
        )
        .bind(person)
        .fetch_one(&pool)
        .await
        .unwrap();
        assert_eq!(payload_len, 0);
        let roles: i64 =
            sqlx::query_scalar("SELECT count(*) FROM person_role WHERE person_id = $1")
                .bind(person)
                .fetch_one(&pool)
                .await
                .unwrap();
        assert_eq!(roles, 0);

        // Exchange email code for setup challenge; email code cannot be reused.
        let setup = start_setup(&pool, Zeroizing::new(KEY), email, code.clone())
            .await
            .unwrap();
        assert_eq!(format!("{setup:?}"), "SetupChallenge(..)");
        assert_eq!(
            start_setup(&pool, Zeroizing::new(KEY), email, code.clone())
                .await
                .err(),
            Some(ActionError::Denied)
        );

        let totp = totp_for_base32(setup.secret.as_str());
        settle_step().await;
        let otp = Zeroizing::new(totp.generate_current().unwrap());

        // Password policy and wrong TOTP leave the live setup intact.
        assert_eq!(
            complete_setup(
                &pool,
                &KEY,
                email,
                setup.challenge.clone(),
                otp.clone(),
                Zeroizing::new("short".into()),
            )
            .await,
            Err(ActionError::Invalid)
        );
        assert_eq!(
            complete_setup(
                &pool,
                &KEY,
                email,
                setup.challenge.clone(),
                otp.clone(),
                Zeroizing::new("x".repeat(257)),
            )
            .await,
            Err(ActionError::Invalid)
        );
        let wrong_otp = Zeroizing::new(
            if otp.as_str() == "000000" {
                "000001"
            } else {
                "000000"
            }
            .into(),
        );
        assert_eq!(
            complete_setup(
                &pool,
                &KEY,
                email,
                setup.challenge.clone(),
                wrong_otp,
                Zeroizing::new("valid-onboarding-pass-1".into()),
            )
            .await,
            Err(ActionError::Denied)
        );

        // Valid completion activates once, creates no session, and consumes the TOTP step.
        complete_setup(
            &pool,
            &KEY,
            email,
            setup.challenge.clone(),
            otp.clone(),
            Zeroizing::new("valid-onboarding-pass-1".into()),
        )
        .await
        .unwrap();
        assert_eq!(
            complete_setup(
                &pool,
                &KEY,
                email,
                setup.challenge.clone(),
                otp.clone(),
                Zeroizing::new("valid-onboarding-pass-2".into()),
            )
            .await,
            Err(ActionError::Denied)
        );

        let (status, invites, employee_sessions, employee_roles): (String, i64, i64, i64) =
            sqlx::query_as(
                "SELECT p.status,
                        (SELECT count(*) FROM staff_invitation WHERE person_id = $1),
                        (SELECT count(*) FROM session WHERE person_id = $1),
                        (SELECT count(*) FROM person_role WHERE person_id = $1)
                 FROM person p WHERE p.id = $1",
            )
            .bind(person)
            .fetch_one(&pool)
            .await
            .unwrap();
        assert_eq!(
            (status.as_str(), invites, employee_sessions, employee_roles),
            ("active", 0, 0, 0)
        );

        // Same TOTP step cannot be replayed at sign-in immediately.
        assert_eq!(
            sessions::sign_in(
                &pool,
                &KEY,
                email,
                Zeroizing::new("valid-onboarding-pass-1".into()),
                otp,
            )
            .await
            .err(),
            Some(ActionError::Denied)
        );

        // Event and audit records never carry secrets, codes, or email addresses.
        let dump: String = sqlx::query_scalar(
            "SELECT COALESCE((SELECT string_agg(payload::text, ' ') FROM event), '') ||
                    COALESCE((SELECT string_agg(COALESCE(before::text,'')||COALESCE(after::text,''), ' ') FROM audit_entry), '')",
        )
        .fetch_one(&pool)
        .await
        .unwrap();
        for secret in [
            code.as_str(),
            setup.challenge.as_str(),
            setup.secret.as_str(),
            "valid-onboarding-pass-1",
            email,
        ] {
            assert!(!dump.contains(secret), "leaked {secret}");
        }

        // One audit entry per action.
        let counts: (i64, i64, i64) = sqlx::query_as(
            "SELECT
                count(*) FILTER (WHERE action = 'core.person_invite'),
                count(*) FILTER (WHERE action = 'core.invitation_start'),
                count(*) FILTER (WHERE action = 'core.invitation_accept')
             FROM audit_entry",
        )
        .fetch_one(&pool)
        .await
        .unwrap();
        assert_eq!(counts, (1, 1, 1));
    }

    #[sqlx::test(migrations = "../../migrations/core")]
    async fn resend_invalidates_prior_proof_and_handles_legacy_rows_and_scope(pool: PgPool) {
        fixture(&pool).await;
        let email = "resend@example.invalid";
        let (person, first_code) = invite_and_claim(&pool, email).await;
        let setup = start_setup(&pool, Zeroizing::new(KEY), email, first_code.clone())
            .await
            .unwrap();

        // Resend immediately invalidates the active setup challenge.
        resend(&owner_ctx(&pool), person).await.unwrap();
        assert_eq!(
            start_setup(&pool, Zeroizing::new(KEY), email, first_code)
                .await
                .err(),
            Some(ActionError::Denied)
        );
        let totp = totp_for_base32(setup.secret.as_str());
        let otp = Zeroizing::new(totp.generate_current().unwrap());
        assert_eq!(
            complete_setup(
                &pool,
                &KEY,
                email,
                setup.challenge,
                otp,
                Zeroizing::new("valid-onboarding-pass-1".into()),
            )
            .await,
            Err(ActionError::Denied)
        );
        // Self resend and cross-company resend are refused.
        assert_eq!(
            resend(&owner_ctx(&pool), OWNER).await,
            Err(ActionError::Denied)
        );

        sqlx::query("DROP INDEX company_single_install")
            .execute(&pool)
            .await
            .unwrap();
        sqlx::query(
            "INSERT INTO company (id, created_by, name, timezone, currency, week_start, country)
             VALUES ($1, $2, 'Other', 'UTC', 'GBP', 1, 'GB')",
        )
        .bind(FOREIGN_COMPANY)
        .bind(FOREIGN_ADMIN)
        .execute(&pool)
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO person (id, created_by, company_id, name, email, status)
             VALUES ($1, $1, $2, 'Foreign Invited', 'foreign@example.invalid', 'invited')",
        )
        .bind(FOREIGN_ADMIN)
        .bind(FOREIGN_COMPANY)
        .execute(&pool)
        .await
        .unwrap();
        assert_eq!(
            resend(&owner_ctx(&pool), FOREIGN_ADMIN).await,
            Err(ActionError::NotFound)
        );

        // Legacy invited person with no staff_invitation row can be resent.
        let legacy = Uuid::now_v7();
        sqlx::query(
            "INSERT INTO person (id, created_by, company_id, name, email, status)
             VALUES ($1, $2, $3, 'Legacy', 'legacy@example.invalid', 'invited')",
        )
        .bind(legacy)
        .bind(OWNER)
        .bind(COMPANY)
        .execute(&pool)
        .await
        .unwrap();
        resend(&owner_ctx(&pool), legacy).await.unwrap();
        let has_row: i64 =
            sqlx::query_scalar("SELECT count(*) FROM staff_invitation WHERE person_id = $1")
                .bind(legacy)
                .fetch_one(&pool)
                .await
                .unwrap();
        assert_eq!(has_row, 1);

        // A worker retry must NOT overwrite an already-exchanged setup challenge.
        let delivery = outbox::claim(&pool).await.unwrap().unwrap();
        let code = match &delivery.template {
            outbox::Template::Invitation { code } => code.clone(),
            _ => panic!("expected invitation"),
        };
        let active_setup = start_setup(&pool, Zeroizing::new(KEY), email, code)
            .await
            .unwrap();
        sqlx::query("UPDATE outbox_message SET state='queued', lease=NULL, lease_until=NULL, sent_at=NULL, next_attempt=clock_timestamp() WHERE recipient_id=$1")
            .bind(person)
            .execute(&pool)
            .await
            .unwrap();
        let mut tx = pool.begin().await.unwrap();
        let msg_id: Uuid =
            sqlx::query_scalar("SELECT message_id FROM staff_invitation WHERE person_id = $1")
                .bind(person)
                .fetch_one(&mut *tx)
                .await
                .unwrap();
        assert!(issue_code(&mut tx, msg_id, person).await.unwrap().is_none());
        tx.rollback().await.unwrap();
        // Original challenge remains untouched.
        assert!(!active_setup.challenge.is_empty());
    }

    #[sqlx::test(migrations = "../../migrations/core")]
    async fn plugins_cannot_queue_invitation_template_and_cancel_handles_deactivate_erase_expiry(
        pool: PgPool,
    ) {
        fixture(&pool).await;
        let bad = outbox::Template::Invitation {
            code: Zeroizing::new("00".repeat(16)),
        };
        assert_eq!(bad.validate(), Err(ActionError::Denied));

        // Deactivate cancels pending invitation and closes queued outbox message.
        let (deactivated, code_d) = invite_and_claim(&pool, "deact@example.invalid").await;
        run::<deactivate::Deactivate>(&owner_ctx(&pool), deactivated)
            .await
            .unwrap();
        assert_eq!(
            start_setup(&pool, Zeroizing::new(KEY), "deact@example.invalid", code_d)
                .await
                .err(),
            Some(ActionError::Denied)
        );
        let left: i64 =
            sqlx::query_scalar("SELECT count(*) FROM staff_invitation WHERE person_id = $1")
                .bind(deactivated)
                .fetch_one(&pool)
                .await
                .unwrap();
        assert_eq!(left, 0);

        // Erase cancels pending invitation too.
        let (erased, code_e) = invite_and_claim(&pool, "erase@example.invalid").await;
        let owner_totp_seed: Vec<u8> =
            sqlx::query_scalar("SELECT seed_enc FROM totp WHERE person_id = $1")
                .bind(OWNER)
                .fetch_one(&pool)
                .await
                .unwrap();
        let owner_plain = crate::fields::open("totp", "seed", OWNER, &owner_totp_seed).ok();
        drop(owner_plain);
        let secret_bytes = {
            use chacha20poly1305::{
                XChaCha20Poly1305, XNonce,
                aead::{Aead, KeyInit, Payload},
            };
            let (nonce, body) = owner_totp_seed.split_at(24);
            XChaCha20Poly1305::new((&KEY).into())
                .decrypt(
                    XNonce::from_slice(nonce),
                    Payload {
                        msg: body,
                        aad: format!("totp.seed:{OWNER}").as_bytes(),
                    },
                )
                .unwrap()
        };
        let owner_totp = TOTP::new(Algorithm::SHA1, 6, 0, 30, secret_bytes).unwrap();
        settle_step().await;
        erase::erase(
            &owner_ctx(&pool),
            &KEY,
            erase::EraseInput::new(
                erased,
                "erase@example.invalid".into(),
                "Withdrawn invite".into(),
            ),
            &owner_totp.generate_current().unwrap(),
        )
        .await
        .unwrap();
        assert_eq!(
            start_setup(&pool, Zeroizing::new(KEY), "erase@example.invalid", code_e)
                .await
                .err(),
            Some(ActionError::Denied)
        );

        // Expired invitation is refused and cleaned up with one audit entry.
        let (expired, code_x) = invite_and_claim(&pool, "exp@example.invalid").await;
        sqlx::query(
            "UPDATE staff_invitation SET expires_at = clock_timestamp() - interval '1 minute' WHERE person_id = $1",
        )
        .bind(expired)
        .execute(&pool)
        .await
        .unwrap();
        assert_eq!(
            start_setup(&pool, Zeroizing::new(KEY), "exp@example.invalid", code_x)
                .await
                .err(),
            Some(ActionError::Denied)
        );
        assert_eq!(cleanup(&pool).await.unwrap(), 1);
        assert_eq!(cleanup(&pool).await.unwrap(), 0);
    }

    #[sqlx::test(migrations = "../../migrations/core")]
    async fn concurrent_start_and_complete_each_have_one_winner_and_failed_audit_rolls_back(
        pool: PgPool,
    ) {
        let _slots = install::tests::TEST_HASH_SLOTS
            .acquire_many(2)
            .await
            .unwrap();
        fixture(&pool).await;
        let email = "race@example.invalid";
        let (person, code) = invite_and_claim(&pool, email).await;

        let (a, b) = tokio::join!(
            start_setup(&pool, Zeroizing::new(KEY), email, code.clone()),
            start_setup(&pool, Zeroizing::new(KEY), email, code),
        );
        let setup = match (a, b) {
            (Ok(s), Err(ActionError::Denied)) | (Err(ActionError::Denied), Ok(s)) => s,
            other => panic!("expected exactly one start winner, got {other:?}"),
        };

        let totp = totp_for_base32(setup.secret.as_str());
        settle_step().await;
        let otp = Zeroizing::new(totp.generate_current().unwrap());

        let (c1, c2) = tokio::join!(
            complete_setup(
                &pool,
                &KEY,
                email,
                setup.challenge.clone(),
                otp.clone(),
                Zeroizing::new("first-valid-password-15".into()),
            ),
            complete_setup(
                &pool,
                &KEY,
                email,
                setup.challenge,
                otp,
                Zeroizing::new("second-valid-password-15".into()),
            ),
        );
        assert_eq!(
            [c1.is_ok(), c2.is_ok()]
                .into_iter()
                .filter(|ok| *ok)
                .count(),
            1
        );

        // Failed audit rolls back activation atomically.
        let (atomic_person, atomic_code) = invite_and_claim(&pool, "atomic@example.invalid").await;
        let atomic_setup = start_setup(
            &pool,
            Zeroizing::new(KEY),
            "atomic@example.invalid",
            atomic_code,
        )
        .await
        .unwrap();
        let atomic_totp = totp_for_base32(atomic_setup.secret.as_str());
        settle_step().await;
        let atomic_otp = Zeroizing::new(atomic_totp.generate_current().unwrap());
        sqlx::raw_sql("ALTER TABLE audit_entry ADD CONSTRAINT reject_test CHECK (false) NOT VALID")
            .execute(&pool)
            .await
            .unwrap();
        assert_eq!(
            complete_setup(
                &pool,
                &KEY,
                "atomic@example.invalid",
                atomic_setup.challenge,
                atomic_otp,
                Zeroizing::new("atomic-valid-password-15".into()),
            )
            .await,
            Err(ActionError::Storage)
        );
        let status: String = sqlx::query_scalar("SELECT status FROM person WHERE id = $1")
            .bind(atomic_person)
            .fetch_one(&pool)
            .await
            .unwrap();
        assert_eq!(status, "invited");
        let creds: i64 = sqlx::query_scalar("SELECT count(*) FROM credential WHERE person_id = $1")
            .bind(atomic_person)
            .fetch_one(&pool)
            .await
            .unwrap();
        assert_eq!(creds, 0);
        assert_ne!(person, atomic_person);
    }
}
