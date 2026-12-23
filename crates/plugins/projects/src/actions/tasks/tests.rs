use super::*;
use crate::actions::board::{Column, Move, MoveInput};
use crate::actions::{ProjectInput, Save};
use crate::testing::*;
use backbone_core::actions::{EventPayload, run};
use serde_json::{Value, json};
use sqlx::PgPool;

fn project(name: &str, members: Vec<Uuid>) -> ProjectInput {
    ProjectInput {
        id: None,
        name: name.into(),
        starts_on: None,
        ends_on: None,
        members,
    }
}

fn task(project: Uuid, title: &str, assignee: Uuid, due_on: &str) -> TaskInput {
    TaskInput {
        id: None,
        project,
        title: title.into(),
        assignee,
        due_on: due_on.into(),
    }
}

/// Rows a refused action must leave untouched: tasks, events, audit entries.
async fn counts(pool: &PgPool) -> (i64, i64, i64) {
    sqlx::query_as(
        "SELECT (SELECT count(*) FROM projects_task),(SELECT count(*) FROM event),
         (SELECT count(*) FROM audit_entry)",
    )
    .fetch_one(pool)
    .await
    .unwrap()
}

/// OWNER's project with MATE as a member; returns its id.
async fn crew_project(pool: &PgPool) -> Uuid {
    run::<Save>(
        &ctx(pool, &OWNER_HASH),
        project("Spring launch", vec![MATE]),
    )
    .await
    .unwrap()
}

#[sqlx::test(migrations = "../../../migrations/core")]
async fn a_member_gives_a_dated_task_to_a_team_mate(pool: PgPool) {
    fixture(&pool, "team").await;
    let p = crew_project(&pool).await;
    let id = run::<TaskSave>(
        &ctx(&pool, &OWNER_HASH),
        task(p, "  Book the venue ", MATE, "2027-01-15"),
    )
    .await
    .unwrap();
    let row: (Uuid, Uuid, String, String, String, i64) = sqlx::query_as(
        "SELECT project_id,assignee_id,title,due_on::text,status,revision FROM projects_task WHERE id=$1",
    )
    .bind(id)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(
        row,
        (
            p,
            MATE,
            "Book the venue".into(),
            "2027-01-15".into(),
            "todo".into(),
            1
        )
    );
    let events: Vec<(String, Uuid, Value)> =
        sqlx::query_as("SELECT kind,subject,payload FROM event WHERE kind LIKE 'task.%'")
            .fetch_all(&pool)
            .await
            .unwrap();
    assert_eq!(events.len(), 1);
    assert_eq!(events[0].0, "task.created");
    assert_eq!(events[0].1, id);
    assert_eq!(
        EventPayload::decode_for_company(&events[0].0, events[0].1, COMPANY, &events[0].2),
        Ok(EventPayload::task_v1(COMPANY, 1).unwrap())
    );
    assert!(!events[0].2.to_string().contains("Book the venue"));
    let audits: Vec<(Option<Value>, Option<Value>)> =
        sqlx::query_as("SELECT before,after FROM audit_entry WHERE action='projects.task_save'")
            .fetch_all(&pool)
            .await
            .unwrap();
    assert_eq!(audits, [(None, None)]);
}

