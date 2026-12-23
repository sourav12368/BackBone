use super::*;
use crate::actions::tasks::{TaskInput, TaskSave};
use crate::actions::{ProjectInput, Save};
use crate::testing::*;
use backbone_core::actions::run;
use sqlx::PgPool;

async fn view_grant(pool: &PgPool, person: uuid::Uuid) {
    sqlx::query(
        "INSERT INTO person_grant (id,created_by,person_id,capability,scope)
         VALUES (gen_random_uuid(),$1,$1,'projects.view','own')",
    )
    .bind(person)
    .execute(pool)
    .await
    .unwrap();
}

async fn one_task(pool: &PgPool, due_on: &str) {
    let project = run::<Save>(
        &ctx(pool, &OWNER_HASH),
        ProjectInput {
            id: None,
            name: "Spring launch".into(),
            starts_on: None,
            ends_on: None,
            members: vec![],
        },
    )
    .await
    .unwrap();
    run::<TaskSave>(
        &ctx(pool, &OWNER_HASH),
        TaskInput {
            id: None,
            project,
            title: "Book the venue".into(),
            assignee: OWNER,
            due_on: due_on.into(),
        },
    )
    .await
    .unwrap();
}

#[sqlx::test(migrations = "../../../migrations/core")]
async fn the_home_screen_lists_the_callers_tasks_and_marks_the_overdue_one(pool: PgPool) {
    fixture(&pool, "own").await;
    view_grant(&pool, OWNER).await;
    one_task(&pool, "2020-01-01").await;
    let task: uuid::Uuid = sqlx::query_scalar("SELECT id FROM projects_task")
        .fetch_one(&pool)
        .await
        .unwrap();
    let screen = screen(&ctx(&pool, &OWNER_HASH), "").await.unwrap();
    assert_eq!(screen.title, "projects-tasks-title");
    let Some(Block::Table { rows, .. }) = screen.blocks.last() else {
        panic!("a table comes last");
    };
    assert_eq!(
        rows,
        &vec![vec![
            Cell::Link {
                text: "Book the venue".into(),
                to: format!("task/{task}"),
            },
            Cell::Text("2020-01-01".into()),
            Cell::Label("projects-status-todo"),
            Cell::Label("projects-overdue"),
        ]]
    );
    assert_eq!(
        screen.blocks.len(),
        9,
        "the same screen answers the tasks path"
    );
    assert_eq!(
        super::screen(&ctx(&pool, &OWNER_HASH), "tasks").await,
        Ok(screen)
    );
}

#[sqlx::test(migrations = "../../../migrations/core")]
async fn nobody_without_view_sees_a_screen_and_an_unknown_path_is_not_found(pool: PgPool) {
    fixture(&pool, "own").await;
    view_grant(&pool, OWNER).await;
    one_task(&pool, "2030-01-01").await;
    assert_eq!(
        screen(&ctx(&pool, &OUTSIDER_HASH), "").await,
        Err(ActionError::Denied)
    );
    assert_eq!(
        screen(&ctx(&pool, &OWNER_HASH), "nope").await,
        Err(ActionError::NotFound)
    );
}

#[test]
fn months_step_across_year_ends() {
    assert_eq!(step("2026-12", 1).as_deref(), Some("2027-01"));
    assert_eq!(step("2027-01", -1).as_deref(), Some("2026-12"));
    assert_eq!(step("2027-06", 1).as_deref(), Some("2027-07"));
    assert_eq!(step("nope", 1), None);
}

#[sqlx::test(migrations = "../../../migrations/core")]
async fn the_calendar_screen_groups_days_marks_today_and_links_the_neighbouring_months(
    pool: PgPool,
) {
    fixture(&pool, "own").await;
    view_grant(&pool, OWNER).await;
    one_task(&pool, "2027-01-15").await;
    let january = screen(&ctx(&pool, &OWNER_HASH), "calendar/2027-01")
        .await
        .unwrap();
    assert_eq!(january.title, "projects-calendar-title");
    assert!(
        january
            .blocks
            .contains(&Block::Section(Cell::Text("2027-01-15".into())))
    );
    assert!(january.blocks.contains(&Block::Link {
        label: "projects-calendar-previous",
        to: "calendar/2026-12".into()
    }));
    assert!(january.blocks.contains(&Block::Link {
        label: "projects-calendar-next",
        to: "calendar/2027-02".into()
    }));
    let empty = screen(&ctx(&pool, &OWNER_HASH), "calendar/2031-05")
        .await
        .unwrap();
    assert!(
        empty
            .blocks
            .contains(&Block::Text("projects-calendar-empty"))
    );
    // The bare path is the company's current month, with today's date available to mark.
    assert!(screen(&ctx(&pool, &OWNER_HASH), "calendar").await.is_ok());
    for bad in ["calendar/2031-13", "calendar/x", "calendar/2031-3"] {
        assert_eq!(
            screen(&ctx(&pool, &OWNER_HASH), bad).await,
            Err(ActionError::Invalid),
            "{bad}"
        );
    }
    assert_eq!(
        screen(&ctx(&pool, &OUTSIDER_HASH), "calendar/2027-01").await,
        Err(ActionError::Denied)
    );
}

