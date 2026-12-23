use super::*;
use crate::actions::deliveries::{self, ClaimInput, FanOutInput};
use serde::Deserialize;
use serde_json::json;

const CO1: Uuid = Uuid::from_u128(0x0190_0000_0000_7000_8000_0000_0002_0101);
const CO2: Uuid = Uuid::from_u128(0x0190_0000_0000_7000_8000_0000_0002_0202);

const USER_ALL: Uuid = Uuid::from_u128(0x0190_0000_0000_7000_8000_0000_0002_1101);
const USER_TEAM: Uuid = Uuid::from_u128(0x0190_0000_0000_7000_8000_0000_0002_1102);
const USER_OWN: Uuid = Uuid::from_u128(0x0190_0000_0000_7000_8000_0000_0002_1103);
const USER_EDIT_ONLY: Uuid = Uuid::from_u128(0x0190_0000_0000_7000_8000_0000_0002_1104);
const USER_CO2: Uuid = Uuid::from_u128(0x0190_0000_0000_7000_8000_0000_0002_2201);

const TOK_ALL: [u8; 32] = [0x41; 32];
const TOK_TEAM: [u8; 32] = [0x42; 32];
const TOK_OWN: [u8; 32] = [0x43; 32];
const TOK_EDIT_ONLY: [u8; 32] = [0x44; 32];
const TOK_CO2: [u8; 32] = [0x45; 32];

async fn seed(pool: &PgPool) {
    sqlx::raw_sql("DROP INDEX company_single_install")
        .execute(pool)
        .await
        .unwrap();

    for (company_id, actor_id, name) in [(CO1, USER_ALL, "One Co"), (CO2, USER_CO2, "Two Co")] {
        sqlx::query(
            "INSERT INTO company (id,created_by,name,timezone,currency,week_start,country)
             VALUES ($1,$2,$3,'UTC','GBP',1,'GB')",
        )
        .bind(company_id)
        .bind(actor_id)
        .bind(name)
        .execute(pool)
        .await
        .unwrap();
    }

    for (person_id, company_id, email, token) in [
        (USER_ALL, CO1, "all@example.invalid", &TOK_ALL),
        (USER_TEAM, CO1, "team@example.invalid", &TOK_TEAM),
        (USER_OWN, CO1, "own@example.invalid", &TOK_OWN),
        (
            USER_EDIT_ONLY,
            CO1,
            "edit-only@example.invalid",
            &TOK_EDIT_ONLY,
        ),
        (USER_CO2, CO2, "co2@example.invalid", &TOK_CO2),
    ] {
        sqlx::query(
            "INSERT INTO person (id,company_id,created_by,name,email,status)
             VALUES ($1,$2,$1,'Synthetic User',$3,'active')",
        )
        .bind(person_id)
        .bind(company_id)
        .bind(email)
        .execute(pool)
        .await
        .unwrap();

        sqlx::query(
            "INSERT INTO session (id,created_by,person_id,token_hash,expires_at)
             VALUES (gen_random_uuid(),$1,$1,$2,now()+interval '1 hour')",
        )
        .bind(person_id)
        .bind(&token[..])
        .execute(pool)
        .await
        .unwrap();

        sqlx::query(
            "INSERT INTO person_grant (id,created_by,person_id,capability,scope)
             VALUES (gen_random_uuid(),$1,$1,'my_work.view','all')",
        )
        .bind(person_id)
        .execute(pool)
        .await
        .unwrap();
    }

    sqlx::query(
        "INSERT INTO plugin_state (id,created_by,plugin,enabled)
         VALUES (gen_random_uuid(),$1,'my_work',true),
                (gen_random_uuid(),$1,'projects',true),
                (gen_random_uuid(),$1,'leads',true)",
    )
    .bind(USER_ALL)
    .execute(pool)
    .await
    .unwrap();

    for (person_id, capability, scope) in [
        (USER_ALL, "projects.view", "all"),
        (USER_TEAM, "projects.view", "team"),
        (USER_OWN, "projects.view", "own"),
        (USER_EDIT_ONLY, "projects.edit", "all"),
        (USER_CO2, "projects.view", "all"),
    ] {
        sqlx::query(
            "INSERT INTO person_grant (id,created_by,person_id,capability,scope)
             VALUES (gen_random_uuid(),$1,$1,$2,$3)",
        )
        .bind(person_id)
        .bind(capability)
        .bind(scope)
        .execute(pool)
        .await
        .unwrap();
    }
}

