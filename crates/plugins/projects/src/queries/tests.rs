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
async fn task_references_pages_stably_includes_done_and_omits_titles_or_names(pool: PgPool) {
    use crate::actions::board::{Move, MoveInput};
    use std::collections::BTreeSet;

    fixture(&pool, "all").await;
    view_grant(&pool, OWNER, "all").await;
    let p1 = project(&pool, &OWNER_HASH, "Sensitive Project Alpha", vec![MATE]).await;
    let p2 = project(&pool, &OWNER_HASH, "Sensitive Project Beta", vec![]).await;

    // Empty company returns an empty page with no cursor.
    let empty = task_references(&ctx(&pool, &OWNER_HASH), TaskReferenceQuery::default())
        .await
        .unwrap();
    assert!(empty.items.is_empty());
    assert_eq!(empty.next_after, None);

    // Insert tasks with non-monotonic UUIDs (out of creation order) and mixed statuses/revisions.
    let id_c = Uuid::from_u128(0x0000_0000_0000_7000_8000_0000_0000_0003);
    let id_a = Uuid::from_u128(0x0000_0000_0000_7000_8000_0000_0000_0001);
    let id_e = Uuid::from_u128(0x0000_0000_0000_7000_8000_0000_0000_0005);
    let id_b = Uuid::from_u128(0x0000_0000_0000_7000_8000_0000_0000_0002);
    let id_d = Uuid::from_u128(0x0000_0000_0000_7000_8000_0000_0000_0004);
    for (id, proj, assignee, due, title) in [
        (id_c, p1, MATE, "2027-01-03", "Secret Title C"),
        (id_a, p1, OWNER, "2027-01-01", "Secret Title A"),
        (id_e, p2, OWNER, "2027-01-05", "Secret Title E"),
        (id_b, p1, MATE, "2027-01-02", "Secret Title B"),
        (id_d, p2, OWNER, "2027-01-04", "Secret Title D"),
    ] {
        sqlx::query(
            "INSERT INTO projects_task (id,created_by,project_id,assignee_id,title,due_on)
             VALUES ($1,$2,$3,$4,$5,$6::text::date)",
        )
        .bind(id)
        .bind(OWNER)
        .bind(proj)
        .bind(assignee)
        .bind(title)
        .bind(due)
        .execute(&pool)
        .await
        .unwrap();
    }

    // Move two tasks to increment their server revisions, including one completed ('done') task.
    run::<Move>(
        &ctx(&pool, &OWNER_HASH),
        MoveInput {
            task: id_b,
            to: Column::Doing,
        },
    )
    .await
    .unwrap();
    run::<Move>(
        &ctx(&pool, &OWNER_HASH),
        MoveInput {
            task: id_d,
            to: Column::Doing,
        },
    )
    .await
    .unwrap();
    run::<Move>(
        &ctx(&pool, &OWNER_HASH),
        MoveInput {
            task: id_d,
            to: Column::Done,
        },
    )
    .await
    .unwrap();

    let audit_before: i64 = sqlx::query_scalar("SELECT count(*) FROM audit_entry")
        .fetch_one(&pool)
        .await
        .unwrap();
    let event_before: i64 = sqlx::query_scalar("SELECT count(*) FROM event")
        .fetch_one(&pool)
        .await
        .unwrap();

    // Traverse with page size 2 across 5 tasks: pages of 2, 2, 1.
    let c = ctx(&pool, &OWNER_HASH);
    let page1 = task_references(
        &c,
        TaskReferenceQuery {
            after: None,
            limit: Some(2),
        },
    )
    .await
    .unwrap();
    assert_eq!(page1.items.len(), 2);
    assert_eq!(page1.next_after, Some(id_b));

    // Inserting a new task with a larger ID mid-traversal must not duplicate or skip seen items.
    let id_f = Uuid::from_u128(0x0000_0000_0000_7000_8000_0000_0000_0006);
    sqlx::query(
        "INSERT INTO projects_task (id,created_by,project_id,assignee_id,title,due_on)
         VALUES ($1,$2,$3,$4,'Secret Title F','2027-01-06')",
    )
    .bind(id_f)
    .bind(OWNER)
    .bind(p2)
    .bind(OWNER)
    .execute(&pool)
    .await
    .unwrap();

    let page2 = task_references(
        &c,
        TaskReferenceQuery {
            after: page1.next_after,
            limit: Some(2),
        },
    )
    .await
    .unwrap();
    assert_eq!(page2.items.len(), 2);
    assert_eq!(page2.next_after, Some(id_d));

    let page3 = task_references(
        &c,
        TaskReferenceQuery {
            after: page2.next_after,
            limit: Some(2),
        },
    )
    .await
    .unwrap();
    assert_eq!(page3.items.len(), 2);
    assert_eq!(page3.next_after, None);

    let all: Vec<TaskReference> = page1
        .items
        .into_iter()
        .chain(page2.items)
        .chain(page3.items)
        .collect();
    assert_eq!(
        all,
        vec![
            TaskReference {
                id: id_a,
                company_id: COMPANY,
                revision: 1,
                assignee: OWNER,
                due_on: "2027-01-01".into(),
                status: Column::Todo,
            },
            TaskReference {
                id: id_b,
                company_id: COMPANY,
                revision: 2,
                assignee: MATE,
                due_on: "2027-01-02".into(),
                status: Column::Doing,
            },
            TaskReference {
                id: id_c,
                company_id: COMPANY,
                revision: 1,
                assignee: MATE,
                due_on: "2027-01-03".into(),
                status: Column::Todo,
            },
            TaskReference {
                id: id_d,
                company_id: COMPANY,
                revision: 3,
                assignee: OWNER,
                due_on: "2027-01-04".into(),
                status: Column::Done,
            },
            TaskReference {
                id: id_e,
                company_id: COMPANY,
                revision: 1,
                assignee: OWNER,
                due_on: "2027-01-05".into(),
                status: Column::Todo,
            },
            TaskReference {
                id: id_f,
                company_id: COMPANY,
                revision: 1,
                assignee: OWNER,
                due_on: "2027-01-06".into(),
                status: Column::Todo,
            },
        ]
    );

    // Exact-fit page returns next_after = None without requiring an empty trailing call.
    let exact = task_references(
        &c,
        TaskReferenceQuery {
            after: None,
            limit: Some(6),
        },
    )
    .await
    .unwrap();
    assert_eq!(exact.items, all);
    assert_eq!(exact.next_after, None);

    // Serialized page exposes only reference fields, never titles or names.
    let json = serde_json::to_value(&exact).unwrap();
    let encoded = json.to_string();
    for forbidden in [
        "Secret Title",
        "Sensitive Project",
        "Owner",
        "Mate",
        "Outsider",
    ] {
        assert!(!encoded.contains(forbidden), "leaked {forbidden}");
    }
    let item_keys: BTreeSet<&str> = json["items"][0]
        .as_object()
        .unwrap()
        .keys()
        .map(String::as_str)
        .collect();
    assert_eq!(
        item_keys,
        BTreeSet::from([
            "assignee",
            "company_id",
            "due_on",
            "id",
            "revision",
            "status"
        ])
    );

    // Pure read: no audit entries or events written (no automatic backfill).
    let audit_after: i64 = sqlx::query_scalar("SELECT count(*) FROM audit_entry")
        .fetch_one(&pool)
        .await
        .unwrap();
    let event_after: i64 = sqlx::query_scalar("SELECT count(*) FROM event")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(audit_after, audit_before);
    assert_eq!(event_after, event_before);
}

