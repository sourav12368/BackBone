use super::*;
use crate::testing::*;
use backbone_core::actions::{AuthorityKind, Event, Scope, Validate, run};
use sqlx::PgPool;

const PROJECT: Uuid = Uuid::from_u128(0xc1);

#[derive(serde::Deserialize)]
struct Req(String, Value);

fn req(name: &str, input: Value) -> Req {
    Req(name.to_string(), input)
}
impl Validate for Req {
    fn validate(&self) -> Result<(), ActionError> {
        Ok(())
    }
}

/// A session action that makes one call, the way a My Work action will.
struct Probe;
impl backbone_core::actions::Action for Probe {
    const NAME: &'static str = "my_work.call_probe";
    const CAPABILITY: &'static str = "projects.edit";
    const AUTHORITY: AuthorityKind = AuthorityKind::Session;
    const CHANGES_ACCESS: bool = false;
    type Input = Req;
    type Output = Value;
    async fn authorize(a: &Access, _: &Req, _: &mut Tx<'_>) -> Result<Scope, ActionError> {
        Ok(a.scope)
    }
    async fn execute(
        access: &Access,
        input: Req,
        tx: &mut Tx<'_>,
    ) -> Result<(Value, Vec<Event>), ActionError> {
        let out = calls::invoke("my_work", &input.0, access, tx, input.1).await?;
        // The calling action turns the call's events into its own, as a plugin action does.
        assert!(out.events.len() <= 1);
        Ok((out.value, vec![]))
    }
}

async fn setup(pool: &PgPool) {
    fixture(pool, "team").await;
    register().unwrap();
    sqlx::raw_sql(
        r#"
        INSERT INTO plugin_state (id,created_by,plugin,enabled)
        VALUES (gen_random_uuid(),'00000000-0000-0000-0000-000000000011','my_work',true);
        INSERT INTO projects_project (id,created_by,company_id,owner_id,name)
        VALUES ('00000000-0000-0000-0000-0000000000c1','00000000-0000-0000-0000-000000000011',
                '00000000-0000-0000-0000-0000000000a1','00000000-0000-0000-0000-000000000011','Home');
        INSERT INTO projects_member (id,created_by,project_id,person_id)
        SELECT gen_random_uuid(),'00000000-0000-0000-0000-000000000011',
               '00000000-0000-0000-0000-0000000000c1',id FROM person
        WHERE id IN ('00000000-0000-0000-0000-000000000011','00000000-0000-0000-0000-000000000012',
                     '00000000-0000-0000-0000-000000000014');
        "#,
    )
    .execute(pool)
    .await
    .unwrap();
}

fn create(key: u128, assignee: Uuid, title: &str) -> Req {
    req(
        "projects.task_create_scheduled",
        json!({"key": Uuid::from_u128(key), "project": PROJECT, "assignee": assignee,
               "title": title, "due_on": "2027-01-04"}),
    )
}

async fn tasks_and_events(pool: &PgPool) -> (i64, i64) {
    (
        sqlx::query_scalar("SELECT count(*) FROM projects_task")
            .fetch_one(pool)
            .await
            .unwrap(),
        sqlx::query_scalar("SELECT count(*) FROM event")
            .fetch_one(pool)
            .await
            .unwrap(),
    )
}

#[sqlx::test(migrations = "../../../migrations/core")]
async fn a_task_is_created_once_per_key_and_a_disagreeing_retry_is_refused(pool: PgPool) {
    setup(&pool).await;
    let c = ctx(&pool, &OWNER_HASH);
    let out = run::<Probe>(&c, create(0x9001, MATE, "Water plants"))
        .await
        .unwrap();
    assert_eq!(out["created"], true);
    assert_eq!(tasks_and_events(&pool).await.0, 1);
    let again = run::<Probe>(&c, create(0x9001, MATE, "Water plants"))
        .await
        .unwrap();
    assert_eq!(again["created"], false);
    assert_eq!(again["task"], out["task"]);
    assert_eq!(tasks_and_events(&pool).await.0, 1);
    for (assignee, title) in [(OWNER, "Water plants"), (MATE, "Other")] {
        assert!(matches!(
            run::<Probe>(&c, create(0x9001, assignee, title)).await,
            Err(ActionError::Conflict)
        ));
    }
    assert_eq!(tasks_and_events(&pool).await.0, 1);
}