#[sqlx::test(migrations = "../../../migrations/core")]
async fn editing_changes_the_assignee_and_date_and_publishes_an_update(pool: PgPool) {
    fixture(&pool, "team").await;
    let p = crew_project(&pool).await;
    let c = ctx(&pool, &MATE_HASH);
    let id = run::<TaskSave>(
        &ctx(&pool, &OWNER_HASH),
        task(p, "Book", MATE, "2027-01-15"),
    )
    .await
    .unwrap();
    let mut edit = task(p, "Book two venues", OWNER, "2027-01-20");
    edit.id = Some(id);
    // Another member may edit too, but under own scope may not hand it to someone else.
    sqlx::query("UPDATE person_grant SET scope='own' WHERE person_id=$1")
        .bind(MATE)
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(
        run::<TaskSave>(&c, edit.clone()).await,
        Err(ActionError::Denied)
    );
    let rev_after_refusal: i64 =
        sqlx::query_scalar("SELECT revision FROM projects_task WHERE id=$1")
            .bind(id)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(rev_after_refusal, 1);
    edit.assignee = MATE;
    assert_eq!(run::<TaskSave>(&c, edit).await, Ok(id));
    let row: (Uuid, String, String, i64) = sqlx::query_as(
        "SELECT assignee_id,title,due_on::text,revision FROM projects_task WHERE id=$1",
    )
    .bind(id)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(
        row,
        (MATE, "Book two venues".into(), "2027-01-20".into(), 2)
    );
    let event_rows: Vec<(String, Value)> = sqlx::query_as(
        "SELECT kind, payload FROM event WHERE kind LIKE 'task.%' ORDER BY created_at, id",
    )
    .fetch_all(&pool)
    .await
    .unwrap();
    assert_eq!(event_rows.len(), 2);
    assert_eq!(event_rows[0].0, "task.created");
    assert_eq!(
        EventPayload::decode_for_company("task.created", id, COMPANY, &event_rows[0].1),
        Ok(EventPayload::task_v1(COMPANY, 1).unwrap())
    );
    assert_eq!(event_rows[1].0, "task.updated");
    assert_eq!(
        EventPayload::decode_for_company("task.updated", id, COMPANY, &event_rows[1].1),
        Ok(EventPayload::task_v1(COMPANY, 2).unwrap())
    );
    assert!(!event_rows[1].1.to_string().contains("Book two venues"));
}

#[sqlx::test(migrations = "../../../migrations/core")]
async fn the_assignee_must_be_a_project_member(pool: PgPool) {
    fixture(&pool, "all").await;
    let p = crew_project(&pool).await;
    let before = counts(&pool).await;
    assert_eq!(
        run::<TaskSave>(
            &ctx(&pool, &OWNER_HASH),
            task(p, "Stray", OUTSIDER, "2027-01-15")
        )
        .await,
        Err(ActionError::Invalid)
    );
    assert_eq!(counts(&pool).await, before);
}

#[sqlx::test(migrations = "../../../migrations/core")]
async fn scope_limits_assignment_and_a_stranger_is_refused_without_writes(pool: PgPool) {
    fixture(&pool, "team").await;
    let p = crew_project(&pool).await;
    // Under team scope an outsider is neither member nor covered, so they cannot touch the project.
    sqlx::query(
        "INSERT INTO person_grant (id,created_by,person_id,capability,scope)
         VALUES (gen_random_uuid(),$1,$1,'projects.edit','own')",
    )
    .bind(OUTSIDER)
    .execute(&pool)
    .await
    .unwrap();
    let before = counts(&pool).await;
    assert_eq!(
        run::<TaskSave>(
            &ctx(&pool, &OUTSIDER_HASH),
            task(p, "Sneaky", OUTSIDER, "2027-01-15")
        )
        .await,
        Err(ActionError::Denied)
    );
    assert_eq!(counts(&pool).await, before);
}

#[sqlx::test(migrations = "../../../migrations/core")]
async fn unknown_project_or_task_and_a_moved_task_are_refused(pool: PgPool) {
    fixture(&pool, "all").await;
    let p = crew_project(&pool).await;
    let other = run::<Save>(&ctx(&pool, &OWNER_HASH), project("Other", vec![MATE]))
        .await
        .unwrap();
    let c = ctx(&pool, &OWNER_HASH);
    let id = run::<TaskSave>(&c, task(p, "Book", MATE, "2027-01-15"))
        .await
        .unwrap();
    let before = counts(&pool).await;
    assert_eq!(
        run::<TaskSave>(&c, task(Uuid::from_u128(0x77), "x", MATE, "2027-01-15")).await,
        Err(ActionError::NotFound)
    );
    let mut missing = task(p, "x", MATE, "2027-01-15");
    missing.id = Some(Uuid::from_u128(0x78));
    assert_eq!(
        run::<TaskSave>(&c, missing).await,
        Err(ActionError::NotFound)
    );
    let mut moved = task(other, "Book", MATE, "2027-01-15");
    moved.id = Some(id);
    assert_eq!(run::<TaskSave>(&c, moved).await, Err(ActionError::Invalid));
    assert_eq!(counts(&pool).await, before);
}

