use super::*;
use argon2::{Argon2, PasswordHash, PasswordHasher, PasswordVerifier, password_hash::SaltString};
use chacha20poly1305::{
    XChaCha20Poly1305, XNonce,
    aead::{Aead, KeyInit, OsRng, Payload, rand_core::RngCore},
};
use sha2::{Digest, Sha256};
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use tokio::sync::{Semaphore, SemaphorePermit};
use totp_rs::{Algorithm, TOTP};
use zeroize::Zeroizing;

/// Password hashing is slow and memory-hungry on purpose, so only a few run at once.
static HASH_SLOTS: Semaphore = Semaphore::const_new(4);
const HASH_WAIT: Duration = Duration::from_secs(5);

/// Wait briefly for a turn to hash. A busy moment is a `Storage` retry, never a wrong password.
pub(super) async fn hash_slot() -> Result<SemaphorePermit<'static>, ActionError> {
    tokio::time::timeout(HASH_WAIT, HASH_SLOTS.acquire())
        .await
        .map_err(|_| ActionError::Storage)?
        .map_err(|_| ActionError::Storage)
}

struct Proof {
    hash: Zeroizing<String>,
    seed: Vec<u8>,
    step: i64,
    digest: [u8; 32],
}

pub fn digest(token: &str) -> Result<[u8; 32], ActionError> {
    let mut bytes = Zeroizing::new([0u8; 32]);
    hex::decode_to_slice(token, bytes.as_mut()).map_err(|_| ActionError::Denied)?;
    Ok(Sha256::digest(bytes.as_slice()).into())
}

/// The admin areas a person can open. Used only to choose what to show; every screen and
/// action checks permission itself.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct AdminRights {
    pub owner: bool,
    /// `admin.people`, `admin.roles` and `admin.settings` for the whole company.
    pub people: bool,
    pub roles: bool,
    pub settings: bool,
}

/// The admin rights of the live session identified by `token_hash`; none if it has ended.
pub async fn admin_rights(pool: &PgPool, token_hash: &[u8; 32]) -> AdminRights {
    let row: Option<(bool, Vec<String>)> = sqlx::query_as(
        "SELECT
             EXISTS (
                 SELECT 1 FROM person_role pr JOIN role r ON r.id = pr.role_id
                 WHERE pr.person_id = p.id AND r.superadmin
             ),
             ARRAY(
                 SELECT c.capability FROM person_capability c
                 WHERE c.person_id = p.id AND c.capability LIKE 'admin.%'
                 GROUP BY c.capability
                 HAVING bool_or(c.scope = 'all') AND NOT bool_or(c.scope = 'off')
             )
         FROM session s JOIN person p ON p.id = s.person_id
         WHERE s.token_hash = $1 AND s.expires_at > clock_timestamp()
           AND p.status = 'active' AND p.anonymized_at IS NULL",
    )
    .bind(token_hash.as_slice())
    .fetch_optional(pool)
    .await
    .unwrap_or_default();
    let Some((owner, held)) = row else {
        return AdminRights::default();
    };
    let has = |capability: &str| owner || held.iter().any(|c| c == capability);
    AdminRights {
        owner,
        people: has("admin.people"),
        roles: has("admin.roles"),
        settings: has("admin.settings"),
    }
}

/// Failures in one window that lock an account, the window, and how long the lock lasts
/// (decision 0047). The in-memory limiter of decision 0017 still slows guessing within a
/// minute; this part survives a restart.
const LOCK_AFTER_FAILURES: i32 = 10;
const LOCK_WINDOW_MINUTES: i32 = 15;

async fn locked(tx: &mut Tx<'_>, person: Uuid) -> Result<bool, ActionError> {
    Ok(sqlx::query_scalar!(
        r#"SELECT COALESCE(locked_until > clock_timestamp(), false) AS "locked!"
           FROM sign_in_lock WHERE person_id=$1"#,
        person
    )
    .fetch_optional(&mut **tx)
    .await?
    .unwrap_or(false))
}

