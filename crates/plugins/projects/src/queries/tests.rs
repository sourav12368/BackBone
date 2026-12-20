use super::*;
use crate::actions::tasks::{TaskInput, TaskSave};
use crate::actions::{ProjectInput, Save};
use crate::testing::*;
use backbone_core::actions::run;
use sqlx::PgPool;

async fn project(pool: &PgPool, hash: &'static [u8; 32], name: &str, members: Vec<Uuid>) -> Uuid {
    run::<Save>(
        &ctx(pool, hash),
        ProjectInput {
            id: None,
            name: name.into(),
            starts_on: None,
            ends_on: None,
            members,
        },
    )
    .await
    .unwrap()
}

async fn task(
    pool: &PgPool,
    hash: &'static [u8; 32],
    project: Uuid,
    title: &str,
    assignee: Uuid,
    due_on: &str,
) -> Uuid {
    run::<TaskSave>(
        &ctx(pool, hash),
        TaskInput {
            id: None,
            project,
            title: title.into(),
            assignee,
            due_on: due_on.into(),
        },
    )
    .await
    .unwrap()
}

async fn view_grant(pool: &PgPool, person: Uuid, scope: &str) {
    sqlx::query(
        "INSERT INTO person_grant (id,created_by,person_id,capability,scope)
         VALUES (gen_random_uuid(),$1,$1,'projects.view',$2)",
    )
    .bind(person)
    .bind(scope)
    .execute(pool)
    .await
    .unwrap();
}

async fn titles(pool: &PgPool, hash: &'static [u8; 32], filter: TaskFilter) -> Vec<String> {
    list_tasks(&ctx(pool, hash), filter)
        .await
        .unwrap()
        .into_iter()
        .map(|t| t.title)
        .collect()
}

async fn days(pool: &PgPool, offset: i32) -> String {
    sqlx::query_scalar("SELECT (current_date + $1::int)::text")
        .bind(offset)
        .fetch_one(pool)
        .await
        .unwrap()
}

#[sqlx::test(migrations = "../../../migrations/core")]
async fn each_scope_sees_only_its_own_tasks_in_due_order(pool: PgPool) {
    fixture(&pool, "all").await;
    // OWNER and MATE share a team; OUTSIDER (no edit grant) is on nobody's project.
    let crew = project(&pool, &OWNER_HASH, "Crew job", vec![MATE]).await;
    task(&pool, &OWNER_HASH, crew, "Second", MATE, "2027-02-02").await;
    task(&pool, &OWNER_HASH, crew, "First", OWNER, "2027-01-01").await;
    let solo = project(&pool, &OWNER_HASH, "Solo job", vec![]).await;
    task(&pool, &OWNER_HASH, solo, "Solo task", OWNER, "2027-03-03").await;
    for p in [OWNER, MATE, OUTSIDER] {
        view_grant(&pool, p, "own").await;
    }
    // MATE, a member of one project only; OUTSIDER sees nothing.
    assert_eq!(
        titles(&pool, &MATE_HASH, TaskFilter::default()).await,
        ["First", "Second"]
    );
    assert_eq!(
        titles(&pool, &OUTSIDER_HASH, TaskFilter::default()).await,
        Vec::<String>::new()
    );
    // Own scope for the owner: their two projects.
    assert_eq!(
        titles(&pool, &OWNER_HASH, TaskFilter::default()).await,
        ["First", "Second", "Solo task"]
    );
    // Raising MATE to team scope adds the solo project through the shared team with its owner.
    sqlx::query(
        "UPDATE person_grant SET scope='team' WHERE person_id=$1 AND capability='projects.view'",
    )
    .bind(MATE)
    .execute(&pool)
    .await
    .unwrap();
    assert_eq!(
        titles(&pool, &MATE_HASH, TaskFilter::default()).await,
        ["First", "Second", "Solo task"]
    );
    // All scope for OUTSIDER sees everything.
    sqlx::query(
        "UPDATE person_grant SET scope='all' WHERE person_id=$1 AND capability='projects.view'",
    )
    .bind(OUTSIDER)
    .execute(&pool)
    .await
    .unwrap();
    assert_eq!(
        titles(&pool, &OUTSIDER_HASH, TaskFilter::default())
            .await
            .len(),
        3
    );
}

