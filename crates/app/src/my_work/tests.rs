use super::*;
use backbone_core::actions::{ActionError, Ctx, Validate, run};
use backbone_plugin_projects::actions::{
    board::{Column, Move, MoveInput},
    tasks::{TaskInput, TaskSave},
};
use sqlx::PgPool;
use uuid::Uuid;

const COMPANY_A: Uuid = Uuid::from_u128(0xa1);
const COMPANY_B: Uuid = Uuid::from_u128(0xa2);
const ALICE: Uuid = Uuid::from_u128(0x11);
const BOB: Uuid = Uuid::from_u128(0x12);
const OUTSIDER: Uuid = Uuid::from_u128(0x13);
const FOREIGN: Uuid = Uuid::from_u128(0x21);

static ALICE_HASH: [u8; 32] = [0x11; 32];
static BOB_HASH: [u8; 32] = [0x12; 32];
static OUTSIDER_HASH: [u8; 32] = [0x13; 32];
static FOREIGN_HASH: [u8; 32] = [0x21; 32];

fn ctx<'a>(pool: &'a PgPool, hash: &'a [u8; 32]) -> Ctx<'a> {
    Ctx {
        pool,
        session_hash: hash,
    }
}

fn task_uuid(n: u128) -> Uuid {
    Uuid::from_u128(0x0000_0000_0000_7000_8000_0000_0000_0000 + n)
}

fn project_uuid(n: u128) -> Uuid {
    Uuid::from_u128(0x0000_0000_0000_7000_9000_0000_0000_0000 + n)
}

async fn fixture(pool: &PgPool) {
    backbone_core::db::migrate(pool).await.unwrap();
    backbone_plugin_my_work::migrate(pool).await.unwrap();
    backbone_plugin_projects::migrate(pool).await.unwrap();
    sqlx::raw_sql(
        r#"
        INSERT INTO company (id, created_by, name, timezone, currency, week_start, country)
        VALUES ('00000000-0000-0000-0000-0000000000a1', '00000000-0000-0000-0000-000000000011', 'One', 'UTC', 'GBP', 1, 'GB');
        INSERT INTO person (id, company_id, created_by, name, email, status) VALUES
          ('00000000-0000-0000-0000-000000000011', '00000000-0000-0000-0000-0000000000a1', '00000000-0000-0000-0000-000000000011', 'Alice', 'alice@example.invalid', 'active'),
          ('00000000-0000-0000-0000-000000000012', '00000000-0000-0000-0000-0000000000a1', '00000000-0000-0000-0000-000000000011', 'Bob', 'bob@example.invalid', 'active'),
          ('00000000-0000-0000-0000-000000000013', '00000000-0000-0000-0000-0000000000a1', '00000000-0000-0000-0000-000000000011', 'Outsider', 'outsider@example.invalid', 'active');
        INSERT INTO session (id, created_by, person_id, token_hash, expires_at)
        SELECT gen_random_uuid(), id, id, decode(repeat(right(id::text, 2), 32), 'hex'), now() + interval '1 hour'
        FROM person;
        INSERT INTO team (id, created_by, name, manager_id)
        VALUES ('00000000-0000-0000-0000-0000000000b1', '00000000-0000-0000-0000-000000000011', 'Crew', '00000000-0000-0000-0000-000000000011');
        INSERT INTO team_member (id, created_by, team_id, person_id) VALUES
          (gen_random_uuid(), '00000000-0000-0000-0000-000000000011', '00000000-0000-0000-0000-0000000000b1', '00000000-0000-0000-0000-000000000011'),
          (gen_random_uuid(), '00000000-0000-0000-0000-000000000011', '00000000-0000-0000-0000-0000000000b1', '00000000-0000-0000-0000-000000000012');
        INSERT INTO plugin_state (id, created_by, plugin, enabled) VALUES
          (gen_random_uuid(), '00000000-0000-0000-0000-000000000011', 'my_work', true),
          (gen_random_uuid(), '00000000-0000-0000-0000-000000000011', 'projects', true);
        "#,
    )
    .execute(pool)
    .await
    .unwrap();
}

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

async fn grant(pool: &PgPool, person: Uuid, capability: &str, scope: &str) {
    sqlx::query(
        "INSERT INTO person_grant (id, created_by, person_id, capability, scope)
         VALUES (gen_random_uuid(), $1, $1, $2, $3)",
    )
    .bind(person)
    .bind(capability)
    .bind(scope)
    .execute(pool)
    .await
    .unwrap();
}

async fn create_project(
    pool: &PgPool,
    id: Uuid,
    company_id: Uuid,
    owner_id: Uuid,
    name: &str,
    members: &[Uuid],
) {
    sqlx::query(
        "INSERT INTO projects_project (id, created_by, company_id, owner_id, name)
         VALUES ($1, $2, $3, $2, $4)",
    )
    .bind(id)
    .bind(owner_id)
    .bind(company_id)
    .bind(name)
    .execute(pool)
    .await
    .unwrap();

    for member in members {
        sqlx::query(
            "INSERT INTO projects_member (id, created_by, project_id, person_id)
             VALUES (gen_random_uuid(), $1, $2, $3)
             ON CONFLICT (project_id, person_id) DO NOTHING",
        )
        .bind(owner_id)
        .bind(id)
        .bind(member)
        .execute(pool)
        .await
        .unwrap();
    }
}

struct LiveTask<'a> {
    id: Uuid,
    project_id: Uuid,
    created_by: Uuid,
    assignee_id: Uuid,
    title: &'a str,
    due_on: &'a str,
    status: &'a str,
    revision: i64,
}

async fn insert_live_task(pool: &PgPool, task: LiveTask<'_>) {
    sqlx::query(
        "INSERT INTO projects_task (id, created_by, project_id, assignee_id, title, due_on, status, revision)
         VALUES ($1, $2, $3, $4, $5, $6::text::date, $7, $8)",
    )
    .bind(task.id)
    .bind(task.created_by)
    .bind(task.project_id)
    .bind(task.assignee_id)
    .bind(task.title)
    .bind(task.due_on)
    .bind(task.status)
    .bind(task.revision)
    .execute(pool)
    .await
    .unwrap();
}

async fn insert_projection_active(
    pool: &PgPool,
    company_id: Uuid,
    task_id: Uuid,
    revision: i64,
    assignee_id: Uuid,
    due_on: Option<&str>,
) {
    sqlx::query(
        "INSERT INTO my_work_task_projection
         (id, created_by, company_id, task_id, revision, assignee_id, due_on, removed_at)
         VALUES (gen_random_uuid(), $1, $2, $3, $4, $1, $5::text::date, NULL)",
    )
    .bind(assignee_id)
    .bind(company_id)
    .bind(task_id)
    .bind(revision)
    .bind(due_on)
    .execute(pool)
    .await
    .unwrap();
}

#[sqlx::test(migrations = false)]
async fn filters_reassigned_stale_done_and_tombstones_under_app_grants_without_titles_or_cursor_leaks(
    pool: PgPool,
) {
    fixture(&pool).await;
    grant(&pool, ALICE, "my_work.view", "own").await;
    grant(&pool, ALICE, "projects.view", "all").await;
    grant(&pool, ALICE, "projects.edit", "all").await;

    let shared_project = project_uuid(1);
    create_project(
        &pool,
        shared_project,
        COMPANY_A,
        ALICE,
        "Alpha",
        &[ALICE, BOB],
    )
    .await;

    let t_open = task_uuid(1);
    let t_reassigned_via_action = task_uuid(2);
    let t_reassigned_matching_rev = task_uuid(3);
    let t_stale_rev = task_uuid(4);
    let t_ahead_rev = task_uuid(5);
    let t_done_via_action = task_uuid(6);
    let t_done_matching_rev = task_uuid(7);
    let t_tombstone = task_uuid(8);
    let t_missing_live = task_uuid(9);

    for (id, assignee, title, due, status, rev) in [
        (
            t_open,
            ALICE,
            "Secret Visible Task",
            "2027-03-05",
            "doing",
            1,
        ),
        (
            t_reassigned_via_action,
            ALICE,
            "Secret Reassigned One",
            "2027-03-01",
            "todo",
            1,
        ),
        (
            t_reassigned_matching_rev,
            BOB,
            "Secret Reassigned Two",
            "2027-03-02",
            "todo",
            1,
        ),
        (
            t_stale_rev,
            ALICE,
            "Secret Stale Rev",
            "2027-03-03",
            "todo",
            1,
        ),
        (
            t_ahead_rev,
            ALICE,
            "Secret Ahead Rev",
            "2027-03-04",
            "todo",
            2,
        ),
        (
            t_done_via_action,
            ALICE,
            "Secret Done Action",
            "2027-03-06",
            "todo",
            1,
        ),
        (
            t_done_matching_rev,
            ALICE,
            "Secret Done Matching",
            "2027-03-07",
            "done",
            1,
        ),
    ] {
        insert_live_task(
            &pool,
            LiveTask {
                id,
                project_id: shared_project,
                created_by: ALICE,
                assignee_id: assignee,
                title,
                due_on: due,
                status,
                revision: rev,
            },
        )
        .await;
    }

    // Projection initially sees all active tasks (plus a stale-assignee, done, tombstone, and deleted task).
    for (id, rev, due) in [
        (t_open, 1, Some("2027-03-05")),
        (t_reassigned_via_action, 1, Some("2027-03-01")),
        (t_reassigned_matching_rev, 1, Some("2027-03-02")),
        (t_stale_rev, 1, Some("2027-03-03")),
        (t_ahead_rev, 3, Some("2027-03-04")),
        (t_done_via_action, 1, Some("2027-03-06")),
        (t_done_matching_rev, 1, Some("2027-03-07")),
        (t_missing_live, 1, Some("2027-03-08")),
    ] {
        insert_projection_active(&pool, COMPANY_A, id, rev, ALICE, due).await;
    }
    sqlx::query(
        "INSERT INTO my_work_task_projection
         (id, created_by, company_id, task_id, revision, assignee_id, due_on, removed_at)
         VALUES (gen_random_uuid(), $1, $2, $3, 4, NULL, NULL, now())",
    )
    .bind(ALICE)
    .bind(COMPANY_A)
    .bind(t_tombstone)
    .execute(&pool)
    .await
    .unwrap();

    // Mutate live state via Projects actions without updating the projection yet:
    // 1) reassign t_reassigned_via_action to BOB while Alice still has project access;
    run::<TaskSave>(
        &ctx(&pool, &ALICE_HASH),
        TaskInput {
            id: Some(t_reassigned_via_action),
            project: shared_project,
            title: "Secret Reassigned One".into(),
            assignee: BOB,
            due_on: "2027-03-01".into(),
        },
    )
    .await
    .unwrap();
    // 2) edit t_stale_rev so live revision becomes 2 while projection still holds 1;
    run::<TaskSave>(
        &ctx(&pool, &ALICE_HASH),
        TaskInput {
            id: Some(t_stale_rev),
            project: shared_project,
            title: "Secret Stale Rev Updated".into(),
            assignee: ALICE,
            due_on: "2027-03-03".into(),
        },
    )
    .await
    .unwrap();
    // 3) complete t_done_via_action via board move.
    run::<Move>(
        &ctx(&pool, &ALICE_HASH),
        MoveInput {
            task: t_done_via_action,
            to: Column::Done,
        },
    )
    .await
    .unwrap();

    let app = as_app(&pool).await;
    let app_alice = ctx(&app, &ALICE_HASH);

    // Invalid limits are rejected.
    assert_eq!(
        PersonalTaskQuery {
            after: None,
            limit: Some(0),
        }
        .validate(),
        Err(ActionError::Invalid)
    );
    assert_eq!(
        personal_tasks(
            &app_alice,
            PersonalTaskQuery {
                after: None,
                limit: Some(MAX_PERSONAL_TASK_LIMIT + 1),
            },
        )
        .await,
        Err(ActionError::Invalid)
    );

    let audit_before: i64 = sqlx::query_scalar("SELECT count(*) FROM audit_entry")
        .fetch_one(&pool)
        .await
        .unwrap();
    let event_before: i64 = sqlx::query_scalar("SELECT count(*) FROM event")
        .fetch_one(&pool)
        .await
        .unwrap();

    // Even though Alice has `projects.view` = `all` and `visible_task_references` returns
    // t_reassigned_via_action, t_reassigned_matching_rev, t_stale_rev, t_ahead_rev, t_done_via_action,
    // and t_done_matching_rev, `personal_tasks` returns ONLY `t_open`.
    let page = personal_tasks(&app_alice, PersonalTaskQuery::default())
        .await
        .unwrap();
    assert_eq!(
        page,
        PersonalTaskPage {
            items: vec![TaskReference {
                id: t_open,
                company_id: COMPANY_A,
                revision: 1,
                assignee: ALICE,
                due_on: "2027-03-05".into(),
                status: Column::Doing,
            }],
            next_after: None,
        }
    );

    // Serialized items never include titles.
    let rendered = format!("{:?}", page.items);
    assert!(!rendered.contains("Secret"));

    // Read-only composition emits no events or audit rows.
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

    // Once the stale projection row catches up to live revision 2, t_stale_rev appears too.
    sqlx::query("UPDATE my_work_task_projection SET revision = 2 WHERE task_id = $1")
        .bind(t_stale_rev)
        .execute(&pool)
        .await
        .unwrap();
    let caught_up = personal_tasks(&app_alice, PersonalTaskQuery::default())
        .await
        .unwrap();
    assert_eq!(
        caught_up.items.iter().map(|t| t.id).collect::<Vec<_>>(),
        vec![t_stale_rev, t_open]
    );
}

#[sqlx::test(migrations = false)]
async fn preserves_pagination_across_empty_intermediate_pages_and_redacts_cursor_debug(
    pool: PgPool,
) {
    fixture(&pool).await;
    grant(&pool, ALICE, "my_work.view", "own").await;
    grant(&pool, ALICE, "projects.view", "own").await;

    let visible_project = project_uuid(10);
    let hidden_project = project_uuid(11);
    create_project(
        &pool,
        visible_project,
        COMPANY_A,
        ALICE,
        "Visible",
        &[ALICE, BOB],
    )
    .await;
    create_project(
        &pool,
        hidden_project,
        COMPANY_A,
        OUTSIDER,
        "Hidden",
        &[OUTSIDER],
    )
    .await;

    let t1 = task_uuid(101);
    let t2 = task_uuid(102);
    let t3_reassigned = task_uuid(103);
    let t4_no_access = task_uuid(104);
    let t5 = task_uuid(105);
    let t6_done = task_uuid(106);

    for (id, project_id, created_by, assignee_id, title, due_on, status) in [
        (
            t1,
            visible_project,
            ALICE,
            ALICE,
            "Title 1",
            "2027-04-01",
            "todo",
        ),
        (
            t2,
            visible_project,
            ALICE,
            ALICE,
            "Title 2",
            "2027-04-02",
            "doing",
        ),
        (
            t3_reassigned,
            visible_project,
            ALICE,
            BOB,
            "Title 3",
            "2027-04-03",
            "todo",
        ),
        (
            t4_no_access,
            hidden_project,
            OUTSIDER,
            ALICE,
            "Title 4",
            "2027-04-04",
            "todo",
        ),
        (
            t5,
            visible_project,
            ALICE,
            ALICE,
            "Title 5",
            "2027-04-05",
            "todo",
        ),
        (
            t6_done,
            visible_project,
            ALICE,
            ALICE,
            "Title 6",
            "2027-04-06",
            "done",
        ),
    ] {
        insert_live_task(
            &pool,
            LiveTask {
                id,
                project_id,
                created_by,
                assignee_id,
                title,
                due_on,
                status,
                revision: 1,
            },
        )
        .await;
    }

    for (id, due) in [
        (t1, "2027-04-01"),
        (t2, "2027-04-02"),
        (t3_reassigned, "2027-04-03"),
        (t4_no_access, "2027-04-04"),
        (t5, "2027-04-05"),
        (t6_done, "2027-04-06"),
    ] {
        insert_projection_active(&pool, COMPANY_A, id, 1, ALICE, Some(due)).await;
    }

    let app = as_app(&pool).await;
    let app_alice = ctx(&app, &ALICE_HASH);

    let page1 = personal_tasks(
        &app_alice,
        PersonalTaskQuery {
            after: None,
            limit: Some(2),
        },
    )
    .await
    .unwrap();
    assert_eq!(
        page1.items.iter().map(|t| t.id).collect::<Vec<_>>(),
        vec![t1, t2]
    );
    let cursor1 = page1.next_after.expect("page 1 has cursor");

    // Debug representation never leaks the hidden task ID or due date.
    let debug_cursor1 = format!("{cursor1:?}");
    assert!(!debug_cursor1.contains(&t2.to_string()));
    assert!(!debug_cursor1.contains("2027-04-02"));

    // Page 2 has 2 candidates (t3_reassigned, t4_no_access), both filtered out,
    // yet pagination continues cleanly to page 3 via `next_after`.
    let page2 = personal_tasks(
        &app_alice,
        PersonalTaskQuery {
            after: Some(cursor1),
            limit: Some(2),
        },
    )
    .await
    .unwrap();
    assert!(page2.items.is_empty());
    let cursor2 = page2
        .next_after
        .expect("empty intermediate page keeps cursor");

    let debug_cursor2 = format!("{cursor2:?}");
    assert!(!debug_cursor2.contains(&t4_no_access.to_string()));
    assert!(!debug_cursor2.contains("2027-04-04"));

    // Page 3 sees t5 and filters out t6_done, ending with `next_after = None`.
    let page3 = personal_tasks(
        &app_alice,
        PersonalTaskQuery {
            after: Some(cursor2),
            limit: Some(2),
        },
    )
    .await
    .unwrap();
    assert_eq!(
        page3.items.iter().map(|t| t.id).collect::<Vec<_>>(),
        vec![t5]
    );
    assert_eq!(page3.next_after, None);

    // Also verify a completely empty trailing page ends with `next_after = None`.
    sqlx::query("UPDATE projects_task SET status = 'done' WHERE id = $1")
        .bind(t5)
        .execute(&pool)
        .await
        .unwrap();
    let empty_tail = personal_tasks(
        &app_alice,
        PersonalTaskQuery {
            after: Some(cursor2),
            limit: Some(2),
        },
    )
    .await
    .unwrap();
    assert!(empty_tail.items.is_empty());
    assert_eq!(empty_tail.next_after, None);
}

#[sqlx::test(migrations = false)]
async fn enforces_revocation_disabled_plugins_and_company_isolation(pool: PgPool) {
    fixture(&pool).await;
    grant(&pool, ALICE, "my_work.view", "own").await;
    grant(&pool, ALICE, "projects.view", "own").await;

    let project_a = project_uuid(20);
    create_project(
        &pool,
        project_a,
        COMPANY_A,
        ALICE,
        "Company A Project",
        &[ALICE],
    )
    .await;
    let t_a1 = task_uuid(201);
    let t_a2 = task_uuid(202);
    insert_live_task(
        &pool,
        LiveTask {
            id: t_a1,
            project_id: project_a,
            created_by: ALICE,
            assignee_id: ALICE,
            title: "A1",
            due_on: "2027-05-01",
            status: "todo",
            revision: 1,
        },
    )
    .await;
    insert_live_task(
        &pool,
        LiveTask {
            id: t_a2,
            project_id: project_a,
            created_by: ALICE,
            assignee_id: ALICE,
            title: "A2",
            due_on: "2027-05-02",
            status: "todo",
            revision: 1,
        },
    )
    .await;
    insert_projection_active(&pool, COMPANY_A, t_a1, 1, ALICE, Some("2027-05-01")).await;
    insert_projection_active(&pool, COMPANY_A, t_a2, 1, ALICE, Some("2027-05-02")).await;

    // Seed a second company and a foreign task + projection entry.
    sqlx::raw_sql(
        r#"
        DROP INDEX company_single_install;
        INSERT INTO company (id, created_by, name, timezone, currency, week_start, country)
        VALUES ('00000000-0000-0000-0000-0000000000a2', '00000000-0000-0000-0000-000000000011', 'Two', 'UTC', 'GBP', 1, 'GB');
        INSERT INTO person (id, company_id, created_by, name, email, status)
        VALUES ('00000000-0000-0000-0000-000000000021', '00000000-0000-0000-0000-0000000000a2', '00000000-0000-0000-0000-000000000011', 'Foreign', 'foreign@example.invalid', 'active');
        INSERT INTO session (id, created_by, person_id, token_hash, expires_at)
        VALUES (gen_random_uuid(), '00000000-0000-0000-0000-000000000021', '00000000-0000-0000-0000-000000000021', decode(repeat('21', 32), 'hex'), now() + interval '1 hour');
        "#,
    )
    .execute(&pool)
    .await
    .unwrap();
    grant(&pool, FOREIGN, "my_work.view", "all").await;
    grant(&pool, FOREIGN, "projects.view", "all").await;

    let project_b = project_uuid(21);
    create_project(
        &pool,
        project_b,
        COMPANY_B,
        FOREIGN,
        "Company B Project",
        &[FOREIGN],
    )
    .await;
    let t_b1 = task_uuid(203);
    insert_live_task(
        &pool,
        LiveTask {
            id: t_b1,
            project_id: project_b,
            created_by: FOREIGN,
            assignee_id: FOREIGN,
            title: "B1",
            due_on: "2027-05-01",
            status: "todo",
            revision: 1,
        },
    )
    .await;
    insert_projection_active(&pool, COMPANY_B, t_b1, 1, FOREIGN, Some("2027-05-01")).await;
    // Even if a corrupt projection row in Company A pointed at Company B's task, it stays hidden.
    insert_projection_active(&pool, COMPANY_A, t_b1, 1, ALICE, Some("2027-05-03")).await;

    let app = as_app(&pool).await;
    let app_alice = ctx(&app, &ALICE_HASH);
    let app_bob = ctx(&app, &BOB_HASH);
    let app_outsider = ctx(&app, &OUTSIDER_HASH);
    let app_foreign = ctx(&app, &FOREIGN_HASH);

    // Company isolation in both directions.
    let alice_all = personal_tasks(&app_alice, PersonalTaskQuery::default())
        .await
        .unwrap();
    assert_eq!(
        alice_all.items.iter().map(|t| t.id).collect::<Vec<_>>(),
        vec![t_a1, t_a2]
    );
    let foreign_all = personal_tasks(&app_foreign, PersonalTaskQuery::default())
        .await
        .unwrap();
    assert_eq!(
        foreign_all.items.iter().map(|t| t.id).collect::<Vec<_>>(),
        vec![t_b1]
    );

    // Disabled plugin checks: `projects` off, `my_work` off, both off.
    sqlx::query("UPDATE plugin_state SET enabled = false WHERE plugin = 'projects'")
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(
        personal_tasks(&app_alice, PersonalTaskQuery::default()).await,
        Err(ActionError::PluginDisabled)
    );

    sqlx::query("UPDATE plugin_state SET enabled = false WHERE plugin = 'my_work'")
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(
        personal_tasks(&app_alice, PersonalTaskQuery::default()).await,
        Err(ActionError::PluginDisabled)
    );

    sqlx::query("UPDATE plugin_state SET enabled = true WHERE plugin = 'projects'")
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(
        personal_tasks(&app_alice, PersonalTaskQuery::default()).await,
        Err(ActionError::PluginDisabled)
    );

    sqlx::query("UPDATE plugin_state SET enabled = true WHERE plugin = 'my_work'")
        .execute(&pool)
        .await
        .unwrap();

    // Pagination + project membership revocation vs capability revocation.
    let page1 = personal_tasks(
        &app_alice,
        PersonalTaskQuery {
            after: None,
            limit: Some(1),
        },
    )
    .await
    .unwrap();
    assert_eq!(
        page1.items.iter().map(|t| t.id).collect::<Vec<_>>(),
        vec![t_a1]
    );
    let cursor1 = page1.next_after.unwrap();

    // Removing project membership (when Alice is not owner and has `own` scope) hides t_a2 cleanly.
    sqlx::query("UPDATE projects_project SET owner_id = $1 WHERE id = $2")
        .bind(BOB)
        .bind(project_a)
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query("DELETE FROM projects_member WHERE project_id = $1 AND person_id = $2")
        .bind(project_a)
        .bind(ALICE)
        .execute(&pool)
        .await
        .unwrap();
    let hidden_page2 = personal_tasks(
        &app_alice,
        PersonalTaskQuery {
            after: Some(cursor1),
            limit: Some(1),
        },
    )
    .await
    .unwrap();
    assert!(hidden_page2.items.is_empty());
    assert!(hidden_page2.next_after.is_some());

    // Revoking `projects.view` between pages denies page 2 immediately.
    sqlx::query("DELETE FROM person_grant WHERE person_id = $1 AND capability = 'projects.view'")
        .bind(ALICE)
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(
        personal_tasks(
            &app_alice,
            PersonalTaskQuery {
                after: Some(cursor1),
                limit: Some(1),
            },
        )
        .await,
        Err(ActionError::Denied)
    );

    // Restoring `projects.view` and revoking `my_work.view` also denies immediately.
    grant(&pool, ALICE, "projects.view", "own").await;
    sqlx::query("DELETE FROM person_grant WHERE person_id = $1 AND capability = 'my_work.view'")
        .bind(ALICE)
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(
        personal_tasks(&app_alice, PersonalTaskQuery::default()).await,
        Err(ActionError::Denied)
    );

    // Role deny override denies even with a direct grant.
    grant(&pool, BOB, "my_work.view", "own").await;
    grant(&pool, BOB, "projects.view", "own").await;
    let role_id = Uuid::now_v7();
    sqlx::query("INSERT INTO role (id, created_by, name) VALUES ($1, $2, 'Worker')")
        .bind(role_id)
        .bind(ALICE)
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query(
        "INSERT INTO person_role (id, created_by, person_id, role_id) VALUES (gen_random_uuid(), $1, $2, $3)",
    )
    .bind(ALICE)
    .bind(BOB)
    .bind(role_id)
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO role_deny (id, created_by, role_id, capability, source)
         VALUES (gen_random_uuid(), $1, $2, 'projects.view', 'owner_switch')",
    )
    .bind(ALICE)
    .bind(role_id)
    .execute(&pool)
    .await
    .unwrap();
    assert_eq!(
        personal_tasks(&app_bob, PersonalTaskQuery::default()).await,
        Err(ActionError::Denied)
    );

    // Removing the role deny lets BOB query with `team` scope: even when BOB can see ALICE's
    // tasks via shared team `Crew`, personal_tasks never returns tasks assigned to ALICE.
    sqlx::query("DELETE FROM role_deny WHERE role_id = $1")
        .bind(role_id)
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query("DELETE FROM person_grant WHERE person_id = $1 AND capability = 'projects.view'")
        .bind(BOB)
        .execute(&pool)
        .await
        .unwrap();
    grant(&pool, BOB, "projects.view", "team").await;
    sqlx::query("UPDATE my_work_task_projection SET assignee_id = $1 WHERE task_id = $2")
        .bind(BOB)
        .bind(t_a1)
        .execute(&pool)
        .await
        .unwrap();
    let bob_team_page = personal_tasks(&app_bob, PersonalTaskQuery::default())
        .await
        .unwrap();
    assert!(bob_team_page.items.is_empty());

    // Missing grants, unknown session, inactive person, and erased person are all denied.
    assert_eq!(
        personal_tasks(&app_outsider, PersonalTaskQuery::default()).await,
        Err(ActionError::Denied)
    );
    let unknown_hash = [0x99; 32];
    assert_eq!(
        personal_tasks(&ctx(&app, &unknown_hash), PersonalTaskQuery::default()).await,
        Err(ActionError::Denied)
    );
    grant(&pool, OUTSIDER, "my_work.view", "own").await;
    grant(&pool, OUTSIDER, "projects.view", "own").await;
    sqlx::query("UPDATE person SET status = 'inactive' WHERE id = $1")
        .bind(OUTSIDER)
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(
        personal_tasks(&app_outsider, PersonalTaskQuery::default()).await,
        Err(ActionError::Denied)
    );
    sqlx::query("UPDATE person SET anonymized_at = now() WHERE id = $1")
        .bind(OUTSIDER)
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(
        personal_tasks(&app_outsider, PersonalTaskQuery::default()).await,
        Err(ActionError::Denied)
    );
}