/// Count one failed sign-in for a known person; the tenth in a window locks the account.
async fn record_failure(pool: &PgPool, person: Uuid) -> Result<(), ActionError> {
    // The password check runs outside a transaction. Serialize both outcomes on
    // the same person row as activation, sign-in and erasure, then recheck the
    // account in a fresh statement before writing a failure.
    let mut tx = pool.begin().await?;
    let active = sqlx::query_scalar::<_,Uuid>(
        "SELECT id FROM person WHERE id=$1 AND status='active' AND anonymized_at IS NULL FOR UPDATE"
    ).bind(person).fetch_optional(&mut *tx).await?.is_some();
    if !active || locked(&mut tx, person).await? {
        tx.commit().await?;
        return Ok(());
    }
    sqlx::query!(
        "INSERT INTO sign_in_lock (id, created_by, person_id, failures)
         VALUES ($1, $2, $2, 1)
         ON CONFLICT (person_id) DO UPDATE SET
            failures = CASE WHEN sign_in_lock.window_started_at < clock_timestamp() - make_interval(mins => $4)
                            THEN 1 ELSE sign_in_lock.failures + 1 END,
            window_started_at = CASE WHEN sign_in_lock.window_started_at < clock_timestamp() - make_interval(mins => $4)
                                     THEN clock_timestamp() ELSE sign_in_lock.window_started_at END,
            locked_until = CASE WHEN (CASE WHEN sign_in_lock.window_started_at < clock_timestamp() - make_interval(mins => $4)
                                           THEN 1 ELSE sign_in_lock.failures + 1 END) >= $3
                                THEN clock_timestamp() + make_interval(mins => $4)
                                ELSE sign_in_lock.locked_until END,
            updated_at = clock_timestamp()",
        Uuid::now_v7(),
        person,
        LOCK_AFTER_FAILURES,
        LOCK_WINDOW_MINUTES
    )
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(())
}

async fn clear_failures(tx: &mut Tx<'_>, person: Uuid) -> Result<(), ActionError> {
    sqlx::query!(
        "UPDATE sign_in_lock SET failures=0, locked_until=NULL, window_started_at=clock_timestamp(), updated_at=clock_timestamp()
         WHERE person_id=$1 AND (failures<>0 OR locked_until IS NOT NULL)",
        person
    )
    .execute(&mut **tx)
    .await?;
    Ok(())
}

pub async fn sign_in(
    pool: &PgPool,
    key: &[u8; 32],
    email: &str,
    password: Zeroizing<String>,
    code: Zeroizing<String>,
) -> Result<Zeroizing<String>, ActionError> {
    if email.len() > 254 || password.len() > 1024 || code.len() != 6 {
        return Err(ActionError::Denied);
    }
    let permit = hash_slot().await?;
    let row = sqlx::query!(
        "SELECT p.id,c.password_hash,t.seed_enc FROM person p
        JOIN credential c ON c.person_id=p.id JOIN totp t ON t.person_id=p.id
        WHERE lower(p.email)=lower($1) AND p.status='active'",
        email.trim()
    )
    .fetch_optional(pool)
    .await?;
    // The password is always checked (an unknown address does the same work), so a locked
    // account, a wrong password and an unknown address take about as long and answer the same.
    let (actor, hash, seed, password_ok) = tokio::task::spawn_blocking(move || {
        let _permit = permit;
        let Some(row) = row else {
            let _ = Argon2::default()
                .hash_password(password.as_bytes(), &SaltString::generate(&mut OsRng));
            return Err(ActionError::Denied);
        };
        let hash = Zeroizing::new(row.password_hash);
        let parsed = PasswordHash::new(&hash).map_err(|_| ActionError::Denied)?;
        let ok = Argon2::default()
            .verify_password(password.as_bytes(), &parsed)
            .is_ok();
        Ok((row.id, hash, row.seed_enc, ok))
    })
    .await
    .map_err(|_| ActionError::Storage)??;
    if !password_ok {
        record_failure(pool, actor).await?;
        return Err(ActionError::Denied);
    }
    let step = match verify_step(key, actor, &seed, &code) {
        Ok(step) => step,
        Err(error) => {
            record_failure(pool, actor).await?;
            return Err(error);
        }
    };
    let mut bytes = Zeroizing::new([0u8; 32]);
    OsRng.fill_bytes(bytes.as_mut());
    let token = Zeroizing::new(hex::encode(bytes.as_slice()));
    let input = Proof {
        hash,
        seed,
        step,
        digest: digest(&token)?,
    };
    dispatch::<SignIn>(pool, Authority::Credentials(actor), input).await?;
    Ok(token)
}

