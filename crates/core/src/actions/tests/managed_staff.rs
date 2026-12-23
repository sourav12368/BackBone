use super::*;
use crate::actions::deliveries::{self, ClaimInput, FanOutInput};
use serde::Deserialize;
use serde_json::json;

const CO1: Uuid = Uuid::from_u128(0x0190_0000_0000_7000_8000_0000_0001_0101);
const CO2: Uuid = Uuid::from_u128(0x0190_0000_0000_7000_8000_0000_0001_0202);

const MGR1: Uuid = Uuid::from_u128(0x0190_0000_0000_7000_8000_0000_0001_1101);
const MGR2: Uuid = Uuid::from_u128(0x0190_0000_0000_7000_8000_0000_0001_1102);
const STAFF1: Uuid = Uuid::from_u128(0x0190_0000_0000_7000_8000_0000_0001_1103);
const STAFF2: Uuid = Uuid::from_u128(0x0190_0000_0000_7000_8000_0000_0001_1104);
const STAFF3: Uuid = Uuid::from_u128(0x0190_0000_0000_7000_8000_0000_0001_1105);
const PEER_OTHER: Uuid = Uuid::from_u128(0x0190_0000_0000_7000_8000_0000_0001_1106);
const INVITED_STAFF: Uuid = Uuid::from_u128(0x0190_0000_0000_7000_8000_0000_0001_1107);
const INACTIVE_STAFF: Uuid = Uuid::from_u128(0x0190_0000_0000_7000_8000_0000_0001_1108);
const ERASED_STAFF: Uuid = Uuid::from_u128(0x0190_0000_0000_7000_8000_0000_0001_1109);
const ARCHIVED_ONLY_STAFF: Uuid = Uuid::from_u128(0x0190_0000_0000_7000_8000_0000_0001_110a);

const MGR_CO2: Uuid = Uuid::from_u128(0x0190_0000_0000_7000_8000_0000_0001_2201);
const STAFF_CO2: Uuid = Uuid::from_u128(0x0190_0000_0000_7000_8000_0000_0001_2202);

const TEAM1: Uuid = Uuid::from_u128(0x0190_0000_0000_7000_8000_0000_0002_0001);
const TEAM2: Uuid = Uuid::from_u128(0x0190_0000_0000_7000_8000_0000_0002_0002);
const TEAM_ARCHIVED: Uuid = Uuid::from_u128(0x0190_0000_0000_7000_8000_0000_0002_0003);
const TEAM_OTHER: Uuid = Uuid::from_u128(0x0190_0000_0000_7000_8000_0000_0002_0004);
const TEAM_CO2: Uuid = Uuid::from_u128(0x0190_0000_0000_7000_8000_0000_0002_0005);

const TOK_MGR1: [u8; 32] = [0x31; 32];
const TOK_MGR2: [u8; 32] = [0x32; 32];
const TOK_STAFF1: [u8; 32] = [0x33; 32];
const TOK_MGR_CO2: [u8; 32] = [0x34; 32];