#[sqlx::test(migrations = false)]
async fn reconciliation_maps_current_rows_including_completed_tasks_and_revisions_without_writes_under_app_grants(
    pool: PgPool,
) {
    use backbone_plugin_my_work::{
        occurrences::LocalDate,
        projection::{
            CurrentTaskState, ProjectedTask, ProjectionUpdate, RemovedTask, TaskSnapshot,
            decide_reconciliation,
        },
    };

    fixture(&pool).await;
    grant(&pool, ALICE, "my_work.view", "all").await;
    grant(&pool, ALICE, "projects.view", "all").await;
    grant(&pool, ALICE, "projects.edit", "all").await;

    let project_alice = project_uuid(30);
    let project_outsider = project_uuid(31);
    create_project(
        &pool,
        project_alice,
        COMPANY_A,
        ALICE,
        "Secret Project Alpha",
        &[ALICE, BOB],
    )
    .await;
    create_project(
        &pool,
        project_outsider,
        COMPANY_A,
        OUTSIDER,
        "Secret Project Beta",
        &[OUTSIDER],
    )
    .await;

    let t_todo = task_uuid(301);
    let t_edited = task_uuid(302);
    let t_completed_via_move = task_uuid(303);
    let t_done_other_project = task_uuid(304);

    insert_live_task(
        &pool,
        LiveTask {
            id: t_todo,
            project_id: project_alice,
            created_by: ALICE,
            assignee_id: ALICE,
            title: "Secret Todo Task",
            due_on: "2027-06-01",
            status: "todo",
            revision: 1,
        },
    )
    .await;
    insert_live_task(
        &pool,
        LiveTask {
            id: t_edited,
            project_id: project_alice,
            created_by: ALICE,
            assignee_id: ALICE,
            title: "Secret Original Task",
            due_on: "2027-06-02",
            status: "todo",
            revision: 1,
        },
    )
    .await;
    insert_live_task(
        &pool,
        LiveTask {
            id: t_completed_via_move,
            project_id: project_alice,
            created_by: ALICE,
            assignee_id: BOB,
            title: "Secret Moved To Done",
            due_on: "2027-06-03",
            status: "todo",
            revision: 1,
        },
    )
    .await;
    insert_live_task(
        &pool,
        LiveTask {
            id: t_done_other_project,
            project_id: project_outsider,
            created_by: OUTSIDER,
            assignee_id: OUTSIDER,
            title: "Secret Outsider Done",
            due_on: "2027-06-04",
            status: "done",
            revision: 4,
        },
    )
    .await;

    // Advance revisions through real Projects actions, including completion.
    run::<TaskSave>(
        &ctx(&pool, &ALICE_HASH),
        TaskInput {
            id: Some(t_edited),
            project: project_alice,
            title: "Secret Edited Task".into(),
            assignee: BOB,
            due_on: "2027-06-05".into(),
        },
    )
    .await
    .unwrap();
    run::<Move>(
        &ctx(&pool, &ALICE_HASH),
        MoveInput {
            task: t_completed_via_move,
            to: Column::Doing,
        },
    )
    .await
    .unwrap();
    run::<Move>(
        &ctx(&pool, &ALICE_HASH),
        MoveInput {
            task: t_completed_via_move,
            to: Column::Done,
        },
    )
    .await
    .unwrap();

    let app = as_app(&pool).await;
    let app_alice = ctx(&app, &ALICE_HASH);

    // Invalid limits are rejected cleanly.
    assert_eq!(
        ReconciliationQuery {
            after: None,
            limit: Some(0),
        }
        .validate(),
        Err(ActionError::Invalid)
    );
    assert_eq!(
        reconciliation_tasks(
            &app_alice,
            ReconciliationQuery {
                after: None,
                limit: Some(MAX_RECONCILIATION_LIMIT + 1),
            },
        )
        .await,
        Err(ActionError::Invalid)
    );

    let audit_before: i64 = sqlx::query_scalar("SELECT count(*) FROM audit_entry")
        .fetch_one(&pool)
        .await
        .unwrap();
    let event_before: i64 = sqlx::query_scalar("SELECT count(*) FROM event")
        .fetch_one(&pool)
        .await
        .unwrap();
    let projection_before: i64 = sqlx::query_scalar("SELECT count(*) FROM my_work_task_projection")
        .fetch_one(&pool)
        .await
        .unwrap();

    let page = reconciliation_tasks(&app_alice, ReconciliationQuery::default())
        .await
        .unwrap();
    assert_eq!(page.next_after, None);
    assert_eq!(
        page.items,
        vec![
            TaskSnapshot {
                company_id: COMPANY_A,
                task_id: t_todo,
                assignee_id: ALICE,
                due_on: Some(LocalDate::parse("2027-06-01").unwrap()),
                completed: false,
                revision: 1,
            },
            TaskSnapshot {
                company_id: COMPANY_A,
                task_id: t_edited,
                assignee_id: BOB,
                due_on: Some(LocalDate::parse("2027-06-05").unwrap()),
                completed: false,
                revision: 2,
            },
            TaskSnapshot {
                company_id: COMPANY_A,
                task_id: t_completed_via_move,
                assignee_id: BOB,
                due_on: Some(LocalDate::parse("2027-06-03").unwrap()),
                completed: true,
                revision: 3,
            },
            TaskSnapshot {
                company_id: COMPANY_A,
                task_id: t_done_other_project,
                assignee_id: OUTSIDER,
                due_on: Some(LocalDate::parse("2027-06-04").unwrap()),
                completed: true,
                revision: 4,
            },
        ]
    );

    // Every mapped TaskSnapshot feeds directly into My Work's pure reconciliation decision.
    let decisions: Vec<_> = page
        .items
        .iter()
        .map(|snap| {
            decide_reconciliation(
                COMPANY_A,
                snap.task_id,
                CurrentTaskState::Present(*snap),
                None,
            )
            .unwrap()
        })
        .collect();
    assert_eq!(
        decisions,
        vec![
            ProjectionUpdate::Upsert(ProjectedTask {
                company_id: COMPANY_A,
                task_id: t_todo,
                assignee_id: ALICE,
                due_on: Some(LocalDate::parse("2027-06-01").unwrap()),
                revision: 1,
            }),
            ProjectionUpdate::Upsert(ProjectedTask {
                company_id: COMPANY_A,
                task_id: t_edited,
                assignee_id: BOB,
                due_on: Some(LocalDate::parse("2027-06-05").unwrap()),
                revision: 2,
            }),
            ProjectionUpdate::Remove(RemovedTask {
                company_id: COMPANY_A,
                task_id: t_completed_via_move,
                revision: 3,
            }),
            ProjectionUpdate::Remove(RemovedTask {
                company_id: COMPANY_A,
                task_id: t_done_other_project,
                revision: 4,
            }),
        ]
    );

    // Output never carries titles or project names, and My Work listens only to the three Projects task kinds.
    let rendered = format!("{page:?}");
    assert!(!rendered.contains("Secret"));
    assert_eq!(
        backbone_core::plugin::registry().unwrap()["my_work"]
            .events
            .listens,
        ["task.created", "task.updated", "task.moved"]
    );

    // Pure read performs zero database writes.
    let audit_after: i64 = sqlx::query_scalar("SELECT count(*) FROM audit_entry")
        .fetch_one(&pool)
        .await
        .unwrap();
    let event_after: i64 = sqlx::query_scalar("SELECT count(*) FROM event")
        .fetch_one(&pool)
        .await
        .unwrap();
    let projection_after: i64 = sqlx::query_scalar("SELECT count(*) FROM my_work_task_projection")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(audit_after, audit_before);
    assert_eq!(event_after, event_before);
    assert_eq!(projection_after, projection_before);
}

#[sqlx::test(migrations = false)]
async fn reconciliation_pages_stably_and_enforces_opaque_cursor_and_company_isolation(
    pool: PgPool,
) {
    use backbone_plugin_my_work::occurrences::LocalDate;
    use backbone_plugin_my_work::projection::TaskSnapshot;

    fixture(&pool).await;
    grant(&pool, ALICE, "my_work.view", "all").await;
    grant(&pool, ALICE, "projects.view", "all").await;

    sqlx::raw_sql(
        r#"
        DROP INDEX company_single_install;
        INSERT INTO company (id, created_by, name, timezone, currency, week_start, country)
        VALUES ('00000000-0000-0000-0000-0000000000a2', '00000000-0000-0000-0000-000000000011', 'Two', 'UTC', 'GBP', 1, 'GB');
        INSERT INTO person (id, company_id, created_by, name, email, status)
        VALUES ('00000000-0000-0000-0000-000000000021', '00000000-0000-0000-0000-0000000000a2', '00000000-0000-0000-0000-000000000011', 'Foreign', 'foreign@example.invalid', 'active');
        INSERT INTO session (id, created_by, person_id, token_hash, expires_at)
        VALUES (gen_random_uuid(), '00000000-0000-0000-0000-000000000021', '00000000-0000-0000-0000-000000000021', decode(repeat('21', 32), 'hex'), now() + interval '1 hour');
        "#,
    )
    .execute(&pool)
    .await
    .unwrap();
    grant(&pool, FOREIGN, "my_work.view", "all").await;
    grant(&pool, FOREIGN, "projects.view", "all").await;

    let app = as_app(&pool).await;
    let app_alice = ctx(&app, &ALICE_HASH);
    let app_foreign = ctx(&app, &FOREIGN_HASH);

    // Empty company returns an empty page with no cursor.
    let empty = reconciliation_tasks(&app_alice, ReconciliationQuery::default())
        .await
        .unwrap();
    assert!(empty.items.is_empty());
    assert_eq!(empty.next_after, None);

    let project_a = project_uuid(40);
    let project_b = project_uuid(41);
    create_project(&pool, project_a, COMPANY_A, ALICE, "A", &[ALICE, BOB]).await;
    create_project(&pool, project_b, COMPANY_B, FOREIGN, "B", &[FOREIGN]).await;

    let t1 = task_uuid(401);
    let t2 = task_uuid(402);
    let t3 = task_uuid(403);
    let t4 = task_uuid(404);
    let t5 = task_uuid(405);
    let t6 = task_uuid(406);
    let t_b1 = task_uuid(451);

    // Insert out of task_id order with mixed statuses and revisions.
    for (id, assignee, due, status, rev) in [
        (t3, BOB, "2027-07-03", "doing", 2),
        (t1, ALICE, "2027-07-01", "todo", 1),
        (t5, ALICE, "2027-07-05", "done", 3),
        (t2, BOB, "2027-07-02", "done", 1),
        (t4, OUTSIDER, "2027-07-04", "todo", 1),
    ] {
        insert_live_task(
            &pool,
            LiveTask {
                id,
                project_id: project_a,
                created_by: ALICE,
                assignee_id: assignee,
                title: "Secret Company A",
                due_on: due,
                status,
                revision: rev,
            },
        )
        .await;
    }
    insert_live_task(
        &pool,
        LiveTask {
            id: t_b1,
            project_id: project_b,
            created_by: FOREIGN,
            assignee_id: FOREIGN,
            title: "Secret Company B",
            due_on: "2027-07-01",
            status: "todo",
            revision: 7,
        },
    )
    .await;

    let page1 = reconciliation_tasks(
        &app_alice,
        ReconciliationQuery {
            after: None,
            limit: Some(2),
        },
    )
    .await
    .unwrap();
    assert_eq!(
        page1.items.iter().map(|t| t.task_id).collect::<Vec<_>>(),
        vec![t1, t2]
    );
    let cursor1 = page1.next_after.expect("page 1 has cursor");

    // Opaque cursor hides the underlying task ID in Debug formatting.
    let debug_cursor1 = format!("{cursor1:?}");
    assert!(!debug_cursor1.contains(&t2.to_string()));

    // Cross-company cursor is rejected rather than leaking or resuming across companies.
    assert_eq!(
        reconciliation_tasks(
            &app_foreign,
            ReconciliationQuery {
                after: Some(cursor1),
                limit: Some(2),
            },
        )
        .await,
        Err(ActionError::NotFound)
    );

    // Company B only ever sees its own task.
    let foreign_page = reconciliation_tasks(&app_foreign, ReconciliationQuery::default())
        .await
        .unwrap();
    assert_eq!(
        foreign_page.items,
        vec![TaskSnapshot {
            company_id: COMPANY_B,
            task_id: t_b1,
            assignee_id: FOREIGN,
            due_on: Some(LocalDate::parse("2027-07-01").unwrap()),
            completed: false,
            revision: 7,
        }]
    );
    assert_eq!(foreign_page.next_after, None);

    // Insert t6 mid-traversal after the cursor boundary and mutate t1 before the cursor.
    insert_live_task(
        &pool,
        LiveTask {
            id: t6,
            project_id: project_a,
            created_by: ALICE,
            assignee_id: ALICE,
            title: "Secret Company A Six",
            due_on: "2027-07-06",
            status: "todo",
            revision: 1,
        },
    )
    .await;
    sqlx::query("UPDATE projects_task SET revision = 9 WHERE id = $1")
        .bind(t1)
        .execute(&pool)
        .await
        .unwrap();

    let page2 = reconciliation_tasks(
        &app_alice,
        ReconciliationQuery {
            after: Some(cursor1),
            limit: Some(2),
        },
    )
    .await
    .unwrap();
    assert_eq!(
        page2.items.iter().map(|t| t.task_id).collect::<Vec<_>>(),
        vec![t3, t4]
    );
    let cursor2 = page2.next_after.expect("page 2 has cursor");

    let page3 = reconciliation_tasks(
        &app_alice,
        ReconciliationQuery {
            after: Some(cursor2),
            limit: Some(2),
        },
    )
    .await
    .unwrap();
    assert_eq!(
        page3.items.iter().map(|t| t.task_id).collect::<Vec<_>>(),
        vec![t5, t6]
    );
    assert_eq!(page3.next_after, None);

    // Deleting the cursor anchor task refuses the stale cursor cleanly.
    sqlx::query("DELETE FROM projects_task WHERE id = $1")
        .bind(t2)
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(
        reconciliation_tasks(
            &app_alice,
            ReconciliationQuery {
                after: Some(cursor1),
                limit: Some(2),
            },
        )
        .await,
        Err(ActionError::NotFound)
    );
}

#[sqlx::test(migrations = false)]
async fn reconciliation_enforces_authority_scope_and_role_revocation_between_pages(pool: PgPool) {
    fixture(&pool).await;

    let project_a = project_uuid(50);
    create_project(&pool, project_a, COMPANY_A, ALICE, "Role Test", &[ALICE]).await;
    for (id, due) in [
        (task_uuid(501), "2027-08-01"),
        (task_uuid(502), "2027-08-02"),
        (task_uuid(503), "2027-08-03"),
    ] {
        insert_live_task(
            &pool,
            LiveTask {
                id,
                project_id: project_a,
                created_by: ALICE,
                assignee_id: ALICE,
                title: "Secret Role Task",
                due_on: due,
                status: "todo",
                revision: 1,
            },
        )
        .await;
    }

    // Grant Bob both My Work and Projects all-scope access through a role.
    let role_id = Uuid::now_v7();
    sqlx::query("INSERT INTO role (id, created_by, name) VALUES ($1, $2, 'Reconciler')")
        .bind(role_id)
        .bind(ALICE)
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query(
        "INSERT INTO role_grant (id, created_by, role_id, capability, scope) VALUES
         (gen_random_uuid(), $1, $2, 'my_work.view', 'all'),
         (gen_random_uuid(), $1, $2, 'projects.view', 'all')",
    )
    .bind(ALICE)
    .bind(role_id)
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO person_role (id, created_by, person_id, role_id)
         VALUES (gen_random_uuid(), $1, $2, $3)",
    )
    .bind(ALICE)
    .bind(BOB)
    .bind(role_id)
    .execute(&pool)
    .await
    .unwrap();

    let app = as_app(&pool).await;
    let app_bob = ctx(&app, &BOB_HASH);
    let app_outsider = ctx(&app, &OUTSIDER_HASH);

    // Page 1 succeeds with both all-scope role grants active.
    let page1 = reconciliation_tasks(
        &app_bob,
        ReconciliationQuery {
            after: None,
            limit: Some(1),
        },
    )
    .await
    .unwrap();
    assert_eq!(page1.items.len(), 1);
    let cursor1 = page1.next_after.unwrap();

    // Revoking the role between pages immediately denies page 2.
    sqlx::query("DELETE FROM person_role WHERE person_id = $1 AND role_id = $2")
        .bind(BOB)
        .bind(role_id)
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(
        reconciliation_tasks(
            &app_bob,
            ReconciliationQuery {
                after: Some(cursor1),
                limit: Some(1),
            },
        )
        .await,
        Err(ActionError::Denied)
    );

    // Restoring the role allows page 2.
    sqlx::query(
        "INSERT INTO person_role (id, created_by, person_id, role_id)
         VALUES (gen_random_uuid(), $1, $2, $3)",
    )
    .bind(ALICE)
    .bind(BOB)
    .bind(role_id)
    .execute(&pool)
    .await
    .unwrap();
    let page2 = reconciliation_tasks(
        &app_bob,
        ReconciliationQuery {
            after: Some(cursor1),
            limit: Some(1),
        },
    )
    .await
    .unwrap();
    assert_eq!(page2.items.len(), 1);
    let cursor2 = page2.next_after.unwrap();

    // Downgrading either my_work.view or projects.view to own or team independently denies page 3,
    // while personal_tasks continues to accept own and team scopes.
    for capability in ["my_work.view", "projects.view"] {
        for scope in ["own", "team"] {
            sqlx::query("UPDATE role_grant SET scope = $1 WHERE role_id = $2 AND capability = $3")
                .bind(scope)
                .bind(role_id)
                .bind(capability)
                .execute(&pool)
                .await
                .unwrap();
            assert_eq!(
                reconciliation_tasks(
                    &app_bob,
                    ReconciliationQuery {
                        after: Some(cursor2),
                        limit: Some(1),
                    },
                )
                .await,
                Err(ActionError::Denied)
            );
            assert!(
                personal_tasks(&app_bob, PersonalTaskQuery::default())
                    .await
                    .is_ok()
            );
        }
        sqlx::query("UPDATE role_grant SET scope = 'all' WHERE role_id = $1 AND capability = $2")
            .bind(role_id)
            .bind(capability)
            .execute(&pool)
            .await
            .unwrap();
    }

    // Adding a role_deny on either capability between pages denies page 3.
    for capability in ["my_work.view", "projects.view"] {
        sqlx::query(
            "INSERT INTO role_deny (id, created_by, role_id, capability, source)
             VALUES (gen_random_uuid(), $1, $2, $3, 'owner_switch')",
        )
        .bind(ALICE)
        .bind(role_id)
        .bind(capability)
        .execute(&pool)
        .await
        .unwrap();
        assert_eq!(
            reconciliation_tasks(
                &app_bob,
                ReconciliationQuery {
                    after: Some(cursor2),
                    limit: Some(1),
                },
            )
            .await,
            Err(ActionError::Denied)
        );
        sqlx::query("DELETE FROM role_deny WHERE role_id = $1 AND capability = $2")
            .bind(role_id)
            .bind(capability)
            .execute(&pool)
            .await
            .unwrap();
    }

    // Revoking either my_work.view or projects.view between pages denies page 3, then restoring both succeeds.
    for capability in ["my_work.view", "projects.view"] {
        sqlx::query("DELETE FROM role_grant WHERE role_id = $1 AND capability = $2")
            .bind(role_id)
            .bind(capability)
            .execute(&pool)
            .await
            .unwrap();
        assert_eq!(
            reconciliation_tasks(
                &app_bob,
                ReconciliationQuery {
                    after: Some(cursor2),
                    limit: Some(1),
                },
            )
            .await,
            Err(ActionError::Denied)
        );
        sqlx::query(
            "INSERT INTO role_grant (id, created_by, role_id, capability, scope)
             VALUES (gen_random_uuid(), $1, $2, $3, 'all')",
        )
        .bind(ALICE)
        .bind(role_id)
        .bind(capability)
        .execute(&pool)
        .await
        .unwrap();
    }

    let page3 = reconciliation_tasks(
        &app_bob,
        ReconciliationQuery {
            after: Some(cursor2),
            limit: Some(1),
        },
    )
    .await
    .unwrap();
    assert_eq!(page3.items.len(), 1);
    assert_eq!(page3.next_after, None);

    // Disabling either plugin refuses with PluginDisabled.
    for plugin in ["my_work", "projects"] {
        sqlx::query("UPDATE plugin_state SET enabled = false WHERE plugin = $1")
            .bind(plugin)
            .execute(&pool)
            .await
            .unwrap();
        assert_eq!(
            reconciliation_tasks(&app_bob, ReconciliationQuery::default()).await,
            Err(ActionError::PluginDisabled)
        );
        sqlx::query("UPDATE plugin_state SET enabled = true WHERE plugin = $1")
            .bind(plugin)
            .execute(&pool)
            .await
            .unwrap();
    }

    // Ungranted caller, unknown session, inactive caller, and erased caller are denied.
    assert_eq!(
        reconciliation_tasks(&app_outsider, ReconciliationQuery::default()).await,
        Err(ActionError::Denied)
    );
    let unknown_hash = [0x99; 32];
    assert_eq!(
        reconciliation_tasks(&ctx(&app, &unknown_hash), ReconciliationQuery::default()).await,
        Err(ActionError::Denied)
    );
    grant(&pool, OUTSIDER, "my_work.view", "all").await;
    grant(&pool, OUTSIDER, "projects.view", "all").await;
    sqlx::query("UPDATE person SET status = 'inactive' WHERE id = $1")
        .bind(OUTSIDER)
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(
        reconciliation_tasks(&app_outsider, ReconciliationQuery::default()).await,
        Err(ActionError::Denied)
    );
    sqlx::query("UPDATE person SET anonymized_at = now() WHERE id = $1")
        .bind(OUTSIDER)
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(
        reconciliation_tasks(&app_outsider, ReconciliationQuery::default()).await,
        Err(ActionError::Denied)
    );
}

