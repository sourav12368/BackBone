use super::*;

mod activity;
mod breach_register;
mod company_dates;
mod deliveries;
mod dpia_register;
mod events;
mod files;
mod managed_staff;
mod outbox;
mod projects_view_all;
mod rule_authority;
mod scheduler;

const ACTOR: Uuid = Uuid::from_u128(1);
const TARGET: Uuid = Uuid::from_u128(2);

fn erase_input(target: Uuid, confirm_email: &str, reason: &str) -> erase::EraseInput {
    erase::EraseInput::new(target, confirm_email.to_owned(), reason.to_owned())
}

const STEP_UP_KEY: [u8; 32] = [7; 32];
const STEP_UP_SECRET: &[u8] = b"12345678901234567890";

/// Give a person a real encrypted authenticator seed, as sign-in expects.
async fn seal_seed(pool: &PgPool, person: Uuid, secret: &[u8]) {
    use chacha20poly1305::{
        XChaCha20Poly1305,
        aead::{Aead, AeadCore, KeyInit, OsRng, Payload},
    };
    let cipher = XChaCha20Poly1305::new((&STEP_UP_KEY).into());
    let nonce = XChaCha20Poly1305::generate_nonce(&mut OsRng);
    let mut sealed = nonce.to_vec();
    sealed.extend(
        cipher
            .encrypt(
                &nonce,
                Payload {
                    msg: secret,
                    aad: format!("totp.seed:{person}").as_bytes(),
                },
            )
            .unwrap(),
    );
    sqlx::query(
        "INSERT INTO totp (id,created_by,person_id,seed_enc,last_totp_step)
         VALUES (gen_random_uuid(),$1,$1,$2,0)
         ON CONFLICT (person_id) DO UPDATE SET seed_enc=$2,last_totp_step=0",
    )
    .bind(person)
    .bind(sealed)
    .execute(pool)
    .await
    .unwrap();
}

fn current_code(secret: &[u8]) -> String {
    totp_rs::TOTP::new(totp_rs::Algorithm::SHA1, 6, 0, 30, secret.to_vec())
        .unwrap()
        .generate_current()
        .unwrap()
}

/// Wait out the end of a 30 second step so a code stays valid for the whole check.
async fn settle_step() {
    while std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs()
        % 30
        > 24
    {
        tokio::time::sleep(std::time::Duration::from_secs(1)).await;
    }
}

/// Erase as the fixture admin with a fresh, unused authenticator code.
async fn erase_stepped_up(ctx: &Ctx<'_>, input: erase::EraseInput) -> Result<(), ActionError> {
    settle_step().await;
    seal_seed(ctx.pool, ACTOR, STEP_UP_SECRET).await;
    erase::erase(ctx, &STEP_UP_KEY, input, &current_code(STEP_UP_SECRET)).await
}

async fn fixture(pool: &PgPool) -> Ctx<'_> {
    sqlx::raw_sql(r#"
        INSERT INTO company (id,created_by,name,timezone,currency,week_start,country)
        SELECT gen_random_uuid(), '00000000-0000-0000-0000-000000000001','Test','UTC','GBP',1,'GB';
        INSERT INTO person (id,company_id,created_by,name,email,status)
        SELECT ('00000000-0000-0000-0000-00000000000'||n)::uuid,id,created_by,'Fixture',n||'@example.invalid','active'
        FROM company CROSS JOIN generate_series(1,2) AS n;
        INSERT INTO role (id,created_by,name) SELECT gen_random_uuid(),created_by,'Manager' FROM company;
        INSERT INTO person_role (id,created_by,person_id,role_id)
        SELECT gen_random_uuid(),created_by,created_by,id FROM role;
        INSERT INTO session (id,created_by,person_id,token_hash,expires_at)
        SELECT gen_random_uuid(),id,id,decode(repeat('01',32),'hex'),now()+interval '1 hour' FROM person WHERE id=created_by;
        INSERT INTO session (id,created_by,person_id,token_hash,expires_at)
        SELECT gen_random_uuid(),id,id,decode(repeat('0'||n,32),'hex'),now()+interval '1 hour'
        FROM person CROSS JOIN generate_series(2,3) AS n WHERE id<>created_by;
    "#).execute(pool).await.unwrap();
    Ctx {
        pool,
        session_hash: &[1; 32],
    }
}

async fn grant(pool: &PgPool) {
    sqlx::raw_sql(
        "INSERT INTO role_grant (id,created_by,role_id,capability,scope)
        SELECT gen_random_uuid(),created_by,id,'admin.people','all' FROM role",
    )
    .execute(pool)
    .await
    .unwrap();
}

async fn counts(pool: &PgPool) -> (i64, i64, i64, i64) {
    sqlx::query_as("SELECT (SELECT count(*) FROM person WHERE status='active'),
        (SELECT count(*) FROM session), (SELECT count(*) FROM event), (SELECT count(*) FROM audit_entry)")
        .fetch_one(pool).await.unwrap()
}

#[sqlx::test(migrations = "../../migrations/core")]
async fn personal_data_export_contains_core_rows_and_audits_once(pool: PgPool) {
    let ctx = fixture(&pool).await;
    sqlx::raw_sql(
        r#"
        INSERT INTO team (id,created_by,name,manager_id)
        VALUES (gen_random_uuid(),'00000000-0000-0000-0000-000000000001','Core','00000000-0000-0000-0000-000000000001');
        INSERT INTO team_member (id,created_by,team_id,person_id)
        SELECT gen_random_uuid(),created_by,id,manager_id FROM team WHERE name='Core';
        INSERT INTO "group" (id,created_by,name)
        VALUES (gen_random_uuid(),'00000000-0000-0000-0000-000000000001','Ops');
        INSERT INTO group_member (id,created_by,group_id,person_id)
        SELECT gen_random_uuid(),created_by,id,'00000000-0000-0000-0000-000000000001' FROM "group" WHERE name='Ops';
        INSERT INTO role_grant (id,created_by,role_id,capability,scope)
        SELECT gen_random_uuid(),created_by,id,'admin.people','all' FROM role WHERE name='Manager';
        INSERT INTO role_deny (id,created_by,role_id,capability)
        SELECT gen_random_uuid(),created_by,id,'payroll.view' FROM role WHERE name='Manager';
        INSERT INTO group_grant (id,created_by,group_id,capability,scope)
        SELECT gen_random_uuid(),created_by,id,'reports.view','own' FROM "group" WHERE name='Ops';
        INSERT INTO person_grant (id,created_by,person_id,capability,scope)
        VALUES (gen_random_uuid(),'00000000-0000-0000-0000-000000000001',
                '00000000-0000-0000-0000-000000000001','my_work.view','own');
        INSERT INTO credential (id,created_by,person_id,password_hash)
        VALUES (gen_random_uuid(),'00000000-0000-0000-0000-000000000001',
                '00000000-0000-0000-0000-000000000001','NEVER_EXPORT_PASSWORD_HASH');
        INSERT INTO totp (id,created_by,person_id,seed_enc,last_totp_step)
        VALUES (gen_random_uuid(),'00000000-0000-0000-0000-000000000001',
                '00000000-0000-0000-0000-000000000001',decode(repeat('01',40),'hex'),0);
        INSERT INTO password_reset
            (id,created_at,updated_at,created_by,person_id,code_digest,expires_at,outbox_enc,attempts,lease)
        VALUES
            (gen_random_uuid(),now()+interval '10 seconds',now()+interval '10 seconds',
             '00000000-0000-7000-8000-000000000001',
             '00000000-0000-0000-0000-000000000001',decode(repeat('ab',32),'hex'),
             now()+interval '1 hour',convert_to('OWN_RESET_CIPHERTEXT_SENTINEL','UTF8'),2,
             'bbbbbbbb-bbbb-4bbb-8bbb-bbbbbbbbbbbb'),
            (gen_random_uuid(),now(),now(),'00000000-0000-7000-8000-000000000001',
             '00000000-0000-0000-0000-000000000002',decode(repeat('cd',32),'hex'),
             now()+interval '1 hour',convert_to('OTHER_PERSON_RESET_CIPHERTEXT_SENTINEL','UTF8'),3,
             'aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa');
        INSERT INTO event (id,created_at,created_by,kind,subject,payload)
        VALUES
            (gen_random_uuid(),now(),'00000000-0000-0000-0000-000000000001','lead.created',
             '00000000-0000-0000-0000-000000000002','{"email":"other-person@example.invalid"}'),
            (gen_random_uuid(),now(),'00000000-0000-0000-0000-000000000001','person.updated',
             '00000000-0000-0000-0000-000000000001','{"secret":"not-for-export"}'),
            (gen_random_uuid(),now()+interval '1 second','00000000-0000-7000-8000-000000000001',
             'password.requested','00000000-0000-0000-0000-000000000001','{}'),
            (gen_random_uuid(),now()+interval '2 seconds','00000000-0000-7000-8000-000000000001',
             'reset.claimed','00000000-0000-0000-0000-000000000001','{}'),
            (gen_random_uuid(),now()+interval '3 seconds','00000000-0000-7000-8000-000000000001',
             'reset.delivered','00000000-0000-0000-0000-000000000001','{}'),
            (gen_random_uuid(),now()+interval '4 seconds','00000000-0000-7000-8000-000000000001',
             'reset.failed','00000000-0000-0000-0000-000000000001','{}'),
            (gen_random_uuid(),now()+interval '5 seconds','00000000-0000-7000-8000-000000000001',
             'reset.expired','00000000-0000-0000-0000-000000000001','{}'),
            (gen_random_uuid(),now()+interval '6 seconds','00000000-0000-7000-8000-000000000001',
             'reset.cleaned','00000000-0000-0000-0000-000000000001','{}'),
            (gen_random_uuid(),now()+interval '7 seconds','00000000-0000-7000-8000-000000000001',
             'password.changed','00000000-0000-0000-0000-000000000001','{}'),
            (gen_random_uuid(),now()+interval '8 seconds','00000000-0000-7000-8000-000000000001',
             'password.requested','00000000-0000-0000-0000-000000000002','{}'),
            (gen_random_uuid(),now()+interval '9 seconds','00000000-0000-7000-8000-000000000001',
             'reset.claimed','00000000-0000-0000-0000-000000000002','{}');
        INSERT INTO audit_entry (id,created_by,actor,action,subject,before,after)
        VALUES
            (gen_random_uuid(),'00000000-0000-0000-0000-000000000001',
             '00000000-0000-0000-0000-000000000001','core.test','00000000-0000-0000-0000-000000000002',
             '{"email":"other-person@example.invalid"}','{"email":"changed@example.invalid"}'),
            (gen_random_uuid(),'00000000-0000-0000-0000-000000000001',
             '00000000-0000-0000-0000-000000000002','core.test','00000000-0000-0000-0000-000000000001',
             '{"secret":"not-for-export"}','{"secret":"still-not-for-export"}');
        "#,
    )
    .execute(&pool)
    .await
    .unwrap();

    let data = gdpr::export(&ctx).await.unwrap();
    assert_eq!(data.person.id, ACTOR.to_string());
    assert_eq!(data.person.email, "1@example.invalid");
    assert_eq!(data.company.name, "Test");
    assert_eq!(data.roles.len(), 1);
    assert_eq!(data.teams.len(), 1);
    assert_eq!(data.teams[0].relationship, "manager");
    assert_eq!(data.groups.len(), 1);
    assert_eq!(data.permissions.len(), 4);
    assert_eq!(data.sessions.len(), 1);
    assert!(data.credential.is_some());
    assert!(data.authenticator.is_some());
    assert_eq!(data.events.len(), 9);
    assert_eq!(data.activity.len(), 2);
    assert_eq!(data.password_resets.len(), 1);
    assert_eq!(data.password_resets[0].request_status, "active");
    assert_eq!(data.password_resets[0].delivery_status, "pending");
    assert!(!data.password_resets[0].requested_at.is_empty());
    assert!(!data.password_resets[0].updated_at.is_empty());
    assert!(!data.password_resets[0].expires_at.is_empty());
    assert_eq!(data.password_reset_history.len(), 7);
    assert_eq!(
        data.password_reset_history
            .iter()
            .map(|row| row.status.as_str())
            .collect::<Vec<_>>(),
        vec![
            "requested",
            "delivery_claimed",
            "delivered",
            "delivery_failed",
            "expired",
            "cleaned",
            "password_changed",
        ]
    );
    let exported = format!("{data:?}");
    let digest_a = "ab".repeat(32);
    let digest_b = "cd".repeat(32);
    for secret in [
        "NEVER_EXPORT_PASSWORD_HASH",
        "not-for-export",
        "other-person@example.invalid",
        "seed_enc",
        "token_hash",
        "outbox_enc",
        "code_digest",
        "lease",
        "attempts",
        "next_attempt",
        "OWN_RESET_CIPHERTEXT_SENTINEL",
        "OTHER_PERSON_RESET_CIPHERTEXT_SENTINEL",
        "RESET_CIPHERTEXT_SENTINEL",
        "RESET_CODE_SENTINEL",
        "RESET_LEASE_SENTINEL",
        digest_a.as_str(),
        digest_b.as_str(),
        "aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa",
        "bbbbbbbb-bbbb-4bbb-8bbb-bbbbbbbbbbbb",
    ] {
        assert!(!exported.contains(secret), "export leaked {secret}");
    }
    let audits: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM audit_entry WHERE actor=$1 AND action='core.person_export'",
    )
    .bind(ACTOR)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(audits, 1);
}

