//! Shared fixtures for this plugin's tests. All names and numbers are invented.
use backbone_core::actions::Ctx;
use sqlx::PgPool;
use uuid::Uuid;

pub const COMPANY: Uuid = Uuid::from_u128(0xa1);
pub const OWNER: Uuid = Uuid::from_u128(0x11);
pub const MATE: Uuid = Uuid::from_u128(0x12);
pub const OUTSIDER: Uuid = Uuid::from_u128(0x13);
pub const LEFT: Uuid = Uuid::from_u128(0x14);
pub const FOREIGN: Uuid = Uuid::from_u128(0x21);

pub const CAPABILITIES: [&str; 7] = [
    "people.view",
    "people.edit",
    "people.identity",
    "people.attend",
    "people.leave",
    "people.approve",
    "people.configure",
];

/// OWNER and MATE share a team, OUTSIDER does not, LEFT is no longer active. Everyone but
/// OUTSIDER and LEFT holds every people capability at `scope`.
pub async fn fixture(pool: &PgPool, scope: &str) {
    backbone_core::fields::install_test_key();
    crate::migrate(pool).await.unwrap();
    sqlx::raw_sql(
        r#"
        INSERT INTO company (id,created_by,name,timezone,currency,week_start,country)
        VALUES ('00000000-0000-0000-0000-0000000000a1','00000000-0000-0000-0000-000000000011','One','UTC','GBP',1,'GB');
        INSERT INTO person (id,company_id,created_by,name,email,status) VALUES
          ('00000000-0000-0000-0000-000000000011','00000000-0000-0000-0000-0000000000a1','00000000-0000-0000-0000-000000000011','Owner','o@example.invalid','active'),
          ('00000000-0000-0000-0000-000000000012','00000000-0000-0000-0000-0000000000a1','00000000-0000-0000-0000-000000000011','Mate','m@example.invalid','active'),
          ('00000000-0000-0000-0000-000000000013','00000000-0000-0000-0000-0000000000a1','00000000-0000-0000-0000-000000000011','Outsider','x@example.invalid','active'),
          ('00000000-0000-0000-0000-000000000014','00000000-0000-0000-0000-0000000000a1','00000000-0000-0000-0000-000000000011','Left','e@example.invalid','inactive');
        INSERT INTO session (id,created_by,person_id,token_hash,expires_at)
        SELECT gen_random_uuid(),id,id,decode(repeat(right(id::text,2),32),'hex'),now()+interval '1 hour' FROM person;
        INSERT INTO team (id,created_by,name,manager_id)
        VALUES ('00000000-0000-0000-0000-0000000000b1','00000000-0000-0000-0000-000000000011','Crew','00000000-0000-0000-0000-000000000011');
        INSERT INTO team_member (id,created_by,team_id,person_id) VALUES
          (gen_random_uuid(),'00000000-0000-0000-0000-000000000011','00000000-0000-0000-0000-0000000000b1','00000000-0000-0000-0000-000000000011'),
          (gen_random_uuid(),'00000000-0000-0000-0000-000000000011','00000000-0000-0000-0000-0000000000b1','00000000-0000-0000-0000-000000000012');
        INSERT INTO plugin_state (id,created_by,plugin,enabled)
        VALUES (gen_random_uuid(),'00000000-0000-0000-0000-000000000011','people',true);
        "#,
    )
    .execute(pool)
    .await
    .unwrap();
    for person in [OWNER, MATE] {
        for capability in CAPABILITIES {
            grant(pool, person, capability, scope).await;
        }
    }
}

pub async fn grant(pool: &PgPool, person: Uuid, capability: &str, scope: &str) {
    sqlx::query(
        "INSERT INTO person_grant (id,created_by,person_id,capability,scope)
         VALUES (gen_random_uuid(),$1,$1,$2,$3)",
    )
    .bind(person)
    .bind(capability)
    .bind(scope)
    .execute(pool)
    .await
    .unwrap();
}