#[sqlx::test(migrations = "../../../migrations/core")]
async fn task_references_rejects_invalid_limits_and_cursors(pool: PgPool) {
    fixture(&pool, "all").await;
    view_grant(&pool, OWNER, "all").await;
    let c = ctx(&pool, &OWNER_HASH);

    assert_eq!(
        task_references(
            &c,
            TaskReferenceQuery {
                after: None,
                limit: Some(0),
            },
        )
        .await,
        Err(ActionError::Invalid)
    );
    assert_eq!(
        task_references(
            &c,
            TaskReferenceQuery {
                after: None,
                limit: Some(MAX_TASK_REFERENCE_LIMIT + 1),
            },
        )
        .await,
        Err(ActionError::Invalid)
    );
    assert_eq!(
        task_references(
            &c,
            TaskReferenceQuery {
                after: Some(Uuid::nil()),
                limit: Some(10),
            },
        )
        .await,
        Err(ActionError::Invalid)
    );
    assert_eq!(
        task_references(
            &c,
            TaskReferenceQuery {
                after: Some(Uuid::now_v7()),
                limit: Some(10),
            },
        )
        .await,
        Err(ActionError::NotFound)
    );

    // Exact maximum limit is accepted.
    assert_eq!(
        task_references(
            &c,
            TaskReferenceQuery {
                after: None,
                limit: Some(MAX_TASK_REFERENCE_LIMIT),
            },
        )
        .await
        .unwrap()
        .items
        .len(),
        0
    );
}

#[sqlx::test(migrations = "../../../migrations/core")]
async fn task_references_enforces_all_scope_role_deny_and_plugin_on_every_page(pool: PgPool) {
    fixture(&pool, "all").await;
    let p = project(&pool, &OWNER_HASH, "Crew job", vec![MATE]).await;
    let t1 = task(&pool, &OWNER_HASH, p, "One", MATE, "2027-01-01").await;
    let _t2 = task(&pool, &OWNER_HASH, p, "Two", OWNER, "2027-01-02").await;

    // Missing capability, own scope, and team scope are all refused.
    assert_eq!(
        task_references(&ctx(&pool, &OUTSIDER_HASH), TaskReferenceQuery::default()).await,
        Err(ActionError::Denied)
    );
    view_grant(&pool, MATE, "own").await;
    assert_eq!(
        task_references(&ctx(&pool, &MATE_HASH), TaskReferenceQuery::default()).await,
        Err(ActionError::Denied)
    );
    sqlx::query(
        "UPDATE person_grant SET scope='team' WHERE person_id=$1 AND capability='projects.view'",
    )
    .bind(MATE)
    .execute(&pool)
    .await
    .unwrap();
    assert_eq!(
        task_references(&ctx(&pool, &MATE_HASH), TaskReferenceQuery::default()).await,
        Err(ActionError::Denied)
    );

    // Role grant at 'all' works, but role_deny on projects.view revokes it.
    let role_id = Uuid::now_v7();
    sqlx::query(
        "INSERT INTO role (id,created_by,name,superadmin) VALUES ($1,$2,'Reconciler',false)",
    )
    .bind(role_id)
    .bind(OWNER)
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO role_grant (id,created_by,role_id,capability,scope) VALUES ($1,$2,$3,'projects.view','all')",
    )
    .bind(Uuid::now_v7())
    .bind(OWNER)
    .bind(role_id)
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query("INSERT INTO person_role (id,created_by,person_id,role_id) VALUES ($1,$2,$3,$4)")
        .bind(Uuid::now_v7())
        .bind(OWNER)
        .bind(OUTSIDER)
        .bind(role_id)
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(
        task_references(&ctx(&pool, &OUTSIDER_HASH), TaskReferenceQuery::default())
            .await
            .unwrap()
            .items
            .len(),
        2
    );

    sqlx::query(
        "INSERT INTO role_deny (id,created_by,role_id,capability,source) VALUES ($1,$2,$3,'projects.view','owner_switch')",
    )
    .bind(Uuid::now_v7())
    .bind(OWNER)
    .bind(role_id)
    .execute(&pool)
    .await
    .unwrap();
    assert_eq!(
        task_references(&ctx(&pool, &OUTSIDER_HASH), TaskReferenceQuery::default()).await,
        Err(ActionError::Denied)
    );

    // Unknown/expired sessions and inactive/anonymized persons are refused.
    static UNKNOWN_HASH: [u8; 32] = [0xff; 32];
    assert_eq!(
        task_references(&ctx(&pool, &UNKNOWN_HASH), TaskReferenceQuery::default()).await,
        Err(ActionError::Denied)
    );
    static EXPIRED_HASH: [u8; 32] = [0xee; 32];
    sqlx::query(
        "INSERT INTO session (id,created_by,person_id,token_hash,expires_at)
         VALUES (gen_random_uuid(),$1,$1,$2,now()-interval '1 minute')",
    )
    .bind(OWNER)
    .bind(&EXPIRED_HASH[..])
    .execute(&pool)
    .await
    .unwrap();
    assert_eq!(
        task_references(&ctx(&pool, &EXPIRED_HASH), TaskReferenceQuery::default()).await,
        Err(ActionError::Denied)
    );

    // Page 1 succeeds with all scope, then downgrading scope before page 2 fails on page 2.
    view_grant(&pool, OWNER, "all").await;
    let page1 = task_references(
        &ctx(&pool, &OWNER_HASH),
        TaskReferenceQuery {
            after: None,
            limit: Some(1),
        },
    )
    .await
    .unwrap();
    assert_eq!(page1.items.len(), 1);
    assert_eq!(page1.items[0].id, t1);
    assert_eq!(page1.next_after, Some(t1));

    sqlx::query(
        "UPDATE person_grant SET scope='team' WHERE person_id=$1 AND capability='projects.view'",
    )
    .bind(OWNER)
    .execute(&pool)
    .await
    .unwrap();
    assert_eq!(
        task_references(
            &ctx(&pool, &OWNER_HASH),
            TaskReferenceQuery {
                after: page1.next_after,
                limit: Some(1),
            },
        )
        .await,
        Err(ActionError::Denied)
    );

    // Restore scope and verify disabling the plugin stops page 2 as well.
    sqlx::query(
        "UPDATE person_grant SET scope='all' WHERE person_id=$1 AND capability='projects.view'",
    )
    .bind(OWNER)
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query("UPDATE plugin_state SET enabled=false WHERE plugin='projects'")
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(
        task_references(
            &ctx(&pool, &OWNER_HASH),
            TaskReferenceQuery {
                after: page1.next_after,
                limit: Some(1),
            },
        )
        .await,
        Err(ActionError::PluginDisabled)
    );
}