impl Validate for Proof {
    fn validate(&self) -> Result<(), ActionError> {
        if self.step <= 0 {
            return Err(ActionError::Denied);
        }
        Ok(())
    }
}

struct SignIn;
impl Action for SignIn {
    const NAME: &'static str = "core.sign_in";
    const CAPABILITY: &'static str = "public";
    const AUTHORITY: AuthorityKind = AuthorityKind::Credentials;
    const CHANGES_ACCESS: bool = false;
    type Input = Proof;
    type Output = ();

    async fn authorize(
        access: &Access,
        input: &Proof,
        tx: &mut Tx<'_>,
    ) -> Result<Scope, ActionError> {
        sqlx::query_scalar!(
            "SELECT p.id FROM person p JOIN credential c ON p.id=c.person_id
            JOIN totp t ON t.person_id=p.id WHERE p.id=$1 AND p.status='active'
            AND c.password_hash=$2 AND t.seed_enc=$3 FOR UPDATE OF p",
            access.actor,
            input.hash.as_str(),
            &input.seed
        )
        .fetch_optional(&mut **tx)
        .await?
        .ok_or(ActionError::Denied)?;
        // A concurrent failure may have committed while verification was running.
        // Check after taking the row lock, in the session transaction itself.
        if locked(tx, access.actor).await? {
            return Err(ActionError::Denied);
        }
        Ok(Scope::Own)
    }

    async fn execute(
        access: &Access,
        input: Proof,
        tx: &mut Tx<'_>,
    ) -> Result<((), Vec<Event>), ActionError> {
        let actor = access.actor;
        consume_step(tx, actor, input.step).await?;
        clear_failures(tx, actor).await?;
        let id = Uuid::now_v7();
        sqlx::query!(
            "INSERT INTO session (id,created_by,person_id,token_hash,expires_at)
            VALUES ($1,$2,$2,$3,clock_timestamp()+interval '8 hours')",
            id,
            actor,
            &input.digest[..]
        )
        .execute(&mut **tx)
        .await?;
        Ok((
            (),
            vec![Event {
                kind: "session.started",
                subject: id,
            }],
        ))
    }
}

struct Revoke([u8; 32]);
impl Validate for Revoke {
    fn validate(&self) -> Result<(), ActionError> {
        Ok(())
    }
}

pub async fn sign_out(pool: &PgPool, token: &str) -> Result<(), ActionError> {
    let hash = digest(token)?;
    dispatch::<SignOut>(pool, Authority::Revoke(&hash), Revoke(hash)).await
}

struct SignOut;
impl Action for SignOut {
    const NAME: &'static str = "core.sign_out";
    const CAPABILITY: &'static str = "self";
    const AUTHORITY: AuthorityKind = AuthorityKind::Revoke;
    const CHANGES_ACCESS: bool = false;
    type Input = Revoke;
    type Output = ();
    async fn authorize(access: &Access, _: &Revoke, _: &mut Tx<'_>) -> Result<Scope, ActionError> {
        Ok(access.scope)
    }
    async fn execute(
        access: &Access,
        input: Revoke,
        tx: &mut Tx<'_>,
    ) -> Result<((), Vec<Event>), ActionError> {
        let id = sqlx::query_scalar!(
            "DELETE FROM session WHERE person_id=$1 AND token_hash=$2 RETURNING id",
            access.actor,
            &input.0[..]
        )
        .fetch_optional(&mut **tx)
        .await?
        .ok_or(ActionError::Denied)?;
        Ok((
            (),
            vec![Event {
                kind: "session.ended",
                subject: id,
            }],
        ))
    }
}

