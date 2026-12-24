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

    pub(super) fn new(key: Zeroizing<[u8; 32]>) -> Result<Self, ActionError> {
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
        let seed = self.sealed_seed(actor)?;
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

    pub(super) fn sealed_seed(&self, actor: Uuid) -> Result<Vec<u8>, ActionError> {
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
        Ok(seed)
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

struct DefaultProcessingActivity {
    data_type: &'static str,
    name: &'static str,
    purpose: &'static str,
    lawful_basis: &'static str,
    legitimate_interest_reference: Option<&'static str>,
    data_subject_categories: &'static [&'static str],
    personal_data_categories: &'static [&'static str],
    recipient_categories: &'static [&'static str],
    subprocessors: &'static [&'static str],
    retention_criteria: &'static str,
    security_measures: &'static str,
}

async fn seed_processing_register(
    tx: &mut Tx<'_>,
    actor: Uuid,
    company: Uuid,
    company_name: &str,
    owner_email: &str,
) -> Result<(), ActionError> {
    // Disabled 100-year placeholders make the register's retention links explicit
    // without choosing or enforcing a legal retention period for the customer.
    let seeds = [
        DefaultProcessingActivity {
            data_type: "staff_accounts",
            name: "Staff accounts and authentication",
            purpose: "Create and administer staff accounts and authenticate authorised users.",
            lawful_basis: "legitimate_interests",
            legitimate_interest_reference: Some(
                "Initial legitimate-interests assessment required: secure account administration and access control.",
            ),
            data_subject_categories: &["employees", "administrators"],
            personal_data_categories: &[
                "name",
                "work email",
                "role assignments",
                "password hashes",
                "authenticator seed",
            ],
            recipient_categories: &["authorised company administrators", "hosting provider"],
            subprocessors: &["cloud hosting provider (identify legal entity and location)"],
            retention_criteria: "Retain while the account is active; review deactivation and any post-employment period. The linked placeholder rule is disabled and must be configured.",
            security_measures: "Argon2id password hashing, encrypted TOTP seeds, secure session cookies, role-based access and append-only audit.",
        },
        DefaultProcessingActivity {
            data_type: "sessions",
            name: "Authenticated sessions",
            purpose: "Maintain authenticated sessions and protect access to the company workspace.",
            lawful_basis: "legitimate_interests",
            legitimate_interest_reference: Some(
                "Initial legitimate-interests assessment required: maintain secure authenticated access.",
            ),
            data_subject_categories: &["employees", "administrators"],
            personal_data_categories: &[
                "session token hashes",
                "session creation and expiry timestamps",
            ],
            recipient_categories: &["authorised security administrators", "hosting provider"],
            subprocessors: &["cloud hosting provider (identify legal entity and location)"],
            retention_criteria: "Sessions expire at their recorded expiry time; review the cleanup period. The linked placeholder rule is disabled and no scheduled deletion is active.",
            security_measures: "Opaque token hashes, secure HTTP-only cookies, expiry checks and restricted database access.",
        },
        DefaultProcessingActivity {
            data_type: "password_reset_codes",
            name: "Password reset requests",
            purpose: "Issue and validate one-time password reset requests for account recovery.",
            lawful_basis: "legitimate_interests",
            legitimate_interest_reference: Some(
                "Initial legitimate-interests assessment required: secure account recovery and prevention of account compromise.",
            ),
            data_subject_categories: &["employees", "administrators"],
            personal_data_categories: &[
                "work email",
                "one-time reset code hashes",
                "request and expiry timestamps",
            ],
            recipient_categories: &[
                "account holder",
                "authorised administrators",
                "email delivery provider when configured",
            ],
            subprocessors: &[
                "email delivery provider when configured",
                "cloud hosting provider",
            ],
            retention_criteria: "Reset material is short-lived and should be purged after expiry; review cleanup behaviour. The linked placeholder rule is disabled.",
            security_measures: "Hashed one-time codes, expiry checks, rate limits and no plaintext reset-code storage.",
        },
        DefaultProcessingActivity {
            data_type: "audit_log",
            name: "Security and accountability audit log",
            purpose: "Record administrative and security-relevant actions for accountability and incident investigation.",
            lawful_basis: "legitimate_interests",
            legitimate_interest_reference: Some(
                "Initial legitimate-interests assessment required: security monitoring, accountability and investigation.",
            ),
            data_subject_categories: &["employees", "administrators", "customers", "leads"],
            personal_data_categories: &[
                "actor identifiers",
                "action names",
                "timestamps",
                "limited action metadata",
            ],
            recipient_categories: &["authorised company administrators", "hosting provider"],
            subprocessors: &["cloud hosting provider (identify legal entity and location)"],
            retention_criteria: "Set a documented security and legal retention period. Audit is append-only and is not deleted by retention jobs.",
            security_measures: "Append-only audit records, least-privilege database grants and redaction of secrets and personal-data snapshots.",
        },
        DefaultProcessingActivity {
            data_type: "personal_data_exports",
            name: "Personal data access exports",
            purpose: "Compile a person's personal data for a verified access request.",
            lawful_basis: "legal_obligation",
            legitimate_interest_reference: None,
            data_subject_categories: &["employees", "customers", "leads"],
            personal_data_categories: &[
                "personal data already held by the enabled Backbone features",
            ],
            recipient_categories: &["verified data subject", "authorised privacy contact"],
            subprocessors: &[],
            retention_criteria: "Export archives are generated in memory and are not retained by the application; document any separate request evidence retention.",
            security_measures: "Permission-checked export, no-store response headers and exclusion of credentials, token hashes and raw audit snapshots.",
        },
        DefaultProcessingActivity {
            data_type: "consent_records",
            name: "Consent records and withdrawals",
            purpose: "Record purpose-specific consent and withdrawals and demonstrate the person's choice.",
            lawful_basis: "legal_obligation",
            legitimate_interest_reference: None,
            data_subject_categories: &["employees", "customers", "leads"],
            personal_data_categories: &[
                "consent purpose",
                "consent source",
                "given and withdrawn timestamps",
            ],
            recipient_categories: &[
                "authorised privacy contact",
                "authorised company administrators",
            ],
            subprocessors: &[],
            retention_criteria: "Retain evidence for the approved accountability period; apply the documented erasure and anonymisation process where appropriate.",
            security_measures: "Purpose and source validation, timestamped withdrawal, unique active consent per person and purpose, and restricted access.",
        },
        DefaultProcessingActivity {
            data_type: "erasure_records",
            name: "Personal data erasure requests",
            purpose: "Respond to erasure requests by anonymising personal records and revoking access where applicable.",
            lawful_basis: "legal_obligation",
            legitimate_interest_reference: None,
            data_subject_categories: &["employees", "customers", "leads"],
            personal_data_categories: &[
                "requesting person's identifier",
                "erasure action metadata",
                "completion timestamp",
            ],
            recipient_categories: &[
                "authorised privacy contact",
                "authorised company administrators",
            ],
            subprocessors: &[],
            retention_criteria: "Retain only the minimum evidence needed to demonstrate completion; the linked placeholder rule is disabled.",
            security_measures: "Permission-checked erasure, removal of credentials and memberships, anonymisation and append-only audit references.",
        },
        DefaultProcessingActivity {
            data_type: "processing_register",
            name: "Record of processing activities",
            purpose: "Maintain the company's Article 30 record of processing activities and review its accuracy.",
            lawful_basis: "legal_obligation",
            legitimate_interest_reference: None,
            data_subject_categories: &["employees", "administrators"],
            personal_data_categories: &[
                "privacy contact details",
                "administrator identifiers in revision history",
            ],
            recipient_categories: &[
                "authorised company administrators",
                "supervisory authority on request",
            ],
            subprocessors: &[],
            retention_criteria: "Keep current and historical register revisions for the documented accountability period.",
            security_measures: "All-scope administrative access, append-only revision snapshots, audit events and CSV export.",
        },
    ];

    // Intake delivery records have a rule but no register entry of their own: they hold only
    // an opaque delivery id and a time. The rule stays out of force until the owner sets it.
    // The finance and payroll record types (decision 0049) are seeded the same way.
    for data_type in [
        "intake_deliveries",
        "finance_invoices",
        "finance_email_addresses",
        "finance_unused_customers",
        "finance_drafts",
        "payroll_runs",
        "payroll_exports",
    ] {
        sqlx::query(
            "INSERT INTO retention_rule (id,created_by,data_type,retention_days,enabled)
             VALUES ($1,$2,$3,36500,false)
             ON CONFLICT (data_type) DO NOTHING",
        )
        .bind(Uuid::now_v7())
        .bind(actor)
        .bind(data_type)
        .execute(&mut **tx)
        .await?;
    }

    for seed in seeds {
        sqlx::query(
            "INSERT INTO retention_rule (id,created_by,data_type,retention_days,enabled)
             VALUES ($1,$2,$3,36500,false)
             ON CONFLICT (data_type) DO NOTHING",
        )
        .bind(Uuid::now_v7())
        .bind(actor)
        .bind(seed.data_type)
        .execute(&mut **tx)
        .await?;

        let activity_id = sqlx::query_scalar::<_, Uuid>(
            "INSERT INTO processing_activity (
                id,created_by,company_id,data_type,name,purpose,lawful_basis,
                data_subject_categories,personal_data_categories,recipient_categories,
                retention_data_type,retention_criteria,security_measures,enabled,
                controller_name,controller_contact,privacy_contact,processing_role,
                subprocessors,special_category_data,legitimate_interest_reference,
                next_review_at
             ) VALUES (
                $1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$4,$11,$12,true,
                $13,$14,$14,'controller',$15,false,$16,CURRENT_DATE + 90
             )
             RETURNING id",
        )
        .bind(Uuid::now_v7())
        .bind(actor)
        .bind(company)
        .bind(seed.data_type)
        .bind(seed.name)
        .bind(seed.purpose)
        .bind(seed.lawful_basis)
        .bind(
            seed.data_subject_categories
                .iter()
                .map(|value| (*value).to_owned())
                .collect::<Vec<_>>(),
        )
        .bind(
            seed.personal_data_categories
                .iter()
                .map(|value| (*value).to_owned())
                .collect::<Vec<_>>(),
        )
        .bind(
            seed.recipient_categories
                .iter()
                .map(|value| (*value).to_owned())
                .collect::<Vec<_>>(),
        )
        .bind(seed.retention_criteria)
        .bind(seed.security_measures)
        .bind(company_name)
        .bind(owner_email)
        .bind(
            seed.subprocessors
                .iter()
                .map(|value| (*value).to_owned())
                .collect::<Vec<_>>(),
        )
        .bind(seed.legitimate_interest_reference)
        .fetch_one(&mut **tx)
        .await?;

        sqlx::query(
            "INSERT INTO processing_activity_revision
                (id,activity_id,revision_no,created_by,snapshot)
             SELECT $1,pa.id,1,$2,
                    jsonb_build_object(
                        'data_type',pa.data_type,'name',pa.name,'purpose',pa.purpose,
                        'lawful_basis',pa.lawful_basis,
                        'data_subject_categories',pa.data_subject_categories,
                        'personal_data_categories',pa.personal_data_categories,
                        'recipient_categories',pa.recipient_categories,
                        'transfer_details',pa.transfer_details,
                        'transfer_safeguards',pa.transfer_safeguards,
                        'retention_data_type',pa.retention_data_type,
                        'retention_criteria',pa.retention_criteria,
                        'security_measures',pa.security_measures,
                        'enabled',pa.enabled,
                        'controller_name',pa.controller_name,
                        'controller_contact',pa.controller_contact,
                        'privacy_contact',pa.privacy_contact,
                        'processing_role',pa.processing_role,
                        'subprocessors',pa.subprocessors,
                        'special_category_data',pa.special_category_data,
                        'special_category_condition',pa.special_category_condition,
                        'consent_purpose',pa.consent_purpose,
                        'legitimate_interest_reference',pa.legitimate_interest_reference,
                        'reviewed_at',pa.reviewed_at,
                        'next_review_at',pa.next_review_at
                    )
             FROM processing_activity pa
             WHERE pa.id=$3",
        )
        .bind(Uuid::now_v7())
        .bind(actor)
        .bind(activity_id)
        .execute(&mut **tx)
        .await?;
    }
    Ok(())
}