#[sqlx::test(migrations = "../../../migrations/core")]
async fn task_references_isolates_companies_and_runs_under_app_role(pool: PgPool) {
    fixture(&pool, "all").await;
    view_grant(&pool, OWNER, "all").await;
    view_grant(&pool, MATE, "team").await;
    let p = project(&pool, &OWNER_HASH, "Mine", vec![MATE]).await;
    let t1 = task(&pool, &OWNER_HASH, p, "Mine one", MATE, "2027-01-01").await;
    let t2 = task(&pool, &OWNER_HASH, p, "Mine two", OWNER, "2027-01-02").await;
    let t3 = task(&pool, &OWNER_HASH, p, "Mine three", MATE, "2027-01-03").await;
    sqlx::query("UPDATE projects_task SET status='done', revision=revision+1 WHERE id=$1")
        .bind(t2)
        .execute(&pool)
        .await
        .unwrap();

    foreign_company(&pool).await;
    let foreign_task = Uuid::from_u128(0x0000_0000_0000_0000_0000_0000_0000_00f1);
    sqlx::query(
        "INSERT INTO projects_task (id,created_by,project_id,assignee_id,title,due_on,status)
         VALUES ($1,$2,$3,$2,'Foreign task','2027-01-01','done')",
    )
    .bind(foreign_task)
    .bind(FOREIGN)
    .bind(FOREIGN_PROJECT)
    .execute(&pool)
    .await
    .unwrap();

    // Run under the deployed least-privilege `app` role via deploy/init-app.sh.
    let app = as_app(&pool).await;
    let app_owner = ctx(&app, &OWNER_HASH);
    let app_mate = ctx(&app, &MATE_HASH);

    assert_eq!(
        task_references(&app_mate, TaskReferenceQuery::default()).await,
        Err(ActionError::Denied)
    );

    let p1 = task_references(
        &app_owner,
        TaskReferenceQuery {
            after: None,
            limit: Some(2),
        },
    )
    .await
    .unwrap();
    assert_eq!(p1.items.len(), 2);
    assert!(p1.next_after.is_some());

    let p2 = task_references(
        &app_owner,
        TaskReferenceQuery {
            after: p1.next_after,
            limit: Some(2),
        },
    )
    .await
    .unwrap();
    assert_eq!(p2.items.len(), 1);
    assert_eq!(p2.next_after, None);

    let mut ids: Vec<Uuid> = p1
        .items
        .into_iter()
        .chain(p2.items)
        .map(|r| {
            assert_eq!(r.company_id, COMPANY);
            r.id
        })
        .collect();
    ids.sort();
    let mut expected = vec![t1, t2, t3];
    expected.sort();
    assert_eq!(ids, expected);

    // Passing a foreign company's task ID as cursor is refused as NotFound.
    assert_eq!(
        task_references(
            &app_owner,
            TaskReferenceQuery {
                after: Some(foreign_task),
                limit: Some(10),
            },
        )
        .await,
        Err(ActionError::NotFound)
    );
}