async fn seed_teams(pool: &PgPool) {
    sqlx::raw_sql("DROP INDEX company_single_install")
        .execute(pool)
        .await
        .unwrap();

    for (company_id, actor_id, name) in [(CO1, MGR1, "One Co"), (CO2, MGR_CO2, "Two Co")] {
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

    for (person_id, company_id, email, status, anonymized) in [
        (MGR1, CO1, "mgr1@example.invalid", "active", false),
        (MGR2, CO1, "mgr2@example.invalid", "active", false),
        (STAFF1, CO1, "staff1@example.invalid", "active", false),
        (STAFF2, CO1, "staff2@example.invalid", "active", false),
        (STAFF3, CO1, "staff3@example.invalid", "active", false),
        (PEER_OTHER, CO1, "peer@example.invalid", "active", false),
        (
            INVITED_STAFF,
            CO1,
            "invited@example.invalid",
            "invited",
            false,
        ),
        (
            INACTIVE_STAFF,
            CO1,
            "inactive@example.invalid",
            "inactive",
            false,
        ),
        (
            ERASED_STAFF,
            CO1,
            "erased@example.invalid",
            "inactive",
            true,
        ),
        (
            ARCHIVED_ONLY_STAFF,
            CO1,
            "archived@example.invalid",
            "active",
            false,
        ),
        (MGR_CO2, CO2, "mgr-co2@example.invalid", "active", false),
        (STAFF_CO2, CO2, "staff-co2@example.invalid", "active", false),
    ] {
        sqlx::query(
            "INSERT INTO person (id,company_id,created_by,name,email,status,anonymized_at)
             VALUES ($1,$2,$1,'Synthetic Staff',$3,$4,CASE WHEN $5 THEN now() ELSE NULL END)",
        )
        .bind(person_id)
        .bind(company_id)
        .bind(email)
        .bind(status)
        .bind(anonymized)
        .execute(pool)
        .await
        .unwrap();
    }

    for (person_id, token) in [
        (MGR1, &TOK_MGR1),
        (MGR2, &TOK_MGR2),
        (STAFF1, &TOK_STAFF1),
        (MGR_CO2, &TOK_MGR_CO2),
    ] {
        sqlx::query(
            "INSERT INTO session (id,created_by,person_id,token_hash,expires_at)
             VALUES (gen_random_uuid(),$1,$1,$2,now()+interval '1 hour')",
        )
        .bind(person_id)
        .bind(&token[..])
        .execute(pool)
        .await
        .unwrap();
    }

    sqlx::query(
        "INSERT INTO plugin_state (id,created_by,plugin,enabled)
         VALUES (gen_random_uuid(),$1,'my_work',true),
                (gen_random_uuid(),$1,'leads',true)",
    )
    .bind(MGR1)
    .execute(pool)
    .await
    .unwrap();

    for (team_id, creator, name, manager_id, archived) in [
        (TEAM1, MGR1, "Ops One", MGR1, false),
        (TEAM2, MGR1, "Ops Two", MGR1, false),
        (TEAM_ARCHIVED, MGR1, "Ops Old", MGR1, true),
        (TEAM_OTHER, MGR2, "Sales", MGR2, false),
        (TEAM_CO2, MGR_CO2, "Co2 Team", MGR_CO2, false),
    ] {
        sqlx::query(
            "INSERT INTO team (id,created_by,name,manager_id,archived)
             VALUES ($1,$2,$3,$4,$5)",
        )
        .bind(team_id)
        .bind(creator)
        .bind(name)
        .bind(manager_id)
        .bind(archived)
        .execute(pool)
        .await
        .unwrap();
    }

    for (team_id, person_id) in [
        // TEAM1 (managed by MGR1): includes MGR1 itself, active/invited/inactive/erased staff,
        // and even a cross-company row to verify company filtering.
        (TEAM1, MGR1),
        (TEAM1, STAFF1),
        (TEAM1, STAFF2),
        (TEAM1, INVITED_STAFF),
        (TEAM1, INACTIVE_STAFF),
        (TEAM1, ERASED_STAFF),
        (TEAM1, STAFF_CO2),
        // TEAM2 (managed by MGR1 without MGR1 in team_member): overlaps STAFF2 and adds STAFF3.
        (TEAM2, STAFF2),
        (TEAM2, STAFF3),
        // TEAM_ARCHIVED (managed by MGR1, archived=true).
        (TEAM_ARCHIVED, ARCHIVED_ONLY_STAFF),
        // TEAM_OTHER (managed by MGR2): MGR1 is a peer here, not the manager.
        (TEAM_OTHER, MGR1),
        (TEAM_OTHER, PEER_OTHER),
        // TEAM_CO2 (managed by MGR_CO2).
        (TEAM_CO2, STAFF_CO2),
    ] {
        sqlx::query(
            "INSERT INTO team_member (id,created_by,team_id,person_id)
             VALUES (gen_random_uuid(),$1,$2,$3)",
        )
        .bind(MGR1)
        .bind(team_id)
        .bind(person_id)
        .execute(pool)
        .await
        .unwrap();
    }

    for person_id in [MGR1, MGR2, STAFF1, MGR_CO2] {
        sqlx::query(
            "INSERT INTO person_grant (id,created_by,person_id,capability,scope)
             VALUES (gen_random_uuid(),$1,$1,'my_work.team','team')",
        )
        .bind(person_id)
        .execute(pool)
        .await
        .unwrap();
    }
}

async fn check_managed(
    pool: &PgPool,
    token: &[u8; 32],
    staff_ids: &[Uuid],
) -> Result<Vec<Uuid>, ActionError> {
    let ctx = Ctx {
        pool,
        session_hash: token,
    };
    let mut tx = pool.begin().await?;
    let access = authorize_read(&ctx, "my_work", "my_work.team", &mut tx).await?;
    let managed = access.managed_staff(staff_ids, &mut tx).await?;
    tx.commit().await?;
    Ok(managed)
}

#[derive(Deserialize)]
struct EmptyInput;

impl Validate for EmptyInput {
    fn validate(&self) -> Result<(), ActionError> {
        Ok(())
    }
}

struct EventWorkerManagedProbe;

impl Action for EventWorkerManagedProbe {
    const NAME: &'static str = "core.event_worker_managed_probe";
    const CAPABILITY: &'static str = "core";
    const AUTHORITY: AuthorityKind = AuthorityKind::EventWorker;
    const CHANGES_ACCESS: bool = false;
    type Input = EmptyInput;
    type Output = ();

    async fn authorize(_: &Access, _: &EmptyInput, _: &mut Tx<'_>) -> Result<Scope, ActionError> {
        Ok(Scope::Team)
    }

    async fn execute(
        access: &Access,
        _: EmptyInput,
        tx: &mut Tx<'_>,
    ) -> Result<((), Vec<Event>), ActionError> {
        access.managed_staff(&[STAFF1], tx).await?;
        Ok(((), vec![]))
    }
}

struct ResetSystemManagedProbe;

impl Action for ResetSystemManagedProbe {
    const NAME: &'static str = "core.reset_system_managed_probe";
    const CAPABILITY: &'static str = "core";
    const AUTHORITY: AuthorityKind = AuthorityKind::ResetSystem;
    const CHANGES_ACCESS: bool = false;
    type Input = EmptyInput;
    type Output = ();

    async fn authorize(_: &Access, _: &EmptyInput, _: &mut Tx<'_>) -> Result<Scope, ActionError> {
        Ok(Scope::Team)
    }

    async fn execute(
        access: &Access,
        _: EmptyInput,
        tx: &mut Tx<'_>,
    ) -> Result<((), Vec<Event>), ActionError> {
        access.managed_staff(&[STAFF1], tx).await?;
        Ok(((), vec![]))
    }
}

struct ConsumerManagedProbe;

impl Action for ConsumerManagedProbe {
    const NAME: &'static str = "leads.consumer_managed_probe";
    const CAPABILITY: &'static str = "leads.edit";
    const AUTHORITY: AuthorityKind = AuthorityKind::EventConsumer;
    const CHANGES_ACCESS: bool = false;
    type Input = EmptyInput;
    type Output = ();

    async fn authorize(_: &Access, _: &EmptyInput, _: &mut Tx<'_>) -> Result<Scope, ActionError> {
        Ok(Scope::Team)
    }

    async fn execute(
        access: &Access,
        _: EmptyInput,
        tx: &mut Tx<'_>,
    ) -> Result<((), Vec<Event>), ActionError> {
        access.managed_staff(&[STAFF1], tx).await?;
        Ok(((), vec![]))
    }
}

#[sqlx::test(migrations = "../../migrations/core")]
async fn managed_staff_peer_vs_manager_foreign_and_no_all_bypass_under_deployed_grants(
    pool: PgPool,
) {
    seed_teams(&pool).await;
    let app = super::as_app(&pool).await;

    let candidate_mix = [
        MGR1,
        STAFF1,
        STAFF2,
        STAFF3,
        PEER_OTHER,
        INVITED_STAFF,
        INACTIVE_STAFF,
        ERASED_STAFF,
        ARCHIVED_ONLY_STAFF,
        MGR_CO2,
        STAFF_CO2,
        Uuid::now_v7(),
    ];

    // MGR1 sees only active, non-erased members of active teams they actually manage in CO1.
    // Excludes self (MGR1), peer in TEAM_OTHER, archived team, invited/inactive/erased, foreign CO2.
    assert_eq!(
        check_managed(&app, &TOK_MGR1, &candidate_mix).await,
        Ok(vec![STAFF1, STAFF2, STAFF3])
    );

    // Peer in TEAM1 with my_work.team=team does not get shared-team fallback.
    assert_eq!(
        check_managed(&app, &TOK_STAFF1, &[MGR1, STAFF1, STAFF2, STAFF3]).await,
        Ok(Vec::new())
    );

    // Peer with my_work.team=all still gets no all-scope bypass and no shared-team fallback.
    sqlx::query(
        "UPDATE person_grant SET scope='all' WHERE person_id=$1 AND capability='my_work.team'",
    )
    .bind(STAFF1)
    .execute(&pool)
    .await
    .unwrap();
    assert_eq!(
        check_managed(&app, &TOK_STAFF1, &[MGR1, STAFF1, STAFF2, STAFF3]).await,
        Ok(Vec::new())
    );

    // Manager with my_work.team=all or superadmin still sees only managed active-team staff (no bypass).
    sqlx::query(
        "UPDATE person_grant SET scope='all' WHERE person_id=$1 AND capability='my_work.team'",
    )
    .bind(MGR1)
    .execute(&pool)
    .await
    .unwrap();
    assert_eq!(
        check_managed(&app, &TOK_MGR1, &candidate_mix).await,
        Ok(vec![STAFF1, STAFF2, STAFF3])
    );

    let owner_role = Uuid::now_v7();
    sqlx::query("INSERT INTO role (id,created_by,name,superadmin) VALUES ($1,$2,'OwnerTest',true)")
        .bind(owner_role)
        .bind(MGR1)
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query(
        "INSERT INTO person_role (id,created_by,person_id,role_id) VALUES (gen_random_uuid(),$1,$1,$2)",
    )
    .bind(MGR1)
    .bind(owner_role)
    .execute(&pool)
    .await
    .unwrap();
    assert_eq!(
        check_managed(&app, &TOK_MGR1, &candidate_mix).await,
        Ok(vec![STAFF1, STAFF2, STAFF3])
    );

    // MGR2 sees only PEER_OTHER (and MGR1 as a member of TEAM_OTHER), never STAFF1/STAFF2/STAFF3.
    assert_eq!(
        check_managed(&app, &TOK_MGR2, &candidate_mix).await,
        Ok(vec![MGR1, PEER_OTHER])
    );

    // Foreign company manager sees only their own company's managed staff.
    assert_eq!(
        check_managed(&app, &TOK_MGR_CO2, &candidate_mix).await,
        Ok(vec![STAFF_CO2])
    );
}

#[sqlx::test(migrations = "../../migrations/core")]
async fn managed_staff_handles_duplicates_bounds_archived_and_team_changes(pool: PgPool) {
    seed_teams(&pool).await;
    let app = super::as_app(&pool).await;

    // Empty input returns empty Vec when authorized.
    assert_eq!(check_managed(&app, &TOK_MGR1, &[]).await, Ok(Vec::new()));

    // Duplicate IDs and staff belonging to multiple managed teams return deduplicated sorted IDs.
    assert_eq!(
        check_managed(&app, &TOK_MGR1, &[STAFF2, STAFF1, STAFF2, STAFF1, STAFF3]).await,
        Ok(vec![STAFF1, STAFF2, STAFF3])
    );

    // Nil UUID and over-limit input are refused; exact MAX_MANAGED_STAFF_IDS boundary is accepted.
    assert_eq!(
        check_managed(&app, &TOK_MGR1, &[STAFF1, Uuid::nil()]).await,
        Err(ActionError::Invalid)
    );
    let over_limit: Vec<Uuid> = (0..=MAX_MANAGED_STAFF_IDS)
        .map(|_| Uuid::now_v7())
        .collect();
    assert_eq!(
        check_managed(&app, &TOK_MGR1, &over_limit).await,
        Err(ActionError::Invalid)
    );

    let mut at_limit: Vec<Uuid> = (2..MAX_MANAGED_STAFF_IDS).map(|_| Uuid::now_v7()).collect();
    at_limit.push(STAFF2);
    at_limit.push(STAFF1);
    assert_eq!(
        check_managed(&app, &TOK_MGR1, &at_limit).await,
        Ok(vec![STAFF1, STAFF2])
    );

    // Archiving TEAM1 removes STAFF1 while keeping STAFF2 via active TEAM2.
    sqlx::query("UPDATE team SET archived=true WHERE id=$1")
        .bind(TEAM1)
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(
        check_managed(&app, &TOK_MGR1, &[STAFF1, STAFF2, STAFF3]).await,
        Ok(vec![STAFF2, STAFF3])
    );

    // Unarchiving TEAM1 restores STAFF1.
    sqlx::query("UPDATE team SET archived=false WHERE id=$1")
        .bind(TEAM1)
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(
        check_managed(&app, &TOK_MGR1, &[STAFF1, STAFF2, STAFF3]).await,
        Ok(vec![STAFF1, STAFF2, STAFF3])
    );

    // Reassigning TEAM2 manager from MGR1 to MGR2 immediately transfers TEAM2 visibility.
    sqlx::query("UPDATE team SET manager_id=$1 WHERE id=$2")
        .bind(MGR2)
        .bind(TEAM2)
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(
        check_managed(&app, &TOK_MGR1, &[STAFF1, STAFF2, STAFF3]).await,
        Ok(vec![STAFF1, STAFF2])
    );
    assert_eq!(
        check_managed(&app, &TOK_MGR2, &[STAFF1, STAFF2, STAFF3]).await,
        Ok(vec![STAFF2, STAFF3])
    );

    // Removing a team_member row immediately removes that staff member.
    sqlx::query("DELETE FROM team_member WHERE team_id=$1 AND person_id=$2")
        .bind(TEAM1)
        .bind(STAFF1)
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(
        check_managed(&app, &TOK_MGR1, &[STAFF1, STAFF2]).await,
        Ok(vec![STAFF2])
    );

    // Clearing team.manager_id immediately removes remaining members of that team.
    sqlx::query("UPDATE team SET manager_id=NULL WHERE id=$1")
        .bind(TEAM1)
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(
        check_managed(&app, &TOK_MGR1, &[STAFF1, STAFF2]).await,
        Ok(Vec::new())
    );
}

#[sqlx::test(migrations = "../../migrations/core")]
async fn managed_staff_refuses_revocation_own_scope_disabled_plugin_and_bad_authorities(
    pool: PgPool,
) {
    seed_teams(&pool).await;
    let app = super::as_app(&pool).await;

    // Missing or expired session is refused.
    assert_eq!(
        check_managed(&app, &[0x99; 32], &[STAFF1]).await,
        Err(ActionError::Denied)
    );
    sqlx::query("UPDATE session SET expires_at = now() - interval '1 minute' WHERE person_id=$1")
        .bind(MGR2)
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(
        check_managed(&app, &TOK_MGR2, &[PEER_OTHER]).await,
        Err(ActionError::Denied)
    );

    // Own scope on my_work.team is refused (requires team or all).
    sqlx::query(
        "UPDATE person_grant SET scope='own' WHERE person_id=$1 AND capability='my_work.team'",
    )
    .bind(STAFF1)
    .execute(&pool)
    .await
    .unwrap();
    assert_eq!(
        check_managed(&app, &TOK_STAFF1, &[STAFF2]).await,
        Err(ActionError::Denied)
    );

    // System / non-session authorities are refused.
    assert_eq!(
        dispatch::<EventWorkerManagedProbe>(&app, Authority::EventWorker, EmptyInput).await,
        Err(ActionError::Denied)
    );
    assert_eq!(
        dispatch::<ResetSystemManagedProbe>(&app, Authority::ResetSystem, EmptyInput).await,
        Err(ActionError::Denied)
    );
    sqlx::query(
        "INSERT INTO event (id,created_by,kind,subject,payload)
         VALUES (gen_random_uuid(),$1,'whatsapp.message_received',$2,$3)",
    )
    .bind(MGR1)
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
        run_consumer::<ConsumerManagedProbe>(&app, &claimed[0].lease(), EmptyInput).await,
        Err(ActionError::Denied)
    );

    // Bare Access with nil actor or Scope::Own is refused.
    let mut tx = app.begin().await.unwrap();
    let bad_actor = Access {
        actor: Uuid::nil(),
        scope: Scope::Team,
        session_id: None,
        consumer: None,
        signed_source: None,
    };
    assert_eq!(
        bad_actor.managed_staff(&[STAFF1], &mut tx).await,
        Err(ActionError::Denied)
    );
    let own_scope = Access {
        actor: MGR1,
        scope: Scope::Own,
        session_id: None,
        consumer: None,
        signed_source: None,
    };
    assert_eq!(
        own_scope.managed_staff(&[STAFF1], &mut tx).await,
        Err(ActionError::Denied)
    );
    tx.rollback().await.unwrap();

    // Live authorization in caller tx: grant revocation after authorize_read is still refused.
    let mut tx = app.begin().await.unwrap();
    let access = authorize_read(
        &Ctx {
            pool: &app,
            session_hash: &TOK_MGR1,
        },
        "my_work",
        "my_work.team",
        &mut tx,
    )
    .await
    .unwrap();
    sqlx::query("DELETE FROM person_grant WHERE person_id=$1 AND capability='my_work.team'")
        .bind(MGR1)
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(
        access.managed_staff(&[STAFF1], &mut tx).await,
        Err(ActionError::Denied)
    );
    tx.rollback().await.unwrap();
    assert_eq!(
        check_managed(&app, &TOK_MGR1, &[STAFF1]).await,
        Err(ActionError::Denied)
    );

    // Access obtained for another capability (my_work.view=team) cannot substitute for my_work.team.
    sqlx::query(
        "INSERT INTO person_grant (id,created_by,person_id,capability,scope)
         VALUES (gen_random_uuid(),$1,$1,'my_work.view','team')",
    )
    .bind(MGR1)
    .execute(&pool)
    .await
    .unwrap();
    let mut tx = app.begin().await.unwrap();
    let view_access = authorize_read(
        &Ctx {
            pool: &app,
            session_hash: &TOK_MGR1,
        },
        "my_work",
        "my_work.view",
        &mut tx,
    )
    .await
    .unwrap();
    assert_eq!(
        view_access.managed_staff(&[STAFF1], &mut tx).await,
        Err(ActionError::Denied)
    );
    tx.rollback().await.unwrap();

    // Live role_deny on my_work.view or my_work.team revokes role-granted access inside existing tx.
    let role_id = Uuid::now_v7();
    sqlx::query("INSERT INTO role (id,created_by,name) VALUES ($1,$2,'Managers')")
        .bind(role_id)
        .bind(MGR1)
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query(
        "INSERT INTO role_grant (id,created_by,role_id,capability,scope) VALUES (gen_random_uuid(),$1,$2,'my_work.team','team')",
    )
    .bind(MGR1)
    .bind(role_id)
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query("INSERT INTO person_role (id,created_by,person_id,role_id) VALUES (gen_random_uuid(),$1,$1,$2)")
        .bind(MGR1)
        .bind(role_id)
        .execute(&pool)
        .await
        .unwrap();
    for denied_cap in ["my_work.view", "my_work.team"] {
        let mut tx = app.begin().await.unwrap();
        let access = authorize_read(
            &Ctx {
                pool: &app,
                session_hash: &TOK_MGR1,
            },
            "my_work",
            "my_work.team",
            &mut tx,
        )
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO role_deny (id,created_by,role_id,capability) VALUES (gen_random_uuid(),$1,$2,$3)",
        )
        .bind(MGR1)
        .bind(role_id)
        .bind(denied_cap)
        .execute(&pool)
        .await
        .unwrap();
        assert_eq!(
            access.managed_staff(&[STAFF1], &mut tx).await,
            Err(ActionError::Denied)
        );
        tx.rollback().await.unwrap();
        sqlx::query("DELETE FROM role_deny WHERE role_id=$1")
            .bind(role_id)
            .execute(&pool)
            .await
            .unwrap();
    }

    // Deactivated or anonymized actor is refused inside existing tx.
    let mut tx = app.begin().await.unwrap();
    let access = authorize_read(
        &Ctx {
            pool: &app,
            session_hash: &TOK_MGR1,
        },
        "my_work",
        "my_work.team",
        &mut tx,
    )
    .await
    .unwrap();
    sqlx::query("UPDATE person SET status='inactive' WHERE id=$1")
        .bind(MGR1)
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(
        access.managed_staff(&[STAFF1], &mut tx).await,
        Err(ActionError::Denied)
    );
    sqlx::query("UPDATE person SET anonymized_at=now() WHERE id=$1")
        .bind(MGR1)
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(
        access.managed_staff(&[STAFF1], &mut tx).await,
        Err(ActionError::Denied)
    );
    tx.rollback().await.unwrap();
    sqlx::query("UPDATE person SET status='active', anonymized_at=NULL WHERE id=$1")
        .bind(MGR1)
        .execute(&pool)
        .await
        .unwrap();

    // Disabling my_work refuses both non-empty and empty checks (live in tx and via authorize_read).
    let mut tx = app.begin().await.unwrap();
    let access = authorize_read(
        &Ctx {
            pool: &app,
            session_hash: &TOK_MGR1,
        },
        "my_work",
        "my_work.team",
        &mut tx,
    )
    .await
    .unwrap();
    sqlx::query("UPDATE plugin_state SET enabled=false WHERE plugin='my_work'")
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(
        access.managed_staff(&[STAFF1], &mut tx).await,
        Err(ActionError::PluginDisabled)
    );
    assert_eq!(
        access.managed_staff(&[], &mut tx).await,
        Err(ActionError::PluginDisabled)
    );
    tx.rollback().await.unwrap();
    assert_eq!(
        check_managed(&app, &TOK_MGR1, &[STAFF1]).await,
        Err(ActionError::PluginDisabled)
    );
    assert_eq!(
        check_managed(&app, &TOK_MGR1, &[]).await,
        Err(ActionError::PluginDisabled)
    );
}