#[sqlx::test(migrations = "../../migrations/core")]
async fn consent_record_withdraw_export_and_list_are_self_only(pool: PgPool) {
    let ctx = fixture(&pool).await;
    let input = || consent::ConsentInput {
        purpose: "payroll_provider".to_owned(),
        notice_version: "2026-01-v1".to_owned(),
    };
    consent::record(&ctx, input()).await.unwrap();
    sqlx::query(
        "INSERT INTO password_reset
         (id,created_by,person_id,code_digest,expires_at,outbox_enc)
         VALUES ($1,$2,$3,decode(repeat('ef',32),'hex'),now()+interval '15 minutes',NULL)",
    )
    .bind(Uuid::now_v7())
    .bind(reset::SYSTEM)
    .bind(ACTOR)
    .execute(&pool)
    .await
    .unwrap();
    sqlx::raw_sql(
        "INSERT INTO event (id,created_by,kind,subject)
         VALUES
         (gen_random_uuid(),'00000000-0000-7000-8000-000000000001','password.requested',
          '00000000-0000-0000-0000-000000000001'),
         (gen_random_uuid(),'00000000-0000-7000-8000-000000000001','reset.delivered',
          '00000000-0000-0000-0000-000000000001')",
    )
    .execute(&pool)
    .await
    .unwrap();

    // The server records the source; a client cannot claim its own provenance.
    assert!(
        serde_json::from_str::<consent::ConsentInput>(
            r#"{"purpose":"payroll_provider","source":"web_form","notice_version":"2026-01-v1"}"#
        )
        .is_err()
    );
    let stored: (String, String) = sqlx::query_as(
        "SELECT source,notice_version FROM consent WHERE person_id=$1 AND purpose='payroll_provider'",
    )
    .bind(ACTOR)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(
        stored,
        (consent::SOURCE.to_owned(), "2026-01-v1".to_owned())
    );

    assert_eq!(
        consent::record(&ctx, input()).await,
        Err(ActionError::Conflict)
    );

    let mine = consent::list(&ctx).await.unwrap();
    assert_eq!(mine.len(), 1);
    assert_eq!(mine[0].purpose, "payroll_provider");
    assert_eq!(mine[0].source, consent::SOURCE);
    assert_eq!(mine[0].notice_version, "2026-01-v1");
    assert!(mine[0].withdrawn_at.is_none());

    // Another person's records are never in the caller's list.
    let other = Ctx {
        pool: &pool,
        session_hash: &[2; 32],
    };
    consent::record(
        &other,
        consent::ConsentInput {
            purpose: "wellbeing".to_owned(),
            notice_version: "2026-02-v1".to_owned(),
        },
    )
    .await
    .unwrap();
    assert_eq!(consent::list(&ctx).await.unwrap().len(), 1);
    let theirs = consent::list(&other).await.unwrap();
    assert_eq!(theirs.len(), 1);
    assert_eq!(theirs[0].purpose, "wellbeing");

    let exported = gdpr::export(&ctx).await.unwrap();
    assert_eq!(exported.consents.len(), 1);
    assert_eq!(exported.consents[0].purpose, "payroll_provider");
    assert_eq!(exported.consents[0].source, consent::SOURCE);
    assert_eq!(exported.consents[0].notice_version, "2026-01-v1");
    assert!(exported.consents[0].withdrawn_at.is_none());
    assert_eq!(exported.password_resets.len(), 1);
    assert_eq!(exported.password_resets[0].delivery_status, "delivered");
    assert_eq!(exported.password_reset_history.len(), 2);

    consent::withdraw(
        &ctx,
        consent::WithdrawInput {
            purpose: "payroll_provider".to_owned(),
        },
    )
    .await
    .unwrap();
    assert_eq!(
        consent::withdraw(
            &ctx,
            consent::WithdrawInput {
                purpose: "payroll_provider".to_owned(),
            },
        )
        .await,
        Err(ActionError::NotFound)
    );
    let withdrawn: Option<String> = sqlx::query_scalar(
        "SELECT withdrawn_at::text FROM consent WHERE person_id=$1 AND purpose='payroll_provider'",
    )
    .bind(ACTOR)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert!(withdrawn.is_some());
    assert!(consent::list(&ctx).await.unwrap()[0].withdrawn_at.is_some());
    let (given, withdrawn): (i64, i64) = sqlx::query_as(
        "SELECT
            (SELECT count(*) FROM event WHERE kind='consent.given'),
            (SELECT count(*) FROM event WHERE kind='consent.withdrawn')",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!((given, withdrawn), (2, 1));
    let (record_audits, withdraw_audits): (i64, i64) = sqlx::query_as(
        "SELECT
            (SELECT count(*) FROM audit_entry WHERE actor=$1 AND action='core.consent_record'),
            (SELECT count(*) FROM audit_entry WHERE actor=$1 AND action='core.consent_withdraw')",
    )
    .bind(ACTOR)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!((record_audits, withdraw_audits), (1, 1));
}

#[sqlx::test(migrations = "../../migrations/core")]
async fn consent_validates_values_and_requires_a_live_session(pool: PgPool) {
    let _ctx = fixture(&pool).await;
    let invalid = Ctx {
        pool: &pool,
        session_hash: &[9; 32],
    };
    for (purpose, notice_version) in [
        ("WhatsApp Marketing", "2026-01-v1"),
        ("payroll_provider", "January 2026"),
        ("payroll_provider", ""),
    ] {
        assert_eq!(
            consent::record(
                &invalid,
                consent::ConsentInput {
                    purpose: purpose.to_owned(),
                    notice_version: notice_version.to_owned(),
                },
            )
            .await,
            Err(ActionError::Invalid)
        );
    }
    assert_eq!(
        consent::record(
            &invalid,
            consent::ConsentInput {
                purpose: "payroll_provider".to_owned(),
                notice_version: "2026-01-v1".to_owned(),
            },
        )
        .await,
        Err(ActionError::Denied)
    );
    assert_eq!(consent::list(&invalid).await, Err(ActionError::Denied));
    let count: i64 = sqlx::query_scalar("SELECT count(*) FROM consent")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(count, 0);
    let audits: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM audit_entry WHERE action IN ('core.consent_record','core.consent_withdraw')",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(audits, 0);
}

#[sqlx::test(migrations = "../../migrations/core")]
async fn person_erasure_anonymises_account_and_preserves_audit(pool: PgPool) {
    let ctx = fixture(&pool).await;
    grant(&pool).await;
    sqlx::raw_sql(
        r#"
        INSERT INTO person_role (id,created_by,person_id,role_id)
        SELECT gen_random_uuid(),created_by,'00000000-0000-0000-0000-000000000002',id
        FROM role WHERE name='Manager';
        INSERT INTO team (id,created_by,name,manager_id)
        VALUES (gen_random_uuid(),'00000000-0000-0000-0000-000000000001','Target team',
                '00000000-0000-0000-0000-000000000002');
        INSERT INTO team_member (id,created_by,team_id,person_id)
        SELECT gen_random_uuid(),created_by,id,'00000000-0000-0000-0000-000000000002'
        FROM team WHERE name='Target team';
        INSERT INTO "group" (id,created_by,name)
        VALUES (gen_random_uuid(),'00000000-0000-0000-0000-000000000001','Target group');
        INSERT INTO group_member (id,created_by,group_id,person_id)
        SELECT gen_random_uuid(),created_by,id,'00000000-0000-0000-0000-000000000002'
        FROM "group" WHERE name='Target group';
        INSERT INTO person_grant (id,created_by,person_id,capability,scope)
        VALUES (gen_random_uuid(),'00000000-0000-0000-0000-000000000001',
                '00000000-0000-0000-0000-000000000002','reports.view','own');
        INSERT INTO credential (id,created_by,person_id,password_hash)
        VALUES (gen_random_uuid(),'00000000-0000-0000-0000-000000000002',
                '00000000-0000-0000-0000-000000000002','erase-this-password-hash');
        INSERT INTO totp (id,created_by,person_id,seed_enc,last_totp_step)
        VALUES (gen_random_uuid(),'00000000-0000-0000-0000-000000000002',
                '00000000-0000-0000-0000-000000000002',decode(repeat('02',40),'hex'),0);
        INSERT INTO password_reset (id,created_by,person_id,code_digest,expires_at,outbox_enc)
        VALUES (gen_random_uuid(),'00000000-0000-0000-0000-000000000002',
                '00000000-0000-0000-0000-000000000002',decode(repeat('03',32),'hex'),
                clock_timestamp()+interval '10 minutes',decode(repeat('04',48),'hex'));
        INSERT INTO consent (id,created_by,person_id,purpose,source)
        VALUES (gen_random_uuid(),'00000000-0000-0000-0000-000000000002',
                '00000000-0000-0000-0000-000000000002','payroll_provider','web_form');
        INSERT INTO processing_activity (
            id,created_by,company_id,data_type,name,purpose,lawful_basis,
            data_subject_categories,personal_data_categories,recipient_categories,
            retention_criteria,security_measures,subprocessors)
        SELECT gen_random_uuid(),created_by,id,'staff_records','Staff records',
            'Manage payroll','contract',ARRAY['employees'],ARRAY['contact details'],
            ARRAY['payroll provider'],'Six years','Encrypted at rest',
            ARRAY['Payroll Bureau Ltd',' HMRC ']
        FROM company;
        INSERT INTO event (id,created_by,kind,subject,payload,error)
        VALUES
            (gen_random_uuid(),'00000000-0000-0000-0000-000000000002','lead.created',
             '00000000-0000-0000-0000-000000000002',
             '{"email":"target@example.invalid"}','target@example.invalid'),
            (gen_random_uuid(),'00000000-0000-0000-0000-000000000002','password.requested',
             '00000000-0000-0000-0000-000000000002',
             '{"reset_code":"NEVER_EXPORT_RESET_CODE"}','NEVER_EXPORT_RESET_ERROR');
        INSERT INTO audit_entry (id,created_by,actor,action,subject)
        VALUES (gen_random_uuid(),'00000000-0000-0000-0000-000000000002',
                '00000000-0000-0000-0000-000000000002','core.test',
                '00000000-0000-0000-0000-000000000002');
        "#,
    )
    .execute(&pool)
    .await
    .unwrap();

    erase_stepped_up(
        &ctx,
        erase_input(TARGET, "2@example.invalid", "Employee left the company"),
    )
    .await
    .unwrap();
    let (name, email, status, locale, created_by, anonymized_at): (
        String,
        String,
        String,
        Option<String>,
        Uuid,
        Option<String>,
    ) = sqlx::query_as(
        "SELECT name,email,status,locale,created_by,anonymized_at::text
         FROM person WHERE id=$1",
    )
    .bind(TARGET)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(name, "Erased person");
    assert!(email.starts_with("erased+"));
    assert!(email.ends_with("@example.invalid"));
    assert_eq!(status, "inactive");
    assert!(locale.is_none());
    assert_eq!(created_by, reset::SYSTEM);
    assert!(anonymized_at.is_some());

    let (sessions, credentials, totp, resets, roles, teams, groups, grants): (
        i64,
        i64,
        i64,
        i64,
        i64,
        i64,
        i64,
        i64,
    ) = sqlx::query_as(
        "SELECT
            (SELECT count(*) FROM session WHERE person_id=$1),
            (SELECT count(*) FROM credential WHERE person_id=$1),
            (SELECT count(*) FROM totp WHERE person_id=$1),
            (SELECT count(*) FROM password_reset WHERE person_id=$1),
            (SELECT count(*) FROM person_role WHERE person_id=$1),
            (SELECT count(*) FROM team_member WHERE person_id=$1),
            (SELECT count(*) FROM group_member WHERE person_id=$1),
            (SELECT count(*) FROM person_grant WHERE person_id=$1)",
    )
    .bind(TARGET)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(
        (
            sessions,
            credentials,
            totp,
            resets,
            roles,
            teams,
            groups,
            grants
        ),
        (0, 0, 0, 0, 0, 0, 0, 0)
    );

    let manager: Option<Uuid> =
        sqlx::query_scalar("SELECT manager_id FROM team WHERE name='Target team'")
            .fetch_one(&pool)
            .await
            .unwrap();
    assert!(manager.is_none());
    let (consent_person, consent_withdrawn, consent_anonymized): (
        Option<Uuid>,
        Option<String>,
        Option<String>,
    ) = sqlx::query_as(
        "SELECT person_id,withdrawn_at::text,anonymized_at::text
         FROM consent WHERE purpose='payroll_provider'",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert!(consent_person.is_none());
    assert!(consent_withdrawn.is_some());
    assert!(consent_anonymized.is_some());

    // Event history is never rewritten: the person stays an opaque UUID and the
    // payload is untouched, because the app role cannot update event at all.
    let (event_creator, event_subject, payload, error): (Uuid, Uuid, String, Option<String>) =
        sqlx::query_as(
            "SELECT created_by,subject,payload::text,error FROM event WHERE kind='lead.created'",
        )
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!((event_creator, event_subject), (TARGET, TARGET));
    assert!(payload.contains("target@example.invalid"));
    assert_eq!(error.as_deref(), Some("target@example.invalid"));

    let (erasure_reason, erasure_actor): (String, Uuid) =
        sqlx::query_as("SELECT reason,actor FROM person_erasure WHERE person_id=$1")
            .bind(TARGET)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(erasure_reason, "Employee left the company");
    assert_eq!(erasure_actor, ACTOR);
    let notified: Vec<String> =
        sqlx::query_scalar("SELECT processor FROM person_erasure_notification ORDER BY processor")
            .fetch_all(&pool)
            .await
            .unwrap();
    assert_eq!(notified, vec!["HMRC", "Payroll Bureau Ltd"]);
    let pending: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM person_erasure_notification WHERE status='pending'",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(pending, 2);

    // Event history is not rewritten by erasure, so reset events keep the
    // opaque person reference as well.
    let (reset_creator, reset_subject): (Uuid, Uuid) =
        sqlx::query_as("SELECT created_by,subject FROM event WHERE kind='password.requested'")
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!((reset_creator, reset_subject), (TARGET, TARGET));

    let preserved_actor: Uuid =
        sqlx::query_scalar("SELECT actor FROM audit_entry WHERE action='core.test'")
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(preserved_actor, TARGET);
    let (audit_count, erased_events): (i64, i64) = sqlx::query_as(
        "SELECT
            (SELECT count(*) FROM audit_entry WHERE action='core.person_erase'),
            (SELECT count(*) FROM event WHERE kind='person.erased')",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!((audit_count, erased_events), (1, 1));

    assert_eq!(
        erase_stepped_up(
            &ctx,
            erase_input(TARGET, "2@example.invalid", "Employee left the company")
        )
        .await,
        Err(ActionError::Denied)
    );
    let repeated: i64 =
        sqlx::query_scalar("SELECT count(*) FROM audit_entry WHERE action='core.person_erase'")
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(repeated, 1);
}

#[sqlx::test(migrations = "../../migrations/core")]
async fn person_erasure_requires_all_scope_and_protects_self_and_owner(pool: PgPool) {
    let ctx = fixture(&pool).await;
    let target = || erase_input(TARGET, "2@example.invalid", "Employee left the company");
    assert_eq!(
        erase_stepped_up(&ctx, target()).await,
        Err(ActionError::Denied)
    );
    grant(&pool).await;
    assert_eq!(
        erase_stepped_up(&ctx, erase_input(ACTOR, "1@example.invalid", "Self")).await,
        Err(ActionError::Denied)
    );
    sqlx::raw_sql(
        r#"
        INSERT INTO role (id,created_by,name,superadmin)
        VALUES (gen_random_uuid(),'00000000-0000-0000-0000-000000000001','Owner',true);
        INSERT INTO person_role (id,created_by,person_id,role_id)
        SELECT gen_random_uuid(),created_by,'00000000-0000-0000-0000-000000000002',id
        FROM role WHERE name='Owner';
        "#,
    )
    .execute(&pool)
    .await
    .unwrap();
    assert_eq!(
        erase_stepped_up(&ctx, target()).await,
        Err(ActionError::Denied)
    );
    let audits: i64 =
        sqlx::query_scalar("SELECT count(*) FROM audit_entry WHERE action='core.person_erase'")
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(audits, 0);
}

#[sqlx::test(migrations = "../../migrations/core")]
async fn person_erasure_refuses_a_target_in_another_company(pool: PgPool) {
    let ctx = fixture(&pool).await;
    grant(&pool).await;
    // One install holds one company, so a second company only exists in a
    // restored or merged database. The guard must still hold there.
    sqlx::query("DROP INDEX company_single_install")
        .execute(&pool)
        .await
        .unwrap();
    let other_company: Uuid = sqlx::query_scalar(
        "INSERT INTO company (id,created_by,name,timezone,currency,week_start,country)
         VALUES (gen_random_uuid(),$1,'Other company','UTC','GBP',1,'GB') RETURNING id",
    )
    .bind(ACTOR)
    .fetch_one(&pool)
    .await
    .unwrap();
    let foreign = Uuid::from_u128(3);
    sqlx::query(
        "INSERT INTO person (id,company_id,created_by,name,email,status)
         VALUES ($1,$2,$3,'Other person','3@example.invalid','active')",
    )
    .bind(foreign)
    .bind(other_company)
    .bind(ACTOR)
    .execute(&pool)
    .await
    .unwrap();

    // A target in another company is refused without writing anything.
    assert_eq!(
        erase_stepped_up(
            &ctx,
            erase_input(foreign, "3@example.invalid", "Foreign target")
        )
        .await,
        Err(ActionError::Denied)
    );

    // A hold on the foreign target is not disclosed: the answer stays Denied.
    sqlx::query(
        "INSERT INTO person_hold (id,created_by,person_id,held,reason)
         VALUES (gen_random_uuid(),$1,$2,true,'Litigation hold')",
    )
    .bind(ACTOR)
    .bind(foreign)
    .execute(&pool)
    .await
    .unwrap();
    assert_eq!(
        erase_stepped_up(
            &ctx,
            erase_input(foreign, "3@example.invalid", "Foreign target")
        )
        .await,
        Err(ActionError::Denied)
    );
    sqlx::query(
        "INSERT INTO person_hold (id,created_by,person_id,held,reason)
         VALUES (gen_random_uuid(),$1,$2,false,'Hold released')",
    )
    .bind(ACTOR)
    .bind(foreign)
    .execute(&pool)
    .await
    .unwrap();

    // A legal-obligation retention rule is not disclosed either.
    sqlx::query(
        "INSERT INTO retention_rule
             (id,created_by,data_type,retention_days,enabled,legal_obligation)
         VALUES (gen_random_uuid(),$1,'staff_records',3650,true,true)",
    )
    .bind(ACTOR)
    .execute(&pool)
    .await
    .unwrap();
    assert_eq!(
        erase_stepped_up(
            &ctx,
            erase_input(foreign, "3@example.invalid", "Foreign target")
        )
        .await,
        Err(ActionError::Denied)
    );

    // An inactive actor cannot erase, even inside their own company.
    sqlx::query("UPDATE person SET status='inactive' WHERE id=$1")
        .bind(ACTOR)
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(
        erase_stepped_up(
            &ctx,
            erase_input(TARGET, "2@example.invalid", "Employee left the company")
        )
        .await,
        Err(ActionError::Denied)
    );

    // Neither person was written to, and nothing was recorded.
    let people: Vec<(Uuid, String, Option<String>)> =
        sqlx::query_as("SELECT id,status,anonymized_at::text FROM person WHERE id=$1 OR id=$2")
            .bind(TARGET)
            .bind(foreign)
            .fetch_all(&pool)
            .await
            .unwrap();
    assert_eq!(people.len(), 2);
    assert!(
        people
            .iter()
            .all(|(_, status, anonymized)| status == "active" && anonymized.is_none())
    );
    let (events, audits, erasures, notifications): (i64, i64, i64, i64) = sqlx::query_as(
        "SELECT
            (SELECT count(*) FROM event),
            (SELECT count(*) FROM audit_entry),
            (SELECT count(*) FROM person_erasure),
            (SELECT count(*) FROM person_erasure_notification)",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!((events, audits, erasures, notifications), (0, 0, 0, 0));
}

#[sqlx::test(migrations = "../../migrations/core")]
async fn finance_and_payroll_retention_rules_start_out_of_force_until_saved(pool: PgPool) {
    let ctx = fixture(&pool).await;
    sqlx::query(
        "INSERT INTO role_grant (id,created_by,role_id,capability,scope)
         SELECT gen_random_uuid(),created_by,id,'admin.settings','all'
         FROM role WHERE name='Manager'",
    )
    .execute(&pool)
    .await
    .unwrap();

    // Nothing is in force and nothing is deletable until a period is saved.
    let mut tx = pool.begin().await.unwrap();
    for kind in [
        retention::DataType::FinanceInvoices,
        retention::DataType::PayrollRuns,
        retention::DataType::PayrollExports,
    ] {
        assert_eq!(
            retention::in_force_days(&mut tx, kind).await,
            Err(ActionError::Conflict),
            "{kind}"
        );
    }
    tx.rollback().await.unwrap();

    retention::save(
        &ctx,
        retention::RetentionInput {
            data_type: retention::DataType::FinanceInvoices,
            retention_days: 2192,
            in_force: true,
            justification: "Confirmed with the accountant".to_owned(),
        },
    )
    .await
    .unwrap();
    let mut tx = pool.begin().await.unwrap();
    assert_eq!(
        retention::in_force_days(&mut tx, retention::DataType::FinanceInvoices).await,
        Ok(2192)
    );
    assert_eq!(
        retention::in_force_days(&mut tx, retention::DataType::PayrollRuns).await,
        Err(ActionError::Conflict)
    );
    tx.rollback().await.unwrap();
}

#[sqlx::test(migrations = "../../migrations/core")]
async fn retention_rules_save_update_list_history_and_audit(pool: PgPool) {
    let ctx = fixture(&pool).await;
    sqlx::query(
        "INSERT INTO role_grant (id,created_by,role_id,capability,scope)
         SELECT gen_random_uuid(),created_by,id,'admin.settings','all'
         FROM role WHERE name='Manager'",
    )
    .execute(&pool)
    .await
    .unwrap();

    retention::save(
        &ctx,
        retention::RetentionInput {
            data_type: retention::DataType::Sessions,
            retention_days: 90,
            in_force: true,
            justification: "Annual retention review".to_owned(),
        },
    )
    .await
    .unwrap();
    let initial = retention::list(&ctx).await.unwrap();
    assert_eq!(initial.len(), 1);
    assert_eq!(initial[0].data_type, retention::DataType::Sessions);
    assert_eq!(initial[0].retention_days, 90);
    assert!(initial[0].in_force);

    retention::save(
        &ctx,
        retention::RetentionInput {
            data_type: retention::DataType::Sessions,
            retention_days: 30,
            in_force: false,
            justification: "Shortened after the DPO review".to_owned(),
        },
    )
    .await
    .unwrap();
    let updated = retention::list(&ctx).await.unwrap();
    assert_eq!(updated.len(), 1);
    assert_eq!(updated[0].retention_days, 30);
    assert!(!updated[0].in_force);

    // The previous release still writes `enabled`; the trigger keeps it equal.
    let (enabled, in_force): (bool, bool) =
        sqlx::query_as("SELECT enabled,in_force FROM retention_rule WHERE data_type='sessions'")
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!((enabled, in_force), (false, false));

    let history = retention::history(&ctx, retention::DataType::Sessions)
        .await
        .unwrap();
    assert_eq!(history.len(), 2);
    assert_eq!(history[0].revision_no, 2);
    assert_eq!(history[0].retention_days, 30);
    assert!(!history[0].in_force);
    assert_eq!(history[0].justification, "Shortened after the DPO review");
    assert_eq!(history[1].revision_no, 1);
    assert_eq!(history[1].justification, "Annual retention review");

    let (events, audits): (i64, i64) = sqlx::query_as(
        "SELECT (SELECT count(*) FROM event WHERE kind='retention.changed'),
                (SELECT count(*) FROM audit_entry WHERE action='core.retention_save')",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!((events, audits), (2, 2));
}

#[sqlx::test(migrations = "../../migrations/core")]
async fn retention_rules_reject_invalid_values_and_require_all_scope(pool: PgPool) {
    let ctx = fixture(&pool).await;
    assert!(matches!(
        retention::list(&ctx).await,
        Err(ActionError::Denied)
    ));
    assert_eq!(
        retention::save(
            &ctx,
            retention::RetentionInput {
                data_type: retention::DataType::Sessions,
                retention_days: 30,
                in_force: true,
                justification: "Initial rule".to_owned(),
            },
        )
        .await,
        Err(ActionError::Denied)
    );

    sqlx::query(
        "INSERT INTO role_grant (id,created_by,role_id,capability,scope)
         SELECT gen_random_uuid(),created_by,id,'admin.settings','all'
         FROM role WHERE name='Manager'",
    )
    .execute(&pool)
    .await
    .unwrap();
    assert_eq!(
        retention::save(
            &ctx,
            retention::RetentionInput {
                data_type: retention::DataType::Sessions,
                retention_days: 0,
                in_force: true,
                justification: "Initial rule".to_owned(),
            },
        )
        .await,
        Err(ActionError::Invalid)
    );
    assert_eq!(
        retention::save(
            &ctx,
            retention::RetentionInput {
                data_type: retention::DataType::Sessions,
                retention_days: 30,
                in_force: true,
                justification: "  ".to_owned(),
            },
        )
        .await,
        Err(ActionError::Invalid)
    );
    let (rules, revisions, events, audits): (i64, i64, i64, i64) = sqlx::query_as(
        "SELECT (SELECT count(*) FROM retention_rule),
                (SELECT count(*) FROM retention_rule_revision),
                (SELECT count(*) FROM event WHERE kind='retention.changed'),
                (SELECT count(*) FROM audit_entry WHERE action='core.retention_save')",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!((rules, revisions, events, audits), (0, 0, 0, 0));
}

#[sqlx::test(migrations = "../../migrations/core")]
async fn processing_activity_save_update_list_and_scope(pool: PgPool) {
    let ctx = fixture(&pool).await;
    sqlx::query(
        "INSERT INTO role_grant (id,created_by,role_id,capability,scope)
         SELECT gen_random_uuid(),created_by,id,'admin.settings','all'
         FROM role WHERE name='Manager'",
    )
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO retention_rule (id,created_by,data_type,retention_days,enabled)
         VALUES (gen_random_uuid(),$1,'staff_accounts',90,true)",
    )
    .bind(ACTOR)
    .execute(&pool)
    .await
    .unwrap();

    let input = processing::ProcessingActivityInput {
        data_type: "staff_records".to_owned(),
        name: " Staff records ".to_owned(),
        purpose: " Manage employment and payroll administration ".to_owned(),
        lawful_basis: "contract".to_owned(),
        data_subject_categories: vec![" employees ".to_owned()],
        personal_data_categories: vec![
            "contact details".to_owned(),
            "employment details".to_owned(),
        ],
        recipient_categories: vec!["authorised staff".to_owned(), "payroll provider".to_owned()],
        transfer_details: None,
        transfer_safeguards: None,
        retention_data_type: Some("staff_accounts".to_owned()),
        retention_criteria: "Retain for the configured employment-record period".to_owned(),
        security_measures: "Role-based access, encryption and audit logging".to_owned(),
        enabled: true,
        controller_name: "Test Company".to_owned(),
        controller_contact: "owner@example.invalid".to_owned(),
        privacy_contact: "privacy@example.invalid".to_owned(),
        processing_role: "controller".to_owned(),
        subprocessors: vec!["hosting provider".to_owned()],
        special_category_data: false,
        special_category_condition: None,
        consent_purpose: None,
        legitimate_interest_reference: None,
        review_interval_days: 90,
        mark_reviewed: true,
    };
    processing::save(&ctx, input).await.unwrap();
    let initial = processing::list(&ctx).await.unwrap();
    assert_eq!(initial.len(), 1);
    assert_eq!(initial[0].data_type, "staff_records");
    assert_eq!(initial[0].name, "Staff records");
    assert_eq!(
        initial[0].purpose,
        "Manage employment and payroll administration"
    );
    assert_eq!(
        initial[0].data_subject_categories,
        vec!["employees".to_owned()]
    );
    assert_eq!(initial[0].lawful_basis, "contract");
    assert_eq!(
        initial[0].retention_data_type.as_deref(),
        Some("staff_accounts")
    );
    let original_id = initial[0].id.clone();

    processing::save(
        &ctx,
        processing::ProcessingActivityInput {
            data_type: "staff_records".to_owned(),
            name: "=Staff and payroll records".to_owned(),
            purpose: "Manage employment, payroll and statutory reporting".to_owned(),
            lawful_basis: "legal_obligation".to_owned(),
            data_subject_categories: vec!["employees".to_owned(), "former employees".to_owned()],
            personal_data_categories: vec!["contact details".to_owned(), "pay details".to_owned()],
            recipient_categories: vec![
                "authorised staff".to_owned(),
                "payroll provider".to_owned(),
            ],
            transfer_details: Some("Processing in the EEA".to_owned()),
            transfer_safeguards: Some("EEA adequacy and processor contract".to_owned()),
            retention_data_type: Some("staff_accounts".to_owned()),
            retention_criteria: "Retain for statutory employment-record periods".to_owned(),
            security_measures: "Role-based access, encryption and audit logging".to_owned(),
            enabled: true,
            controller_name: "Test Company".to_owned(),
            controller_contact: "owner@example.invalid".to_owned(),
            privacy_contact: "privacy@example.invalid".to_owned(),
            processing_role: "controller".to_owned(),
            subprocessors: vec!["hosting provider".to_owned()],
            special_category_data: false,
            special_category_condition: None,
            consent_purpose: None,
            legitimate_interest_reference: None,
            review_interval_days: 90,
            mark_reviewed: false,
        },
    )
    .await
    .unwrap();
    let updated = processing::list(&ctx).await.unwrap();
    assert_eq!(updated.len(), 1);
    assert_eq!(updated[0].id, original_id);
    assert_eq!(updated[0].name, "=Staff and payroll records");
    assert_eq!(updated[0].lawful_basis, "legal_obligation");
    assert!(updated[0].reviewed_at.is_some());
    assert_eq!(updated[0].controller_name, "Test Company");
    let revisions = processing::history(&ctx, "staff_records").await.unwrap();
    assert_eq!(revisions.len(), 2);
    assert!(revisions[0].snapshot.contains("=Staff and payroll records"));
    let csv = processing::export_csv(&ctx).await.unwrap();
    assert!(csv.contains("\"'=Staff and payroll records\""));
    let exports: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM audit_entry WHERE action='core.processing_activity_export'",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(exports, 1);
    let creator: Uuid = sqlx::query_scalar(
        "SELECT created_by FROM processing_activity WHERE data_type='staff_records'",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(creator, ACTOR);

    sqlx::query("DROP INDEX company_single_install")
        .execute(&pool)
        .await
        .unwrap();
    let other_company: Uuid = sqlx::query_scalar(
        "INSERT INTO company (id,created_by,name,timezone,currency,week_start,country)
         VALUES (gen_random_uuid(),$1,'Other company','UTC','GBP',1,'GB')
         RETURNING id",
    )
    .bind(ACTOR)
    .fetch_one(&pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO processing_activity (
            id,created_by,company_id,data_type,name,purpose,lawful_basis,
            data_subject_categories,personal_data_categories,recipient_categories,
            retention_criteria,security_measures
         ) VALUES (
            gen_random_uuid(),$1,$2,'other_company','Other company activity','Other purpose',
            'contract',ARRAY['customers'],ARRAY['contact details'],ARRAY['internal staff'],
            'As required by contract','Restricted access'
         )",
    )
    .bind(ACTOR)
    .bind(other_company)
    .execute(&pool)
    .await
    .unwrap();
    let visible = processing::list(&ctx).await.unwrap();
    assert_eq!(visible.len(), 1);
    assert_eq!(visible[0].data_type, "staff_records");
    assert!(
        processing::history(&ctx, "other_company")
            .await
            .unwrap()
            .is_empty()
    );

    let (events, audits): (i64, i64) = sqlx::query_as(
        "SELECT (SELECT count(*) FROM event WHERE kind='processing.activity_changed'),
                (SELECT count(*) FROM audit_entry WHERE action='core.processing_activity_save')",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    let revisions: i64 = sqlx::query_scalar("SELECT count(*) FROM processing_activity_revision")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!((events, audits, revisions), (2, 2, 2));
}

#[sqlx::test(migrations = "../../migrations/core")]
async fn processing_activity_rejects_invalid_data_and_requires_all_scope(pool: PgPool) {
    let ctx = fixture(&pool).await;
    let valid = processing::ProcessingActivityInput {
        data_type: "staff_records".to_owned(),
        name: "Staff records".to_owned(),
        purpose: "Manage employment records".to_owned(),
        lawful_basis: "contract".to_owned(),
        data_subject_categories: vec!["employees".to_owned()],
        personal_data_categories: vec!["contact details".to_owned()],
        recipient_categories: vec!["authorised staff".to_owned()],
        transfer_details: None,
        transfer_safeguards: None,
        retention_data_type: None,
        retention_criteria: "As required by law".to_owned(),
        security_measures: "Restricted access".to_owned(),
        enabled: true,
        controller_name: "Test Company".to_owned(),
        controller_contact: "owner@example.invalid".to_owned(),
        privacy_contact: "privacy@example.invalid".to_owned(),
        processing_role: "controller".to_owned(),
        subprocessors: vec!["hosting provider".to_owned()],
        special_category_data: false,
        special_category_condition: None,
        consent_purpose: None,
        legitimate_interest_reference: None,
        review_interval_days: 90,
        mark_reviewed: false,
    };
    assert!(matches!(
        processing::list(&ctx).await,
        Err(ActionError::Denied)
    ));
    assert_eq!(
        processing::save(&ctx, valid).await,
        Err(ActionError::Denied)
    );

    sqlx::query(
        "INSERT INTO role_grant (id,created_by,role_id,capability,scope)
         SELECT gen_random_uuid(),created_by,id,'admin.settings','all'
         FROM role WHERE name='Manager'",
    )
    .execute(&pool)
    .await
    .unwrap();
    assert_eq!(
        processing::save(
            &ctx,
            processing::ProcessingActivityInput {
                data_type: "Staff Records".to_owned(),
                name: "Staff records".to_owned(),
                purpose: "Manage employment records".to_owned(),
                lawful_basis: "contract".to_owned(),
                data_subject_categories: vec!["employees".to_owned()],
                personal_data_categories: vec!["contact details".to_owned()],
                recipient_categories: vec!["authorised staff".to_owned()],
                transfer_details: None,
                transfer_safeguards: None,
                retention_data_type: None,
                retention_criteria: "As required by law".to_owned(),
                security_measures: "Restricted access".to_owned(),
                enabled: true,
                controller_name: "Test Company".to_owned(),
                controller_contact: "owner@example.invalid".to_owned(),
                privacy_contact: "privacy@example.invalid".to_owned(),
                processing_role: "controller".to_owned(),
                subprocessors: vec!["hosting provider".to_owned()],
                special_category_data: false,
                special_category_condition: None,
                consent_purpose: None,
                legitimate_interest_reference: None,
                review_interval_days: 90,
                mark_reviewed: false,
            },
        )
        .await,
        Err(ActionError::Invalid)
    );
    assert_eq!(
        processing::save(
            &ctx,
            processing::ProcessingActivityInput {
                data_type: "staff_records".to_owned(),
                name: "Staff records".to_owned(),
                purpose: "Manage employment records".to_owned(),
                lawful_basis: "unknown_basis".to_owned(),
                data_subject_categories: vec!["employees".to_owned()],
                personal_data_categories: vec!["contact details".to_owned()],
                recipient_categories: vec!["authorised staff".to_owned()],
                transfer_details: Some("Transfer to a third country".to_owned()),
                transfer_safeguards: None,
                retention_data_type: None,
                retention_criteria: "As required by law".to_owned(),
                security_measures: "Restricted access".to_owned(),
                enabled: true,
                controller_name: "Test Company".to_owned(),
                controller_contact: "owner@example.invalid".to_owned(),
                privacy_contact: "privacy@example.invalid".to_owned(),
                processing_role: "controller".to_owned(),
                subprocessors: vec!["hosting provider".to_owned()],
                special_category_data: false,
                special_category_condition: None,
                consent_purpose: None,
                legitimate_interest_reference: None,
                review_interval_days: 90,
                mark_reviewed: false,
            },
        )
        .await,
        Err(ActionError::Invalid)
    );
    assert_eq!(
        processing::save(
            &ctx,
            processing::ProcessingActivityInput {
                data_type: "staff_records".to_owned(),
                name: "Staff records".to_owned(),
                purpose: "Manage employment records".to_owned(),
                lawful_basis: "contract".to_owned(),
                data_subject_categories: vec!["employees".to_owned()],
                personal_data_categories: vec!["contact details".to_owned()],
                recipient_categories: vec!["authorised staff".to_owned()],
                transfer_details: None,
                transfer_safeguards: None,
                retention_data_type: Some("unknown_retention".to_owned()),
                retention_criteria: "As required by law".to_owned(),
                security_measures: "Restricted access".to_owned(),
                enabled: true,
                controller_name: "Test Company".to_owned(),
                controller_contact: "owner@example.invalid".to_owned(),
                privacy_contact: "privacy@example.invalid".to_owned(),
                processing_role: "controller".to_owned(),
                subprocessors: vec![],
                special_category_data: false,
                special_category_condition: None,
                consent_purpose: None,
                legitimate_interest_reference: None,
                review_interval_days: 90,
                mark_reviewed: false,
            },
        )
        .await,
        Err(ActionError::Invalid)
    );

    assert_eq!(
        processing::save(
            &ctx,
            processing::ProcessingActivityInput {
                data_type: "staff_records".to_owned(),
                name: "Staff records".to_owned(),
                purpose: "Manage employment records".to_owned(),
                lawful_basis: "consent".to_owned(),
                data_subject_categories: vec!["employees".to_owned()],
                personal_data_categories: vec!["contact details".to_owned()],
                recipient_categories: vec!["authorised staff".to_owned()],
                transfer_details: None,
                transfer_safeguards: None,
                retention_data_type: None,
                retention_criteria: "As required by law".to_owned(),
                security_measures: "Restricted access".to_owned(),
                enabled: true,
                controller_name: "Test Company".to_owned(),
                controller_contact: "owner@example.invalid".to_owned(),
                privacy_contact: "privacy@example.invalid".to_owned(),
                processing_role: "controller".to_owned(),
                subprocessors: vec![],
                special_category_data: false,
                special_category_condition: None,
                consent_purpose: Some("newsletter".to_owned()),
                legitimate_interest_reference: None,
                review_interval_days: 90,
                mark_reviewed: false,
            },
        )
        .await,
        Err(ActionError::Invalid)
    );
    assert_eq!(
        processing::save(
            &ctx,
            processing::ProcessingActivityInput {
                data_type: "staff_records".to_owned(),
                name: "Staff records".to_owned(),
                purpose: "Manage employment records".to_owned(),
                lawful_basis: "legitimate_interests".to_owned(),
                data_subject_categories: vec!["employees".to_owned()],
                personal_data_categories: vec!["contact details".to_owned()],
                recipient_categories: vec!["authorised staff".to_owned()],
                transfer_details: None,
                transfer_safeguards: None,
                retention_data_type: None,
                retention_criteria: "As required by law".to_owned(),
                security_measures: "Restricted access".to_owned(),
                enabled: true,
                controller_name: "Test Company".to_owned(),
                controller_contact: "owner@example.invalid".to_owned(),
                privacy_contact: "privacy@example.invalid".to_owned(),
                processing_role: "controller".to_owned(),
                subprocessors: vec![],
                special_category_data: false,
                special_category_condition: None,
                consent_purpose: None,
                legitimate_interest_reference: None,
                review_interval_days: 90,
                mark_reviewed: false,
            },
        )
        .await,
        Err(ActionError::Invalid)
    );
    assert_eq!(
        processing::save(
            &ctx,
            processing::ProcessingActivityInput {
                data_type: "staff_records".to_owned(),
                name: "Staff records".to_owned(),
                purpose: "Manage employment records".to_owned(),
                lawful_basis: "contract".to_owned(),
                data_subject_categories: vec!["employees".to_owned()],
                personal_data_categories: vec!["health information".to_owned()],
                recipient_categories: vec!["authorised staff".to_owned()],
                transfer_details: None,
                transfer_safeguards: None,
                retention_data_type: None,
                retention_criteria: "As required by law".to_owned(),
                security_measures: "Restricted access".to_owned(),
                enabled: true,
                controller_name: "Test Company".to_owned(),
                controller_contact: "owner@example.invalid".to_owned(),
                privacy_contact: "privacy@example.invalid".to_owned(),
                processing_role: "controller".to_owned(),
                subprocessors: vec![],
                special_category_data: true,
                special_category_condition: None,
                consent_purpose: None,
                legitimate_interest_reference: None,
                review_interval_days: 90,
                mark_reviewed: false,
            },
        )
        .await,
        Err(ActionError::Invalid)
    );
    let (activities, events, audits, revisions): (i64, i64, i64, i64) = sqlx::query_as(
        "SELECT (SELECT count(*) FROM processing_activity),
                (SELECT count(*) FROM event WHERE kind='processing.activity_changed'),
                (SELECT count(*) FROM audit_entry WHERE action='core.processing_activity_save'),
                (SELECT count(*) FROM processing_activity_revision)",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!((activities, events, audits, revisions), (0, 0, 0, 0));
}

#[sqlx::test(migrations = "../../migrations/core")]
async fn processing_activity_consent_basis_and_special_category_are_linked(pool: PgPool) {
    let ctx = fixture(&pool).await;
    sqlx::query(
        "INSERT INTO role_grant (id,created_by,role_id,capability,scope)
         SELECT gen_random_uuid(),created_by,id,'admin.settings','all'
         FROM role WHERE name='Manager'",
    )
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO consent (id,created_by,person_id,purpose,source)
         VALUES (gen_random_uuid(),$1,$1,'marketing','website')",
    )
    .bind(ACTOR)
    .execute(&pool)
    .await
    .unwrap();
    processing::save(
        &ctx,
        processing::ProcessingActivityInput {
            data_type: "marketing".to_owned(),
            name: "Marketing communications".to_owned(),
            purpose: "Send communications only where the person has opted in".to_owned(),
            lawful_basis: "consent".to_owned(),
            data_subject_categories: vec!["customers".to_owned()],
            personal_data_categories: vec!["email address".to_owned()],
            recipient_categories: vec!["authorised marketing staff".to_owned()],
            transfer_details: None,
            transfer_safeguards: None,
            retention_data_type: None,
            retention_criteria:
                "Retain while consent remains active and for the documented evidence period"
                    .to_owned(),
            security_measures: "Purpose-specific consent, withdrawal and restricted access"
                .to_owned(),
            enabled: true,
            controller_name: "Test Company".to_owned(),
            controller_contact: "owner@example.invalid".to_owned(),
            privacy_contact: "privacy@example.invalid".to_owned(),
            processing_role: "controller".to_owned(),
            subprocessors: vec![],
            special_category_data: true,
            special_category_condition: Some(
                "Article 9 condition documented by the controller".to_owned(),
            ),
            consent_purpose: Some("marketing".to_owned()),
            legitimate_interest_reference: None,
            review_interval_days: 90,
            mark_reviewed: false,
        },
    )
    .await
    .unwrap();
    let activities = processing::list(&ctx).await.unwrap();
    assert_eq!(activities.len(), 1);
    assert_eq!(activities[0].consent_purpose.as_deref(), Some("marketing"));
    assert!(activities[0].special_category_data);
    assert!(activities[0].special_category_condition.is_some());
}

#[sqlx::test(migrations = "../../migrations/core")]
async fn admin_can_export_an_inactive_person_and_the_audit_names_both(pool: PgPool) {
    let ctx = fixture(&pool).await;
    sqlx::query("UPDATE person SET status='inactive' WHERE id=$1")
        .bind(TARGET)
        .execute(&pool)
        .await
        .unwrap();

    // Without All-scope `admin.people` the route refuses, even for a colleague.
    assert!(matches!(
        gdpr::export_admin(&ctx, TARGET).await,
        Err(ActionError::Denied)
    ));
    grant(&pool).await;

    let data = gdpr::export_admin(&ctx, TARGET).await.unwrap();
    assert_eq!(data.person.id, TARGET.to_string());
    assert_eq!(data.person.status, "inactive");
    assert_eq!(data.company.name, "Test");

    let (actor, subject): (Uuid, Uuid) = sqlx::query_as(
        "SELECT actor,subject FROM audit_entry WHERE action='core.person_export_admin'",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!((actor, subject), (ACTOR, TARGET));
    // The audit row names people, not their values.
    let values: String = sqlx::query_scalar(
        "SELECT coalesce(before::text,'')||coalesce(after::text,'')
         FROM audit_entry WHERE action='core.person_export_admin'",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert!(!values.contains('@'));

    let event: (Uuid, String) =
        sqlx::query_as("SELECT subject,kind FROM event WHERE kind='person.exported'")
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(event, (TARGET, "person.exported".to_owned()));

    // The self export is unchanged: it still exports the caller only.
    let own = gdpr::export(&ctx).await.unwrap();
    assert_eq!(own.person.id, ACTOR.to_string());
}

#[sqlx::test(migrations = "../../migrations/core")]
async fn admin_export_reports_unknown_and_erased_people_as_not_found(pool: PgPool) {
    let ctx = fixture(&pool).await;
    grant(&pool).await;
    assert!(matches!(
        gdpr::export_admin(&ctx, Uuid::now_v7()).await,
        Err(ActionError::NotFound)
    ));
    assert!(matches!(
        gdpr::export_admin(&ctx, Uuid::nil()).await,
        Err(ActionError::Invalid)
    ));

    // An erased person has no data to export and must not be re-identifiable
    // through an empty record.
    sqlx::query("UPDATE person SET status='inactive',anonymized_at=clock_timestamp() WHERE id=$1")
        .bind(TARGET)
        .execute(&pool)
        .await
        .unwrap();
    assert!(matches!(
        gdpr::export_admin(&ctx, TARGET).await,
        Err(ActionError::NotFound)
    ));
    let exports: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM audit_entry WHERE action='core.person_export_admin'",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(exports, 0);
}

#[sqlx::test(migrations = "../../migrations/core")]
async fn personal_data_export_requires_a_live_session(pool: PgPool) {
    let _ctx = fixture(&pool).await;
    let invalid = Ctx {
        pool: &pool,
        session_hash: &[9; 32],
    };
    assert!(matches!(
        gdpr::export(&invalid).await,
        Err(ActionError::Denied)
    ));
    let audits: i64 =
        sqlx::query_scalar("SELECT count(*) FROM audit_entry WHERE action='core.person_export'")
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(audits, 0);
}

#[sqlx::test(migrations = "../../migrations/core")]
async fn deactivation_revokes_every_session_and_audits_once(pool: PgPool) {
    let ctx = fixture(&pool).await;
    grant(&pool).await;
    run::<Deactivate>(&ctx, TARGET).await.unwrap();
    assert_eq!(counts(&pool).await, (1, 1, 1, 1));
    let (actor, subject, action, kind): (Uuid, Uuid, String, String) = sqlx::query_as(
        "SELECT actor, subject, action, kind FROM audit_entry JOIN event USING (subject)",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!((actor, subject), (ACTOR, TARGET));
    assert_eq!(action, "core.person_deactivate");
    assert_eq!(kind, "person.deactivated");
    assert!(
        sqlx::raw_sql("DELETE FROM audit_entry")
            .execute(&pool)
            .await
            .is_err()
    );
    assert_eq!(
        run::<Deactivate>(&ctx, TARGET).await,
        Err(ActionError::Denied)
    );
    assert_eq!(counts(&pool).await, (1, 1, 1, 1));
}

#[sqlx::test(migrations = "../../migrations/core")]
async fn missing_or_insufficient_access_leaves_no_trace(pool: PgPool) {
    let ctx = fixture(&pool).await;
    assert_eq!(
        run::<Deactivate>(&ctx, Uuid::nil()).await,
        Err(ActionError::Invalid)
    );
    assert_eq!(
        run::<Deactivate>(&ctx, TARGET).await,
        Err(ActionError::Denied)
    );
    grant(&pool).await;
    assert_eq!(
        run::<Deactivate>(&ctx, ACTOR).await,
        Err(ActionError::Denied)
    );
    sqlx::raw_sql("UPDATE role_grant SET scope = 'team'")
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(
        run::<Deactivate>(&ctx, TARGET).await,
        Err(ActionError::Denied)
    );
    assert_eq!(counts(&pool).await, (2, 3, 0, 0));
}

#[sqlx::test(migrations = "../../migrations/core")]
async fn failed_audit_rolls_back_write_and_event(pool: PgPool) {
    let ctx = fixture(&pool).await;
    grant(&pool).await;
    sqlx::raw_sql("ALTER TABLE audit_entry ADD CONSTRAINT reject_test CHECK (false)")
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(
        run::<Deactivate>(&ctx, TARGET).await,
        Err(ActionError::Storage)
    );
    assert_eq!(counts(&pool).await, (2, 3, 0, 0));
}

#[sqlx::test(migrations = "../../migrations/core")]
async fn concurrent_deactivation_has_one_winner(pool: PgPool) {
    let ctx = fixture(&pool).await;
    grant(&pool).await;
    let (a, b) = tokio::join!(
        run::<Deactivate>(&ctx, TARGET),
        run::<Deactivate>(&ctx, TARGET)
    );
    assert!(matches!(
        (a, b),
        (Ok(()), Err(ActionError::Denied)) | (Err(ActionError::Denied), Ok(()))
    ));
    assert_eq!(counts(&pool).await, (1, 1, 1, 1));
}

#[sqlx::test(migrations = "../../migrations/core")]
async fn deactivation_protects_last_owner_and_allows_extra_owner(pool: PgPool) {
    let ctx = fixture(&pool).await;
    grant(&pool).await;
    let owner_role = add_owner_role(&pool).await;
    let invited_owner = Uuid::from_u128(3);
    let second_owner = Uuid::from_u128(4);

    sqlx::query(
        "INSERT INTO person_role (id,created_by,person_id,role_id)
         VALUES (gen_random_uuid(),$1,$2,$3)",
    )
    .bind(ACTOR)
    .bind(TARGET)
    .bind(owner_role)
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO person (id,company_id,created_by,name,email,status)
         SELECT $2,company_id,$1,'Invited Owner','invited-owner@example.invalid','invited'
         FROM person WHERE id=$1",
    )
    .bind(ACTOR)
    .bind(invited_owner)
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO person_role (id,created_by,person_id,role_id)
         VALUES (gen_random_uuid(),$1,$2,$3)",
    )
    .bind(ACTOR)
    .bind(invited_owner)
    .bind(owner_role)
    .execute(&pool)
    .await
    .unwrap();

    // An invited person with the owner role does not count as an active owner,
    // so TARGET is still the last active owner and cannot be deactivated.
    let before = counts(&pool).await;
    assert_eq!(
        run::<Deactivate>(&ctx, TARGET).await,
        Err(ActionError::Denied)
    );
    assert_eq!(counts(&pool).await, before);

    // Adding a second active owner allows deactivating TARGET, then protects the remaining one.
    sqlx::query(
        "INSERT INTO person (id,company_id,created_by,name,email,status)
         SELECT $2,company_id,$1,'Second Owner','second-owner@example.invalid','active'
         FROM person WHERE id=$1",
    )
    .bind(ACTOR)
    .bind(second_owner)
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO person_role (id,created_by,person_id,role_id)
         VALUES (gen_random_uuid(),$1,$2,$3)",
    )
    .bind(ACTOR)
    .bind(second_owner)
    .bind(owner_role)
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO session (id,created_by,person_id,token_hash,expires_at)
         VALUES (gen_random_uuid(),$1,$1,decode(repeat('04',32),'hex'),now()+interval '1 hour')",
    )
    .bind(second_owner)
    .execute(&pool)
    .await
    .unwrap();

    run::<Deactivate>(&ctx, TARGET).await.unwrap();
    let (target_status, target_sessions): (String, i64) = sqlx::query_as(
        "SELECT status, (SELECT count(*) FROM session WHERE person_id=$1) FROM person WHERE id=$1",
    )
    .bind(TARGET)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!((target_status.as_str(), target_sessions), ("inactive", 0));

    let after_first = counts(&pool).await;
    assert_eq!(
        run::<Deactivate>(&ctx, second_owner).await,
        Err(ActionError::Denied)
    );
    assert_eq!(counts(&pool).await, after_first);
}

#[sqlx::test(migrations = "../../migrations/core")]
async fn deactivation_isolates_companies_and_revokes_sessions_and_resets(pool: PgPool) {
    let ctx = fixture(&pool).await;
    grant(&pool).await;
    let owner_role = add_owner_role(&pool).await;
    let target_ctx = Ctx {
        pool: &pool,
        session_hash: &[2; 32],
    };
    assert!(consent::list(&target_ctx).await.is_ok());

    sqlx::query("DROP INDEX company_single_install")
        .execute(&pool)
        .await
        .unwrap();
    let other_company: Uuid = sqlx::query_scalar(
        "INSERT INTO company (id,created_by,name,timezone,currency,week_start,country)
         VALUES (gen_random_uuid(),$1,'Other','UTC','GBP',1,'GB') RETURNING id",
    )
    .bind(ACTOR)
    .fetch_one(&pool)
    .await
    .unwrap();
    let stranger = Uuid::from_u128(10);
    let stranger_owner = Uuid::from_u128(11);
    sqlx::query(
        "INSERT INTO person (id,company_id,created_by,name,email,status) VALUES
         ($1,$2,$3,'Stranger','stranger@example.invalid','active'),
         ($4,$2,$3,'Stranger Owner','stranger-owner@example.invalid','active')",
    )
    .bind(stranger)
    .bind(other_company)
    .bind(ACTOR)
    .bind(stranger_owner)
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO person_role (id,created_by,person_id,role_id)
         VALUES (gen_random_uuid(),$1,$2,$3)",
    )
    .bind(ACTOR)
    .bind(stranger_owner)
    .bind(owner_role)
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO session (id,created_by,person_id,token_hash,expires_at)
         VALUES (gen_random_uuid(),$1,$1,decode(repeat('0a',32),'hex'),now()+interval '1 hour')",
    )
    .bind(stranger)
    .execute(&pool)
    .await
    .unwrap();

    // Another company's staff cannot be deactivated, and another company's active owner
    // does not weaken this company's last-owner protection.
    sqlx::query(
        "INSERT INTO person_role (id,created_by,person_id,role_id)
         VALUES (gen_random_uuid(),$1,$2,$3)",
    )
    .bind(ACTOR)
    .bind(TARGET)
    .bind(owner_role)
    .execute(&pool)
    .await
    .unwrap();

    let before = counts(&pool).await;
    assert_eq!(
        run::<Deactivate>(&ctx, stranger).await,
        Err(ActionError::Denied)
    );
    assert_eq!(
        run::<Deactivate>(&ctx, TARGET).await,
        Err(ActionError::Denied)
    );
    assert_eq!(
        run::<Deactivate>(&ctx, Uuid::now_v7()).await,
        Err(ActionError::Denied)
    );
    assert_eq!(counts(&pool).await, before);

    // An erased person is refused too.
    let erased = Uuid::from_u128(12);
    sqlx::query(
        "INSERT INTO person (id,company_id,created_by,name,email,status,anonymized_at)
         SELECT $1,company_id,$2,'Erased person','erased@example.invalid','inactive',now()
         FROM person WHERE id=$2",
    )
    .bind(erased)
    .bind(ACTOR)
    .execute(&pool)
    .await
    .unwrap();
    assert_eq!(
        run::<Deactivate>(&ctx, erased).await,
        Err(ActionError::Denied)
    );

    // Deactivate a non-owner with pending reset and active sessions; verify both are gone.
    let staff = Uuid::from_u128(13);
    let invited = Uuid::from_u128(14);
    sqlx::query(
        "INSERT INTO person (id,company_id,created_by,name,email,status)
         SELECT $1,company_id,$2,'Staff','staff@example.invalid','active' FROM person WHERE id=$2",
    )
    .bind(staff)
    .bind(ACTOR)
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO person (id,company_id,created_by,name,email,status)
         SELECT $1,company_id,$2,'Invited','invited@example.invalid','invited' FROM person WHERE id=$2",
    )
    .bind(invited)
    .bind(ACTOR)
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO session (id,created_by,person_id,token_hash,expires_at)
         VALUES (gen_random_uuid(),$1,$1,decode(repeat('0d',32),'hex'),now()+interval '1 hour')",
    )
    .bind(staff)
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO password_reset (id,created_by,person_id,code_digest,expires_at,outbox_enc)
         VALUES (gen_random_uuid(),$1,$2,decode(repeat('11',32),'hex'),now()+interval '15 minutes',
                 convert_to('cipher','UTF8'))",
    )
    .bind(ACTOR)
    .bind(staff)
    .execute(&pool)
    .await
    .unwrap();

    let staff_ctx = Ctx {
        pool: &pool,
        session_hash: &[0x0d; 32],
    };
    assert!(consent::list(&staff_ctx).await.is_ok());
    run::<Deactivate>(&ctx, staff).await.unwrap();
    assert_eq!(consent::list(&staff_ctx).await, Err(ActionError::Denied));
    let resets_left: i64 =
        sqlx::query_scalar("SELECT count(*) FROM password_reset WHERE person_id=$1")
            .bind(staff)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(resets_left, 0);

    run::<Deactivate>(&ctx, invited).await.unwrap();
    let invited_status: String = sqlx::query_scalar("SELECT status FROM person WHERE id=$1")
        .bind(invited)
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(invited_status, "inactive");
}

#[sqlx::test(migrations = "../../migrations/core")]
async fn deactivation_works_as_the_deployed_app_role(pool: PgPool) {
    fixture(&pool).await;
    grant(&pool).await;
    let owner_role = add_owner_role(&pool).await;
    sqlx::query(
        "INSERT INTO password_reset (id,created_by,person_id,code_digest,expires_at,outbox_enc)
         VALUES (gen_random_uuid(),$1,$2,decode(repeat('22',32),'hex'),now()+interval '15 minutes',
                 convert_to('cipher','UTF8'))",
    )
    .bind(ACTOR)
    .bind(TARGET)
    .execute(&pool)
    .await
    .unwrap();

    let app = as_app(&pool).await;
    let ctx = Ctx {
        pool: &app,
        session_hash: &[1; 32],
    };
    let target_ctx = Ctx {
        pool: &app,
        session_hash: &[2; 32],
    };
    assert_eq!(
        run::<Deactivate>(&ctx, ACTOR).await,
        Err(ActionError::Denied)
    );
    assert_eq!(
        run::<Deactivate>(&target_ctx, ACTOR).await,
        Err(ActionError::Denied)
    );

    run::<Deactivate>(&ctx, TARGET).await.unwrap();
    assert_eq!(consent::list(&target_ctx).await, Err(ActionError::Denied));
    let (status, sessions, resets, events, audits): (String, i64, i64, i64, i64) = sqlx::query_as(
        "SELECT status,
                (SELECT count(*) FROM session WHERE person_id=$1),
                (SELECT count(*) FROM password_reset WHERE person_id=$1),
                (SELECT count(*) FROM event WHERE kind='person.deactivated' AND subject=$1),
                (SELECT count(*) FROM audit_entry WHERE action='core.person_deactivate' AND subject=$1)
         FROM person WHERE id=$1",
    )
    .bind(TARGET)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(
        (status.as_str(), sessions, resets, events, audits),
        ("inactive", 0, 0, 1, 1)
    );

    // Sole active owner remains protected under the deployed app role too.
    sqlx::query(
        "INSERT INTO person_role (id,created_by,person_id,role_id)
         VALUES (gen_random_uuid(),$1,$1,$2)",
    )
    .bind(ACTOR)
    .bind(owner_role)
    .execute(&pool)
    .await
    .unwrap();
    let other_admin = Uuid::from_u128(20);
    sqlx::query(
        "INSERT INTO person (id,company_id,created_by,name,email,status)
         SELECT $1,company_id,$2,'Admin','admin20@example.invalid','active' FROM person WHERE id=$2",
    )
    .bind(other_admin)
    .bind(ACTOR)
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO person_role (id,created_by,person_id,role_id)
         SELECT gen_random_uuid(),$2,$1,id FROM role WHERE name='Manager'",
    )
    .bind(other_admin)
    .bind(ACTOR)
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO session (id,created_by,person_id,token_hash,expires_at)
         VALUES (gen_random_uuid(),$1,$1,decode(repeat('14',32),'hex'),now()+interval '1 hour')",
    )
    .bind(other_admin)
    .execute(&pool)
    .await
    .unwrap();
    let admin_ctx = Ctx {
        pool: &app,
        session_hash: &[0x14; 32],
    };
    assert_eq!(
        run::<Deactivate>(&admin_ctx, ACTOR).await,
        Err(ActionError::Denied)
    );
    assert!(
        sqlx::query("UPDATE audit_entry SET action='x'")
            .execute(&app)
            .await
            .is_err()
    );
}