#[sqlx::test(migrations = false)]
async fn reconcile_page_applies_multiple_pages_completed_tasks_company_isolation_and_audits_under_app_grants(
    pool: PgPool,
) {
    use backbone_core::actions::{EventPayload, TaskEventPayload, TaskReferenceV1};
    use backbone_plugin_my_work::actions::reconcile::ReconcileOutcome;
    use sqlx::{Row, types::Json};

    fixture(&pool).await;
    grant(&pool, ALICE, "my_work.view", "all").await;
    grant(&pool, ALICE, "projects.view", "all").await;

    sqlx::raw_sql(
        r#"
        DROP INDEX company_single_install;
        INSERT INTO company (id, created_by, name, timezone, currency, week_start, country)
        VALUES ('00000000-0000-0000-0000-0000000000a2', '00000000-0000-0000-0000-000000000011', 'Two', 'UTC', 'GBP', 1, 'GB');
        INSERT INTO person (id, company_id, created_by, name, email, status)
        VALUES ('00000000-0000-0000-0000-000000000021', '00000000-0000-0000-0000-0000000000a2', '00000000-0000-0000-0000-000000000011', 'Foreign', 'foreign@example.invalid', 'active');
        INSERT INTO session (id, created_by, person_id, token_hash, expires_at)
        VALUES (gen_random_uuid(), '00000000-0000-0000-0000-000000000021', '00000000-0000-0000-0000-000000000021', decode(repeat('21', 32), 'hex'), now() + interval '1 hour');
        "#,
    )
    .execute(&pool)
    .await
    .unwrap();
    grant(&pool, FOREIGN, "my_work.view", "all").await;
    grant(&pool, FOREIGN, "projects.view", "all").await;

    let app = as_app(&pool).await;
    let app_alice = ctx(&app, &ALICE_HASH);
    let app_foreign = ctx(&app, &FOREIGN_HASH);

    // Invalid pagination bounds are refused without writes.
    assert_eq!(
        reconcile_page(
            &app_alice,
            ReconciliationQuery {
                after: None,
                limit: Some(0),
            },
        )
        .await,
        Err(ActionError::Invalid)
    );
    assert_eq!(
        reconcile_page(
            &app_alice,
            ReconciliationQuery {
                after: None,
                limit: Some(MAX_RECONCILIATION_LIMIT + 1),
            },
        )
        .await,
        Err(ActionError::Invalid)
    );

    // Empty company returns empty applied/conflicts and no cursor, with zero writes.
    let empty = reconcile_page(&app_alice, ReconciliationQuery::default())
        .await
        .unwrap();
    assert_eq!(
        empty,
        ReconcilePage {
            applied: vec![],
            conflicts: vec![],
            next_after: None,
        }
    );
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT count(*) FROM audit_entry")
            .fetch_one(&pool)
            .await
            .unwrap(),
        0
    );

    let project_a1 = project_uuid(61);
    let project_a2 = project_uuid(62);
    let project_b = project_uuid(63);
    create_project(
        &pool,
        project_a1,
        COMPANY_A,
        ALICE,
        "Secret Alpha",
        &[ALICE, BOB],
    )
    .await;
    create_project(
        &pool,
        project_a2,
        COMPANY_A,
        OUTSIDER,
        "Secret Beta",
        &[OUTSIDER],
    )
    .await;
    create_project(
        &pool,
        project_b,
        COMPANY_B,
        FOREIGN,
        "Secret Gamma",
        &[FOREIGN],
    )
    .await;

    let t1 = task_uuid(601);
    let t2 = task_uuid(602);
    let t3 = task_uuid(603);
    let t4 = task_uuid(604);
    let t5 = task_uuid(605);
    let t_b1 = task_uuid(651);

    // Mark Outsider inactive: completed tasks for inactive same-company staff still reconcile as removals.
    sqlx::query("UPDATE person SET status = 'inactive' WHERE id = $1")
        .bind(OUTSIDER)
        .execute(&pool)
        .await
        .unwrap();

    for (id, project_id, assignee, due, status, rev) in [
        (t1, project_a1, ALICE, "2027-09-01", "todo", 1),
        (t2, project_a1, BOB, "2027-09-02", "doing", 2),
        (t3, project_a1, ALICE, "2027-09-03", "done", 3),
        (t4, project_a2, OUTSIDER, "2027-09-04", "done", 4),
        (t5, project_a1, BOB, "2027-09-05", "todo", 1),
    ] {
        insert_live_task(
            &pool,
            LiveTask {
                id,
                project_id,
                created_by: ALICE,
                assignee_id: assignee,
                title: "Secret Task",
                due_on: due,
                status,
                revision: rev,
            },
        )
        .await;
    }
    insert_live_task(
        &pool,
        LiveTask {
            id: t_b1,
            project_id: project_b,
            created_by: FOREIGN,
            assignee_id: FOREIGN,
            title: "Secret Foreign Task",
            due_on: "2027-09-01",
            status: "todo",
            revision: 7,
        },
    )
    .await;

    // Pre-seed t3 as previously active at rev 1 so reconciliation transitions it to removed at rev 3.
    insert_projection_active(&pool, COMPANY_A, t3, 1, ALICE, Some("2027-09-03")).await;

    let page1 = reconcile_page(
        &app_alice,
        ReconciliationQuery {
            after: None,
            limit: Some(2),
        },
    )
    .await
    .unwrap();
    assert_eq!(
        page1.applied,
        vec![
            ReconcileOutcome::Upserted {
                task_id: t1,
                revision: 1,
            },
            ReconcileOutcome::Upserted {
                task_id: t2,
                revision: 2,
            },
        ]
    );
    assert!(page1.conflicts.is_empty());
    let cursor1 = page1.next_after.expect("page 1 cursor");
    assert!(!format!("{cursor1:?}").contains(&t2.to_string()));

    // Cross-company cursor is refused without writes.
    assert_eq!(
        reconcile_page(
            &app_foreign,
            ReconciliationQuery {
                after: Some(cursor1),
                limit: Some(2),
            },
        )
        .await,
        Err(ActionError::NotFound)
    );

    let page2 = reconcile_page(
        &app_alice,
        ReconciliationQuery {
            after: Some(cursor1),
            limit: Some(2),
        },
    )
    .await
    .unwrap();
    assert_eq!(
        page2.applied,
        vec![
            ReconcileOutcome::Removed {
                task_id: t3,
                revision: 3,
            },
            ReconcileOutcome::Removed {
                task_id: t4,
                revision: 4,
            },
        ]
    );
    assert!(page2.conflicts.is_empty());
    let cursor2 = page2.next_after.expect("page 2 cursor");

    let page3 = reconcile_page(
        &app_alice,
        ReconciliationQuery {
            after: Some(cursor2),
            limit: Some(2),
        },
    )
    .await
    .unwrap();
    assert_eq!(
        page3.applied,
        vec![ReconcileOutcome::Upserted {
            task_id: t5,
            revision: 1,
        }]
    );
    assert!(page3.conflicts.is_empty());
    assert_eq!(page3.next_after, None);

    // Company B projection remains untouched until Company B reconciles its own page.
    let company_b_rows: i64 =
        sqlx::query_scalar("SELECT count(*) FROM my_work_task_projection WHERE company_id = $1")
            .bind(COMPANY_B)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(company_b_rows, 0);

    let foreign_page = reconcile_page(&app_foreign, ReconciliationQuery::default())
        .await
        .unwrap();
    assert_eq!(
        foreign_page,
        ReconcilePage {
            applied: vec![ReconcileOutcome::Upserted {
                task_id: t_b1,
                revision: 7,
            }],
            conflicts: vec![],
            next_after: None,
        }
    );

    // Verify projected rows: open tasks active, completed tasks removed with cleared assignee and due_on.
    let rows = sqlx::query(
        "SELECT company_id, task_id, revision, assignee_id, due_on::text AS due_on, removed_at IS NOT NULL AS is_removed
         FROM my_work_task_projection
         ORDER BY task_id ASC",
    )
    .fetch_all(&pool)
    .await
    .unwrap();
    assert_eq!(rows.len(), 6);
    type ProjectedRow = (Uuid, Uuid, i64, Option<Uuid>, Option<String>, bool);
    let projected: Vec<ProjectedRow> = rows
        .into_iter()
        .map(|r| {
            (
                r.get("company_id"),
                r.get("task_id"),
                r.get("revision"),
                r.get("assignee_id"),
                r.get("due_on"),
                r.get("is_removed"),
            )
        })
        .collect();
    assert_eq!(
        projected,
        vec![
            (
                COMPANY_A,
                t1,
                1,
                Some(ALICE),
                Some("2027-09-01".into()),
                false
            ),
            (
                COMPANY_A,
                t2,
                2,
                Some(BOB),
                Some("2027-09-02".into()),
                false
            ),
            (COMPANY_A, t3, 3, None, None, true),
            (COMPANY_A, t4, 4, None, None, true),
            (
                COMPANY_A,
                t5,
                1,
                Some(BOB),
                Some("2027-09-05".into()),
                false
            ),
            (
                COMPANY_B,
                t_b1,
                7,
                Some(FOREIGN),
                Some("2027-09-01".into()),
                false
            ),
        ]
    );

    // Personal and team My Work views reflect the reconciled projection under live visibility checks.
    grant(&pool, ALICE, "my_work.team", "team").await;
    let personal = personal_tasks(&app_alice, PersonalTaskQuery::default())
        .await
        .unwrap();
    assert_eq!(
        personal.items.iter().map(|t| t.id).collect::<Vec<_>>(),
        vec![t1]
    );
    let team = team_tasks(&app_alice, TeamTaskQuery::default())
        .await
        .unwrap();
    assert_eq!(
        team.items.iter().map(|t| t.id).collect::<Vec<_>>(),
        vec![t2, t5]
    );

    // Exactly one reference-only audit and one v1 task.reconciled event per applied revision.
    type AuditRow = (Option<Uuid>, String, Uuid, Option<String>, Option<String>);
    let audits: Vec<AuditRow> = sqlx::query_as(
        "SELECT actor, action, subject, before::text, after::text FROM audit_entry ORDER BY id ASC",
    )
    .fetch_all(&pool)
    .await
    .unwrap();
    assert_eq!(
        audits,
        vec![
            (Some(ALICE), "my_work.task_reconcile".into(), t1, None, None),
            (Some(ALICE), "my_work.task_reconcile".into(), t2, None, None),
            (Some(ALICE), "my_work.task_reconcile".into(), t3, None, None),
            (Some(ALICE), "my_work.task_reconcile".into(), t4, None, None),
            (Some(ALICE), "my_work.task_reconcile".into(), t5, None, None),
            (
                Some(FOREIGN),
                "my_work.task_reconcile".into(),
                t_b1,
                None,
                None
            ),
        ]
    );

    let events: Vec<(Uuid, String, Uuid, Json<EventPayload>)> =
        sqlx::query_as("SELECT company_id, kind, subject, payload FROM event ORDER BY id ASC")
            .fetch_all(&pool)
            .await
            .unwrap();
    assert_eq!(
        events,
        vec![
            (
                COMPANY_A,
                "task.reconciled".into(),
                t1,
                Json(EventPayload::Task(TaskEventPayload::V1(
                    TaskReferenceV1::new(COMPANY_A, 1).unwrap()
                ))),
            ),
            (
                COMPANY_A,
                "task.reconciled".into(),
                t2,
                Json(EventPayload::Task(TaskEventPayload::V1(
                    TaskReferenceV1::new(COMPANY_A, 2).unwrap()
                ))),
            ),
            (
                COMPANY_A,
                "task.reconciled".into(),
                t3,
                Json(EventPayload::Task(TaskEventPayload::V1(
                    TaskReferenceV1::new(COMPANY_A, 3).unwrap()
                ))),
            ),
            (
                COMPANY_A,
                "task.reconciled".into(),
                t4,
                Json(EventPayload::Task(TaskEventPayload::V1(
                    TaskReferenceV1::new(COMPANY_A, 4).unwrap()
                ))),
            ),
            (
                COMPANY_A,
                "task.reconciled".into(),
                t5,
                Json(EventPayload::Task(TaskEventPayload::V1(
                    TaskReferenceV1::new(COMPANY_A, 1).unwrap()
                ))),
            ),
            (
                COMPANY_B,
                "task.reconciled".into(),
                t_b1,
                Json(EventPayload::Task(TaskEventPayload::V1(
                    TaskReferenceV1::new(COMPANY_B, 7).unwrap()
                ))),
            ),
        ]
    );

    // Output never leaks task titles or names, and my_work listeners stay unactivated.
    let rendered = format!("{page1:?} {page2:?} {page3:?} {foreign_page:?}");
    for forbidden in [
        "Secret", "Alpha", "Beta", "Gamma", "Alice", "Bob", "Foreign",
    ] {
        assert!(!rendered.contains(forbidden), "leaked {forbidden}");
    }
    assert_eq!(
        backbone_core::plugin::registry().unwrap()["my_work"]
            .events
            .listens,
        ["task.created", "task.updated", "task.moved"]
    );
}

#[sqlx::test(migrations = false)]
async fn reconcile_page_stops_at_failed_row_and_replays_without_duplicate_effects_or_masking_conflicts(
    pool: PgPool,
) {
    use backbone_plugin_my_work::actions::reconcile::ReconcileOutcome;

    fixture(&pool).await;
    grant(&pool, ALICE, "my_work.view", "all").await;
    grant(&pool, ALICE, "projects.view", "all").await;

    let project_a = project_uuid(64);
    create_project(&pool, project_a, COMPANY_A, ALICE, "Replay", &[ALICE, BOB]).await;

    let t1 = task_uuid(611);
    let t2 = task_uuid(612);
    let t3 = task_uuid(613);
    let t4 = task_uuid(614);

    for (id, assignee, due) in [
        (t1, ALICE, "2027-10-01"),
        (t2, BOB, "2027-10-02"),
        (t3, ALICE, "2027-10-03"),
        (t4, ALICE, "2027-10-04"),
    ] {
        insert_live_task(
            &pool,
            LiveTask {
                id,
                project_id: project_a,
                created_by: ALICE,
                assignee_id: assignee,
                title: "Replay Task",
                due_on: due,
                status: "todo",
                revision: 1,
            },
        )
        .await;
    }

    let app = as_app(&pool).await;
    let app_alice = ctx(&app, &ALICE_HASH);

    // Fail t2 mid-page (open task assigned to inactive Bob); t1 commits, t3 must not be attempted.
    sqlx::query("UPDATE person SET status = 'inactive' WHERE id = $1")
        .bind(BOB)
        .execute(&pool)
        .await
        .unwrap();

    assert_eq!(
        reconcile_page(
            &app_alice,
            ReconciliationQuery {
                after: None,
                limit: Some(3),
            },
        )
        .await,
        Err(ActionError::NotFound)
    );

    let projected_after_fail: Vec<(Uuid, i64)> = sqlx::query_as(
        "SELECT task_id, revision FROM my_work_task_projection ORDER BY task_id ASC",
    )
    .fetch_all(&pool)
    .await
    .unwrap();
    assert_eq!(projected_after_fail, vec![(t1, 1)]);
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT count(*) FROM audit_entry")
            .fetch_one(&pool)
            .await
            .unwrap(),
        1
    );
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT count(*) FROM event")
            .fetch_one(&pool)
            .await
            .unwrap(),
        1
    );

    // Reactivate Bob and replay the exact same page: t1 reports a duplicate conflict with zero new effects;
    // t2 and t3 apply once and advance the cursor to page 2.
    sqlx::query("UPDATE person SET status = 'active' WHERE id = $1")
        .bind(BOB)
        .execute(&pool)
        .await
        .unwrap();

    let replayed = reconcile_page(
        &app_alice,
        ReconciliationQuery {
            after: None,
            limit: Some(3),
        },
    )
    .await
    .unwrap();
    assert_eq!(
        replayed.applied,
        vec![
            ReconcileOutcome::Upserted {
                task_id: t2,
                revision: 1,
            },
            ReconcileOutcome::Upserted {
                task_id: t3,
                revision: 1,
            },
        ]
    );
    assert_eq!(
        replayed.conflicts,
        vec![ReconcileConflict {
            task_id: t1,
            revision: 1,
        }]
    );
    let cursor1 = replayed.next_after.expect("page 1 cursor after replay");

    // Advance t1 to revision 2 and replay page 1 again: t1 applies rev 2 once, t2 and t3 report conflicts.
    sqlx::query("UPDATE projects_task SET revision = 2 WHERE id = $1")
        .bind(t1)
        .execute(&pool)
        .await
        .unwrap();
    let advanced = reconcile_page(
        &app_alice,
        ReconciliationQuery {
            after: None,
            limit: Some(3),
        },
    )
    .await
    .unwrap();
    assert_eq!(
        advanced.applied,
        vec![ReconcileOutcome::Upserted {
            task_id: t1,
            revision: 2,
        }]
    );
    assert_eq!(
        advanced.conflicts,
        vec![
            ReconcileConflict {
                task_id: t2,
                revision: 1,
            },
            ReconcileConflict {
                task_id: t3,
                revision: 1,
            },
        ]
    );

    // Full duplicate replay produces zero writes, audits, or events.
    let duplicate = reconcile_page(
        &app_alice,
        ReconciliationQuery {
            after: None,
            limit: Some(3),
        },
    )
    .await
    .unwrap();
    assert!(duplicate.applied.is_empty());
    assert_eq!(
        duplicate.conflicts,
        vec![
            ReconcileConflict {
                task_id: t1,
                revision: 2,
            },
            ReconcileConflict {
                task_id: t2,
                revision: 1,
            },
            ReconcileConflict {
                task_id: t3,
                revision: 1,
            },
        ]
    );
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT count(*) FROM audit_entry WHERE subject = $1")
            .bind(t1)
            .fetch_one(&pool)
            .await
            .unwrap(),
        2
    );
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT count(*) FROM audit_entry")
            .fetch_one(&pool)
            .await
            .unwrap(),
        4
    );
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT count(*) FROM event")
            .fetch_one(&pool)
            .await
            .unwrap(),
        4
    );

    // Stale snapshot (projection at rev 5 while projects_task is at rev 2) reports conflict without downgrading
    // projection or masking a later row failure on the same page.
    sqlx::query(
        "UPDATE my_work_task_projection SET revision = 5 WHERE company_id = $1 AND task_id = $2",
    )
    .bind(COMPANY_A)
    .bind(t1)
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query("UPDATE person SET status = 'inactive' WHERE id = $1")
        .bind(BOB)
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(
        reconcile_page(
            &app_alice,
            ReconciliationQuery {
                after: None,
                limit: Some(3),
            },
        )
        .await,
        Err(ActionError::NotFound)
    );
    sqlx::query("UPDATE person SET status = 'active' WHERE id = $1")
        .bind(BOB)
        .execute(&pool)
        .await
        .unwrap();

    let stale_page = reconcile_page(
        &app_alice,
        ReconciliationQuery {
            after: None,
            limit: Some(3),
        },
    )
    .await
    .unwrap();
    assert!(stale_page.applied.is_empty());
    assert_eq!(
        stale_page.conflicts,
        vec![
            ReconcileConflict {
                task_id: t1,
                revision: 2,
            },
            ReconcileConflict {
                task_id: t2,
                revision: 1,
            },
            ReconcileConflict {
                task_id: t3,
                revision: 1,
            },
        ]
    );
    let rev_t1: i64 = sqlx::query_scalar(
        "SELECT revision FROM my_work_task_projection WHERE company_id = $1 AND task_id = $2",
    )
    .bind(COMPANY_A)
    .bind(t1)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(rev_t1, 5);

    // Page 2 completes cleanly from cursor1.
    let page2 = reconcile_page(
        &app_alice,
        ReconciliationQuery {
            after: Some(cursor1),
            limit: Some(3),
        },
    )
    .await
    .unwrap();
    assert_eq!(
        page2,
        ReconcilePage {
            applied: vec![ReconcileOutcome::Upserted {
                task_id: t4,
                revision: 1,
            }],
            conflicts: vec![],
            next_after: None,
        }
    );
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT count(*) FROM audit_entry")
            .fetch_one(&pool)
            .await
            .unwrap(),
        5
    );
}