#[sqlx::test(migrations = "../../../migrations/core")]
async fn filters_narrow_the_list_and_overdue_ignores_done_tasks(pool: PgPool) {
    fixture(&pool, "all").await;
    view_grant(&pool, OWNER, "all").await;
    let p = project(&pool, &OWNER_HASH, "Crew job", vec![MATE]).await;
    let q = project(&pool, &OWNER_HASH, "Other job", vec![MATE]).await;
    let (yesterday, tomorrow) = (days(&pool, -1).await, days(&pool, 1).await);
    let late = task(&pool, &OWNER_HASH, p, "Late", MATE, &yesterday).await;
    let finished = task(&pool, &OWNER_HASH, p, "Finished late", MATE, &yesterday).await;
    task(&pool, &OWNER_HASH, p, "Later", OWNER, &tomorrow).await;
    task(&pool, &OWNER_HASH, q, "Elsewhere", MATE, &yesterday).await;
    sqlx::query("UPDATE projects_task SET status='done' WHERE id=$1")
        .bind(finished)
        .execute(&pool)
        .await
        .unwrap();
    let f = |filter: TaskFilter| titles(&pool, &OWNER_HASH, filter);
    assert_eq!(
        f(TaskFilter {
            project: Some(p),
            ..Default::default()
        })
        .await,
        ["Late", "Finished late", "Later"]
    );
    assert_eq!(
        f(TaskFilter {
            assignee: Some(OWNER),
            ..Default::default()
        })
        .await,
        ["Later"]
    );
    assert_eq!(
        f(TaskFilter {
            status: Some(Column::Done),
            ..Default::default()
        })
        .await,
        ["Finished late"]
    );
    assert_eq!(
        f(TaskFilter {
            overdue: true,
            ..Default::default()
        })
        .await,
        ["Late", "Elsewhere"]
    );
    let rows = list_tasks(
        &ctx(&pool, &OWNER_HASH),
        TaskFilter {
            project: Some(p),
            ..Default::default()
        },
    )
    .await
    .unwrap();
    let flags: Vec<(&str, bool)> = rows.iter().map(|r| (r.title.as_str(), r.overdue)).collect();
    assert_eq!(
        flags,
        [("Late", true), ("Finished late", false), ("Later", false)]
    );
    assert_eq!(
        rows.iter().find(|r| r.id == late).unwrap().due_on,
        yesterday
    );
}

#[sqlx::test(migrations = "../../../migrations/core")]
async fn a_caller_without_view_or_with_the_plugin_off_gets_nothing(pool: PgPool) {
    fixture(&pool, "all").await;
    let p = project(&pool, &OWNER_HASH, "Crew job", vec![]).await;
    task(&pool, &OWNER_HASH, p, "Hidden", OWNER, "2027-01-01").await;
    let denied = list_tasks(&ctx(&pool, &OUTSIDER_HASH), TaskFilter::default()).await;
    assert_eq!(denied, Err(ActionError::Denied));
    view_grant(&pool, OWNER, "all").await;
    assert_eq!(
        titles(&pool, &OWNER_HASH, TaskFilter::default()).await,
        ["Hidden"]
    );
    sqlx::query("UPDATE plugin_state SET enabled=false WHERE plugin='projects'")
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(
        list_tasks(&ctx(&pool, &OWNER_HASH), TaskFilter::default()).await,
        Err(ActionError::PluginDisabled)
    );
}

#[sqlx::test(migrations = "../../../migrations/core")]
async fn the_calendar_groups_a_month_by_day_and_marks_today_in_company_time(pool: PgPool) {
    fixture(&pool, "all").await;
    view_grant(&pool, OWNER, "all").await;
    let p = project(&pool, &OWNER_HASH, "Crew job", vec![MATE]).await;
    task(&pool, &OWNER_HASH, p, "Later", MATE, "2031-03-31").await;
    task(&pool, &OWNER_HASH, p, "Second", MATE, "2031-03-10").await;
    task(&pool, &OWNER_HASH, p, "First", OWNER, "2031-03-10").await;
    task(&pool, &OWNER_HASH, p, "Next month", MATE, "2031-04-01").await;
    task(&pool, &OWNER_HASH, p, "Before", MATE, "2031-02-28").await;
    let c = ctx(&pool, &OWNER_HASH);
    let march = calendar(&c, "2031-03").await.unwrap();
    let shape: Vec<(&str, Vec<&str>)> = march
        .days
        .iter()
        .map(|d| {
            (
                d.date.as_str(),
                d.tasks.iter().map(|t| t.title.as_str()).collect(),
            )
        })
        .collect();
    assert_eq!(
        shape,
        [
            ("2031-03-10", vec!["Second", "First"]),
            ("2031-03-31", vec!["Later"])
        ]
    );
    // "Today" is read in the company's own timezone, whatever the server's is.
    for zone in ["Atlantic/Azores", "Europe/Helsinki"] {
        sqlx::query("UPDATE company SET timezone=$1")
            .bind(zone)
            .execute(&pool)
            .await
            .unwrap();
        let expected: String = sqlx::query_scalar("SELECT (now() AT TIME ZONE $1)::date::text")
            .bind(zone)
            .fetch_one(&pool)
            .await
            .unwrap();
        assert_eq!(
            calendar(&c, "2031-03").await.unwrap().today,
            expected,
            "{zone}"
        );
    }
    // February has 28 days in 2031 and the boundary day is included.
    assert_eq!(calendar(&c, "2031-02").await.unwrap().days.len(), 1);
}