#[sqlx::test(migrations = "../../migrations/core")]
async fn reset_cleanup_removes_expired_and_inactive_but_preserves_active_queue(pool: PgPool) {
    let _ctx = fixture(&pool).await;
    let third = Uuid::from_u128(3);
    sqlx::query(
        "INSERT INTO person (id,company_id,created_by,name,email,status)
         SELECT $1,company_id,created_by,'Third','third@example.invalid','active'
         FROM person WHERE id=$2",
    )
    .bind(third)
    .bind(ACTOR)
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query("UPDATE person SET status='inactive' WHERE id=$1")
        .bind(TARGET)
        .execute(&pool)
        .await
        .unwrap();

    for (person_id, interval, payload) in [
        (ACTOR, "1 hour", vec![0xA1_u8; 64]),
        (TARGET, "1 hour", vec![0xB2_u8; 64]),
        (third, "-1 minute", vec![0xC3_u8; 64]),
    ] {
        sqlx::query(
            "INSERT INTO password_reset
                (id,created_by,person_id,code_digest,expires_at,outbox_enc)
             VALUES ($1,$2,$3,decode(repeat('11',32),'hex'),
                     clock_timestamp()+$5::interval,$4)",
        )
        .bind(Uuid::now_v7())
        .bind(reset::SYSTEM)
        .bind(person_id)
        .bind(payload)
        .bind(interval)
        .execute(&pool)
        .await
        .unwrap();
    }

    assert_eq!(reset::cleanup(&pool).await.unwrap(), 2);
    let remaining: (Uuid, Vec<u8>) =
        sqlx::query_as("SELECT person_id,outbox_enc FROM password_reset")
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(remaining.0, ACTOR);
    assert_eq!(remaining.1, vec![0xA1; 64]);

    let (events, audits): (i64, i64) = sqlx::query_as(
        "SELECT (SELECT count(*) FROM event WHERE kind='reset.cleaned'),
                (SELECT count(*) FROM audit_entry
                 WHERE action='core.reset_cleanup' AND actor_kind='system' AND actor IS NULL)",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!((events, audits), (2, 2));

    assert_eq!(reset::cleanup(&pool).await.unwrap(), 0);
    let (events_after, audits_after): (i64, i64) = sqlx::query_as(
        "SELECT (SELECT count(*) FROM event WHERE kind='reset.cleaned'),
                (SELECT count(*) FROM audit_entry WHERE action='core.reset_cleanup')",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!((events_after, audits_after), (2, 2));
}

struct PluginAction;

impl Action for PluginAction {
    const NAME: &'static str = "leads.test";
    const CAPABILITY: &'static str = "admin.people";
    const AUTHORITY: AuthorityKind = AuthorityKind::Session;
    const CHANGES_ACCESS: bool = false;
    type Input = Uuid;
    type Output = ();

    async fn authorize(_: &Access, _: &Uuid, _: &mut Tx<'_>) -> Result<Scope, ActionError> {
        panic!("disabled plugins must be rejected before dispatch")
    }
    async fn execute(_: &Access, _: Uuid, _: &mut Tx<'_>) -> Result<((), Vec<Event>), ActionError> {
        unreachable!()
    }
}

#[sqlx::test(migrations = "../../migrations/core")]
async fn missing_and_disabled_plugins_are_denied(pool: PgPool) {
    let ctx = fixture(&pool).await;
    grant(&pool).await;
    assert_eq!(
        run::<PluginAction>(&ctx, TARGET).await,
        Err(ActionError::PluginDisabled)
    );
    sqlx::raw_sql(
        "INSERT INTO plugin_state (id,created_by,plugin,enabled)
        SELECT gen_random_uuid(),created_by,'leads',false FROM company",
    )
    .execute(&pool)
    .await
    .unwrap();
    assert_eq!(
        run::<PluginAction>(&ctx, TARGET).await,
        Err(ActionError::PluginDisabled)
    );
    assert_eq!(counts(&pool).await, (2, 3, 0, 0));
}

async fn visible(ctx: &Ctx<'_>, plugin: &str, cap: &str, owner: Uuid) -> Result<bool, ActionError> {
    let mut tx = ctx.pool.begin().await?;
    let access = authorize_read(ctx, plugin, cap, &mut tx).await?;
    let result = access.covers(owner, &mut tx).await?;
    tx.commit().await?;
    Ok(result)
}

#[sqlx::test(migrations = "../../migrations/core")]
async fn group_scope_includes_manager_but_excludes_archived_teams(pool: PgPool) {
    let ctx = fixture(&pool).await;
    let read = |owner| visible(&ctx, "core", "admin.people", owner);
    assert_eq!(read(TARGET).await, Err(ActionError::Denied));
    sqlx::raw_sql(r#"
        INSERT INTO "group" (id,created_by,name) SELECT gen_random_uuid(),created_by,'Reviewers' FROM company;
        INSERT INTO group_member (id,created_by,group_id,person_id) SELECT gen_random_uuid(),created_by,id,created_by FROM "group";
        INSERT INTO group_grant (id,created_by,group_id,capability,scope) SELECT gen_random_uuid(),created_by,id,'admin.people','team' FROM "group";
        INSERT INTO person_grant (id,created_by,person_id,capability,scope) SELECT gen_random_uuid(),created_by,created_by,'admin.people','own' FROM company;
        INSERT INTO team (id,created_by,name,manager_id) SELECT gen_random_uuid(),created_by,'Support',created_by FROM company;
        INSERT INTO team_member (id,created_by,team_id,person_id) SELECT gen_random_uuid(),t.created_by,t.id,p.id FROM team t CROSS JOIN person p WHERE p.id<>p.created_by;
    "#).execute(&pool).await.unwrap();
    assert_eq!(read(ACTOR).await, Ok(true));
    assert_eq!(read(TARGET).await, Ok(true));
    assert_eq!(read(Uuid::now_v7()).await, Ok(false));
    sqlx::raw_sql("UPDATE team SET archived=true")
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(read(TARGET).await, Ok(false));
    grant(&pool).await;
    assert_eq!(read(TARGET).await, Ok(true));
    sqlx::raw_sql("UPDATE group_grant SET scope='off'")
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(read(TARGET).await, Err(ActionError::Denied));
    assert_eq!(
        run::<Deactivate>(&ctx, TARGET).await,
        Err(ActionError::Denied)
    );
    assert_eq!(counts(&pool).await, (2, 3, 0, 0));
}

#[sqlx::test(migrations = "../../migrations/core")]
async fn explicit_denials_and_company_switch_have_priority(pool: PgPool) {
    let ctx = fixture(&pool).await;
    let read = || visible(&ctx, "leads", "leads.edit", TARGET);
    sqlx::raw_sql("INSERT INTO plugin_state (id,created_by,plugin,enabled) SELECT gen_random_uuid(),created_by,'leads',true FROM company;
        INSERT INTO person_grant (id,created_by,person_id,capability,scope) SELECT gen_random_uuid(),created_by,created_by,'leads.edit','all' FROM company;
        INSERT INTO role_deny (id,created_by,role_id,capability) SELECT gen_random_uuid(),created_by,id,'leads.view' FROM role;")
        .execute(&pool).await.unwrap();
    assert_eq!(read().await, Err(ActionError::Denied));
    sqlx::raw_sql("DELETE FROM role_deny")
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(read().await, Ok(true));
    sqlx::raw_sql("UPDATE person_grant SET scope='off'")
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(read().await, Err(ActionError::Denied));
    sqlx::raw_sql("UPDATE role SET superadmin=true")
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(read().await, Ok(true));
    sqlx::raw_sql("UPDATE plugin_state SET enabled=false")
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(read().await, Err(ActionError::PluginDisabled));
}

struct Widen;
impl Action for Widen {
    const NAME: &'static str = "core.test";
    const CAPABILITY: &'static str = "admin.people";
    const AUTHORITY: AuthorityKind = AuthorityKind::Session;
    const CHANGES_ACCESS: bool = false;
    type Input = Uuid;
    type Output = ();
    async fn authorize(_: &Access, _: &Uuid, _: &mut Tx<'_>) -> Result<Scope, ActionError> {
        Ok(Scope::All)
    }
    async fn execute(_: &Access, _: Uuid, _: &mut Tx<'_>) -> Result<((), Vec<Event>), ActionError> {
        panic!("scope escalation reached the write")
    }
}

#[sqlx::test(migrations = "../../migrations/core")]
async fn actions_cannot_widen_own_scope(pool: PgPool) {
    let ctx = fixture(&pool).await;
    grant(&pool).await;
    sqlx::raw_sql("UPDATE role_grant SET scope='own'")
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(visible(&ctx, "core", "admin.people", ACTOR).await, Ok(true));
    assert_eq!(
        visible(&ctx, "core", "admin.people", TARGET).await,
        Ok(false)
    );
    assert_eq!(run::<Widen>(&ctx, TARGET).await, Err(ActionError::Denied));
    assert_eq!(counts(&pool).await, (2, 3, 0, 0));
}

#[sqlx::test(migrations = "../../migrations/core")]
async fn owner_switches_are_atomic_and_keep_plugin_state(pool: PgPool) {
    use plugins::{Switch, Toggle, menu, route};
    let ctx = fixture(&pool).await;
    let change = |id: &str, enabled| {
        run::<Toggle>(
            &ctx,
            Switch {
                plugin: id.to_owned(),
                enabled,
            },
        )
    };
    assert_eq!(change("core", false).await, Err(ActionError::Invalid));
    assert_eq!(change("my_work", true).await, Err(ActionError::Denied));
    sqlx::raw_sql("UPDATE role SET superadmin=true")
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(
        change("leads", true).await,
        Err(ActionError::Dependencies(vec!["my_work".into()]))
    );
    change("my_work", true).await.unwrap();
    change("leads", true).await.unwrap();
    assert_eq!(
        change("my_work", false).await,
        Err(ActionError::Dependencies(vec!["leads".into()]))
    );
    assert_eq!(menu(&ctx).await.unwrap(), ["leads", "my_work"]);
    route(&ctx, "leads").await.unwrap();
    let id: Uuid = sqlx::query_scalar("SELECT id FROM plugin_state WHERE plugin='leads'")
        .fetch_one(&pool)
        .await
        .unwrap();
    change("leads", false).await.unwrap();
    assert_eq!(menu(&ctx).await.unwrap(), ["my_work"]);
    assert_eq!(route(&ctx, "leads").await, Err(ActionError::PluginDisabled));
    assert_eq!(
        run::<PluginAction>(&ctx, TARGET).await,
        Err(ActionError::PluginDisabled)
    );
    change("leads", true).await.unwrap();
    let restored: Uuid = sqlx::query_scalar("SELECT id FROM plugin_state WHERE plugin='leads'")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(id, restored);
    assert_eq!(counts(&pool).await, (2, 3, 4, 4));
}

#[sqlx::test(migrations = "../../migrations/core")]
async fn regional_settings_require_full_access_and_audit_once(pool: PgPool) {
    let ctx = fixture(&pool).await;
    let input = settings::Regional {
        locale: "en-GB".into(),
        timezone: "Europe/Paris".into(),
        currency: "EUR".into(),
        week_start: 7,
    };
    assert_eq!(settings::read(&ctx).await, Err(ActionError::Denied));
    assert_eq!(
        run::<settings::Save>(&ctx, input.clone()).await,
        Err(ActionError::Denied)
    );
    sqlx::raw_sql(
        "INSERT INTO role_grant (id,created_by,role_id,capability,scope)
        SELECT gen_random_uuid(),created_by,id,'admin.settings','own' FROM role",
    )
    .execute(&pool)
    .await
    .unwrap();
    assert_eq!(settings::read(&ctx).await, Err(ActionError::Denied));
    assert_eq!(
        run::<settings::Save>(&ctx, input.clone()).await,
        Err(ActionError::Denied)
    );
    sqlx::raw_sql("UPDATE role_grant SET scope='all'")
        .execute(&pool)
        .await
        .unwrap();
    let initial = settings::read(&ctx).await.unwrap();
    assert_eq!(initial.currency, "GBP");
    let mut invalid = input.clone();
    invalid.timezone = "invalid".into();
    assert_eq!(
        run::<settings::Save>(&ctx, invalid).await,
        Err(ActionError::Invalid)
    );
    assert_eq!(settings::read(&ctx).await.unwrap(), initial);
    assert_eq!(counts(&pool).await, (2, 3, 0, 0));
    run::<settings::Save>(&ctx, input.clone()).await.unwrap();
    assert_eq!(settings::read(&ctx).await.unwrap(), input);
    assert_eq!(counts(&pool).await, (2, 3, 1, 1));
    for zone in settings::ZONES {
        sqlx::query("UPDATE company SET timezone=$1")
            .bind(zone)
            .execute(&pool)
            .await
            .unwrap();
    }
    assert!(
        sqlx::raw_sql("UPDATE company SET currency='XXX'")
            .execute(&pool)
            .await
            .is_err()
    );
}

#[sqlx::test(migrations = "../../migrations/core")]
async fn person_erasure_needs_the_current_email_and_a_reason(pool: PgPool) {
    let ctx = fixture(&pool).await;
    grant(&pool).await;
    assert_eq!(
        erase_stepped_up(
            &ctx,
            erase_input(TARGET, "1@example.invalid", "Employee left")
        )
        .await,
        Err(ActionError::Confirmation)
    );
    assert_eq!(
        erase_stepped_up(&ctx, erase_input(TARGET, "", "Employee left")).await,
        Err(ActionError::Confirmation)
    );
    for reason in ["", "  ", "no"] {
        assert_eq!(
            erase_stepped_up(&ctx, erase_input(TARGET, "2@example.invalid", reason)).await,
            Err(ActionError::Reason)
        );
    }
    assert_eq!(
        erase_stepped_up(
            &ctx,
            erase_input(Uuid::nil(), "2@example.invalid", "Employee left")
        )
        .await,
        Err(ActionError::Invalid)
    );
    let (email, erased, erasures, audits): (String, Option<String>, i64, i64) = sqlx::query_as(
        "SELECT (SELECT email FROM person WHERE id=$1),
                (SELECT anonymized_at::text FROM person WHERE id=$1),
                (SELECT count(*) FROM person_erasure),
                (SELECT count(*) FROM audit_entry WHERE action='core.person_erase')",
    )
    .bind(TARGET)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(email, "2@example.invalid");
    assert!(erased.is_none());
    assert_eq!((erasures, audits), (0, 0));
}

#[sqlx::test(migrations = "../../migrations/core")]
async fn legal_hold_and_legal_retention_block_erasure(pool: PgPool) {
    let ctx = fixture(&pool).await;
    grant(&pool).await;
    erase::set_hold(
        &ctx,
        erase::HoldInput {
            target: TARGET,
            hold: true,
            reason: "Litigation hold".to_owned(),
        },
    )
    .await
    .unwrap();
    assert_eq!(
        erase_stepped_up(
            &ctx,
            erase_input(TARGET, "2@example.invalid", "Employee left")
        )
        .await,
        Err(ActionError::Held)
    );

    erase::set_hold(
        &ctx,
        erase::HoldInput {
            target: TARGET,
            hold: false,
            reason: "Hold released by legal".to_owned(),
        },
    )
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO retention_rule (id,created_by,data_type,retention_days,enabled,legal_obligation)
         VALUES (gen_random_uuid(),$1,'payroll',2190,true,true)",
    )
    .bind(ACTOR)
    .execute(&pool)
    .await
    .unwrap();
    assert_eq!(
        erase_stepped_up(
            &ctx,
            erase_input(TARGET, "2@example.invalid", "Employee left")
        )
        .await,
        Err(ActionError::Retention("payroll".to_owned()))
    );

    // An administrator resolves the rule, then the erasure may run.
    sqlx::query("UPDATE retention_rule SET enabled=false WHERE data_type='payroll'")
        .execute(&pool)
        .await
        .unwrap();
    erase_stepped_up(
        &ctx,
        erase_input(TARGET, "2@example.invalid", "Employee left"),
    )
    .await
    .unwrap();

    let holds: Vec<(bool, String)> =
        sqlx::query_as("SELECT held,reason FROM person_hold WHERE person_id=$1 ORDER BY id")
            .bind(TARGET)
            .fetch_all(&pool)
            .await
            .unwrap();
    assert_eq!(holds.len(), 2);
    assert!(holds[0].0);
    assert!(!holds[1].0);
    assert_eq!(holds[1].1, "Hold released by legal");
    let (hold_audits, erase_audits): (i64, i64) = sqlx::query_as(
        "SELECT
            (SELECT count(*) FROM audit_entry WHERE action='core.person_hold_set'),
            (SELECT count(*) FROM audit_entry WHERE action='core.person_erase')",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!((hold_audits, erase_audits), (2, 1));
}

#[sqlx::test(migrations = "../../migrations/core")]
async fn hold_action_requires_all_scope_records_a_reason_and_audits(pool: PgPool) {
    let ctx = fixture(&pool).await;
    let input = |hold| erase::HoldInput {
        target: TARGET,
        hold,
        reason: "Complaint under investigation".to_owned(),
    };
    assert_eq!(
        erase::set_hold(&ctx, input(true)).await,
        Err(ActionError::Denied)
    );
    grant(&pool).await;
    assert_eq!(
        erase::set_hold(
            &ctx,
            erase::HoldInput {
                target: ACTOR,
                hold: true,
                reason: "Own record".to_owned(),
            },
        )
        .await,
        Err(ActionError::Denied)
    );
    assert_eq!(
        erase::set_hold(
            &ctx,
            erase::HoldInput {
                target: TARGET,
                hold: true,
                reason: " x ".to_owned(),
            },
        )
        .await,
        Err(ActionError::Reason)
    );
    erase::set_hold(&ctx, input(true)).await.unwrap();
    erase::set_hold(&ctx, input(false)).await.unwrap();

    let rows: i64 =
        sqlx::query_scalar("SELECT count(*) FROM person_hold WHERE person_id=$1 AND created_by=$2")
            .bind(TARGET)
            .bind(ACTOR)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(rows, 2);
    let audits: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM audit_entry WHERE action='core.person_hold_set' AND actor=$1",
    )
    .bind(ACTOR)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(audits, 2);
}

#[test]
fn app_role_cannot_rewrite_event_history() {
    let script = include_str!("../../../../deploy/init-app.sh");
    assert!(!script.contains("GRANT UPDATE (created_by, subject, payload"));
    assert!(script.contains("REVOKE UPDATE, DELETE, TRUNCATE ON event FROM app;"));
    assert!(script.contains("GRANT INSERT (id, created_by, kind, subject) ON event TO app;"));
}

#[sqlx::test(migrations = "../../migrations/core")]
async fn erasure_needs_a_fresh_authenticator_code_from_the_caller(pool: PgPool) {
    let ctx = fixture(&pool).await;
    grant(&pool).await;
    seal_seed(&pool, ACTOR, STEP_UP_SECRET).await;
    settle_step().await;
    let input = || erase_input(TARGET, "2@example.invalid", "Employee left");
    let code = current_code(STEP_UP_SECRET);
    let wrong = if code == "000000" { "000001" } else { "000000" };
    for bad in [wrong, "12345", "abcdef", ""] {
        assert_eq!(
            erase::erase(&ctx, &STEP_UP_KEY, input(), bad).await,
            Err(ActionError::StepUp),
            "{bad:?}"
        );
    }
    // A code for someone else's seed is not the caller's proof.
    assert_eq!(
        erase::erase(
            &ctx,
            &STEP_UP_KEY,
            input(),
            &current_code(b"another-secret-0000000")
        )
        .await,
        Err(ActionError::StepUp)
    );
    let erased: i64 =
        sqlx::query_scalar("SELECT count(*) FROM person WHERE anonymized_at IS NOT NULL")
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(erased, 0);

    // A failed confirmation gives the code back; the next attempt can use it.
    assert_eq!(
        erase::erase(
            &ctx,
            &STEP_UP_KEY,
            erase_input(TARGET, "nobody@example.invalid", "Employee left"),
            &code
        )
        .await,
        Err(ActionError::Confirmation)
    );
    // A code already used in this 30 second window cannot be replayed.
    sqlx::query("UPDATE totp SET last_totp_step=floor(extract(epoch FROM clock_timestamp())/30)::bigint WHERE person_id=$1")
        .bind(ACTOR)
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(
        erase::erase(&ctx, &STEP_UP_KEY, input(), &code).await,
        Err(ActionError::StepUp)
    );

    sqlx::query("UPDATE totp SET last_totp_step=0 WHERE person_id=$1")
        .bind(ACTOR)
        .execute(&pool)
        .await
        .unwrap();
    erase::erase(&ctx, &STEP_UP_KEY, input(), &code)
        .await
        .unwrap();
    let step: i64 = sqlx::query_scalar("SELECT last_totp_step FROM totp WHERE person_id=$1")
        .bind(ACTOR)
        .fetch_one(&pool)
        .await
        .unwrap();
    assert!(step > 0);
}

#[sqlx::test(migrations = "../../migrations/core")]
async fn action_audit_rows_store_references_only(pool: PgPool) {
    let ctx = fixture(&pool).await;
    grant(&pool).await;
    run::<Deactivate>(&ctx, TARGET).await.unwrap();

    let (rows, leaked): (i64, i64) = sqlx::query_as(
        "SELECT count(*),
                count(*) FILTER (WHERE before IS NOT NULL OR after IS NOT NULL)
         FROM audit_entry WHERE action='core.person_deactivate'",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!((rows, leaked), (1, 0));
}

#[sqlx::test(migrations = "../../migrations/core")]
async fn dispatch_rejects_an_authority_the_action_does_not_declare(pool: PgPool) {
    fixture(&pool).await;
    grant(&pool).await;
    let before = counts(&pool).await;

    // Erase declares a session; these entry points must not reach it even though
    // the caller holds admin.people.
    assert_eq!(
        dispatch::<Erase>(
            &pool,
            Authority::Install(ACTOR),
            erase_input(TARGET, "2@example.invalid", "Employee left"),
        )
        .await,
        Err(ActionError::Denied)
    );
    assert_eq!(
        dispatch::<Erase>(
            &pool,
            Authority::ResetSystem,
            erase_input(TARGET, "2@example.invalid", "Employee left"),
        )
        .await,
        Err(ActionError::Denied)
    );
    assert_eq!(
        dispatch::<Erase>(
            &pool,
            Authority::Credentials(ACTOR),
            erase_input(TARGET, "2@example.invalid", "Employee left"),
        )
        .await,
        Err(ActionError::Denied)
    );
    assert_eq!(
        dispatch::<Erase>(
            &pool,
            Authority::Revoke(&[7; 32]),
            erase_input(TARGET, "2@example.invalid", "Employee left"),
        )
        .await,
        Err(ActionError::Denied)
    );
    assert_eq!(counts(&pool).await, before);
}

#[sqlx::test(migrations = "../../migrations/core")]
async fn export_section_at_the_cap_succeeds_and_one_more_is_refused(pool: PgPool) {
    let ctx = fixture(&pool).await;
    let extra = |count: i64| {
        sqlx::query(
            "INSERT INTO session (id,created_by,person_id,token_hash,expires_at)
             SELECT gen_random_uuid(),$1,$1,decode(md5(n::text||'a')||md5(n::text||'b'),'hex'),
                    now()+interval '1 hour'
             FROM generate_series(1,$2) AS n",
        )
        .bind(ACTOR)
        .bind(count)
    };
    // The fixture already holds one session, so this brings the section to the cap.
    extra(gdpr::EXPORT_ROW_CAP as i64 - 1)
        .execute(&pool)
        .await
        .unwrap();
    let data = gdpr::export(&ctx).await.unwrap();
    assert_eq!(data.sessions.len(), gdpr::EXPORT_ROW_CAP);

    sqlx::query(
        "INSERT INTO session (id,created_by,person_id,token_hash,expires_at)
         VALUES (gen_random_uuid(),$1,$1,decode(repeat('ee',32),'hex'),now()+interval '1 hour')",
    )
    .bind(ACTOR)
    .execute(&pool)
    .await
    .unwrap();
    assert!(matches!(
        gdpr::export(&ctx).await,
        Err(ActionError::TooLarge)
    ));
}

#[sqlx::test(migrations = "../../migrations/core")]
async fn register_export_over_the_cap_is_refused_not_cut(pool: PgPool) {
    let ctx = fixture(&pool).await;
    sqlx::query(
        "INSERT INTO role_grant (id,created_by,role_id,capability,scope)
         SELECT gen_random_uuid(),created_by,id,'admin.settings','all'
         FROM role WHERE name='Manager'",
    )
    .execute(&pool)
    .await
    .unwrap();
    let fill = |count: i64| {
        sqlx::query(
            "INSERT INTO processing_activity (
                id,created_by,company_id,data_type,name,purpose,lawful_basis,
                data_subject_categories,personal_data_categories,recipient_categories,
                retention_criteria,security_measures
             ) SELECT gen_random_uuid(),$1,(SELECT id FROM company),'activity_'||n,'Activity','Purpose',
                    'contract',ARRAY['staff'],ARRAY['contact'],ARRAY['admins'],'As required','Restricted'
               FROM generate_series(1,$2) AS n",
        )
        .bind(ACTOR)
        .bind(count)
    };
    fill(processing::REGISTER_ROW_CAP as i64)
        .execute(&pool)
        .await
        .unwrap();
    let csv = processing::export_csv(&ctx).await.unwrap();
    assert_eq!(
        csv.matches("\r\n").count(),
        processing::REGISTER_ROW_CAP + 1
    );
    sqlx::query(
        "INSERT INTO processing_activity (
            id,created_by,company_id,data_type,name,purpose,lawful_basis,
            data_subject_categories,personal_data_categories,recipient_categories,
            retention_criteria,security_measures
         ) SELECT gen_random_uuid(),$1,(SELECT id FROM company),'one_more','Activity','Purpose',
                'contract',ARRAY['staff'],ARRAY['contact'],ARRAY['admins'],'As required','Restricted'",
    )
    .bind(ACTOR)
    .execute(&pool)
    .await
    .unwrap();
    assert!(matches!(
        processing::export_csv(&ctx).await,
        Err(ActionError::TooLarge)
    ));
}

/// What the personal-data export does with a table that points at `person`.
enum Disposition {
    /// Carried by this top-level field of the export.
    Exported(&'static str),
    /// Deliberately left out, with the reason.
    Excluded(&'static str),
}

/// Every table with a foreign key to `person`, and what the export does with it.
///
/// Adding such a table fails `export_ledger_covers_every_table_that_references_a_person`
/// until it is listed here. That is the point: whoever adds the table must decide
/// whether a person can ask for its rows. Exclusions need a real reason, and never
/// "personal data we would rather not show".
const EXPORT_LEDGER: &[(&str, Disposition)] = &[
    ("audit_entry", Disposition::Exported("activity")),
    ("consent", Disposition::Exported("consents")),
    ("credential", Disposition::Exported("credential")),
    ("group_grant", Disposition::Exported("permissions")),
    ("group_member", Disposition::Exported("groups")),
    ("person_grant", Disposition::Exported("permissions")),
    ("person_role", Disposition::Exported("roles")),
    ("role_deny", Disposition::Exported("permissions")),
    ("session", Disposition::Exported("sessions")),
    ("team", Disposition::Exported("teams")),
    ("team_member", Disposition::Exported("teams")),
    ("totp", Disposition::Exported("authenticator")),
    (
        "group",
        Disposition::Excluded(
            "company configuration; created_by is provenance, membership is exported as groups",
        ),
    ),
    (
        "password_reset",
        Disposition::Excluded(
            "reset code digest and encrypted outbox are security material; safe status metadata is exported once issue 42 lands",
        ),
    ),
    (
        "sign_in_lock",
        Disposition::Excluded(
            "a failure counter and a lock time for the person's own account, cleared on the next good sign-in and deleted on erasure (decision 0047); security state, not personal content",
        ),
    ),
    (
        "scheduler_delegation",
        Disposition::Excluded(
            "record identifiers and a revision number only; the person's choice to delegate is exported as activity through the audit entry of the saving action",
        ),
    ),
    (
        "file_object",
        Disposition::Excluded(
            "attachment metadata only: size, detected type and state, with no name or contents; created_by is provenance and keeping or removing the bytes is the owner's retention decision",
        ),
    ),
    (
        "breach_incident",
        Disposition::Excluded(
            "company-level register of aggregate counts; created_by and owner_id are provenance, not records about a data subject",
        ),
    ),
    (
        "breach_incident_revision",
        Disposition::Excluded(
            "company-level register history; created_by is provenance, not a record about the person",
        ),
    ),
    (
        "dpia_record",
        Disposition::Excluded(
            "company-level register of categories; created_by, owner_id and approved_by are provenance, not records about a data subject",
        ),
    ),
    (
        "dpia_record_revision",
        Disposition::Excluded(
            "company-level register history; created_by is provenance, not a record about the person",
        ),
    ),
    (
        "processing_activity",
        Disposition::Excluded(
            "company-level register; created_by is provenance, not a record about the person",
        ),
    ),
    (
        "processing_activity_revision",
        Disposition::Excluded(
            "company-level register history; created_by is provenance, not a record about the person",
        ),
    ),
    (
        "marketing_permission",
        Disposition::Excluded(
            "about a lead or customer contact, not a person row; created_by is provenance",
        ),
    ),
    (
        "marketing_suppression",
        Disposition::Excluded(
            "hash-only suppression list about contacts; created_by is provenance",
        ),
    ),
    (
        "person_erasure",
        Disposition::Excluded(
            "erasure decision log; the erased person no longer exists to ask, the actor column is provenance",
        ),
    ),
    (
        "person_erasure_notification",
        Disposition::Excluded(
            "processor notification queue for an erasure; created_by is provenance",
        ),
    ),
    (
        "person_hold",
        Disposition::Excluded(
            "legal hold decisions may be withheld while a claim is open; needs counsel sign-off before export",
        ),
    ),
    (
        "retention_rule_revision",
        Disposition::Excluded("company configuration history; created_by is provenance"),
    ),
    (
        "retention_rule",
        Disposition::Excluded("company configuration; created_by is provenance"),
    ),
    (
        "intake_source",
        Disposition::Excluded("company configuration; created_by is provenance"),
    ),
    (
        "outbox_message",
        Disposition::Excluded(
            "outgoing email queue, not a record about the person; it holds no address, the sealed payload is blanked once sent or failed, and rows are removed after 30 or 90 days",
        ),
    ),
    (
        "staff_invitation",
        Disposition::Excluded(
            "single-use invitation proof digest and pending authenticator seed are security material, deleted on activation, cancellation or expiry",
        ),
    ),
];

#[sqlx::test(migrations = "../../migrations/core")]
async fn export_ledger_covers_every_table_that_references_a_person(pool: PgPool) {
    let mut referencing: Vec<String> = sqlx::query_scalar(
        "SELECT DISTINCT r.relname::text
         FROM pg_constraint c
         JOIN pg_class r ON r.oid = c.conrelid
         JOIN pg_namespace n ON n.oid = r.relnamespace
         WHERE c.contype = 'f' AND c.confrelid = 'person'::regclass AND n.nspname = 'public'
         ORDER BY 1",
    )
    .fetch_all(&pool)
    .await
    .unwrap();
    referencing.sort();
    let mut listed: Vec<String> = EXPORT_LEDGER
        .iter()
        .map(|(table, _)| (*table).to_owned())
        .collect();
    listed.sort();
    let missing: Vec<_> = referencing.iter().filter(|t| !listed.contains(t)).collect();
    let stale: Vec<_> = listed.iter().filter(|t| !referencing.contains(t)).collect();
    assert!(
        missing.is_empty(),
        "tables reference person but the export ledger does not list them: {missing:?}. \
         Export their rows or add an Excluded entry with a reason."
    );
    assert!(
        stale.is_empty(),
        "export ledger lists tables that no longer reference person: {stale:?}"
    );
    let mut sorted = listed.clone();
    sorted.dedup();
    assert_eq!(sorted.len(), listed.len(), "a table is listed twice");

    // An Exported entry must name a field the real export carries.
    let ctx = fixture(&pool).await;
    let export = serde_json::to_value(gdpr::export(&ctx).await.unwrap()).unwrap();
    let fields = export.as_object().unwrap();
    for (table, disposition) in EXPORT_LEDGER {
        match disposition {
            Disposition::Exported(field) => assert!(
                fields.contains_key(*field),
                "{table} claims export field {field}, which the export does not have"
            ),
            Disposition::Excluded(reason) => assert!(
                reason.split_whitespace().count() >= 5,
                "{table} needs a real exclusion reason"
            ),
        }
    }
}

/// `dispatch` is the only code that may write an audit entry, so an action cannot skip
/// or duplicate one: it either goes through `dispatch` (one entry, same transaction) or
/// it cannot write one at all. This fails when new code calls the audit writer, or
/// inserts into `audit_entry`, from anywhere else.
#[test]
fn only_dispatch_writes_audit_entries() {
    fn sources(dir: &std::path::Path, out: &mut Vec<std::path::PathBuf>) {
        for entry in std::fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                sources(&path, out);
            } else if path.extension().is_some_and(|e| e == "rs") {
                out.push(path);
            }
        }
    }
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
    let mut files = Vec::new();
    for crate_dir in [
        "src",
        "../web/src",
        "../worker/src",
        "../cli/src",
        "../app/src",
    ] {
        sources(&root.join(crate_dir), &mut files);
    }
    let mut offenders = Vec::new();
    for file in files {
        let name = file.to_string_lossy().replace('\\', "/");
        let allowed = name.ends_with("core/src/audit.rs")
            || name.ends_with("src/actions/mod.rs")
            || name.ends_with("src/actions/tests.rs");
        if allowed {
            continue;
        }
        let text = std::fs::read_to_string(&file).unwrap();
        // Test modules may inspect or break the table on purpose; only look at code
        // that is not inside a `#[cfg(test)]` module at the end of a file.
        let code = text.split("#[cfg(test)]").next().unwrap();
        for needle in [
            "record_person(",
            "record_system(",
            "INSERT INTO audit_entry",
        ] {
            if code.contains(needle) {
                offenders.push(format!("{name}: {needle}"));
            }
        }
    }
    assert!(
        offenders.is_empty(),
        "audit entries must only be written by dispatch: {offenders:?}"
    );
}

#[sqlx::test(migrations = "../../migrations/core")]
async fn role_plugin_switches_are_enforced_warned_and_audited(pool: PgPool) {
    use plugins::menu;
    use role_plugins::{RolePlugin, RoleSwitch, SetForRole, for_role, preview};
    let admin = fixture(&pool).await;
    sqlx::raw_sql(
        "UPDATE role SET superadmin=true;
        INSERT INTO role (id,created_by,name) SELECT gen_random_uuid(),created_by,'Staff' FROM company;
        INSERT INTO person_role (id,created_by,person_id,role_id)
        SELECT gen_random_uuid(),'00000000-0000-0000-0000-000000000001',
        '00000000-0000-0000-0000-000000000002',id FROM role WHERE name='Staff';
        INSERT INTO role_grant (id,created_by,role_id,capability,scope)
        SELECT gen_random_uuid(),'00000000-0000-0000-0000-000000000001',r.id,c,'all'
        FROM role r, unnest(ARRAY['my_work.view','leads.view']) c WHERE r.name='Staff';
        INSERT INTO plugin_state (id,created_by,plugin,enabled)
        SELECT gen_random_uuid(),'00000000-0000-0000-0000-000000000001',p,true
        FROM unnest(ARRAY['my_work','leads']) p;",
    )
    .execute(&pool)
    .await
    .unwrap();
    let staff_role: Uuid = sqlx::query_scalar("SELECT id FROM role WHERE name='Staff'")
        .fetch_one(&pool)
        .await
        .unwrap();
    let owner_role: Uuid = sqlx::query_scalar("SELECT id FROM role WHERE superadmin")
        .fetch_one(&pool)
        .await
        .unwrap();
    let staff = Ctx {
        pool: &pool,
        session_hash: &[2; 32],
    };
    let set = |plugin: &str, available, acknowledged| {
        run::<SetForRole>(
            &admin,
            RoleSwitch {
                role_id: staff_role,
                plugin: plugin.to_owned(),
                available,
                acknowledged,
            },
        )
    };
    assert_eq!(menu(&staff).await.unwrap(), ["leads", "my_work"]);

    // Only the owner role may change switches.
    assert_eq!(
        run::<SetForRole>(
            &staff,
            RoleSwitch {
                role_id: staff_role,
                plugin: "leads".into(),
                available: false,
                acknowledged: false,
            }
        )
        .await,
        Err(ActionError::Denied)
    );
    assert_eq!(for_role(&staff, staff_role).await, Err(ActionError::Denied));

    // Restricting a plugin removes it for that role on the server, not just in the menu.
    set("leads", false, false).await.unwrap();
    assert_eq!(menu(&staff).await.unwrap(), ["my_work"]);
    assert!(plugins::route(&staff, "leads").await.is_err());
    assert_eq!(menu(&admin).await.unwrap(), ["leads", "my_work"]);
    assert_eq!(
        for_role(&admin, staff_role)
            .await
            .unwrap()
            .into_iter()
            .filter(|p| p.plugin == "leads" || p.plugin == "my_work")
            .collect::<Vec<_>>(),
        [
            RolePlugin {
                plugin: "leads".into(),
                available: false
            },
            RolePlugin {
                plugin: "my_work".into(),
                available: true
            }
        ]
    );
    // Repeating a change is harmless.
    set("leads", false, false).await.unwrap();

    // Restoring leads while its prerequisite is restricted warns first.
    set("my_work", false, true).await.unwrap();
    assert_eq!(
        preview(&admin, staff_role, "leads", true).await.unwrap(),
        ["my_work"]
    );
    assert_eq!(
        set("leads", true, false).await,
        Err(ActionError::Dependencies(vec!["my_work".into()]))
    );
    assert_eq!(menu(&staff).await.unwrap(), Vec::<&str>::new());
    set("my_work", true, false).await.unwrap();
    set("leads", true, false).await.unwrap();

    // Restricting a prerequisite warns about the plugins that need it.
    assert_eq!(
        preview(&admin, staff_role, "my_work", false).await.unwrap(),
        ["leads"]
    );
    assert_eq!(
        set("my_work", false, false).await,
        Err(ActionError::Dependencies(vec!["leads".into()]))
    );
    assert_eq!(menu(&staff).await.unwrap(), ["leads", "my_work"]);

    // Bad input changes nothing.
    assert_eq!(set("core", false, true).await, Err(ActionError::Invalid));
    assert_eq!(set("nope", false, true).await, Err(ActionError::Invalid));
    assert_eq!(
        run::<SetForRole>(
            &admin,
            RoleSwitch {
                role_id: owner_role,
                plugin: "leads".into(),
                available: false,
                acknowledged: true,
            }
        )
        .await,
        Err(ActionError::Invalid)
    );
    assert_eq!(
        run::<SetForRole>(
            &admin,
            RoleSwitch {
                role_id: Uuid::now_v7(),
                plugin: "leads".into(),
                available: false,
                acknowledged: true,
            }
        )
        .await,
        Err(ActionError::NotFound)
    );
    let audited: i64 =
        sqlx::query_scalar("SELECT count(*) FROM audit_entry WHERE action='core.plugin_role_set'")
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(audited, 5);
}

/// Run the deployed grant script's GRANT and REVOKE statements, then connect as `app`.
async fn deployed_app_pool(pool: &PgPool) -> PgPool {
    use sqlx::postgres::PgPoolOptions;
    let script = include_str!("../../../../deploy/init-app.sh");
    let body = script
        .split("<<'SQL'\n")
        .nth(1)
        .and_then(|rest| rest.split("\nSQL\n").next())
        .unwrap();
    let statements: String = body
        .lines()
        .filter(|l| !l.trim_start().starts_with("--") && !l.starts_with('\\'))
        .collect::<Vec<_>>()
        .join("\n");
    sqlx::raw_sql(
        "DO $$ BEGIN CREATE ROLE app NOLOGIN; EXCEPTION WHEN duplicate_object OR unique_violation THEN NULL; END $$",
    )
    .execute(pool)
    .await
    .unwrap();
    for statement in statements.split(';') {
        let statement = statement.trim();
        if statement.starts_with("GRANT") || statement.starts_with("REVOKE") {
            sqlx::raw_sql(sqlx::AssertSqlSafe(statement.to_owned()))
                .execute(pool)
                .await
                .unwrap();
        }
    }
    PgPoolOptions::new()
        .max_connections(2)
        .after_connect(|conn, _| {
            Box::pin(async move {
                sqlx::query("SET ROLE app").execute(conn).await?;
                Ok(())
            })
        })
        .connect_with((*pool.connect_options()).clone())
        .await
        .unwrap()
}

#[sqlx::test(migrations = "../../migrations/core")]
async fn role_plugin_switches_work_as_the_deployed_app_role(pool: PgPool) {
    use role_plugins::{RoleSwitch, SetForRole};
    let admin = fixture(&pool).await;
    sqlx::raw_sql(
        "UPDATE role SET superadmin=true;
        INSERT INTO role (id,created_by,name) SELECT gen_random_uuid(),created_by,'Staff' FROM company;
        INSERT INTO plugin_state (id,created_by,plugin,enabled)
        SELECT gen_random_uuid(),'00000000-0000-0000-0000-000000000001',p,true
        FROM unnest(ARRAY['my_work','leads']) p;",
    )
    .execute(&pool)
    .await
    .unwrap();
    let staff_role: Uuid = sqlx::query_scalar("SELECT id FROM role WHERE name='Staff'")
        .fetch_one(&pool)
        .await
        .unwrap();
    let app = deployed_app_pool(&pool).await;
    let ctx = Ctx {
        pool: &app,
        session_hash: admin.session_hash,
    };
    let set = |available| {
        run::<SetForRole>(
            &ctx,
            RoleSwitch {
                role_id: staff_role,
                plugin: "leads".into(),
                available,
                acknowledged: false,
            },
        )
    };
    let denies = || async {
        sqlx::query_scalar::<_, i64>(
            "SELECT count(*) FROM role_deny WHERE role_id=$1 AND capability='leads.view'",
        )
        .bind(staff_role)
        .fetch_one(&pool)
        .await
        .unwrap()
    };
    set(false).await.unwrap();
    assert_eq!(denies().await, 1);
    // Repeating is a no-op that still succeeds under the app grants.
    set(false).await.unwrap();
    assert_eq!(denies().await, 1);
    set(true).await.unwrap();
    assert_eq!(denies().await, 0);
    let events: i64 =
        sqlx::query_scalar("SELECT count(*) FROM event WHERE kind='plugin.role_changed'")
            .fetch_one(&pool)
            .await
            .unwrap();
    let audits: i64 =
        sqlx::query_scalar("SELECT count(*) FROM audit_entry WHERE action='core.plugin_role_set'")
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!((events, audits), (3, 3));
}

#[sqlx::test(migrations = "../../migrations/core")]
async fn role_plugin_queries_and_switches_isolate_companies(pool: PgPool) {
    use role_plugins::{RoleSwitch, SetForRole, board, for_role, preview, roles as role_choices};
    let admin = fixture(&pool).await;
    let owner_role = add_owner_role(&pool).await;
    sqlx::query(
        "INSERT INTO person_role (id,created_by,person_id,role_id)
         VALUES (gen_random_uuid(),$1,$1,$2)",
    )
    .bind(ACTOR)
    .bind(owner_role)
    .execute(&pool)
    .await
    .unwrap();
    let local_role = run::<roles::Save>(&admin, role_input(None, "Local Staff", &[]))
        .await
        .unwrap();

    // Set up a second company with its own owner, member, and role.
    sqlx::raw_sql("DROP INDEX company_single_install")
        .execute(&pool)
        .await
        .unwrap();
    let foreign_company = Uuid::now_v7();
    let foreign_owner = Uuid::now_v7();
    let foreign_staff = Uuid::now_v7();
    let foreign_hash = [9u8; 32];
    sqlx::query(
        "INSERT INTO company (id,created_by,name,timezone,currency,week_start,country)
         VALUES ($1,$2,'Foreign Co','UTC','GBP',1,'GB')",
    )
    .bind(foreign_company)
    .bind(foreign_owner)
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO person (id,company_id,created_by,name,email,status)
         VALUES ($1,$2,$1,'Foreign Owner','foreign-owner@example.invalid','active'),
                ($3,$2,$1,'Foreign Staff','foreign-staff@example.invalid','active')",
    )
    .bind(foreign_owner)
    .bind(foreign_company)
    .bind(foreign_staff)
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO person_role (id,created_by,person_id,role_id)
         VALUES (gen_random_uuid(),$1,$1,$2)",
    )
    .bind(foreign_owner)
    .bind(owner_role)
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO session (id,created_by,person_id,token_hash,expires_at)
         VALUES (gen_random_uuid(),$1,$1,$2,now()+interval '1 hour')",
    )
    .bind(foreign_owner)
    .bind(&foreign_hash[..])
    .execute(&pool)
    .await
    .unwrap();
    let foreign_ctx = Ctx {
        pool: &pool,
        session_hash: &foreign_hash,
    };
    let foreign_role = run::<roles::Save>(&foreign_ctx, role_input(None, "Foreign Secret", &[]))
        .await
        .unwrap();
    run::<roles::Assign>(
        &foreign_ctx,
        roles::AssignInput {
            person: foreign_staff,
            role: foreign_role,
            assigned: true,
        },
    )
    .await
    .unwrap();
    let foreign_owner_role: Uuid = sqlx::query_scalar(
        "INSERT INTO role (id,created_by,name,superadmin)
         VALUES (gen_random_uuid(),$1,'Foreign Owner',true) RETURNING id",
    )
    .bind(foreign_owner)
    .fetch_one(&pool)
    .await
    .unwrap();

    let app = deployed_app_pool(&pool).await;
    let app_admin = Ctx {
        pool: &app,
        session_hash: admin.session_hash,
    };
    let app_staff = Ctx {
        pool: &app,
        session_hash: &[2; 32],
    };

    // Non-owner cannot list choices or read the plugin board.
    assert_eq!(role_choices(&app_staff).await, Err(ActionError::Denied));
    assert_eq!(
        board(&app_staff, local_role).await,
        Err(ActionError::Denied)
    );

    // Local owner only sees same-company roles and same-company member counts.
    let choices = role_choices(&app_admin).await.unwrap();
    assert!(choices.iter().all(|c| c.name != "Foreign Secret"));
    assert!(choices.iter().all(|c| c.name != "Foreign Owner"));
    let owner_choice = choices.iter().find(|c| c.id == owner_role).unwrap();
    assert_eq!(
        owner_choice.members, 1,
        "foreign member in shared owner role must not be counted"
    );

    // Same-company board works; same-company owner role returns Invalid; foreign roles return NotFound.
    assert_eq!(board(&app_admin, local_role).await.unwrap().len(), 9);
    assert_eq!(
        board(&app_admin, owner_role).await,
        Err(ActionError::Invalid)
    );
    for foreign in [foreign_role, foreign_owner_role] {
        assert_eq!(
            for_role(&app_admin, foreign).await,
            Err(ActionError::NotFound)
        );
        assert_eq!(board(&app_admin, foreign).await, Err(ActionError::NotFound));
        assert_eq!(
            preview(&app_admin, foreign, "leads", false).await,
            Err(ActionError::NotFound)
        );
        assert_eq!(
            run::<SetForRole>(
                &app_admin,
                RoleSwitch {
                    role_id: foreign,
                    plugin: "leads".into(),
                    available: false,
                    acknowledged: true,
                },
            )
            .await,
            Err(ActionError::NotFound)
        );
    }
    let foreign_denies: i64 = sqlx::query_scalar("SELECT count(*) FROM role_deny WHERE role_id=$1")
        .bind(foreign_role)
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(foreign_denies, 0);
}