pub async fn revoke(pool: &PgPool, person: Uuid, capability: &str) {
    sqlx::query("DELETE FROM person_grant WHERE person_id=$1 AND capability=$2")
        .bind(person)
        .bind(capability)
        .execute(pool)
        .await
        .unwrap();
}

/// Give `person` a staff profile directly, bypassing the action, for tests of other actions.
pub async fn employee(pool: &PgPool, person: Uuid) -> Uuid {
    let id = Uuid::now_v7();
    sqlx::query(
        "INSERT INTO people_employee (id,created_by,company_id,person_id,job_title,start_date)
         VALUES ($1,$2,$3,$4,'Clerk','2020-01-06')",
    )
    .bind(id)
    .bind(OWNER)
    .bind(COMPANY)
    .bind(person)
    .execute(pool)
    .await
    .unwrap();
    id
}

pub fn ctx<'a>(pool: &'a PgPool, hash: &'static [u8; 32]) -> Ctx<'a> {
    Ctx {
        pool,
        session_hash: hash,
    }
}

pub static OWNER_HASH: [u8; 32] = [0x11; 32];
pub static MATE_HASH: [u8; 32] = [0x12; 32];
pub static OUTSIDER_HASH: [u8; 32] = [0x13; 32];

/// Rows a refused action must leave untouched, plus events and audit entries.
pub async fn event_audit_counts(pool: &PgPool) -> (i64, i64) {
    sqlx::query_as("SELECT (SELECT count(*) FROM event),(SELECT count(*) FROM audit_entry)")
        .fetch_one(pool)
        .await
        .unwrap()
}

/// A second company with one person. An install has a single company, so lift that guard
/// here to prove the actions refuse to cross companies.
pub async fn foreign_company(pool: &PgPool) {
    sqlx::raw_sql(
        r#"
        DROP INDEX company_single_install;
        INSERT INTO company (id,created_by,name,timezone,currency,week_start,country)
        VALUES ('00000000-0000-0000-0000-0000000000a2','00000000-0000-0000-0000-000000000011','Two','UTC','GBP',1,'GB');
        INSERT INTO person (id,company_id,created_by,name,email,status)
        VALUES ('00000000-0000-0000-0000-000000000021','00000000-0000-0000-0000-0000000000a2',
                '00000000-0000-0000-0000-000000000011','Foreign','f@example.invalid','active');
        "#,
    )
    .execute(pool)
    .await
    .unwrap();
}

/// Invented leave type with a ten-day default.
pub async fn leave_type(pool: &PgPool, name: &str) -> Uuid {
    let id = Uuid::now_v7();
    sqlx::query(
        "INSERT INTO people_leave_type (id,created_by,company_id,name,paid,default_days)
         VALUES ($1,$2,$3,$4,true,10)",
    )
    .bind(id)
    .bind(OWNER)
    .bind(COMPANY)
    .bind(name)
    .execute(pool)
    .await
    .unwrap();
    id
}

pub async fn balance(pool: &PgPool, person: Uuid, leave_type: Uuid, year: i32, days: i32) {
    sqlx::query(
        "INSERT INTO people_leave_balance (id,created_by,company_id,person_id,leave_type_id,year,allowance_days)
         VALUES (gen_random_uuid(),$1,$2,$3,$4,$5,$6)",
    )
    .bind(OWNER)
    .bind(COMPANY)
    .bind(person)
    .bind(leave_type)
    .bind(year)
    .bind(days)
    .execute(pool)
    .await
    .unwrap();
}

/// An invented public holiday on Wednesday 6 January 2027.
pub async fn holiday(pool: &PgPool, country: &str, on: &str) {
    sqlx::query(
        "INSERT INTO people_holiday (id,created_by,company_id,country,on_date,name)
         VALUES (gen_random_uuid(),$1,$2,$3,$4::text::date,'Midweek Day')",
    )
    .bind(OWNER)
    .bind(COMPANY)
    .bind(country)
    .bind(on)
    .execute(pool)
    .await
    .unwrap();
}

/// Apply `deploy/init-app.sh` verbatim and return a pool whose every connection runs as `SET ROLE app`.
pub async fn as_app(pool: &PgPool) -> PgPool {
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
