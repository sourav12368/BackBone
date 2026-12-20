use super::*;
use crate::actions::{ProjectInput, Save};
use crate::testing::*;
use backbone_core::actions::run;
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
    let row: (Uuid, Uuid, String, String, String) = sqlx::query_as(
        "SELECT project_id,assignee_id,title,due_on::text,status FROM projects_task WHERE id=$1",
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
            "todo".into()
        )
    );
    let events: Vec<(String, Uuid)> =
        sqlx::query_as("SELECT kind,subject FROM event WHERE kind LIKE 'task.%'")
            .fetch_all(&pool)
            .await
            .unwrap();
    assert_eq!(events, [("task.created".to_owned(), id)]);
    let audits: i64 =
        sqlx::query_scalar("SELECT count(*) FROM audit_entry WHERE action='projects.task_save'")
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(audits, 1);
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
    edit.assignee = MATE;
    assert_eq!(run::<TaskSave>(&c, edit).await, Ok(id));
    let row: (Uuid, String, String) =
        sqlx::query_as("SELECT assignee_id,title,due_on::text FROM projects_task WHERE id=$1")
            .bind(id)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(row, (MATE, "Book two venues".into(), "2027-01-20".into()));
    let kinds: Vec<String> =
        sqlx::query_scalar("SELECT kind FROM event WHERE kind LIKE 'task.%' ORDER BY created_at")
            .fetch_all(&pool)
            .await
            .unwrap();
    assert_eq!(kinds, ["task.created", "task.updated"]);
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
    let title: String = sqlx::query_scalar(
        "SELECT title FROM projects_task WHERE id='00000000-0000-0000-0000-0000000000f1'",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(title, "Theirs");
}