#[sqlx::test(migrations = false)]
async fn reconcile_page_enforces_all_grants_and_revocation_mid_page_and_between_pages_without_masking(
    pool: PgPool,
) {
    use backbone_plugin_my_work::actions::reconcile::ReconcileOutcome;

    fixture(&pool).await;

    let project_a = project_uuid(65);
    create_project(
        &pool,
        project_a,
        COMPANY_A,
        ALICE,
        "Role Reconcile",
        &[ALICE, BOB],
    )
    .await;
    let t1 = task_uuid(621);
    let t2 = task_uuid(622);
    let t3 = task_uuid(623);
    let t4 = task_uuid(624);
    for (id, due) in [
        (t1, "2027-11-01"),
        (t2, "2027-11-02"),
        (t3, "2027-11-03"),
        (t4, "2027-11-04"),
    ] {
        insert_live_task(
            &pool,
            LiveTask {
                id,
                project_id: project_a,
                created_by: ALICE,
                assignee_id: ALICE,
                title: "Secret Role Reconcile",
                due_on: due,
                status: "todo",
                revision: 1,
            },
        )
        .await;
    }

    let role_id = Uuid::now_v7();
    sqlx::query("INSERT INTO role (id, created_by, name) VALUES ($1, $2, 'Reconciler')")
        .bind(role_id)
        .bind(ALICE)
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query(
        "INSERT INTO role_grant (id, created_by, role_id, capability, scope) VALUES
         (gen_random_uuid(), $1, $2, 'my_work.view', 'all'),
         (gen_random_uuid(), $1, $2, 'projects.view', 'all')",
    )
    .bind(ALICE)
    .bind(role_id)
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO person_role (id, created_by, person_id, role_id)
         VALUES (gen_random_uuid(), $1, $2, $3)",
    )
    .bind(ALICE)
    .bind(BOB)
    .bind(role_id)
    .execute(&pool)
    .await
    .unwrap();

    let app = as_app(&pool).await;
    let app_bob = ctx(&app, &BOB_HASH);
    let app_outsider = ctx(&app, &OUTSIDER_HASH);

    // Mid-page role revocation: t1 applies, trigger revokes Bob's role, t2 is Denied, t3 is untouched.
    sqlx::raw_sql(
        r#"
        CREATE OR REPLACE FUNCTION test_revoke_bob_role_once() RETURNS TRIGGER AS $$
        BEGIN
            IF NEW.actor = '00000000-0000-0000-0000-000000000012'::uuid
               AND NEW.action = 'my_work.task_reconcile' THEN
                DELETE FROM person_role
                WHERE person_id = '00000000-0000-0000-0000-000000000012'::uuid;
            END IF;
            RETURN NEW;
        END;
        $$ LANGUAGE plpgsql SECURITY DEFINER;
        CREATE TRIGGER trg_test_revoke_bob_role_once
        AFTER INSERT ON audit_entry
        FOR EACH ROW EXECUTE FUNCTION test_revoke_bob_role_once();
        "#,
    )
    .execute(&pool)
    .await
    .unwrap();

    assert_eq!(
        reconcile_page(
            &app_bob,
            ReconciliationQuery {
                after: None,
                limit: Some(3),
            },
        )
        .await,
        Err(ActionError::Denied)
    );
    let projected_mid: Vec<Uuid> =
        sqlx::query_scalar("SELECT task_id FROM my_work_task_projection ORDER BY task_id ASC")
            .fetch_all(&pool)
            .await
            .unwrap();
    assert_eq!(projected_mid, vec![t1]);

    // Restore Bob's role while keeping the trigger: on replay, t1 hits Conflict (does NOT trigger audit insert),
    // t2 applies and triggers revocation, and t3 is Denied — t1's Conflict never masks t3's Denied!
    sqlx::query(
        "INSERT INTO person_role (id, created_by, person_id, role_id)
         VALUES (gen_random_uuid(), $1, $2, $3)",
    )
    .bind(ALICE)
    .bind(BOB)
    .bind(role_id)
    .execute(&pool)
    .await
    .unwrap();
    assert_eq!(
        reconcile_page(
            &app_bob,
            ReconciliationQuery {
                after: None,
                limit: Some(3),
            },
        )
        .await,
        Err(ActionError::Denied)
    );
    let projected_mid_2: Vec<Uuid> =
        sqlx::query_scalar("SELECT task_id FROM my_work_task_projection ORDER BY task_id ASC")
            .fetch_all(&pool)
            .await
            .unwrap();
    assert_eq!(projected_mid_2, vec![t1, t2]);

    sqlx::raw_sql(
        "DROP TRIGGER trg_test_revoke_bob_role_once ON audit_entry;
         DROP FUNCTION test_revoke_bob_role_once();",
    )
    .execute(&pool)
    .await
    .unwrap();

    // Restore Bob's role and complete page 1; t1 and t2 are conflicts, t3 applies once.
    sqlx::query(
        "INSERT INTO person_role (id, created_by, person_id, role_id)
         VALUES (gen_random_uuid(), $1, $2, $3)",
    )
    .bind(ALICE)
    .bind(BOB)
    .bind(role_id)
    .execute(&pool)
    .await
    .unwrap();
    let page1 = reconcile_page(
        &app_bob,
        ReconciliationQuery {
            after: None,
            limit: Some(3),
        },
    )
    .await
    .unwrap();
    assert_eq!(
        page1.applied,
        vec![ReconcileOutcome::Upserted {
            task_id: t3,
            revision: 1,
        }]
    );
    assert_eq!(
        page1.conflicts,
        vec![
            ReconcileConflict {
                task_id: t1,
                revision: 1,
            },
            ReconcileConflict {
                task_id: t2,
                revision: 1,
            },
        ]
    );
    let cursor1 = page1.next_after.expect("cursor to page 2");

    let audits_before_refusals: i64 = sqlx::query_scalar("SELECT count(*) FROM audit_entry")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(audits_before_refusals, 3);

    // Downgrading either capability to own or team, adding role_deny, revoking a grant, or disabling a plugin
    // refuses page 2 (and refuses replaying page 1 even though page 1 has only conflicts) with zero writes.
    for capability in ["my_work.view", "projects.view"] {
        for scope in ["own", "team"] {
            sqlx::query("UPDATE role_grant SET scope = $1 WHERE role_id = $2 AND capability = $3")
                .bind(scope)
                .bind(role_id)
                .bind(capability)
                .execute(&pool)
                .await
                .unwrap();
            assert_eq!(
                reconcile_page(
                    &app_bob,
                    ReconciliationQuery {
                        after: Some(cursor1),
                        limit: Some(3),
                    },
                )
                .await,
                Err(ActionError::Denied)
            );
            assert_eq!(
                reconcile_page(
                    &app_bob,
                    ReconciliationQuery {
                        after: None,
                        limit: Some(3),
                    },
                )
                .await,
                Err(ActionError::Denied)
            );
        }
        sqlx::query("UPDATE role_grant SET scope = 'all' WHERE role_id = $1 AND capability = $2")
            .bind(role_id)
            .bind(capability)
            .execute(&pool)
            .await
            .unwrap();

        sqlx::query(
            "INSERT INTO role_deny (id, created_by, role_id, capability, source)
             VALUES (gen_random_uuid(), $1, $2, $3, 'owner_switch')",
        )
        .bind(ALICE)
        .bind(role_id)
        .bind(capability)
        .execute(&pool)
        .await
        .unwrap();
        assert_eq!(
            reconcile_page(
                &app_bob,
                ReconciliationQuery {
                    after: Some(cursor1),
                    limit: Some(3),
                },
            )
            .await,
            Err(ActionError::Denied)
        );
        sqlx::query("DELETE FROM role_deny WHERE role_id = $1 AND capability = $2")
            .bind(role_id)
            .bind(capability)
            .execute(&pool)
            .await
            .unwrap();
    }

    for plugin in ["my_work", "projects"] {
        sqlx::query("UPDATE plugin_state SET enabled = false WHERE plugin = $1")
            .bind(plugin)
            .execute(&pool)
            .await
            .unwrap();
        assert_eq!(
            reconcile_page(
                &app_bob,
                ReconciliationQuery {
                    after: Some(cursor1),
                    limit: Some(3),
                },
            )
            .await,
            Err(ActionError::PluginDisabled)
        );
        sqlx::query("UPDATE plugin_state SET enabled = true WHERE plugin = $1")
            .bind(plugin)
            .execute(&pool)
            .await
            .unwrap();
    }

    // Ungranted caller, unknown session, inactive caller, and erased caller are denied.
    assert_eq!(
        reconcile_page(&app_outsider, ReconciliationQuery::default()).await,
        Err(ActionError::Denied)
    );
    let unknown_hash = [0x99; 32];
    assert_eq!(
        reconcile_page(&ctx(&app, &unknown_hash), ReconciliationQuery::default()).await,
        Err(ActionError::Denied)
    );
    grant(&pool, OUTSIDER, "my_work.view", "all").await;
    grant(&pool, OUTSIDER, "projects.view", "all").await;
    sqlx::query("UPDATE person SET status = 'inactive' WHERE id = $1")
        .bind(OUTSIDER)
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(
        reconcile_page(&app_outsider, ReconciliationQuery::default()).await,
        Err(ActionError::Denied)
    );
    sqlx::query("UPDATE person SET anonymized_at = now() WHERE id = $1")
        .bind(OUTSIDER)
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(
        reconcile_page(&app_outsider, ReconciliationQuery::default()).await,
        Err(ActionError::Denied)
    );

    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT count(*) FROM audit_entry")
            .fetch_one(&pool)
            .await
            .unwrap(),
        audits_before_refusals
    );

    // Restored grants complete page 2 cleanly.
    let page2 = reconcile_page(
        &app_bob,
        ReconciliationQuery {
            after: Some(cursor1),
            limit: Some(3),
        },
    )
    .await
    .unwrap();
    assert_eq!(
        page2,
        ReconcilePage {
            applied: vec![ReconcileOutcome::Upserted {
                task_id: t4,
                revision: 1,
            }],
            conflicts: vec![],
            next_after: None,
        }
    );
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT count(*) FROM audit_entry")
            .fetch_one(&pool)
            .await
            .unwrap(),
        4
    );
}

#[test]
fn group_visible_personal_tasks_handles_exact_calendar_week_month_and_leap_boundaries() {
    fn reference(id: u128, due_on: &str, status: Column) -> TaskReference {
        TaskReference {
            id: task_uuid(id),
            company_id: COMPANY_A,
            revision: 1,
            assignee: ALICE,
            due_on: due_on.into(),
            status,
        }
    }

    // Monday start (1) on 2026-12-21:
    // week = 2026-12-21..=2026-12-27, remaining month = 2026-12-28..=2026-12-31.
    let mon_windows = DateWindows::parse("2026-12-21", 1).unwrap();
    let older_overdue = reference(701, "2026-12-15", Column::Todo);
    let yesterday_low = reference(702, "2026-12-20", Column::Doing);
    let yesterday_high = reference(703, "2026-12-20", Column::Todo);
    let today_low = reference(704, "2026-12-21", Column::Todo);
    let today_high = reference(705, "2026-12-21", Column::Doing);
    let week_mid = reference(706, "2026-12-22", Column::Todo);
    let week_end = reference(707, "2026-12-27", Column::Todo);
    let month_first = reference(708, "2026-12-28", Column::Todo);
    let month_last = reference(709, "2026-12-31", Column::Todo);
    let later = reference(710, "2027-01-01", Column::Todo);
    let done = reference(711, "2026-12-21", Column::Done);

    let grouped = group_visible_personal_tasks(
        mon_windows,
        vec![
            done.clone(),
            later.clone(),
            month_last.clone(),
            month_first.clone(),
            week_end.clone(),
            week_mid.clone(),
            today_high.clone(),
            today_low.clone(),
            yesterday_high.clone(),
            yesterday_low.clone(),
            older_overdue.clone(),
        ],
    )
    .unwrap();
    assert_eq!(
        grouped,
        PersonalTaskGroups {
            overdue: vec![older_overdue, yesterday_low, yesterday_high],
            today: vec![today_low, today_high],
            this_week: vec![week_mid, week_end],
            this_month: vec![month_first, month_last],
        }
    );

    // Sunday start (7) on 2026-12-21: week = 2026-12-20..=2026-12-26.
    // 2026-12-20 is before today -> overdue; 2026-12-26 -> this_week; 2026-12-27 -> this_month.
    let sun_windows = DateWindows::parse("2026-12-21", 7).unwrap();
    let sun_yesterday = reference(720, "2026-12-20", Column::Todo);
    let sun_week_end = reference(721, "2026-12-26", Column::Todo);
    let sun_after_week = reference(722, "2026-12-27", Column::Todo);
    assert_eq!(
        group_visible_personal_tasks(
            sun_windows,
            vec![
                sun_after_week.clone(),
                sun_week_end.clone(),
                sun_yesterday.clone(),
            ],
        )
        .unwrap(),
        PersonalTaskGroups {
            overdue: vec![sun_yesterday],
            today: Vec::new(),
            this_week: vec![sun_week_end],
            this_month: vec![sun_after_week],
        }
    );

    // Year-end crossing: on 2026-12-30 (Wed, week_start = 1), week extends to 2027-01-03.
    let year_end_windows = DateWindows::parse("2026-12-30", 1).unwrap();
    let jan3 = reference(730, "2027-01-03", Column::Todo);
    let jan4 = reference(731, "2027-01-04", Column::Todo);
    assert_eq!(
        group_visible_personal_tasks(year_end_windows, vec![jan4, jan3.clone()]).unwrap(),
        PersonalTaskGroups {
            overdue: Vec::new(),
            today: Vec::new(),
            this_week: vec![jan3],
            this_month: Vec::new(),
        }
    );

    // Leap-day boundaries: 2024-02-29 is this_month from 2024-02-01, today on 2024-02-29,
    // and overdue on 2024-03-01.
    let leap_day = reference(740, "2024-02-29", Column::Todo);
    assert_eq!(
        group_visible_personal_tasks(
            DateWindows::parse("2024-02-01", 1).unwrap(),
            vec![leap_day.clone()],
        )
        .unwrap()
        .this_month,
        vec![leap_day.clone()]
    );
    assert_eq!(
        group_visible_personal_tasks(
            DateWindows::parse("2024-02-29", 1).unwrap(),
            vec![leap_day.clone()],
        )
        .unwrap()
        .today,
        vec![leap_day.clone()]
    );
    assert_eq!(
        group_visible_personal_tasks(
            DateWindows::parse("2024-03-01", 1).unwrap(),
            vec![leap_day.clone()],
        )
        .unwrap()
        .overdue,
        vec![leap_day]
    );

    // Invalid date in a TaskReference is refused.
    assert_eq!(
        group_visible_personal_tasks(
            mon_windows,
            vec![reference(750, "2027-02-29", Column::Todo)],
        ),
        Err(ActionError::Invalid)
    );
}

async fn pg_date_offset(pool: &PgPool, base_date: &str, offset_days: i32) -> String {
    sqlx::query_scalar::<_, String>("SELECT to_char(($1::text::date + $2::int4), 'YYYY-MM-DD')")
        .bind(base_date)
        .bind(offset_days)
        .fetch_one(pool)
        .await
        .unwrap()
}

async fn pg_tz_today(pool: &PgPool, timezone: &str) -> String {
    sqlx::query_scalar::<_, String>("SELECT to_char((now() AT TIME ZONE $1)::date, 'YYYY-MM-DD')")
        .bind(timezone)
        .fetch_one(pool)
        .await
        .unwrap()
}

#[sqlx::test(migrations = false)]
async fn personal_task_groups_orders_yesterday_first_across_boundaries_and_excludes_stale_inaccessible_and_later_tasks(
    pool: PgPool,
) {
    fixture(&pool).await;
    grant(&pool, ALICE, "my_work.view", "own").await;
    grant(&pool, ALICE, "projects.view", "own").await;
    grant(&pool, ALICE, "projects.edit", "all").await;

    let today_str = pg_tz_today(&pool, "Europe/London").await;
    let today = LocalDate::parse(&today_str).unwrap();
    let start_of_today_week = today.weekday();
    sqlx::query("UPDATE company SET timezone = 'Europe/London', week_start = $1 WHERE id = $2")
        .bind(i32::from(start_of_today_week))
        .bind(COMPANY_A)
        .execute(&pool)
        .await
        .unwrap();

    let windows = DateWindows::parse(&today_str, start_of_today_week).unwrap();
    let month_end_str = windows.month_ends_on().to_string();
    let older_overdue_str = pg_date_offset(&pool, &today_str, -4).await;
    let yesterday_str = pg_date_offset(&pool, &today_str, -1).await;
    let week_mid_str = pg_date_offset(&pool, &today_str, 1).await;
    let week_end_str = windows.week_ends_on().unwrap().to_string();
    let next_month_str = pg_date_offset(&pool, &month_end_str, 1).await;

    let visible_project = project_uuid(60);
    let hidden_project = project_uuid(61);
    create_project(
        &pool,
        visible_project,
        COMPANY_A,
        ALICE,
        "Secret Visible",
        &[ALICE, BOB],
    )
    .await;
    create_project(
        &pool,
        hidden_project,
        COMPANY_A,
        OUTSIDER,
        "Secret Hidden",
        &[OUTSIDER],
    )
    .await;

    let t_older_overdue = task_uuid(601);
    let t_yesterday = task_uuid(602);
    let t_today_low = task_uuid(603);
    let t_today_high = task_uuid(604);
    let t_week_mid = task_uuid(605);
    let t_week_end = task_uuid(606);
    let t_month_after_week = task_uuid(607);
    let t_month_end = task_uuid(608);
    let t_later = task_uuid(609);
    let t_stale_rev = task_uuid(610);
    let t_ahead_rev = task_uuid(611);
    let t_inaccessible = task_uuid(612);
    let t_reassigned = task_uuid(613);
    let t_done = task_uuid(614);
    let t_tombstone = task_uuid(615);
    let t_missing_live = task_uuid(616);

    let has_post_week_month_days = windows.week_ends_on().unwrap() < windows.month_ends_on();
    let week_plus_one_str = pg_date_offset(&pool, &week_end_str, 1).await;

    let mut live_seeds = vec![
        (
            t_older_overdue,
            visible_project,
            ALICE,
            ALICE,
            "Secret Older Overdue",
            older_overdue_str.as_str(),
            "todo",
            1,
        ),
        (
            t_yesterday,
            visible_project,
            ALICE,
            ALICE,
            "Secret Yesterday",
            yesterday_str.as_str(),
            "doing",
            1,
        ),
        (
            t_today_high,
            visible_project,
            ALICE,
            ALICE,
            "Secret Today High",
            today_str.as_str(),
            "todo",
            1,
        ),
        (
            t_today_low,
            visible_project,
            ALICE,
            ALICE,
            "Secret Today Low",
            today_str.as_str(),
            "doing",
            1,
        ),
        (
            t_week_mid,
            visible_project,
            ALICE,
            ALICE,
            "Secret Week Mid",
            week_mid_str.as_str(),
            "todo",
            1,
        ),
        (
            t_week_end,
            visible_project,
            ALICE,
            ALICE,
            "Secret Week End",
            week_end_str.as_str(),
            "todo",
            1,
        ),
        (
            t_later,
            visible_project,
            ALICE,
            ALICE,
            "Secret Later",
            next_month_str.as_str(),
            "todo",
            1,
        ),
        (
            t_stale_rev,
            visible_project,
            ALICE,
            ALICE,
            "Secret Stale Rev",
            yesterday_str.as_str(),
            "todo",
            1,
        ),
        (
            t_ahead_rev,
            visible_project,
            ALICE,
            ALICE,
            "Secret Ahead Rev",
            today_str.as_str(),
            "todo",
            1,
        ),
        (
            t_inaccessible,
            hidden_project,
            OUTSIDER,
            ALICE,
            "Secret Inaccessible",
            yesterday_str.as_str(),
            "todo",
            1,
        ),
        (
            t_reassigned,
            visible_project,
            ALICE,
            ALICE,
            "Secret Reassigned",
            today_str.as_str(),
            "todo",
            1,
        ),
        (
            t_done,
            visible_project,
            ALICE,
            ALICE,
            "Secret Done",
            yesterday_str.as_str(),
            "todo",
            1,
        ),
    ];
    if has_post_week_month_days {
        live_seeds.push((
            t_month_after_week,
            visible_project,
            ALICE,
            ALICE,
            "Secret Month After Week",
            week_plus_one_str.as_str(),
            "todo",
            1,
        ));
        live_seeds.push((
            t_month_end,
            visible_project,
            ALICE,
            ALICE,
            "Secret Month End",
            month_end_str.as_str(),
            "todo",
            1,
        ));
    }

    for (id, project_id, created_by, assignee_id, title, due_on, status, revision) in live_seeds {
        insert_live_task(
            &pool,
            LiveTask {
                id,
                project_id,
                created_by,
                assignee_id,
                title,
                due_on,
                status,
                revision,
            },
        )
        .await;
    }

    for (id, rev, due) in [
        (t_older_overdue, 1, older_overdue_str.as_str()),
        (t_yesterday, 1, yesterday_str.as_str()),
        (t_today_high, 1, today_str.as_str()),
        (t_today_low, 1, today_str.as_str()),
        (t_week_mid, 1, week_mid_str.as_str()),
        (t_week_end, 1, week_end_str.as_str()),
        (t_later, 1, next_month_str.as_str()),
        (t_stale_rev, 1, yesterday_str.as_str()),
        (t_ahead_rev, 3, today_str.as_str()),
        (t_inaccessible, 1, yesterday_str.as_str()),
        (t_reassigned, 1, today_str.as_str()),
        (t_done, 1, yesterday_str.as_str()),
        (t_missing_live, 1, today_str.as_str()),
    ] {
        insert_projection_active(&pool, COMPANY_A, id, rev, ALICE, Some(due)).await;
    }
    if has_post_week_month_days {
        insert_projection_active(
            &pool,
            COMPANY_A,
            t_month_after_week,
            1,
            ALICE,
            Some(&week_plus_one_str),
        )
        .await;
        insert_projection_active(
            &pool,
            COMPANY_A,
            t_month_end,
            1,
            ALICE,
            Some(&month_end_str),
        )
        .await;
    }
    sqlx::query(
        "INSERT INTO my_work_task_projection
         (id, created_by, company_id, task_id, revision, assignee_id, due_on, removed_at)
         VALUES (gen_random_uuid(), $1, $2, $3, 4, NULL, NULL, now())",
    )
    .bind(ALICE)
    .bind(COMPANY_A)
    .bind(t_tombstone)
    .execute(&pool)
    .await
    .unwrap();

    // Mutate live Projects rows without updating projection yet.
    run::<TaskSave>(
        &ctx(&pool, &ALICE_HASH),
        TaskInput {
            id: Some(t_stale_rev),
            project: visible_project,
            title: "Secret Stale Updated".into(),
            assignee: ALICE,
            due_on: yesterday_str.clone(),
        },
    )
    .await
    .unwrap();
    run::<TaskSave>(
        &ctx(&pool, &ALICE_HASH),
        TaskInput {
            id: Some(t_reassigned),
            project: visible_project,
            title: "Secret Reassigned".into(),
            assignee: BOB,
            due_on: today_str.clone(),
        },
    )
    .await
    .unwrap();
    run::<Move>(
        &ctx(&pool, &ALICE_HASH),
        MoveInput {
            task: t_done,
            to: Column::Done,
        },
    )
    .await
    .unwrap();

    let app = as_app(&pool).await;
    let app_alice = ctx(&app, &ALICE_HASH);

    let audit_before: i64 = sqlx::query_scalar("SELECT count(*) FROM audit_entry")
        .fetch_one(&pool)
        .await
        .unwrap();
    let event_before: i64 = sqlx::query_scalar("SELECT count(*) FROM event")
        .fetch_one(&pool)
        .await
        .unwrap();
    let projection_before: i64 = sqlx::query_scalar("SELECT count(*) FROM my_work_task_projection")
        .fetch_one(&pool)
        .await
        .unwrap();

    let page = personal_task_groups(&app_alice, PersonalTaskQuery::default())
        .await
        .unwrap();
    assert_eq!(page.windows, windows);
    assert_eq!(page.next_after, None);
    assert_eq!(
        page.groups.overdue.iter().map(|t| t.id).collect::<Vec<_>>(),
        vec![t_older_overdue, t_yesterday]
    );
    assert_eq!(
        page.groups.today.iter().map(|t| t.id).collect::<Vec<_>>(),
        vec![t_today_low, t_today_high]
    );
    assert_eq!(
        page.groups
            .this_week
            .iter()
            .map(|t| t.id)
            .collect::<Vec<_>>(),
        vec![t_week_mid, t_week_end]
    );
    if has_post_week_month_days {
        assert_eq!(
            page.groups
                .this_month
                .iter()
                .map(|t| t.id)
                .collect::<Vec<_>>(),
            vec![t_month_after_week, t_month_end]
        );
    } else {
        assert!(page.groups.this_month.is_empty());
    }

    // Read-only composition never leaks titles, activates projection listeners, or writes to DB.
    assert!(!format!("{page:?}").contains("Secret"));
    assert_eq!(
        backbone_core::plugin::registry().unwrap()["my_work"]
            .events
            .listens,
        ["task.created", "task.updated", "task.moved"]
    );
    let audit_after: i64 = sqlx::query_scalar("SELECT count(*) FROM audit_entry")
        .fetch_one(&pool)
        .await
        .unwrap();
    let event_after: i64 = sqlx::query_scalar("SELECT count(*) FROM event")
        .fetch_one(&pool)
        .await
        .unwrap();
    let projection_after: i64 = sqlx::query_scalar("SELECT count(*) FROM my_work_task_projection")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(audit_after, audit_before);
    assert_eq!(event_after, event_before);
    assert_eq!(projection_after, projection_before);

    // Changing company week_start so today ends the week shifts remaining week days in this month into this_month.
    let end_of_week_start = (start_of_today_week % 7) + 1;
    sqlx::query("UPDATE company SET week_start = $1 WHERE id = $2")
        .bind(i32::from(end_of_week_start))
        .bind(COMPANY_A)
        .execute(&pool)
        .await
        .unwrap();
    let shifted = personal_task_groups(&app_alice, PersonalTaskQuery::default())
        .await
        .unwrap();
    assert!(shifted.groups.this_week.is_empty());
    if today < windows.month_ends_on() {
        assert!(shifted.groups.this_month.iter().any(|t| t.id == t_week_mid));
    }

    // Once the stale projection row catches up to live revision 2, t_stale_rev appears in overdue.
    sqlx::query("UPDATE my_work_task_projection SET revision = 2 WHERE task_id = $1")
        .bind(t_stale_rev)
        .execute(&pool)
        .await
        .unwrap();
    let caught_up = personal_task_groups(&app_alice, PersonalTaskQuery::default())
        .await
        .unwrap();
    assert_eq!(
        caught_up
            .groups
            .overdue
            .iter()
            .map(|t| t.id)
            .collect::<Vec<_>>(),
        vec![t_older_overdue, t_yesterday, t_stale_rev]
    );
}

