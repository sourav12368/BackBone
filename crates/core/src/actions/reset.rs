use super::*;
use argon2::{Argon2, PasswordHasher, password_hash::SaltString};
use chacha20poly1305::{
    XChaCha20Poly1305, XNonce,
    aead::{Aead, AeadCore, KeyInit, OsRng, Payload, rand_core::RngCore},
};
use sha2::{Digest, Sha256};
use subtle::ConstantTimeEq;
use zeroize::Zeroizing;

pub(super) const SYSTEM: Uuid = Uuid::from_u128(0x00000000000070008000000000000001);

struct Request {
    recipient: Uuid,
    email: String,
    id: Uuid,
    digest: [u8; 32],
    encrypted: Vec<u8>,
}

pub async fn request(pool: &PgPool, key: &[u8; 32], email: &str) -> Result<(), ActionError> {
    let row = sqlx::query!(
        "SELECT p.id,p.email FROM person p JOIN totp t ON p.id=t.person_id
        JOIN credential c ON p.id=c.person_id WHERE lower(p.email)=lower($1) AND p.status='active'",
        email.trim()
    )
    .fetch_optional(pool)
    .await?
    .ok_or(ActionError::Denied)?;
    let id = Uuid::now_v7();
    let mut code = Zeroizing::new([0u8; 16]);
    OsRng.fill_bytes(code.as_mut());
    let cipher = XChaCha20Poly1305::new(key.into());
    let nonce = XChaCha20Poly1305::generate_nonce(&mut OsRng);
    let mut encrypted = nonce.to_vec();
    encrypted.extend(
        cipher
            .encrypt(
                &nonce,
                Payload {
                    msg: code.as_slice(),
                    aad: format!("reset:{id}:{}", row.email).as_bytes(),
                },
            )
            .map_err(|_| ActionError::Storage)?,
    );
    let input = Request {
        recipient: row.id,
        email: row.email,
        id,
        digest: Sha256::digest(code.as_slice()).into(),
        encrypted,
    };
    dispatch::<Issue>(pool, Authority::ResetSystem, input).await
}

impl Validate for Request {
    fn validate(&self) -> Result<(), ActionError> {
        if self.email.len() > 254 {
            return Err(ActionError::Invalid);
        }
        Ok(())
    }
}

struct Issue;
impl Action for Issue {
    const NAME: &'static str = "core.reset_request";
    const CAPABILITY: &'static str = "public";
    const AUTHORITY: AuthorityKind = AuthorityKind::ResetSystem;
    const CHANGES_ACCESS: bool = false;
    type Input = Request;
    type Output = ();
    async fn authorize(_: &Access, input: &Request, tx: &mut Tx<'_>) -> Result<Scope, ActionError> {
        sqlx::query_scalar!(
            "SELECT id FROM person WHERE id=$1 AND email=$2 AND status='active' FOR UPDATE",
            input.recipient,
            input.email
        )
        .fetch_optional(&mut **tx)
        .await?
        .ok_or(ActionError::Denied)?;
        Ok(Scope::Own)
    }
    async fn execute(
        _: &Access,
        input: Request,
        tx: &mut Tx<'_>,
    ) -> Result<((), Vec<Event>), ActionError> {
        sqlx::query!(
            "DELETE FROM password_reset WHERE person_id=$1",
            input.recipient
        )
        .execute(&mut **tx)
        .await?;
        sqlx::query!(
            "INSERT INTO password_reset(id,created_by,person_id,code_digest,expires_at,outbox_enc)
            VALUES ($1,$2,$3,$4,clock_timestamp()+interval '15 minutes',$5)",
            input.id,
            SYSTEM,
            input.recipient,
            &input.digest[..],
            input.encrypted
        )
        .execute(&mut **tx)
        .await?;
        Ok((
            (),
            vec![Event {
                kind: "password.requested",
                subject: input.recipient,
            }],
        ))
    }
}