fn invite(name: &str, email: &str) -> people::InviteInput {
    people::InviteInput {
        name: name.to_owned(),
        email: email.to_owned(),
    }
}

#[sqlx::test(migrations = "../../migrations/core")]
async fn inviting_a_person_creates_an_invited_record_with_one_event_and_audit(pool: PgPool) {
    let ctx = fixture(&pool).await;
    grant(&pool).await;
    let id = run::<people::Invite>(&ctx, invite("  Asha Rao ", "Asha@Example.invalid"))
        .await
        .unwrap();
    let (name, email, status): (String, String, String) =
        sqlx::query_as("SELECT name,email,status FROM person WHERE id=$1")
            .bind(id)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(
        (name.as_str(), email.as_str(), status.as_str()),
        ("Asha Rao", "asha@example.invalid", "invited")
    );
    let (events, audits): (i64, i64) = sqlx::query_as(
        "SELECT (SELECT count(*) FROM event WHERE kind='person.invited' AND subject=$1),
                (SELECT count(*) FROM audit_entry WHERE action='core.person_invite' AND subject=$1 AND actor=$2)",
    )
    .bind(id)
    .bind(ACTOR)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!((events, audits), (1, 1));
}

#[sqlx::test(migrations = "../../migrations/core")]
async fn inviting_refuses_duplicates_and_bad_input_without_side_effects(pool: PgPool) {
    let ctx = fixture(&pool).await;
    grant(&pool).await;
    run::<people::Invite>(&ctx, invite("Asha", "asha@example.invalid"))
        .await
        .unwrap();
    let before = counts(&pool).await;
    assert_eq!(
        run::<people::Invite>(&ctx, invite("Other", "ASHA@example.invalid")).await,
        Err(ActionError::Conflict)
    );
    for (name, email) in [
        ("", "a@example.invalid"),
        ("   ", "a@example.invalid"),
        ("Asha", "not-an-email"),
        ("Asha", "a@@example.invalid"),
        ("Asha", "a b@example.invalid"),
        ("Asha", "a@example"),
        ("Asha", "\r\nasha@example.invalid"),
        ("Asha", "asha@example.invalid\r\n"),
        ("Asha", "\tasha@example.invalid"),
    ] {
        assert_eq!(
            run::<people::Invite>(&ctx, invite(name, email)).await,
            Err(ActionError::Invalid),
            "{name:?} {email:?}"
        );
    }
    assert_eq!(counts(&pool).await, before);
}