#[sqlx::test(migrations = "../../../migrations/core")]
async fn two_concurrent_runs_on_one_key_make_one_task(pool: PgPool) {
    setup(&pool).await;
    let (c1, c2) = (ctx(&pool, &OWNER_HASH), ctx(&pool, &OWNER_HASH));
    let (a, b) = tokio::join!(
        run::<Probe>(&c1, create(0x9002, MATE, "Race")),
        run::<Probe>(&c2, create(0x9002, MATE, "Race")),
    );
    assert!(a.is_ok() && b.is_ok());
    assert_eq!(tasks_and_events(&pool).await.0, 1);
}

#[sqlx::test(migrations = "../../../migrations/core")]
async fn refusals_write_nothing(pool: PgPool) {
    setup(&pool).await;
    foreign_company(&pool).await;
    let c = ctx(&pool, &OWNER_HASH);
    // Not a member, inactive, nil key, bad date and title are all invalid.
    for req in [
        create(0x9003, OUTSIDER, "x"),
        create(0x9003, LEFT, "x"),
        create(0, MATE, "x"),
        create(0x9003, MATE, "   "),
        req(
            "projects.task_create_scheduled",
            json!({"key": Uuid::from_u128(1), "project": PROJECT, "assignee": MATE,
                   "title": "x", "due_on": "2027-13-40"}),
        ),
        req("projects.task_create_scheduled", json!({"bogus": 1})),
    ] {
        assert!(matches!(
            run::<Probe>(&c, req).await,
            Err(ActionError::Invalid)
        ));
    }
    // Another company's project does not exist for this caller.
    let foreign = req(
        "projects.task_create_scheduled",
        json!({"key": Uuid::from_u128(0x9004), "project": FOREIGN_PROJECT, "assignee": FOREIGN,
               "title": "x", "due_on": "2027-01-04"}),
    );
    assert!(matches!(
        run::<Probe>(&c, foreign).await,
        Err(ActionError::NotFound)
    ));
    // A person outside the project who is not covered by the caller is denied.
    assert!(matches!(
        run::<Probe>(&ctx(&pool, &OUTSIDER_HASH), create(0x9005, MATE, "x")).await,
        Err(ActionError::Denied)
    ));
    assert_eq!(tasks_and_events(&pool).await, (0, 0));
}

#[sqlx::test(migrations = "../../../migrations/core")]
async fn a_lost_grant_or_a_switched_off_plugin_stops_the_call(pool: PgPool) {
    setup(&pool).await;
    let c = ctx(&pool, &OWNER_HASH);
    let check = || {
        req(
            "projects.destination_check",
            json!({"project": PROJECT, "person": MATE}),
        )
    };
    assert_eq!(run::<Probe>(&c, check()).await.unwrap()["ok"], true);
    for off in ["projects", "my_work"] {
        sqlx::query("UPDATE plugin_state SET enabled=false WHERE plugin=$1")
            .bind(off)
            .execute(&pool)
            .await
            .unwrap();
        let r = run::<Probe>(&c, check()).await;
        assert!(
            matches!(
                r,
                Err(ActionError::PluginDisabled) | Err(ActionError::Denied)
            ),
            "{off}: {r:?}"
        );
        sqlx::query("UPDATE plugin_state SET enabled=true WHERE plugin=$1")
            .bind(off)
            .execute(&pool)
            .await
            .unwrap();
    }
    // The caller's person stays valid, but the grant is gone: the call fails closed.
    sqlx::query("DELETE FROM person_grant WHERE capability='projects.edit' AND person_id=$1")
        .bind(OWNER)
        .execute(&pool)
        .await
        .unwrap();
    assert!(run::<Probe>(&c, check()).await.is_err());
    assert_eq!(tasks_and_events(&pool).await.0, 0);
}