fn rows_of(screen: &Screen) -> usize {
    let Some(Block::Table { rows, .. }) = screen.blocks.last() else {
        panic!("a table comes last");
    };
    rows.len()
}

#[sqlx::test(migrations = "../../../migrations/core")]
async fn filters_narrow_the_list_and_a_bad_filter_is_invalid_not_everything(pool: PgPool) {
    fixture(&pool, "own").await;
    view_grant(&pool, OWNER).await;
    one_task(&pool, "2020-01-01").await;
    let c = ctx(&pool, &OWNER_HASH);
    assert_eq!(rows_of(&screen(&c, "tasks").await.unwrap()), 1);
    assert_eq!(rows_of(&screen(&c, "tasks/overdue").await.unwrap()), 1);
    assert_eq!(rows_of(&screen(&c, "tasks/status/todo").await.unwrap()), 1);
    assert_eq!(rows_of(&screen(&c, "tasks/status/done").await.unwrap()), 0);
    let mine = format!("tasks/assignee/{OWNER}");
    assert_eq!(rows_of(&screen(&c, &mine).await.unwrap()), 1);
    let other = format!("tasks/assignee/{}", uuid::Uuid::now_v7());
    assert_eq!(rows_of(&screen(&c, &other).await.unwrap()), 0);
    for bad in [
        "tasks/status/late",
        "tasks/status",
        "tasks/project/not-an-id",
        "tasks/assignee/x",
        "tasks/overdue/extra",
        "tasks/colour/red",
    ] {
        assert_eq!(screen(&c, bad).await, Err(ActionError::Invalid), "{bad}");
    }
}

#[sqlx::test(migrations = "../../../migrations/core")]
async fn a_filter_never_shows_a_task_the_caller_may_not_see(pool: PgPool) {
    fixture(&pool, "own").await;
    view_grant(&pool, OWNER).await;
    one_task(&pool, "2020-01-01").await;
    // The mate has the grant but is not on the owner's project.
    sqlx::query(
        "INSERT INTO person_grant (id,created_by,person_id,capability,scope)
         VALUES (gen_random_uuid(),$1,$1,'projects.view','own')",
    )
    .bind(MATE)
    .execute(&pool)
    .await
    .unwrap();
    let c = ctx(&pool, &MATE_HASH);
    for path in ["tasks", "tasks/overdue", &format!("tasks/assignee/{OWNER}")] {
        assert_eq!(rows_of(&screen(&c, path).await.unwrap()), 0, "{path}");
    }
}

async fn only_task(pool: &PgPool) -> uuid::Uuid {
    sqlx::query_scalar("SELECT id FROM projects_task")
        .fetch_one(pool)
        .await
        .unwrap()
}

async fn status_events_audit(pool: &PgPool, task: uuid::Uuid) -> (String, i64, i64) {
    sqlx::query_as(
        "SELECT (SELECT status FROM projects_task WHERE id=$1),
                (SELECT count(*) FROM event WHERE kind='task.moved'),
                (SELECT count(*) FROM audit_entry WHERE action='projects.task_move')",
    )
    .bind(task)
    .fetch_one(pool)
    .await
    .unwrap()
}

fn form(fields: &[(&str, &str)]) -> Vec<(String, String)> {
    fields
        .iter()
        .map(|(key, value)| ((*key).to_owned(), (*value).to_owned()))
        .collect()
}

