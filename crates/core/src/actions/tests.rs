use super::*;

const ACTOR: Uuid = Uuid::from_u128(1);
const TARGET: Uuid = Uuid::from_u128(2);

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
                '00000000-0000-0000-0000-000000000002','whatsapp_marketing','web_form');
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

    erase::erase(&ctx, TARGET).await.unwrap();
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
         FROM consent WHERE purpose='whatsapp_marketing'",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert!(consent_person.is_none());
    assert!(consent_withdrawn.is_some());
    assert!(consent_anonymized.is_some());

    let (event_creator, event_subject, payload, error): (Uuid, Uuid, String, Option<String>) =
        sqlx::query_as(
            "SELECT created_by,subject,payload::text,error FROM event WHERE kind='lead.created'",
        )
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(
        (event_creator, event_subject),
        (reset::SYSTEM, reset::SYSTEM)
    );
    assert_eq!(payload, "{}");
    assert!(error.is_none());
    let (reset_creator, reset_subject, reset_payload, reset_error): (
        Uuid,
        Uuid,
        String,
        Option<String>,
    ) = sqlx::query_as(
        "SELECT created_by,subject,payload::text,error
         FROM event WHERE kind='password.requested'",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(
        (reset_creator, reset_subject),
        (reset::SYSTEM, reset::SYSTEM)
    );
    assert_eq!(reset_payload, "{}");
    assert!(reset_error.is_none());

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

    assert_eq!(erase::erase(&ctx, TARGET).await, Err(ActionError::Denied));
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
    assert_eq!(erase::erase(&ctx, TARGET).await, Err(ActionError::Denied));
    grant(&pool).await;
    assert_eq!(erase::erase(&ctx, ACTOR).await, Err(ActionError::Denied));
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
    assert_eq!(erase::erase(&ctx, TARGET).await, Err(ActionError::Denied));
    let audits: i64 =
        sqlx::query_scalar("SELECT count(*) FROM audit_entry WHERE action='core.person_erase'")
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(audits, 0);
}

#[sqlx::test(migrations = "../../migrations/core")]
async fn retention_rules_save_update_list_and_audit(pool: PgPool) {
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
            data_type: "sessions".to_owned(),
            retention_days: 90,
            enabled: true,
        },
    )
    .await
    .unwrap();
    let initial = retention::list(&ctx).await.unwrap();
    assert_eq!(initial.len(), 1);
    assert_eq!(initial[0].data_type, "sessions");
    assert_eq!(initial[0].retention_days, 90);
    assert!(initial[0].enabled);

    retention::save(
        &ctx,
        retention::RetentionInput {
            data_type: "sessions".to_owned(),
            retention_days: 30,
            enabled: false,
        },
    )
    .await
    .unwrap();
    let updated = retention::list(&ctx).await.unwrap();
    assert_eq!(updated.len(), 1);
    assert_eq!(updated[0].retention_days, 30);
    assert!(!updated[0].enabled);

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
                data_type: "sessions".to_owned(),
                retention_days: 30,
                enabled: true,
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
                data_type: "Session Data".to_owned(),
                retention_days: 30,
                enabled: true,
            },
        )
        .await,
        Err(ActionError::Invalid)
    );
    assert_eq!(
        retention::save(
            &ctx,
            retention::RetentionInput {
                data_type: "sessions".to_owned(),
                retention_days: 0,
                enabled: true,
            },
        )
        .await,
        Err(ActionError::Invalid)
    );
    let (rules, events, audits): (i64, i64, i64) = sqlx::query_as(
        "SELECT (SELECT count(*) FROM retention_rule),
                (SELECT count(*) FROM event WHERE kind='retention.changed'),
                (SELECT count(*) FROM audit_entry WHERE action='core.retention_save')",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!((rules, events, audits), (0, 0, 0));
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
         VALUES (gen_random_uuid(),$1,'staff_records',90,true)",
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
        retention_data_type: Some("staff_records".to_owned()),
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
        Some("staff_records")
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
            retention_data_type: Some("staff_records".to_owned()),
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
        dispatch::<Erase>(&pool, Authority::Install(ACTOR), TARGET).await,
        Err(ActionError::Denied)
    );
    assert_eq!(
        dispatch::<Erase>(&pool, Authority::ResetSystem, TARGET).await,
        Err(ActionError::Denied)
    );
    assert_eq!(
        dispatch::<Erase>(&pool, Authority::Credentials(ACTOR), TARGET).await,
        Err(ActionError::Denied)
    );
    assert_eq!(
        dispatch::<Erase>(&pool, Authority::Revoke(&[7; 32]), TARGET).await,
        Err(ActionError::Denied)
    );
    assert_eq!(counts(&pool).await, before);
}
