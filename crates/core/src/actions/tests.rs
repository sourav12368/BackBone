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

struct PluginAction;

impl Action for PluginAction {
    const NAME: &'static str = "leads.test";
    const CAPABILITY: &'static str = "admin.people";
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