#[sqlx::test(migrations = "../../migrations/core")]
async fn inviting_and_listing_need_all_scope_people_access(pool: PgPool) {
    let ctx = fixture(&pool).await;
    // Person 2 has a session but no role, so no capability at all.
    let other = Ctx {
        pool: &pool,
        session_hash: &[2; 32],
    };
    assert_eq!(
        run::<people::Invite>(&other, invite("Asha", "asha@example.invalid")).await,
        Err(ActionError::Denied)
    );
    assert!(matches!(
        people::list(&other).await,
        Err(ActionError::Denied)
    ));
    sqlx::raw_sql(
        "INSERT INTO role_grant (id,created_by,role_id,capability,scope)
         SELECT gen_random_uuid(),created_by,id,'admin.people','team' FROM role",
    )
    .execute(&pool)
    .await
    .unwrap();
    assert_eq!(
        run::<people::Invite>(&ctx, invite("Asha", "asha@example.invalid")).await,
        Err(ActionError::Denied)
    );
    assert!(matches!(people::list(&ctx).await, Err(ActionError::Denied)));
    let invited: i64 = sqlx::query_scalar("SELECT count(*) FROM person WHERE status='invited'")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(invited, 0);
}

#[sqlx::test(migrations = "../../migrations/core")]
async fn the_people_list_shows_roles_and_hides_erased_people(pool: PgPool) {
    let ctx = fixture(&pool).await;
    grant(&pool).await;
    let id = run::<people::Invite>(&ctx, invite("Asha", "asha@example.invalid"))
        .await
        .unwrap();
    sqlx::query("UPDATE person SET status='inactive',anonymized_at=now() WHERE id=$1")
        .bind(TARGET)
        .execute(&pool)
        .await
        .unwrap();
    let rows = people::list(&ctx).await.unwrap();
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[0].id, id);
    assert_eq!(rows[0].status, "invited");
    assert!(rows[0].roles.is_empty());
    let admin = rows.iter().find(|r| r.id == ACTOR).unwrap();
    assert_eq!(admin.roles, ["Manager"]);
    assert!(rows.iter().all(|r| r.id != TARGET));
}

fn grid(cells: &[(&str, roles::Level)]) -> Vec<roles::Cell> {
    cells
        .iter()
        .map(|(capability, level)| roles::Cell {
            capability: (*capability).to_owned(),
            level: *level,
        })
        .collect()
}

fn role_input(id: Option<Uuid>, name: &str, cells: &[(&str, roles::Level)]) -> roles::RoleInput {
    roles::RoleInput {
        id,
        name: name.to_owned(),
        grid: grid(cells),
    }
}

async fn grant_roles(pool: &PgPool) {
    sqlx::raw_sql(
        "INSERT INTO role_grant (id,created_by,role_id,capability,scope)
         SELECT gen_random_uuid(),created_by,id,'admin.roles','all' FROM role",
    )
    .execute(pool)
    .await
    .unwrap();
}

async fn add_owner_role(pool: &PgPool) -> Uuid {
    sqlx::query_scalar(
        "INSERT INTO role (id,created_by,name,superadmin)
         SELECT gen_random_uuid(),created_by,'Owner',true FROM company RETURNING id",
    )
    .fetch_one(pool)
    .await
    .unwrap()
}

#[sqlx::test(migrations = "../../migrations/core")]
async fn a_role_card_is_saved_listed_and_audited_once(pool: PgPool) {
    use roles::Level::*;
    let ctx = fixture(&pool).await;
    grant_roles(&pool).await;
    let all = [
        ("leads.view", All),
        ("leads.edit", Team),
        ("payroll.view", Off),
    ];
    let id = run::<roles::Save>(&ctx, role_input(None, " Sales lead ", &all))
        .await
        .unwrap();
    let (events, audits): (i64, i64) = sqlx::query_as(
        "SELECT (SELECT count(*) FROM event WHERE kind='role.changed' AND subject=$1),
                (SELECT count(*) FROM audit_entry WHERE action='core.role_save' AND subject=$1)",
    )
    .bind(id)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!((events, audits), (1, 1));
    let cards = roles::list(&ctx).await.unwrap();
    let card = cards.iter().find(|c| c.id == id).unwrap();
    assert_eq!(card.name, "Sales lead");
    assert_eq!(card.members, 0);
    assert_eq!(card.grid, grid(&all));
    // Editing replaces the whole grid and renames the card.
    run::<roles::Save>(&ctx, role_input(Some(id), "Sales", &[("leads.view", Own)]))
        .await
        .unwrap();
    let cards = roles::list(&ctx).await.unwrap();
    let card = cards.iter().find(|c| c.id == id).unwrap();
    assert_eq!(card.name, "Sales");
    assert_eq!(card.grid, grid(&[("leads.view", Own)]));
}

#[sqlx::test(migrations = "../../migrations/core")]
async fn role_saves_refuse_bad_input_conflicts_and_the_owner_role(pool: PgPool) {
    use roles::Level::*;
    let ctx = fixture(&pool).await;
    grant_roles(&pool).await;
    let owner = add_owner_role(&pool).await;
    run::<roles::Save>(&ctx, role_input(None, "Sales", &[]))
        .await
        .unwrap();
    let before = counts(&pool).await;
    for bad in [
        role_input(None, "  ", &[]),
        role_input(None, &"x".repeat(61), &[]),
        role_input(None, "A", &[("nope.view", All)]),
        role_input(None, "A", &[("leads.view", All), ("leads.view", Off)]),
    ] {
        assert_eq!(
            run::<roles::Save>(&ctx, bad).await,
            Err(ActionError::Invalid)
        );
    }
    assert_eq!(
        run::<roles::Save>(&ctx, role_input(None, "sales", &[])).await,
        Err(ActionError::Conflict)
    );
    assert_eq!(
        run::<roles::Save>(&ctx, role_input(Some(Uuid::now_v7()), "Z", &[])).await,
        Err(ActionError::NotFound)
    );
    assert_eq!(
        run::<roles::Save>(&ctx, role_input(Some(owner), "Owner", &[])).await,
        Err(ActionError::Denied)
    );
    assert_eq!(counts(&pool).await, before);
}

#[sqlx::test(migrations = "../../migrations/core")]
async fn role_changes_need_all_scope_roles_access(pool: PgPool) {
    use roles::Level::*;
    fixture(&pool).await;
    let outsider = Ctx {
        pool: &pool,
        session_hash: &[2; 32],
    };
    grant_roles(&pool).await;
    assert_eq!(
        run::<roles::Save>(&outsider, role_input(None, "Sales", &[("leads.view", All)])).await,
        Err(ActionError::Denied)
    );
    assert!(matches!(
        roles::list(&outsider).await,
        Err(ActionError::Denied)
    ));
    let role: Uuid = sqlx::query_scalar("SELECT id FROM role")
        .fetch_one(&pool)
        .await
        .unwrap();
    let give = roles::AssignInput {
        person: TARGET,
        role,
        assigned: true,
    };
    assert_eq!(
        run::<roles::Assign>(&outsider, give).await,
        Err(ActionError::Denied)
    );
    let (made, held): (i64, i64) = sqlx::query_as(
        "SELECT (SELECT count(*) FROM role),(SELECT count(*) FROM person_role WHERE person_id=$1)",
    )
    .bind(TARGET)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!((made, held), (1, 0));
}