pub(super) fn verify_step(
    key: &[u8; 32],
    actor: Uuid,
    seed: &[u8],
    code: &str,
) -> Result<i64, ActionError> {
    let (nonce, encrypted) = seed.split_at_checked(24).ok_or(ActionError::Denied)?;
    let secret = XChaCha20Poly1305::new(key.into())
        .decrypt(
            XNonce::from_slice(nonce),
            Payload {
                msg: encrypted,
                aad: format!("totp.seed:{actor}").as_bytes(),
            },
        )
        .map_err(|_| ActionError::Denied)?;
    let totp = TOTP::new(Algorithm::SHA1, 6, 0, 30, secret).map_err(|_| ActionError::Denied)?;
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(|_| ActionError::Storage)?
        .as_secs();
    if !totp.check(code, now) {
        return Err(ActionError::Denied);
    }
    Ok((now / 30) as i64)
}
pub(super) async fn consume_step(
    tx: &mut Tx<'_>,
    actor: Uuid,
    step: i64,
) -> Result<(), ActionError> {
    let changed=sqlx::query!("UPDATE totp SET last_totp_step=$2,updated_at=now()
            WHERE person_id=$1 AND last_totp_step<$2 AND $2=floor(extract(epoch FROM clock_timestamp())/30)::bigint",
            actor,step).execute(&mut **tx).await?;
    if changed.rows_affected() != 1 {
        return Err(ActionError::Denied);
    }
    Ok(())
}

#[sqlx::test(migrations = "../../migrations/core")]
async fn delayed_sign_in_obeys_a_new_lock_and_erased_accounts_stay_clear(pool: PgPool) {
    let person = Uuid::now_v7();
    sqlx::query(
        "INSERT INTO company (id,created_by,name,timezone,currency,week_start,country)
        VALUES ($1,$1,'Sample','UTC','GBP',1,'GB')",
    )
    .bind(person)
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO person (id,created_by,company_id,name,email,status)
        VALUES ($1,$1,$1,'Sample','sample@example.invalid','active')",
    )
    .bind(person)
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO credential (id,created_by,person_id,password_hash)
        VALUES (gen_random_uuid(),$1,$1,'fixture')",
    )
    .bind(person)
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO totp (id,created_by,person_id,seed_enc,last_totp_step)
        VALUES (gen_random_uuid(),$1,$1,$2,0)",
    )
    .bind(person)
    .bind(vec![1u8; 60])
    .execute(&pool)
    .await
    .unwrap();

    // Model a credential proof prepared before a concurrent tenth failure commits.
    for _ in 0..LOCK_AFTER_FAILURES {
        record_failure(&pool, person).await.unwrap();
    }
    let step = sqlx::query_scalar("SELECT floor(extract(epoch FROM clock_timestamp())/30)::bigint")
        .fetch_one(&pool)
        .await
        .unwrap();
    let proof = Proof {
        hash: Zeroizing::new("fixture".to_owned()),
        seed: vec![1; 60],
        step,
        digest: [42; 32],
    };
    assert_eq!(
        dispatch::<SignIn>(&pool, Authority::Credentials(person), proof).await,
        Err(ActionError::Denied)
    );
    record_failure(&pool, person).await.unwrap();
    let state: (i32, i64, i64, i64) = sqlx::query_as(
        "SELECT failures,(SELECT count(*) FROM session),
         (SELECT last_totp_step FROM totp),(SELECT count(*) FROM audit_entry) FROM sign_in_lock",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(state, (LOCK_AFTER_FAILURES, 0, 0, 0));

    sqlx::raw_sql(
        "UPDATE person SET status='inactive', anonymized_at=now(); DELETE FROM sign_in_lock",
    )
    .execute(&pool)
    .await
    .unwrap();
    record_failure(&pool, person).await.unwrap();
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT count(*) FROM sign_in_lock")
            .fetch_one(&pool)
            .await
            .unwrap(),
        0
    );
}

#[cfg(test)]
mod hash_slot_tests {
    use super::*;

    #[tokio::test]
    async fn a_busy_moment_waits_for_a_turn_instead_of_refusing() {
        let mut held = Vec::new();
        for _ in 0..4 {
            held.push(hash_slot().await.unwrap());
        }
        let waiting = tokio::spawn(async { hash_slot().await.is_ok() });
        tokio::time::sleep(Duration::from_millis(100)).await;
        assert!(!waiting.is_finished());
        drop(held);
        assert!(waiting.await.unwrap());
    }
}