async fn check_projects_view_all(pool: &PgPool, token: &[u8; 32]) -> Result<Uuid, ActionError> {
    let ctx = Ctx {
        pool,
        session_hash: token,
    };
    let mut tx = pool.begin().await?;
    let access = authorize_read(&ctx, "my_work", "my_work.view", &mut tx).await?;
    let company_id = access.verify_projects_view_all(&mut tx).await?;
    tx.commit().await?;
    Ok(company_id)
}

#[derive(Deserialize)]
struct EmptyInput;

impl Validate for EmptyInput {
    fn validate(&self) -> Result<(), ActionError> {
        Ok(())
    }
}

struct SessionActionProbe;

impl Action for SessionActionProbe {
    const NAME: &'static str = "my_work.projects_view_all_probe";
    const CAPABILITY: &'static str = "my_work.view";
    const AUTHORITY: AuthorityKind = AuthorityKind::Session;
    const CHANGES_ACCESS: bool = false;
    type Input = EmptyInput;
    type Output = Uuid;

    async fn authorize(
        access: &Access,
        _: &EmptyInput,
        tx: &mut Tx<'_>,
    ) -> Result<Scope, ActionError> {
        access.verify_projects_view_all(tx).await?;
        Ok(access.scope)
    }

    async fn execute(
        access: &Access,
        _: EmptyInput,
        tx: &mut Tx<'_>,
    ) -> Result<(Uuid, Vec<Event>), ActionError> {
        let company_id = access.verify_projects_view_all(tx).await?;
        Ok((company_id, vec![]))
    }
}

macro_rules! non_session_probe {
    ($name:ident, $action_name:expr, $cap:expr, $auth:expr, $scope:expr) => {
        struct $name;

        impl Action for $name {
            const NAME: &'static str = $action_name;
            const CAPABILITY: &'static str = $cap;
            const AUTHORITY: AuthorityKind = $auth;
            const CHANGES_ACCESS: bool = false;
            type Input = EmptyInput;
            type Output = Uuid;

            async fn authorize(
                _: &Access,
                _: &EmptyInput,
                _: &mut Tx<'_>,
            ) -> Result<Scope, ActionError> {
                Ok($scope)
            }

            async fn execute(
                access: &Access,
                _: EmptyInput,
                tx: &mut Tx<'_>,
            ) -> Result<(Uuid, Vec<Event>), ActionError> {
                let company_id = access.verify_projects_view_all(tx).await?;
                Ok((company_id, vec![]))
            }
        }
    };
}

non_session_probe!(
    EventWorkerProbe,
    "core.event_worker_projects_probe",
    "core",
    AuthorityKind::EventWorker,
    Scope::All
);
non_session_probe!(
    ResetSystemProbe,
    "core.reset_system_projects_probe",
    "core",
    AuthorityKind::ResetSystem,
    Scope::All
);
non_session_probe!(
    ConsumerProbe,
    "leads.consumer_projects_probe",
    "leads.edit",
    AuthorityKind::EventConsumer,
    Scope::All
);
non_session_probe!(
    SelfSessionProbe,
    "core.self_session_projects_probe",
    "self",
    AuthorityKind::SelfSession,
    Scope::Own
);
non_session_probe!(
    InstallProbe,
    "core.install_projects_probe",
    "install",
    AuthorityKind::Install,
    Scope::All
);
non_session_probe!(
    ResetVerifiedProbe,
    "core.reset_verified_projects_probe",
    "reset",
    AuthorityKind::ResetVerified,
    Scope::Own
);
non_session_probe!(
    CredentialsProbe,
    "core.credentials_projects_probe",
    "credentials",
    AuthorityKind::Credentials,
    Scope::Own
);
non_session_probe!(
    RevokeProbe,
    "core.revoke_projects_probe",
    "revoke",
    AuthorityKind::Revoke,
    Scope::Own
);