#[sqlx::test(migrations = false)]
async fn personal_task_groups_uses_company_timezone_and_week_start_ignoring_session_timezone(
    pool: PgPool,
) {
    fixture(&pool).await;
    grant(&pool, ALICE, "my_work.view", "own").await;
    grant(&pool, ALICE, "projects.view", "own").await;

    sqlx::raw_sql(
        r#"
        DROP INDEX company_single_install;
        INSERT INTO company (id, created_by, name, timezone, currency, week_start, country)
        VALUES ('00000000-0000-0000-0000-0000000000a2', '00000000-0000-0000-0000-000000000011', 'Two', 'Asia/Nicosia', 'GBP', 3, 'GB');
        INSERT INTO person (id, company_id, created_by, name, email, status)
        VALUES ('00000000-0000-0000-0000-000000000021', '00000000-0000-0000-0000-0000000000a2', '00000000-0000-0000-0000-000000000011', 'Foreign', 'foreign@example.invalid', 'active');
        INSERT INTO session (id, created_by, person_id, token_hash, expires_at)
        VALUES (gen_random_uuid(), '00000000-0000-0000-0000-000000000021', '00000000-0000-0000-0000-000000000021', decode(repeat('21', 32), 'hex'), now() + interval '1 hour');
        "#,
    )
    .execute(&pool)
    .await
    .unwrap();
    grant(&pool, FOREIGN, "my_work.view", "own").await;
    grant(&pool, FOREIGN, "projects.view", "own").await;

    sqlx::query("UPDATE company SET timezone = 'Atlantic/Azores', week_start = 7 WHERE id = $1")
        .bind(COMPANY_A)
        .execute(&pool)
        .await
        .unwrap();

    let azores_today = pg_tz_today(&pool, "Atlantic/Azores").await;
    let azores_yesterday = pg_date_offset(&pool, &azores_today, -1).await;
    let nicosia_today = pg_tz_today(&pool, "Asia/Nicosia").await;
    let nicosia_yesterday = pg_date_offset(&pool, &nicosia_today, -1).await;

    let project_a = project_uuid(70);
    let project_b = project_uuid(71);
    create_project(&pool, project_a, COMPANY_A, ALICE, "A", &[ALICE]).await;
    create_project(&pool, project_b, COMPANY_B, FOREIGN, "B", &[FOREIGN]).await;

    let t_a_yesterday = task_uuid(771);
    let t_a_today = task_uuid(772);
    let t_b_yesterday = task_uuid(773);
    let t_b_today = task_uuid(774);

    for (id, project_id, owner, due_on) in [
        (t_a_yesterday, project_a, ALICE, azores_yesterday.as_str()),
        (t_a_today, project_a, ALICE, azores_today.as_str()),
        (
            t_b_yesterday,
            project_b,
            FOREIGN,
            nicosia_yesterday.as_str(),
        ),
        (t_b_today, project_b, FOREIGN, nicosia_today.as_str()),
    ] {
        insert_live_task(
            &pool,
            LiveTask {
                id,
                project_id,
                created_by: owner,
                assignee_id: owner,
                title: "Secret TZ Task",
                due_on,
                status: "todo",
                revision: 1,
            },
        )
        .await;
    }

    insert_projection_active(
        &pool,
        COMPANY_A,
        t_a_yesterday,
        1,
        ALICE,
        Some(&azores_yesterday),
    )
    .await;
    insert_projection_active(&pool, COMPANY_A, t_a_today, 1, ALICE, Some(&azores_today)).await;
    // Corrupt cross-company projection pointer stays excluded.
    insert_projection_active(&pool, COMPANY_A, t_b_today, 1, ALICE, Some(&nicosia_today)).await;
    insert_projection_active(
        &pool,
        COMPANY_B,
        t_b_yesterday,
        1,
        FOREIGN,
        Some(&nicosia_yesterday),
    )
    .await;
    insert_projection_active(
        &pool,
        COMPANY_B,
        t_b_today,
        1,
        FOREIGN,
        Some(&nicosia_today),
    )
    .await;

    let _app = as_app(&pool).await;
    let pool_for_alice = sqlx::postgres::PgPoolOptions::new()
        .max_connections(2)
        .after_connect(|conn, _| {
            Box::pin(async move {
                sqlx::query("SET ROLE app").execute(&mut *conn).await?;
                sqlx::query("SET TIME ZONE 'Pacific/Kiritimati'")
                    .execute(&mut *conn)
                    .await?;
                Ok(())
            })
        })
        .connect_with((*pool.connect_options()).clone())
        .await
        .unwrap();
    let pool_for_foreign = sqlx::postgres::PgPoolOptions::new()
        .max_connections(2)
        .after_connect(|conn, _| {
            Box::pin(async move {
                sqlx::query("SET ROLE app").execute(&mut *conn).await?;
                sqlx::query("SET TIME ZONE 'Pacific/Pago_Pago'")
                    .execute(&mut *conn)
                    .await?;
                Ok(())
            })
        })
        .connect_with((*pool.connect_options()).clone())
        .await
        .unwrap();

    let page_a = personal_task_groups(
        &ctx(&pool_for_alice, &ALICE_HASH),
        PersonalTaskQuery::default(),
    )
    .await
    .unwrap();
    let page_b = personal_task_groups(
        &ctx(&pool_for_foreign, &FOREIGN_HASH),
        PersonalTaskQuery::default(),
    )
    .await
    .unwrap();

    assert_eq!(
        page_a.windows,
        DateWindows::parse(&azores_today, 7).unwrap()
    );
    assert_eq!(
        page_b.windows,
        DateWindows::parse(&nicosia_today, 3).unwrap()
    );
    assert_eq!(
        page_a
            .groups
            .overdue
            .iter()
            .map(|t| t.id)
            .collect::<Vec<_>>(),
        vec![t_a_yesterday]
    );
    assert_eq!(
        page_a.groups.today.iter().map(|t| t.id).collect::<Vec<_>>(),
        vec![t_a_today]
    );
    assert_eq!(
        page_b
            .groups
            .overdue
            .iter()
            .map(|t| t.id)
            .collect::<Vec<_>>(),
        vec![t_b_yesterday]
    );
    assert_eq!(
        page_b.groups.today.iter().map(|t| t.id).collect::<Vec<_>>(),
        vec![t_b_today]
    );

    // Deterministic cross-timezone boundary: the same due date 2026-12-21 is Today in
    // Company A (still on 2026-12-21) and Overdue in Company B (already on 2026-12-22).
    let shared_ref = TaskReference {
        id: t_a_today,
        company_id: COMPANY_A,
        revision: 1,
        assignee: ALICE,
        due_on: "2026-12-21".into(),
        status: Column::Todo,
    };
    assert_eq!(
        group_visible_personal_tasks(
            DateWindows::parse("2026-12-21", 7).unwrap(),
            vec![shared_ref.clone()],
        )
        .unwrap()
        .today,
        vec![shared_ref.clone()]
    );
    assert_eq!(
        group_visible_personal_tasks(
            DateWindows::parse("2026-12-22", 3).unwrap(),
            vec![shared_ref.clone()],
        )
        .unwrap()
        .overdue,
        vec![shared_ref]
    );
}

#[sqlx::test(migrations = false)]
async fn personal_task_groups_preserves_opaque_pagination_across_empty_and_hidden_pages_and_enforces_grants(
    pool: PgPool,
) {
    fixture(&pool).await;
    grant(&pool, ALICE, "my_work.view", "own").await;
    grant(&pool, ALICE, "projects.view", "own").await;

    let app = as_app(&pool).await;
    let app_alice = ctx(&app, &ALICE_HASH);
    let app_outsider = ctx(&app, &OUTSIDER_HASH);

    // Invalid limits are rejected cleanly.
    assert_eq!(
        personal_task_groups(
            &app_alice,
            PersonalTaskQuery {
                after: None,
                limit: Some(0),
            },
        )
        .await,
        Err(ActionError::Invalid)
    );
    assert_eq!(
        personal_task_groups(
            &app_alice,
            PersonalTaskQuery {
                after: None,
                limit: Some(MAX_PERSONAL_TASK_LIMIT + 1),
            },
        )
        .await,
        Err(ActionError::Invalid)
    );

    // Empty company returns empty groups and no cursor.
    let empty_page = personal_task_groups(&app_alice, PersonalTaskQuery::default())
        .await
        .unwrap();
    assert_eq!(empty_page.groups, PersonalTaskGroups::default());
    assert_eq!(empty_page.next_after, None);

    let today_str = pg_tz_today(&pool, "UTC").await;
    let today = LocalDate::parse(&today_str).unwrap();
    sqlx::query("UPDATE company SET timezone = 'UTC', week_start = $1 WHERE id = $2")
        .bind(i32::from(today.weekday()))
        .bind(COMPANY_A)
        .execute(&pool)
        .await
        .unwrap();
    let yesterday_str = pg_date_offset(&pool, &today_str, -1).await;
    let hidden_day_1 = pg_date_offset(&pool, &today_str, 1).await;
    let hidden_day_2 = pg_date_offset(&pool, &today_str, 2).await;
    let week_day_3 = pg_date_offset(&pool, &today_str, 3).await;
    let later_day_1 = pg_date_offset(&pool, &today_str, 400).await;
    let later_day_2 = pg_date_offset(&pool, &today_str, 401).await;
    let tail_done_day = pg_date_offset(&pool, &today_str, 402).await;

    let visible_project = project_uuid(80);
    let hidden_project = project_uuid(81);
    create_project(
        &pool,
        visible_project,
        COMPANY_A,
        ALICE,
        "Visible",
        &[ALICE],
    )
    .await;
    create_project(
        &pool,
        hidden_project,
        COMPANY_A,
        OUTSIDER,
        "Hidden",
        &[OUTSIDER],
    )
    .await;

    let t1_yesterday = task_uuid(801);
    let t2_today = task_uuid(802);
    let t3_inaccessible = task_uuid(803);
    let t4_stale = task_uuid(804);
    let t5_week = task_uuid(805);
    let t6_done = task_uuid(806);
    let t7_later_1 = task_uuid(807);
    let t8_later_2 = task_uuid(808);
    let t9_tail_done = task_uuid(809);

    for (id, project_id, created_by, due_on, status, live_rev, proj_rev) in [
        (
            t1_yesterday,
            visible_project,
            ALICE,
            &yesterday_str,
            "todo",
            1,
            1,
        ),
        (t2_today, visible_project, ALICE, &today_str, "doing", 1, 1),
        (
            t3_inaccessible,
            hidden_project,
            OUTSIDER,
            &hidden_day_1,
            "todo",
            1,
            1,
        ),
        (
            t4_stale,
            visible_project,
            ALICE,
            &hidden_day_2,
            "todo",
            2,
            1,
        ),
        (t5_week, visible_project, ALICE, &week_day_3, "todo", 1, 1),
        (t6_done, visible_project, ALICE, &week_day_3, "done", 1, 1),
        (
            t7_later_1,
            visible_project,
            ALICE,
            &later_day_1,
            "todo",
            1,
            1,
        ),
        (
            t8_later_2,
            visible_project,
            ALICE,
            &later_day_2,
            "todo",
            1,
            1,
        ),
        (
            t9_tail_done,
            visible_project,
            ALICE,
            &tail_done_day,
            "done",
            1,
            1,
        ),
    ] {
        insert_live_task(
            &pool,
            LiveTask {
                id,
                project_id,
                created_by,
                assignee_id: ALICE,
                title: "Secret Paginated",
                due_on,
                status,
                revision: live_rev,
            },
        )
        .await;
        insert_projection_active(&pool, COMPANY_A, id, proj_rev, ALICE, Some(due_on)).await;
    }

    let page1 = personal_task_groups(
        &app_alice,
        PersonalTaskQuery {
            after: None,
            limit: Some(2),
        },
    )
    .await
    .unwrap();
    assert_eq!(
        page1
            .groups
            .overdue
            .iter()
            .map(|t| t.id)
            .collect::<Vec<_>>(),
        vec![t1_yesterday]
    );
    assert_eq!(
        page1.groups.today.iter().map(|t| t.id).collect::<Vec<_>>(),
        vec![t2_today]
    );
    let cursor1 = page1.next_after.expect("page 1 has cursor");
    assert!(!format!("{cursor1:?}").contains(&t2_today.to_string()));
    assert!(!format!("{cursor1:?}").contains(&today_str));

    // Page 2 has only inaccessible + stale candidates: empty groups yet preserves cursor.
    let page2 = personal_task_groups(
        &app_alice,
        PersonalTaskQuery {
            after: Some(cursor1),
            limit: Some(2),
        },
    )
    .await
    .unwrap();
    assert_eq!(page2.groups, PersonalTaskGroups::default());
    let cursor2 = page2
        .next_after
        .expect("hidden intermediate page keeps cursor");
    assert!(!format!("{cursor2:?}").contains(&t4_stale.to_string()));
    assert!(!format!("{cursor2:?}").contains(&hidden_day_2));

    // Page 3 recovers active grouped items (filtering out t6_done) after the empty hidden page.
    let page3 = personal_task_groups(
        &app_alice,
        PersonalTaskQuery {
            after: Some(cursor2),
            limit: Some(2),
        },
    )
    .await
    .unwrap();
    assert_eq!(
        page3
            .groups
            .this_week
            .iter()
            .map(|t| t.id)
            .collect::<Vec<_>>(),
        vec![t5_week]
    );
    let cursor3 = page3.next_after.expect("page 3 keeps cursor");
    assert!(!format!("{cursor3:?}").contains(&t6_done.to_string()));

    // Page 4 has only `Later` visible candidates: empty active groups yet preserves cursor.
    let page4 = personal_task_groups(
        &app_alice,
        PersonalTaskQuery {
            after: Some(cursor3),
            limit: Some(2),
        },
    )
    .await
    .unwrap();
    assert_eq!(page4.groups, PersonalTaskGroups::default());
    let cursor4 = page4
        .next_after
        .expect("later-only intermediate page keeps cursor");
    assert!(!format!("{cursor4:?}").contains(&t8_later_2.to_string()));

    // Page 5 sees only t9_tail_done and ends cleanly with `next_after = None`.
    let page5 = personal_task_groups(
        &app_alice,
        PersonalTaskQuery {
            after: Some(cursor4),
            limit: Some(2),
        },
    )
    .await
    .unwrap();
    assert_eq!(page5.groups, PersonalTaskGroups::default());
    assert_eq!(page5.next_after, None);

    // Disabled plugins refuse with PluginDisabled.
    for plugin in ["projects", "my_work"] {
        sqlx::query("UPDATE plugin_state SET enabled = false WHERE plugin = $1")
            .bind(plugin)
            .execute(&pool)
            .await
            .unwrap();
        assert_eq!(
            personal_task_groups(&app_alice, PersonalTaskQuery::default()).await,
            Err(ActionError::PluginDisabled)
        );
        sqlx::query("UPDATE plugin_state SET enabled = true WHERE plugin = $1")
            .bind(plugin)
            .execute(&pool)
            .await
            .unwrap();
    }

    // Revoking projects.view mid-pagination denies the next page immediately.
    sqlx::query("DELETE FROM person_grant WHERE person_id = $1 AND capability = 'projects.view'")
        .bind(ALICE)
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(
        personal_task_groups(
            &app_alice,
            PersonalTaskQuery {
                after: Some(cursor1),
                limit: Some(2),
            },
        )
        .await,
        Err(ActionError::Denied)
    );
    grant(&pool, ALICE, "projects.view", "own").await;

    // Revoking my_work.view denies immediately.
    sqlx::query("DELETE FROM person_grant WHERE person_id = $1 AND capability = 'my_work.view'")
        .bind(ALICE)
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(
        personal_task_groups(&app_alice, PersonalTaskQuery::default()).await,
        Err(ActionError::Denied)
    );
    grant(&pool, ALICE, "my_work.view", "own").await;

    // Role deny override denies even with a direct grant.
    let role_id = Uuid::now_v7();
    sqlx::query("INSERT INTO role (id, created_by, name) VALUES ($1, $2, 'Worker')")
        .bind(role_id)
        .bind(ALICE)
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query(
        "INSERT INTO person_role (id, created_by, person_id, role_id) VALUES (gen_random_uuid(), $1, $2, $3)",
    )
    .bind(ALICE)
    .bind(ALICE)
    .bind(role_id)
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO role_deny (id, created_by, role_id, capability, source)
         VALUES (gen_random_uuid(), $1, $2, 'my_work.view', 'owner_switch')",
    )
    .bind(ALICE)
    .bind(role_id)
    .execute(&pool)
    .await
    .unwrap();
    assert_eq!(
        personal_task_groups(&app_alice, PersonalTaskQuery::default()).await,
        Err(ActionError::Denied)
    );

    // Ungranted caller, unknown session, inactive caller, and erased caller are denied.
    assert_eq!(
        personal_task_groups(&app_outsider, PersonalTaskQuery::default()).await,
        Err(ActionError::Denied)
    );
    let unknown_hash = [0x99; 32];
    assert_eq!(
        personal_task_groups(&ctx(&app, &unknown_hash), PersonalTaskQuery::default()).await,
        Err(ActionError::Denied)
    );
    grant(&pool, OUTSIDER, "my_work.view", "own").await;
    grant(&pool, OUTSIDER, "projects.view", "own").await;
    sqlx::query("UPDATE person SET status = 'inactive' WHERE id = $1")
        .bind(OUTSIDER)
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(
        personal_task_groups(&app_outsider, PersonalTaskQuery::default()).await,
        Err(ActionError::Denied)
    );
    sqlx::query("UPDATE person SET anonymized_at = now() WHERE id = $1")
        .bind(OUTSIDER)
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(
        personal_task_groups(&app_outsider, PersonalTaskQuery::default()).await,
        Err(ActionError::Denied)
    );
}

const CAROL: Uuid = Uuid::from_u128(0x14);
const PEER_MGR: Uuid = Uuid::from_u128(0x15);
const PEER_STAFF: Uuid = Uuid::from_u128(0x16);
const FOREIGN_STAFF: Uuid = Uuid::from_u128(0x22);

static PEER_MGR_HASH: [u8; 32] = [0x15; 32];

async fn insert_company_a_person(pool: &PgPool, id: Uuid, name: &str, email: &str) {
    sqlx::query(
        "INSERT INTO person (id, company_id, created_by, name, email, status)
         VALUES ($1, $2, $3, $4, $5, 'active')",
    )
    .bind(id)
    .bind(COMPANY_A)
    .bind(ALICE)
    .bind(name)
    .bind(email)
    .execute(pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO session (id, created_by, person_id, token_hash, expires_at)
         VALUES (gen_random_uuid(), $1, $1, decode(repeat(right($1::text, 2), 32), 'hex'), now() + interval '1 hour')",
    )
    .bind(id)
    .execute(pool)
    .await
    .unwrap();
}

async fn insert_team(pool: &PgPool, team_id: Uuid, manager_id: Uuid, name: &str, members: &[Uuid]) {
    sqlx::query(
        "INSERT INTO team (id, created_by, name, manager_id)
         VALUES ($1, $2, $3, $4)",
    )
    .bind(team_id)
    .bind(ALICE)
    .bind(name)
    .bind(manager_id)
    .execute(pool)
    .await
    .unwrap();

    for member in members {
        sqlx::query(
            "INSERT INTO team_member (id, created_by, team_id, person_id)
             VALUES (gen_random_uuid(), $1, $2, $3)",
        )
        .bind(ALICE)
        .bind(team_id)
        .bind(member)
        .execute(pool)
        .await
        .unwrap();
    }
}

