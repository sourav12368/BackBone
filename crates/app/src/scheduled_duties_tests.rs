//! A duty and a project working together through the real calls (decision 0041): the one
//! place both plugins are linked.
use crate::plugins::{migrate_all, register_calls};
use backbone_core::actions::{ActionError, Ctx, run};
use backbone_plugin_my_work::actions::{Cadence, DutyInput, DutySave};
use backbone_plugin_my_work::scheduled::{Pass, run_due};
use sqlx::PgPool;
use uuid::Uuid;

const OWNER: Uuid = Uuid::from_u128(0x11);
const MATE: Uuid = Uuid::from_u128(0x12);
const PROJECT: Uuid = Uuid::from_u128(0xc1);
static OWNER_HASH: [u8; 32] = [0x11; 32];

async fn setup(pool: &PgPool) {
    migrate_all(pool).await.unwrap();
    register_calls().unwrap();
    sqlx::raw_sql(
        r#"
        INSERT INTO company (id,created_by,name,timezone,currency,week_start,country)
        VALUES ('00000000-0000-0000-0000-0000000000a1','00000000-0000-0000-0000-000000000011','One','UTC','GBP',1,'GB');
        INSERT INTO person (id,company_id,created_by,name,email,status) VALUES
          ('00000000-0000-0000-0000-000000000011','00000000-0000-0000-0000-0000000000a1','00000000-0000-0000-0000-000000000011','Owner','o@example.invalid','active'),
          ('00000000-0000-0000-0000-000000000012','00000000-0000-0000-0000-0000000000a1','00000000-0000-0000-0000-000000000011','Mate','m@example.invalid','active');
        INSERT INTO session (id,created_by,person_id,token_hash,expires_at)
        SELECT gen_random_uuid(),id,id,decode(repeat(right(id::text,2),32),'hex'),now()+interval '1 hour' FROM person;
        INSERT INTO team (id,created_by,name,manager_id)
        VALUES ('00000000-0000-0000-0000-0000000000b1','00000000-0000-0000-0000-000000000011','Crew','00000000-0000-0000-0000-000000000011');
        INSERT INTO team_member (id,created_by,team_id,person_id) SELECT gen_random_uuid(),id,'00000000-0000-0000-0000-0000000000b1',id FROM person;
        INSERT INTO plugin_state (id,created_by,plugin,enabled) VALUES
          (gen_random_uuid(),'00000000-0000-0000-0000-000000000011','my_work',true),
          (gen_random_uuid(),'00000000-0000-0000-0000-000000000011','projects',true);
        INSERT INTO person_grant (id,created_by,person_id,capability,scope)
        VALUES (gen_random_uuid(),'00000000-0000-0000-0000-000000000011','00000000-0000-0000-0000-000000000011','my_work.duties','team'),
               (gen_random_uuid(),'00000000-0000-0000-0000-000000000011','00000000-0000-0000-0000-000000000011','projects.edit','team');
        INSERT INTO projects_project (id,created_by,company_id,owner_id,name)
        VALUES ('00000000-0000-0000-0000-0000000000c1','00000000-0000-0000-0000-000000000011',
                '00000000-0000-0000-0000-0000000000a1','00000000-0000-0000-0000-000000000011','Home');
        INSERT INTO projects_member (id,created_by,project_id,person_id)
        SELECT gen_random_uuid(),id,'00000000-0000-0000-0000-0000000000c1',id FROM person;
        "#,
    )
    .execute(pool)
    .await
    .unwrap();
}

async fn save(pool: &PgPool, project: Uuid, assignee: Uuid) -> Result<Uuid, ActionError> {
    let start: String = sqlx::query_scalar("SELECT to_char(now()::date, 'YYYY-MM-DD')")
        .fetch_one(pool)
        .await
        .unwrap();
    run::<DutySave>(
        &Ctx {
            pool,
            session_hash: &OWNER_HASH,
        },
        DutyInput {
            id: None,
            title: "Water plants".into(),
            assignee,
            cadence: Cadence::Daily,
            starts_on: start,
            ends_on: None,
            project: Some(project),
            go_ahead: true,
        },
    )
    .await
}

async fn tasks(pool: &PgPool) -> i64 {
    sqlx::query_scalar("SELECT count(*) FROM projects_task")
        .fetch_one(pool)
        .await
        .unwrap()
}

#[sqlx::test(migrations = false)]
async fn a_duty_creates_one_real_task_with_one_event_and_one_audit_entry(pool: PgPool) {
    setup(&pool).await;
    save(&pool, PROJECT, MATE).await.unwrap();
    assert_eq!(
        run_due(&pool).await.unwrap(),
        Pass {
            created: 1,
            refused: 0
        }
    );
    assert_eq!(run_due(&pool).await.unwrap(), Pass::default());
    let (task, assignee, creator): (Uuid, Uuid, Uuid) =
        sqlx::query_as("SELECT id, assignee_id, created_by FROM projects_task")
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!((assignee, creator), (MATE, OWNER));
    let recorded: Uuid = sqlx::query_scalar("SELECT task_id FROM my_work_occurrence")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(recorded, task);
    let events: i64 =
        sqlx::query_scalar("SELECT count(*) FROM event WHERE kind='task.created' AND subject=$1")
            .bind(task)
            .fetch_one(&pool)
            .await
            .unwrap();
    let audits: i64 =
        sqlx::query_scalar("SELECT count(*) FROM audit_entry WHERE action='my_work.duty_occurrence'")
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!((events, audits), (1, 1));
}

#[sqlx::test(migrations = false)]
async fn a_delegator_who_loses_project_access_or_a_missing_project_creates_nothing(pool: PgPool) {
    setup(&pool).await;
    // A project that does not exist is refused at save, with nothing recorded.
    assert!(matches!(
        save(&pool, Uuid::from_u128(0xdead), MATE).await,
        Err(ActionError::NotFound)
    ));
    let go_aheads: i64 = sqlx::query_scalar("SELECT count(*) FROM scheduler_delegation")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(go_aheads, 0);
    // A go-ahead given, then projects.edit taken away: the run fails closed.
    save(&pool, PROJECT, MATE).await.unwrap();
    sqlx::query("DELETE FROM person_grant WHERE capability='projects.edit'")
        .execute(&pool)
        .await
        .unwrap();
    let pass = run_due(&pool).await.unwrap();
    assert_eq!((pass.created, pass.refused), (0, 1));
    assert_eq!(tasks(&pool).await, 0);
    let occurrences: i64 = sqlx::query_scalar("SELECT count(*) FROM my_work_occurrence")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(occurrences, 0);
}

#[sqlx::test(migrations = false)]
async fn an_assignee_who_left_the_project_is_refused_at_save_and_at_run(pool: PgPool) {
    setup(&pool).await;
    save(&pool, PROJECT, MATE).await.unwrap();
    sqlx::query("DELETE FROM projects_member WHERE person_id=$1")
        .bind(MATE)
        .execute(&pool)
        .await
        .unwrap();
    let pass = run_due(&pool).await.unwrap();
    assert_eq!((pass.created, pass.refused), (0, 1));
    assert_eq!(tasks(&pool).await, 0);
    assert!(save(&pool, PROJECT, MATE).await.is_err());
}