#[sqlx::test(migrations = "../../../migrations/core")]
async fn bad_titles_and_dates_and_a_switched_off_plugin_are_refused(pool: PgPool) {
    fixture(&pool, "all").await;
    let p = crew_project(&pool).await;
    let c = ctx(&pool, &OWNER_HASH);
    let before = counts(&pool).await;
    for (title, due) in [
        ("  ", "2027-01-15"),
        ("Ok", "2027-02-30"),
        ("Ok", "tomorrow"),
        ("Ok", ""),
    ] {
        assert_eq!(
            run::<TaskSave>(&c, task(p, title, MATE, due)).await,
            Err(ActionError::Invalid),
            "{title:?} {due:?}"
        );
    }
    sqlx::query("UPDATE plugin_state SET enabled=false WHERE plugin='projects'")
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(
        run::<TaskSave>(&c, task(p, "Ok", MATE, "2027-01-15")).await,
        Err(ActionError::PluginDisabled)
    );
    assert_eq!(counts(&pool).await, before);
}

#[sqlx::test(migrations = "../../../migrations/core")]
async fn scope_all_never_reaches_a_task_on_a_project_of_another_company(pool: PgPool) {
    fixture(&pool, "all").await;
    foreign_company(&pool).await;
    let before = counts(&pool).await;
    assert_eq!(
        run::<TaskSave>(
            &ctx(&pool, &OWNER_HASH),
            task(FOREIGN_PROJECT, "Sneaky", FOREIGN, "2027-01-15")
        )
        .await,
        Err(ActionError::NotFound)
    );
    assert_eq!(counts(&pool).await, before);
}

#[sqlx::test(migrations = "../../../migrations/core")]
async fn a_deactivated_member_cannot_be_given_a_task(pool: PgPool) {
    fixture(&pool, "all").await;
    let p = crew_project(&pool).await;
    sqlx::query("UPDATE person SET status='inactive' WHERE id=$1")
        .bind(MATE)
        .execute(&pool)
        .await
        .unwrap();
    let before = counts(&pool).await;
    assert_eq!(
        run::<TaskSave>(
            &ctx(&pool, &OWNER_HASH),
            task(p, "Late", MATE, "2027-01-15")
        )
        .await,
        Err(ActionError::Invalid)
    );
    assert_eq!(counts(&pool).await, before);
}