pub(super) async fn hash_password(
    password: Zeroizing<String>,
) -> Result<Zeroizing<String>, ActionError> {
    let permit = sessions::HASH_SLOTS
        .try_acquire()
        .map_err(|_| ActionError::Denied)?;
    let hash = tokio::task::spawn_blocking(move || {
        let _permit = permit;
        Argon2::default()
            .hash_password(password.as_bytes(), &SaltString::generate(&mut OsRng))
            .map(|h| Zeroizing::new(h.to_string()))
            .map_err(|_| ActionError::Storage)
    })
    .await
    .map_err(|_| ActionError::Storage)??;
    Ok(hash)
}

struct Verified {
    id: Uuid,
    seed: Vec<u8>,
    step: i64,
    hash: Zeroizing<String>,
}

pub async fn complete(
    pool: &PgPool,
    key: &[u8; 32],
    email: &str,
    code: Zeroizing<String>,
    totp: Zeroizing<String>,
    password: Zeroizing<String>,
) -> Result<(), ActionError> {
    if !(15..=256).contains(&password.chars().count()) || totp.len() != 6 || email.len() > 254 {
        return Err(ActionError::Invalid);
    }
    let mut bytes = Zeroizing::new([0u8; 16]);
    hex::decode_to_slice(code.trim(), bytes.as_mut()).map_err(|_| ActionError::Denied)?;
    let row = sqlx::query!(
        "SELECT r.id,p.id AS actor,r.code_digest,t.seed_enc FROM password_reset r
        JOIN person p ON p.id=r.person_id JOIN totp t ON t.person_id=p.id
        WHERE lower(p.email)=lower($1) AND r.expires_at>clock_timestamp() AND p.status='active'",
        email.trim()
    )
    .fetch_optional(pool)
    .await?
    .ok_or(ActionError::Denied)?;
    if !bool::from(row.code_digest.ct_eq(&Sha256::digest(bytes.as_slice()))) {
        return Err(ActionError::Denied);
    }
    let step = sessions::verify_step(key, row.actor, &row.seed_enc, &totp)?;
    let hash = hash_password(password).await?;
    dispatch::<Complete>(
        pool,
        Authority::ResetVerified(row.actor),
        Verified {
            id: row.id,
            seed: row.seed_enc,
            step,
            hash,
        },
    )
    .await
}

impl Validate for Verified {
    fn validate(&self) -> Result<(), ActionError> {
        self.id.validate()
    }
}

struct Complete;
impl Action for Complete {
    const NAME: &'static str = "core.password_reset";
    const CAPABILITY: &'static str = "self";
    const AUTHORITY: AuthorityKind = AuthorityKind::ResetVerified;
    const CHANGES_ACCESS: bool = true;
    type Input = Verified;
    type Output = ();
    async fn authorize(
        access: &Access,
        input: &Verified,
        tx: &mut Tx<'_>,
    ) -> Result<Scope, ActionError> {
        sqlx::query_scalar!(
            "SELECT r.id FROM password_reset r JOIN person p ON p.id=r.person_id
            JOIN totp t ON t.person_id=p.id WHERE r.id=$1 AND p.id=$2 AND p.status='active'
            AND t.seed_enc=$3 AND r.expires_at>clock_timestamp() FOR UPDATE OF r",
            input.id,
            access.actor,
            &input.seed
        )
        .fetch_optional(&mut **tx)
        .await?
        .ok_or(ActionError::Denied)?;
        Ok(Scope::Own)
    }
    async fn execute(
        access: &Access,
        input: Verified,
        tx: &mut Tx<'_>,
    ) -> Result<((), Vec<Event>), ActionError> {
        sessions::consume_step(tx, access.actor, input.step).await?;
        let result = sqlx::query!(
            "UPDATE credential SET password_hash=$1,updated_at=now() WHERE person_id=$2",
            input.hash.as_str(),
            access.actor
        )
        .execute(&mut **tx)
        .await?;
        if result.rows_affected() != 1 {
            return Err(ActionError::Denied);
        }
        sqlx::query!("DELETE FROM session WHERE person_id = $1", access.actor)
            .execute(&mut **tx)
            .await?;
        sqlx::query!("DELETE FROM password_reset WHERE id=$1", input.id)
            .execute(&mut **tx)
            .await?;
        Ok((
            (),
            vec![Event {
                kind: "password.changed",
                subject: access.actor,
            }],
        ))
    }
}