struct Install;

impl Action for Install {
    const NAME: &'static str = NAME;
    const CAPABILITY: &'static str = "core.install";
    const AUTHORITY: AuthorityKind = AuthorityKind::Install;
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
        let company_name = p.company.clone();
        let owner_email = p.email.clone();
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
        seed_processing_register(tx, actor, company, &company_name, &owner_email).await?;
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

/// Fixtures for HTTP-level tests in other crates; compiled only with `test-support`.
#[cfg(feature = "test-support")]
pub mod testing {
    use super::*;

    /// An installed owner and the means to sign in as them.
    pub struct Owner {
        pub email: String,
        pub password: String,
        totp: TOTP,
    }

    impl Owner {
        /// The current authenticator code. A code is single-use per 30 second step.
        pub fn code(&self) -> String {
            self.totp.generate_current().expect("clock")
        }
    }

    /// Generate the current 6-digit TOTP code for a Base32 setup secret in HTTP tests.
    pub fn totp_code(secret_base32: &str) -> String {
        let raw = totp_rs::Secret::Encoded(secret_base32.to_owned())
            .to_bytes()
            .expect("base32 secret");
        TOTP::new(Algorithm::SHA1, 6, 0, 30, raw)
            .expect("totp")
            .generate_current()
            .expect("clock")
    }