#[sqlx::test(migrations = "../../migrations/core")]
async fn verify_projects_view_all_succeeds_for_all_grant_sources_under_deployed_grants(
    pool: PgPool,
) {
    seed(&pool).await;
    let app = super::as_app(&pool).await;

    // Personal grant (`all`) returns the caller's verified company ID.
    assert_eq!(check_projects_view_all(&app, &TOK_ALL).await, Ok(CO1));
    assert_eq!(check_projects_view_all(&app, &TOK_CO2).await, Ok(CO2));

    // Action dispatch with AuthorityKind::Session works under deployed grants.
    let ctx = Ctx {
        pool: &app,
        session_hash: &TOK_ALL,
    };
    assert_eq!(run::<SessionActionProbe>(&ctx, EmptyInput).await, Ok(CO1));

    // Lower primary scope (`my_work.view = own`) does not block `projects.view = all` and does not escalate `access.scope`.
    sqlx::query(
        "UPDATE person_grant SET scope='own' WHERE person_id=$1 AND capability='my_work.view'",
    )
    .bind(USER_ALL)
    .execute(&pool)
    .await
    .unwrap();
    let mut tx = app.begin().await.unwrap();
    let own_primary = authorize_read(&ctx, "my_work", "my_work.view", &mut tx)
        .await
        .unwrap();
    assert!(own_primary.scope == Scope::Own);
    assert_eq!(own_primary.verify_projects_view_all(&mut tx).await, Ok(CO1));
    assert!(own_primary.scope == Scope::Own);
    tx.rollback().await.unwrap();

    // Role grant (`all`) succeeds when personal grant is absent.
    sqlx::query("DELETE FROM person_grant WHERE person_id=$1 AND capability='projects.view'")
        .bind(USER_ALL)
        .execute(&pool)
        .await
        .unwrap();
    let role_id = Uuid::now_v7();
    sqlx::query("INSERT INTO role (id,created_by,name) VALUES ($1,$2,'Project Readers')")
        .bind(role_id)
        .bind(USER_ALL)
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query(
        "INSERT INTO role_grant (id,created_by,role_id,capability,scope) VALUES (gen_random_uuid(),$1,$2,'projects.view','all')",
    )
    .bind(USER_ALL)
    .bind(role_id)
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO person_role (id,created_by,person_id,role_id) VALUES (gen_random_uuid(),$1,$1,$2)",
    )
    .bind(USER_ALL)
    .bind(role_id)
    .execute(&pool)
    .await
    .unwrap();
    assert_eq!(check_projects_view_all(&app, &TOK_ALL).await, Ok(CO1));

    // Group grant (`all`) succeeds without role or personal grant.
    sqlx::query("DELETE FROM role_grant WHERE role_id=$1")
        .bind(role_id)
        .execute(&pool)
        .await
        .unwrap();
    let group_id = Uuid::now_v7();
    sqlx::query(r#"INSERT INTO "group" (id,created_by,name) VALUES ($1,$2,'View All Group')"#)
        .bind(group_id)
        .bind(USER_ALL)
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query(
        "INSERT INTO group_grant (id,created_by,group_id,capability,scope) VALUES (gen_random_uuid(),$1,$2,'projects.view','all')",
    )
    .bind(USER_ALL)
    .bind(group_id)
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO group_member (id,created_by,group_id,person_id) VALUES (gen_random_uuid(),$1,$2,$1)",
    )
    .bind(USER_ALL)
    .bind(group_id)
    .execute(&pool)
    .await
    .unwrap();
    assert_eq!(check_projects_view_all(&app, &TOK_ALL).await, Ok(CO1));

    // Superadmin role succeeds without explicit `projects.view` grants.
    sqlx::query("DELETE FROM group_grant WHERE group_id=$1")
        .bind(group_id)
        .execute(&pool)
        .await
        .unwrap();
    let owner_role_id = Uuid::now_v7();
    sqlx::query("INSERT INTO role (id,created_by,name,superadmin) VALUES ($1,$2,'Owner',true)")
        .bind(owner_role_id)
        .bind(USER_ALL)
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query(
        "INSERT INTO person_role (id,created_by,person_id,role_id) VALUES (gen_random_uuid(),$1,$1,$2)",
    )
    .bind(USER_ALL)
    .bind(owner_role_id)
    .execute(&pool)
    .await
    .unwrap();
    assert_eq!(check_projects_view_all(&app, &TOK_ALL).await, Ok(CO1));
}