#[sqlx::test(migrations = "../../migrations/core")]
async fn effective_access_follows_role_assignment_and_grid_changes(pool: PgPool) {
    use roles::Level::*;
    let ctx = fixture(&pool).await;
    grant_roles(&pool).await;
    grant(&pool).await;
    let invited = run::<people::Invite>(&ctx, invite("Asha", "asha@example.invalid"))
        .await
        .unwrap();
    let people_admin = |level| role_input(None, "People admin", &[("admin.people", level)]);
    let role = run::<roles::Save>(&ctx, people_admin(All)).await.unwrap();
    // Fixture person TARGET has a live session, so it can show effective access.
    let target = Ctx {
        pool: &pool,
        session_hash: &[2; 32],
    };
    assert!(matches!(
        people::list(&target).await,
        Err(ActionError::Denied)
    ));
    let give = roles::AssignInput {
        person: TARGET,
        role,
        assigned: true,
    };
    run::<roles::Assign>(&ctx, give).await.unwrap();
    assert_eq!(
        run::<roles::Assign>(&ctx, give).await,
        Err(ActionError::Conflict)
    );
    assert!(people::list(&target).await.is_ok());
    // A deliberate refusal in the grid removes access at once.
    let mut refuse = people_admin(Off);
    refuse.id = Some(role);
    run::<roles::Save>(&ctx, refuse).await.unwrap();
    assert!(matches!(
        people::list(&target).await,
        Err(ActionError::Denied)
    ));
    let mut restore = people_admin(All);
    restore.id = Some(role);
    run::<roles::Save>(&ctx, restore).await.unwrap();
    assert!(people::list(&target).await.is_ok());
    // Taking the role away ends access; an invited person can hold a role too.
    let take = roles::AssignInput {
        assigned: false,
        ..give
    };
    run::<roles::Assign>(&ctx, take).await.unwrap();
    assert!(matches!(
        people::list(&target).await,
        Err(ActionError::Denied)
    ));
    let invited_gets = roles::AssignInput {
        person: invited,
        role,
        assigned: true,
    };
    run::<roles::Assign>(&ctx, invited_gets).await.unwrap();
    let audits: i64 =
        sqlx::query_scalar("SELECT count(*) FROM audit_entry WHERE action='core.role_assign'")
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(audits, 3);
}

#[sqlx::test(migrations = "../../migrations/core")]
async fn the_owner_role_and_unknown_records_cannot_be_assigned(pool: PgPool) {
    let ctx = fixture(&pool).await;
    grant_roles(&pool).await;
    let owner = add_owner_role(&pool).await;
    let plain: Uuid = sqlx::query_scalar("SELECT id FROM role WHERE NOT superadmin")
        .fetch_one(&pool)
        .await
        .unwrap();
    let assign = |person, role| roles::AssignInput {
        person,
        role,
        assigned: true,
    };
    assert_eq!(
        run::<roles::Assign>(&ctx, assign(TARGET, owner)).await,
        Err(ActionError::Denied)
    );
    assert_eq!(
        run::<roles::Assign>(&ctx, assign(Uuid::now_v7(), plain)).await,
        Err(ActionError::NotFound)
    );
    assert_eq!(
        run::<roles::Assign>(&ctx, assign(TARGET, Uuid::now_v7())).await,
        Err(ActionError::NotFound)
    );
}

async fn make_group(ctx: &Ctx<'_>, name: &str) -> Uuid {
    run::<groups::Save>(
        ctx,
        groups::GroupInput {
            id: None,
            name: name.to_owned(),
        },
    )
    .await
    .unwrap()
}

#[sqlx::test(migrations = "../../migrations/core")]
async fn groups_are_created_renamed_and_membership_is_managed(pool: PgPool) {
    let ctx = fixture(&pool).await;
    grant_roles(&pool).await;
    let empty = groups::list(&ctx).await.unwrap();
    assert!(empty.is_empty());
    let ops = make_group(&ctx, " Ops ").await;
    let add = |person, member| groups::MemberInput {
        group: ops,
        person,
        member,
    };
    run::<groups::SetMember>(&ctx, add(TARGET, true))
        .await
        .unwrap();
    assert_eq!(
        run::<groups::SetMember>(&ctx, add(TARGET, true)).await,
        Err(ActionError::Conflict)
    );
    let rows = groups::list(&ctx).await.unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].name, "Ops");
    assert_eq!(rows[0].members.len(), 1);
    assert_eq!(rows[0].members[0].id, TARGET);
    run::<groups::Save>(
        &ctx,
        groups::GroupInput {
            id: Some(ops),
            name: "Operations".to_owned(),
        },
    )
    .await
    .unwrap();
    run::<groups::SetMember>(&ctx, add(TARGET, false))
        .await
        .unwrap();
    assert_eq!(
        run::<groups::SetMember>(&ctx, add(TARGET, false)).await,
        Err(ActionError::Conflict)
    );
    let rows = groups::list(&ctx).await.unwrap();
    assert_eq!(
        (rows[0].name.as_str(), rows[0].members.len()),
        ("Operations", 0)
    );
    let (events, audits): (i64, i64) = sqlx::query_as(
        "SELECT (SELECT count(*) FROM event WHERE kind LIKE 'group.%'),
                (SELECT count(*) FROM audit_entry WHERE action LIKE 'core.group_%')",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!((events, audits), (4, 4));
}

#[sqlx::test(migrations = "../../migrations/core")]
async fn group_changes_refuse_bad_input_unknown_records_and_outsiders(pool: PgPool) {
    let ctx = fixture(&pool).await;
    let outsider = Ctx {
        pool: &pool,
        session_hash: &[2; 32],
    };
    grant_roles(&pool).await;
    let ops = make_group(&ctx, "Ops").await;
    let save = |id, name: &str| groups::GroupInput {
        id,
        name: name.to_owned(),
    };
    assert_eq!(
        run::<groups::Save>(&ctx, save(None, "  ")).await,
        Err(ActionError::Invalid)
    );
    assert_eq!(
        run::<groups::Save>(&ctx, save(None, &"x".repeat(61))).await,
        Err(ActionError::Invalid)
    );
    assert_eq!(
        run::<groups::Save>(&ctx, save(None, "ops")).await,
        Err(ActionError::Conflict)
    );
    assert_eq!(
        run::<groups::Save>(&ctx, save(Some(Uuid::now_v7()), "Other")).await,
        Err(ActionError::NotFound)
    );
    let member = |group, person| groups::MemberInput {
        group,
        person,
        member: true,
    };
    assert_eq!(
        run::<groups::SetMember>(&ctx, member(ops, Uuid::now_v7())).await,
        Err(ActionError::NotFound)
    );
    assert_eq!(
        run::<groups::SetMember>(&ctx, member(Uuid::now_v7(), TARGET)).await,
        Err(ActionError::NotFound)
    );
    assert_eq!(
        run::<groups::SetMember>(&outsider, member(ops, TARGET)).await,
        Err(ActionError::Denied)
    );
    assert_eq!(
        run::<groups::Save>(&outsider, save(None, "Sneaky")).await,
        Err(ActionError::Denied)
    );
    assert!(matches!(
        groups::list(&outsider).await,
        Err(ActionError::Denied)
    ));
    let (made, members): (i64, i64) = sqlx::query_as(
        r#"SELECT (SELECT count(*) FROM "group"),(SELECT count(*) FROM group_member)"#,
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!((made, members), (1, 0));
}

#[sqlx::test(migrations = "../../migrations/core")]
async fn concurrent_membership_changes_leave_one_row(pool: PgPool) {
    let ctx = fixture(&pool).await;
    grant_roles(&pool).await;
    let ops = make_group(&ctx, "Ops").await;
    let add = groups::MemberInput {
        group: ops,
        person: TARGET,
        member: true,
    };
    let (a, b) = tokio::join!(
        run::<groups::SetMember>(&ctx, add),
        run::<groups::SetMember>(&ctx, add)
    );
    let mut results = [a, b];
    results.sort_by_key(|r| r.is_err());
    assert!(results[0].is_ok());
    assert_eq!(results[1], Err(ActionError::Conflict));
    let rows = groups::list(&ctx).await.unwrap();
    assert_eq!(rows[0].members.len(), 1);
}

/// A pool whose every connection acts as the deployed `app` role, with the
/// grants from `deploy/init-app.sh` applied to this test database.
async fn as_app(pool: &PgPool) -> PgPool {
    let script = include_str!("../../../../deploy/init-app.sh");
    let body = script
        .split("<<'SQL'\n")
        .nth(1)
        .and_then(|rest| rest.split("\nSQL\n").next())
        .unwrap();
    // Drop the psql-only lines: the password and the role creation, done below.
    let grants: String = body
        .lines()
        .filter(|l| {
            !l.contains("\\getenv") && !l.contains("\\gexec") && !l.contains("ALTER ROLE app")
        })
        .collect::<Vec<_>>()
        .join("\n");
    sqlx::raw_sql(
        "DO $$ BEGIN CREATE ROLE app LOGIN; EXCEPTION WHEN duplicate_object OR unique_violation THEN NULL; END $$",
    )
    .execute(pool)
    .await
    .unwrap();
    sqlx::raw_sql(sqlx::AssertSqlSafe(grants))
        .execute(pool)
        .await
        .unwrap();
    sqlx::postgres::PgPoolOptions::new()
        .max_connections(4)
        .after_connect(|conn, _| {
            Box::pin(async move {
                sqlx::query("SET ROLE app").execute(conn).await?;
                Ok(())
            })
        })
        .connect_with((*pool.connect_options()).clone())
        .await
        .unwrap()
}

#[sqlx::test(migrations = "../../migrations/core")]
async fn inviting_works_as_the_deployed_app_role_and_is_audited(pool: PgPool) {
    fixture(&pool).await;
    grant(&pool).await;
    let app = as_app(&pool).await;
    let ctx = Ctx {
        pool: &app,
        session_hash: &[1; 32],
    };
    let id = run::<people::Invite>(&ctx, invite("Asha", "asha@example.invalid"))
        .await
        .unwrap();
    assert_eq!(
        run::<people::Invite>(&ctx, invite("Again", "ASHA@example.invalid")).await,
        Err(ActionError::Conflict)
    );
    let outsider = Ctx {
        pool: &app,
        session_hash: &[2; 32],
    };
    assert_eq!(
        run::<people::Invite>(&outsider, invite("Bo", "bo@example.invalid")).await,
        Err(ActionError::Denied)
    );
    assert_eq!(people::list(&ctx).await.unwrap().len(), 3);
    let (people_rows, events, audits): (i64, i64, i64) = sqlx::query_as(
        "SELECT (SELECT count(*) FROM person WHERE status='invited'),
                (SELECT count(*) FROM event WHERE kind='person.invited' AND subject=$1),
                (SELECT count(*) FROM audit_entry WHERE action='core.person_invite' AND subject=$1)",
    )
    .bind(id)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!((people_rows, events, audits), (1, 1, 1));
    // The app role can add a person but not rewrite audit history.
    assert!(
        sqlx::query("UPDATE audit_entry SET action='x'")
            .execute(&app)
            .await
            .is_err()
    );
}

#[test]
fn invite_validation_rejects_control_characters_before_any_query() {
    for email in [
        "a\u{0}@example.invalid",
        "a\u{7f}@example.invalid",
        "a@exam\u{85}ple.invalid",
        "a\n@example.invalid",
        "\r\nasha@example.invalid",
        "asha@example.invalid\r\n",
        "\rasha@example.invalid",
        "asha@example.invalid\n",
        "\tasha@example.invalid",
        "\u{85}asha@example.invalid",
    ] {
        assert_eq!(
            invite("Asha", email).validate(),
            Err(ActionError::Invalid),
            "{email:?}"
        );
    }
    assert_eq!(
        invite("As\u{0}ha", "a@example.invalid").validate(),
        Err(ActionError::Invalid)
    );
    assert_eq!(invite("Asha", "a@example.invalid").validate(), Ok(()));
}

#[sqlx::test(migrations = "../../migrations/core")]
async fn roles_work_as_the_deployed_app_role_and_are_audited(pool: PgPool) {
    use roles::Level::*;
    fixture(&pool).await;
    grant_roles(&pool).await;
    grant(&pool).await;
    let app = as_app(&pool).await;
    let ctx = Ctx {
        pool: &app,
        session_hash: &[1; 32],
    };
    let target = Ctx {
        pool: &app,
        session_hash: &[2; 32],
    };
    let people_admin = |id, level| role_input(id, "People admin", &[("admin.people", level)]);
    let role = run::<roles::Save>(&ctx, people_admin(None, All))
        .await
        .unwrap();
    let give = roles::AssignInput {
        person: TARGET,
        role,
        assigned: true,
    };
    run::<roles::Assign>(&ctx, give).await.unwrap();
    assert!(people::list(&target).await.is_ok());
    run::<roles::Save>(&ctx, people_admin(Some(role), Off))
        .await
        .unwrap();
    assert!(matches!(
        people::list(&target).await,
        Err(ActionError::Denied)
    ));
    run::<roles::Assign>(
        &ctx,
        roles::AssignInput {
            assigned: false,
            ..give
        },
    )
    .await
    .unwrap();
    assert_eq!(roles::list(&ctx).await.unwrap().len(), 2);
    assert!(matches!(
        roles::list(&target).await,
        Err(ActionError::Denied)
    ));
    assert_eq!(
        run::<roles::Save>(&target, people_admin(None, All)).await,
        Err(ActionError::Denied)
    );
    let (audits, events): (i64, i64) = sqlx::query_as(
        "SELECT (SELECT count(*) FROM audit_entry WHERE action IN ('core.role_save','core.role_assign')),
                (SELECT count(*) FROM event WHERE kind IN ('role.changed','person.role_changed'))",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!((audits, events), (4, 4));
    // The app role can edit grids through actions but cannot rewrite what a grant says by hand.
    assert!(
        sqlx::query("UPDATE role_grant SET capability='x'")
            .execute(&app)
            .await
            .is_err()
    );
}

#[sqlx::test(migrations = "../../migrations/core")]
async fn groups_work_as_the_deployed_app_role_and_are_audited(pool: PgPool) {
    fixture(&pool).await;
    grant_roles(&pool).await;
    let app = as_app(&pool).await;
    let ctx = Ctx {
        pool: &app,
        session_hash: &[1; 32],
    };
    let ops = make_group(&ctx, "Ops").await;
    let member = |member| groups::MemberInput {
        group: ops,
        person: TARGET,
        member,
    };
    run::<groups::SetMember>(&ctx, member(true)).await.unwrap();
    run::<groups::Save>(
        &ctx,
        groups::GroupInput {
            id: Some(ops),
            name: "Operations".to_owned(),
        },
    )
    .await
    .unwrap();
    assert_eq!(groups::list(&ctx).await.unwrap()[0].members.len(), 1);
    run::<groups::SetMember>(&ctx, member(false)).await.unwrap();
    let outsider = Ctx {
        pool: &app,
        session_hash: &[2; 32],
    };
    assert_eq!(
        run::<groups::SetMember>(&outsider, member(true)).await,
        Err(ActionError::Denied)
    );
    let (audits, events): (i64, i64) = sqlx::query_as(
        "SELECT (SELECT count(*) FROM audit_entry WHERE action LIKE 'core.group_%'),
                (SELECT count(*) FROM event WHERE kind LIKE 'group.%')",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!((audits, events), (4, 4));
    assert!(
        sqlx::query(r#"UPDATE "group_grant" SET scope='all'"#)
            .execute(&app)
            .await
            .is_err()
    );
}

async fn enable_plugins(pool: &PgPool, ids: &[&str]) {
    for id in ids {
        sqlx::query(
            "INSERT INTO plugin_state (id,created_by,plugin,enabled)
             SELECT gen_random_uuid(),created_by,$1,true FROM company",
        )
        .bind(id)
        .execute(pool)
        .await
        .unwrap();
    }
}

/// A "Staff" role with All-scope view of leads and my_work, held by TARGET.
async fn staff_with_plugins(ctx: &Ctx<'_>, pool: &PgPool) -> Uuid {
    use roles::Level::*;
    enable_plugins(pool, &["my_work", "leads"]).await;
    let role = run::<roles::Save>(
        ctx,
        role_input(None, "Staff", &[("leads.view", All), ("my_work.view", All)]),
    )
    .await
    .unwrap();
    run::<roles::Assign>(
        ctx,
        roles::AssignInput {
            person: TARGET,
            role,
            assigned: true,
        },
    )
    .await
    .unwrap();
    role
}

#[sqlx::test(migrations = "../../migrations/core")]
async fn a_refused_plugin_view_shows_in_view_as_and_in_real_access(pool: PgPool) {
    use roles::Level::*;
    let ctx = fixture(&pool).await;
    grant_roles(&pool).await;
    let role = staff_with_plugins(&ctx, &pool).await;
    let target = Ctx {
        pool: &pool,
        session_hash: &[2; 32],
    };
    let reaches_leads = async || {
        let mut tx = target.pool.begin().await.unwrap();
        authorize_read(&target, "leads", "leads.view", &mut tx)
            .await
            .is_ok()
    };
    let seen = |p: &view_as::Preview, id: &str| {
        p.plugins.iter().find(|x| x.plugin == id).unwrap().available
    };
    assert!(reaches_leads().await);
    let before = view_as::preview(&ctx, TARGET).await.unwrap();
    assert!(seen(&before, "leads") && seen(&before, "my_work"));
    let staff = |leads| {
        role_input(
            Some(role),
            "Staff",
            &[("leads.view", leads), ("my_work.view", All)],
        )
    };
    run::<roles::Save>(&ctx, staff(Off)).await.unwrap();
    assert!(!reaches_leads().await);
    let after = view_as::preview(&ctx, TARGET).await.unwrap();
    assert!(!seen(&after, "leads") && seen(&after, "my_work"));
    run::<roles::Save>(&ctx, staff(All)).await.unwrap();
    assert!(reaches_leads().await);
}

#[sqlx::test(migrations = "../../migrations/core")]
async fn view_as_is_read_only_audited_and_never_signs_in_as_the_person(pool: PgPool) {
    let ctx = fixture(&pool).await;
    let outsider = Ctx {
        pool: &pool,
        session_hash: &[2; 32],
    };
    grant_roles(&pool).await;
    staff_with_plugins(&ctx, &pool).await;
    let state = |pool: PgPool| async move {
        sqlx::query_as::<_, (i64, i64, i64, i64)>(
            "SELECT (SELECT count(*) FROM session),(SELECT count(*) FROM event),
                    (SELECT count(*) FROM person_role),(SELECT count(*) FROM role_grant)",
        )
        .fetch_one(&pool)
        .await
        .unwrap()
    };
    let before = state(pool.clone()).await;
    let preview = view_as::preview(&ctx, TARGET).await.unwrap();
    // Sessions, role assignments and grants are untouched; only the one event is new.
    let after = state(pool.clone()).await;
    assert_eq!(
        (after.0, after.1, after.2, after.3),
        (before.0, before.1 + 1, before.2, before.3)
    );
    assert_eq!(preview.roles, ["Staff"]);
    assert!(!preview.owner);
    let level = |c: &str| {
        preview
            .capabilities
            .iter()
            .find(|x| x.capability == c)
            .unwrap()
            .level
    };
    assert_eq!(level("leads.view"), roles::Level::All);
    assert_eq!(level("admin.roles"), roles::Level::Off);
    let (audits, subject): (i64, Uuid) = sqlx::query_as(
        "SELECT count(*), (array_agg(subject))[1] FROM audit_entry WHERE action='core.view_as' AND actor=$1",
    )
    .bind(ACTOR)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!((audits, subject), (1, TARGET));
    // The owner sees everything the company has switched on.
    let admin = view_as::preview(&ctx, ACTOR).await.unwrap();
    assert!(
        admin
            .capabilities
            .iter()
            .all(|c| c.level == roles::Level::Off)
            || !admin.owner
    );
    assert!(matches!(
        view_as::preview(&ctx, Uuid::now_v7()).await,
        Err(ActionError::NotFound)
    ));
    assert!(matches!(
        view_as::preview(&outsider, TARGET).await,
        Err(ActionError::Denied)
    ));
}

/// The server's answer for one person, as `access()` gives it.
async fn real_access(ctx: &Ctx<'_>, plugin: &str, capability: &str) -> bool {
    let mut tx = ctx.pool.begin().await.unwrap();
    authorize_read(ctx, plugin, capability, &mut tx)
        .await
        .is_ok()
}

fn preview_level(preview: &view_as::Preview, capability: &str) -> roles::Level {
    preview
        .capabilities
        .iter()
        .find(|c| c.capability == capability)
        .unwrap_or_else(|| panic!("{capability} missing from the preview"))
        .level
}

fn preview_available(preview: &view_as::Preview, plugin: &str) -> bool {
    preview
        .plugins
        .iter()
        .find(|p| p.plugin == plugin)
        .unwrap_or_else(|| panic!("{plugin} missing from the preview"))
        .available
}

/// A preview never shows more than `access()` allows: a plugin the company has
/// switched off is shut to everyone, the owner included, and refusing a plugin's
/// view refuses the rest of that plugin. An absent view is not a refusal.
#[sqlx::test(migrations = "../../migrations/core")]
async fn view_as_capabilities_match_real_access(pool: PgPool) {
    use roles::Level::*;
    let ctx = fixture(&pool).await;
    grant_roles(&pool).await;
    let owner_role = add_owner_role(&pool).await;
    sqlx::query(
        "INSERT INTO person_role (id,created_by,person_id,role_id)
         VALUES (gen_random_uuid(),$1,$1,$2)",
    )
    .bind(ACTOR)
    .bind(owner_role)
    .execute(&pool)
    .await
    .unwrap();
    let role = staff_with_plugins(&ctx, &pool).await;
    let staff = |leads_view: Option<roles::Level>, leads_edit: roles::Level| {
        let mut cells = vec![("my_work.view", All), ("leads.edit", leads_edit)];
        if let Some(leads_view) = leads_view {
            cells.push(("leads.view", leads_view));
        }
        role_input(Some(role), "Staff", &cells)
    };
    let target = Ctx {
        pool: &pool,
        session_hash: &[2; 32],
    };
    run::<roles::Save>(&ctx, staff(Some(All), All))
        .await
        .unwrap();
    assert!(real_access(&target, "leads", "leads.edit").await);
    let granted = view_as::preview(&ctx, TARGET).await.unwrap();
    assert_eq!(preview_level(&granted, "leads.edit"), All);
    assert!(preview_available(&granted, "leads"));

    // The company switches Leads off: the owner is refused it too.
    sqlx::query("UPDATE plugin_state SET enabled=false WHERE plugin='leads'")
        .execute(&pool)
        .await
        .unwrap();
    assert!(!real_access(&target, "leads", "leads.edit").await);
    let off = view_as::preview(&ctx, TARGET).await.unwrap();
    assert_eq!(preview_level(&off, "leads.edit"), Off);
    assert_eq!(preview_level(&off, "leads.view"), Off);
    assert_eq!(preview_level(&off, "my_work.view"), All);
    assert!(!preview_available(&off, "leads") && preview_available(&off, "my_work"));
    let owner_off = view_as::preview(&ctx, ACTOR).await.unwrap();
    assert!(owner_off.owner);
    assert_eq!(preview_level(&owner_off, "leads.edit"), Off);
    assert_eq!(preview_level(&owner_off, "leads.view"), Off);
    assert_eq!(preview_level(&owner_off, "admin.roles"), All);
    assert_eq!(preview_level(&owner_off, "my_work.view"), All);

    // Leads back on, but this person's view is refused: the whole plugin is out.
    sqlx::query("UPDATE plugin_state SET enabled=true WHERE plugin='leads'")
        .execute(&pool)
        .await
        .unwrap();
    run::<roles::Save>(&ctx, staff(Some(Off), All))
        .await
        .unwrap();
    assert!(!real_access(&target, "leads", "leads.edit").await);
    let refused = view_as::preview(&ctx, TARGET).await.unwrap();
    assert_eq!(preview_level(&refused, "leads.edit"), Off);
    assert_eq!(preview_level(&refused, "leads.view"), Off);
    assert!(!preview_available(&refused, "leads"));
    let owner_on = view_as::preview(&ctx, ACTOR).await.unwrap();
    assert_eq!(preview_level(&owner_on, "leads.edit"), All);

    // No cell for the view is unset, not refused: the edit grant still stands.
    run::<roles::Save>(&ctx, staff(None, All)).await.unwrap();
    assert!(real_access(&target, "leads", "leads.edit").await);
    let unset = view_as::preview(&ctx, TARGET).await.unwrap();
    assert_eq!(preview_level(&unset, "leads.edit"), All);
    assert_eq!(preview_level(&unset, "leads.view"), Off);
    assert!(!preview_available(&unset, "leads"));
}

fn brand_test_png(width: u32, height: u32) -> Vec<u8> {
    let mut data = Vec::new();
    let mut encoder = png::Encoder::new(&mut data, width, height);
    encoder
        .add_text_chunk("Comment".into(), "untrusted metadata".into())
        .unwrap();
    let mut writer = encoder.write_header().unwrap();
    writer
        .write_image_data(&vec![0; (width * height) as usize])
        .unwrap();
    writer.finish().unwrap();
    data
}

#[sqlx::test(migrations = "../../migrations/core")]
async fn brand_update_validates_persists_isolates_and_audits(pool: PgPool) {
    use brand::{BrandUpdate, LogoUpdate, Update, effective, read};
    let owner = fixture(&pool).await;
    // Give the non-owner staff person admin.settings + admin.roles, but NOT superadmin.
    sqlx::raw_sql(
        "INSERT INTO role_grant (id,created_by,role_id,capability,scope)
         SELECT gen_random_uuid(),created_by,id,c,'all'
         FROM role, unnest(ARRAY['admin.settings','admin.roles']) c;
         INSERT INTO person_role (id,created_by,person_id,role_id)
         SELECT gen_random_uuid(),'00000000-0000-0000-0000-000000000001',
                '00000000-0000-0000-0000-000000000002', id FROM role;",
    )
    .execute(&pool)
    .await
    .unwrap();
    let non_owner = Ctx {
        pool: &pool,
        session_hash: &[2; 32],
    };
    let valid_input = BrandUpdate {
        display_name: "  Northwind Ltd  ".to_owned(),
        accent_colour: "#1D4ED8".to_owned(),
        logo: LogoUpdate::Replace(brand_test_png(16, 16)),
    };

    // Non-owner is refused even with admin.settings and admin.roles.
    assert_eq!(read(&non_owner).await, Err(ActionError::Denied));
    assert_eq!(
        run::<Update>(&non_owner, valid_input.clone()).await,
        Err(ActionError::Denied)
    );

    // Promote ACTOR's role only after checking non-owner refusal: make a dedicated SuperAdmin role for ACTOR.
    let super_role = add_owner_role(&pool).await;
    sqlx::query(
        "INSERT INTO person_role (id,created_by,person_id,role_id)
         VALUES (gen_random_uuid(),$1,$1,$2)",
    )
    .bind(ACTOR)
    .bind(super_role)
    .execute(&pool)
    .await
    .unwrap();
    assert_eq!(read(&non_owner).await, Err(ActionError::Denied));

    // Invalid updates never partially apply or write audit/event rows.
    let invalid_cases = [
        BrandUpdate {
            display_name: "Bad\nName".to_owned(),
            accent_colour: "#1d4ed8".to_owned(),
            logo: LogoUpdate::Replace(brand_test_png(8, 8)),
        },
        BrandUpdate {
            display_name: "e\u{301}".repeat(41),
            accent_colour: "#1d4ed8".to_owned(),
            logo: LogoUpdate::Keep,
        },
        BrandUpdate {
            display_name: "Valid Name".to_owned(),
            accent_colour: "#767676".to_owned(),
            logo: LogoUpdate::Replace(brand_test_png(8, 8)),
        },
        BrandUpdate {
            display_name: "Valid Name".to_owned(),
            accent_colour: "#1d4ed8".to_owned(),
            logo: LogoUpdate::Replace(brand_test_png(2049, 1)),
        },
        BrandUpdate {
            display_name: "Valid Name".to_owned(),
            accent_colour: "#1d4ed8".to_owned(),
            logo: LogoUpdate::Replace(brand_test_png(1, 513)),
        },
        BrandUpdate {
            display_name: "Valid Name".to_owned(),
            accent_colour: "#1d4ed8".to_owned(),
            logo: LogoUpdate::Replace(b"not a png".to_vec()),
        },
    ];
    for invalid in invalid_cases {
        assert_eq!(
            run::<Update>(&owner, invalid).await,
            Err(ActionError::Invalid)
        );
    }
    let counts_before: (i64, i64, i64) = sqlx::query_as(
        "SELECT (SELECT count(*) FROM brand_override),
                (SELECT count(*) FROM event WHERE kind='brand.changed'),
                (SELECT count(*) FROM audit_entry WHERE action='core.brand_update')",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(counts_before, (0, 0, 0));

    // Valid save persists normalized fields, strips PNG metadata, emits event and one audit row.
    run::<Update>(&owner, valid_input).await.unwrap();
    let stored = read(&owner).await.unwrap();
    assert_eq!(stored.display_name.as_deref(), Some("Northwind Ltd"));
    assert_eq!(stored.accent_colour.as_deref(), Some("#1d4ed8"));
    assert!(!stored.logo_removed);
    let stored_png = stored.logo_png.as_ref().unwrap();
    assert!(!stored_png.windows(4).any(|w| w == b"tEXt"));

    let (row_id, events, audits): (Uuid, i64, i64) = sqlx::query_as(
        "SELECT (SELECT id FROM brand_override),
                (SELECT count(*) FROM event WHERE kind='brand.changed' AND payload='{}'),
                (SELECT count(*) FROM audit_entry WHERE actor=$1 AND action='core.brand_update' AND before IS NULL AND after IS NULL)",
    )
    .bind(ACTOR)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!((events, audits), (1, 1));
    let subject: Uuid =
        sqlx::query_scalar("SELECT subject FROM audit_entry WHERE action='core.brand_update'")
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(subject, row_id);

    // LogoUpdate::Keep preserves the stored logo when updating name and colour.
    run::<Update>(
        &owner,
        BrandUpdate {
            display_name: "Northwind Group".to_owned(),
            accent_colour: "#005b50".to_owned(),
            logo: LogoUpdate::Keep,
        },
    )
    .await
    .unwrap();
    let kept = read(&owner).await.unwrap();
    assert_eq!(kept.display_name.as_deref(), Some("Northwind Group"));
    assert_eq!(kept.accent_colour.as_deref(), Some("#005b50"));
    assert_eq!(kept.logo_png.as_deref(), Some(stored_png.as_slice()));
    assert!(!kept.logo_removed);

    // LogoUpdate::Remove clears logo_png and marks logo_removed = true.
    run::<Update>(
        &owner,
        BrandUpdate {
            display_name: "Northwind Group".to_owned(),
            accent_colour: "#005b50".to_owned(),
            logo: LogoUpdate::Remove,
        },
    )
    .await
    .unwrap();
    let removed = read(&owner).await.unwrap();
    assert!(removed.logo_png.is_none());
    assert!(removed.logo_removed);

    // Company isolation: a second company's owner cannot read or overwrite the first company's brand.
    sqlx::raw_sql("DROP INDEX company_single_install")
        .execute(&pool)
        .await
        .unwrap();
    let other_company = Uuid::now_v7();
    let other_owner = Uuid::now_v7();
    let other_hash = [9u8; 32];
    sqlx::query(
        "INSERT INTO company (id,created_by,name,timezone,currency,week_start,country)
         VALUES ($1,$2,'Other Co','UTC','GBP',1,'GB');",
    )
    .bind(other_company)
    .bind(other_owner)
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO person (id,company_id,created_by,name,email,status)
         VALUES ($1,$2,$1,'Other Owner','other-owner@example.invalid','active');",
    )
    .bind(other_owner)
    .bind(other_company)
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO person_role (id,created_by,person_id,role_id) VALUES (gen_random_uuid(),$1,$1,$2);",
    )
    .bind(other_owner)
    .bind(super_role)
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO session (id,created_by,person_id,token_hash,expires_at)
         VALUES (gen_random_uuid(),$1,$1,$2,now()+interval '1 hour');",
    )
    .bind(other_owner)
    .bind(&other_hash[..])
    .execute(&pool)
    .await
    .unwrap();
    let other_ctx = Ctx {
        pool: &pool,
        session_hash: &other_hash,
    };
    assert_eq!(
        read(&other_ctx).await.unwrap(),
        crate::brand::BrandOverride::default()
    );
    run::<Update>(
        &other_ctx,
        BrandUpdate {
            display_name: "Other Brand".to_owned(),
            accent_colour: "#aa3c12".to_owned(),
            logo: LogoUpdate::Keep,
        },
    )
    .await
    .unwrap();
    assert_eq!(
        read(&owner).await.unwrap().display_name.as_deref(),
        Some("Northwind Group")
    );
    assert_eq!(
        effective(&pool, Some(&other_hash))
            .await
            .unwrap()
            .display_name
            .as_deref(),
        Some("Other Brand")
    );
}

#[sqlx::test(migrations = "../../migrations/core")]
async fn brand_update_works_as_deployed_app_role(pool: PgPool) {
    use brand::{BrandUpdate, LogoUpdate, Update, effective, read};
    let _owner = fixture(&pool).await;
    let super_role = add_owner_role(&pool).await;
    let expired_hash = [8u8; 32];
    sqlx::query(
        "INSERT INTO person_role (id,created_by,person_id,role_id)
         VALUES (gen_random_uuid(),$1,$1,$2)",
    )
    .bind(ACTOR)
    .bind(super_role)
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO session (id,created_by,person_id,token_hash,expires_at)
         VALUES (gen_random_uuid(),$1,$1,$2,now()-interval '1 hour')",
    )
    .bind(ACTOR)
    .bind(&expired_hash[..])
    .execute(&pool)
    .await
    .unwrap();
    let app = deployed_app_pool(&pool).await;
    let ctx = Ctx {
        pool: &app,
        session_hash: &[1; 32],
    };
    assert_eq!(
        effective(&app, None).await.unwrap(),
        crate::brand::BrandOverride::default()
    );
    assert_eq!(
        effective(&app, Some(&expired_hash)).await.unwrap(),
        crate::brand::BrandOverride::default()
    );
    assert_eq!(
        read(&ctx).await.unwrap(),
        crate::brand::BrandOverride::default()
    );
    run::<Update>(
        &ctx,
        BrandUpdate {
            display_name: "Deployed Brand".to_owned(),
            accent_colour: "#1d4ed8".to_owned(),
            logo: LogoUpdate::Replace(brand_test_png(10, 10)),
        },
    )
    .await
    .unwrap();
    assert_eq!(
        effective(&app, None).await.unwrap().display_name.as_deref(),
        Some("Deployed Brand")
    );
    assert_eq!(
        effective(&app, Some(&expired_hash))
            .await
            .unwrap()
            .display_name
            .as_deref(),
        Some("Deployed Brand")
    );
    run::<Update>(
        &ctx,
        BrandUpdate {
            display_name: "Deployed Brand Two".to_owned(),
            accent_colour: "#005b50".to_owned(),
            logo: LogoUpdate::Keep,
        },
    )
    .await
    .unwrap();
    assert!(
        effective(&app, Some(&[1; 32]))
            .await
            .unwrap()
            .logo_png
            .is_some()
    );
    run::<Update>(
        &ctx,
        BrandUpdate {
            display_name: "Deployed Brand Two".to_owned(),
            accent_colour: "#005b50".to_owned(),
            logo: LogoUpdate::Remove,
        },
    )
    .await
    .unwrap();
    assert!(
        read(&ctx).await.unwrap().logo_removed,
        "remove should persist as app role"
    );
    for forbidden in [
        "DELETE FROM brand_override",
        "TRUNCATE brand_override",
        "UPDATE brand_override SET company_id = id",
    ] {
        assert!(
            sqlx::raw_sql(forbidden).execute(&app).await.is_err(),
            "{forbidden} must be denied for app role"
        );
    }

    // When more than one company exists, anonymous/expired queries stay unambiguous and expose neither.
    sqlx::raw_sql("DROP INDEX company_single_install")
        .execute(&pool)
        .await
        .unwrap();
    let other_company = Uuid::now_v7();
    let other_owner = Uuid::now_v7();
    let other_hash = [9u8; 32];
    sqlx::query(
        "INSERT INTO company (id,created_by,name,timezone,currency,week_start,country)
         VALUES ($1,$2,'Second Co','UTC','GBP',1,'GB');",
    )
    .bind(other_company)
    .bind(other_owner)
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO person (id,company_id,created_by,name,email,status)
         VALUES ($1,$2,$1,'Second Owner','second@example.invalid','active');",
    )
    .bind(other_owner)
    .bind(other_company)
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO person_role (id,created_by,person_id,role_id)
         VALUES (gen_random_uuid(),$1,$1,$2);",
    )
    .bind(other_owner)
    .bind(super_role)
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO session (id,created_by,person_id,token_hash,expires_at)
         VALUES (gen_random_uuid(),$1,$1,$2,now()+interval '1 hour');",
    )
    .bind(other_owner)
    .bind(&other_hash[..])
    .execute(&pool)
    .await
    .unwrap();
    assert_eq!(
        effective(&app, None).await.unwrap(),
        crate::brand::BrandOverride::default()
    );
    assert_eq!(
        effective(&app, Some(&expired_hash)).await.unwrap(),
        crate::brand::BrandOverride::default()
    );
    assert_eq!(
        effective(&app, Some(&[1; 32]))
            .await
            .unwrap()
            .display_name
            .as_deref(),
        Some("Deployed Brand Two")
    );
    assert_eq!(
        effective(&app, Some(&other_hash)).await.unwrap(),
        crate::brand::BrandOverride::default()
    );
}

