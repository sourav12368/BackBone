//! End-to-end integration tests for #143, #145, and #146 after #328 and #323.
//!
//! Exercises real public actions under deployed `app` grants (`deploy/init-app.sh`)
//! without seeding `my_work_task_projection` rows directly, enabling event
//! listeners, or adding screen/production changes.

use super::*;
use backbone_core::actions::{
    ActionError, Ctx,
    plugins::{Switch, Toggle},
    role_plugins::{RoleSwitch, SetForRole},
    roles::{Assign, AssignInput, Cell, Level, RoleInput, Save as RoleSave},
    run,
};
use backbone_plugin_my_work::actions::reconcile::ReconcileOutcome;
use backbone_plugin_projects::actions::{
    ProjectInput, Save as ProjectSave,
    board::{Column, Move, MoveInput},
    tasks::{TaskInput, TaskSave},
};
use std::collections::HashSet;

const ADMIN: Uuid = Uuid::from_u128(0x17);
const RECONCILER: Uuid = Uuid::from_u128(0x18);
const FOREIGN_ADMIN: Uuid = Uuid::from_u128(0x22);
const FOREIGN_RECONCILER: Uuid = Uuid::from_u128(0x23);

static CAROL_HASH: [u8; 32] = [0x14; 32];
static PEER_STAFF_HASH: [u8; 32] = [0x16; 32];
static ADMIN_HASH: [u8; 32] = [0x17; 32];
static RECONCILER_HASH: [u8; 32] = [0x18; 32];
static FOREIGN_ADMIN_HASH: [u8; 32] = [0x22; 32];
static FOREIGN_RECONCILER_HASH: [u8; 32] = [0x23; 32];