#[sqlx::test(migrations = false)]
async fn team_tasks_returns_only_managed_staff_live_visible_tasks_and_drops_reassigned_peers_hidden_stale_done_under_app_grants(
    pool: PgPool,
) {
    fixture(&pool).await;
    insert_company_a_person(&pool, CAROL, "Carol", "carol@example.invalid").await;
    insert_company_a_person(&pool, PEER_MGR, "PeerMgr", "peermgr@example.invalid").await;
    insert_company_a_person(&pool, PEER_STAFF, "PeerStaff", "peerstaff@example.invalid").await;

    // Alice manages Team 1 (Alice, Bob, Carol). Alice is also a member (not manager)
    // of Team 2 managed by PEER_MGR (with PEER_STAFF).
    let team_peer = Uuid::from_u128(0xb2);
    sqlx::query("INSERT INTO team_member (id, created_by, team_id, person_id) VALUES (gen_random_uuid(), $1, $2, $3)")
        .bind(ALICE)
        .bind(Uuid::from_u128(0xb1))
        .bind(CAROL)
        .execute(&pool)
        .await
        .unwrap();
    insert_team(
        &pool,
        team_peer,
        PEER_MGR,
        "PeerCrew",
        &[ALICE, PEER_MGR, PEER_STAFF],
    )
    .await;

    grant(&pool, ALICE, "my_work.team", "all").await;
    grant(&pool, ALICE, "projects.view", "all").await;
    grant(&pool, ALICE, "projects.edit", "all").await;
    // Peer Bob and non-managing peer in Team 2 cannot bypass manager checks even with `all` scope.
    grant(&pool, BOB, "my_work.team", "all").await;
    grant(&pool, BOB, "projects.view", "all").await;
    grant(&pool, PEER_MGR, "my_work.team", "all").await;
    grant(&pool, PEER_MGR, "projects.view", "all").await;

    let shared_project = project_uuid(90);
    let bob_only_project = project_uuid(91);
    create_project(
        &pool,
        shared_project,
        COMPANY_A,
        ALICE,
        "Secret Shared Alpha",
        &[ALICE, BOB, CAROL, PEER_STAFF, OUTSIDER],
    )
    .await;
    create_project(
        &pool,
        bob_only_project,
        COMPANY_A,
        BOB,
        "Secret Bob Only",
        &[BOB],
    )
    .await;

    let t_bob_open = task_uuid(901);
    let t_bob_only_proj = task_uuid(902);
    let t_reassigned_action = task_uuid(903);
    let t_reassigned_outsider_syn = task_uuid(904);
    let t_reassigned_peer_syn = task_uuid(905);
    let t_reassigned_self_syn = task_uuid(906);
    let t_reassigned_carol_action = task_uuid(907);
    let t_stale_rev = task_uuid(908);
    let t_ahead_rev = task_uuid(909);
    let t_done_action = task_uuid(910);
    let t_done_matching = task_uuid(911);
    let t_peer_staff = task_uuid(912);
    let t_alice_self = task_uuid(913);
    let t_outsider = task_uuid(914);
    let t_tombstone = task_uuid(915);
    let t_missing_live = task_uuid(916);

    for (id, project_id, owner, assignee, due_on, status, rev) in [
        (
            t_bob_open,
            shared_project,
            ALICE,
            BOB,
            "2027-03-01",
            "doing",
            1,
        ),
        (
            t_bob_only_proj,
            bob_only_project,
            BOB,
            BOB,
            "2027-03-02",
            "todo",
            1,
        ),
        (
            t_reassigned_action,
            shared_project,
            ALICE,
            BOB,
            "2027-03-03",
            "todo",
            1,
        ),
        (
            t_reassigned_outsider_syn,
            shared_project,
            ALICE,
            OUTSIDER,
            "2027-03-04",
            "todo",
            1,
        ),
        (
            t_reassigned_peer_syn,
            shared_project,
            ALICE,
            PEER_STAFF,
            "2027-03-05",
            "todo",
            1,
        ),
        (
            t_reassigned_self_syn,
            shared_project,
            ALICE,
            ALICE,
            "2027-03-06",
            "todo",
            1,
        ),
        (
            t_reassigned_carol_action,
            shared_project,
            ALICE,
            BOB,
            "2027-03-07",
            "todo",
            1,
        ),
        (
            t_stale_rev,
            shared_project,
            ALICE,
            BOB,
            "2027-03-08",
            "todo",
            1,
        ),
        (
            t_ahead_rev,
            shared_project,
            ALICE,
            BOB,
            "2027-03-09",
            "todo",
            2,
        ),
        (
            t_done_action,
            shared_project,
            ALICE,
            BOB,
            "2027-03-10",
            "todo",
            1,
        ),
        (
            t_done_matching,
            shared_project,
            ALICE,
            BOB,
            "2027-03-11",
            "done",
            1,
        ),
        (
            t_peer_staff,
            shared_project,
            ALICE,
            PEER_STAFF,
            "2027-03-12",
            "todo",
            1,
        ),
        (
            t_alice_self,
            shared_project,
            ALICE,
            ALICE,
            "2027-03-13",
            "todo",
            1,
        ),
        (
            t_outsider,
            shared_project,
            ALICE,
            OUTSIDER,
            "2027-03-14",
            "todo",
            1,
        ),
    ] {
        insert_live_task(
            &pool,
            LiveTask {
                id,
                project_id,
                created_by: owner,
                assignee_id: assignee,
                title: "Secret Team Task",
                due_on,
                status,
                revision: rev,
            },
        )
        .await;
    }

    for (id, rev, proj_assignee, due_on) in [
        (t_bob_open, 1, BOB, "2027-03-01"),
        (t_bob_only_proj, 1, BOB, "2027-03-02"),
        (t_reassigned_action, 1, BOB, "2027-03-03"),
        (t_reassigned_outsider_syn, 1, BOB, "2027-03-04"),
        (t_reassigned_peer_syn, 1, BOB, "2027-03-05"),
        (t_reassigned_self_syn, 1, BOB, "2027-03-06"),
        (t_reassigned_carol_action, 1, BOB, "2027-03-07"),
        (t_stale_rev, 1, BOB, "2027-03-08"),
        (t_ahead_rev, 3, BOB, "2027-03-09"),
        (t_done_action, 1, BOB, "2027-03-10"),
        (t_done_matching, 1, BOB, "2027-03-11"),
        (t_peer_staff, 1, PEER_STAFF, "2027-03-12"),
        (t_alice_self, 1, ALICE, "2027-03-13"),
        (t_outsider, 1, OUTSIDER, "2027-03-14"),
        (t_missing_live, 1, BOB, "2027-03-15"),
    ] {
        insert_projection_active(&pool, COMPANY_A, id, rev, proj_assignee, Some(due_on)).await;
    }
    sqlx::query(
        "INSERT INTO my_work_task_projection
         (id, created_by, company_id, task_id, revision, assignee_id, due_on, removed_at)
         VALUES (gen_random_uuid(), $1, $2, $3, 4, NULL, NULL, now())",
    )
    .bind(ALICE)
    .bind(COMPANY_A)
    .bind(t_tombstone)
    .execute(&pool)
    .await
    .unwrap();

    // Mutate live tasks via Projects actions without updating projection yet.
    run::<TaskSave>(
        &ctx(&pool, &ALICE_HASH),
        TaskInput {
            id: Some(t_reassigned_action),
            project: shared_project,
            title: "Secret Reassigned To Outsider".into(),
            assignee: OUTSIDER,
            due_on: "2027-03-03".into(),
        },
    )
    .await
    .unwrap();
    run::<TaskSave>(
        &ctx(&pool, &ALICE_HASH),
        TaskInput {
            id: Some(t_reassigned_carol_action),
            project: shared_project,
            title: "Secret Reassigned To Carol".into(),
            assignee: CAROL,
            due_on: "2027-03-07".into(),
        },
    )
    .await
    .unwrap();
    run::<TaskSave>(
        &ctx(&pool, &ALICE_HASH),
        TaskInput {
            id: Some(t_stale_rev),
            project: shared_project,
            title: "Secret Updated Stale".into(),
            assignee: BOB,
            due_on: "2027-03-08".into(),
        },
    )
    .await
    .unwrap();
    run::<Move>(
        &ctx(&pool, &ALICE_HASH),
        MoveInput {
            task: t_done_action,
            to: Column::Done,
        },
    )
    .await
    .unwrap();

    let app = as_app(&pool).await;
    let app_alice = ctx(&app, &ALICE_HASH);
    let app_bob = ctx(&app, &BOB_HASH);
    let app_peer_mgr = ctx(&app, &PEER_MGR_HASH);

    let audit_before: i64 = sqlx::query_scalar("SELECT count(*) FROM audit_entry")
        .fetch_one(&pool)
        .await
        .unwrap();
    let event_before: i64 = sqlx::query_scalar("SELECT count(*) FROM event")
        .fetch_one(&pool)
        .await
        .unwrap();
    let projection_before: i64 = sqlx::query_scalar("SELECT count(*) FROM my_work_task_projection")
        .fetch_one(&pool)
        .await
        .unwrap();

    // Alice (actual manager of Team 1) sees only t_bob_open and t_bob_only_proj.
    let alice_page = team_tasks(&app_alice, TeamTaskQuery::default())
        .await
        .unwrap();
    assert_eq!(
        alice_page,
        TeamTaskPage {
            items: vec![
                TaskReference {
                    id: t_bob_open,
                    company_id: COMPANY_A,
                    revision: 1,
                    assignee: BOB,
                    due_on: "2027-03-01".into(),
                    status: Column::Doing,
                },
                TaskReference {
                    id: t_bob_only_proj,
                    company_id: COMPANY_A,
                    revision: 1,
                    assignee: BOB,
                    due_on: "2027-03-02".into(),
                    status: Column::Todo,
                },
            ],
            next_after: None,
        }
    );
    assert!(!format!("{alice_page:?}").contains("Secret"));

    // Peer Bob (not manager of Team 1, even with `all` grants) sees zero tasks.
    let bob_page = team_tasks(&app_bob, TeamTaskQuery::default())
        .await
        .unwrap();
    assert!(bob_page.items.is_empty());

    // PEER_MGR manages Team 2 (`ALICE`, `PEER_STAFF`) only: sees their tasks, never Bob's or Outsider's.
    let peer_mgr_page = team_tasks(&app_peer_mgr, TeamTaskQuery::default())
        .await
        .unwrap();
    assert_eq!(
        peer_mgr_page.items.iter().map(|t| t.id).collect::<Vec<_>>(),
        vec![t_peer_staff, t_alice_self]
    );

    // Read-only composition emits no audit rows, events, projection writes, or listener activation.
    let audit_after: i64 = sqlx::query_scalar("SELECT count(*) FROM audit_entry")
        .fetch_one(&pool)
        .await
        .unwrap();
    let event_after: i64 = sqlx::query_scalar("SELECT count(*) FROM event")
        .fetch_one(&pool)
        .await
        .unwrap();
    let projection_after: i64 = sqlx::query_scalar("SELECT count(*) FROM my_work_task_projection")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(audit_after, audit_before);
    assert_eq!(event_after, event_before);
    assert_eq!(projection_after, projection_before);
    assert_eq!(
        backbone_core::plugin::registry().unwrap()["my_work"]
            .events
            .listens,
        ["task.created", "task.updated", "task.moved"]
    );

    // Scoped `projects.view = own` + `my_work.team = team` hides t_bob_only_proj (Alice not member).
    sqlx::query("DELETE FROM person_grant WHERE person_id = $1 AND capability IN ('my_work.team', 'projects.view')")
        .bind(ALICE)
        .execute(&pool)
        .await
        .unwrap();
    grant(&pool, ALICE, "my_work.team", "team").await;
    grant(&pool, ALICE, "projects.view", "own").await;
    let own_proj_page = team_tasks(&app_alice, TeamTaskQuery::default())
        .await
        .unwrap();
    assert_eq!(
        own_proj_page.items.iter().map(|t| t.id).collect::<Vec<_>>(),
        vec![t_bob_open]
    );

    // `projects.view = team` + `my_work.team = team` includes t_bob_only_proj (shared team),
    // yet never leaks PEER_STAFF's task from Team 2.
    sqlx::query("DELETE FROM person_grant WHERE person_id = $1 AND capability = 'projects.view'")
        .bind(ALICE)
        .execute(&pool)
        .await
        .unwrap();
    grant(&pool, ALICE, "projects.view", "team").await;
    let team_proj_page = team_tasks(&app_alice, TeamTaskQuery::default())
        .await
        .unwrap();
    assert_eq!(
        team_proj_page
            .items
            .iter()
            .map(|t| t.id)
            .collect::<Vec<_>>(),
        vec![t_bob_open, t_bob_only_proj]
    );

    // Once stale/reassigned-to-Carol projections catch up, they appear too.
    sqlx::query(
        "UPDATE my_work_task_projection SET revision = 2, assignee_id = $1 WHERE task_id = $2",
    )
    .bind(CAROL)
    .bind(t_reassigned_carol_action)
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query("UPDATE my_work_task_projection SET revision = 2 WHERE task_id = $1")
        .bind(t_stale_rev)
        .execute(&pool)
        .await
        .unwrap();
    let caught_up = team_tasks(&app_alice, TeamTaskQuery::default())
        .await
        .unwrap();
    assert_eq!(
        caught_up.items.iter().map(|t| t.id).collect::<Vec<_>>(),
        vec![
            t_bob_open,
            t_bob_only_proj,
            t_reassigned_carol_action,
            t_stale_rev
        ]
    );

    // Inactive/erased staff and archived team drop managed staff tasks immediately.
    sqlx::query("UPDATE person SET status = 'inactive' WHERE id = $1")
        .bind(CAROL)
        .execute(&pool)
        .await
        .unwrap();
    let without_inactive = team_tasks(&app_alice, TeamTaskQuery::default())
        .await
        .unwrap();
    assert_eq!(
        without_inactive
            .items
            .iter()
            .map(|t| t.id)
            .collect::<Vec<_>>(),
        vec![t_bob_open, t_bob_only_proj, t_stale_rev]
    );
    sqlx::query("UPDATE team SET archived = true WHERE id = $1")
        .bind(Uuid::from_u128(0xb1))
        .execute(&pool)
        .await
        .unwrap();
    let after_archive = team_tasks(&app_alice, TeamTaskQuery::default())
        .await
        .unwrap();
    assert!(after_archive.items.is_empty());
}

#[sqlx::test(migrations = false)]
async fn team_task_groups_orders_one_day_overdue_at_top_and_uses_company_timezone_and_week_start_under_app_grants(
    pool: PgPool,
) {
    fixture(&pool).await;
    insert_company_a_person(&pool, PEER_MGR, "PeerMgr", "peermgr@example.invalid").await;
    insert_company_a_person(&pool, PEER_STAFF, "PeerStaff", "peerstaff@example.invalid").await;
    insert_team(
        &pool,
        Uuid::from_u128(0xb2),
        PEER_MGR,
        "PeerCrew",
        &[ALICE, PEER_MGR, PEER_STAFF],
    )
    .await;

    grant(&pool, ALICE, "my_work.team", "team").await;
    grant(&pool, ALICE, "projects.view", "all").await;
    grant(&pool, ALICE, "projects.edit", "all").await;

    let today_str = pg_tz_today(&pool, "Atlantic/Azores").await;
    let today = LocalDate::parse(&today_str).unwrap();
    let start_of_today_week = today.weekday();
    sqlx::query("UPDATE company SET timezone = 'Atlantic/Azores', week_start = $1 WHERE id = $2")
        .bind(i32::from(start_of_today_week))
        .bind(COMPANY_A)
        .execute(&pool)
        .await
        .unwrap();

    let windows = DateWindows::parse(&today_str, start_of_today_week).unwrap();
    let month_end_str = windows.month_ends_on().to_string();
    let older_overdue_str = pg_date_offset(&pool, &today_str, -3).await;
    let yesterday_str = pg_date_offset(&pool, &today_str, -1).await;
    let week_mid_str = pg_date_offset(&pool, &today_str, 1).await;
    let week_end_str = windows.week_ends_on().unwrap().to_string();
    let week_plus_one_str = pg_date_offset(&pool, &week_end_str, 1).await;
    let next_month_str = pg_date_offset(&pool, &month_end_str, 1).await;
    let has_post_week_month_days = windows.week_ends_on().unwrap() < windows.month_ends_on();

    let shared_project = project_uuid(92);
    create_project(
        &pool,
        shared_project,
        COMPANY_A,
        ALICE,
        "Azores Shared",
        &[ALICE, BOB, PEER_STAFF, OUTSIDER],
    )
    .await;

    let t_older_overdue = task_uuid(921);
    let t_yesterday = task_uuid(922);
    let t_today_low = task_uuid(923);
    let t_today_high = task_uuid(924);
    let t_week_mid = task_uuid(925);
    let t_week_end = task_uuid(926);
    let t_month_after_week = task_uuid(927);
    let t_later = task_uuid(928);
    let t_reassigned_syn = task_uuid(929);
    let t_stale_rev = task_uuid(930);
    let t_done = task_uuid(931);
    let t_peer = task_uuid(932);
    let t_self = task_uuid(933);

    let mut seeds = vec![
        (t_older_overdue, BOB, older_overdue_str.as_str(), "todo", 1),
        (t_yesterday, BOB, yesterday_str.as_str(), "doing", 1),
        (t_today_high, BOB, today_str.as_str(), "todo", 1),
        (t_today_low, BOB, today_str.as_str(), "doing", 1),
        (t_week_mid, BOB, week_mid_str.as_str(), "todo", 1),
        (t_week_end, BOB, week_end_str.as_str(), "todo", 1),
        (t_later, BOB, next_month_str.as_str(), "todo", 1),
        (
            t_reassigned_syn,
            OUTSIDER,
            yesterday_str.as_str(),
            "todo",
            1,
        ),
        (t_stale_rev, BOB, yesterday_str.as_str(), "todo", 1),
        (t_done, BOB, yesterday_str.as_str(), "todo", 1),
        (t_peer, PEER_STAFF, yesterday_str.as_str(), "todo", 1),
        (t_self, ALICE, yesterday_str.as_str(), "todo", 1),
    ];
    if has_post_week_month_days {
        seeds.push((
            t_month_after_week,
            BOB,
            week_plus_one_str.as_str(),
            "todo",
            1,
        ));
    }
    for (id, assignee_id, due_on, status, revision) in seeds {
        insert_live_task(
            &pool,
            LiveTask {
                id,
                project_id: shared_project,
                created_by: ALICE,
                assignee_id,
                title: "Secret Team TZ",
                due_on,
                status,
                revision,
            },
        )
        .await;
    }

    for (id, proj_assignee, due_on) in [
        (t_older_overdue, BOB, older_overdue_str.as_str()),
        (t_yesterday, BOB, yesterday_str.as_str()),
        (t_today_high, BOB, today_str.as_str()),
        (t_today_low, BOB, today_str.as_str()),
        (t_week_mid, BOB, week_mid_str.as_str()),
        (t_week_end, BOB, week_end_str.as_str()),
        (t_later, BOB, next_month_str.as_str()),
        (t_reassigned_syn, BOB, yesterday_str.as_str()),
        (t_stale_rev, BOB, yesterday_str.as_str()),
        (t_done, BOB, yesterday_str.as_str()),
        (t_peer, PEER_STAFF, yesterday_str.as_str()),
        (t_self, ALICE, yesterday_str.as_str()),
    ] {
        insert_projection_active(&pool, COMPANY_A, id, 1, proj_assignee, Some(due_on)).await;
    }
    if has_post_week_month_days {
        insert_projection_active(
            &pool,
            COMPANY_A,
            t_month_after_week,
            1,
            BOB,
            Some(&week_plus_one_str),
        )
        .await;
    }

    run::<TaskSave>(
        &ctx(&pool, &ALICE_HASH),
        TaskInput {
            id: Some(t_stale_rev),
            project: shared_project,
            title: "Secret Updated".into(),
            assignee: BOB,
            due_on: yesterday_str.clone(),
        },
    )
    .await
    .unwrap();
    run::<Move>(
        &ctx(&pool, &ALICE_HASH),
        MoveInput {
            task: t_done,
            to: Column::Done,
        },
    )
    .await
    .unwrap();

    let _app = as_app(&pool).await;
    let pool_with_other_session_tz = sqlx::postgres::PgPoolOptions::new()
        .max_connections(2)
        .after_connect(|conn, _| {
            Box::pin(async move {
                sqlx::query("SET ROLE app").execute(&mut *conn).await?;
                sqlx::query("SET TIME ZONE 'Pacific/Kiritimati'")
                    .execute(&mut *conn)
                    .await?;
                Ok(())
            })
        })
        .connect_with((*pool.connect_options()).clone())
        .await
        .unwrap();
    let app_alice = ctx(&pool_with_other_session_tz, &ALICE_HASH);

    // Flat team_tasks places overdue tasks (including one-day overdue `t_yesterday`) at the top.
    let flat = team_tasks(&app_alice, TeamTaskQuery::default())
        .await
        .unwrap();
    assert_eq!(
        flat.items[..2].iter().map(|t| t.id).collect::<Vec<_>>(),
        vec![t_older_overdue, t_yesterday]
    );

    // Grouped team_task_groups uses company-local windows and excludes later, reassigned, stale, done, peer, self.
    let grouped = team_task_groups(&app_alice, TeamTaskQuery::default())
        .await
        .unwrap();
    assert_eq!(grouped.windows, windows);
    assert_eq!(grouped.next_after, None);
    assert_eq!(
        grouped
            .groups
            .overdue
            .iter()
            .map(|t| t.id)
            .collect::<Vec<_>>(),
        vec![t_older_overdue, t_yesterday]
    );
    assert_eq!(
        grouped
            .groups
            .today
            .iter()
            .map(|t| t.id)
            .collect::<Vec<_>>(),
        vec![t_today_low, t_today_high]
    );
    assert_eq!(
        grouped
            .groups
            .this_week
            .iter()
            .map(|t| t.id)
            .collect::<Vec<_>>(),
        vec![t_week_mid, t_week_end]
    );
    if has_post_week_month_days {
        assert_eq!(
            grouped
                .groups
                .this_month
                .iter()
                .map(|t| t.id)
                .collect::<Vec<_>>(),
            vec![t_month_after_week]
        );
    } else {
        assert!(grouped.groups.this_month.is_empty());
    }
    assert!(!format!("{grouped:?}").contains("Secret"));

    // Changing company week_start shifts week items into this_month when remaining in month.
    let end_of_week_start = (start_of_today_week % 7) + 1;
    sqlx::query("UPDATE company SET week_start = $1 WHERE id = $2")
        .bind(i32::from(end_of_week_start))
        .bind(COMPANY_A)
        .execute(&pool)
        .await
        .unwrap();
    let shifted = team_task_groups(&app_alice, TeamTaskQuery::default())
        .await
        .unwrap();
    assert!(shifted.groups.this_week.is_empty());
    if today < windows.month_ends_on() {
        assert!(shifted.groups.this_month.iter().any(|t| t.id == t_week_mid));
    }

    // Catching up stale projection places it into overdue.
    sqlx::query("UPDATE my_work_task_projection SET revision = 2 WHERE task_id = $1")
        .bind(t_stale_rev)
        .execute(&pool)
        .await
        .unwrap();
    let caught_up = team_task_groups(&app_alice, TeamTaskQuery::default())
        .await
        .unwrap();
    assert_eq!(
        caught_up
            .groups
            .overdue
            .iter()
            .map(|t| t.id)
            .collect::<Vec<_>>(),
        vec![t_older_overdue, t_yesterday, t_stale_rev]
    );
}

