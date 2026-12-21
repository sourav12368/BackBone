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

    // Output never carries titles or project names, and My Work event listeners stay unactivated.
    let rendered = format!("{page:?}");
    assert!(!rendered.contains("Secret"));
    assert!(
        backbone_core::plugin::registry().unwrap()["my_work"]
            .events
            .listens
            .is_empty()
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
