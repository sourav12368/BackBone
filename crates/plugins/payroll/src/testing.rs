//! Shared fixtures for this plugin's tests. All names and numbers are invented.
use crate::actions::{
    pay_item::{self, Kind, PayItemInput},
    run::{self as runs, InputSetInput, RunRef},
    salary::{self, SalaryInput},
};
use backbone_core::actions::{Ctx, run};
use sqlx::PgPool;
use uuid::Uuid;

/// Prepares runs and sets pay up: `payroll.view`, `.run` and `.setup`, all scope.
pub const OWNER: Uuid = Uuid::from_u128(0x11);
/// Approves and locks: `payroll.view` and `.approve`, all scope. Never prepares.
pub const MATE: Uuid = Uuid::from_u128(0x12);
/// Ordinary staff: `payroll.view` at own scope only.
pub const OUTSIDER: Uuid = Uuid::from_u128(0x13);
pub const LEFT: Uuid = Uuid::from_u128(0x14);
pub const FOREIGN: Uuid = Uuid::from_u128(0x21);

pub static OWNER_HASH: [u8; 32] = [0x11; 32];
pub static MATE_HASH: [u8; 32] = [0x12; 32];
pub static OUTSIDER_HASH: [u8; 32] = [0x13; 32];

pub async fn fixture(pool: &PgPool) {
    backbone_core::fields::install_test_key();
    crate::migrate(pool).await.unwrap();
    sqlx::raw_sql(
        r#"
        INSERT INTO company (id,created_by,name,timezone,currency,week_start,country)
        VALUES ('00000000-0000-0000-0000-0000000000a1','00000000-0000-0000-0000-000000000011','One','UTC','GBP',1,'GB');
        INSERT INTO person (id,company_id,created_by,name,email,status) VALUES
          ('00000000-0000-0000-0000-000000000011','00000000-0000-0000-0000-0000000000a1','00000000-0000-0000-0000-000000000011','Owen Owner','o@example.invalid','active'),
          ('00000000-0000-0000-0000-000000000012','00000000-0000-0000-0000-0000000000a1','00000000-0000-0000-0000-000000000011','Mia Mate','m@example.invalid','active'),
          ('00000000-0000-0000-0000-000000000013','00000000-0000-0000-0000-0000000000a1','00000000-0000-0000-0000-000000000011','Otto Outsider','x@example.invalid','active'),
          ('00000000-0000-0000-0000-000000000014','00000000-0000-0000-0000-0000000000a1','00000000-0000-0000-0000-000000000011','Lena Left','e@example.invalid','inactive');
        INSERT INTO session (id,created_by,person_id,token_hash,expires_at)
        SELECT gen_random_uuid(),id,id,decode(repeat(right(id::text,2),32),'hex'),now()+interval '1 hour' FROM person;
        INSERT INTO team (id,created_by,name,manager_id)
        VALUES ('00000000-0000-0000-0000-0000000000b1','00000000-0000-0000-0000-000000000011','Crew','00000000-0000-0000-0000-000000000011');
        INSERT INTO team_member (id,created_by,team_id,person_id) VALUES
          (gen_random_uuid(),'00000000-0000-0000-0000-000000000011','00000000-0000-0000-0000-0000000000b1','00000000-0000-0000-0000-000000000011'),
          (gen_random_uuid(),'00000000-0000-0000-0000-000000000011','00000000-0000-0000-0000-0000000000b1','00000000-0000-0000-0000-000000000012');
        INSERT INTO plugin_state (id,created_by,plugin,enabled)
        VALUES (gen_random_uuid(),'00000000-0000-0000-0000-000000000011','people',true),
               (gen_random_uuid(),'00000000-0000-0000-0000-000000000011','payroll',true);
        "#,
    )
    .execute(pool)
    .await
    .unwrap();
    for capability in ["payroll.view", "payroll.run", "payroll.setup"] {
        grant(pool, OWNER, capability, "all").await;
    }
    for capability in ["payroll.view", "payroll.approve"] {
        grant(pool, MATE, capability, "all").await;
    }
    grant(pool, OUTSIDER, "payroll.view", "own").await;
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

pub fn ctx<'a>(pool: &'a PgPool, hash: &'static [u8; 32]) -> Ctx<'a> {
    Ctx {
        pool,
        session_hash: hash,
    }
}

/// Events and audit entries so far; a refused action must leave both untouched.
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

/// The fixture month's pay items: base, overtime, bonus (earnings), tax and pension
/// (deductions). Amounts are whole minor units (pence).
pub const ITEMS: [(&str, &str, Kind, &str); 5] = [
    ("base", "Basic pay", Kind::Earning, "salary"),
    (
        "overtime",
        "Overtime",
        Kind::Earning,
        "round(salary / 160 * overtime_hours * 1.5, 0)",
    ),
    (
        "bonus",
        "Sales bonus",
        Kind::Earning,
        "if(sales >= 10000, min(sales / 100, 5000), 0)",
    ),
    (
        "tax",
        "Income tax",
        Kind::Deduction,
        "round(max(base + overtime + bonus - 100000, 0) * 0.2, 0)",
    ),
    (
        "pension",
        "Pension",
        Kind::Deduction,
        "round(min(base, 400000) * 0.05, 0)",
    ),
];

/// (person, salary, overtime_hours, sales) for the fixture month, with the results the
/// formulas above must give, worked by hand:
/// OWNER 3000.00: gross 3283.25, deductions 606.65, net 2676.60.
/// MATE 2549.99: gross 2717.33, deductions 470.97, net 2246.36.
/// OUTSIDER 1875.50: gross 1876.50, deductions 269.08, net 1607.42.
pub const STAFF: [(Uuid, i64, i64, i64); 3] = [
    (OWNER, 300_000, 10, 20_000),
    (MATE, 254_999, 7, 9_999),
    (OUTSIDER, 187_550, 0, 10_000),
];

/// Pay items and salaries for the fixture staff, set up through the actions as OWNER.
pub async fn pay_setup(pool: &PgPool) {
    let boss = ctx(pool, &OWNER_HASH);
    for (name, label, kind, formula) in ITEMS {
        run::<pay_item::Save>(
            &boss,
            PayItemInput {
                id: None,
                name: name.into(),
                label: label.into(),
                kind,
                formula: formula.into(),
                active: true,
            },
        )
        .await
        .unwrap();
    }
    for (person, salary, _, _) in STAFF {
        run::<salary::Set>(
            &boss,
            SalaryInput {
                person,
                salary,
                bank_account: Some(format!("1234567{}", person.as_u128() % 10)),
                bank_sort_code: Some("12-34-56".into()),
            },
        )
        .await
        .unwrap();
    }
}

/// A draft run for 2027-01 with every input set, not yet calculated.
pub async fn draft_run(pool: &PgPool) -> Uuid {
    let boss = ctx(pool, &OWNER_HASH);
    let id = run::<runs::Create>(
        &boss,
        runs::CreateInput {
            period: "2027-01".into(),
        },
    )
    .await
    .unwrap();
    for (person, _, overtime, sales) in STAFF {
        for (name, value) in [("overtime_hours", overtime), ("sales", sales)] {
            run::<runs::InputSet>(
                &boss,
                InputSetInput {
                    run: id,
                    person,
                    name: name.into(),
                    value,
                },
            )
            .await
            .unwrap();
        }
    }
    id
}

/// Move a fresh fixture month to `state`: `draft` (calculated), `review`, `approved`, `locked`.
pub async fn month_in(pool: &PgPool, state: &str) -> Uuid {
    pay_setup(pool).await;
    let id = draft_run(pool).await;
    let (boss, mate) = (ctx(pool, &OWNER_HASH), ctx(pool, &MATE_HASH));
    run::<runs::Calculate>(&boss, RunRef { run: id })
        .await
        .unwrap();
    for target in ["review", "approved", "locked"] {
        if state == "draft" {
            break;
        }
        match target {
            "review" => run::<runs::Submit>(&boss, RunRef { run: id })
                .await
                .map(drop),
            "approved" => run::<runs::Approve>(&mate, RunRef { run: id })
                .await
                .map(drop),
            _ => run::<runs::Lock>(&mate, RunRef { run: id }).await.map(drop),
        }
        .unwrap();
        if target == state {
            break;
        }
    }
    id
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