#[sqlx::test(migrations = "../../migrations/core")]
async fn verify_projects_view_all_refuses_own_team_missing_and_explicit_deny(pool: PgPool) {
    seed(&pool).await;
    let app = super::as_app(&pool).await;

    // `own`, `team`, and missing `projects.view` (even with `projects.edit = all`) are refused.
    assert_eq!(
        check_projects_view_all(&app, &TOK_OWN).await,
        Err(ActionError::Denied)
    );
    assert_eq!(
        check_projects_view_all(&app, &TOK_TEAM).await,
        Err(ActionError::Denied)
    );
    assert_eq!(
        check_projects_view_all(&app, &TOK_EDIT_ONLY).await,
        Err(ActionError::Denied)
    );

    // Role and group grants at `own` or `team` are also refused.
    let role_id = Uuid::now_v7();
    sqlx::query("INSERT INTO role (id,created_by,name) VALUES ($1,$2,'Limited')")
        .bind(role_id)
        .bind(USER_EDIT_ONLY)
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query(
        "INSERT INTO person_role (id,created_by,person_id,role_id) VALUES (gen_random_uuid(),$1,$1,$2)",
    )
    .bind(USER_EDIT_ONLY)
    .bind(role_id)
    .execute(&pool)
    .await
    .unwrap();
    for scope in ["own", "team"] {
        sqlx::query(
            "INSERT INTO role_grant (id,created_by,role_id,capability,scope) VALUES (gen_random_uuid(),$1,$2,'projects.view',$3)
             ON CONFLICT (role_id, capability) DO UPDATE SET scope = EXCLUDED.scope",
        )
        .bind(USER_EDIT_ONLY)
        .bind(role_id)
        .bind(scope)
        .execute(&pool)
        .await
        .unwrap();
        assert_eq!(
            check_projects_view_all(&app, &TOK_EDIT_ONLY).await,
            Err(ActionError::Denied)
        );
    }

    // Explicit `role_deny` overrides role, group, and personal `all` grants.
    let group_id = Uuid::now_v7();
    sqlx::query(r#"INSERT INTO "group" (id,created_by,name) VALUES ($1,$2,'All Group')"#)
        .bind(group_id)
        .bind(USER_ALL)
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query(
        "INSERT INTO group_grant (id,created_by,group_id,capability,scope) VALUES (gen_random_uuid(),$1,$2,'projects.view','all')",
    )
    .bind(USER_ALL)
    .bind(group_id)
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO group_member (id,created_by,group_id,person_id) VALUES (gen_random_uuid(),$1,$2,$1)",
    )
    .bind(USER_ALL)
    .bind(group_id)
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO person_role (id,created_by,person_id,role_id) VALUES (gen_random_uuid(),$1,$1,$2)",
    )
    .bind(USER_ALL)
    .bind(role_id)
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO role_deny (id,created_by,role_id,capability,source) VALUES (gen_random_uuid(),$1,$2,'projects.view','owner_switch')",
    )
    .bind(USER_ALL)
    .bind(role_id)
    .execute(&pool)
    .await
    .unwrap();
    assert_eq!(
        check_projects_view_all(&app, &TOK_ALL).await,
        Err(ActionError::Denied)
    );

    // Explicit `off` in `person_grant` or `group_grant` also overrides `all`.
    sqlx::query("DELETE FROM role_deny WHERE role_id=$1")
        .bind(role_id)
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query(
        "UPDATE group_grant SET scope='off' WHERE group_id=$1 AND capability='projects.view'",
    )
    .bind(group_id)
    .execute(&pool)
    .await
    .unwrap();
    assert_eq!(
        check_projects_view_all(&app, &TOK_ALL).await,
        Err(ActionError::Denied)
    );

    sqlx::query("DELETE FROM group_grant WHERE group_id=$1")
        .bind(group_id)
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query(
        "UPDATE person_grant SET scope='off' WHERE person_id=$1 AND capability='projects.view'",
    )
    .bind(USER_ALL)
    .execute(&pool)
    .await
    .unwrap();
    assert_eq!(
        check_projects_view_all(&app, &TOK_ALL).await,
        Err(ActionError::Denied)
    );
}