pub struct Delivery {
    pub email: String,
    pub code: Zeroizing<String>,
    lease: Uuid,
}

#[derive(Serialize)]
struct Claimed {
    id: Uuid,
    lease: Uuid,
    email: String,
    encrypted: Vec<u8>,
}

pub async fn claim(pool: &PgPool, key: &[u8; 32]) -> Result<Option<Delivery>, ActionError> {
    let row = match dispatch::<Claim>(pool, Authority::ResetSystem, Uuid::now_v7()).await {
        Ok(Some(row)) => row,
        Ok(None) | Err(ActionError::Denied) => return Ok(None),
        Err(e) => return Err(e),
    };
    let (nonce, ciphertext) = row
        .encrypted
        .split_at_checked(24)
        .ok_or(ActionError::Storage)?;
    let code = Zeroizing::new(
        XChaCha20Poly1305::new(key.into())
            .decrypt(
                XNonce::from_slice(nonce),
                Payload {
                    msg: ciphertext,
                    aad: format!("reset:{}:{}", row.id, row.email).as_bytes(),
                },
            )
            .map_err(|_| ActionError::Storage)?,
    );
    Ok(Some(Delivery {
        email: row.email,
        code: Zeroizing::new(hex::encode(code.as_slice())),
        lease: row.lease,
    }))
}

struct Claim;
impl Action for Claim {
    const NAME: &'static str = "core.reset_claim";
    const CAPABILITY: &'static str = "system";
    const AUTHORITY: AuthorityKind = AuthorityKind::ResetSystem;
    const CHANGES_ACCESS: bool = false;
    type Input = Uuid;
    type Output = Option<Claimed>;
    async fn authorize(access: &Access, _: &Uuid, _: &mut Tx<'_>) -> Result<Scope, ActionError> {
        if access.actor != SYSTEM {
            return Err(ActionError::Denied);
        }
        Ok(Scope::Own)
    }
    async fn execute(
        _: &Access,
        lease: Uuid,
        tx: &mut Tx<'_>,
    ) -> Result<(Self::Output, Vec<Event>), ActionError> {
        let row=sqlx::query!("SELECT r.id,r.person_id,r.attempts,r.outbox_enc,p.email,p.status,
            r.expires_at<=clock_timestamp() AS expired FROM password_reset r JOIN person p ON p.id=r.person_id
            WHERE r.expires_at<=clock_timestamp() OR (r.outbox_enc IS NOT NULL AND r.next_attempt<=clock_timestamp())
            ORDER BY r.next_attempt LIMIT 1 FOR UPDATE OF r SKIP LOCKED")
            .fetch_optional(&mut **tx).await?.ok_or(ActionError::Denied)?;
        if row.expired != Some(false) || row.attempts >= 5 || row.status != "active" {
            sqlx::query!("DELETE FROM password_reset WHERE id=$1", row.id)
                .execute(&mut **tx)
                .await?;
            return Ok((
                None,
                vec![Event {
                    kind: "reset.expired",
                    subject: row.person_id,
                }],
            ));
        }
        sqlx::query!(
            "UPDATE password_reset SET attempts=attempts+1,lease=$2,updated_at=now(),
            next_attempt=clock_timestamp()+interval '60 seconds' WHERE id=$1",
            row.id,
            lease
        )
        .execute(&mut **tx)
        .await?;
        let job = Claimed {
            id: row.id,
            lease,
            email: row.email,
            encrypted: row.outbox_enc.ok_or(ActionError::Storage)?,
        };
        Ok((
            Some(job),
            vec![Event {
                kind: "reset.claimed",
                subject: row.person_id,
            }],
        ))
    }
}

struct CleanupOne;
impl Action for CleanupOne {
    const NAME: &'static str = "core.reset_cleanup";
    const CAPABILITY: &'static str = "system";
    const AUTHORITY: AuthorityKind = AuthorityKind::ResetSystem;
    const CHANGES_ACCESS: bool = false;
    type Input = Uuid;
    type Output = ();

