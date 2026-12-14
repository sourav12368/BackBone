use super::*;
use argon2::{Argon2, PasswordHasher, password_hash::SaltString};
use chacha20poly1305::{
    XChaCha20Poly1305,
    aead::{Aead, AeadCore, KeyInit, OsRng, Payload, rand_core::RngCore},
};
use std::{
    io::IsTerminal,
    time::{SystemTime, UNIX_EPOCH},
};
use totp_rs::{Algorithm, TOTP};
use zeroize::Zeroizing;

pub(super) const NAME: &str = "core.install";

pub struct Profile {
    pub company: String,
    pub name: String,
    pub email: String,
}

pub struct Enrolment {
    totp: TOTP,
    key: Zeroizing<[u8; 32]>,
}

impl Enrolment {
    pub fn begin() -> Result<Self, ActionError> {
        if !std::io::stdin().is_terminal()
            || !std::io::stdout().is_terminal()
            || std::env::args_os()
                .skip(1)
                .ne([std::ffi::OsString::from("install")])
        {
            return Err(ActionError::Denied);
        }
        let encoded = Zeroizing::new(std::env::var("FIELD_KEY").map_err(|_| ActionError::Invalid)?);
        let mut key = Zeroizing::new([0; 32]);
        hex::decode_to_slice(encoded.as_bytes(), key.as_mut()).map_err(|_| ActionError::Invalid)?;
        Self::new(key)
    }

    fn new(key: Zeroizing<[u8; 32]>) -> Result<Self, ActionError> {
        let mut seed = vec![0; 20];
        OsRng.fill_bytes(&mut seed);
        let totp = TOTP::new(Algorithm::SHA1, 6, 0, 30, seed).map_err(|_| ActionError::Storage)?;
        Ok(Self { totp, key })
    }

    pub fn secret(&self) -> Zeroizing<String> {
        Zeroizing::new(self.totp.get_secret_base32())
    }

    pub async fn finish(
        self,
        pool: &PgPool,
        profile: Profile,
        password: Zeroizing<String>,
        code: Zeroizing<String>,
    ) -> Result<(), ActionError> {
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_err(|_| ActionError::Storage)?
            .as_secs();
        let (actor, input) = self.prepare(profile, &password, &code, now)?;
        drop(password);
        drop(code);
        dispatch::<Install>(pool, Authority::Install(actor), input).await
    }

    fn prepare(
        self,
        profile: Profile,
        password: &str,
        code: &str,
        now: u64,
    ) -> Result<(Uuid, Input), ActionError> {
        if !(15..=256).contains(&password.chars().count()) || !self.totp.check(code, now) {
            return Err(ActionError::Invalid);
        }
        let actor = Uuid::now_v7();
        let hash = Argon2::default()
            .hash_password(password.as_bytes(), &SaltString::generate(&mut OsRng))
            .map_err(|_| ActionError::Storage)?
            .to_string();
        let cipher = XChaCha20Poly1305::new((&*self.key).into());
        let nonce = XChaCha20Poly1305::generate_nonce(&mut OsRng);
        let mut seed = nonce.to_vec();
        seed.extend(
            cipher
                .encrypt(
                    &nonce,
                    Payload {
                        msg: &self.totp.secret,
                        aad: format!("totp.seed:{actor}").as_bytes(),
                    },
                )
                .map_err(|_| ActionError::Storage)?,
        );
        Ok((
            actor,
            Input {
                profile,
                hash: Zeroizing::new(hash),
                seed,
                step: (now / 30) as i64,
            },
        ))
    }
}

struct Input {
    profile: Profile,
    hash: Zeroizing<String>,
    seed: Vec<u8>,
    step: i64,
}

