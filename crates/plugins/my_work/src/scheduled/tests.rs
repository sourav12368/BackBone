use super::*;
use crate::actions::tests::{MATE, OWNER, OWNER_HASH, ctx, fixture};
use crate::actions::{Cadence, DutyInput, DutySave};
use backbone_core::actions::run;
use backbone_core::calls::{CallFuture, CallOutput};
use serde_json::Value;

const PROJECT: Uuid = Uuid::from_u128(0x77);

/// Stand-ins for the two Projects calls: they are only reachable through core, and this
/// crate may not depend on Projects. The real ones are tested in the Projects crate and
/// together with this action in the app crate.
fn destination<'a, 'b>(_: &'a Access, input: Value, _: &'a mut Tx<'b>) -> CallFuture<'a> {
    Box::pin(async move {
        match input["project"].as_str().map(str::parse::<Uuid>) {
            Some(Ok(project)) if project == PROJECT => Ok(CallOutput::default()),
            _ => Err(ActionError::NotFound),
        }
    })
}

fn create<'a, 'b>(_: &'a Access, input: Value, tx: &'a mut Tx<'b>) -> CallFuture<'a> {
    Box::pin(async move {
        sqlx::query(
            "INSERT INTO stub_task (id, assignee, title, due_on) VALUES ($1,$2,$3,$4::text::date)
             ON CONFLICT (id) DO NOTHING",
        )
        .bind(input["key"].as_str().and_then(|k| k.parse::<Uuid>().ok()))
        .bind(
            input["assignee"]
                .as_str()
                .and_then(|k| k.parse::<Uuid>().ok()),
        )
        .bind(input["title"].as_str())
        .bind(input["due_on"].as_str())
        .execute(&mut **tx)
        .await?;
        Ok(CallOutput::default())
    })
}

async fn setup(pool: &PgPool) {
    fixture(pool, "team").await;
    calls::register("projects.destination_check", destination).unwrap();
    calls::register("projects.task_create_scheduled", create).unwrap();
    sqlx::raw_sql(
        "CREATE TABLE stub_task (id uuid PRIMARY KEY, assignee uuid, title text, due_on date);
         INSERT INTO plugin_state (id,created_by,plugin,enabled)
         VALUES (gen_random_uuid(),'00000000-0000-0000-0000-000000000011','projects',true);",
    )
    .execute(pool)
    .await
    .unwrap();
}

async fn days_ago(pool: &PgPool, days: i32) -> String {
    sqlx::query_scalar("SELECT to_char(now()::date - $1, 'YYYY-MM-DD')")
        .bind(days)
        .fetch_one(pool)
        .await
        .unwrap()
}

fn input(starts_on: String, cadence: Cadence, go_ahead: bool) -> DutyInput {
    DutyInput {
        id: None,
        title: "Water plants".into(),
        assignee: MATE,
        cadence,
        starts_on,
        ends_on: None,
        project: Some(PROJECT),
        go_ahead,
    }
}

async fn count(pool: &PgPool, table: &str) -> i64 {
    let sql = match table {
        "my_work_occurrence" => "SELECT count(*) FROM my_work_occurrence",
        "my_work_duty" => "SELECT count(*) FROM my_work_duty",
        "scheduler_delegation" => "SELECT count(*) FROM scheduler_delegation",
        _ => "SELECT count(*) FROM stub_task",
    };
    sqlx::query_scalar(sql).fetch_one(pool).await.unwrap()
}

async fn daily(pool: &PgPool, back: i32, go_ahead: bool) -> Uuid {
    let start = days_ago(pool, back).await;
    run::<DutySave>(
        &ctx(pool, &OWNER_HASH),
        input(start, Cadence::Daily, go_ahead),
    )
    .await
    .unwrap()
}

#[sqlx::test(migrations = "../../../migrations/core")]
async fn a_go_ahead_makes_todays_task_once_and_nothing_before_it(pool: PgPool) {
    setup(&pool).await;
    daily(&pool, 3, true).await;
    assert_eq!(
        run_due(&pool).await.unwrap(),
        Pass {
            created: 1,
            refused: 0
        }
    );
    assert_eq!(run_due(&pool).await.unwrap(), Pass::default());
    assert_eq!(
        (
            count(&pool, "my_work_occurrence").await,
            count(&pool, "stub_task").await
        ),
        (1, 1)
    );
}

#[sqlx::test(migrations = "../../../migrations/core")]
async fn catch_up_after_downtime_fills_each_missed_date_once(pool: PgPool) {
    setup(&pool).await;
    daily(&pool, 3, true).await;
    sqlx::query("UPDATE scheduler_delegation SET created_at = created_at - interval '3 days'")
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(run_due(&pool).await.unwrap().created, 4);
    assert_eq!(run_due(&pool).await.unwrap().created, 0);
    assert_eq!(
        (
            count(&pool, "my_work_occurrence").await,
            count(&pool, "stub_task").await
        ),
        (4, 4)
    );
}

#[sqlx::test(migrations = "../../../migrations/core")]
async fn two_workers_on_one_date_make_one_task(pool: PgPool) {
    setup(&pool).await;
    let duty = daily(&pool, 0, true).await;
    let delegation = Delegation::live(&pool, "my_work", duty)
        .await
        .unwrap()
        .unwrap();
    let today = days_ago(&pool, 0).await;
    let mk = || OccurrenceInput {
        duty,
        local_date: today.clone(),
    };
    let (a, b) = tokio::join!(
        run_scheduled::<DutyOccurrence>(&pool, &delegation, mk()),
        run_scheduled::<DutyOccurrence>(&pool, &delegation, mk()),
    );
    assert_eq!(a.unwrap(), b.unwrap());
    assert_eq!(
        (
            count(&pool, "my_work_occurrence").await,
            count(&pool, "stub_task").await
        ),
        (1, 1)
    );
}

#[sqlx::test(migrations = "../../../migrations/core")]
async fn a_changed_duty_or_a_withdrawn_go_ahead_creates_nothing(pool: PgPool) {
    setup(&pool).await;
    let duty = daily(&pool, 0, true).await;
    let old = Delegation::live(&pool, "my_work", duty)
        .await
        .unwrap()
        .unwrap();
    // Editing what the duty does ends the go-ahead; a saved-again duty without one stays idle.
    let mut edit = input(days_ago(&pool, 1).await, Cadence::Daily, false);
    edit.id = Some(duty);
    run::<DutySave>(&ctx(&pool, &OWNER_HASH), edit)
        .await
        .unwrap();
    assert_eq!(run_due(&pool).await.unwrap(), Pass::default());
    let today = days_ago(&pool, 0).await;
    let stale = OccurrenceInput {
        duty,
        local_date: today,
    };
    assert!(matches!(
        run_scheduled::<DutyOccurrence>(&pool, &old, stale).await,
        Err(ActionError::Denied)
    ));
    assert_eq!(
        (
            count(&pool, "my_work_occurrence").await,
            count(&pool, "stub_task").await
        ),
        (0, 0)
    );
}

#[sqlx::test(migrations = "../../../migrations/core")]
async fn only_due_dates_that_have_arrived_may_run(pool: PgPool) {
    setup(&pool).await;
    let start = days_ago(&pool, 10).await;
    // The day after the start, so the start itself is never one of the duty's dates.
    let weekday = sqlx::query_scalar::<_, i32>("SELECT extract(isodow FROM now()::date - 9)::int")
        .fetch_one(&pool)
        .await
        .unwrap()
        .try_into()
        .unwrap();
    let duty = run::<DutySave>(
        &ctx(&pool, &OWNER_HASH),
        input(start.clone(), Cadence::Weekly { weekday }, true),
    )
    .await
    .unwrap();
    let delegation = Delegation::live(&pool, "my_work", duty)
        .await
        .unwrap()
        .unwrap();
    let future = sqlx::query_scalar::<_, String>("SELECT to_char(now()::date + 7, 'YYYY-MM-DD')")
        .fetch_one(&pool)
        .await
        .unwrap();
    // A day that is not one of the duty's dates, and a date still to come.
    for date in [start.clone(), future] {
        let r = run_scheduled::<DutyOccurrence>(
            &pool,
            &delegation,
            OccurrenceInput {
                duty,
                local_date: date,
            },
        )
        .await;
        assert!(r.is_err(), "{r:?}");
    }
    let bad = OccurrenceInput {
        duty,
        local_date: "2027-13-01".into(),
    };
    assert!(matches!(
        run_scheduled::<DutyOccurrence>(&pool, &delegation, bad).await,
        Err(ActionError::Invalid)
    ));
}

#[sqlx::test(migrations = "../../../migrations/core")]
async fn either_plugin_switched_off_stops_the_run_and_it_resumes_after(pool: PgPool) {
    setup(&pool).await;
    daily(&pool, 0, true).await;
    for off in ["projects", "my_work"] {
        sqlx::query("UPDATE plugin_state SET enabled=false WHERE plugin=$1")
            .bind(off)
            .execute(&pool)
            .await
            .unwrap();
        assert_eq!(run_due(&pool).await.unwrap().created, 0, "{off}");
        sqlx::query("UPDATE plugin_state SET enabled=true WHERE plugin=$1")
            .bind(off)
            .execute(&pool)
            .await
            .unwrap();
    }
    assert_eq!(count(&pool, "stub_task").await, 0);
    assert_eq!(run_due(&pool).await.unwrap().created, 1);
}

#[sqlx::test(migrations = "../../../migrations/core")]
async fn a_lost_grant_stops_the_run(pool: PgPool) {
    setup(&pool).await;
    daily(&pool, 0, true).await;
    sqlx::query("DELETE FROM person_grant WHERE person_id=$1")
        .bind(OWNER)
        .execute(&pool)
        .await
        .unwrap();
    let pass = run_due(&pool).await.unwrap();
    assert_eq!((pass.created, pass.refused), (0, 1));
    assert_eq!(count(&pool, "stub_task").await, 0);
}

#[sqlx::test(migrations = "../../../migrations/core")]
async fn saving_with_a_go_ahead_checks_the_destination_first(pool: PgPool) {
    setup(&pool).await;
    let c = ctx(&pool, &OWNER_HASH);
    let start = days_ago(&pool, 0).await;
    let mut unknown = input(start.clone(), Cadence::Daily, true);
    unknown.project = Some(Uuid::from_u128(0x78));
    assert!(matches!(
        run::<DutySave>(&c, unknown).await,
        Err(ActionError::NotFound)
    ));
    let mut none = input(start, Cadence::Daily, true);
    none.project = None;
    assert!(matches!(
        run::<DutySave>(&c, none).await,
        Err(ActionError::Invalid)
    ));
    assert_eq!(count(&pool, "my_work_duty").await, 0);
    assert_eq!(count(&pool, "scheduler_delegation").await, 0);
}