#[sqlx::test(migrations = "../../migrations/core")]
async fn people_invite_and_list_isolate_companies_and_report_owner_and_hold_flags(pool: PgPool) {
    let ctx = fixture(&pool).await;
    grant(&pool).await;
    let owner_role = add_owner_role(&pool).await;
    sqlx::query(
        "INSERT INTO person_role (id,created_by,person_id,role_id)
         VALUES (gen_random_uuid(),$1,$1,$2)",
    )
    .bind(ACTOR)
    .bind(owner_role)
    .execute(&pool)
    .await
    .unwrap();

    sqlx::query("DROP INDEX company_single_install")
        .execute(&pool)
        .await
        .unwrap();
    let other_company = Uuid::now_v7();
    let other_admin = Uuid::now_v7();
    let other_hash = [9u8; 32];
    sqlx::query(
        "INSERT INTO company (id,created_by,name,timezone,currency,week_start,country)
         VALUES ($1,$2,'Second Co','UTC','GBP',1,'GB')",
    )
    .bind(other_company)
    .bind(other_admin)
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO person (id,company_id,created_by,name,email,status)
         VALUES ($1,$2,$1,'Other Admin','other-admin@example.invalid','active')",
    )
    .bind(other_admin)
    .bind(other_company)
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO person_role (id,created_by,person_id,role_id)
         VALUES (gen_random_uuid(),$1,$1,$2)",
    )
    .bind(other_admin)
    .bind(owner_role)
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO session (id,created_by,person_id,token_hash,expires_at)
         VALUES (gen_random_uuid(),$1,$1,$2,now()+interval '1 hour')",
    )
    .bind(other_admin)
    .bind(&other_hash[..])
    .execute(&pool)
    .await
    .unwrap();

    let invited = run::<people::Invite>(&ctx, invite("Asha", "asha@example.invalid"))
        .await
        .unwrap();
    let other_ctx = Ctx {
        pool: &pool,
        session_hash: &other_hash,
    };
    let other_invited = run::<people::Invite>(&other_ctx, invite("Bo", "bo@example.invalid"))
        .await
        .unwrap();

    erase::set_hold(
        &ctx,
        erase::HoldInput {
            target: invited,
            hold: true,
            reason: "Pending review".to_owned(),
        },
    )
    .await
    .unwrap();

    let (actor_id, first_rows) = people::list_for_admin(&ctx).await.unwrap();
    assert_eq!(actor_id, ACTOR);
    assert_eq!(first_rows.len(), 3);
    assert!(
        first_rows
            .iter()
            .all(|r| r.id != other_admin && r.id != other_invited)
    );
    let actor_row = first_rows.iter().find(|r| r.id == ACTOR).unwrap();
    assert!(actor_row.is_owner);
    assert!(!actor_row.held);
    let invited_row = first_rows.iter().find(|r| r.id == invited).unwrap();
    assert!(!invited_row.is_owner);
    assert!(invited_row.held);

    let (other_actor_id, other_rows) = people::list_for_admin(&other_ctx).await.unwrap();
    assert_eq!(other_actor_id, other_admin);
    assert_eq!(other_rows.len(), 2);
    assert!(
        other_rows
            .iter()
            .all(|r| r.id == other_admin || r.id == other_invited)
    );
}

/// #123: Confirm removal under #63 and preserve history.
///
/// Demonstrates invite -> #64 role assignment -> deactivation -> confirmed GDPR erasure,
/// verifying refusal boundaries without writes and preservation of append-only event and
/// audit history before and after removal.
#[sqlx::test(migrations = "../../migrations/core")]
async fn confirmed_removal_respects_safeguards_and_preserves_history(pool: PgPool) {
    let ctx = fixture(&pool).await;
    grant(&pool).await;
    grant_roles(&pool).await;
    seal_seed(&pool, ACTOR, STEP_UP_SECRET).await;

    let invited = run::<people::Invite>(&ctx, invite("Asha Rao", "asha@example.invalid"))
        .await
        .unwrap();
    let staff_role = run::<roles::Save>(
        &ctx,
        role_input(None, "Staff", &[("leads.view", roles::Level::Own)]),
    )
    .await
    .unwrap();
    // #64 readiness: invited people are selectable in role assignment.
    run::<roles::Assign>(
        &ctx,
        roles::AssignInput {
            person: invited,
            role: staff_role,
            assigned: true,
        },
    )
    .await
    .unwrap();
    let rows = people::list(&ctx).await.unwrap();
    let asha = rows.iter().find(|r| r.id == invited).unwrap();
    assert_eq!(asha.status, "invited");
    assert_eq!(asha.roles, ["Staff"]);

    // Ordinary deactivation ends access while preserving profile, roles and history.
    run::<Deactivate>(&ctx, invited).await.unwrap();
    let rows = people::list(&ctx).await.unwrap();
    let asha_inactive = rows.iter().find(|r| r.id == invited).unwrap();
    assert_eq!(asha_inactive.status, "inactive");
    assert_eq!(asha_inactive.name, "Asha Rao");
    assert_eq!(asha_inactive.roles, ["Staff"]);

    // Refusal boundaries: wrong confirmation email and active legal hold leave no erasure trace.
    let before_refusals = counts(&pool).await;
    assert_eq!(
        erase_stepped_up(
            &ctx,
            erase_input(invited, "wrong@example.invalid", "Offboarding complete")
        )
        .await,
        Err(ActionError::Confirmation)
    );
    assert_eq!(counts(&pool).await, before_refusals);

    erase::set_hold(
        &ctx,
        erase::HoldInput {
            target: invited,
            hold: true,
            reason: "Tax audit hold".to_owned(),
        },
    )
    .await
    .unwrap();
    let before_held_erase = counts(&pool).await;
    assert_eq!(
        erase_stepped_up(
            &ctx,
            erase_input(invited, "asha@example.invalid", "Offboarding complete")
        )
        .await,
        Err(ActionError::Held)
    );
    assert_eq!(counts(&pool).await, before_held_erase);
    let held_row = people::list(&ctx)
        .await
        .unwrap()
        .into_iter()
        .find(|r| r.id == invited)
        .unwrap();
    assert!(held_row.held);

    // Release hold and clear step-up step so the same test can confirm with a fresh code.
    erase::set_hold(
        &ctx,
        erase::HoldInput {
            target: invited,
            hold: false,
            reason: "Audit closed".to_owned(),
        },
    )
    .await
    .unwrap();
    sqlx::query("UPDATE totp SET last_totp_step=0 WHERE person_id=$1")
        .bind(ACTOR)
        .execute(&pool)
        .await
        .unwrap();

    erase_stepped_up(
        &ctx,
        erase_input(
            invited,
            "asha@example.invalid",
            "Staff member requested erasure",
        ),
    )
    .await
    .unwrap();

    // Erased person is anonymised, hidden from list, and refused by role assignment.
    assert!(
        people::list(&ctx)
            .await
            .unwrap()
            .iter()
            .all(|r| r.id != invited)
    );
    assert_eq!(
        run::<roles::Assign>(
            &ctx,
            roles::AssignInput {
                person: invited,
                role: staff_role,
                assigned: false,
            }
        )
        .await,
        Err(ActionError::NotFound)
    );

    // Append-only event and audit history remain preserved verbatim with opaque UUID references.
    let event_kinds: Vec<String> =
        sqlx::query_scalar("SELECT kind FROM event WHERE subject=$1 ORDER BY id")
            .bind(invited)
            .fetch_all(&pool)
            .await
            .unwrap();
    assert_eq!(
        event_kinds,
        vec![
            "person.invited",
            "person.role_changed",
            "person.deactivated",
            "person.hold_changed",
            "person.hold_changed",
            "person.erased",
        ]
    );
    let audit_actions: Vec<String> =
        sqlx::query_scalar("SELECT action FROM audit_entry WHERE subject=$1 ORDER BY id")
            .bind(invited)
            .fetch_all(&pool)
            .await
            .unwrap();
    assert_eq!(
        audit_actions,
        vec![
            "core.person_invite",
            "core.role_assign",
            "core.person_deactivate",
            "core.person_hold_set",
            "core.person_hold_set",
            "core.person_erase",
        ]
    );
    let (leaked_audit, erasure_reason): (i64, String) = sqlx::query_as(
        "SELECT (SELECT count(*) FROM audit_entry WHERE subject=$1 AND (before IS NOT NULL OR after IS NOT NULL)),
                (SELECT reason FROM person_erasure WHERE person_id=$1)",
    )
    .bind(invited)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(leaked_audit, 0);
    assert_eq!(erasure_reason, "Staff member requested erasure");
}

async fn foreign_person_in_other_company(pool: &PgPool) -> (Uuid, Uuid) {
    sqlx::query("DROP INDEX company_single_install")
        .execute(pool)
        .await
        .unwrap();
    let other_company = Uuid::now_v7();
    let foreign_person = Uuid::now_v7();
    sqlx::query(
        "INSERT INTO company (id,created_by,name,timezone,currency,week_start,country)
         VALUES ($1,$2,'Other Co','UTC','GBP',1,'GB')",
    )
    .bind(other_company)
    .bind(ACTOR)
    .execute(pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO person (id,company_id,created_by,name,email,status)
         VALUES ($1,$2,$3,'Foreign Person','foreign@example.invalid','active')",
    )
    .bind(foreign_person)
    .bind(other_company)
    .bind(ACTOR)
    .execute(pool)
    .await
    .unwrap();
    (other_company, foreign_person)
}

#[sqlx::test(migrations = "../../migrations/core")]
async fn roles_scope_assign_and_member_counts_to_actor_company(pool: PgPool) {
    fixture(&pool).await;
    grant_roles(&pool).await;
    let (_, foreign) = foreign_person_in_other_company(&pool).await;
    let app = as_app(&pool).await;
    let app_ctx = Ctx {
        pool: &app,
        session_hash: &[1; 32],
    };

    let staff = run::<roles::Save>(
        &app_ctx,
        role_input(None, "Staff", &[("leads.view", roles::Level::Own)]),
    )
    .await
    .unwrap();

    // Seed an existing foreign assignment so unassign and list counts are also exercised.
    sqlx::query(
        "INSERT INTO person_role (id,created_by,person_id,role_id)
         VALUES (gen_random_uuid(),$1,$2,$3)",
    )
    .bind(ACTOR)
    .bind(foreign)
    .bind(staff)
    .execute(&pool)
    .await
    .unwrap();

    let before_counts = counts(&pool).await;
    let before_members: i64 =
        sqlx::query_scalar("SELECT count(*) FROM person_role WHERE role_id=$1")
            .bind(staff)
            .fetch_one(&pool)
            .await
            .unwrap();

    // Foreign targets are refused for both assign and unassign without writes, events, or audits.
    for assigned in [true, false] {
        assert_eq!(
            run::<roles::Assign>(
                &app_ctx,
                roles::AssignInput {
                    person: foreign,
                    role: staff,
                    assigned,
                },
            )
            .await,
            Err(ActionError::NotFound)
        );
    }
    assert_eq!(counts(&pool).await, before_counts);
    let after_members: i64 =
        sqlx::query_scalar("SELECT count(*) FROM person_role WHERE role_id=$1")
            .bind(staff)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(after_members, before_members);

    // Same-company assignment succeeds and only same-company members are counted.
    run::<roles::Assign>(
        &app_ctx,
        roles::AssignInput {
            person: TARGET,
            role: staff,
            assigned: true,
        },
    )
    .await
    .unwrap();
    let cards = roles::list(&app_ctx).await.unwrap();
    assert_eq!(cards.iter().find(|c| c.id == staff).unwrap().members, 1);

    run::<roles::Assign>(
        &app_ctx,
        roles::AssignInput {
            person: TARGET,
            role: staff,
            assigned: false,
        },
    )
    .await
    .unwrap();
    let cards = roles::list(&app_ctx).await.unwrap();
    assert_eq!(cards.iter().find(|c| c.id == staff).unwrap().members, 0);
}

#[sqlx::test(migrations = "../../migrations/core")]
async fn groups_scope_membership_and_member_list_to_actor_company(pool: PgPool) {
    fixture(&pool).await;
    grant_roles(&pool).await;
    let (_, foreign) = foreign_person_in_other_company(&pool).await;
    let foreign_group: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "group" (id,created_by,name)
           VALUES (gen_random_uuid(),$1,'Foreign Ops') RETURNING id"#,
    )
    .bind(foreign)
    .fetch_one(&pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO group_member (id,created_by,group_id,person_id)
         VALUES (gen_random_uuid(),$1,$2,$1)",
    )
    .bind(foreign)
    .bind(foreign_group)
    .execute(&pool)
    .await
    .unwrap();

    let app = as_app(&pool).await;
    let app_ctx = Ctx {
        pool: &app,
        session_hash: &[1; 32],
    };

    let ops = make_group(&app_ctx, "Ops").await;
    sqlx::query(
        "INSERT INTO group_member (id,created_by,group_id,person_id)
         VALUES (gen_random_uuid(),$1,$2,$3)",
    )
    .bind(ACTOR)
    .bind(ops)
    .bind(foreign)
    .execute(&pool)
    .await
    .unwrap();

    let before_counts = counts(&pool).await;
    let before_members: i64 =
        sqlx::query_scalar("SELECT count(*) FROM group_member WHERE group_id=$1")
            .bind(ops)
            .fetch_one(&pool)
            .await
            .unwrap();
    let before_foreign_name: String = sqlx::query_scalar(r#"SELECT name FROM "group" WHERE id=$1"#)
        .bind(foreign_group)
        .fetch_one(&pool)
        .await
        .unwrap();

    // Foreign group edits are refused without writes, events, or audits.
    assert_eq!(
        run::<groups::Save>(
            &app_ctx,
            groups::GroupInput {
                id: Some(foreign_group),
                name: "Hijacked Ops".to_owned(),
            },
        )
        .await,
        Err(ActionError::NotFound)
    );
    let after_foreign_name: String = sqlx::query_scalar(r#"SELECT name FROM "group" WHERE id=$1"#)
        .bind(foreign_group)
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(after_foreign_name, before_foreign_name);

    // Foreign person targets and foreign group targets are refused for both add and remove.
    for (group, person) in [
        (ops, foreign),
        (foreign_group, TARGET),
        (foreign_group, foreign),
    ] {
        for member in [true, false] {
            assert_eq!(
                run::<groups::SetMember>(
                    &app_ctx,
                    groups::MemberInput {
                        group,
                        person,
                        member,
                    },
                )
                .await,
                Err(ActionError::NotFound)
            );
        }
    }
    assert_eq!(counts(&pool).await, before_counts);
    let after_members: i64 =
        sqlx::query_scalar("SELECT count(*) FROM group_member WHERE group_id=$1")
            .bind(ops)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(after_members, before_members);

    // Same-company membership succeeds and list/board exclude foreign groups and foreign people.
    run::<groups::SetMember>(
        &app_ctx,
        groups::MemberInput {
            group: ops,
            person: TARGET,
            member: true,
        },
    )
    .await
    .unwrap();
    let rows = groups::list(&app_ctx).await.unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].id, ops);
    let member_ids: Vec<Uuid> = rows[0].members.iter().map(|m| m.id).collect();
    assert_eq!(member_ids, vec![TARGET]);

    let board = groups::board(&app_ctx).await.unwrap();
    assert_eq!(board.groups, rows);
    assert!(!board.groups.iter().any(|g| g.id == foreign_group));
    assert!(!board.people.iter().any(|p| p.id == foreign));
    assert!(board.people.iter().any(|p| p.id == TARGET));

    run::<groups::Save>(
        &app_ctx,
        groups::GroupInput {
            id: Some(ops),
            name: "Operations".to_owned(),
        },
    )
    .await
    .unwrap();

    run::<groups::SetMember>(
        &app_ctx,
        groups::MemberInput {
            group: ops,
            person: TARGET,
            member: false,
        },
    )
    .await
    .unwrap();
    let rows = groups::list(&app_ctx).await.unwrap();
    assert_eq!(rows[0].name, "Operations");
    assert!(rows[0].members.is_empty());
}