    /// Install the owner directly, bypassing the terminal-only enrolment.
    pub async fn install_owner(pool: &PgPool, key: [u8; 32]) -> Owner {
        let setup = Enrolment::new(Zeroizing::new(key)).expect("enrolment");
        let totp = TOTP::new(Algorithm::SHA1, 6, 0, 30, setup.totp.secret.clone()).expect("totp");
        let password = format!("fixture-{}", Uuid::now_v7());
        let email = "owner@example.invalid".to_owned();
        let profile = Profile {
            company: "Fixture".into(),
            name: "Owner".into(),
            email: email.clone(),
        };
        let now = 1_700_000_000;
        let code = setup.totp.generate(now);
        let (actor, mut input) = setup
            .prepare(profile, &password, &code, now)
            .expect("prepare");
        input.step = 0;
        dispatch::<Install>(pool, Authority::Install(actor), input)
            .await
            .expect("install");
        Owner {
            email,
            password,
            totp,
        }
    }
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;
    use argon2::{PasswordHash, PasswordVerifier};
    use chacha20poly1305::XNonce;
    use tokio::sync::Semaphore;

    const NOW: u64 = 1_800_000_000;

    // Production allows four concurrent password hashes and refuses overflow.
    // Each test reserves the slots it needs up front, before timing or setup,
    // so tests do not compete for the process-wide limiter while holding a
    // generated code.
    pub(in crate::actions) static TEST_HASH_SLOTS: Semaphore = Semaphore::const_new(4);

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
        let seeded: (i64, i64, i64) = sqlx::query_as(
            "SELECT (SELECT count(*) FROM processing_activity),
                    (SELECT count(*) FROM processing_activity_revision),
                    (SELECT count(*) FROM retention_rule WHERE enabled=false)",
        )
        .fetch_one(&pool)
        .await
        .unwrap();
        assert_eq!(seeded, (8, 8, 15));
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
        let _slot = TEST_HASH_SLOTS.acquire().await.unwrap();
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