#[sqlx::test(migrations = false)]
async fn team_tasks_and_groups_preserve_opaque_pagination_across_empty_pages_and_enforce_grants_and_company_isolation(
    pool: PgPool,
) {
    fixture(&pool).await;
    grant(&pool, ALICE, "my_work.team", "team").await;
    grant(&pool, ALICE, "projects.view", "own").await;

    let app = as_app(&pool).await;
    let app_alice = ctx(&app, &ALICE_HASH);
    let app_outsider = ctx(&app, &OUTSIDER_HASH);

    for invalid_limit in [Some(0), Some(MAX_TEAM_TASK_LIMIT + 1)] {
        assert_eq!(
            team_tasks(
                &app_alice,
                TeamTaskQuery {
                    after: None,
                    limit: invalid_limit,
                },
            )
            .await,
            Err(ActionError::Invalid)
        );
        assert_eq!(
            team_task_groups(
                &app_alice,
                TeamTaskQuery {
                    after: None,
                    limit: invalid_limit,
                },
            )
            .await,
            Err(ActionError::Invalid)
        );
    }

    let empty_flat = team_tasks(&app_alice, TeamTaskQuery::default())
        .await
        .unwrap();
    assert!(empty_flat.items.is_empty());
    assert_eq!(empty_flat.next_after, None);
    let empty_grouped = team_task_groups(&app_alice, TeamTaskQuery::default())
        .await
        .unwrap();
    assert_eq!(empty_grouped.groups, TeamTaskGroups::default());
    assert_eq!(empty_grouped.next_after, None);

    let today_str = pg_tz_today(&pool, "UTC").await;
    let today = LocalDate::parse(&today_str).unwrap();
    sqlx::query("UPDATE company SET timezone = 'UTC', week_start = $1 WHERE id = $2")
        .bind(i32::from(today.weekday()))
        .bind(COMPANY_A)
        .execute(&pool)
        .await
        .unwrap();
    let yesterday_str = pg_date_offset(&pool, &today_str, -1).await;
    let hidden_day_1 = pg_date_offset(&pool, &today_str, 1).await;
    let hidden_day_2 = pg_date_offset(&pool, &today_str, 2).await;
    let week_day_3 = pg_date_offset(&pool, &today_str, 3).await;
    let later_day_1 = pg_date_offset(&pool, &today_str, 400).await;
    let later_day_2 = pg_date_offset(&pool, &today_str, 401).await;
    let tail_done_day = pg_date_offset(&pool, &today_str, 402).await;

    let visible_project = project_uuid(93);
    let hidden_project = project_uuid(94);
    create_project(
        &pool,
        visible_project,
        COMPANY_A,
        ALICE,
        "Visible Team Project",
        &[ALICE, BOB, OUTSIDER],
    )
    .await;
    create_project(
        &pool,
        hidden_project,
        COMPANY_A,
        OUTSIDER,
        "Hidden Team Project",
        &[OUTSIDER, BOB],
    )
    .await;

    let t1_yesterday = task_uuid(941);
    let t2_today = task_uuid(942);
    let t3_hidden = task_uuid(943);
    let t4_reassigned_syn = task_uuid(944);
    let t5_week = task_uuid(945);
    let t6_stale = task_uuid(946);
    let t7_later_1 = task_uuid(947);
    let t8_later_2 = task_uuid(948);
    let t9_tail_done = task_uuid(949);

    for (id, project_id, created_by, live_assignee, due_on, status, live_rev, proj_rev) in [
        (
            t1_yesterday,
            visible_project,
            ALICE,
            BOB,
            &yesterday_str,
            "todo",
            1,
            1,
        ),
        (
            t2_today,
            visible_project,
            ALICE,
            BOB,
            &today_str,
            "doing",
            1,
            1,
        ),
        (
            t3_hidden,
            hidden_project,
            OUTSIDER,
            BOB,
            &hidden_day_1,
            "todo",
            1,
            1,
        ),
        (
            t4_reassigned_syn,
            visible_project,
            ALICE,
            OUTSIDER,
            &hidden_day_2,
            "todo",
            1,
            1,
        ),
        (
            t5_week,
            visible_project,
            ALICE,
            BOB,
            &week_day_3,
            "todo",
            1,
            1,
        ),
        (
            t6_stale,
            visible_project,
            ALICE,
            BOB,
            &week_day_3,
            "todo",
            2,
            1,
        ),
        (
            t7_later_1,
            visible_project,
            ALICE,
            BOB,
            &later_day_1,
            "todo",
            1,
            1,
        ),
        (
            t8_later_2,
            visible_project,
            ALICE,
            BOB,
            &later_day_2,
            "todo",
            1,
            1,
        ),
        (
            t9_tail_done,
            visible_project,
            ALICE,
            BOB,
            &tail_done_day,
            "done",
            1,
            1,
        ),
    ] {
        insert_live_task(
            &pool,
            LiveTask {
                id,
                project_id,
                created_by,
                assignee_id: live_assignee,
                title: "Secret Team Paginated",
                due_on,
                status,
                revision: live_rev,
            },
        )
        .await;
        insert_projection_active(&pool, COMPANY_A, id, proj_rev, BOB, Some(due_on)).await;
    }

    // Seed a second company with its own manager + managed staff and a corrupt cross-company projection row.
    sqlx::raw_sql(
        r#"
        DROP INDEX company_single_install;
        INSERT INTO company (id, created_by, name, timezone, currency, week_start, country)
        VALUES ('00000000-0000-0000-0000-0000000000a2', '00000000-0000-0000-0000-000000000011', 'Two', 'UTC', 'GBP', 1, 'GB');
        INSERT INTO person (id, company_id, created_by, name, email, status) VALUES
          ('00000000-0000-0000-0000-000000000021', '00000000-0000-0000-0000-0000000000a2', '00000000-0000-0000-0000-000000000011', 'ForeignMgr', 'foreign@example.invalid', 'active'),
          ('00000000-0000-0000-0000-000000000022', '00000000-0000-0000-0000-0000000000a2', '00000000-0000-0000-0000-000000000011', 'ForeignStaff', 'foreignstaff@example.invalid', 'active');
        INSERT INTO session (id, created_by, person_id, token_hash, expires_at)
        VALUES (gen_random_uuid(), '00000000-0000-0000-0000-000000000021', '00000000-0000-0000-0000-000000000021', decode(repeat('21', 32), 'hex'), now() + interval '1 hour');
        INSERT INTO team (id, created_by, name, manager_id)
        VALUES ('00000000-0000-0000-0000-0000000000b9', '00000000-0000-0000-0000-000000000021', 'ForeignCrew', '00000000-0000-0000-0000-000000000021');
        INSERT INTO team_member (id, created_by, team_id, person_id) VALUES
          (gen_random_uuid(), '00000000-0000-0000-0000-000000000021', '00000000-0000-0000-0000-0000000000b9', '00000000-0000-0000-0000-000000000021'),
          (gen_random_uuid(), '00000000-0000-0000-0000-000000000021', '00000000-0000-0000-0000-0000000000b9', '00000000-0000-0000-0000-000000000022');
        "#,
    )
    .execute(&pool)
    .await
    .unwrap();
    grant(&pool, FOREIGN, "my_work.team", "all").await;
    grant(&pool, FOREIGN, "projects.view", "all").await;

    let foreign_project = project_uuid(95);
    create_project(
        &pool,
        foreign_project,
        COMPANY_B,
        FOREIGN,
        "Foreign Team Project",
        &[FOREIGN, FOREIGN_STAFF],
    )
    .await;
    let t_foreign = task_uuid(950);
    insert_live_task(
        &pool,
        LiveTask {
            id: t_foreign,
            project_id: foreign_project,
            created_by: FOREIGN,
            assignee_id: FOREIGN_STAFF,
            title: "Secret Foreign Task",
            due_on: &yesterday_str,
            status: "todo",
            revision: 1,
        },
    )
    .await;
    insert_projection_active(
        &pool,
        COMPANY_B,
        t_foreign,
        1,
        FOREIGN_STAFF,
        Some(&yesterday_str),
    )
    .await;
    // Corrupt Company A projection pointing at Company B's task stays excluded.
    insert_projection_active(&pool, COMPANY_A, t_foreign, 1, BOB, Some(&later_day_2)).await;

    let page1 = team_task_groups(
        &app_alice,
        TeamTaskQuery {
            after: None,
            limit: Some(2),
        },
    )
    .await
    .unwrap();
    assert_eq!(
        page1
            .groups
            .overdue
            .iter()
            .map(|t| t.id)
            .collect::<Vec<_>>(),
        vec![t1_yesterday]
    );
    assert_eq!(
        page1.groups.today.iter().map(|t| t.id).collect::<Vec<_>>(),
        vec![t2_today]
    );
    let cursor1 = page1.next_after.expect("page 1 has cursor");
    assert!(!format!("{cursor1:?}").contains(&t2_today.to_string()));
    assert!(!format!("{cursor1:?}").contains(&today_str));

    // Page 2 inspects hidden + synthetic-reassigned candidates: empty groups yet preserves cursor.
    let page2 = team_task_groups(
        &app_alice,
        TeamTaskQuery {
            after: Some(cursor1),
            limit: Some(2),
        },
    )
    .await
    .unwrap();
    assert_eq!(page2.groups, TeamTaskGroups::default());
    let cursor2 = page2
        .next_after
        .expect("empty intermediate page keeps cursor");
    assert!(!format!("{cursor2:?}").contains(&t4_reassigned_syn.to_string()));
    assert!(!format!("{cursor2:?}").contains(&hidden_day_2));

    let flat_page2 = team_tasks(
        &app_alice,
        TeamTaskQuery {
            after: Some(cursor1),
            limit: Some(2),
        },
    )
    .await
    .unwrap();
    assert!(flat_page2.items.is_empty());
    assert_eq!(flat_page2.next_after, Some(cursor2));

    // Page 3 recovers t5_week (dropping t6_stale) after the empty intermediate page.
    let page3 = team_task_groups(
        &app_alice,
        TeamTaskQuery {
            after: Some(cursor2),
            limit: Some(2),
        },
    )
    .await
    .unwrap();
    assert_eq!(
        page3
            .groups
            .this_week
            .iter()
            .map(|t| t.id)
            .collect::<Vec<_>>(),
        vec![t5_week]
    );
    let cursor3 = page3.next_after.expect("page 3 keeps cursor");
    assert!(!format!("{cursor3:?}").contains(&t6_stale.to_string()));

    // Page 4 has only `Later` visible candidates: empty groups yet preserves cursor.
    let page4 = team_task_groups(
        &app_alice,
        TeamTaskQuery {
            after: Some(cursor3),
            limit: Some(2),
        },
    )
    .await
    .unwrap();
    assert_eq!(page4.groups, TeamTaskGroups::default());
    let cursor4 = page4
        .next_after
        .expect("later-only intermediate page keeps cursor");
    assert!(!format!("{cursor4:?}").contains(&t8_later_2.to_string()));

    // Page 5 sees foreign corrupt row + trailing done and ends cleanly with `next_after = None`.
    let page5 = team_task_groups(
        &app_alice,
        TeamTaskQuery {
            after: Some(cursor4),
            limit: Some(3),
        },
    )
    .await
    .unwrap();
    assert_eq!(page5.groups, TeamTaskGroups::default());
    assert_eq!(page5.next_after, None);

    // Foreign company manager sees only their own managed staff task.
    let foreign_page = team_task_groups(&ctx(&app, &FOREIGN_HASH), TeamTaskQuery::default())
        .await
        .unwrap();
    assert_eq!(
        foreign_page
            .groups
            .overdue
            .iter()
            .map(|t| t.id)
            .collect::<Vec<_>>(),
        vec![t_foreign]
    );

    // Disabled plugins refuse with PluginDisabled.
    for plugin in ["projects", "my_work"] {
        sqlx::query("UPDATE plugin_state SET enabled = false WHERE plugin = $1")
            .bind(plugin)
            .execute(&pool)
            .await
            .unwrap();
        assert_eq!(
            team_tasks(&app_alice, TeamTaskQuery::default()).await,
            Err(ActionError::PluginDisabled)
        );
        assert_eq!(
            team_task_groups(&app_alice, TeamTaskQuery::default()).await,
            Err(ActionError::PluginDisabled)
        );
        sqlx::query("UPDATE plugin_state SET enabled = true WHERE plugin = $1")
            .bind(plugin)
            .execute(&pool)
            .await
            .unwrap();
    }

    // `my_work.team = own` is refused.
    sqlx::query("UPDATE person_grant SET scope = 'own' WHERE person_id = $1 AND capability = 'my_work.team'")
        .bind(ALICE)
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(
        team_tasks(&app_alice, TeamTaskQuery::default()).await,
        Err(ActionError::Denied)
    );
    assert_eq!(
        team_task_groups(&app_alice, TeamTaskQuery::default()).await,
        Err(ActionError::Denied)
    );
    sqlx::query("UPDATE person_grant SET scope = 'team' WHERE person_id = $1 AND capability = 'my_work.team'")
        .bind(ALICE)
        .execute(&pool)
        .await
        .unwrap();

    // Revoking projects.view or my_work.team mid-pagination denies immediately.
    sqlx::query("DELETE FROM person_grant WHERE person_id = $1 AND capability = 'projects.view'")
        .bind(ALICE)
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(
        team_task_groups(
            &app_alice,
            TeamTaskQuery {
                after: Some(cursor1),
                limit: Some(2),
            },
        )
        .await,
        Err(ActionError::Denied)
    );
    grant(&pool, ALICE, "projects.view", "own").await;

    sqlx::query("DELETE FROM person_grant WHERE person_id = $1 AND capability = 'my_work.team'")
        .bind(ALICE)
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(
        team_tasks(&app_alice, TeamTaskQuery::default()).await,
        Err(ActionError::Denied)
    );
    grant(&pool, ALICE, "my_work.team", "team").await;

    // Role deny overrides on my_work.team, my_work.view, and projects.view deny even with grants.
    let role_id = Uuid::now_v7();
    sqlx::query("INSERT INTO role (id, created_by, name) VALUES ($1, $2, 'Manager')")
        .bind(role_id)
        .bind(ALICE)
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query(
        "INSERT INTO person_role (id, created_by, person_id, role_id) VALUES (gen_random_uuid(), $1, $2, $3)",
    )
    .bind(ALICE)
    .bind(ALICE)
    .bind(role_id)
    .execute(&pool)
    .await
    .unwrap();
    for cap in ["my_work.team", "my_work.view", "projects.view"] {
        sqlx::query(
            "INSERT INTO role_deny (id, created_by, role_id, capability, source)
             VALUES (gen_random_uuid(), $1, $2, $3, 'owner_switch')",
        )
        .bind(ALICE)
        .bind(role_id)
        .bind(cap)
        .execute(&pool)
        .await
        .unwrap();
        assert_eq!(
            team_tasks(&app_alice, TeamTaskQuery::default()).await,
            Err(ActionError::Denied)
        );
        assert_eq!(
            team_task_groups(&app_alice, TeamTaskQuery::default()).await,
            Err(ActionError::Denied)
        );
        sqlx::query("DELETE FROM role_deny WHERE role_id = $1")
            .bind(role_id)
            .execute(&pool)
            .await
            .unwrap();
    }

    // Losing manager role mid-pagination omits former subordinate's tasks cleanly.
    sqlx::query("UPDATE team SET manager_id = $1 WHERE id = $2")
        .bind(BOB)
        .bind(Uuid::from_u128(0xb1))
        .execute(&pool)
        .await
        .unwrap();
    let after_demotion = team_task_groups(
        &app_alice,
        TeamTaskQuery {
            after: Some(cursor2),
            limit: Some(2),
        },
    )
    .await
    .unwrap();
    assert_eq!(after_demotion.groups, TeamTaskGroups::default());

    // Ungranted caller, unknown session, inactive caller, and erased caller are denied.
    assert_eq!(
        team_tasks(&app_outsider, TeamTaskQuery::default()).await,
        Err(ActionError::Denied)
    );
    let unknown_hash = [0x99; 32];
    assert_eq!(
        team_tasks(&ctx(&app, &unknown_hash), TeamTaskQuery::default()).await,
        Err(ActionError::Denied)
    );
    grant(&pool, OUTSIDER, "my_work.team", "team").await;
    grant(&pool, OUTSIDER, "projects.view", "own").await;
    sqlx::query("UPDATE person SET status = 'inactive' WHERE id = $1")
        .bind(OUTSIDER)
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(
        team_task_groups(&app_outsider, TeamTaskQuery::default()).await,
        Err(ActionError::Denied)
    );
    sqlx::query("UPDATE person SET anonymized_at = now() WHERE id = $1")
        .bind(OUTSIDER)
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(
        team_task_groups(&app_outsider, TeamTaskQuery::default()).await,
        Err(ActionError::Denied)
    );
}