#[sqlx::test(migrations = "../../migrations/core")]
async fn view_as_scopes_targets_to_actor_company(pool: PgPool) {
    fixture(&pool).await;
    grant_roles(&pool).await;
    let (_, foreign) = foreign_person_in_other_company(&pool).await;
    let app = as_app(&pool).await;
    let app_ctx = Ctx {
        pool: &app,
        session_hash: &[1; 32],
    };

    let before_counts = counts(&pool).await;
    assert_eq!(
        view_as::preview(&app_ctx, foreign).await,
        Err(ActionError::NotFound)
    );
    assert_eq!(counts(&pool).await, before_counts);

    let same = view_as::preview(&app_ctx, TARGET).await.unwrap();
    assert_eq!(same.person, TARGET);
    let (events, audits): (i64, i64) = sqlx::query_as(
        "SELECT (SELECT count(*) FROM event WHERE kind='person.viewed_as' AND subject=$1),
                (SELECT count(*) FROM audit_entry WHERE action='core.view_as' AND subject=$1)",
    )
    .bind(TARGET)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!((events, audits), (1, 1));
}

#[sqlx::test(migrations = "../../migrations/core")]
async fn set_hold_scopes_targets_to_actor_company(pool: PgPool) {
    fixture(&pool).await;
    grant(&pool).await;
    let (_, foreign) = foreign_person_in_other_company(&pool).await;
    let app = as_app(&pool).await;
    let app_ctx = Ctx {
        pool: &app,
        session_hash: &[1; 32],
    };

    // Seed a foreign hold directly so cross-company release is also tested.
    sqlx::query(
        "INSERT INTO person_hold (id,created_by,person_id,held,reason)
         VALUES (gen_random_uuid(),$1,$2,true,'Existing foreign hold')",
    )
    .bind(ACTOR)
    .bind(foreign)
    .execute(&pool)
    .await
    .unwrap();

    let before_counts = counts(&pool).await;
    let before_holds: i64 =
        sqlx::query_scalar("SELECT count(*) FROM person_hold WHERE person_id=$1")
            .bind(foreign)
            .fetch_one(&pool)
            .await
            .unwrap();

    for hold in [true, false] {
        assert_eq!(
            erase::set_hold(
                &app_ctx,
                erase::HoldInput {
                    target: foreign,
                    hold,
                    reason: "Cross-company attempt".to_owned(),
                },
            )
            .await,
            Err(ActionError::Denied)
        );
    }
    assert_eq!(counts(&pool).await, before_counts);
    let after_holds: i64 =
        sqlx::query_scalar("SELECT count(*) FROM person_hold WHERE person_id=$1")
            .bind(foreign)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(after_holds, before_holds);

    // Same-company hold and release succeed and are audited.
    erase::set_hold(
        &app_ctx,
        erase::HoldInput {
            target: TARGET,
            hold: true,
            reason: "Same-company hold".to_owned(),
        },
    )
    .await
    .unwrap();
    erase::set_hold(
        &app_ctx,
        erase::HoldInput {
            target: TARGET,
            hold: false,
            reason: "Same-company release".to_owned(),
        },
    )
    .await
    .unwrap();
    let (holds, events, audits): (i64, i64, i64) = sqlx::query_as(
        "SELECT (SELECT count(*) FROM person_hold WHERE person_id=$1),
                (SELECT count(*) FROM event WHERE kind='person.hold_changed' AND subject=$1),
                (SELECT count(*) FROM audit_entry WHERE action='core.person_hold_set' AND subject=$1)",
    )
    .bind(TARGET)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!((holds, events, audits), (2, 2, 2));
}

#[sqlx::test(migrations = "../../migrations/core")]
async fn roles_actions_and_board_isolate_companies_and_prevent_escalation(pool: PgPool) {
    use roles::Level::*;
    let admin = fixture(&pool).await;
    grant_roles(&pool).await;
    grant(&pool).await;
    let owner_role = add_owner_role(&pool).await;
    let local_role = run::<roles::Save>(
        &admin,
        role_input(None, "Local Coordinator", &[("my_work.view", All)]),
    )
    .await
    .unwrap();
    let invited = run::<people::Invite>(&admin, invite("Asha Rao", "asha@example.invalid"))
        .await
        .unwrap();
    run::<roles::Assign>(
        &admin,
        roles::AssignInput {
            person: invited,
            role: local_role,
            assigned: true,
        },
    )
    .await
    .unwrap();

    let erased_local = Uuid::now_v7();
    sqlx::query(
        "INSERT INTO person (id,company_id,created_by,name,email,status,anonymized_at)
         SELECT $1,company_id,$2,'Erased person','erased@example.invalid','inactive',now()
         FROM person WHERE id=$2",
    )
    .bind(erased_local)
    .bind(ACTOR)
    .execute(&pool)
    .await
    .unwrap();

    // Second company with its own role, owner role, and member.
    sqlx::raw_sql("DROP INDEX company_single_install")
        .execute(&pool)
        .await
        .unwrap();
    let foreign_company = Uuid::now_v7();
    let foreign_owner = Uuid::now_v7();
    let foreign_staff = Uuid::now_v7();
    let foreign_hash = [9u8; 32];
    sqlx::query(
        "INSERT INTO company (id,created_by,name,timezone,currency,week_start,country)
         VALUES ($1,$2,'Foreign Co','UTC','GBP',1,'GB')",
    )
    .bind(foreign_company)
    .bind(foreign_owner)
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO person (id,company_id,created_by,name,email,status)
         VALUES ($1,$2,$1,'Foreign Owner','foreign-owner@example.invalid','active'),
                ($3,$2,$1,'Foreign Staff','foreign-staff@example.invalid','active')",
    )
    .bind(foreign_owner)
    .bind(foreign_company)
    .bind(foreign_staff)
    .execute(&pool)
    .await
    .unwrap();
    let foreign_owner_role: Uuid = sqlx::query_scalar(
        "INSERT INTO role (id,created_by,name,superadmin)
         VALUES (gen_random_uuid(),$1,'Foreign Owner',true) RETURNING id",
    )
    .bind(foreign_owner)
    .fetch_one(&pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO person_role (id,created_by,person_id,role_id)
         VALUES (gen_random_uuid(),$1,$1,$2)",
    )
    .bind(foreign_owner)
    .bind(foreign_owner_role)
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO session (id,created_by,person_id,token_hash,expires_at)
         VALUES (gen_random_uuid(),$1,$1,$2,now()+interval '1 hour')",
    )
    .bind(foreign_owner)
    .bind(&foreign_hash[..])
    .execute(&pool)
    .await
    .unwrap();
    let foreign_ctx = Ctx {
        pool: &pool,
        session_hash: &foreign_hash,
    };
    let foreign_role = run::<roles::Save>(
        &foreign_ctx,
        role_input(None, "Foreign Secret", &[("admin.people", All)]),
    )
    .await
    .unwrap();
    run::<roles::Assign>(
        &foreign_ctx,
        roles::AssignInput {
            person: foreign_staff,
            role: foreign_role,
            assigned: true,
        },
    )
    .await
    .unwrap();

    // Limited-scope caller (Team, not All) cannot read, edit, or assign roles.
    let team_role = run::<roles::Save>(
        &admin,
        role_input(
            None,
            "Team RolesOnly",
            &[("admin.roles", Team), ("admin.people", All)],
        ),
    )
    .await
    .unwrap();
    run::<roles::Assign>(
        &admin,
        roles::AssignInput {
            person: TARGET,
            role: team_role,
            assigned: true,
        },
    )
    .await
    .unwrap();

    let app = deployed_app_pool(&pool).await;
    let app_admin = Ctx {
        pool: &app,
        session_hash: admin.session_hash,
    };
    let app_target = Ctx {
        pool: &app,
        session_hash: &[2; 32],
    };

    // Board and list return only same-company roles and same-company non-erased people.
    let board = roles::board(&app_admin).await.unwrap();
    let listed = roles::list(&app_admin).await.unwrap();
    assert_eq!(board.roles, listed);
    assert!(
        board
            .roles
            .iter()
            .all(|r| r.name != "Foreign Secret" && r.name != "Foreign Owner")
    );
    assert!(
        board
            .roles
            .iter()
            .any(|r| r.id == local_role && r.members == 1)
    );
    assert!(
        board
            .people
            .iter()
            .any(|p| p.id == invited && p.status == "invited" && p.role_ids == vec![local_role])
    );
    assert!(
        board
            .people
            .iter()
            .all(|p| p.id != erased_local && p.id != foreign_owner && p.id != foreign_staff)
    );

    // Foreign role edits and assignments return NotFound and never leak or mutate foreign rows.
    for foreign in [foreign_role, foreign_owner_role] {
        assert_eq!(
            run::<roles::Save>(&app_admin, role_input(Some(foreign), "Hijacked", &[])).await,
            Err(ActionError::NotFound)
        );
        assert_eq!(
            run::<roles::Assign>(
                &app_admin,
                roles::AssignInput {
                    person: TARGET,
                    role: foreign,
                    assigned: true,
                },
            )
            .await,
            Err(ActionError::NotFound)
        );
    }
    assert_eq!(
        run::<roles::Assign>(
            &app_admin,
            roles::AssignInput {
                person: foreign_staff,
                role: local_role,
                assigned: true,
            },
        )
        .await,
        Err(ActionError::NotFound)
    );
    assert_eq!(
        run::<roles::Assign>(
            &app_admin,
            roles::AssignInput {
                person: erased_local,
                role: local_role,
                assigned: true,
            },
        )
        .await,
        Err(ActionError::NotFound)
    );
    assert_eq!(
        run::<roles::Assign>(
            &app_admin,
            roles::AssignInput {
                person: TARGET,
                role: owner_role,
                assigned: true,
            },
        )
        .await,
        Err(ActionError::Denied)
    );
    assert_eq!(
        run::<roles::Save>(&app_admin, role_input(Some(owner_role), "Owner", &[])).await,
        Err(ActionError::Denied)
    );
    assert_eq!(
        run::<roles::Save>(&app_admin, role_input(None, "Root", &[("superadmin", All)])).await,
        Err(ActionError::Invalid)
    );

    // Team-scope admin.roles caller is refused on read, save, and assign.
    assert_eq!(roles::board(&app_target).await, Err(ActionError::Denied));
    assert_eq!(roles::list(&app_target).await, Err(ActionError::Denied));
    assert_eq!(
        run::<roles::Save>(
            &app_target,
            role_input(None, "Escalate", &[("admin.roles", All)])
        )
        .await,
        Err(ActionError::Denied)
    );
    assert_eq!(
        run::<roles::Assign>(
            &app_target,
            roles::AssignInput {
                person: TARGET,
                role: local_role,
                assigned: true,
            },
        )
        .await,
        Err(ActionError::Denied)
    );

    let (foreign_name, foreign_grants): (String, i64) = sqlx::query_as(
        "SELECT name, (SELECT count(*) FROM role_grant WHERE role_id=$1) FROM role WHERE id=$1",
    )
    .bind(foreign_role)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(
        (foreign_name.as_str(), foreign_grants),
        ("Foreign Secret", 1)
    );
    let target_local_roles: i64 =
        sqlx::query_scalar("SELECT count(*) FROM person_role WHERE person_id=$1 AND role_id=$2")
            .bind(TARGET)
            .bind(local_role)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(target_local_roles, 0);
}

#[sqlx::test(migrations = "../../migrations/core")]
async fn owner_plugin_restriction_survives_role_edits_and_restores_original_grant(pool: PgPool) {
    use role_plugins::{RoleSwitch, SetForRole};
    use roles::Level::*;

    let owner = fixture(&pool).await;
    let owner_role = add_owner_role(&pool).await;
    sqlx::query(
        "INSERT INTO person_role (id,created_by,person_id,role_id)
         VALUES (gen_random_uuid(),$1,$1,$2)",
    )
    .bind(ACTOR)
    .bind(owner_role)
    .execute(&pool)
    .await
    .unwrap();
    enable_plugins(&pool, &["my_work", "leads"]).await;

    // Delegated role admin (TARGET) with admin.roles=all (NOT owner) and a Staff role with leads.view=own.
    let role_admin_role = run::<roles::Save>(
        &owner,
        role_input(None, "Role Admin", &[("admin.roles", All)]),
    )
    .await
    .unwrap();
    run::<roles::Assign>(
        &owner,
        roles::AssignInput {
            person: TARGET,
            role: role_admin_role,
            assigned: true,
        },
    )
    .await
    .unwrap();

    let staff_person = Uuid::now_v7();
    let staff_hash = [8u8; 32];
    sqlx::query(
        "INSERT INTO person (id,company_id,created_by,name,email,status)
         SELECT $1,company_id,$2,'Staff Member','staff-member@example.invalid','active'
         FROM person WHERE id=$2",
    )
    .bind(staff_person)
    .bind(ACTOR)
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO session (id,created_by,person_id,token_hash,expires_at)
         VALUES (gen_random_uuid(),$1,$1,$2,now()+interval '1 hour')",
    )
    .bind(staff_person)
    .bind(&staff_hash[..])
    .execute(&pool)
    .await
    .unwrap();

    let staff_role = run::<roles::Save>(
        &owner,
        role_input(
            None,
            "Sales Rep",
            &[("my_work.view", All), ("leads.view", Own)],
        ),
    )
    .await
    .unwrap();
    run::<roles::Assign>(
        &owner,
        roles::AssignInput {
            person: staff_person,
            role: staff_role,
            assigned: true,
        },
    )
    .await
    .unwrap();

    let unset_role = run::<roles::Save>(
        &owner,
        role_input(None, "Unset Leads Role", &[("my_work.view", All)]),
    )
    .await
    .unwrap();

    let app = deployed_app_pool(&pool).await;
    let app_owner = Ctx {
        pool: &app,
        session_hash: owner.session_hash,
    };
    let app_delegated = Ctx {
        pool: &app,
        session_hash: &[2; 32],
    };
    let app_staff = Ctx {
        pool: &app,
        session_hash: &staff_hash,
    };

    assert!(real_access(&app_staff, "leads", "leads.view").await);

    // 1. Owner restricts leads for Sales Rep (has leads.view=own) and Unset Leads Role (unset).
    for role_id in [staff_role, unset_role] {
        run::<SetForRole>(
            &app_owner,
            RoleSwitch {
                role_id,
                plugin: "leads".into(),
                available: false,
                acknowledged: true,
            },
        )
        .await
        .unwrap();
    }
    assert!(!real_access(&app_staff, "leads", "leads.view").await);

    // 2. Role card / grid must truthfully report leads.view as Off (never duplicate, never Own).
    let cards = roles::list(&app_delegated).await.unwrap();
    let card = cards.iter().find(|c| c.id == staff_role).unwrap();
    let leads_cells: Vec<_> = card
        .grid
        .iter()
        .filter(|c| c.capability == "leads.view")
        .collect();
    assert_eq!(leads_cells.len(), 1);
    assert_eq!(leads_cells[0].level, Off);

    // 3. Delegated admin trying to bypass restriction with leads.view=All or stale Own is refused on both roles.
    for role_id in [staff_role, unset_role] {
        assert_eq!(
            run::<roles::Save>(
                &app_delegated,
                role_input(
                    Some(role_id),
                    "Bypass Attempt",
                    &[("my_work.view", All), ("leads.view", All)],
                ),
            )
            .await,
            Err(ActionError::Denied)
        );
    }
    assert_eq!(
        run::<roles::Save>(
            &app_delegated,
            role_input(
                Some(staff_role),
                "Stale Form",
                &[("my_work.view", All), ("leads.view", Own)],
            ),
        )
        .await,
        Err(ActionError::Denied)
    );
    assert!(!real_access(&app_staff, "leads", "leads.view").await);

    // 4. Rename / unrelated edit (omitting leads.view OR echoing Off) succeeds while preserving restriction AND underlying Own grant.
    run::<roles::Save>(
        &app_delegated,
        role_input(Some(staff_role), "Field Rep", &[("my_work.view", Team)]),
    )
    .await
    .unwrap();
    assert!(!real_access(&app_staff, "leads", "leads.view").await);

    run::<roles::Save>(
        &app_delegated,
        role_input(
            Some(staff_role),
            "Field Rep II",
            &[("my_work.view", All), ("leads.view", Off)],
        ),
    )
    .await
    .unwrap();
    assert!(!real_access(&app_staff, "leads", "leads.view").await);

    // 5. Owner restores leads via SetForRole; the original Own grant becomes effective again!
    run::<SetForRole>(
        &app_owner,
        RoleSwitch {
            role_id: staff_role,
            plugin: "leads".into(),
            available: true,
            acknowledged: false,
        },
    )
    .await
    .unwrap();
    assert!(real_access(&app_staff, "leads", "leads.view").await);
    let mut tx = app_staff.pool.begin().await.unwrap();
    let restored_access = authorize_read(&app_staff, "leads", "leads.view", &mut tx)
        .await
        .unwrap();
    tx.commit().await.unwrap();
    assert!(restored_access.scope == Scope::Own);
}

#[sqlx::test]
async fn upgrade_preserves_legacy_plugin_view_denies_without_matching_grant(pool: PgPool) {
    use role_plugins::{RoleSwitch, SetForRole};
    use roles::Level::*;

    let migrations_dir =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../migrations/core");
    let mut files: Vec<std::path::PathBuf> = std::fs::read_dir(&migrations_dir)
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .filter(|path| path.extension().is_some_and(|ext| ext == "sql"))
        .collect();
    files.sort();

    // Apply pre-0019 schema (0001..0018).
    for path in files
        .iter()
        .filter(|p| p.file_name().unwrap().to_str().unwrap() < "0019_")
    {
        let sql = std::fs::read_to_string(path).unwrap();
        sqlx::raw_sql(sqlx::AssertSqlSafe(sql))
            .execute(&pool)
            .await
            .unwrap();
    }

    let owner = fixture(&pool).await;
    let owner_role = add_owner_role(&pool).await;
    sqlx::query(
        "INSERT INTO person_role (id,created_by,person_id,role_id)
         VALUES (gen_random_uuid(),$1,$1,$2)",
    )
    .bind(ACTOR)
    .bind(owner_role)
    .execute(&pool)
    .await
    .unwrap();
    enable_plugins(&pool, &["my_work", "leads"]).await;

    let delegated_role: Uuid = sqlx::query_scalar(
        "INSERT INTO role (id,created_by,name) VALUES (gen_random_uuid(),$1,'Delegated') RETURNING id",
    )
    .bind(ACTOR)
    .fetch_one(&pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO role_grant (id,created_by,role_id,capability,scope)
         VALUES (gen_random_uuid(),$1,$2,'admin.roles','all')",
    )
    .bind(ACTOR)
    .bind(delegated_role)
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO person_role (id,created_by,person_id,role_id)
         VALUES (gen_random_uuid(),$1,$2,$3)",
    )
    .bind(ACTOR)
    .bind(TARGET)
    .bind(delegated_role)
    .execute(&pool)
    .await
    .unwrap();

    // Staff member holds two roles:
    // 1. Restricted Role: NO leads.view grant, pre-upgrade leads.view deny + non-plugin leads.edit deny.
    // 2. Inherited Role: grants leads.view=all (inherited access if Restricted Role's deny is dropped).
    let staff_person = Uuid::now_v7();
    let staff_hash = [10u8; 32];
    sqlx::query(
        "INSERT INTO person (id,company_id,created_by,name,email,status)
         SELECT $1,company_id,$2,'Legacy Staff','legacy-staff@example.invalid','active'
         FROM person WHERE id=$2",
    )
    .bind(staff_person)
    .bind(ACTOR)
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO session (id,created_by,person_id,token_hash,expires_at)
         VALUES (gen_random_uuid(),$1,$1,$2,now()+interval '1 hour')",
    )
    .bind(staff_person)
    .bind(&staff_hash[..])
    .execute(&pool)
    .await
    .unwrap();

    let restricted_role: Uuid = sqlx::query_scalar(
        "INSERT INTO role (id,created_by,name) VALUES (gen_random_uuid(),$1,'Restricted Legacy') RETURNING id",
    )
    .bind(ACTOR)
    .fetch_one(&pool)
    .await
    .unwrap();
    let inherited_role: Uuid = sqlx::query_scalar(
        "INSERT INTO role (id,created_by,name) VALUES (gen_random_uuid(),$1,'Inherited Leads') RETURNING id",
    )
    .bind(ACTOR)
    .fetch_one(&pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO role_grant (id,created_by,role_id,capability,scope)
         VALUES (gen_random_uuid(),$1,$2,'leads.view','all')",
    )
    .bind(ACTOR)
    .bind(inherited_role)
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO role_deny (id,created_by,role_id,capability)
         VALUES (gen_random_uuid(),$1,$2,'leads.view'),
                (gen_random_uuid(),$1,$2,'leads.edit')",
    )
    .bind(ACTOR)
    .bind(restricted_role)
    .execute(&pool)
    .await
    .unwrap();
    for role_id in [restricted_role, inherited_role] {
        sqlx::query(
            "INSERT INTO person_role (id,created_by,person_id,role_id)
             VALUES (gen_random_uuid(),$1,$2,$3)",
        )
        .bind(ACTOR)
        .bind(staff_person)
        .bind(role_id)
        .execute(&pool)
        .await
        .unwrap();
    }

    // Apply 0019 + 0020 in-place upgrade migrations.
    for path in files
        .iter()
        .filter(|p| p.file_name().unwrap().to_str().unwrap() >= "0019_")
    {
        let sql = std::fs::read_to_string(path).unwrap();
        sqlx::raw_sql(sqlx::AssertSqlSafe(sql))
            .execute(&pool)
            .await
            .unwrap();
    }

    let app = deployed_app_pool(&pool).await;
    let app_owner = Ctx {
        pool: &app,
        session_hash: owner.session_hash,
    };
    let app_delegated = Ctx {
        pool: &app,
        session_hash: &[2; 32],
    };
    let app_staff = Ctx {
        pool: &app,
        session_hash: &staff_hash,
    };

    assert!(!real_access(&app_staff, "leads", "leads.view").await);

    // Ambiguous legacy plugin-view deny is owner-restricted; legacy non-plugin deny remains editable.
    let cards = roles::list(&app_delegated).await.unwrap();
    let card = cards.iter().find(|c| c.id == restricted_role).unwrap();
    assert_eq!(card.owner_restricted, vec!["leads.view"]);
    assert!(card.grid.contains(&roles::Cell {
        capability: "leads.edit".to_owned(),
        level: Off,
    }));

    // Omitting leads.view (and clearing leads.edit) preserves the legacy leads.view deny and keeps inherited access blocked.
    run::<roles::Save>(
        &app_delegated,
        role_input(
            Some(restricted_role),
            "Renamed Legacy",
            &[("my_work.view", All)],
        ),
    )
    .await
    .unwrap();
    assert!(!real_access(&app_staff, "leads", "leads.view").await);
    let updated_cards = roles::list(&app_delegated).await.unwrap();
    let updated = updated_cards
        .iter()
        .find(|c| c.id == restricted_role)
        .unwrap();
    assert!(!updated.grid.iter().any(|c| c.capability == "leads.edit"));
    assert_eq!(updated.owner_restricted, vec!["leads.view"]);

    // Delegated role admin still cannot clear or raise leads.view via Save.
    assert_eq!(
        run::<roles::Save>(
            &app_delegated,
            role_input(
                Some(restricted_role),
                "Renamed Legacy",
                &[("leads.view", All)],
            ),
        )
        .await,
        Err(ActionError::Denied)
    );
    assert!(!real_access(&app_staff, "leads", "leads.view").await);

    // Explicit owner restore lifts the legacy restriction and exposes inherited access.
    run::<SetForRole>(
        &app_owner,
        RoleSwitch {
            role_id: restricted_role,
            plugin: "leads".into(),
            available: true,
            acknowledged: false,
        },
    )
    .await
    .unwrap();
    assert!(real_access(&app_staff, "leads", "leads.view").await);

    // A new grid edit setting leads.view=Off remains editable via Save.
    run::<roles::Save>(
        &app_delegated,
        role_input(
            Some(restricted_role),
            "Renamed Legacy",
            &[("my_work.view", All), ("leads.view", Off)],
        ),
    )
    .await
    .unwrap();
    assert!(!real_access(&app_staff, "leads", "leads.view").await);
    let post_grid_cards = roles::list(&app_delegated).await.unwrap();
    assert!(
        post_grid_cards
            .iter()
            .find(|c| c.id == restricted_role)
            .unwrap()
            .owner_restricted
            .is_empty()
    );
    run::<roles::Save>(
        &app_delegated,
        role_input(
            Some(restricted_role),
            "Renamed Legacy",
            &[("my_work.view", All)],
        ),
    )
    .await
    .unwrap();
    assert!(real_access(&app_staff, "leads", "leads.view").await);
}