    /// Decision 0047: ten failed sign-ins in a window lock a known account for a while, the lock
    /// is in the database (so a restart keeps it), a locked account refuses even the right
    /// credentials, an unknown address leaves no trace, and the lock ends and clears itself.
    #[sqlx::test(migrations = "../../migrations/core")]
    async fn ten_failed_sign_ins_lock_the_account_until_the_lock_expires(pool: PgPool) {
        let _slot = TEST_HASH_SLOTS.acquire().await.unwrap();
        use crate::actions::sessions::sign_in;
        let (actor, mut input, password, secret) = prepared();
        input.step = 0;
        dispatch::<Install>(&pool, Authority::Install(actor), input)
            .await
            .unwrap();
        let totp = TOTP::new(Algorithm::SHA1, 6, 0, 30, secret.to_vec()).unwrap();
        let email = "owner@example.invalid";
        let key = [23; 32];
        let good_code = || {
            let now = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_secs();
            totp.generate(now)
        };
        let failures = || async {
            sqlx::query_scalar::<_, i32>("SELECT failures FROM sign_in_lock")
                .fetch_optional(&pool)
                .await
                .unwrap()
        };
        // An unknown address records nothing.
        let unknown = sign_in(
            &pool,
            &key,
            "nobody@example.invalid",
            Zeroizing::new("whatever-pass".to_owned()),
            Zeroizing::new("000000".to_owned()),
        )
        .await;
        assert!(matches!(unknown, Err(ActionError::Denied)));
        assert_eq!(failures().await, None);
        // Nine wrong passwords and one wrong code count; the account is then locked.
        for _ in 0..9 {
            let wrong = sign_in(
                &pool,
                &key,
                email,
                Zeroizing::new("not-the-password".to_owned()),
                Zeroizing::new(good_code()),
            )
            .await;
            assert!(matches!(wrong, Err(ActionError::Denied)));
        }
        assert_eq!(failures().await, Some(9));
        let wrong_code = sign_in(
            &pool,
            &key,
            email,
            password.clone(),
            Zeroizing::new("000000".to_owned()),
        )
        .await;
        assert!(matches!(wrong_code, Err(ActionError::Denied)));
        assert_eq!(failures().await, Some(10));
        let until: bool = sqlx::query_scalar("SELECT locked_until > now() FROM sign_in_lock")
            .fetch_one(&pool)
            .await
            .unwrap();
        assert!(until);
        // The right password and code are refused while it lasts, and the answer is the same.
        let locked = sign_in(
            &pool,
            &key,
            email,
            password.clone(),
            Zeroizing::new(good_code()),
        )
        .await;
        assert!(matches!(locked, Err(ActionError::Denied)));
        let sessions: i64 = sqlx::query_scalar("SELECT count(*) FROM session")
            .fetch_one(&pool)
            .await
            .unwrap();
        assert_eq!(sessions, 0);
        // The lock runs out; the right credentials work and the counters clear.
        sqlx::query(
            "UPDATE sign_in_lock SET locked_until = now() - interval '1 second', window_started_at = now() - interval '1 hour'",
        )
        .execute(&pool)
        .await
        .unwrap();
        let token = loop {
            let before = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_secs()
                / 30;
            let result = sign_in(
                &pool,
                &key,
                email,
                password.clone(),
                Zeroizing::new(good_code()),
            )
            .await;
            let after = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_secs()
                / 30;
            if result.is_err() && before != after {
                continue;
            }
            break result.unwrap();
        };
        assert!(!token.is_empty());
        assert_eq!(failures().await, Some(0));
        let still: bool = sqlx::query_scalar("SELECT locked_until IS NOT NULL FROM sign_in_lock")
            .fetch_one(&pool)
            .await
            .unwrap();
        assert!(!still);
    }