#[sqlx::test(migrations = "../../../migrations/core")]
async fn visible_task_references_follows_scope_semantics_and_omits_titles(pool: PgPool) {
    use crate::actions::board::{Move, MoveInput};
    use std::collections::BTreeSet;

    fixture(&pool, "all").await;
    // OWNER and MATE share team Crew; OUTSIDER is not on Crew.
    view_grant(&pool, OWNER, "own").await;
    view_grant(&pool, MATE, "own").await;
    view_grant(&pool, OUTSIDER, "own").await;

    let crew_project = project(&pool, &OWNER_HASH, "Sensitive Crew Project", vec![MATE]).await;
    let solo_project = project(&pool, &OWNER_HASH, "Sensitive Solo Project", vec![]).await;
    let outsider_project = project(
        &pool,
        &OWNER_HASH,
        "Sensitive Outsider Project",
        vec![OUTSIDER],
    )
    .await;

    // Force outsider_project to be owned by OUTSIDER so OWNER/MATE do not cover its owner via team.
    sqlx::query("UPDATE projects_project SET owner_id = $1 WHERE id = $2")
        .bind(OUTSIDER)
        .bind(outsider_project)
        .execute(&pool)
        .await
        .unwrap();

    let id_b = Uuid::from_u128(0x0000_0000_0000_7000_8000_0000_0000_0102);
    let id_a = Uuid::from_u128(0x0000_0000_0000_7000_8000_0000_0000_0101);
    let id_solo = Uuid::from_u128(0x0000_0000_0000_7000_8000_0000_0000_0103);
    let id_outsider = Uuid::from_u128(0x0000_0000_0000_7000_8000_0000_0000_0104);
    for (id, proj, assignee, due, title) in [
        (id_b, crew_project, MATE, "2027-02-02", "Secret Crew B"),
        (id_a, crew_project, OWNER, "2027-02-01", "Secret Crew A"),
        (id_solo, solo_project, OWNER, "2027-02-03", "Secret Solo C"),
        (
            id_outsider,
            outsider_project,
            OUTSIDER,
            "2027-02-04",
            "Secret Outsider D",
        ),
    ] {
        sqlx::query(
            "INSERT INTO projects_task (id,created_by,project_id,assignee_id,title,due_on)
             VALUES ($1,$2,$3,$4,$5,$6::text::date)",
        )
        .bind(id)
        .bind(OWNER)
        .bind(proj)
        .bind(assignee)
        .bind(title)
        .bind(due)
        .execute(&pool)
        .await
        .unwrap();
    }

    // Bump revisions and move one visible task to 'done' to verify current status & revision.
    run::<Move>(
        &ctx(&pool, &OWNER_HASH),
        MoveInput {
            task: id_b,
            to: Column::Done,
        },
    )
    .await
    .unwrap();
    run::<TaskSave>(
        &ctx(&pool, &OWNER_HASH),
        TaskInput {
            id: Some(id_a),
            project: crew_project,
            title: "Secret Crew A Updated".into(),
            assignee: MATE,
            due_on: "2027-02-10".into(),
        },
    )
    .await
    .unwrap();

    let audit_before: i64 = sqlx::query_scalar("SELECT count(*) FROM audit_entry")
        .fetch_one(&pool)
        .await
        .unwrap();
    let event_before: i64 = sqlx::query_scalar("SELECT count(*) FROM event")
        .fetch_one(&pool)
        .await
        .unwrap();

    // Own scope for MATE: sees crew_project (including done and reassigned tasks), deduplicated and sorted by id ASC.
    let all_ids = vec![id_outsider, id_b, id_solo, id_a, id_b];
    let mate_own = visible_task_references(
        &ctx(&pool, &MATE_HASH),
        VisibleTaskReferenceQuery {
            task_ids: all_ids.clone(),
        },
    )
    .await
    .unwrap();
    assert_eq!(
        mate_own,
        vec![
            TaskReference {
                id: id_a,
                company_id: COMPANY,
                revision: 2,
                assignee: MATE,
                due_on: "2027-02-10".into(),
                status: Column::Todo,
            },
            TaskReference {
                id: id_b,
                company_id: COMPANY,
                revision: 2,
                assignee: MATE,
                due_on: "2027-02-02".into(),
                status: Column::Done,
            },
        ]
    );

    // Serialized references never expose titles or names.
    let json = serde_json::to_value(&mate_own).unwrap();
    let encoded = json.to_string();
    for forbidden in ["Secret", "Sensitive", "Owner", "Mate", "Outsider"] {
        assert!(!encoded.contains(forbidden), "leaked {forbidden}");
    }
    let keys: BTreeSet<&str> = json[0]
        .as_object()
        .unwrap()
        .keys()
        .map(String::as_str)
        .collect();
    assert_eq!(
        keys,
        BTreeSet::from([
            "assignee",
            "company_id",
            "due_on",
            "id",
            "revision",
            "status"
        ])
    );

    // Team scope for MATE adds solo_project via shared team with OWNER, while outsider_project remains hidden.
    sqlx::query(
        "UPDATE person_grant SET scope='team' WHERE person_id=$1 AND capability='projects.view'",
    )
    .bind(MATE)
    .execute(&pool)
    .await
    .unwrap();
    let mate_team = visible_task_references(
        &ctx(&pool, &MATE_HASH),
        VisibleTaskReferenceQuery {
            task_ids: all_ids.clone(),
        },
    )
    .await
    .unwrap();
    let mate_team_ids: Vec<Uuid> = mate_team.iter().map(|r| r.id).collect();
    assert_eq!(mate_team_ids, vec![id_a, id_b, id_solo]);

    // Reassigning id_outsider to MATE brings it into MATE's team scope; reassigning back removes it.
    sqlx::query("UPDATE projects_task SET assignee_id=$1, revision=revision+1 WHERE id=$2")
        .bind(MATE)
        .bind(id_outsider)
        .execute(&pool)
        .await
        .unwrap();
    let after_reassign_in: Vec<Uuid> = visible_task_references(
        &ctx(&pool, &MATE_HASH),
        VisibleTaskReferenceQuery {
            task_ids: vec![id_outsider],
        },
    )
    .await
    .unwrap()
    .into_iter()
    .map(|r| r.id)
    .collect();
    assert_eq!(after_reassign_in, vec![id_outsider]);

    sqlx::query("UPDATE projects_task SET assignee_id=$1, revision=revision+1 WHERE id=$2")
        .bind(OUTSIDER)
        .bind(id_outsider)
        .execute(&pool)
        .await
        .unwrap();
    assert!(
        visible_task_references(
            &ctx(&pool, &MATE_HASH),
            VisibleTaskReferenceQuery {
                task_ids: vec![id_outsider],
            },
        )
        .await
        .unwrap()
        .is_empty()
    );

    // Manager-only membership (via team.manager_id without a team_member row) grants team visibility;
    // archiving that team immediately revokes it.
    let managed_team = Uuid::now_v7();
    sqlx::query("INSERT INTO team (id,created_by,name,manager_id) VALUES ($1,$2,'Managed',$3)")
        .bind(managed_team)
        .bind(OWNER)
        .bind(MATE)
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query(
        "INSERT INTO team_member (id,created_by,team_id,person_id) VALUES (gen_random_uuid(),$1,$2,$3)",
    )
    .bind(OWNER)
    .bind(managed_team)
    .bind(OUTSIDER)
    .execute(&pool)
    .await
    .unwrap();
    assert_eq!(
        visible_task_references(
            &ctx(&pool, &MATE_HASH),
            VisibleTaskReferenceQuery {
                task_ids: vec![id_outsider],
            },
        )
        .await
        .unwrap()
        .len(),
        1
    );
    sqlx::query("UPDATE team SET archived = true WHERE id = $1")
        .bind(managed_team)
        .execute(&pool)
        .await
        .unwrap();
    assert!(
        visible_task_references(
            &ctx(&pool, &MATE_HASH),
            VisibleTaskReferenceQuery {
                task_ids: vec![id_outsider],
            },
        )
        .await
        .unwrap()
        .is_empty()
    );

    // All scope sees every task in the company, including outsider_project.
    sqlx::query(
        "UPDATE person_grant SET scope='all' WHERE person_id=$1 AND capability='projects.view'",
    )
    .bind(MATE)
    .execute(&pool)
    .await
    .unwrap();
    let mate_all_ids: Vec<Uuid> = visible_task_references(
        &ctx(&pool, &MATE_HASH),
        VisibleTaskReferenceQuery { task_ids: all_ids },
    )
    .await
    .unwrap()
    .into_iter()
    .map(|r| r.id)
    .collect();
    assert_eq!(mate_all_ids, vec![id_a, id_b, id_solo, id_outsider]);

    // Removing a member under own scope immediately drops visibility of that project's tasks.
    sqlx::query(
        "UPDATE person_grant SET scope='own' WHERE person_id=$1 AND capability='projects.view'",
    )
    .bind(MATE)
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query("DELETE FROM projects_member WHERE project_id=$1 AND person_id=$2")
        .bind(crew_project)
        .bind(MATE)
        .execute(&pool)
        .await
        .unwrap();
    assert!(
        visible_task_references(
            &ctx(&pool, &MATE_HASH),
            VisibleTaskReferenceQuery {
                task_ids: vec![id_a, id_b],
            },
        )
        .await
        .unwrap()
        .is_empty()
    );

    // Pure read: no audit entries or events emitted.
    let audit_after: i64 = sqlx::query_scalar("SELECT count(*) FROM audit_entry")
        .fetch_one(&pool)
        .await
        .unwrap();
    let event_after: i64 = sqlx::query_scalar("SELECT count(*) FROM event")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(audit_after, audit_before);
    assert_eq!(event_after, event_before);
}

