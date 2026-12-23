//! A rule runs as its creator with the grants the creator holds now (decision 0042).
use super::*;
use serde::Deserialize;

const CO1: Uuid = Uuid::from_u128(0x0190_0000_0000_7000_8000_0000_0000_0301);
const CO2: Uuid = Uuid::from_u128(0x0190_0000_0000_7000_8000_0000_0000_0302);
const MAKER: Uuid = Uuid::from_u128(0x0190_0000_0000_7000_8000_0000_0000_3101);
const ELSEWHERE: Uuid = Uuid::from_u128(0x0190_0000_0000_7000_8000_0000_0000_3202);

#[derive(Deserialize)]
struct Ask {
    company: Uuid,
    creator: Uuid,
}

impl Validate for Ask {
    fn validate(&self) -> Result<(), ActionError> {
        Ok(())
    }
}

/// An event-worker action that asks for the creator's access, as a rule run will.
struct Probe;

impl Action for Probe {
    const NAME: &'static str = "core.rule_authority_probe";
    const CAPABILITY: &'static str = "core";
    const AUTHORITY: AuthorityKind = AuthorityKind::EventWorker;
    const CHANGES_ACCESS: bool = false;
    type Input = Ask;
    type Output = (Uuid, String);

    async fn authorize(_: &Access, _: &Ask, _: &mut Tx<'_>) -> Result<Scope, ActionError> {
        Ok(Scope::Own)
    }

    async fn execute(
        access: &Access,
        input: Ask,
        tx: &mut Tx<'_>,
    ) -> Result<((Uuid, String), Vec<Event>), ActionError> {
        let acting = access
            .acting_for_rule(input.company, input.creator, "projects.edit", tx)
            .await?;
        let scope = match acting.scope {
            Scope::Own => "own",
            Scope::Team => "team",
            Scope::All => "all",
        };
        Ok(((acting.actor, scope.to_string()), vec![]))
    }
}

async fn seed(pool: &PgPool) {
    sqlx::raw_sql("DROP INDEX company_single_install")
        .execute(pool)
        .await
        .unwrap();
    for (company, person, email) in [
        (CO1, MAKER, "maker@example.invalid"),
        (CO2, ELSEWHERE, "else@example.invalid"),
    ] {
        sqlx::query(
            "INSERT INTO company (id,created_by,name,timezone,currency,week_start,country)
             VALUES ($1,$2,'Co','UTC','GBP',1,'GB')",
        )
        .bind(company)
        .bind(person)
        .execute(pool)
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO person (id,company_id,created_by,name,email,status)
             VALUES ($1,$2,$1,'Synthetic',$3,'active')",
        )
        .bind(person)
        .bind(company)
        .bind(email)
        .execute(pool)
        .await
        .unwrap();
    }
    sqlx::query(
        "INSERT INTO plugin_state (id,created_by,plugin,enabled)
         VALUES (gen_random_uuid(),$1,'projects',true)",
    )
    .bind(MAKER)
    .execute(pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO person_grant (id,created_by,person_id,capability,scope)
         VALUES (gen_random_uuid(),$1,$1,'projects.edit','team')",
    )
    .bind(MAKER)
    .execute(pool)
    .await
    .unwrap();
}

async fn ask(pool: &PgPool, company: Uuid, creator: Uuid) -> Result<(Uuid, String), ActionError> {
    dispatch::<Probe>(pool, Authority::EventWorker, Ask { company, creator }).await
}

#[sqlx::test(migrations = "../../migrations/core")]
async fn a_rule_acts_with_the_creators_current_grant(pool: PgPool) {
    seed(&pool).await;
    assert_eq!(
        ask(&pool, CO1, MAKER).await,
        Ok((MAKER, "team".to_string()))
    );
    // Narrowing the grant narrows the very next run.
    sqlx::query("UPDATE person_grant SET scope='own' WHERE person_id=$1")
        .bind(MAKER)
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(ask(&pool, CO1, MAKER).await, Ok((MAKER, "own".to_string())));
}

#[sqlx::test(migrations = "../../migrations/core")]
async fn a_rule_is_refused_when_the_creator_can_no_longer_do_it(pool: PgPool) {
    seed(&pool).await;
    // Another company's company id, or a creator from another company.
    assert_eq!(ask(&pool, CO2, MAKER).await, Err(ActionError::Denied));
    assert_eq!(ask(&pool, CO1, ELSEWHERE).await, Err(ActionError::Denied));
    assert_eq!(ask(&pool, CO1, Uuid::nil()).await, Err(ActionError::Denied));
    // A creator without the grant.
    assert_eq!(ask(&pool, CO2, ELSEWHERE).await, Err(ActionError::Denied));
    // Plugin switched off.
    sqlx::query("UPDATE plugin_state SET enabled=false WHERE plugin='projects'")
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(
        ask(&pool, CO1, MAKER).await,
        Err(ActionError::PluginDisabled)
    );
    sqlx::query("UPDATE plugin_state SET enabled=true WHERE plugin='projects'")
        .execute(&pool)
        .await
        .unwrap();
    // Grant taken away, then the person deactivated.
    sqlx::query("UPDATE person_grant SET scope='off' WHERE person_id=$1")
        .bind(MAKER)
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(ask(&pool, CO1, MAKER).await, Err(ActionError::Denied));
    sqlx::query("UPDATE person_grant SET scope='all' WHERE person_id=$1")
        .bind(MAKER)
        .execute(&pool)
        .await
        .unwrap();
    assert!(ask(&pool, CO1, MAKER).await.is_ok());
    sqlx::query("UPDATE person SET status='inactive' WHERE id=$1")
        .bind(MAKER)
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(ask(&pool, CO1, MAKER).await, Err(ActionError::Denied));
}

#[sqlx::test(migrations = "../../migrations/core")]
async fn a_session_cannot_ask_for_another_persons_access(pool: PgPool) {
    seed(&pool).await;
    let session_access = Access {
        actor: MAKER,
        scope: Scope::All,
        session_id: None,
        consumer: None,
        signed_source: None,
    };
    let mut tx = pool.begin().await.unwrap();
    assert_eq!(
        session_access
            .acting_for_rule(CO1, MAKER, "projects.edit", &mut tx)
            .await
            .err(),
        Some(ActionError::Denied)
    );
}