#[sqlx::test(migrations = "../../../migrations/core")]
async fn the_board_has_a_column_per_status_and_a_move_writes_once(pool: PgPool) {
    fixture(&pool, "own").await;
    view_grant(&pool, OWNER).await;
    one_task(&pool, "2030-01-01").await;
    let c = ctx(&pool, &OWNER_HASH);
    let task = only_task(&pool).await;
    let cards = |screen: &Screen| -> Vec<(String, usize)> {
        let Some(Block::Board { columns, .. }) = screen.blocks.last() else {
            panic!("a board comes last");
        };
        columns
            .iter()
            .map(|column| (column.key.to_owned(), column.cards.len()))
            .collect()
    };
    let before = screen(&c, "board").await.unwrap();
    assert_eq!(before.title, "projects-board-title");
    assert_eq!(
        cards(&before),
        [("todo".into(), 1), ("doing".into(), 0), ("done".into(), 0)]
    );
    let id = task.to_string();
    let moved = act(&c, "task_move", &form(&[("task", &id), ("to", "doing")]))
        .await
        .unwrap();
    assert_eq!(moved, "doing");
    assert_eq!(
        status_events_audit(&pool, task).await,
        ("doing".into(), 1, 1)
    );
    assert_eq!(
        cards(&screen(&c, "board").await.unwrap()),
        [("todo".into(), 0), ("doing".into(), 1), ("done".into(), 0)]
    );
    // Dropping a card where it already is changes nothing and writes no event.
    act(&c, "task_move", &form(&[("task", &id), ("to", "doing")]))
        .await
        .unwrap();
    assert_eq!(
        status_events_audit(&pool, task).await,
        ("doing".into(), 1, 2)
    );
}

#[sqlx::test(migrations = "../../../migrations/core")]
async fn a_refused_move_changes_nothing(pool: PgPool) {
    fixture(&pool, "own").await;
    view_grant(&pool, OWNER).await;
    one_task(&pool, "2030-01-01").await;
    let task = only_task(&pool).await;
    let id = task.to_string();
    let c = ctx(&pool, &OWNER_HASH);
    let missing = uuid::Uuid::now_v7().to_string();
    type Fields = Vec<(String, String)>;
    let cases: [(&str, Fields, ActionError); 7] = [
        (
            "task_move",
            form(&[("task", &id), ("to", "later")]),
            ActionError::Invalid,
        ),
        (
            "task_move",
            form(&[("task", "not-an-id"), ("to", "done")]),
            ActionError::Invalid,
        ),
        ("task_move", form(&[("to", "done")]), ActionError::Invalid),
        ("task_move", form(&[("task", &id)]), ActionError::Invalid),
        (
            "task_move",
            form(&[("task", &id), ("task", &id), ("to", "done")]),
            ActionError::Invalid,
        ),
        (
            "task_move",
            form(&[("task", &missing), ("to", "done")]),
            ActionError::NotFound,
        ),
        (
            "something_else",
            form(&[("task", &id), ("to", "done")]),
            ActionError::NotFound,
        ),
    ];
    for (name, fields, wanted) in cases {
        assert_eq!(
            act(&c, name, &fields).await.err(),
            Some(wanted),
            "{name} {fields:?}"
        );
    }
    // Someone who is not on the project may not move its card, and learns nothing about it.
    let mate = ctx(&pool, &MATE_HASH);
    assert!(matches!(
        act(&mate, "task_move", &form(&[("task", &id), ("to", "done")])).await,
        Err(ActionError::Denied | ActionError::NotFound)
    ));
    assert_eq!(
        status_events_audit(&pool, task).await,
        ("todo".into(), 0, 0)
    );
}