#[sqlx::test(migrations = "../../../migrations/core")]
async fn visible_task_references_refuses_revoked_access_disabled_plugin_and_invalid_limits(
    pool: PgPool,
) {
    fixture(&pool, "all").await;
    let p = project(&pool, &OWNER_HASH, "Crew job", vec![MATE]).await;
    let t = task(&pool, &OWNER_HASH, p, "One", MATE, "2027-01-01").await;

    // Missing projects.view capability is denied.
    assert_eq!(
        visible_task_references(
            &ctx(&pool, &OUTSIDER_HASH),
            VisibleTaskReferenceQuery { task_ids: vec![t] },
        )
        .await,
        Err(ActionError::Denied)
    );

    // Role grant works, then role_deny revokes it immediately.
    let role_id = Uuid::now_v7();
    sqlx::query("INSERT INTO role (id,created_by,name,superadmin) VALUES ($1,$2,'Viewer',false)")
        .bind(role_id)
        .bind(OWNER)
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query(
        "INSERT INTO role_grant (id,created_by,role_id,capability,scope) VALUES ($1,$2,$3,'projects.view','own')",
    )
    .bind(Uuid::now_v7())
    .bind(OWNER)
    .bind(role_id)
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query("INSERT INTO person_role (id,created_by,person_id,role_id) VALUES ($1,$2,$3,$4)")
        .bind(Uuid::now_v7())
        .bind(OWNER)
        .bind(MATE)
        .bind(role_id)
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(
        visible_task_references(
            &ctx(&pool, &MATE_HASH),
            VisibleTaskReferenceQuery { task_ids: vec![t] },
        )
        .await
        .unwrap()
        .len(),
        1
    );
    sqlx::query(
        "INSERT INTO role_deny (id,created_by,role_id,capability,source) VALUES ($1,$2,$3,'projects.view','owner_switch')",
    )
    .bind(Uuid::now_v7())
    .bind(OWNER)
    .bind(role_id)
    .execute(&pool)
    .await
    .unwrap();
    assert_eq!(
        visible_task_references(
            &ctx(&pool, &MATE_HASH),
            VisibleTaskReferenceQuery { task_ids: vec![t] },
        )
        .await,
        Err(ActionError::Denied)
    );
    // Even an empty task_ids batch still checks live authorization.
    assert_eq!(
        visible_task_references(
            &ctx(&pool, &MATE_HASH),
            VisibleTaskReferenceQuery { task_ids: vec![] },
        )
        .await,
        Err(ActionError::Denied)
    );

    // Unknown, expired, inactive, and anonymized callers are refused.
    static UNKNOWN_HASH: [u8; 32] = [0xf1; 32];
    assert_eq!(
        visible_task_references(
            &ctx(&pool, &UNKNOWN_HASH),
            VisibleTaskReferenceQuery { task_ids: vec![t] },
        )
        .await,
        Err(ActionError::Denied)
    );
    static EXPIRED_HASH: [u8; 32] = [0xf2; 32];
    sqlx::query(
        "INSERT INTO session (id,created_by,person_id,token_hash,expires_at)
         VALUES (gen_random_uuid(),$1,$1,$2,now()-interval '1 minute')",
    )
    .bind(OWNER)
    .bind(&EXPIRED_HASH[..])
    .execute(&pool)
    .await
    .unwrap();
    view_grant(&pool, OWNER, "all").await;
    assert_eq!(
        visible_task_references(
            &ctx(&pool, &EXPIRED_HASH),
            VisibleTaskReferenceQuery { task_ids: vec![t] },
        )
        .await,
        Err(ActionError::Denied)
    );
    sqlx::query("UPDATE person SET status = 'inactive' WHERE id = $1")
        .bind(OWNER)
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(
        visible_task_references(
            &ctx(&pool, &OWNER_HASH),
            VisibleTaskReferenceQuery { task_ids: vec![t] },
        )
        .await,
        Err(ActionError::Denied)
    );
    sqlx::query("UPDATE person SET anonymized_at = now() WHERE id = $1")
        .bind(OWNER)
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(
        visible_task_references(
            &ctx(&pool, &OWNER_HASH),
            VisibleTaskReferenceQuery { task_ids: vec![t] },
        )
        .await,
        Err(ActionError::Denied)
    );
    sqlx::query("UPDATE person SET status = 'active', anonymized_at = NULL WHERE id = $1")
        .bind(OWNER)
        .execute(&pool)
        .await
        .unwrap();

    // Valid empty batch returns empty Vec when authorized.
    assert_eq!(
        visible_task_references(
            &ctx(&pool, &OWNER_HASH),
            VisibleTaskReferenceQuery { task_ids: vec![] },
        )
        .await,
        Ok(Vec::new())
    );

    // Invalid limits: nil UUID and exceeding MAX_VISIBLE_TASK_IDS are refused; exact max is accepted.
    assert_eq!(
        visible_task_references(
            &ctx(&pool, &OWNER_HASH),
            VisibleTaskReferenceQuery {
                task_ids: vec![t, Uuid::nil()],
            },
        )
        .await,
        Err(ActionError::Invalid)
    );
    let over_limit: Vec<Uuid> = (0..=MAX_VISIBLE_TASK_IDS).map(|_| Uuid::now_v7()).collect();
    assert_eq!(
        visible_task_references(
            &ctx(&pool, &OWNER_HASH),
            VisibleTaskReferenceQuery {
                task_ids: over_limit,
            },
        )
        .await,
        Err(ActionError::Invalid)
    );
    let mut at_limit: Vec<Uuid> = (1..MAX_VISIBLE_TASK_IDS).map(|_| Uuid::now_v7()).collect();
    at_limit.push(t);
    let boundary = visible_task_references(
        &ctx(&pool, &OWNER_HASH),
        VisibleTaskReferenceQuery { task_ids: at_limit },
    )
    .await
    .unwrap();
    assert_eq!(boundary.len(), 1);
    assert_eq!(boundary[0].id, t);

    // Unknown JSON fields are refused at deserialization.
    let extra_field =
        serde_json::from_str::<VisibleTaskReferenceQuery>(r#"{"task_ids":[],"extra":true}"#);
    assert!(extra_field.is_err());

    // Disabling the plugin stops both non-empty and empty queries.
    sqlx::query("UPDATE plugin_state SET enabled = false WHERE plugin = 'projects'")
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(
        visible_task_references(
            &ctx(&pool, &OWNER_HASH),
            VisibleTaskReferenceQuery { task_ids: vec![t] },
        )
        .await,
        Err(ActionError::PluginDisabled)
    );
    assert_eq!(
        visible_task_references(
            &ctx(&pool, &OWNER_HASH),
            VisibleTaskReferenceQuery { task_ids: vec![] },
        )
        .await,
        Err(ActionError::PluginDisabled)
    );
}

#[sqlx::test(migrations = "../../../migrations/core")]
async fn visible_task_references_prevents_oracle_isolates_companies_and_runs_under_app_role(
    pool: PgPool,
) {
    fixture(&pool, "all").await;
    view_grant(&pool, OWNER, "all").await;
    view_grant(&pool, MATE, "team").await;
    view_grant(&pool, OUTSIDER, "own").await;

    let crew_project = project(&pool, &OWNER_HASH, "Mine", vec![MATE]).await;
    let t_visible_to_mate = task(
        &pool,
        &OWNER_HASH,
        crew_project,
        "Crew task",
        MATE,
        "2027-01-01",
    )
    .await;
    let outsider_project = project(&pool, &OWNER_HASH, "Outsider own", vec![OUTSIDER]).await;
    sqlx::query("UPDATE projects_project SET owner_id = $1 WHERE id = $2")
        .bind(OUTSIDER)
        .bind(outsider_project)
        .execute(&pool)
        .await
        .unwrap();
    let t_hidden_same_company = task(
        &pool,
        &OWNER_HASH,
        outsider_project,
        "Hidden task",
        OUTSIDER,
        "2027-01-02",
    )
    .await;

    foreign_company(&pool).await;
    let t_foreign = Uuid::from_u128(0x0000_0000_0000_0000_0000_0000_0000_00f2);
    sqlx::query(
        "INSERT INTO projects_task (id,created_by,project_id,assignee_id,title,due_on,status)
         VALUES ($1,$2,$3,$2,'Foreign task','2027-01-01','todo')",
    )
    .bind(t_foreign)
    .bind(FOREIGN)
    .bind(FOREIGN_PROJECT)
    .execute(&pool)
    .await
    .unwrap();
    let t_missing = Uuid::from_u128(0x0000_0000_0000_7000_8000_0000_0000_dead);

    // Run under the deployed least-privilege `app` role via deploy/init-app.sh.
    let app = as_app(&pool).await;
    let app_owner = ctx(&app, &OWNER_HASH);
    let app_mate = ctx(&app, &MATE_HASH);
    let app_outsider = ctx(&app, &OUTSIDER_HASH);

    // No hidden ID oracle: missing, foreign-company, and out-of-scope IDs all yield the same Ok([]).
    for probe in [t_missing, t_foreign, t_hidden_same_company] {
        assert_eq!(
            visible_task_references(
                &app_mate,
                VisibleTaskReferenceQuery {
                    task_ids: vec![probe],
                },
            )
            .await,
            Ok(Vec::new())
        );
    }

    // Even with all scope under app role, foreign company tasks are never returned.
    assert_eq!(
        visible_task_references(
            &app_owner,
            VisibleTaskReferenceQuery {
                task_ids: vec![t_foreign, t_missing],
            },
        )
        .await,
        Ok(Vec::new())
    );
    let owner_visible: Vec<Uuid> = visible_task_references(
        &app_owner,
        VisibleTaskReferenceQuery {
            task_ids: vec![
                t_visible_to_mate,
                t_hidden_same_company,
                t_foreign,
                t_missing,
            ],
        },
    )
    .await
    .unwrap()
    .into_iter()
    .map(|r| {
        assert_eq!(r.company_id, COMPANY);
        r.id
    })
    .collect();
    let mut expected_owner = vec![t_visible_to_mate, t_hidden_same_company];
    expected_owner.sort();
    assert_eq!(owner_visible, expected_owner);

    // Team scope (MATE) and own scope (OUTSIDER) both work under deployed app role grants.
    let mate_visible: Vec<Uuid> = visible_task_references(
        &app_mate,
        VisibleTaskReferenceQuery {
            task_ids: vec![t_visible_to_mate, t_hidden_same_company, t_foreign],
        },
    )
    .await
    .unwrap()
    .into_iter()
    .map(|r| r.id)
    .collect();
    assert_eq!(mate_visible, vec![t_visible_to_mate]);

    let outsider_visible: Vec<Uuid> = visible_task_references(
        &app_outsider,
        VisibleTaskReferenceQuery {
            task_ids: vec![t_visible_to_mate, t_hidden_same_company, t_foreign],
        },
    )
    .await
    .unwrap()
    .into_iter()
    .map(|r| r.id)
    .collect();
    assert_eq!(outsider_visible, vec![t_hidden_same_company]);

    // Revoking access under app role takes effect immediately.
    sqlx::query("DELETE FROM person_grant WHERE person_id=$1 AND capability='projects.view'")
        .bind(OUTSIDER)
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(
        visible_task_references(
            &app_outsider,
            VisibleTaskReferenceQuery {
                task_ids: vec![t_hidden_same_company],
            },
        )
        .await,
        Err(ActionError::Denied)
    );
}

#[sqlx::test(migrations = "../../../migrations/core")]
async fn leased_task_reference_refuses_unsupported_expired_mismatched_foreign_and_unactivated_cases_under_app_role(
    pool: PgPool,
) {
    use crate::actions::board::{Move, MoveInput};
    use backbone_core::actions::deliveries::{self, ClaimInput, ClaimedDelivery, FanOutInput};
    use backbone_core::actions::run;
    use serde_json::json;

    fixture(&pool, "all").await;
    sqlx::raw_sql(
        "INSERT INTO plugin_state (id,created_by,plugin,enabled) VALUES
            (gen_random_uuid(),'00000000-0000-0000-0000-000000000011','my_work',true),
            (gen_random_uuid(),'00000000-0000-0000-0000-000000000011','leads',true),
            (gen_random_uuid(),'00000000-0000-0000-0000-000000000011','whatsapp',true)",
    )
    .execute(&pool)
    .await
    .unwrap();

    let p = project(&pool, &OWNER_HASH, "Leased Job", vec![MATE]).await;
    let t = task(&pool, &OWNER_HASH, p, "Leased Task", MATE, "2027-04-01").await;
    let t2 = task(
        &pool,
        &OWNER_HASH,
        p,
        "Leased Task Two",
        OWNER,
        "2027-04-04",
    )
    .await;
    run::<TaskSave>(
        &ctx(&pool, &OWNER_HASH),
        TaskInput {
            id: Some(t),
            project: p,
            title: "Leased Task Updated".into(),
            assignee: MATE,
            due_on: "2027-04-02".into(),
        },
    )
    .await
    .unwrap();
    run::<Move>(
        &ctx(&pool, &OWNER_HASH),
        MoveInput {
            task: t,
            to: Column::Doing,
        },
    )
    .await
    .unwrap();

    foreign_company(&pool).await;
    let foreign_task = Uuid::from_u128(0x0000_0000_0000_0000_0000_0000_0000_00f3);
    sqlx::query(
        "INSERT INTO projects_task (id,created_by,project_id,assignee_id,title,due_on,status)
         VALUES ($1,$2,$3,$2,'Foreign Leased','2027-04-03','todo')",
    )
    .bind(foreign_task)
    .bind(FOREIGN)
    .bind(FOREIGN_PROJECT)
    .execute(&pool)
    .await
    .unwrap();
    let ev_foreign = Uuid::now_v7();
    sqlx::query(
        "INSERT INTO event (id,created_by,company_id,kind,subject,payload)
         VALUES ($1,$2,$3,'task.updated',$4,$5)",
    )
    .bind(ev_foreign)
    .bind(FOREIGN)
    .bind(Uuid::from_u128(0xa2))
    .bind(foreign_task)
    .bind(json!({"version": 1, "company_id": Uuid::from_u128(0xa2), "revision": 1}))
    .execute(&pool)
    .await
    .unwrap();

    let ev_created: Uuid = sqlx::query_scalar(
        "SELECT id FROM event WHERE kind = 'task.created' AND subject = $1 ORDER BY id DESC LIMIT 1",
    )
    .bind(t)
    .fetch_one(&pool)
    .await
    .unwrap();
    let ev_created_2: Uuid = sqlx::query_scalar(
        "SELECT id FROM event WHERE kind = 'task.created' AND subject = $1 ORDER BY id DESC LIMIT 1",
    )
    .bind(t2)
    .fetch_one(&pool)
    .await
    .unwrap();
    let ev_updated: Uuid = sqlx::query_scalar(
        "SELECT id FROM event WHERE kind = 'task.updated' AND subject = $1 ORDER BY id DESC LIMIT 1",
    )
    .bind(t)
    .fetch_one(&pool)
    .await
    .unwrap();
    let ev_moved: Uuid = sqlx::query_scalar(
        "SELECT id FROM event WHERE kind = 'task.moved' AND subject = $1 ORDER BY id DESC LIMIT 1",
    )
    .bind(t)
    .fetch_one(&pool)
    .await
    .unwrap();
    let ev_project_created: Uuid = sqlx::query_scalar(
        "SELECT id FROM event WHERE kind = 'project.created' AND subject = $1 ORDER BY id DESC LIMIT 1",
    )
    .bind(p)
    .fetch_one(&pool)
    .await
    .unwrap();

    // Non-task event emitted for whatsapp/leads so a genuine registered delivery exists for `leads`.
    let ev_whatsapp = Uuid::now_v7();
    sqlx::query(
        "INSERT INTO event (id,created_by,company_id,kind,subject,payload)
         VALUES ($1,$2,$3,'whatsapp.message_received',$4,'{}'::jsonb)",
    )
    .bind(ev_whatsapp)
    .bind(OWNER)
    .bind(COMPANY)
    .bind(Uuid::now_v7())
    .execute(&pool)
    .await
    .unwrap();

    let app = as_app(&pool).await;
    deliveries::fan_out(
        &app,
        FanOutInput {
            company_id: COMPANY,
            limit: None,
        },
    )
    .await
    .unwrap();
    let leads_claimed = deliveries::claim(
        &app,
        ClaimInput {
            company_id: COMPANY,
            subscribers: Some(vec!["leads".into()]),
            limit: Some(10),
            lease_ttl_ms: Some(60_000),
        },
    )
    .await
    .unwrap();
    assert_eq!(leads_claimed.len(), 1);
    let leads_lease = leads_claimed[0].lease();

    async fn insert_active_delivery(
        pool: &PgPool,
        company_id: Uuid,
        event_id: Uuid,
        subscriber: &str,
        plugin: &str,
        subject: Uuid,
        kind: &str,
    ) -> ClaimedDelivery {
        let lease_token = Uuid::now_v7();
        // My Work listens to task events now, so the fan-out may already have made this
        // delivery: take it over with a fresh lease instead of adding a second one.
        let delivery_id: Uuid = sqlx::query_scalar(
            "INSERT INTO event_delivery
                (id, created_by, company_id, event_id, subscriber, plugin, lease_token, lease_expires_at, attempts)
             VALUES ($1,$2,$3,$4,$5,$6,$7,clock_timestamp()+interval '60 seconds',1)
             ON CONFLICT (event_id, subscriber) DO UPDATE
               SET lease_token = EXCLUDED.lease_token,
                   lease_expires_at = EXCLUDED.lease_expires_at, attempts = 1
             RETURNING id",
        )
        .bind(Uuid::now_v7())
        .bind(OWNER)
        .bind(company_id)
        .bind(event_id)
        .bind(subscriber)
        .bind(plugin)
        .bind(lease_token)
        .fetch_one(pool)
        .await
        .unwrap();
        ClaimedDelivery {
            id: delivery_id,
            company_id,
            event_id,
            kind: kind.into(),
            subject,
            subscriber: subscriber.into(),
            plugin: plugin.into(),
            attempts: 1,
            lease_token,
            lease_expires_at: String::new(),
        }
    }

    let d_created = insert_active_delivery(
        &pool,
        COMPANY,
        ev_created,
        "my_work",
        "my_work",
        t,
        "task.created",
    )
    .await;
    let d_created_active = insert_active_delivery(
        &pool,
        COMPANY,
        ev_created_2,
        "my_work",
        "my_work",
        t2,
        "task.created",
    )
    .await;
    let d_updated = insert_active_delivery(
        &pool,
        COMPANY,
        ev_updated,
        "my_work",
        "my_work",
        t,
        "task.updated",
    )
    .await;
    let d_moved = insert_active_delivery(
        &pool,
        COMPANY,
        ev_moved,
        "my_work",
        "my_work",
        t,
        "task.moved",
    )
    .await;
    let d_project = insert_active_delivery(
        &pool,
        COMPANY,
        ev_project_created,
        "my_work",
        "my_work",
        p,
        "project.created",
    )
    .await;
    let d_whatsapp_my_work = insert_active_delivery(
        &pool,
        COMPANY,
        ev_whatsapp,
        "my_work",
        "my_work",
        Uuid::now_v7(),
        "whatsapp.message_received",
    )
    .await;
    let d_cross_company = insert_active_delivery(
        &pool,
        COMPANY,
        ev_foreign,
        "my_work",
        "my_work",
        foreign_task,
        "task.updated",
    )
    .await;

    let audit_before: i64 = sqlx::query_scalar("SELECT count(*) FROM audit_entry")
        .fetch_one(&pool)
        .await
        .unwrap();
    let event_before: i64 = sqlx::query_scalar("SELECT count(*) FROM event")
        .fetch_one(&pool)
        .await
        .unwrap();

    // 1. Non-my_work subscriber (even with a genuine active lease) and unsupported event kinds are refused.
    assert_eq!(
        leased_task_reference(&app, &leads_lease).await,
        Err(ActionError::Denied)
    );
    assert_eq!(
        leased_task_reference(&app, &d_project.lease()).await,
        Err(ActionError::Denied)
    );
    assert_eq!(
        leased_task_reference(&app, &d_whatsapp_my_work.lease()).await,
        Err(ActionError::Denied)
    );

    // 2. Invalid / nil lease fields and missing deliveries are refused.
    let mut nil_token = d_created.clone();
    nil_token.lease_token = Uuid::nil();
    assert_eq!(
        leased_task_reference(&app, &nil_token.lease()).await,
        Err(ActionError::Invalid)
    );
    let mut missing = d_created.clone();
    missing.id = Uuid::now_v7();
    assert_eq!(
        leased_task_reference(&app, &missing.lease()).await,
        Err(ActionError::NotFound)
    );

    // 3. Mismatched lease token -> Conflict; mismatched event/subscriber/plugin/company -> Denied.
    let mut mismatched_token = d_created.clone();
    mismatched_token.lease_token = Uuid::now_v7();
    assert_eq!(
        leased_task_reference(&app, &mismatched_token.lease()).await,
        Err(ActionError::Conflict)
    );
    let mut swapped_event = d_created.clone();
    swapped_event.event_id = ev_updated;
    assert_eq!(
        leased_task_reference(&app, &swapped_event.lease()).await,
        Err(ActionError::Denied)
    );
    let mut swapped_sub = d_created.clone();
    swapped_sub.subscriber = "leads".into();
    assert_eq!(
        leased_task_reference(&app, &swapped_sub.lease()).await,
        Err(ActionError::Denied)
    );
    let mut swapped_plugin = d_created.clone();
    swapped_plugin.plugin = "projects".into();
    assert_eq!(
        leased_task_reference(&app, &swapped_plugin.lease()).await,
        Err(ActionError::Denied)
    );

    // 4. Foreign company and cross-company event deliveries are refused.
    let mut foreign_company_lease = d_created.clone();
    foreign_company_lease.company_id = Uuid::from_u128(0xa2);
    assert_eq!(
        leased_task_reference(&app, &foreign_company_lease.lease()).await,
        Err(ActionError::Denied)
    );
    assert_eq!(
        leased_task_reference(&app, &d_cross_company.lease()).await,
        Err(ActionError::Denied)
    );

    // 5. Expired, delivered (acked), and quarantined leases are refused with Conflict.
    sqlx::query(
        "UPDATE event_delivery
         SET lease_expires_at = clock_timestamp() - interval '1 second'
         WHERE id = $1",
    )
    .bind(d_created.id)
    .execute(&pool)
    .await
    .unwrap();
    assert_eq!(
        leased_task_reference(&app, &d_created.lease()).await,
        Err(ActionError::Conflict)
    );

    sqlx::query(
        "UPDATE event_delivery
         SET status = 'delivered', lease_token = NULL, lease_expires_at = NULL, delivered_at = clock_timestamp()
         WHERE id = $1",
    )
    .bind(d_created.id)
    .execute(&pool)
    .await
    .unwrap();
    assert_eq!(
        leased_task_reference(&app, &d_created.lease()).await,
        Err(ActionError::Conflict)
    );

    sqlx::query(
        "UPDATE event_delivery
         SET status = 'quarantined', lease_token = NULL, lease_expires_at = NULL,
             delivered_at = NULL, quarantined_at = clock_timestamp(), error_code = 'delivery.poison_event'
         WHERE id = $1",
    )
    .bind(d_created.id)
    .execute(&pool)
    .await
    .unwrap();
    assert_eq!(
        leased_task_reference(&app, &d_created.lease()).await,
        Err(ActionError::Conflict)
    );

    // 6. `my_work` lists `task.created`/`task.updated`/`task.moved` in `plugin.toml`, so its
    //    active leases for them resolve; a switched-off plugin on either side is refused.
    for d in [&d_created_active, &d_updated, &d_moved] {
        assert!(
            leased_task_reference(&app, &d.lease())
                .await
                .unwrap()
                .is_some()
        );
    }

    sqlx::query("UPDATE plugin_state SET enabled = false WHERE plugin = 'projects'")
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(
        leased_task_reference(&app, &d_updated.lease()).await,
        Err(ActionError::PluginDisabled)
    );
    sqlx::raw_sql(
        "UPDATE plugin_state SET enabled = true WHERE plugin = 'projects';
         UPDATE plugin_state SET enabled = false WHERE plugin = 'my_work';",
    )
    .execute(&pool)
    .await
    .unwrap();
    assert_eq!(
        leased_task_reference(&app, &d_moved.lease()).await,
        Err(ActionError::PluginDisabled)
    );

    // Pure read: no events or audit entries created.
    let audit_after: i64 = sqlx::query_scalar("SELECT count(*) FROM audit_entry")
        .fetch_one(&pool)
        .await
        .unwrap();
    let event_after: i64 = sqlx::query_scalar("SELECT count(*) FROM event")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(audit_after, audit_before);
    assert_eq!(event_after, event_before);
}

#[sqlx::test(migrations = "../../../migrations/core")]
async fn fetch_leased_task_reference_resolves_verified_subject_without_titles_under_app_role(
    pool: PgPool,
) {
    use crate::actions::board::{Move, MoveInput};
    use backbone_core::actions::deliveries::LeasedEventReference;
    use backbone_core::actions::run;
    use std::collections::BTreeSet;

    assert!(is_supported_leased_task_event("task.created"));
    assert!(is_supported_leased_task_event("task.updated"));
    assert!(is_supported_leased_task_event("task.moved"));
    for unsupported in [
        "",
        "project.created",
        "project.updated",
        "checklist.changed",
        "comment.added",
        "time.logged",
        "task.completed",
        "task.deleted",
        "whatsapp.message_received",
    ] {
        assert!(
            !is_supported_leased_task_event(unsupported),
            "unexpectedly accepted {unsupported}"
        );
    }

    fixture(&pool, "all").await;
    let p = project(&pool, &OWNER_HASH, "Sensitive Project Name", vec![MATE]).await;
    let t = task(
        &pool,
        &OWNER_HASH,
        p,
        "Sensitive Task Title",
        OWNER,
        "2027-04-01",
    )
    .await;
    run::<TaskSave>(
        &ctx(&pool, &OWNER_HASH),
        TaskInput {
            id: Some(t),
            project: p,
            title: "Sensitive Task Renamed".into(),
            assignee: MATE,
            due_on: "2027-04-15".into(),
        },
    )
    .await
    .unwrap();
    run::<Move>(
        &ctx(&pool, &OWNER_HASH),
        MoveInput {
            task: t,
            to: Column::Done,
        },
    )
    .await
    .unwrap();

    foreign_company(&pool).await;
    let foreign_task = Uuid::from_u128(0x0000_0000_0000_0000_0000_0000_0000_00f4);
    sqlx::query(
        "INSERT INTO projects_task (id,created_by,project_id,assignee_id,title,due_on,status)
         VALUES ($1,$2,$3,$2,'Foreign Secret','2027-04-20','todo')",
    )
    .bind(foreign_task)
    .bind(FOREIGN)
    .bind(FOREIGN_PROJECT)
    .execute(&pool)
    .await
    .unwrap();

    let app = as_app(&pool).await;
    let mut tx = app.begin().await.unwrap();

    let verified = LeasedEventReference {
        company_id: COMPANY,
        delivery_id: Uuid::now_v7(),
        event_id: Uuid::now_v7(),
        kind: "task.moved".into(),
        subject: t,
    };
    let resolved = fetch_leased_task_reference(&verified, &mut tx)
        .await
        .unwrap()
        .expect("task present in verified company");
    assert_eq!(
        resolved,
        TaskReference {
            id: t,
            company_id: COMPANY,
            revision: 3,
            assignee: MATE,
            due_on: "2027-04-15".into(),
            status: Column::Done,
        }
    );

    let json = serde_json::to_value(&resolved).unwrap();
    let encoded = json.to_string();
    for forbidden in ["Sensitive", "Owner", "Mate", "Foreign"] {
        assert!(!encoded.contains(forbidden), "leaked {forbidden}");
    }
    let keys: BTreeSet<&str> = json
        .as_object()
        .unwrap()
        .keys()
        .map(String::as_str)
        .collect();
    assert_eq!(
        keys,
        BTreeSet::from([
            "assignee",
            "company_id",
            "due_on",
            "id",
            "revision",
            "status"
        ])
    );

    // Cross-company and deleted/missing tasks yield Ok(None), never foreign data.
    let cross_company = LeasedEventReference {
        company_id: COMPANY,
        delivery_id: Uuid::now_v7(),
        event_id: Uuid::now_v7(),
        kind: "task.updated".into(),
        subject: foreign_task,
    };
    assert_eq!(
        fetch_leased_task_reference(&cross_company, &mut tx)
            .await
            .unwrap(),
        None
    );
    let missing_task = LeasedEventReference {
        company_id: COMPANY,
        delivery_id: Uuid::now_v7(),
        event_id: Uuid::now_v7(),
        kind: "task.created".into(),
        subject: Uuid::now_v7(),
    };
    assert_eq!(
        fetch_leased_task_reference(&missing_task, &mut tx)
            .await
            .unwrap(),
        None
    );

    let nil_subject = LeasedEventReference {
        company_id: COMPANY,
        delivery_id: Uuid::now_v7(),
        event_id: Uuid::now_v7(),
        kind: "task.created".into(),
        subject: Uuid::nil(),
    };
    assert_eq!(
        fetch_leased_task_reference(&nil_subject, &mut tx).await,
        Err(ActionError::Invalid)
    );
    tx.commit().await.unwrap();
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