    #[sqlx::test(migrations = "../../migrations/core")]
    async fn reset_is_single_use_and_revokes_sessions(pool: PgPool) {
        let _slot = TEST_HASH_SLOTS.acquire().await.unwrap();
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
    /// Wait out the end of a 30 second step so a code stays valid for the whole test.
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

    async fn owner_with_pending_reset(
        pool: &PgPool,
    ) -> (TOTP, Zeroizing<String>, [u8; 32], &'static str) {
        use crate::actions::reset;
        let (actor, mut input, _, secret) = prepared();
        input.step = 0;
        dispatch::<Install>(pool, Authority::Install(actor), input)
            .await
            .unwrap();
        let key = [23; 32];
        let email = "owner@example.invalid";
        reset::request(pool, &key, email).await.unwrap();
        let delivery = reset::claim(pool, &key).await.unwrap().unwrap();
        let code = delivery.code.clone();
        reset::finish(pool, delivery, true).await.unwrap();
        let totp = TOTP::new(Algorithm::SHA1, 6, 0, 30, secret.to_vec()).unwrap();
        (totp, code, key, email)
    }

    fn current(totp: &TOTP) -> Zeroizing<String> {
        Zeroizing::new(totp.generate_current().unwrap())
    }

    #[sqlx::test(migrations = "../../migrations/core")]
    async fn reset_refuses_bad_requests_without_changing_anything(pool: PgPool) {
        let _slot = TEST_HASH_SLOTS.acquire().await.unwrap();
        use crate::actions::reset;
        settle_step().await;
        let (totp, code, key, email) = owner_with_pending_reset(&pool).await;
        let new_password = || Zeroizing::new(Uuid::now_v7().to_string());
        let state = || async {
            sqlx::query_as::<_, (String, i64, i64, i64)>(
                "SELECT (SELECT password_hash FROM credential),
                        (SELECT last_totp_step FROM totp),
                        (SELECT count(*) FROM password_reset),
                        (SELECT count(*) FROM event WHERE kind='password.changed')",
            )
            .fetch_one(&pool)
            .await
            .unwrap()
        };
        let before = state().await;
        let good_totp = current(&totp);
        let wrong_totp = Zeroizing::new(
            if good_totp.as_str() == "000000" {
                "000001"
            } else {
                "000000"
            }
            .to_owned(),
        );
        let wrong_code = Zeroizing::new("00".repeat(16));

        // Wrong code, wrong authenticator code, another account and a malformed code.
        assert!(
            reset::complete(
                &pool,
                &key,
                email,
                wrong_code,
                good_totp.clone(),
                new_password()
            )
            .await
            .is_err()
        );
        assert!(
            reset::complete(&pool, &key, email, code.clone(), wrong_totp, new_password())
                .await
                .is_err()
        );
        assert!(
            reset::complete(
                &pool,
                &key,
                "someone-else@example.invalid",
                code.clone(),
                good_totp.clone(),
                new_password()
            )
            .await
            .is_err()
        );
        assert!(
            reset::complete(
                &pool,
                &key,
                email,
                Zeroizing::new("not-hex".to_owned()),
                good_totp.clone(),
                new_password()
            )
            .await
            .is_err()
        );
        assert_eq!(state().await, before, "a refused attempt changed state");

        // An expired request is refused even with every other part right.
        sqlx::query("UPDATE password_reset SET expires_at=clock_timestamp()-interval '1 minute'")
            .execute(&pool)
            .await
            .unwrap();
        assert!(
            reset::complete(&pool, &key, email, code.clone(), good_totp, new_password())
                .await
                .is_err()
        );
        assert_eq!(state().await, before, "an expired request changed state");

        // The failures did not burn the request: a live one still works.
        sqlx::query("UPDATE password_reset SET expires_at=clock_timestamp()+interval '10 minutes'")
            .execute(&pool)
            .await
            .unwrap();
        reset::complete(&pool, &key, email, code, current(&totp), new_password())
            .await
            .unwrap();
        let after = state().await;
        assert_ne!(after.0, before.0);
        assert_eq!((after.2, after.3), (0, 1));
    }

    #[sqlx::test(migrations = "../../migrations/core")]
    async fn concurrent_redemption_of_one_code_succeeds_once(pool: PgPool) {
        let _slots = TEST_HASH_SLOTS.acquire_many(2).await.unwrap();
        use crate::actions::reset;
        settle_step().await;
        let (totp, code, key, email) = owner_with_pending_reset(&pool).await;
        let totp_code = current(&totp);
        let attempt = |password: &str| {
            reset::complete(
                &pool,
                &key,
                email,
                code.clone(),
                totp_code.clone(),
                Zeroizing::new(password.to_owned()),
            )
        };
        let (a, b) = tokio::join!(
            attempt("first-password-at-least-15"),
            attempt("second-password-at-least-15")
        );
        assert_eq!(
            [a.is_ok(), b.is_ok()].iter().filter(|ok| **ok).count(),
            1,
            "exactly one redemption may win: {a:?} {b:?}"
        );
        let (changed, requests): (i64, i64) = sqlx::query_as(
            "SELECT (SELECT count(*) FROM event WHERE kind='password.changed'),
                    (SELECT count(*) FROM password_reset)",
        )
        .fetch_one(&pool)
        .await
        .unwrap();
        assert_eq!((changed, requests), (1, 0));
    }
}