#[sqlx::test(migrations = "../../../migrations/core")]
async fn the_task_page_lists_only_readable_files_and_refuses_non_members(pool: PgPool) {
    fixture(&pool, "own").await;
    view_grant(&pool, OWNER).await;
    one_task(&pool, "2027-01-15").await;
    let task: uuid::Uuid = sqlx::query_scalar("SELECT id FROM projects_task")
        .fetch_one(&pool)
        .await
        .unwrap();
    let owner = ctx(&pool, &OWNER_HASH);
    // One reserved (not readable) and one ready attachment.
    for (state, name) in [("reserved", "draft.pdf"), ("ready", "plan.pdf")] {
        let file = uuid::Uuid::now_v7();
        sqlx::query(
            "INSERT INTO file_object (id, created_by, company_id, size_bytes, state, detected_type, storage_key, ready_at)
             SELECT $1, $2, company_id, 2048, $3,
                    CASE WHEN $3='ready' THEN 'pdf' END, CASE WHEN $3='ready' THEN repeat('a',64) END,
                    CASE WHEN $3='ready' THEN now() END
             FROM person WHERE id=$2",
        )
        .bind(file)
        .bind(OWNER)
        .bind(state)
        .execute(&pool)
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO projects_attachment (id, created_by, task_id, file_id, name)
             VALUES (gen_random_uuid(), $1, $2, $3, $4)",
        )
        .bind(OWNER)
        .bind(task)
        .bind(file)
        .bind(name)
        .execute(&pool)
        .await
        .unwrap();
    }
    let screen = super::screen(&owner, &format!("task/{task}"))
        .await
        .unwrap();
    let files = screen
        .blocks
        .iter()
        .find_map(|block| match block {
            Block::Files { items, .. } => Some(items.clone()),
            _ => None,
        })
        .unwrap();
    assert_eq!(files.len(), 1);
    assert_eq!(
        (files[0].name.as_str(), files[0].size.as_str()),
        ("plan.pdf", "2 KB")
    );
    assert!(files[0].to.starts_with("download/"));
    assert!(matches!(
        super::screen(&owner, "task/not-an-id").await,
        Err(ActionError::Invalid)
    ));
    assert!(matches!(
        super::screen(&owner, &format!("task/{}", uuid::Uuid::nil())).await,
        Err(ActionError::Invalid)
    ));
    assert!(matches!(
        super::screen(&owner, &format!("task/{}", uuid::Uuid::from_u128(9))).await,
        Err(ActionError::NotFound)
    ));
}

fn posted(pairs: &[(&str, &str)]) -> Vec<(String, String)> {
    pairs
        .iter()
        .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
        .collect()
}

fn text(screen: &Screen) -> String {
    format!("{screen:?}")
}

