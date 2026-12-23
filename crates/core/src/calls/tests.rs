use super::*;
use crate::actions::{Action, AuthorityKind, Ctx, Event, Scope, Validate, run};
use serde::Deserialize;
use serde_json::json;
use sqlx::PgPool;
use uuid::Uuid;

const CO: Uuid = Uuid::from_u128(0x0190_0000_0000_7000_8000_0000_0004_0101);
const BOSS: Uuid = Uuid::from_u128(0x0190_0000_0000_7000_8000_0000_0004_1101);
const TOKEN: [u8; 32] = [0x61; 32];

#[derive(Deserialize)]
struct Req {
    caller: String,
    name: String,
}
impl Validate for Req {
    fn validate(&self) -> Result<(), ActionError> {
        Ok(())
    }
}

/// A session action that makes one call, the way a plugin action will.
struct Probe;
impl Action for Probe {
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
        let out = invoke(&input.caller, &input.name, access, tx, json!({})).await?;
        Ok((out.value, vec![]))
    }
}

/// Reports what the caller's own current grant is, so a test can see it is read live.
fn stub<'a, 'b>(access: &'a Access, _: Value, tx: &'a mut Tx<'b>) -> CallFuture<'a> {
    Box::pin(async move {
        let scope = access.scope_for("projects.edit", tx).await?;
        Ok(CallOutput {
            value: json!({ "own": scope == Scope::Own }),
            events: Vec::new(),
        })
    })
}

async fn seed(pool: &PgPool, plugins: &[&str]) {
    sqlx::query(
        "INSERT INTO company (id,created_by,name,timezone,currency,week_start,country)
         VALUES ($1,$2,'One','UTC','GBP',1,'GB')",
    )
    .bind(CO)
    .bind(BOSS)
    .execute(pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO person (id,company_id,created_by,name,email,status)
         VALUES ($1,$2,$1,'Synthetic','boss@example.invalid','active')",
    )
    .bind(BOSS)
    .bind(CO)
    .execute(pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO session (id,created_by,person_id,token_hash,expires_at)
         VALUES (gen_random_uuid(),$1,$1,$2,now()+interval '1 hour')",
    )
    .bind(BOSS)
    .bind(&TOKEN[..])
    .execute(pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO person_grant (id,created_by,person_id,capability,scope)
         VALUES (gen_random_uuid(),$1,$1,'projects.edit','own')",
    )
    .bind(BOSS)
    .execute(pool)
    .await
    .unwrap();
    for plugin in plugins {
        sqlx::query(
            "INSERT INTO plugin_state (id,created_by,plugin,enabled)
             VALUES (gen_random_uuid(),$1,$2,true)",
        )
        .bind(BOSS)
        .bind(plugin)
        .execute(pool)
        .await
        .unwrap();
    }
}

fn ctx(pool: &PgPool) -> Ctx<'_> {
    Ctx {
        pool,
        session_hash: &TOKEN,
    }
}

fn req(caller: &str, name: &str) -> Req {
    Req {
        caller: caller.into(),
        name: name.into(),
    }
}

#[test]
fn only_the_listed_calls_can_be_registered() {
    assert_eq!(CALLS.len(), 9);
    assert!(register("projects.task_create_automated", stub).is_ok());
    assert!(register("projects.destination_check", stub).is_ok());
    assert!(register("projects.task_create_scheduled", stub).is_ok());
    assert!(register("leads.lead_find_by_phone", stub).is_ok());
    assert!(register("leads.followup_set_automated", stub).is_ok());
    assert!(register("leads.lead_stage_kind", stub).is_ok());
    assert!(register("whatsapp.digest_send", stub).is_ok());
    for name in ["projects.other", "my_work.duty_occurrence", "nothing", ""] {
        assert!(matches!(
            register(Box::leak(name.to_string().into_boxed_str()), stub),
            Err(ActionError::Denied)
        ));
    }
}

#[sqlx::test(migrations = "../../migrations/core")]
async fn a_call_runs_under_the_callers_live_grant(pool: PgPool) {
    seed(&pool, &["my_work", "projects"]).await;
    register("projects.destination_check", stub).unwrap();
    let out = run::<Probe>(&ctx(&pool), req("my_work", "projects.destination_check"))
        .await
        .unwrap();
    assert_eq!(out, json!({ "own": true }));
    // The grant is read when the call runs: a person who lost it fails the call.
    sqlx::query("DELETE FROM person_grant WHERE capability = 'projects.edit'")
        .execute(&pool)
        .await
        .unwrap();
    assert!(matches!(
        run::<Probe>(&ctx(&pool), req("my_work", "projects.destination_check")).await,
        Err(ActionError::Denied)
    ));
}

#[sqlx::test(migrations = "../../migrations/core")]
async fn unlisted_names_and_the_wrong_caller_are_refused(pool: PgPool) {
    seed(&pool, &["my_work", "projects"]).await;
    register("projects.destination_check", stub).unwrap();
    for (caller, name) in [
        ("my_work", "projects.other"),
        ("projects", "projects.destination_check"),
        ("leads", "projects.destination_check"),
    ] {
        assert!(matches!(
            run::<Probe>(&ctx(&pool), req(caller, name)).await,
            Err(ActionError::Denied)
        ));
    }
}

#[sqlx::test(migrations = "../../migrations/core")]
async fn either_plugin_being_off_stops_the_call(pool: PgPool) {
    seed(&pool, &["my_work", "projects"]).await;
    register("projects.destination_check", stub).unwrap();
    for off in ["projects", "my_work"] {
        sqlx::query("UPDATE plugin_state SET enabled = false WHERE plugin = $1")
            .bind(off)
            .execute(&pool)
            .await
            .unwrap();
        let result = run::<Probe>(&ctx(&pool), req("my_work", "projects.destination_check")).await;
        assert!(
            matches!(
                result,
                Err(ActionError::PluginDisabled) | Err(ActionError::Denied)
            ),
            "{off}: {result:?}"
        );
        sqlx::query("UPDATE plugin_state SET enabled = true WHERE plugin = $1")
            .bind(off)
            .execute(&pool)
            .await
            .unwrap();
    }
}
