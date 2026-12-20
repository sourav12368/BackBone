//! Shared fixtures for this plugin's tests.
use backbone_core::actions::Ctx;
use sqlx::PgPool;
use uuid::Uuid;

pub const COMPANY: Uuid = Uuid::from_u128(0xa1);
pub const OWNER: Uuid = Uuid::from_u128(0x11);
pub const MATE: Uuid = Uuid::from_u128(0x12);
pub const OUTSIDER: Uuid = Uuid::from_u128(0x13);
pub const LEFT: Uuid = Uuid::from_u128(0x14);

/// OWNER and MATE share a team, OUTSIDER does not, LEFT is no longer active.
pub async fn fixture(pool: &PgPool, scope: &str) {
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
        VALUES (gen_random_uuid(),'00000000-0000-0000-0000-000000000011','projects',true);
        "#,
    )
    .execute(pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO person_grant (id,created_by,person_id,capability,scope)
         SELECT gen_random_uuid(),id,id,'projects.edit',$1 FROM person
         WHERE id<>'00000000-0000-0000-0000-000000000013'",
    )
    .bind(scope)
    .execute(pool)
    .await
    .unwrap();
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

/// Apply `deploy/init-app.sh` plus the pending `projects_task.revision` column grants
/// (which live in the shared `deploy/init-app.sh` script outside this lane) and return a
/// pool whose every connection runs as `SET ROLE app`.
pub async fn as_app_with_task_revision_grants(pool: &PgPool) -> PgPool {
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
    sqlx::raw_sql("GRANT SELECT (revision), UPDATE (revision) ON projects_task TO app;")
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

pub const FOREIGN: Uuid = Uuid::from_u128(0x21);
pub const FOREIGN_PROJECT: Uuid = Uuid::from_u128(0xe1);

/// A second company with one person who owns one project. An install has a single
/// company, so lift that guard here to prove the actions refuse to cross companies.
pub async fn foreign_company(pool: &PgPool) {
    sqlx::raw_sql(
        r#"
        DROP INDEX company_single_install;
        INSERT INTO company (id,created_by,name,timezone,currency,week_start,country)
        VALUES ('00000000-0000-0000-0000-0000000000a2','00000000-0000-0000-0000-000000000011','Two','UTC','GBP',1,'GB');
        INSERT INTO person (id,company_id,created_by,name,email,status)
        VALUES ('00000000-0000-0000-0000-000000000021','00000000-0000-0000-0000-0000000000a2',
                '00000000-0000-0000-0000-000000000011','Foreign','f@example.invalid','active');
        INSERT INTO projects_project (id,created_by,company_id,owner_id,name)
        VALUES ('00000000-0000-0000-0000-0000000000e1','00000000-0000-0000-0000-000000000021',
                '00000000-0000-0000-0000-0000000000a2','00000000-0000-0000-0000-000000000021','Foreign project');
        INSERT INTO projects_member (id,created_by,project_id,person_id)
        VALUES (gen_random_uuid(),'00000000-0000-0000-0000-000000000021',
                '00000000-0000-0000-0000-0000000000e1','00000000-0000-0000-0000-000000000021');
        "#,
    )
    .execute(pool)
    .await
    .unwrap();
}