#[sqlx::test(migrations = "../../../migrations/core")]
async fn people_can_start_a_project_add_a_task_and_work_it_through_the_screens(pool: PgPool) {
    fixture(&pool, "team").await;
    for person in [OWNER, MATE] {
        sqlx::query(
            "INSERT INTO person_grant (id,created_by,person_id,capability,scope)
             VALUES (gen_random_uuid(),$1,$1,'projects.view','team')",
        )
        .bind(person)
        .execute(&pool)
        .await
        .unwrap();
    }
    let owner = ctx(&pool, &OWNER_HASH);
    let mate = ctx(&pool, &MATE_HASH);
    let (mate_id, owner_id) = (MATE.to_string(), OWNER.to_string());

    // The empty project list offers a way to start one; the form names everyone else.
    assert!(text(&screen(&owner, "projects").await.unwrap()).contains("projects-projects-empty"));
    let form = text(&screen(&owner, "project/new").await.unwrap());
    assert!(form.contains("Mate") && !form.contains("Owner"));
    assert!(!form.contains("Outsider"));
    let project: Uuid = act(
        &owner,
        "project_save",
        &posted(&[
            ("name", "Spring launch"),
            ("starts_on", "2027-01-01"),
            ("ends_on", ""),
            ("members", &mate_id),
        ]),
    )
    .await
    .unwrap()
    .parse()
    .unwrap();
    let listed = text(&screen(&mate, "projects").await.unwrap());
    assert!(listed.contains("Spring launch") && listed.contains(&format!("task/new/{project}")));
    let edit = text(&screen(&owner, &format!("project/{project}")).await.unwrap());
    assert!(edit.contains("2027-01-01") && edit.contains(&mate_id));

    // A task through the form, assigned to a member; the page offers every section.
    let new_task = text(&screen(&mate, &format!("task/new/{project}")).await.unwrap());
    assert!(new_task.contains("Owner") && new_task.contains("Mate"));
    let task: Uuid = act(
        &mate,
        "task_save",
        &posted(&[
            ("project", &project.to_string()),
            ("title", "Book the venue"),
            ("assignee", &mate_id),
            ("due_on", "2027-01-15"),
        ]),
    )
    .await
    .unwrap()
    .parse()
    .unwrap();
    let page = |who| {
        let path = format!("task/{task}");
        async move { text(&screen(who, &path).await.unwrap()) }
    };
    assert!(page(&owner).await.contains("Book the venue"));
    assert!(
        text(&screen(&owner, &format!("task/{task}/edit")).await.unwrap())
            .contains("Book the venue")
    );

    // Checklist: add, tick, put back.
    act(
        &mate,
        "checklist_add",
        &posted(&[("task", &task.to_string()), ("title", "Call the hall")]),
    )
    .await
    .unwrap();
    let item: Uuid = sqlx::query_scalar("SELECT id FROM projects_checklist_item")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert!(page(&mate).await.contains("projects-checklist-tick"));
    act(
        &mate,
        "checklist_complete",
        &posted(&[("item", &item.to_string()), ("done", "true")]),
    )
    .await
    .unwrap();
    assert!(page(&mate).await.contains("projects-checklist-reopen"));
    act(
        &mate,
        "checklist_complete",
        &posted(&[("item", &item.to_string()), ("done", "false")]),
    )
    .await
    .unwrap();
    assert!(page(&mate).await.contains("projects-checklist-tick"));

    // A comment keeps its line breaks and shows who wrote it; time shows who and how long.
    act(
        &mate,
        "comment_add",
        &posted(&[("task", &task.to_string()), ("body", "Booked\r\nfor 10 am")]),
    )
    .await
    .unwrap();
    let with_comment = page(&owner).await;
    assert!(with_comment.contains("Mate") && with_comment.contains("Booked\\nfor 10 am"));
    act(
        &mate,
        "time_log",
        &posted(&[
            ("task", &task.to_string()),
            ("worked_on", "2020-01-02"),
            ("minutes", "90"),
        ]),
    )
    .await
    .unwrap();
    assert!(page(&owner).await.contains("\"90\""));
    // Only the assignee is offered the time form.
    assert!(page(&owner).await.contains("projects-time-assignee-only"));
    assert!(!page(&owner).await.contains("action: \"time_log\""));
    assert!(page(&mate).await.contains("action: \"time_log\""));
    // The page names who the task is assigned to, and the time form starts on today.
    let text = page(&mate).await;
    assert!(text.contains("projects-col-assignee"), "{text}");
    assert!(
        text.contains("worked_on") && text.contains("Date(\"20"),
        "{text}"
    );

    // Refusals write nothing and say Invalid or NotFound, never half-apply.
    let before: (i64, i64, i64, i64) = sqlx::query_as(
        "SELECT (SELECT count(*) FROM projects_task),(SELECT count(*) FROM projects_comment),
                (SELECT count(*) FROM projects_time_log),(SELECT count(*) FROM projects_checklist_item)",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    for (name, form) in [
        (
            "time_log",
            posted(&[
                ("task", &task.to_string()),
                ("worked_on", "2020-01-02"),
                ("minutes", "x"),
            ]),
        ),
        (
            "time_log",
            posted(&[
                ("task", &task.to_string()),
                ("worked_on", "2020-01-02"),
                ("minutes", "0"),
            ]),
        ),
        (
            "comment_add",
            posted(&[("task", &task.to_string()), ("body", " ")]),
        ),
        (
            "comment_add",
            posted(&[("task", &task.to_string()), ("body", "x"), ("extra", "y")]),
        ),
        (
            "checklist_complete",
            posted(&[("item", &item.to_string()), ("done", "maybe")]),
        ),
        (
            "task_save",
            posted(&[
                ("project", &project.to_string()),
                ("title", "x"),
                ("assignee", &owner_id),
                ("due_on", "soon"),
            ]),
        ),
        (
            "project_save",
            posted(&[("name", "x"), ("members", "not-a-uuid")]),
        ),
    ] {
        assert_eq!(
            act(&mate, name, &form).await,
            Err(ActionError::Invalid),
            "{name}"
        );
    }
    assert!(matches!(
        act(&mate, "nothing", &[]).await,
        Err(ActionError::NotFound)
    ));
    let after: (i64, i64, i64, i64) = sqlx::query_as(
        "SELECT (SELECT count(*) FROM projects_task),(SELECT count(*) FROM projects_comment),
                (SELECT count(*) FROM projects_time_log),(SELECT count(*) FROM projects_checklist_item)",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(before, after);

    // A person who is not on the project sees none of it.
    sqlx::query(
        "INSERT INTO person_grant (id,created_by,person_id,capability,scope)
         SELECT gen_random_uuid(),id,id,c,'all' FROM person, (VALUES ('projects.view'),('projects.edit')) g(c)
         WHERE id=$1",
    )
    .bind(OUTSIDER)
    .execute(&pool)
    .await
    .unwrap();
    let outsider = ctx(&pool, &OUTSIDER_HASH);
    for path in [
        format!("task/{task}"),
        format!("task/{task}/edit"),
        format!("task/new/{project}"),
        format!("project/{project}"),
    ] {
        assert!(
            matches!(screen(&outsider, &path).await, Err(ActionError::NotFound)),
            "{path}"
        );
    }
}