#[sqlx::test(migrations = "../../migrations/core")]
async fn verify_projects_view_all_refuses_live_revocation_disabled_plugin_and_non_session_authorities(
    pool: PgPool,
) {
    seed(&pool).await;
    let app = super::as_app(&pool).await;
    let ctx_all = Ctx {
        pool: &app,
        session_hash: &TOK_ALL,
    };

    // Non-session and worker authorities are refused even when USER_ALL holds `projects.view = all`
    // and an active session.
    assert_eq!(
        dispatch::<EventWorkerProbe>(&app, Authority::EventWorker, EmptyInput).await,
        Err(ActionError::Denied)
    );
    assert_eq!(
        dispatch::<ResetSystemProbe>(&app, Authority::ResetSystem, EmptyInput).await,
        Err(ActionError::Denied)
    );
    assert_eq!(
        dispatch::<SelfSessionProbe>(&app, Authority::Session(&ctx_all), EmptyInput).await,
        Err(ActionError::Denied)
    );
    assert_eq!(
        dispatch::<InstallProbe>(&app, Authority::Install(USER_ALL), EmptyInput).await,
        Err(ActionError::Denied)
    );
    assert_eq!(
        dispatch::<ResetVerifiedProbe>(&app, Authority::ResetVerified(USER_ALL), EmptyInput).await,
        Err(ActionError::Denied)
    );
    assert_eq!(
        dispatch::<CredentialsProbe>(&app, Authority::Credentials(USER_ALL), EmptyInput).await,
        Err(ActionError::Denied)
    );
    assert_eq!(
        dispatch::<RevokeProbe>(&app, Authority::Revoke(&TOK_ALL), EmptyInput).await,
        Err(ActionError::Denied)
    );

    sqlx::query(
        "INSERT INTO event (id,created_by,kind,subject,payload)
         VALUES (gen_random_uuid(),$1,'whatsapp.message_received',$2,$3)",
    )
    .bind(USER_ALL)
    .bind(Uuid::now_v7())
    .bind(json!({}))
    .execute(&pool)
    .await
    .unwrap();
    deliveries::fan_out(
        &app,
        FanOutInput {
            company_id: CO1,
            limit: None,
        },
    )
    .await
    .unwrap();
    let claimed = deliveries::claim(
        &app,
        ClaimInput {
            company_id: CO1,
            subscribers: Some(vec!["leads".into()]),
            limit: Some(10),
            lease_ttl_ms: Some(60_000),
        },
    )
    .await
    .unwrap();
    assert_eq!(claimed.len(), 1);
    assert_eq!(
        run_consumer::<ConsumerProbe>(&app, &claimed[0].lease(), EmptyInput).await,
        Err(ActionError::Denied)
    );

    // Unauthorised or nil Access literals are refused.
    let mut tx = app.begin().await.unwrap();
    let forged = Access {
        actor: USER_ALL,
        scope: Scope::All,
        session_id: None,
        consumer: None,
        signed_source: None,
    };
    assert_eq!(
        forged.verify_projects_view_all(&mut tx).await,
        Err(ActionError::Denied)
    );
    let nil_session = Access {
        actor: USER_ALL,
        scope: Scope::All,
        session_id: Some(Uuid::nil()),
        consumer: None,
        signed_source: None,
    };
    assert_eq!(
        nil_session.verify_projects_view_all(&mut tx).await,
        Err(ActionError::Denied)
    );
    let nil_actor = Access {
        actor: Uuid::nil(),
        scope: Scope::All,
        session_id: Some(Uuid::now_v7()),
        consumer: None,
        signed_source: None,
    };
    assert_eq!(
        nil_actor.verify_projects_view_all(&mut tx).await,
        Err(ActionError::Denied)
    );
    tx.rollback().await.unwrap();

    // Live grant revocation inside the caller's already-authorised transaction is refused.
    let mut tx = app.begin().await.unwrap();
    let access = authorize_read(&ctx_all, "my_work", "my_work.view", &mut tx)
        .await
        .unwrap();
    sqlx::query("DELETE FROM person_grant WHERE person_id=$1 AND capability='projects.view'")
        .bind(USER_ALL)
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(
        access.verify_projects_view_all(&mut tx).await,
        Err(ActionError::Denied)
    );
    tx.rollback().await.unwrap();
    assert_eq!(
        check_projects_view_all(&app, &TOK_ALL).await,
        Err(ActionError::Denied)
    );

    // Restore via role grant and verify live `role_deny` inside the same transaction refuses.
    let role_id = Uuid::now_v7();
    sqlx::query("INSERT INTO role (id,created_by,name) VALUES ($1,$2,'Readers')")
        .bind(role_id)
        .bind(USER_ALL)
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query(
        "INSERT INTO role_grant (id,created_by,role_id,capability,scope) VALUES (gen_random_uuid(),$1,$2,'projects.view','all')",
    )
    .bind(USER_ALL)
    .bind(role_id)
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO person_role (id,created_by,person_id,role_id) VALUES (gen_random_uuid(),$1,$1,$2)",
    )
    .bind(USER_ALL)
    .bind(role_id)
    .execute(&pool)
    .await
    .unwrap();

    let mut tx = app.begin().await.unwrap();
    let access = authorize_read(&ctx_all, "my_work", "my_work.view", &mut tx)
        .await
        .unwrap();
    sqlx::query(
        "INSERT INTO role_deny (id,created_by,role_id,capability) VALUES (gen_random_uuid(),$1,$2,'projects.view')",
    )
    .bind(USER_ALL)
    .bind(role_id)
    .execute(&pool)
    .await
    .unwrap();
    assert_eq!(
        access.verify_projects_view_all(&mut tx).await,
        Err(ActionError::Denied)
    );
    tx.rollback().await.unwrap();
    sqlx::query("DELETE FROM role_deny WHERE role_id=$1")
        .bind(role_id)
        .execute(&pool)
        .await
        .unwrap();

    // Live deactivation, anonymization, and session expiry inside the same tx refuse.
    let mut tx = app.begin().await.unwrap();
    let access = authorize_read(&ctx_all, "my_work", "my_work.view", &mut tx)
        .await
        .unwrap();
    sqlx::query("UPDATE person SET status='inactive' WHERE id=$1")
        .bind(USER_ALL)
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(
        access.verify_projects_view_all(&mut tx).await,
        Err(ActionError::Denied)
    );
    sqlx::query("UPDATE person SET anonymized_at=now() WHERE id=$1")
        .bind(USER_ALL)
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(
        access.verify_projects_view_all(&mut tx).await,
        Err(ActionError::Denied)
    );
    tx.rollback().await.unwrap();

    sqlx::query("UPDATE person SET status='active', anonymized_at=NULL WHERE id=$1")
        .bind(USER_ALL)
        .execute(&pool)
        .await
        .unwrap();

    let mut tx = app.begin().await.unwrap();
    let access = authorize_read(&ctx_all, "my_work", "my_work.view", &mut tx)
        .await
        .unwrap();
    sqlx::query("DELETE FROM session WHERE person_id=$1")
        .bind(USER_ALL)
        .execute(&mut *tx)
        .await
        .unwrap();
    assert_eq!(
        access.verify_projects_view_all(&mut tx).await,
        Err(ActionError::Denied)
    );
    tx.rollback().await.unwrap();

    // Disabling `projects` returns `PluginDisabled` both live in tx and across calls;
    // workers still get `Denied` even while `projects` is disabled.
    let mut tx = app.begin().await.unwrap();
    let access = authorize_read(&ctx_all, "my_work", "my_work.view", &mut tx)
        .await
        .unwrap();
    sqlx::query("UPDATE plugin_state SET enabled=false WHERE plugin='projects'")
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(
        access.verify_projects_view_all(&mut tx).await,
        Err(ActionError::PluginDisabled)
    );
    tx.rollback().await.unwrap();
    assert_eq!(
        check_projects_view_all(&app, &TOK_ALL).await,
        Err(ActionError::PluginDisabled)
    );
    assert_eq!(
        dispatch::<EventWorkerProbe>(&app, Authority::EventWorker, EmptyInput).await,
        Err(ActionError::Denied)
    );

    // Missing `projects` row in `plugin_state` also returns `PluginDisabled`.
    sqlx::query("DELETE FROM plugin_state WHERE plugin='projects'")
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(
        check_projects_view_all(&app, &TOK_ALL).await,
        Err(ActionError::PluginDisabled)
    );
}