impl Validate for Input {
    fn validate(&self) -> Result<(), ActionError> {
        let p = &self.profile;
        let valid_email = p.email.split_once('@').is_some_and(|(local, domain)| {
            !local.is_empty()
                && !domain.contains('@')
                && domain.contains('.')
                && domain.split('.').all(|label| !label.is_empty())
        });
        if !valid_email
            || p.email.contains(char::is_whitespace)
            || [&p.company, &p.name, &p.email]
                .iter()
                .any(|v| v.trim().is_empty() || v.len() > 254 || v.contains(char::is_control))
        {
            return Err(ActionError::Invalid);
        }
        Ok(())
    }
}

struct Install;

impl Action for Install {
    const NAME: &'static str = NAME;
    const CAPABILITY: &'static str = "core.install";
    const CHANGES_ACCESS: bool = true;
    type Input = Input;
    type Output = ();

    async fn authorize(_: &Access, _: &Input, tx: &mut Tx<'_>) -> Result<Scope, ActionError> {
        if sqlx::query_scalar!("SELECT id FROM company LIMIT 1")
            .fetch_optional(&mut **tx)
            .await?
            .is_some()
        {
            return Err(ActionError::Denied);
        }
        Ok(Scope::All)
    }

    async fn execute(
        access: &Access,
        input: Input,
        tx: &mut Tx<'_>,
    ) -> Result<((), Vec<Event>), ActionError> {
        let actor = access.actor;
        let company = Uuid::now_v7();
        let role = Uuid::now_v7();
        let p = input.profile;
        sqlx::query!(
            "INSERT INTO company (id,created_by,name,timezone,currency,week_start,country)
            VALUES ($1,$2,$3,'Europe/London','GBP',1,'GB')",
            company,
            actor,
            p.company
        )
        .execute(&mut **tx)
        .await?;
        sqlx::query!(
            "INSERT INTO person (id,created_by,company_id,name,email,status)
            VALUES ($1,$1,$2,$3,$4,'active')",
            actor,
            company,
            p.name,
            p.email
        )
        .execute(&mut **tx)
        .await?;
        sqlx::query!(
            "INSERT INTO credential (id,created_by,person_id,password_hash) VALUES ($1,$2,$2,$3)",
            Uuid::now_v7(),
            actor,
            input.hash.as_str()
        )
        .execute(&mut **tx)
        .await?;
        sqlx::query!("INSERT INTO totp (id,created_by,person_id,seed_enc,last_totp_step) VALUES ($1,$2,$2,$3,$4)",
            Uuid::now_v7(),actor,input.seed,input.step).execute(&mut **tx).await?;
        sqlx::query!(
            "INSERT INTO role (id,created_by,name,superadmin) VALUES ($1,$2,'SuperAdmin',true)",
            role,
            actor
        )
        .execute(&mut **tx)
        .await?;
        sqlx::query!(
            "INSERT INTO person_role (id,created_by,person_id,role_id) VALUES ($1,$2,$2,$3)",
            Uuid::now_v7(),
            actor,
            role
        )
        .execute(&mut **tx)
        .await?;
        Ok((
            (),
            vec![Event {
                kind: "company.installed",
                subject: company,
            }],
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use argon2::{PasswordHash, PasswordVerifier};
    use chacha20poly1305::XNonce;

    const NOW: u64 = 1_800_000_000;

    fn profile() -> Profile {
        Profile {
            company: "Fixture".into(),
            name: "Test".into(),
            email: "owner@example.invalid".into(),
        }
    }

    fn prepared() -> (Uuid, Input, Zeroizing<String>, Zeroizing<Vec<u8>>) {
        let setup = Enrolment::new(Zeroizing::new([23; 32])).unwrap();
        let secret = Zeroizing::new(setup.totp.secret.clone());
        let password = Zeroizing::new(Uuid::now_v7().to_string());
        let code = setup.totp.generate(NOW);
        let (actor, input) = setup.prepare(profile(), &password, &code, NOW).unwrap();
        (actor, input, password, secret)
    }

    #[test]
    fn invalid_code_and_short_password_are_rejected() {
        let setup = Enrolment::new(Zeroizing::new([23; 32])).unwrap();
        assert!(matches!(
            setup.prepare(profile(), &Uuid::now_v7().to_string(), "invalid", NOW),
            Err(ActionError::Invalid)
        ));
        let setup = Enrolment::new(Zeroizing::new([23; 32])).unwrap();
        let code = setup.totp.generate(NOW);
        assert!(matches!(
            setup.prepare(profile(), "", &code, NOW),
            Err(ActionError::Invalid)
        ));
    }

    #[sqlx::test(migrations = "../../migrations/core")]
    async fn owner_is_unique_and_secrets_are_protected(pool: PgPool) {
        let (actor, input, password, secret) = prepared();
        dispatch::<Install>(&pool, Authority::Install(actor), input)
            .await
            .unwrap();
        let (other, retry, _, _) = prepared();
        assert_eq!(
            dispatch::<Install>(&pool, Authority::Install(other), retry).await,
            Err(ActionError::Denied)
        );
        let (hash,encrypted,step): (String,Vec<u8>,i64) = sqlx::query_as(
            "SELECT password_hash, seed_enc, last_totp_step FROM credential JOIN totp USING(person_id)
             JOIN person_role USING(person_id) JOIN role r ON r.id = person_role.role_id WHERE r.superadmin AND person_id=$1")
            .bind(actor).fetch_one(&pool).await.unwrap();
        assert!(hash.starts_with("$argon2id$"));
        Argon2::default()
            .verify_password(password.as_bytes(), &PasswordHash::new(&hash).unwrap())
            .unwrap();
        assert_eq!(step, (NOW / 30) as i64);
        let cipher = XChaCha20Poly1305::new((&[23u8; 32]).into());
        let open = |id| {
            cipher.decrypt(
                XNonce::from_slice(&encrypted[..24]),
                Payload {
                    msg: &encrypted[24..],
                    aad: format!("totp.seed:{id}").as_bytes(),
                },
            )
        };
        assert!(open(other).is_err());
        assert!(open(actor).unwrap() == *secret);
        let rows: (i64,i64,i64) = sqlx::query_as(
            "SELECT (SELECT count(*) FROM person),
            (SELECT count(*) FROM audit_entry WHERE actor=$1 AND action='core.install' AND before IS NULL AND after IS NULL),
            (SELECT count(*) FROM event WHERE kind='company.installed' AND payload='{}')")
            .bind(actor).fetch_one(&pool).await.unwrap();
        assert_eq!(rows, (1, 1, 1));
    }

    #[sqlx::test(migrations = "../../migrations/core")]
    async fn concurrent_setup_has_only_one_owner(pool: PgPool) {
        let (a, x, _, _) = prepared();
        let (b, y, _, _) = prepared();
        let results = tokio::join!(
            dispatch::<Install>(&pool, Authority::Install(a), x),
            dispatch::<Install>(&pool, Authority::Install(b), y)
        );
        assert!(matches!(
            results,
            (Ok(()), Err(ActionError::Denied)) | (Err(ActionError::Denied), Ok(()))
        ));
    }

    #[sqlx::test(migrations = "../../migrations/core")]
    async fn failed_audit_leaves_install_empty(pool: PgPool) {
        sqlx::raw_sql("ALTER TABLE audit_entry ADD CONSTRAINT reject_test CHECK (false)")
            .execute(&pool)
            .await
            .unwrap();
        let (actor, input, _, _) = prepared();
        assert_eq!(
            dispatch::<Install>(&pool, Authority::Install(actor), input).await,
            Err(ActionError::Storage)
        );
        let rows: (i64,i64,i64,i64,i64,i64) = sqlx::query_as(
            "SELECT (SELECT count(*) FROM company), (SELECT count(*) FROM person), (SELECT count(*) FROM credential),
            (SELECT count(*) FROM totp), (SELECT count(*) FROM role), (SELECT count(*) FROM event)")
            .fetch_one(&pool).await.unwrap();
        assert_eq!(rows, (0, 0, 0, 0, 0, 0));
    }
    #[sqlx::test(migrations = "../../migrations/core")]
    async fn sign_in_replay_and_sign_out(pool: PgPool) {
        use crate::actions::sessions::{digest, sign_in, sign_out};
        let (actor, mut input, password, secret) = prepared();
        input.step = 0;
        dispatch::<Install>(&pool, Authority::Install(actor), input)
            .await
            .unwrap();
        let totp = TOTP::new(Algorithm::SHA1, 6, 0, 30, secret.to_vec()).unwrap();
        let email = "owner@example.invalid";
        let key = [23; 32];
        let login = |code| sign_in(&pool, &key, email, password.clone(), Zeroizing::new(code));
        let token = loop {
            let now = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_secs();
            let code = totp.generate(now);
            let result = login(code.clone()).await;
            if result.is_err()
                && SystemTime::now()
                    .duration_since(UNIX_EPOCH)
                    .unwrap()
                    .as_secs()
                    / 30
                    != now / 30
            {
                continue;
            }
            assert!(matches!(login(code).await, Err(ActionError::Denied)));
            break result.unwrap();
        };
        let hash: Vec<u8> = sqlx::query_scalar("SELECT token_hash FROM session")
            .fetch_one(&pool)
            .await
            .unwrap();
        assert!(hash == digest(&token).unwrap());
        sign_out(&pool, &token).await.unwrap();
        assert_eq!(sign_out(&pool, &token).await, Err(ActionError::Denied));
        let counts:(i64,i64,i64)=sqlx::query_as("SELECT (SELECT count(*) FROM session),(SELECT count(*) FROM event),(SELECT count(*) FROM audit_entry)").fetch_one(&pool).await.unwrap();
        assert_eq!(counts, (0, 3, 3));
    }

    #[sqlx::test(migrations = "../../migrations/core")]
    async fn reset_is_single_use_and_revokes_sessions(pool: PgPool) {
        use crate::actions::{reset, sessions};
        let (actor, mut input, password, secret) = prepared();
        input.step = 0;
        dispatch::<Install>(&pool, Authority::Install(actor), input)
            .await
            .unwrap();
        let key = [23; 32];
        let email = "owner@example.invalid";
        let totp = TOTP::new(Algorithm::SHA1, 6, 0, 30, secret.to_vec()).unwrap();
        let now = || {
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_secs()
        };
        let otp = || Zeroizing::new(totp.generate(now()));
        assert!(
            reset::request(&pool, &key, "absent@example.invalid")
                .await
                .is_err()
        );
        assert!(reset::claim(&pool, &key).await.unwrap().is_none());
        reset::request(&pool, &key, email).await.unwrap();
        let stale = reset::claim(&pool, &key).await.unwrap().unwrap();
        assert!(reset::claim(&pool, &key).await.unwrap().is_none());
        reset::request(&pool, &key, email).await.unwrap();
        let delivery = reset::claim(&pool, &key).await.unwrap().unwrap();
        let code = delivery.code.clone();
        reset::finish(&pool, delivery, true).await.unwrap();
        let new_password = Zeroizing::new(Uuid::now_v7().to_string());
        let change = |code| reset::complete(&pool, &key, email, code, otp(), new_password.clone());
        assert!(change(stale.code).await.is_err());
        while now() % 30 > 24 {
            tokio::time::sleep(std::time::Duration::from_secs(1)).await;
        }
        let _token = sessions::sign_in(&pool, &key, email, password, otp())
            .await
            .unwrap();
        sqlx::query("UPDATE totp SET last_totp_step=0")
            .execute(&pool)
            .await
            .unwrap();
        change(code.clone()).await.unwrap();
        assert!(change(code).await.is_err());
        let counts: (i64, i64) = sqlx::query_as(
            "SELECT (SELECT count(*) FROM session),(SELECT count(*) FROM password_reset)",
        )
        .fetch_one(&pool)
        .await
        .unwrap();
        assert_eq!(counts, (0, 0));
    }
}