#[sqlx::test(migrations = false)]
async fn leased_task_snapshot_refuses_invalid_expired_mismatched_foreign_and_unactivated_leases_under_app_role(
    pool: PgPool,
) {
    use backbone_core::actions::deliveries::{self, ClaimInput, ClaimedDelivery, FanOutInput};
    use backbone_core::actions::run;

    fixture(&pool).await;
    grant(&pool, ALICE, "projects.view", "all").await;
    grant(&pool, ALICE, "projects.edit", "all").await;
    sqlx::raw_sql(
        "INSERT INTO plugin_state (id, created_by, plugin, enabled) VALUES
         (gen_random_uuid(), '00000000-0000-0000-0000-000000000011', 'leads', true),
         (gen_random_uuid(), '00000000-0000-0000-0000-000000000011', 'whatsapp', true)",
    )
    .execute(&pool)
    .await
    .unwrap();

    let project = project_uuid(900);
    create_project(
        &pool,
        project,
        COMPANY_A,
        ALICE,
        "Secret Leased Project",
        &[ALICE, BOB],
    )
    .await;
    let t_live = run::<TaskSave>(
        &ctx(&pool, &ALICE_HASH),
        TaskInput {
            id: None,
            project,
            title: "Secret Leased Task".into(),
            assignee: BOB,
            due_on: "2027-05-01".into(),
        },
    )
    .await
    .unwrap();
    run::<TaskSave>(
        &ctx(&pool, &ALICE_HASH),
        TaskInput {
            id: Some(t_live),
            project,
            title: "Secret Leased Task Updated".into(),
            assignee: BOB,
            due_on: "2027-05-02".into(),
        },
    )
    .await
    .unwrap();
    run::<Move>(
        &ctx(&pool, &ALICE_HASH),
        MoveInput {
            task: t_live,
            to: Column::Doing,
        },
    )
    .await
    .unwrap();

    // Seed a legacy empty-payload task event and a foreign company task event.
    let t_legacy = task_uuid(901);
    insert_live_task(
        &pool,
        LiveTask {
            id: t_legacy,
            project_id: project,
            created_by: ALICE,
            assignee_id: BOB,
            title: "Secret Legacy Leased Task",
            due_on: "2027-05-03",
            status: "todo",
            revision: 1,
        },
    )
    .await;
    let ev_legacy = Uuid::now_v7();
    sqlx::query(
        "INSERT INTO event (id, created_by, company_id, kind, subject, payload)
         VALUES ($1, $2, $3, 'task.created', $4, '{}'::jsonb)",
    )
    .bind(ev_legacy)
    .bind(ALICE)
    .bind(COMPANY_A)
    .bind(t_legacy)
    .execute(&pool)
    .await
    .unwrap();

    sqlx::raw_sql(
        r#"
        DROP INDEX company_single_install;
        INSERT INTO company (id, created_by, name, timezone, currency, week_start, country)
        VALUES ('00000000-0000-0000-0000-0000000000a2', '00000000-0000-0000-0000-000000000011', 'Two', 'UTC', 'GBP', 1, 'GB');
        INSERT INTO person (id, company_id, created_by, name, email, status)
        VALUES ('00000000-0000-0000-0000-000000000021', '00000000-0000-0000-0000-0000000000a2', '00000000-0000-0000-0000-000000000011', 'Foreign', 'foreign@example.invalid', 'active');
        "#,
    )
    .execute(&pool)
    .await
    .unwrap();
    let foreign_project = project_uuid(902);
    create_project(
        &pool,
        foreign_project,
        COMPANY_B,
        FOREIGN,
        "Foreign Project",
        &[FOREIGN],
    )
    .await;
    let foreign_task = task_uuid(903);
    insert_live_task(
        &pool,
        LiveTask {
            id: foreign_task,
            project_id: foreign_project,
            created_by: FOREIGN,
            assignee_id: FOREIGN,
            title: "Secret Foreign Task",
            due_on: "2027-05-04",
            status: "todo",
            revision: 1,
        },
    )
    .await;
    let ev_foreign = Uuid::now_v7();
    sqlx::query(
        "INSERT INTO event (id, created_by, company_id, kind, subject, payload)
         VALUES ($1, $2, $3, 'task.updated', $4, $5::text::jsonb)",
    )
    .bind(ev_foreign)
    .bind(FOREIGN)
    .bind(COMPANY_B)
    .bind(foreign_task)
    .bind(format!(
        r#"{{"version":1,"company_id":"{COMPANY_B}","revision":1}}"#
    ))
    .execute(&pool)
    .await
    .unwrap();

    // Non-task event to obtain a genuine active registered `leads` lease.
    let ev_whatsapp = Uuid::now_v7();
    sqlx::query(
        "INSERT INTO event (id, created_by, company_id, kind, subject, payload)
         VALUES ($1, $2, $3, 'whatsapp.message_received', $4, '{}'::jsonb)",
    )
    .bind(ev_whatsapp)
    .bind(ALICE)
    .bind(COMPANY_A)
    .bind(Uuid::now_v7())
    .execute(&pool)
    .await
    .unwrap();

    // Malformed payloads stored in event table for refusal checks.
    let ev_bad_title = Uuid::now_v7();
    sqlx::query(
        "INSERT INTO event (id, created_by, company_id, kind, subject, payload)
         VALUES ($1, $2, $3, 'task.updated', $4, $5::text::jsonb)",
    )
    .bind(ev_bad_title)
    .bind(ALICE)
    .bind(COMPANY_A)
    .bind(t_live)
    .bind(format!(
        r#"{{"version":1,"company_id":"{COMPANY_A}","revision":1,"title":"Secret Title"}}"#
    ))
    .execute(&pool)
    .await
    .unwrap();
    let ev_unknown_version = Uuid::now_v7();
    sqlx::query(
        "INSERT INTO event (id, created_by, company_id, kind, subject, payload)
         VALUES ($1, $2, $3, 'task.updated', $4, $5::text::jsonb)",
    )
    .bind(ev_unknown_version)
    .bind(ALICE)
    .bind(COMPANY_A)
    .bind(t_live)
    .bind(format!(
        r#"{{"version":2,"company_id":"{COMPANY_A}","revision":1}}"#
    ))
    .execute(&pool)
    .await
    .unwrap();
    let ev_bad_shape = Uuid::now_v7();
    sqlx::query(
        "INSERT INTO event (id, created_by, company_id, kind, subject, payload)
         VALUES ($1, $2, $3, 'task.updated', $4, '[1]'::jsonb)",
    )
    .bind(ev_bad_shape)
    .bind(ALICE)
    .bind(COMPANY_A)
    .bind(t_live)
    .execute(&pool)
    .await
    .unwrap();

    let ev_created: Uuid = sqlx::query_scalar(
        "SELECT id FROM event WHERE kind = 'task.created' AND subject = $1 ORDER BY id DESC LIMIT 1",
    )
    .bind(t_live)
    .fetch_one(&pool)
    .await
    .unwrap();
    let ev_updated: Uuid = sqlx::query_scalar(
        "SELECT id FROM event WHERE kind = 'task.updated' AND subject = $1 AND payload->>'version' = '1' AND NOT (payload ? 'title') ORDER BY id DESC LIMIT 1",
    )
    .bind(t_live)
    .fetch_one(&pool)
    .await
    .unwrap();
    let ev_moved: Uuid = sqlx::query_scalar(
        "SELECT id FROM event WHERE kind = 'task.moved' AND subject = $1 ORDER BY id DESC LIMIT 1",
    )
    .bind(t_live)
    .fetch_one(&pool)
    .await
    .unwrap();
    let ev_project = Uuid::now_v7();
    sqlx::query(
        "INSERT INTO event (id, created_by, company_id, kind, subject, payload)
         VALUES ($1, $2, $3, 'project.created', $4, '{}'::jsonb)",
    )
    .bind(ev_project)
    .bind(ALICE)
    .bind(COMPANY_A)
    .bind(project)
    .execute(&pool)
    .await
    .unwrap();

    let app = as_app(&pool).await;
    deliveries::fan_out(
        &app,
        FanOutInput {
            company_id: COMPANY_A,
            limit: None,
        },
    )
    .await
    .unwrap();
    let leads_claimed = deliveries::claim(
        &app,
        ClaimInput {
            company_id: COMPANY_A,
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
             VALUES ($1, $2, $3, $4, $5, $6, $7, clock_timestamp() + interval '60 seconds', 1)
             ON CONFLICT (event_id, subscriber) DO UPDATE
               SET lease_token = EXCLUDED.lease_token,
                   lease_expires_at = EXCLUDED.lease_expires_at, attempts = 1
             RETURNING id",
        )
        .bind(Uuid::now_v7())
        .bind(ALICE)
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
        COMPANY_A,
        ev_created,
        "my_work",
        "my_work",
        t_live,
        "task.created",
    )
    .await;
    let d_updated = insert_active_delivery(
        &pool,
        COMPANY_A,
        ev_updated,
        "my_work",
        "my_work",
        t_live,
        "task.updated",
    )
    .await;
    let d_moved = insert_active_delivery(
        &pool,
        COMPANY_A,
        ev_moved,
        "my_work",
        "my_work",
        t_live,
        "task.moved",
    )
    .await;
    let d_legacy = insert_active_delivery(
        &pool,
        COMPANY_A,
        ev_legacy,
        "my_work",
        "my_work",
        t_legacy,
        "task.created",
    )
    .await;
    let d_project = insert_active_delivery(
        &pool,
        COMPANY_A,
        ev_project,
        "my_work",
        "my_work",
        project,
        "project.created",
    )
    .await;
    let d_whatsapp = insert_active_delivery(
        &pool,
        COMPANY_A,
        ev_whatsapp,
        "my_work",
        "my_work",
        Uuid::now_v7(),
        "whatsapp.message_received",
    )
    .await;
    let d_cross_company = insert_active_delivery(
        &pool,
        COMPANY_A,
        ev_foreign,
        "my_work",
        "my_work",
        foreign_task,
        "task.updated",
    )
    .await;
    let d_bad_title = insert_active_delivery(
        &pool,
        COMPANY_A,
        ev_bad_title,
        "my_work",
        "my_work",
        t_live,
        "task.updated",
    )
    .await;
    let d_unknown_version = insert_active_delivery(
        &pool,
        COMPANY_A,
        ev_unknown_version,
        "my_work",
        "my_work",
        t_live,
        "task.updated",
    )
    .await;
    let d_bad_shape = insert_active_delivery(
        &pool,
        COMPANY_A,
        ev_bad_shape,
        "my_work",
        "my_work",
        t_live,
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
    let delivery_before: i64 = sqlx::query_scalar("SELECT count(*) FROM event_delivery")
        .fetch_one(&pool)
        .await
        .unwrap();
    let receipt_before: i64 = sqlx::query_scalar("SELECT count(*) FROM event_receipt")
        .fetch_one(&pool)
        .await
        .unwrap();
    let projection_before: i64 = sqlx::query_scalar("SELECT count(*) FROM my_work_task_projection")
        .fetch_one(&pool)
        .await
        .unwrap();

    // 1. Malformed/nil lease fields and missing delivery are refused.
    let mut nil_token = d_created.clone();
    nil_token.lease_token = Uuid::nil();
    assert_eq!(
        leased_task_snapshot(&app, &nil_token.lease()).await,
        Err(ActionError::Invalid)
    );
    let mut nil_company = d_created.clone();
    nil_company.company_id = Uuid::nil();
    assert_eq!(
        leased_task_snapshot(&app, &nil_company.lease()).await,
        Err(ActionError::Invalid)
    );
    let mut missing = d_created.clone();
    missing.id = Uuid::now_v7();
    assert_eq!(
        leased_task_snapshot(&app, &missing.lease()).await,
        Err(ActionError::NotFound)
    );

    // 2. Genuine non-my_work subscriber and unsupported kinds are refused.
    assert_eq!(
        leased_task_snapshot(&app, &leads_lease).await,
        Err(ActionError::Denied)
    );
    assert_eq!(
        leased_task_snapshot(&app, &d_project.lease()).await,
        Err(ActionError::Denied)
    );
    assert_eq!(
        leased_task_snapshot(&app, &d_whatsapp.lease()).await,
        Err(ActionError::Denied)
    );

    // 3. Mismatched lease token -> Conflict; tampered caller lease fields or foreign company -> Denied.
    let mut bad_token = d_created.clone();
    bad_token.lease_token = Uuid::now_v7();
    assert_eq!(
        leased_task_snapshot(&app, &bad_token.lease()).await,
        Err(ActionError::Conflict)
    );
    let mut swapped_event = d_created.clone();
    swapped_event.event_id = ev_updated;
    assert_eq!(
        leased_task_snapshot(&app, &swapped_event.lease()).await,
        Err(ActionError::Denied)
    );
    let mut swapped_sub = d_created.clone();
    swapped_sub.subscriber = "leads".into();
    assert_eq!(
        leased_task_snapshot(&app, &swapped_sub.lease()).await,
        Err(ActionError::Denied)
    );
    let mut swapped_plugin = d_created.clone();
    swapped_plugin.plugin = "projects".into();
    assert_eq!(
        leased_task_snapshot(&app, &swapped_plugin.lease()).await,
        Err(ActionError::Denied)
    );
    let mut foreign_company = d_created.clone();
    foreign_company.company_id = COMPANY_B;
    assert_eq!(
        leased_task_snapshot(&app, &foreign_company.lease()).await,
        Err(ActionError::Denied)
    );
    assert_eq!(
        leased_task_snapshot(&app, &d_cross_company.lease()).await,
        Err(ActionError::Denied)
    );

    // 4. Expired, delivered, and quarantined leases are refused with Conflict (never Deleted).
    sqlx::query(
        "UPDATE event_delivery SET lease_expires_at = clock_timestamp() - interval '1 second' WHERE id = $1",
    )
    .bind(d_created.id)
    .execute(&pool)
    .await
    .unwrap();
    assert_eq!(
        leased_task_snapshot(&app, &d_created.lease()).await,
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
        leased_task_snapshot(&app, &d_created.lease()).await,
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
        leased_task_snapshot(&app, &d_created.lease()).await,
        Err(ActionError::Conflict)
    );

    // 5. `my_work/plugin.toml` listens to the three Projects task kinds: live and legacy leases
    //    resolve, malformed payloads are invalid, and a switched-off plugin is refused.
    assert_eq!(
        backbone_core::plugin::registry().unwrap()["my_work"]
            .events
            .listens,
        ["task.created", "task.updated", "task.moved"]
    );
    for d in [&d_updated, &d_moved, &d_legacy] {
        assert!(leased_task_snapshot(&app, &d.lease()).await.is_ok());
    }
    for d in [&d_bad_title, &d_unknown_version, &d_bad_shape] {
        assert_eq!(
            leased_task_snapshot(&app, &d.lease()).await,
            Err(ActionError::Invalid)
        );
    }

    // Stored malformed payloads decode fail-closed via core EventPayload::decode_for_company.
    {
        use backbone_core::actions::{EventPayload, EventPayloadError};
        let bad_title_raw = deliveries::read_leased_payload(&app, &d_bad_title.lease())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(
            EventPayload::decode_for_company("task.updated", t_live, COMPANY_A, &bad_title_raw),
            Err(EventPayloadError::InvalidShape)
        );
        let unknown_ver_raw = deliveries::read_leased_payload(&app, &d_unknown_version.lease())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(
            EventPayload::decode_for_company("task.updated", t_live, COMPANY_A, &unknown_ver_raw),
            Err(EventPayloadError::UnknownVersion(2))
        );
        let bad_shape_raw = deliveries::read_leased_payload(&app, &d_bad_shape.lease())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(
            EventPayload::decode_for_company("task.updated", t_live, COMPANY_A, &bad_shape_raw),
            Err(EventPayloadError::InvalidShape)
        );
    }
    for plugin in ["projects", "my_work"] {
        sqlx::query("UPDATE plugin_state SET enabled = false WHERE plugin = $1")
            .bind(plugin)
            .execute(&pool)
            .await
            .unwrap();
        assert_eq!(
            leased_task_snapshot(&app, &d_updated.lease()).await,
            Err(ActionError::PluginDisabled)
        );
        sqlx::query("UPDATE plugin_state SET enabled = true WHERE plugin = $1")
            .bind(plugin)
            .execute(&pool)
            .await
            .unwrap();
    }

    // Pure read performs zero writes.
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT count(*) FROM audit_entry")
            .fetch_one(&pool)
            .await
            .unwrap(),
        audit_before
    );
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT count(*) FROM event")
            .fetch_one(&pool)
            .await
            .unwrap(),
        event_before
    );
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT count(*) FROM event_delivery")
            .fetch_one(&pool)
            .await
            .unwrap(),
        delivery_before
    );
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT count(*) FROM event_receipt")
            .fetch_one(&pool)
            .await
            .unwrap(),
        receipt_before
    );
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT count(*) FROM my_work_task_projection")
            .fetch_one(&pool)
            .await
            .unwrap(),
        projection_before
    );
}

#[test]
fn leased_task_snapshot_resolves_live_and_legacy_decisions_rejects_mismatches_and_redacts_titles() {
    use backbone_core::actions::{EventPayload, EventPayloadError};
    use backbone_plugin_my_work::projection::{
        ProjectedTask, ProjectionState, ProjectionUpdate, RejectionReason, RemovedTask,
    };

    let task_id = task_uuid(950);
    let delivery_id = Uuid::now_v7();
    let event_id = Uuid::now_v7();
    let verified_event = LeasedEventReference {
        company_id: COMPANY_A,
        delivery_id,
        event_id,
        kind: "task.updated".into(),
        subject: task_id,
    };
    let live_payload = EventPayload::task_v1(COMPANY_A, 2).unwrap();

    // 1. Access, lease, plugin, and storage errors propagate and never turn into deletions.
    for make_err in [
        (|| ActionError::Denied) as fn() -> ActionError,
        || ActionError::Conflict,
        || ActionError::PluginDisabled,
        || ActionError::NotFound,
        || ActionError::Invalid,
        || ActionError::Storage,
    ] {
        assert_eq!(
            resolve_leased_task_snapshot_parts(&verified_event, live_payload, Err(make_err())),
            Err(make_err())
        );
    }

    // 2. Malformed, cross-company, mismatched-subject, and unsupported core event inputs are refused.
    let mut bad_kind = verified_event.clone();
    bad_kind.kind = "task.completed".into();
    assert_eq!(
        resolve_leased_task_snapshot_parts(&bad_kind, live_payload, Ok(None)),
        Err(ActionError::Denied)
    );
    let mut nil_subject = verified_event.clone();
    nil_subject.subject = Uuid::nil();
    assert_eq!(
        resolve_leased_task_snapshot_parts(&nil_subject, live_payload, Ok(None)),
        Err(ActionError::Invalid)
    );
    let mut nil_company = verified_event.clone();
    nil_company.company_id = Uuid::nil();
    assert_eq!(
        resolve_leased_task_snapshot_parts(&nil_company, EventPayload::Empty, Ok(None)),
        Err(ActionError::Invalid)
    );
    let foreign_payload = EventPayload::task_v1(COMPANY_B, 2).unwrap();
    assert_eq!(
        resolve_leased_task_snapshot_parts(&verified_event, foreign_payload, Ok(None)),
        Err(ActionError::Denied)
    );

    let base_ref = TaskReference {
        id: task_id,
        company_id: COMPANY_A,
        revision: 2,
        assignee: BOB,
        due_on: "2027-07-04".into(),
        status: Column::Doing,
    };

    let mut wrong_company_ref = base_ref.clone();
    wrong_company_ref.company_id = COMPANY_B;
    assert_eq!(
        resolve_leased_task_snapshot_parts(
            &verified_event,
            live_payload,
            Ok(Some(wrong_company_ref))
        ),
        Err(ActionError::Denied)
    );
    let mut wrong_task_ref = base_ref.clone();
    wrong_task_ref.id = task_uuid(951);
    assert_eq!(
        resolve_leased_task_snapshot_parts(&verified_event, live_payload, Ok(Some(wrong_task_ref))),
        Err(ActionError::Storage)
    );
    let mut nil_assignee_ref = base_ref.clone();
    nil_assignee_ref.assignee = Uuid::nil();
    assert_eq!(
        resolve_leased_task_snapshot_parts(
            &verified_event,
            live_payload,
            Ok(Some(nil_assignee_ref))
        ),
        Err(ActionError::Storage)
    );
    let mut zero_rev_ref = base_ref.clone();
    zero_rev_ref.revision = 0;
    assert_eq!(
        resolve_leased_task_snapshot_parts(&verified_event, live_payload, Ok(Some(zero_rev_ref))),
        Err(ActionError::Storage)
    );
    let mut bad_date_ref = base_ref.clone();
    bad_date_ref.due_on = "2027-02-30".into();
    assert_eq!(
        resolve_leased_task_snapshot_parts(&verified_event, live_payload, Ok(Some(bad_date_ref))),
        Err(ActionError::Invalid)
    );

    // 3. Live v1 payload: open upsert, coalesced advancement, done removal, deleted removal, and stale/duplicate rejection.
    let resolved_live = resolve_leased_task_snapshot_parts(
        &verified_event,
        live_payload,
        Ok(Some(base_ref.clone())),
    )
    .unwrap();
    assert_eq!(resolved_live.company_id(), COMPANY_A);
    assert_eq!(resolved_live.delivery_id(), delivery_id);
    assert_eq!(resolved_live.event_id(), event_id);
    assert_eq!(resolved_live.kind(), "task.updated");
    assert_eq!(resolved_live.task_id(), task_id);
    assert_eq!(resolved_live.payload(), live_payload);
    assert_eq!(
        resolved_live.current(),
        CurrentTaskState::Present(TaskSnapshot {
            company_id: COMPANY_A,
            task_id,
            assignee_id: BOB,
            due_on: Some(LocalDate::parse("2027-07-04").unwrap()),
            completed: false,
            revision: 2,
        })
    );

    let prev_rev_1 = ProjectionState::Active(ProjectedTask {
        company_id: COMPANY_A,
        task_id,
        assignee_id: ALICE,
        due_on: Some(LocalDate::parse("2027-07-01").unwrap()),
        revision: 1,
    });
    let live_decision = resolved_live.decide(Some(&prev_rev_1)).unwrap();
    assert_eq!(
        live_decision,
        ProjectionUpdate::Upsert(ProjectedTask {
            company_id: COMPANY_A,
            task_id,
            assignee_id: BOB,
            due_on: Some(LocalDate::parse("2027-07-04").unwrap()),
            revision: 2,
        })
    );

    // Coalesced live snapshot (event rev=2, live row rev=3) advances cleanly from rev=1 to rev=3.
    let mut coalesced_ref = base_ref.clone();
    coalesced_ref.revision = 3;
    let resolved_coalesced =
        resolve_leased_task_snapshot_parts(&verified_event, live_payload, Ok(Some(coalesced_ref)))
            .unwrap();
    assert_eq!(
        resolved_coalesced.decide(Some(&prev_rev_1)),
        Ok(ProjectionUpdate::Upsert(ProjectedTask {
            company_id: COMPANY_A,
            task_id,
            assignee_id: BOB,
            due_on: Some(LocalDate::parse("2027-07-04").unwrap()),
            revision: 3,
        }))
    );

    // Completed task (`Column::Done`) emits Remove at current revision.
    let mut done_ref = base_ref.clone();
    done_ref.status = Column::Done;
    done_ref.revision = 3;
    let resolved_done = resolve_leased_task_snapshot_parts(
        &verified_event,
        EventPayload::task_v1(COMPANY_A, 3).unwrap(),
        Ok(Some(done_ref)),
    )
    .unwrap();
    assert_eq!(
        resolved_done.decide(Some(&prev_rev_1)),
        Ok(ProjectionUpdate::Remove(RemovedTask {
            company_id: COMPANY_A,
            task_id,
            revision: 3,
        }))
    );

    // Deleted task (`Ok(None)`) under live v1 payload removes at event revision.
    let resolved_deleted = resolve_leased_task_snapshot_parts(
        &verified_event,
        EventPayload::task_v1(COMPANY_A, 4).unwrap(),
        Ok(None),
    )
    .unwrap();
    assert_eq!(resolved_deleted.current(), CurrentTaskState::Deleted);
    assert_eq!(
        resolved_deleted.decide(Some(&prev_rev_1)),
        Ok(ProjectionUpdate::Remove(RemovedTask {
            company_id: COMPANY_A,
            task_id,
            revision: 4,
        }))
    );

    // Stale and duplicate mismatches are rejected.
    let stale_snapshot = resolve_leased_task_snapshot_parts(
        &verified_event,
        EventPayload::task_v1(COMPANY_A, 3).unwrap(),
        Ok(Some(base_ref.clone())),
    )
    .unwrap();
    assert_eq!(
        stale_snapshot.decide(Some(&prev_rev_1)),
        Err(RejectionReason::StaleRevision)
    );
    let prev_rev_2 = live_decision.into_state();
    assert_eq!(
        resolved_live.decide(Some(&prev_rev_2)),
        Err(RejectionReason::DuplicateRevision)
    );
    let prev_rev_3 = ProjectionState::Removed(RemovedTask {
        company_id: COMPANY_A,
        task_id,
        revision: 3,
    });
    assert_eq!(
        resolved_live.decide(Some(&prev_rev_3)),
        Err(RejectionReason::StaleRevision)
    );

    let wrong_company_prev = ProjectionState::Active(ProjectedTask {
        company_id: COMPANY_B,
        task_id,
        assignee_id: ALICE,
        due_on: None,
        revision: 1,
    });
    assert_eq!(
        resolved_live.decide(Some(&wrong_company_prev)),
        Err(RejectionReason::CompanyMismatch)
    );
    let wrong_task_prev = ProjectionState::Active(ProjectedTask {
        company_id: COMPANY_A,
        task_id: task_uuid(952),
        assignee_id: ALICE,
        due_on: None,
        revision: 1,
    });
    assert_eq!(
        resolved_live.decide(Some(&wrong_task_prev)),
        Err(RejectionReason::TaskMismatch)
    );

    // 4. Legacy `{}` empty payload: accepts present open/done tasks via decide_reconciliation, refuses missing tasks and stale/duplicate revisions.
    let legacy_event = LeasedEventReference {
        company_id: COMPANY_A,
        delivery_id,
        event_id,
        kind: "task.created".into(),
        subject: task_id,
    };
    let resolved_legacy = resolve_leased_task_snapshot_parts(
        &legacy_event,
        EventPayload::Empty,
        Ok(Some(base_ref.clone())),
    )
    .unwrap();
    assert_eq!(
        resolved_legacy.decide(Some(&prev_rev_1)),
        Ok(ProjectionUpdate::Upsert(ProjectedTask {
            company_id: COMPANY_A,
            task_id,
            assignee_id: BOB,
            due_on: Some(LocalDate::parse("2027-07-04").unwrap()),
            revision: 2,
        }))
    );
    let mut legacy_done_ref = base_ref;
    legacy_done_ref.status = Column::Done;
    legacy_done_ref.revision = 3;
    let legacy_moved_event = LeasedEventReference {
        company_id: COMPANY_A,
        delivery_id,
        event_id,
        kind: "task.moved".into(),
        subject: task_id,
    };
    let resolved_legacy_done = resolve_leased_task_snapshot_parts(
        &legacy_moved_event,
        EventPayload::Empty,
        Ok(Some(legacy_done_ref)),
    )
    .unwrap();
    assert_eq!(
        resolved_legacy_done.decide(Some(&prev_rev_2)),
        Ok(ProjectionUpdate::Remove(RemovedTask {
            company_id: COMPANY_A,
            task_id,
            revision: 3,
        }))
    );
    assert_eq!(
        resolved_legacy.decide(Some(&prev_rev_2)),
        Err(RejectionReason::DuplicateRevision)
    );
    assert_eq!(
        resolved_legacy.decide(Some(&prev_rev_3)),
        Err(RejectionReason::StaleRevision)
    );
    let resolved_legacy_missing =
        resolve_leased_task_snapshot_parts(&legacy_event, EventPayload::Empty, Ok(None)).unwrap();
    assert_eq!(
        resolved_legacy_missing.decide(None),
        Err(RejectionReason::InvalidRevision)
    );

    // 5. Malformed stored JSON payloads fail closed via EventPayload::decode_for_company.
    let malformed = EventPayload::decode_for_company(
        "task.updated",
        task_id,
        COMPANY_A,
        &EventPayload::Empty.to_json_value().unwrap(),
    );
    assert_eq!(malformed, Ok(EventPayload::Empty));
    let mismatched_company_json = EventPayload::task_v1(COMPANY_B, 1)
        .unwrap()
        .to_json_value()
        .unwrap();
    assert_eq!(
        EventPayload::decode_for_company(
            "task.updated",
            task_id,
            COMPANY_A,
            &mismatched_company_json
        ),
        Err(EventPayloadError::InconsistentCompany)
    );

    // 6. Debug output carries no task titles, names, or secrets.
    let rendered = format!("{resolved_live:?} {live_decision:?}");
    for forbidden in ["Secret", "Alice", "Bob", "Foreign"] {
        assert!(!rendered.contains(forbidden), "leaked {forbidden}");
    }
}

#[path = "reconcile_visibility_tests.rs"]
mod reconcile_visibility_tests;

#[sqlx::test(migrations = false)]
async fn team_screen_names_recheck_managed_staff_before_reading(pool: PgPool) {
    fixture(&pool).await;
    grant(&pool, ALICE, "my_work.team", "all").await;
    let alice = ctx(&pool, &ALICE_HASH);
    let names = screen::names(&alice, vec![BOB, OUTSIDER, ALICE])
        .await
        .unwrap();
    assert_eq!(names.len(), 1);
    assert_eq!(names.get(&BOB).map(String::as_str), Some("Bob"));
    sqlx::query("UPDATE team SET archived=true")
        .execute(&pool)
        .await
        .unwrap();
    assert!(screen::names(&alice, vec![BOB]).await.unwrap().is_empty());
    assert!(matches!(
        screen::names(&ctx(&pool, &BOB_HASH), vec![ALICE]).await,
        Err(ActionError::Denied)
    ));
}