#[sqlx::test(migrations = "../../../migrations/core")]
async fn scope_all_never_locks_or_edits_a_task_of_another_company(pool: PgPool) {
    fixture(&pool, "all").await;
    foreign_company(&pool).await;
    sqlx::query(
        "INSERT INTO projects_task (id,created_by,project_id,assignee_id,title,due_on)
         VALUES ('00000000-0000-0000-0000-0000000000f1',$1,$2,$1,'Theirs','2027-01-15')",
    )
    .bind(FOREIGN)
    .bind(FOREIGN_PROJECT)
    .execute(&pool)
    .await
    .unwrap();
    let p = crew_project(&pool).await;
    let before = counts(&pool).await;
    let mut edit = task(p, "Mine now", MATE, "2027-01-20");
    edit.id = Some(Uuid::from_u128(0xf1));
    assert_eq!(
        run::<TaskSave>(&ctx(&pool, &OWNER_HASH), edit).await,
        Err(ActionError::NotFound)
    );
    assert_eq!(counts(&pool).await, before);
    let title_and_rev: (String, i64) = sqlx::query_as(
        "SELECT title, revision FROM projects_task WHERE id='00000000-0000-0000-0000-0000000000f1'",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(title_and_rev, ("Theirs".into(), 1));
}

#[sqlx::test(migrations = "../../../migrations/core")]
async fn concurrent_task_edits_serialize_under_lock_with_monotonic_revisions(pool: PgPool) {
    fixture(&pool, "team").await;
    let p = crew_project(&pool).await;
    let id = run::<TaskSave>(
        &ctx(&pool, &OWNER_HASH),
        task(p, "Initial title", MATE, "2027-01-15"),
    )
    .await
    .unwrap();

    let mut edit_a = task(p, "Sensitive Concurrent A", MATE, "2027-01-16");
    edit_a.id = Some(id);
    let mut edit_b = task(p, "Sensitive Concurrent B", OWNER, "2027-01-17");
    edit_b.id = Some(id);

    let ctx_a = ctx(&pool, &OWNER_HASH);
    let ctx_b = ctx(&pool, &MATE_HASH);
    let (res_a, res_b) = tokio::join!(
        run::<TaskSave>(&ctx_a, edit_a),
        run::<TaskSave>(&ctx_b, edit_b)
    );
    assert_eq!(res_a, Ok(id));
    assert_eq!(res_b, Ok(id));

    let rev: i64 = sqlx::query_scalar("SELECT revision FROM projects_task WHERE id=$1")
        .bind(id)
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(rev, 3);

    let rows: Vec<(String, Value)> =
        sqlx::query_as("SELECT kind, payload FROM event WHERE subject=$1 ORDER BY created_at, id")
            .bind(id)
            .fetch_all(&pool)
            .await
            .unwrap();
    assert_eq!(rows.len(), 3);
    assert_eq!(rows[0].0, "task.created");
    assert_eq!(
        EventPayload::decode_for_company(&rows[0].0, id, COMPANY, &rows[0].1),
        Ok(EventPayload::task_v1(COMPANY, 1).unwrap())
    );
    let mut update_revs: Vec<i64> = rows[1..]
        .iter()
        .map(|(kind, payload)| {
            assert_eq!(kind, "task.updated");
            assert!(!payload.to_string().contains("Sensitive Concurrent"));
            match EventPayload::decode_for_company(kind, id, COMPANY, payload) {
                Ok(EventPayload::Task(t)) => t.revision(),
                other => panic!("unexpected payload: {other:?}"),
            }
        })
        .collect();
    update_revs.sort_unstable();
    assert_eq!(update_revs, vec![2, 3]);
}

#[derive(Deserialize)]
struct RollbackProbeInput {
    task: Uuid,
    foreign_company: Option<Uuid>,
}

impl Validate for RollbackProbeInput {
    fn validate(&self) -> Result<(), ActionError> {
        Ok(())
    }
}

struct RollbackProbe;

impl Action for RollbackProbe {
    const NAME: &'static str = "projects.task_rollback_probe";
    const CAPABILITY: &'static str = "projects.edit";
    const AUTHORITY: AuthorityKind = AuthorityKind::Session;
    const CHANGES_ACCESS: bool = false;
    type Input = RollbackProbeInput;
    type Output = ();

    async fn authorize(
        access: &Access,
        _: &RollbackProbeInput,
        _: &mut Tx<'_>,
    ) -> Result<Scope, ActionError> {
        Ok(access.scope)
    }

    async fn execute(
        _: &Access,
        _: RollbackProbeInput,
        _: &mut Tx<'_>,
    ) -> Result<((), Vec<Event>), ActionError> {
        unreachable!("projects.task_rollback_probe uses execute_events")
    }

    async fn execute_events(
        _: &Access,
        input: RollbackProbeInput,
        tx: &mut Tx<'_>,
    ) -> Result<((), Vec<ActionEvent>), ActionError> {
        let rev: i64 = sqlx::query_scalar(
            "UPDATE projects_task SET revision=revision+1 WHERE id=$1 RETURNING revision",
        )
        .bind(input.task)
        .fetch_one(&mut **tx)
        .await?;
        match input.foreign_company {
            Some(company) => Ok((
                (),
                vec![ActionEvent::task_v1(
                    "task.updated",
                    input.task,
                    company,
                    rev,
                )?],
            )),
            None => Err(ActionError::Conflict),
        }
    }
}

#[sqlx::test(migrations = "../../../migrations/core")]
async fn rollbacks_and_refusals_leave_revision_events_and_audits_untouched(pool: PgPool) {
    fixture(&pool, "team").await;
    let p = crew_project(&pool).await;
    let id = run::<TaskSave>(
        &ctx(&pool, &OWNER_HASH),
        task(p, "Baseline", MATE, "2027-01-15"),
    )
    .await
    .unwrap();
    let before = counts(&pool).await;

    // 1. Runner rolls back a task revision bump if execute_events errors or emits a foreign company.
    assert_eq!(
        run::<RollbackProbe>(
            &ctx(&pool, &OWNER_HASH),
            RollbackProbeInput {
                task: id,
                foreign_company: None,
            },
        )
        .await,
        Err(ActionError::Conflict)
    );
    assert_eq!(
        run::<RollbackProbe>(
            &ctx(&pool, &OWNER_HASH),
            RollbackProbeInput {
                task: id,
                foreign_company: Some(Uuid::from_u128(0xa2)),
            },
        )
        .await,
        Err(ActionError::Denied)
    );

    // 2. Action refusals (permission/scope/invalid assignee/disabled plugin) leave revision untouched.
    let mut bad_assignee = task(p, "Nope", OUTSIDER, "2027-01-16");
    bad_assignee.id = Some(id);
    assert_eq!(
        run::<TaskSave>(&ctx(&pool, &OWNER_HASH), bad_assignee).await,
        Err(ActionError::Invalid)
    );

    sqlx::query("UPDATE person_grant SET scope='own' WHERE person_id=$1")
        .bind(MATE)
        .execute(&pool)
        .await
        .unwrap();
    let mut denied_reassign = task(p, "Nope", OWNER, "2027-01-16");
    denied_reassign.id = Some(id);
    assert_eq!(
        run::<TaskSave>(&ctx(&pool, &MATE_HASH), denied_reassign).await,
        Err(ActionError::Denied)
    );

    let (title, rev): (String, i64) =
        sqlx::query_as("SELECT title, revision FROM projects_task WHERE id=$1")
            .bind(id)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(title, "Baseline");
    assert_eq!(rev, 1);
    assert_eq!(counts(&pool).await, before);
}

#[sqlx::test(migrations = "../../../migrations/core")]
async fn legacy_empty_task_events_stay_readable_alongside_versioned_events(pool: PgPool) {
    fixture(&pool, "team").await;
    let p = crew_project(&pool).await;
    let legacy_task = Uuid::now_v7();
    for kind in ["task.created", "task.updated", "task.moved"] {
        sqlx::query(
            "INSERT INTO event (id,created_by,kind,subject,payload) VALUES ($1,$2,$3,$4,$5)",
        )
        .bind(Uuid::now_v7())
        .bind(OWNER)
        .bind(kind)
        .bind(legacy_task)
        .bind(json!({}))
        .execute(&pool)
        .await
        .unwrap();
    }

    let id = run::<TaskSave>(
        &ctx(&pool, &OWNER_HASH),
        task(p, "Modern task", MATE, "2027-01-15"),
    )
    .await
    .unwrap();

    let legacy_rows: Vec<(String, Value)> =
        sqlx::query_as("SELECT kind, payload FROM event WHERE subject=$1 ORDER BY id")
            .bind(legacy_task)
            .fetch_all(&pool)
            .await
            .unwrap();
    assert_eq!(legacy_rows.len(), 3);
    for (kind, payload) in legacy_rows {
        assert_eq!(
            EventPayload::decode_for_company(&kind, legacy_task, COMPANY, &payload),
            Ok(EventPayload::Empty)
        );
    }

    let modern_payload: Value = sqlx::query_scalar("SELECT payload FROM event WHERE subject=$1")
        .bind(id)
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(
        EventPayload::decode_for_company("task.created", id, COMPANY, &modern_payload),
        Ok(EventPayload::task_v1(COMPANY, 1).unwrap())
    );
}

#[sqlx::test(migrations = "../../../migrations/core")]
async fn task_save_and_move_succeed_under_app_grants_and_refuse_direct_tampering(pool: PgPool) {
    fixture(&pool, "team").await;
    let p = crew_project(&pool).await;
    let app = as_app(&pool).await;
    let app_ctx = ctx(&app, &OWNER_HASH);

    let id = run::<TaskSave>(
        &app_ctx,
        task(p, "App role secret title", MATE, "2027-01-15"),
    )
    .await
    .unwrap();

    let mut edit = task(p, "App role updated title", MATE, "2027-01-20");
    edit.id = Some(id);
    assert_eq!(run::<TaskSave>(&app_ctx, edit).await, Ok(id));
    assert_eq!(
        run::<Move>(
            &app_ctx,
            MoveInput {
                task: id,
                to: Column::Doing
            }
        )
        .await,
        Ok(Column::Doing)
    );
    // No-op move under app role does not bump revision or emit an event.
    assert_eq!(
        run::<Move>(
            &app_ctx,
            MoveInput {
                task: id,
                to: Column::Doing
            }
        )
        .await,
        Ok(Column::Doing)
    );

    let rev: i64 = sqlx::query_scalar("SELECT revision FROM projects_task WHERE id=$1")
        .bind(id)
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(rev, 3);

    let rows: Vec<(String, Value)> =
        sqlx::query_as("SELECT kind, payload FROM event WHERE subject=$1 ORDER BY created_at, id")
            .bind(id)
            .fetch_all(&pool)
            .await
            .unwrap();
    assert_eq!(rows.len(), 3);
    for (idx, expected_kind) in ["task.created", "task.updated", "task.moved"]
        .iter()
        .enumerate()
    {
        assert_eq!(rows[idx].0, *expected_kind);
        assert_eq!(
            EventPayload::decode_for_company(&rows[idx].0, id, COMPANY, &rows[idx].1),
            Ok(EventPayload::task_v1(COMPANY, (idx + 1) as i64).unwrap())
        );
        assert!(!rows[idx].1.to_string().contains("App role"));
    }

    // Least-privilege checks under app role: cannot forge starting revision, delete tasks,
    // reassign project_id, or read/mutate events.
    assert!(
        sqlx::query(
            "INSERT INTO projects_task (id,created_by,project_id,assignee_id,title,due_on,revision)
             VALUES ($1,$2,$3,$4,'Forged','2027-01-15',99)",
        )
        .bind(Uuid::now_v7())
        .bind(OWNER)
        .bind(p)
        .bind(MATE)
        .execute(&app)
        .await
        .is_err()
    );
    assert!(
        sqlx::query("DELETE FROM projects_task WHERE id=$1")
            .bind(id)
            .execute(&app)
            .await
            .is_err()
    );
    assert!(
        sqlx::query("UPDATE projects_task SET project_id=$1 WHERE id=$2")
            .bind(p)
            .bind(id)
            .execute(&app)
            .await
            .is_err()
    );
    for forbidden in [
        "SELECT payload FROM event",
        "UPDATE event SET payload='{}'::jsonb",
        "DELETE FROM event",
    ] {
        assert!(
            sqlx::query(forbidden).execute(&app).await.is_err(),
            "expected app role denial for: {forbidden}"
        );
    }

    // Re-applying deploy/init-app.sh after broader privileges (upgrade path) revokes
    // excess grants while keeping SELECT/UPDATE on revision and denying INSERT on revision.
    sqlx::raw_sql("GRANT ALL ON projects_task TO app;")
        .execute(&pool)
        .await
        .unwrap();
    let upgraded_app = as_app(&pool).await;
    let privs: (bool, bool, bool) = sqlx::query_as(
        "SELECT
            has_column_privilege('app', 'projects_task', 'revision', 'SELECT'),
            has_column_privilege('app', 'projects_task', 'revision', 'UPDATE'),
            has_column_privilege('app', 'projects_task', 'revision', 'INSERT')",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(privs, (true, true, false));
    assert!(
        sqlx::query(
            "INSERT INTO projects_task (id,created_by,project_id,assignee_id,title,due_on,revision)
             VALUES ($1,$2,$3,$4,'Forged after upgrade','2027-01-15',99)",
        )
        .bind(Uuid::now_v7())
        .bind(OWNER)
        .bind(p)
        .bind(MATE)
        .execute(&upgraded_app)
        .await
        .is_err()
    );
}
