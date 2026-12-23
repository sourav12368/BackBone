//! Shared fixtures for this plugin's tests. This crate may not depend on Projects, so the one
//! call a rule makes is a stand-in registered with core. The real call is tested in Projects
//! and together with automation in the app crate.
use backbone_core::actions::{
    Access, ActionError, Ctx, Tx,
    deliveries::{self, ClaimInput, FanOutInput},
    run_consumer,
};
use backbone_core::calls::{self, CallFuture, CallOutput};
use serde_json::Value;
use sqlx::PgPool;
use uuid::Uuid;

use crate::actions::consume::{ConsumeInput, RunForEvent};
use crate::actions::engine::Summary;

pub const COMPANY: Uuid = Uuid::from_u128(0xa1);
pub const OWNER: Uuid = Uuid::from_u128(0x11);
pub const MATE: Uuid = Uuid::from_u128(0x12);
pub const PROJECT: Uuid = Uuid::from_u128(0x77);
pub static OWNER_HASH: [u8; 32] = [0x11; 32];
pub static MATE_HASH: [u8; 32] = [0x12; 32];

/// Stands in for `projects.task_create_automated`. A title of `fail` is refused, as a project
/// the creator no longer works on would be; anything else is recorded once per key.
fn create<'a, 'b>(_: &'a Access, input: Value, tx: &'a mut Tx<'b>) -> CallFuture<'a> {
    Box::pin(async move {
        let title = input["title"].as_str().unwrap_or_default();
        sqlx::query(
            "INSERT INTO stub_task (id, title, due_on) VALUES ($1,$2,$3::text::date)
             ON CONFLICT (id) DO NOTHING",
        )
        .bind(input["key"].as_str().and_then(|k| k.parse::<Uuid>().ok()))
        .bind(title)
        .bind(input["due_on"].as_str())
        .execute(&mut **tx)
        .await?;
        if title == "fail" {
            return Err(ActionError::NotFound);
        }
        Ok(CallOutput::default())
    })
}

/// Stands in for `leads.followup_set_automated`: records the lead and date it was asked for,
/// and refuses a lead whose id ends in `ff`, as a lead the creator cannot cover would be.
fn follow_up<'a, 'b>(_: &'a Access, input: Value, tx: &'a mut Tx<'b>) -> CallFuture<'a> {
    Box::pin(async move {
        let lead = input["lead"].as_str().and_then(|k| k.parse::<Uuid>().ok());
        if lead.is_some_and(|l| l.as_u128() & 0xff == 0xff) {
            return Err(ActionError::Denied);
        }
        sqlx::query("INSERT INTO stub_follow_up (lead, due_on) VALUES ($1,$2::text::date)")
            .bind(lead)
            .bind(input["next_follow_up_on"].as_str())
            .execute(&mut **tx)
            .await?;
        Ok(CallOutput::default())
    })
}

/// Stands in for `leads.lead_stage_kind`: a lead id ending in `01` is won, `02` lost, `ff` is
/// one the creator may not see, and any other is open.
fn stage_kind<'a, 'b>(_: &'a Access, input: Value, _: &'a mut Tx<'b>) -> CallFuture<'a> {
    Box::pin(async move {
        let lead = input["lead"]
            .as_str()
            .and_then(|k| k.parse::<Uuid>().ok())
            .ok_or(ActionError::Invalid)?;
        let kind = match lead.as_u128() & 0xff {
            0xff => return Err(ActionError::Denied),
            0x01 => "won",
            0x02 => "lost",
            _ => "open",
        };
        Ok(CallOutput {
            value: serde_json::json!({ "kind": kind }),
            events: Vec::new(),
        })
    })
}

/// Stands in for `finance.invoice_summary`: an invoice id ending in `NN` owes `NN` hundred, and
/// one ending in `ff` is one the creator may not see.
fn invoice_summary<'a, 'b>(_: &'a Access, input: Value, _: &'a mut Tx<'b>) -> CallFuture<'a> {
    Box::pin(async move {
        let invoice = input["invoice"]
            .as_str()
            .and_then(|k| k.parse::<Uuid>().ok())
            .ok_or(ActionError::Invalid)?;
        let low = (invoice.as_u128() & 0xff) as i64;
        if low == 0xff {
            return Err(ActionError::Denied);
        }
        Ok(CallOutput {
            value: serde_json::json!({ "owing_minor": low * 100 }),
            events: Vec::new(),
        })
    })
}

/// Stands in for `finance.reminder_queue`: records the invoice and key once, and refuses an
/// invoice ending in `ee` as a paid one would be.
fn reminder_queue<'a, 'b>(_: &'a Access, input: Value, tx: &'a mut Tx<'b>) -> CallFuture<'a> {
    Box::pin(async move {
        let invoice = input["invoice"]
            .as_str()
            .and_then(|k| k.parse::<Uuid>().ok());
        let key = input["key"].as_str().and_then(|k| k.parse::<Uuid>().ok());
        if invoice.is_some_and(|i| i.as_u128() & 0xff == 0xee) {
            return Err(ActionError::Conflict);
        }
        sqlx::query("INSERT INTO stub_reminder (invoice, key) VALUES ($1,$2)")
            .bind(invoice)
            .bind(key)
            .execute(&mut **tx)
            .await?;
        Ok(CallOutput {
            value: serde_json::json!({ "queued": true, "reason": "queued" }),
            events: Vec::new(),
        })
    })
}

/// OWNER may edit rules and projects. MATE may only look at rules. Both are in one team.
pub async fn fixture(pool: &PgPool) -> PgPool {
    crate::migrate(pool).await.unwrap();
    calls::register("projects.task_create_automated", create).unwrap();
    calls::register("leads.followup_set_automated", follow_up).unwrap();
    calls::register("leads.lead_stage_kind", stage_kind).unwrap();
    calls::register("finance.invoice_summary", invoice_summary).unwrap();
    calls::register("finance.reminder_queue", reminder_queue).unwrap();
    sqlx::raw_sql(
        r#"
        CREATE TABLE stub_task (id uuid PRIMARY KEY, title text, due_on date);
        CREATE TABLE stub_follow_up (lead uuid, due_on date);
        CREATE TABLE stub_reminder (invoice uuid, key uuid);
        INSERT INTO company (id,created_by,name,timezone,currency,week_start,country)
        VALUES ('00000000-0000-0000-0000-0000000000a1','00000000-0000-0000-0000-000000000011','One','UTC','GBP',1,'GB');
        INSERT INTO person (id,company_id,created_by,name,email,status) VALUES
          ('00000000-0000-0000-0000-000000000011','00000000-0000-0000-0000-0000000000a1','00000000-0000-0000-0000-000000000011','Owner','o@example.invalid','active'),
          ('00000000-0000-0000-0000-000000000012','00000000-0000-0000-0000-0000000000a1','00000000-0000-0000-0000-000000000011','Mate','m@example.invalid','active');
        INSERT INTO session (id,created_by,person_id,token_hash,expires_at)
        SELECT gen_random_uuid(),id,id,decode(repeat(right(id::text,2),32),'hex'),now()+interval '1 hour' FROM person;
        INSERT INTO team (id,created_by,name,manager_id)
        VALUES ('00000000-0000-0000-0000-0000000000b1','00000000-0000-0000-0000-000000000011','Crew','00000000-0000-0000-0000-000000000011');
        INSERT INTO team_member (id,created_by,team_id,person_id) VALUES
          (gen_random_uuid(),'00000000-0000-0000-0000-000000000011','00000000-0000-0000-0000-0000000000b1','00000000-0000-0000-0000-000000000011'),
          (gen_random_uuid(),'00000000-0000-0000-0000-000000000011','00000000-0000-0000-0000-0000000000b1','00000000-0000-0000-0000-000000000012');
        INSERT INTO plugin_state (id,created_by,plugin,enabled) VALUES
          (gen_random_uuid(),'00000000-0000-0000-0000-000000000011','automation',true),
          (gen_random_uuid(),'00000000-0000-0000-0000-000000000011','projects',true),
          (gen_random_uuid(),'00000000-0000-0000-0000-000000000011','my_work',true),
          (gen_random_uuid(),'00000000-0000-0000-0000-000000000011','leads',true),
          (gen_random_uuid(),'00000000-0000-0000-0000-000000000011','finance',true);
        INSERT INTO person_grant (id,created_by,person_id,capability,scope) VALUES
          (gen_random_uuid(),'00000000-0000-0000-0000-000000000011','00000000-0000-0000-0000-000000000011','automation.view','all'),
          (gen_random_uuid(),'00000000-0000-0000-0000-000000000011','00000000-0000-0000-0000-000000000011','automation.edit','all'),
          (gen_random_uuid(),'00000000-0000-0000-0000-000000000011','00000000-0000-0000-0000-000000000011','projects.edit','all'),
          (gen_random_uuid(),'00000000-0000-0000-0000-000000000011','00000000-0000-0000-0000-000000000011','leads.edit','all'),
          (gen_random_uuid(),'00000000-0000-0000-0000-000000000011','00000000-0000-0000-0000-000000000011','leads.view','all'),
          (gen_random_uuid(),'00000000-0000-0000-0000-000000000011','00000000-0000-0000-0000-000000000011','finance.edit','all'),
          (gen_random_uuid(),'00000000-0000-0000-0000-000000000011','00000000-0000-0000-0000-000000000011','finance.view','all'),
          (gen_random_uuid(),'00000000-0000-0000-0000-000000000011','00000000-0000-0000-0000-000000000012','automation.view','own');
        "#,
    )
    .execute(pool)
    .await
    .unwrap();
    let app = as_app(pool).await;
    sqlx::raw_sql("GRANT ALL ON stub_task, stub_follow_up, stub_reminder TO app")
        .execute(pool)
        .await
        .unwrap();
    app
}

pub fn ctx<'a>(pool: &'a PgPool, hash: &'static [u8; 32]) -> Ctx<'a> {
    Ctx {
        pool,
        session_hash: hash,
    }
}

/// Apply `deploy/init-app.sh` verbatim and return a pool whose every connection runs as `SET ROLE app`.
async fn as_app(pool: &PgPool) -> PgPool {
    let script = include_str!("../../../../deploy/init-app.sh");
    let body = script
        .split("<<'SQL'\n")
        .nth(1)
        .and_then(|rest| rest.split("\nSQL\n").next())
        .unwrap();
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

/// Publish one event and deliver it to automation, the way the worker does. Returns what each
/// delivery's run did.
pub async fn deliver(pool: &PgPool, app: &PgPool, kind: &str, subject: Uuid) -> Vec<Summary> {
    sqlx::query(
        "INSERT INTO event (id, created_by, company_id, kind, subject) VALUES ($1,$2,$3,$4,$5)",
    )
    .bind(Uuid::now_v7())
    .bind(OWNER)
    .bind(COMPANY)
    .bind(kind)
    .bind(subject)
    .execute(pool)
    .await
    .unwrap();
    deliveries::fan_out(
        app,
        FanOutInput {
            company_id: COMPANY,
            limit: None,
        },
    )
    .await
    .unwrap();
    let claimed = deliveries::claim(
        app,
        ClaimInput {
            company_id: COMPANY,
            subscribers: Some(vec!["automation".into()]),
            limit: Some(50),
            lease_ttl_ms: Some(60_000),
        },
    )
    .await
    .unwrap();
    let mut out = Vec::new();
    for delivery in claimed {
        out.push(
            run_consumer::<RunForEvent>(app, &delivery.lease(), ConsumeInput)
                .await
                .unwrap(),
        );
    }
    out
}