#[sqlx::test(migrations = "../../migrations/core")]
async fn verify_projects_view_all_binds_to_initiating_session_not_other_browser_session(
    pool: PgPool,
) {
    seed(&pool).await;
    let app = super::as_app(&pool).await;

    const TOK_SECOND_BROWSER: [u8; 32] = [0x46; 32];
    sqlx::query(
        "INSERT INTO session (id,created_by,person_id,token_hash,expires_at)
         VALUES (gen_random_uuid(),$1,$1,$2,now()+interval '1 hour')",
    )
    .bind(USER_ALL)
    .bind(&TOK_SECOND_BROWSER[..])
    .execute(&pool)
    .await
    .unwrap();

    let ctx_first = Ctx {
        pool: &app,
        session_hash: &TOK_ALL,
    };

    // Removing only the initiating session inside the same transaction must refuse,
    // even while the second browser session for the same actor remains active.
    let mut tx = app.begin().await.unwrap();
    let access = authorize_read(&ctx_first, "my_work", "my_work.view", &mut tx)
        .await
        .unwrap();
    sqlx::query("DELETE FROM session WHERE token_hash=$1")
        .bind(&TOK_ALL[..])
        .execute(&mut *tx)
        .await
        .unwrap();
    assert_eq!(
        access.verify_projects_view_all(&mut tx).await,
        Err(ActionError::Denied)
    );
    tx.rollback().await.unwrap();
    assert_eq!(
        check_projects_view_all(&app, &TOK_SECOND_BROWSER).await,
        Ok(CO1)
    );

    // Expiring only the initiating session inside the same transaction must also refuse,
    // while the second browser session remains valid.
    let mut tx = pool.begin().await.unwrap();
    let access = authorize_read(
        &Ctx {
            pool: &pool,
            session_hash: &TOK_ALL,
        },
        "my_work",
        "my_work.view",
        &mut tx,
    )
    .await
    .unwrap();
    sqlx::query("UPDATE session SET expires_at = now() - interval '1 minute' WHERE token_hash=$1")
        .bind(&TOK_ALL[..])
        .execute(&mut *tx)
        .await
        .unwrap();
    assert_eq!(
        access.verify_projects_view_all(&mut tx).await,
        Err(ActionError::Denied)
    );
    tx.rollback().await.unwrap();
    assert_eq!(
        check_projects_view_all(&app, &TOK_SECOND_BROWSER).await,
        Ok(CO1)
    );
}