    async fn authorize(access: &Access, id: &Uuid, tx: &mut Tx<'_>) -> Result<Scope, ActionError> {
        if access.actor != SYSTEM {
            return Err(ActionError::Denied);
        }
        sqlx::query_scalar::<_, Uuid>(
            "SELECT r.id
             FROM password_reset r
             JOIN person p ON p.id=r.person_id
             WHERE r.id=$1
               AND (r.expires_at<=clock_timestamp() OR p.status<>'active')
             FOR UPDATE OF r",
        )
        .bind(id)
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
        let person_id = sqlx::query_scalar::<_, Uuid>(
            "DELETE FROM password_reset r
             USING person p
             WHERE r.id=$1 AND p.id=r.person_id
               AND (r.expires_at<=clock_timestamp() OR p.status<>'active')
             RETURNING r.person_id",
        )
        .bind(id)
        .fetch_optional(&mut **tx)
        .await?
        .ok_or(ActionError::Denied)?;
        Ok((
            (),
            vec![Event {
                kind: "reset.cleaned",
                subject: person_id,
            }],
        ))
    }
}

/// Delete expired or inactive-person requests one at a time through the system action.
/// Each successful deletion has its own event and audit entry; an empty pass is silent.
pub async fn cleanup(pool: &PgPool) -> Result<usize, ActionError> {
    let ids = sqlx::query_scalar::<_, Uuid>(
        "SELECT r.id
         FROM password_reset r
         JOIN person p ON p.id=r.person_id
         WHERE r.expires_at<=clock_timestamp() OR p.status<>'active'
         ORDER BY r.expires_at,r.created_at
         LIMIT 100",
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

pub async fn finish(pool: &PgPool, delivery: Delivery, success: bool) -> Result<(), ActionError> {
    dispatch::<Finish>(
        pool,
        Authority::ResetSystem,
        Outcome(delivery.lease, success),
    )
    .await
}
struct Outcome(Uuid, bool);
impl Validate for Outcome {
    fn validate(&self) -> Result<(), ActionError> {
        self.0.validate()
    }
}
struct Finish;
impl Action for Finish {
    const NAME: &'static str = "core.reset_delivery";
    const CAPABILITY: &'static str = "system";
    const AUTHORITY: AuthorityKind = AuthorityKind::ResetSystem;
    const CHANGES_ACCESS: bool = false;
    type Input = Outcome;
    type Output = ();
    async fn authorize(access: &Access, _: &Outcome, _: &mut Tx<'_>) -> Result<Scope, ActionError> {
        if access.actor != SYSTEM {
            return Err(ActionError::Denied);
        }
        Ok(Scope::Own)
    }
    async fn execute(
        _: &Access,
        outcome: Outcome,
        tx: &mut Tx<'_>,
    ) -> Result<((), Vec<Event>), ActionError> {
        let subject = sqlx::query_scalar!(
            "UPDATE password_reset SET lease=NULL,updated_at=now(),
            outbox_enc=CASE WHEN $2 OR attempts>=5 THEN NULL ELSE outbox_enc END,
            next_attempt=clock_timestamp()+interval '10 seconds'*power(2,attempts)
            WHERE lease=$1 RETURNING person_id",
            outcome.0,
            outcome.1
        )
        .fetch_optional(&mut **tx)
        .await?
        .ok_or(ActionError::Denied)?;
        Ok((
            (),
            vec![Event {
                kind: if outcome.1 {
                    "reset.delivered"
                } else {
                    "reset.failed"
                },
                subject,
            }],
        ))
    }
}