#[sqlx::test(migrations = "../../../migrations/core")]
async fn the_calendar_respects_scope_and_rejects_a_bad_month(pool: PgPool) {
    fixture(&pool, "all").await;
    let p = project(&pool, &OWNER_HASH, "Crew job", vec![]).await;
    task(&pool, &OWNER_HASH, p, "Private", OWNER, "2031-03-10").await;
    view_grant(&pool, MATE, "own").await;
    view_grant(&pool, OWNER, "own").await;
    let mate = calendar(&ctx(&pool, &MATE_HASH), "2031-03").await.unwrap();
    assert!(mate.days.is_empty());
    let owner = calendar(&ctx(&pool, &OWNER_HASH), "2031-03").await.unwrap();
    assert_eq!(owner.days.len(), 1);
    for bad in [
        "2031-13",
        "2031-00",
        "2031",
        "31-03",
        "2031-3",
        "2031-03-01",
    ] {
        assert_eq!(
            calendar(&ctx(&pool, &OWNER_HASH), bad).await,
            Err(ActionError::Invalid),
            "{bad:?}"
        );
    }
    assert_eq!(
        calendar(&ctx(&pool, &OUTSIDER_HASH), "2031-03").await,
        Err(ActionError::Denied)
    );
}

#[sqlx::test(migrations = "../../../migrations/core")]
async fn a_second_company_neither_duplicates_nor_leaks_tasks(pool: PgPool) {
    fixture(&pool, "all").await;
    view_grant(&pool, OWNER, "all").await;
    let p = project(&pool, &OWNER_HASH, "Mine", vec![MATE]).await;
    task(&pool, &OWNER_HASH, p, "Mine one", MATE, "2020-01-01").await;
    task(&pool, &OWNER_HASH, p, "Mine two", MATE, "2099-01-01").await;
    foreign_company(&pool).await;
    sqlx::query(
        "INSERT INTO projects_task (id,created_by,project_id,assignee_id,title,due_on)
         VALUES (gen_random_uuid(),$1,$2,$1,'Theirs','2020-01-01')",
    )
    .bind(FOREIGN)
    .bind(FOREIGN_PROJECT)
    .execute(&pool)
    .await
    .unwrap();
    let all = titles(&pool, &OWNER_HASH, TaskFilter::default()).await;
    assert_eq!(all, vec!["Mine one", "Mine two"]);
    let overdue = titles(
        &pool,
        &OWNER_HASH,
        TaskFilter {
            overdue: true,
            ..Default::default()
        },
    )
    .await;
    assert_eq!(overdue, vec!["Mine one"]);
    let explicit = titles(
        &pool,
        &OWNER_HASH,
        TaskFilter {
            project: Some(FOREIGN_PROJECT),
            assignee: Some(FOREIGN),
            ..Default::default()
        },
    )
    .await;
    assert!(explicit.is_empty());
}

#[sqlx::test(migrations = "../../../migrations/core")]
async fn the_calendar_uses_one_company_even_for_an_empty_month(pool: PgPool) {
    fixture(&pool, "all").await;
    view_grant(&pool, OWNER, "all").await;
    let p = project(&pool, &OWNER_HASH, "Mine", vec![MATE]).await;
    task(&pool, &OWNER_HASH, p, "Mine", MATE, "2027-01-15").await;
    foreign_company(&pool).await;
    sqlx::query(
        "INSERT INTO projects_task (id,created_by,project_id,assignee_id,title,due_on)
         VALUES (gen_random_uuid(),$1,$2,$1,'Theirs','2027-01-15')",
    )
    .bind(FOREIGN)
    .bind(FOREIGN_PROJECT)
    .execute(&pool)
    .await
    .unwrap();
    let january = calendar(&ctx(&pool, &OWNER_HASH), "2027-01").await.unwrap();
    assert_eq!(january.days.len(), 1);
    assert_eq!(january.days[0].tasks.len(), 1);
    assert_eq!(january.days[0].tasks[0].title, "Mine");
    let empty = calendar(&ctx(&pool, &OWNER_HASH), "2031-05").await.unwrap();
    assert!(empty.days.is_empty());
    let own_today: String = sqlx::query_scalar(
        "SELECT (now() AT TIME ZONE c.timezone)::date::text FROM company c
         JOIN person p ON p.company_id=c.id WHERE p.id=$1",
    )
    .bind(OWNER)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(empty.today, own_today);
}

#[sqlx::test(migrations = "../../../migrations/core")]
async fn an_empty_month_means_the_companys_current_month(pool: PgPool) {
    fixture(&pool, "all").await;
    view_grant(&pool, OWNER, "all").await;
    let p = project(&pool, &OWNER_HASH, "Mine", vec![]).await;
    let today = days(&pool, 0).await;
    task(&pool, &OWNER_HASH, p, "Today", OWNER, &today).await;
    let current = calendar(&ctx(&pool, &OWNER_HASH), "").await.unwrap();
    assert_eq!(current.today, today);
    assert_eq!(
        current,
        calendar(&ctx(&pool, &OWNER_HASH), &today[..7])
            .await
            .unwrap()
    );
    assert_eq!(current.days.len(), 1);
}