async fn insert_person_with_session(
    pool: &PgPool,
    company_id: Uuid,
    created_by: Uuid,
    id: Uuid,
    name: &str,
    email: &str,
) {
    sqlx::query(
        "INSERT INTO person (id, company_id, created_by, name, email, status)
         VALUES ($1, $2, $3, $4, $5, 'active')",
    )
    .bind(id)
    .bind(company_id)
    .bind(created_by)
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

async fn insert_superadmin_role(pool: &PgPool, person_id: Uuid) {
    let role_id = Uuid::now_v7();
    sqlx::query("INSERT INTO role (id, created_by, name, superadmin) VALUES ($1, $2, $3, true)")
        .bind(role_id)
        .bind(person_id)
        .bind(format!("SuperAdmin-{person_id}"))
        .execute(pool)
        .await
        .unwrap();
    sqlx::query(
        "INSERT INTO person_role (id, created_by, person_id, role_id) VALUES ($1, $2, $2, $3)",
    )
    .bind(Uuid::now_v7())
    .bind(person_id)
    .bind(role_id)
    .execute(pool)
    .await
    .unwrap();
}

fn cell(capability: &str, level: Level) -> Cell {
    Cell {
        capability: capability.to_owned(),
        level,
    }
}

async fn create_and_assign_role(
    admin: &Ctx<'_>,
    person: Uuid,
    name: &str,
    grid: Vec<Cell>,
) -> Uuid {
    let role_id = run::<RoleSave>(
        admin,
        RoleInput {
            id: None,
            name: name.to_owned(),
            grid,
        },
    )
    .await
    .unwrap();
    run::<Assign>(
        admin,
        AssignInput {
            person,
            role: role_id,
            assigned: true,
        },
    )
    .await
    .unwrap();
    role_id
}

async fn create_project_action(actor: &Ctx<'_>, name: &str, members: Vec<Uuid>) -> Uuid {
    run::<ProjectSave>(
        actor,
        ProjectInput {
            id: None,
            name: name.to_owned(),
            starts_on: None,
            ends_on: None,
            members,
        },
    )
    .await
    .unwrap()
}

async fn create_task_action(
    actor: &Ctx<'_>,
    project: Uuid,
    title: &str,
    assignee: Uuid,
    due_on: &str,
) -> Uuid {
    run::<TaskSave>(
        actor,
        TaskInput {
            id: None,
            project,
            title: title.to_owned(),
            assignee,
            due_on: due_on.to_owned(),
        },
    )
    .await
    .unwrap()
}

async fn update_task_action(
    actor: &Ctx<'_>,
    id: Uuid,
    project: Uuid,
    title: &str,
    assignee: Uuid,
    due_on: &str,
) {
    let saved = run::<TaskSave>(
        actor,
        TaskInput {
            id: Some(id),
            project,
            title: title.to_owned(),
            assignee,
            due_on: due_on.to_owned(),
        },
    )
    .await
    .unwrap();
    assert_eq!(saved, id);
}

async fn move_task_action(actor: &Ctx<'_>, task: Uuid, to: Column) {
    let moved = run::<Move>(actor, MoveInput { task, to }).await.unwrap();
    assert_eq!(moved, to);
}

async fn reconcile_all_pages(
    reconciler: &Ctx<'_>,
    limit: Option<usize>,
) -> (Vec<ReconcileOutcome>, Vec<ReconcileConflict>, usize) {
    let mut applied = Vec::new();
    let mut conflicts = Vec::new();
    let mut after = None;
    let mut pages = 0;

    loop {
        let page = reconcile_page(reconciler, ReconciliationQuery { after, limit })
            .await
            .unwrap();
        pages += 1;
        applied.extend(page.applied);
        conflicts.extend(page.conflicts);
        match page.next_after {
            Some(cursor) => after = Some(cursor),
            None => break,
        }
    }

    (applied, conflicts, pages)
}

async fn collect_team_groups(
    caller: &Ctx<'_>,
    limit: Option<usize>,
) -> (Vec<Uuid>, Vec<Uuid>, Vec<Uuid>, Vec<Uuid>, usize) {
    let mut overdue = Vec::new();
    let mut today = Vec::new();
    let mut this_week = Vec::new();
    let mut this_month = Vec::new();
    let mut after = None;
    let mut pages = 0;

    loop {
        let page = team_task_groups(caller, TeamTaskQuery { after, limit })
            .await
            .unwrap();
        pages += 1;
        overdue.extend(page.groups.overdue.iter().map(|t| t.id));
        today.extend(page.groups.today.iter().map(|t| t.id));
        this_week.extend(page.groups.this_week.iter().map(|t| t.id));
        this_month.extend(page.groups.this_month.iter().map(|t| t.id));
        match page.next_after {
            Some(cursor) => after = Some(cursor),
            None => break,
        }
    }

    (overdue, today, this_week, this_month, pages)
}

async fn reconcile_audit_count(pool: &PgPool) -> i64 {
    sqlx::query_scalar("SELECT count(*) FROM audit_entry WHERE action = 'my_work.task_reconcile'")
        .fetch_one(pool)
        .await
        .unwrap()
}

async fn reconcile_audit_subjects(pool: &PgPool) -> Vec<Uuid> {
    sqlx::query_scalar(
        "SELECT subject FROM audit_entry WHERE action = 'my_work.task_reconcile' ORDER BY created_at ASC, id ASC",
    )
    .fetch_all(pool)
    .await
    .unwrap()
}

async fn setup_company_a_roster(pool: &PgPool) {
    fixture(pool).await;
    insert_company_a_person(pool, CAROL, "Carol", "carol@example.invalid").await;
    insert_company_a_person(pool, PEER_MGR, "PeerMgr", "peermgr@example.invalid").await;
    insert_company_a_person(pool, PEER_STAFF, "PeerStaff", "peerstaff@example.invalid").await;
    insert_company_a_person(pool, ADMIN, "Admin", "admin@example.invalid").await;
    insert_company_a_person(pool, RECONCILER, "Reconciler", "reconciler@example.invalid").await;
    insert_superadmin_role(pool, ADMIN).await;

    // Alice manages Team 1 (Alice, Bob, Carol) and is a non-managing member of
    // Team 2 managed by PeerMgr (Alice, PeerMgr, PeerStaff).
    sqlx::query(
        "INSERT INTO team_member (id, created_by, team_id, person_id)
         VALUES (gen_random_uuid(), $1, $2, $3)",
    )
    .bind(ALICE)
    .bind(Uuid::from_u128(0xb1))
    .bind(CAROL)
    .execute(pool)
    .await
    .unwrap();
    insert_team(
        pool,
        Uuid::from_u128(0xb2),
        PEER_MGR,
        "PeerCrew",
        &[ALICE, PEER_MGR, PEER_STAFF],
    )
    .await;
}

#[sqlx::test(migrations = false)]
async fn e2e_public_actions_reconcile_orders_one_day_overdue_for_manager_vs_peer_without_duplicate_audits(
    pool: PgPool,
) {
    setup_company_a_roster(&pool).await;

    let today_str = pg_tz_today(&pool, "Europe/London").await;
    let today = LocalDate::parse(&today_str).unwrap();
    let week_start = today.weekday();
    sqlx::query("UPDATE company SET timezone = 'Europe/London', week_start = $1 WHERE id = $2")
        .bind(i32::from(week_start))
        .bind(COMPANY_A)
        .execute(&pool)
        .await
        .unwrap();

    let windows = DateWindows::parse(&today_str, week_start).unwrap();
    let yesterday_str = pg_date_offset(&pool, &today_str, -1).await;
    let week_end_str = windows.week_ends_on().unwrap().to_string();
    let week_plus_one_str = pg_date_offset(&pool, &week_end_str, 1).await;
    let next_month_str = pg_date_offset(&pool, &windows.month_ends_on().to_string(), 1).await;
    let has_post_week_month_days = windows.week_ends_on().unwrap() < windows.month_ends_on();

    let app = as_app(&pool).await;
    let app_admin = ctx(&app, &ADMIN_HASH);
    let app_reconciler = ctx(&app, &RECONCILER_HASH);
    let app_alice = ctx(&app, &ALICE_HASH);
    let app_bob = ctx(&app, &BOB_HASH);
    let app_carol = ctx(&app, &CAROL_HASH);
    let app_peer_mgr = ctx(&app, &PEER_MGR_HASH);
    let app_outsider = ctx(&app, &OUTSIDER_HASH);

    // Issue every non-admin grant through public role actions under deployed `app` grants.
    create_and_assign_role(
        &app_admin,
        RECONCILER,
        "ReconcilerRole",
        vec![
            cell("my_work.view", Level::All),
            cell("projects.view", Level::All),
        ],
    )
    .await;
    create_and_assign_role(
        &app_admin,
        ALICE,
        "ManagerRole",
        vec![
            cell("my_work.view", Level::Own),
            cell("my_work.team", Level::All),
            cell("projects.view", Level::All),
            cell("projects.edit", Level::All),
        ],
    )
    .await;
    create_and_assign_role(
        &app_admin,
        BOB,
        "PeerWithAllTeamCap",
        vec![
            cell("my_work.view", Level::Own),
            cell("my_work.team", Level::All),
            cell("projects.view", Level::All),
            cell("projects.edit", Level::Own),
        ],
    )
    .await;
    create_and_assign_role(
        &app_admin,
        CAROL,
        "CarolRole",
        vec![
            cell("my_work.view", Level::Own),
            cell("projects.view", Level::Own),
        ],
    )
    .await;
    create_and_assign_role(
        &app_admin,
        PEER_MGR,
        "PeerManagerRole",
        vec![
            cell("my_work.view", Level::Own),
            cell("my_work.team", Level::Team),
            cell("projects.view", Level::All),
            cell("projects.edit", Level::Team),
        ],
    )
    .await;
    create_and_assign_role(
        &app_admin,
        PEER_STAFF,
        "PeerStaffRole",
        vec![
            cell("my_work.view", Level::Own),
            cell("projects.view", Level::Own),
        ],
    )
    .await;

    // Create projects and tasks solely through public Projects actions.
    let shared_project = create_project_action(
        &app_alice,
        "Secret Alpha",
        vec![BOB, CAROL, PEER_STAFF, OUTSIDER],
    )
    .await;
    let bob_only_project = create_project_action(&app_bob, "Secret Bob Solo", vec![]).await;
    let peer_project =
        create_project_action(&app_peer_mgr, "Secret Peer Crew", vec![PEER_STAFF, ALICE]).await;

    let t_bob_yesterday = create_task_action(
        &app_alice,
        shared_project,
        "Secret Bob One-Day Overdue",
        BOB,
        &yesterday_str,
    )
    .await;
    move_task_action(&app_bob, t_bob_yesterday, Column::Doing).await;

    let t_bob_today = create_task_action(
        &app_bob,
        bob_only_project,
        "Secret Bob Today",
        BOB,
        &today_str,
    )
    .await;
    let t_bob_week = create_task_action(
        &app_alice,
        shared_project,
        "Secret Bob Week End",
        BOB,
        &week_end_str,
    )
    .await;
    let t_bob_month = if has_post_week_month_days {
        Some(
            create_task_action(
                &app_alice,
                shared_project,
                "Secret Bob Month",
                BOB,
                &week_plus_one_str,
            )
            .await,
        )
    } else {
        None
    };
    let t_bob_later = create_task_action(
        &app_alice,
        shared_project,
        "Secret Bob Later",
        BOB,
        &next_month_str,
    )
    .await;
    let t_bob_pre_done = create_task_action(
        &app_alice,
        shared_project,
        "Secret Bob Pre Done",
        BOB,
        &yesterday_str,
    )
    .await;
    move_task_action(&app_bob, t_bob_pre_done, Column::Done).await;

    let t_carol_today = create_task_action(
        &app_alice,
        shared_project,
        "Secret Carol Today",
        CAROL,
        &today_str,
    )
    .await;
    let t_alice_yesterday = create_task_action(
        &app_peer_mgr,
        peer_project,
        "Secret Alice Overdue",
        ALICE,
        &yesterday_str,
    )
    .await;
    let t_peer_yesterday = create_task_action(
        &app_peer_mgr,
        peer_project,
        "Secret Peer Overdue",
        PEER_STAFF,
        &yesterday_str,
    )
    .await;
    let t_outsider_yesterday = create_task_action(
        &app_alice,
        shared_project,
        "Secret Outsider Overdue",
        OUTSIDER,
        &yesterday_str,
    )
    .await;

    // Never seeded directly: projection is empty and queries return empty groups before reconcile_page.
    let initial_proj_count: i64 =
        sqlx::query_scalar("SELECT count(*) FROM my_work_task_projection")
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(initial_proj_count, 0);
    assert_eq!(
        personal_task_groups(&app_bob, PersonalTaskQuery::default())
            .await
            .unwrap()
            .groups,
        PersonalTaskGroups::default()
    );
    assert_eq!(
        team_task_groups(&app_alice, TeamTaskQuery::default())
            .await
            .unwrap()
            .groups,
        TeamTaskGroups::default()
    );
    assert_eq!(reconcile_audit_count(&pool).await, 0);

    // Reconcile across multiple pages via reconcile_page.
    let (applied, conflicts, pages) = reconcile_all_pages(&app_reconciler, Some(3)).await;
    assert!(pages >= 3);
    assert!(conflicts.is_empty());

    let mut expected_count = 9usize;
    if t_bob_month.is_some() {
        expected_count += 1;
    }
    assert_eq!(applied.len(), expected_count);
    assert!(applied.contains(&ReconcileOutcome::Upserted {
        task_id: t_bob_yesterday,
        revision: 2,
    }));
    assert!(applied.contains(&ReconcileOutcome::Removed {
        task_id: t_bob_pre_done,
        revision: 2,
    }));

    // Exactly one reconcile audit per task, and zero new audits on immediate replay.
    assert_eq!(reconcile_audit_count(&pool).await, expected_count as i64);
    let subjects = reconcile_audit_subjects(&pool).await;
    let unique_subjects: HashSet<Uuid> = subjects.iter().copied().collect();
    assert_eq!(subjects.len(), unique_subjects.len());

    let (replay_applied, replay_conflicts, _) = reconcile_all_pages(&app_reconciler, Some(3)).await;
    assert!(replay_applied.is_empty());
    assert_eq!(replay_conflicts.len(), expected_count);
    assert_eq!(reconcile_audit_count(&pool).await, expected_count as i64);

    // Personal My Work: Bob sees one-day overdue first, then today, this_week, this_month.
    let bob_groups = personal_task_groups(&app_bob, PersonalTaskQuery::default())
        .await
        .unwrap();
    assert_eq!(bob_groups.windows, windows);
    assert_eq!(bob_groups.next_after, None);
    assert_eq!(
        bob_groups
            .groups
            .overdue
            .iter()
            .map(|t| t.id)
            .collect::<Vec<_>>(),
        vec![t_bob_yesterday]
    );
    assert_eq!(
        bob_groups
            .groups
            .today
            .iter()
            .map(|t| t.id)
            .collect::<Vec<_>>(),
        vec![t_bob_today]
    );
    assert_eq!(
        bob_groups
            .groups
            .this_week
            .iter()
            .map(|t| t.id)
            .collect::<Vec<_>>(),
        vec![t_bob_week]
    );
    let expected_month = t_bob_month.into_iter().collect::<Vec<_>>();
    assert_eq!(
        bob_groups
            .groups
            .this_month
            .iter()
            .map(|t| t.id)
            .collect::<Vec<_>>(),
        expected_month
    );
    assert!(!format!("{bob_groups:?}").contains("Secret"));
    assert!(!format!("{bob_groups:?}").contains("Bob"));

    let bob_flat = personal_tasks(&app_bob, PersonalTaskQuery::default())
        .await
        .unwrap();
    assert_eq!(bob_flat.items[0].id, t_bob_yesterday);
    assert!(!bob_flat.items.iter().any(|t| t.id == t_bob_pre_done));
    assert!(bob_flat.items.iter().any(|t| t.id == t_bob_later));

    let carol_groups = personal_task_groups(&app_carol, PersonalTaskQuery::default())
        .await
        .unwrap();
    assert_eq!(
        carol_groups
            .groups
            .today
            .iter()
            .map(|t| t.id)
            .collect::<Vec<_>>(),
        vec![t_carol_today]
    );

    // Actual manager Alice (Team 1) sees Team 1 tasks paginated across pages, with
    // one-day overdue at top; never self, PeerStaff (Team 2 peer), Outsider, or done/later tasks.
    let audit_before_reads: i64 = sqlx::query_scalar("SELECT count(*) FROM audit_entry")
        .fetch_one(&pool)
        .await
        .unwrap();
    let event_before_reads: i64 = sqlx::query_scalar("SELECT count(*) FROM event")
        .fetch_one(&pool)
        .await
        .unwrap();

    let (alice_overdue, alice_today, alice_week, alice_month, team_pages) =
        collect_team_groups(&app_alice, Some(2)).await;
    assert!(team_pages >= 2);
    assert_eq!(alice_overdue, vec![t_bob_yesterday]);
    let mut expected_alice_today = vec![t_bob_today, t_carol_today];
    expected_alice_today.sort();
    assert_eq!(alice_today, expected_alice_today);
    assert_eq!(alice_week, vec![t_bob_week]);
    assert_eq!(alice_month, expected_month);

    let alice_team_flat = team_tasks(&app_alice, TeamTaskQuery::default())
        .await
        .unwrap();
    assert_eq!(alice_team_flat.items[0].id, t_bob_yesterday);
    assert!(!alice_team_flat.items.iter().any(|t| {
        [
            t_alice_yesterday,
            t_peer_yesterday,
            t_outsider_yesterday,
            t_bob_pre_done,
        ]
        .contains(&t.id)
    }));
    assert!(!format!("{alice_team_flat:?}").contains("Secret"));

    // Peer Bob (even with `my_work.team = all` and `projects.view = all`) sees zero team tasks.
    let bob_team_groups = team_task_groups(&app_bob, TeamTaskQuery::default())
        .await
        .unwrap();
    assert_eq!(bob_team_groups.groups, TeamTaskGroups::default());

    // PeerMgr (actual manager of Team 2: Alice + PeerStaff) sees Team 2 one-day overdue tasks only.
    let peer_mgr_groups = team_task_groups(&app_peer_mgr, TeamTaskQuery::default())
        .await
        .unwrap();
    let mut expected_peer_mgr_overdue = vec![t_alice_yesterday, t_peer_yesterday];
    expected_peer_mgr_overdue.sort();
    assert_eq!(
        peer_mgr_groups
            .groups
            .overdue
            .iter()
            .map(|t| t.id)
            .collect::<Vec<_>>(),
        expected_peer_mgr_overdue
    );
    assert!(peer_mgr_groups.groups.today.is_empty());
    assert!(peer_mgr_groups.groups.this_week.is_empty());
    assert!(peer_mgr_groups.groups.this_month.is_empty());

    // Ungranted Outsider is refused on both personal and team queries.
    assert_eq!(
        personal_task_groups(&app_outsider, PersonalTaskQuery::default()).await,
        Err(ActionError::Denied)
    );
    assert_eq!(
        team_task_groups(&app_outsider, TeamTaskQuery::default()).await,
        Err(ActionError::Denied)
    );

    // Pure reads write zero audit or event rows and never activate my_work listeners.
    let audit_after_reads: i64 = sqlx::query_scalar("SELECT count(*) FROM audit_entry")
        .fetch_one(&pool)
        .await
        .unwrap();
    let event_after_reads: i64 = sqlx::query_scalar("SELECT count(*) FROM event")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(audit_after_reads, audit_before_reads);
    assert_eq!(event_after_reads, event_before_reads);
    assert_eq!(
        backbone_core::plugin::registry().unwrap()["my_work"]
            .events
            .listens,
        ["task.created", "task.updated", "task.moved"]
    );
}

#[sqlx::test(migrations = false)]
async fn e2e_reassignment_and_completion_hide_stale_results_before_and_after_replay_without_duplicate_audits(
    pool: PgPool,
) {
    setup_company_a_roster(&pool).await;

    let today_str = pg_tz_today(&pool, "Atlantic/Azores").await;
    let today = LocalDate::parse(&today_str).unwrap();
    sqlx::query("UPDATE company SET timezone = 'Atlantic/Azores', week_start = $1 WHERE id = $2")
        .bind(i32::from(today.weekday()))
        .bind(COMPANY_A)
        .execute(&pool)
        .await
        .unwrap();
    let older_overdue_str = pg_date_offset(&pool, &today_str, -3).await;
    let yesterday_str = pg_date_offset(&pool, &today_str, -1).await;

    let app = as_app(&pool).await;
    let app_admin = ctx(&app, &ADMIN_HASH);
    let app_reconciler = ctx(&app, &RECONCILER_HASH);
    let app_alice = ctx(&app, &ALICE_HASH);
    let app_bob = ctx(&app, &BOB_HASH);
    let app_carol = ctx(&app, &CAROL_HASH);
    let app_peer_mgr = ctx(&app, &PEER_MGR_HASH);
    let app_peer_staff = ctx(&app, &PEER_STAFF_HASH);

    create_and_assign_role(
        &app_admin,
        RECONCILER,
        "ReconcilerRole",
        vec![
            cell("my_work.view", Level::All),
            cell("projects.view", Level::All),
        ],
    )
    .await;
    create_and_assign_role(
        &app_admin,
        ALICE,
        "ManagerRole",
        vec![
            cell("my_work.view", Level::Own),
            cell("my_work.team", Level::Team),
            cell("projects.view", Level::All),
            cell("projects.edit", Level::All),
        ],
    )
    .await;
    create_and_assign_role(
        &app_admin,
        BOB,
        "BobRole",
        vec![
            cell("my_work.view", Level::Own),
            cell("projects.view", Level::Own),
            cell("projects.edit", Level::Own),
        ],
    )
    .await;
    create_and_assign_role(
        &app_admin,
        CAROL,
        "CarolRole",
        vec![
            cell("my_work.view", Level::Own),
            cell("projects.view", Level::Own),
        ],
    )
    .await;
    create_and_assign_role(
        &app_admin,
        PEER_MGR,
        "PeerManagerRole",
        vec![
            cell("my_work.view", Level::Own),
            cell("my_work.team", Level::Team),
            cell("projects.view", Level::All),
        ],
    )
    .await;
    create_and_assign_role(
        &app_admin,
        PEER_STAFF,
        "PeerStaffRole",
        vec![
            cell("my_work.view", Level::Own),
            cell("projects.view", Level::Own),
        ],
    )
    .await;

    let project_id =
        create_project_action(&app_alice, "Secret Lifecycle", vec![BOB, CAROL, PEER_STAFF]).await;

    let t_older_overdue = create_task_action(
        &app_alice,
        project_id,
        "Secret Older Overdue",
        BOB,
        &older_overdue_str,
    )
    .await;
    let t_to_carol = create_task_action(
        &app_alice,
        project_id,
        "Secret Reassign Carol",
        BOB,
        &yesterday_str,
    )
    .await;
    let t_to_peer = create_task_action(
        &app_alice,
        project_id,
        "Secret Reassign Peer",
        BOB,
        &yesterday_str,
    )
    .await;
    let t_to_done = create_task_action(
        &app_alice,
        project_id,
        "Secret Complete",
        BOB,
        &yesterday_str,
    )
    .await;
    let t_stay =
        create_task_action(&app_alice, project_id, "Secret Stay Today", BOB, &today_str).await;

    let (initial_applied, initial_conflicts, _) =
        reconcile_all_pages(&app_reconciler, Some(2)).await;
    assert_eq!(initial_applied.len(), 5);
    assert!(initial_conflicts.is_empty());
    assert_eq!(reconcile_audit_count(&pool).await, 5);

    let mut initial_yesterday = vec![t_to_carol, t_to_peer, t_to_done];
    initial_yesterday.sort();
    let mut expected_initial_overdue = vec![t_older_overdue];
    expected_initial_overdue.extend(initial_yesterday);

    let bob_before = personal_task_groups(&app_bob, PersonalTaskQuery::default())
        .await
        .unwrap();
    assert_eq!(
        bob_before
            .groups
            .overdue
            .iter()
            .map(|t| t.id)
            .collect::<Vec<_>>(),
        expected_initial_overdue
    );
    assert_eq!(
        bob_before
            .groups
            .today
            .iter()
            .map(|t| t.id)
            .collect::<Vec<_>>(),
        vec![t_stay]
    );

    let alice_before = team_task_groups(&app_alice, TeamTaskQuery::default())
        .await
        .unwrap();
    assert_eq!(
        alice_before
            .groups
            .overdue
            .iter()
            .map(|t| t.id)
            .collect::<Vec<_>>(),
        expected_initial_overdue
    );

    // Reassign two tasks (one to managed Carol, one to unmanaged PeerStaff) and complete one.
    update_task_action(
        &app_alice,
        t_to_carol,
        project_id,
        "Secret Reassign Carol",
        CAROL,
        &yesterday_str,
    )
    .await;
    update_task_action(
        &app_alice,
        t_to_peer,
        project_id,
        "Secret Reassign Peer",
        PEER_STAFF,
        &yesterday_str,
    )
    .await;
    move_task_action(&app_bob, t_to_done, Column::Done).await;

    // BEFORE replay: stale projection rows are hidden from previous assignee, new assignees, and managers.
    let bob_stale = personal_task_groups(&app_bob, PersonalTaskQuery::default())
        .await
        .unwrap();
    assert_eq!(
        bob_stale
            .groups
            .overdue
            .iter()
            .map(|t| t.id)
            .collect::<Vec<_>>(),
        vec![t_older_overdue]
    );
    assert_eq!(
        bob_stale
            .groups
            .today
            .iter()
            .map(|t| t.id)
            .collect::<Vec<_>>(),
        vec![t_stay]
    );

    assert_eq!(
        personal_task_groups(&app_carol, PersonalTaskQuery::default())
            .await
            .unwrap()
            .groups,
        PersonalTaskGroups::default()
    );
    assert_eq!(
        personal_task_groups(&app_peer_staff, PersonalTaskQuery::default())
            .await
            .unwrap()
            .groups,
        PersonalTaskGroups::default()
    );

    let alice_stale = team_task_groups(&app_alice, TeamTaskQuery::default())
        .await
        .unwrap();
    assert_eq!(
        alice_stale
            .groups
            .overdue
            .iter()
            .map(|t| t.id)
            .collect::<Vec<_>>(),
        vec![t_older_overdue]
    );
    assert_eq!(
        alice_stale
            .groups
            .today
            .iter()
            .map(|t| t.id)
            .collect::<Vec<_>>(),
        vec![t_stay]
    );
    assert_eq!(
        team_task_groups(&app_peer_mgr, TeamTaskQuery::default())
            .await
            .unwrap()
            .groups,
        TeamTaskGroups::default()
    );

    // Replay reconcile_page: only the 3 mutated tasks apply, unchanged tasks conflict with 0 duplicate audits.
    let (replay_applied, replay_conflicts, _) = reconcile_all_pages(&app_reconciler, Some(2)).await;
    assert_eq!(replay_applied.len(), 3);
    assert!(replay_applied.contains(&ReconcileOutcome::Upserted {
        task_id: t_to_carol,
        revision: 2,
    }));
    assert!(replay_applied.contains(&ReconcileOutcome::Upserted {
        task_id: t_to_peer,
        revision: 2,
    }));
    assert!(replay_applied.contains(&ReconcileOutcome::Removed {
        task_id: t_to_done,
        revision: 2,
    }));
    assert_eq!(
        replay_conflicts,
        vec![
            ReconcileConflict {
                task_id: t_older_overdue,
                revision: 1,
            },
            ReconcileConflict {
                task_id: t_stay,
                revision: 1,
            },
        ]
    );
    assert_eq!(reconcile_audit_count(&pool).await, 8);

    // Idempotent second replay writes zero audits.
    let (second_applied, second_conflicts, _) = reconcile_all_pages(&app_reconciler, Some(2)).await;
    assert!(second_applied.is_empty());
    assert_eq!(second_conflicts.len(), 5);
    assert_eq!(reconcile_audit_count(&pool).await, 8);

    // AFTER replay: new assignees and their actual managers see updated live state; completed and
    // unmanaged tasks remain hidden from Bob and Alice.
    let bob_after = personal_task_groups(&app_bob, PersonalTaskQuery::default())
        .await
        .unwrap();
    assert_eq!(
        bob_after
            .groups
            .overdue
            .iter()
            .map(|t| t.id)
            .collect::<Vec<_>>(),
        vec![t_older_overdue]
    );
    assert_eq!(
        bob_after
            .groups
            .today
            .iter()
            .map(|t| t.id)
            .collect::<Vec<_>>(),
        vec![t_stay]
    );

    let carol_after = personal_task_groups(&app_carol, PersonalTaskQuery::default())
        .await
        .unwrap();
    assert_eq!(
        carol_after
            .groups
            .overdue
            .iter()
            .map(|t| t.id)
            .collect::<Vec<_>>(),
        vec![t_to_carol]
    );

    let peer_staff_after = personal_task_groups(&app_peer_staff, PersonalTaskQuery::default())
        .await
        .unwrap();
    assert_eq!(
        peer_staff_after
            .groups
            .overdue
            .iter()
            .map(|t| t.id)
            .collect::<Vec<_>>(),
        vec![t_to_peer]
    );

    let alice_after = team_task_groups(&app_alice, TeamTaskQuery::default())
        .await
        .unwrap();
    assert_eq!(
        alice_after
            .groups
            .overdue
            .iter()
            .map(|t| t.id)
            .collect::<Vec<_>>(),
        vec![t_older_overdue, t_to_carol]
    );
    assert_eq!(
        alice_after
            .groups
            .today
            .iter()
            .map(|t| t.id)
            .collect::<Vec<_>>(),
        vec![t_stay]
    );

    let peer_mgr_after = team_task_groups(&app_peer_mgr, TeamTaskQuery::default())
        .await
        .unwrap();
    assert_eq!(
        peer_mgr_after
            .groups
            .overdue
            .iter()
            .map(|t| t.id)
            .collect::<Vec<_>>(),
        vec![t_to_peer]
    );
}

#[sqlx::test(migrations = false)]
async fn e2e_revocation_scope_narrowing_plugin_toggle_and_company_isolation_under_deployed_grants(
    pool: PgPool,
) {
    setup_company_a_roster(&pool).await;

    sqlx::raw_sql(
        r#"
        DROP INDEX company_single_install;
        INSERT INTO company (id, created_by, name, timezone, currency, week_start, country)
        VALUES ('00000000-0000-0000-0000-0000000000a2', '00000000-0000-0000-0000-000000000011', 'Two', 'UTC', 'GBP', 1, 'GB');
        "#,
    )
    .execute(&pool)
    .await
    .unwrap();
    insert_person_with_session(
        &pool,
        COMPANY_B,
        ADMIN,
        FOREIGN_ADMIN,
        "ForeignAdmin",
        "fadmin@example.invalid",
    )
    .await;
    insert_person_with_session(
        &pool,
        COMPANY_B,
        ADMIN,
        FOREIGN_RECONCILER,
        "ForeignReconciler",
        "freconciler@example.invalid",
    )
    .await;
    insert_person_with_session(
        &pool,
        COMPANY_B,
        ADMIN,
        FOREIGN,
        "ForeignStaff",
        "foreign@example.invalid",
    )
    .await;
    insert_superadmin_role(&pool, FOREIGN_ADMIN).await;

    let today_str = pg_tz_today(&pool, "UTC").await;
    let today = LocalDate::parse(&today_str).unwrap();
    sqlx::query("UPDATE company SET timezone = 'UTC', week_start = $1 WHERE id = $2")
        .bind(i32::from(today.weekday()))
        .bind(COMPANY_A)
        .execute(&pool)
        .await
        .unwrap();
    let yesterday_str = pg_date_offset(&pool, &today_str, -1).await;

    let app = as_app(&pool).await;
    let app_admin = ctx(&app, &ADMIN_HASH);
    let app_reconciler = ctx(&app, &RECONCILER_HASH);
    let app_alice = ctx(&app, &ALICE_HASH);
    let app_bob = ctx(&app, &BOB_HASH);
    let app_foreign_admin = ctx(&app, &FOREIGN_ADMIN_HASH);
    let app_foreign_reconciler = ctx(&app, &FOREIGN_RECONCILER_HASH);
    let app_foreign = ctx(&app, &FOREIGN_HASH);

    let reconciler_role = create_and_assign_role(
        &app_admin,
        RECONCILER,
        "ReconcilerRole",
        vec![
            cell("my_work.view", Level::All),
            cell("projects.view", Level::All),
        ],
    )
    .await;
    let alice_role = create_and_assign_role(
        &app_admin,
        ALICE,
        "ManagerRole",
        vec![
            cell("my_work.view", Level::Own),
            cell("my_work.team", Level::Team),
            cell("projects.view", Level::All),
            cell("projects.edit", Level::All),
        ],
    )
    .await;
    let bob_role = create_and_assign_role(
        &app_admin,
        BOB,
        "BobRole",
        vec![
            cell("my_work.view", Level::Own),
            cell("projects.view", Level::Own),
            cell("projects.edit", Level::Own),
        ],
    )
    .await;

    create_and_assign_role(
        &app_foreign_admin,
        FOREIGN_RECONCILER,
        "ForeignReconcilerRole",
        vec![
            cell("my_work.view", Level::All),
            cell("projects.view", Level::All),
        ],
    )
    .await;
    create_and_assign_role(
        &app_foreign_admin,
        FOREIGN,
        "ForeignStaffRole",
        vec![
            cell("my_work.view", Level::Own),
            cell("projects.view", Level::All),
            cell("projects.edit", Level::All),
        ],
    )
    .await;

    let shared_project = create_project_action(&app_alice, "Shared A", vec![BOB]).await;
    let bob_only_project = create_project_action(&app_bob, "Bob Only A", vec![]).await;
    let foreign_project = create_project_action(&app_foreign, "Foreign B", vec![]).await;

    let t_shared = create_task_action(
        &app_alice,
        shared_project,
        "Shared Overdue",
        BOB,
        &yesterday_str,
    )
    .await;
    let t_bob_only = create_task_action(
        &app_bob,
        bob_only_project,
        "Bob Only Overdue",
        BOB,
        &yesterday_str,
    )
    .await;
    let t_foreign_1 = create_task_action(
        &app_foreign,
        foreign_project,
        "Foreign Task 1",
        FOREIGN,
        &yesterday_str,
    )
    .await;
    let t_foreign_2 = create_task_action(
        &app_foreign,
        foreign_project,
        "Foreign Task 2",
        FOREIGN,
        &today_str,
    )
    .await;

    // Boundary validation on pagination limits.
    for invalid_limit in [Some(0), Some(MAX_RECONCILIATION_LIMIT + 1)] {
        assert_eq!(
            reconcile_page(
                &app_reconciler,
                ReconciliationQuery {
                    after: None,
                    limit: invalid_limit,
                },
            )
            .await,
            Err(ActionError::Invalid)
        );
    }
    for invalid_limit in [Some(0), Some(MAX_PERSONAL_TASK_LIMIT + 1)] {
        assert_eq!(
            personal_task_groups(
                &app_bob,
                PersonalTaskQuery {
                    after: None,
                    limit: invalid_limit,
                },
            )
            .await,
            Err(ActionError::Invalid)
        );
    }
    for invalid_limit in [Some(0), Some(MAX_TEAM_TASK_LIMIT + 1)] {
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

    // Company A reconciliation never touches Company B tasks, and Company B cursor cannot cross over.
    let (applied_a, _, _) = reconcile_all_pages(&app_reconciler, Some(1)).await;
    assert_eq!(applied_a.len(), 2);
    let page_b1 = reconcile_page(
        &app_foreign_reconciler,
        ReconciliationQuery {
            after: None,
            limit: Some(1),
        },
    )
    .await
    .unwrap();
    assert_eq!(page_b1.applied.len(), 1);
    let cursor_b = page_b1.next_after.expect("company B page 1 cursor");
    assert_eq!(
        reconcile_page(
            &app_reconciler,
            ReconciliationQuery {
                after: Some(cursor_b),
                limit: Some(1),
            },
        )
        .await,
        Err(ActionError::NotFound)
    );
    let page_b2 = reconcile_page(
        &app_foreign_reconciler,
        ReconciliationQuery {
            after: Some(cursor_b),
            limit: Some(1),
        },
    )
    .await
    .unwrap();
    assert_eq!(page_b2.applied.len(), 1);
    assert_eq!(page_b2.next_after, None);

    let foreign_groups = personal_task_groups(&app_foreign, PersonalTaskQuery::default())
        .await
        .unwrap();
    assert_eq!(
        foreign_groups
            .groups
            .overdue
            .iter()
            .map(|t| t.id)
            .collect::<Vec<_>>(),
        vec![t_foreign_1]
    );
    assert_eq!(
        foreign_groups
            .groups
            .today
            .iter()
            .map(|t| t.id)
            .collect::<Vec<_>>(),
        vec![t_foreign_2]
    );

    // Create a new un-reconciled Company A task to verify denied reconcile_page leaves zero writes/audits.
    let t_new = create_task_action(
        &app_alice,
        shared_project,
        "Unreconciled After Revoke",
        BOB,
        &today_str,
    )
    .await;

    // 1. Downgrading Reconciler's my_work.view from All -> Team refuses reconcile_page with zero audits.
    run::<RoleSave>(
        &app_admin,
        RoleInput {
            id: Some(reconciler_role),
            name: "ReconcilerRole".to_owned(),
            grid: vec![
                cell("my_work.view", Level::Team),
                cell("projects.view", Level::All),
            ],
        },
    )
    .await
    .unwrap();
    let audits_before = reconcile_audit_count(&pool).await;
    assert_eq!(
        reconcile_page(&app_reconciler, ReconciliationQuery::default()).await,
        Err(ActionError::Denied)
    );
    assert_eq!(reconcile_audit_count(&pool).await, audits_before);

    // 2. Downgrading Reconciler's projects.view from All -> Own also refuses reconcile_page.
    run::<RoleSave>(
        &app_admin,
        RoleInput {
            id: Some(reconciler_role),
            name: "ReconcilerRole".to_owned(),
            grid: vec![
                cell("my_work.view", Level::All),
                cell("projects.view", Level::Own),
            ],
        },
    )
    .await
    .unwrap();
    assert_eq!(
        reconcile_page(&app_reconciler, ReconciliationQuery::default()).await,
        Err(ActionError::Denied)
    );
    assert_eq!(reconcile_audit_count(&pool).await, audits_before);

    // 3. Restoring All+All then unassigning Reconciler's role refuses reconcile_page.
    run::<RoleSave>(
        &app_admin,
        RoleInput {
            id: Some(reconciler_role),
            name: "ReconcilerRole".to_owned(),
            grid: vec![
                cell("my_work.view", Level::All),
                cell("projects.view", Level::All),
            ],
        },
    )
    .await
    .unwrap();
    run::<Assign>(
        &app_admin,
        AssignInput {
            person: RECONCILER,
            role: reconciler_role,
            assigned: false,
        },
    )
    .await
    .unwrap();
    assert_eq!(
        reconcile_page(&app_reconciler, ReconciliationQuery::default()).await,
        Err(ActionError::Denied)
    );
    assert_eq!(reconcile_audit_count(&pool).await, audits_before);

    // Reassign Reconciler's role and reconcile the new task.
    run::<Assign>(
        &app_admin,
        AssignInput {
            person: RECONCILER,
            role: reconciler_role,
            assigned: true,
        },
    )
    .await
    .unwrap();
    let (resumed_applied, _, _) = reconcile_all_pages(&app_reconciler, None).await;
    assert_eq!(
        resumed_applied,
        vec![ReconcileOutcome::Upserted {
            task_id: t_new,
            revision: 1,
        }]
    );

    // 4. Narrowing Alice's projects.view from All -> Own hides Bob-only project's task while keeping shared.
    run::<RoleSave>(
        &app_admin,
        RoleInput {
            id: Some(alice_role),
            name: "ManagerRole".to_owned(),
            grid: vec![
                cell("my_work.view", Level::Own),
                cell("my_work.team", Level::Team),
                cell("projects.view", Level::Own),
                cell("projects.edit", Level::All),
            ],
        },
    )
    .await
    .unwrap();
    let alice_narrowed = team_task_groups(&app_alice, TeamTaskQuery::default())
        .await
        .unwrap();
    assert_eq!(
        alice_narrowed
            .groups
            .overdue
            .iter()
            .map(|t| t.id)
            .collect::<Vec<_>>(),
        vec![t_shared]
    );
    assert!(
        !alice_narrowed
            .groups
            .overdue
            .iter()
            .any(|t| t.id == t_bob_only)
    );
    assert_eq!(
        alice_narrowed
            .groups
            .today
            .iter()
            .map(|t| t.id)
            .collect::<Vec<_>>(),
        vec![t_new]
    );

    // 5. Downgrading Alice's my_work.team to Own denies team_task_groups while personal_task_groups works.
    run::<RoleSave>(
        &app_admin,
        RoleInput {
            id: Some(alice_role),
            name: "ManagerRole".to_owned(),
            grid: vec![
                cell("my_work.view", Level::Own),
                cell("my_work.team", Level::Own),
                cell("projects.view", Level::Own),
            ],
        },
    )
    .await
    .unwrap();
    assert_eq!(
        team_task_groups(&app_alice, TeamTaskQuery::default()).await,
        Err(ActionError::Denied)
    );
    assert!(
        personal_task_groups(&app_alice, PersonalTaskQuery::default())
            .await
            .is_ok()
    );

    // 6. Role-scoped plugin deny (`core.plugin_role_set`) blocks Bob's personal_task_groups; restoring recovers.
    run::<SetForRole>(
        &app_admin,
        RoleSwitch {
            role_id: bob_role,
            plugin: "my_work".to_owned(),
            available: false,
            acknowledged: true,
        },
    )
    .await
    .unwrap();
    assert_eq!(
        personal_task_groups(&app_bob, PersonalTaskQuery::default()).await,
        Err(ActionError::Denied)
    );
    run::<SetForRole>(
        &app_admin,
        RoleSwitch {
            role_id: bob_role,
            plugin: "my_work".to_owned(),
            available: true,
            acknowledged: true,
        },
    )
    .await
    .unwrap();
    assert_eq!(
        personal_task_groups(&app_bob, PersonalTaskQuery::default())
            .await
            .unwrap()
            .groups
            .today
            .iter()
            .map(|t| t.id)
            .collect::<Vec<_>>(),
        vec![t_new]
    );

    // 7. Revoking Bob's projects.view (`Level::Off`) denies personal_task_groups.
    run::<RoleSave>(
        &app_admin,
        RoleInput {
            id: Some(bob_role),
            name: "BobRole".to_owned(),
            grid: vec![
                cell("my_work.view", Level::Own),
                cell("projects.view", Level::Off),
            ],
        },
    )
    .await
    .unwrap();
    assert_eq!(
        personal_task_groups(&app_bob, PersonalTaskQuery::default()).await,
        Err(ActionError::Denied)
    );

    // 8. Company-wide plugin toggle off (`projects`, then `my_work`) returns PluginDisabled.
    assert_eq!(
        run::<Toggle>(
            &app_admin,
            Switch {
                plugin: "my_work".to_owned(),
                enabled: false,
            },
        )
        .await,
        Err(ActionError::Dependencies(vec!["projects".to_owned()]))
    );
    run::<Toggle>(
        &app_admin,
        Switch {
            plugin: "projects".to_owned(),
            enabled: false,
        },
    )
    .await
    .unwrap();
    assert_eq!(
        reconcile_page(&app_reconciler, ReconciliationQuery::default()).await,
        Err(ActionError::PluginDisabled)
    );
    run::<Toggle>(
        &app_admin,
        Switch {
            plugin: "my_work".to_owned(),
            enabled: false,
        },
    )
    .await
    .unwrap();
    assert_eq!(
        personal_task_groups(&app_alice, PersonalTaskQuery::default()).await,
        Err(ActionError::PluginDisabled)
    );
}
