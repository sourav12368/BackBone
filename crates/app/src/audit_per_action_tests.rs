//! The first milestone's promise that every action writes exactly one audit entry (BUILD.md
//! M1). Actions do not write audit rows themselves: the one dispatcher does, so the promise
//! holds if the dispatcher writes once per run and nothing else writes. These tests check
//! both halves: real actions from several plugins each add exactly one entry named after
//! the action (and a refused action adds none), and the source has no other writer.
use crate::overdue_flow_tests::{MATE, OWNER, OWNER_HASH, ctx, setup};
use backbone_core::actions::{Action, run};
use backbone_plugin_projects::actions::board::{Column, Move, MoveInput};
use backbone_plugin_projects::actions::tasks::{TaskInput, TaskSave};
use backbone_plugin_projects::actions::{ProjectInput, Save};
use sqlx::PgPool;
use std::path::{Path, PathBuf};

async fn audit_actions(pool: &PgPool) -> Vec<String> {
    sqlx::query_scalar("SELECT action FROM audit_entry ORDER BY created_at, id")
        .fetch_all(pool)
        .await
        .unwrap()
}

#[sqlx::test(migrations = false)]
async fn each_action_run_adds_exactly_one_audit_entry_named_after_it(pool: PgPool) {
    setup(&pool).await;
    let before = audit_actions(&pool).await.len();

    let project = run::<Save>(
        &ctx(&pool, &OWNER_HASH),
        ProjectInput {
            id: None,
            name: "Audit".into(),
            starts_on: None,
            ends_on: None,
            members: vec![MATE],
        },
    )
    .await
    .unwrap();
    let after_project = audit_actions(&pool).await;
    assert_eq!(after_project.len(), before + 1);
    assert_eq!(after_project.last().unwrap(), Save::NAME);

    let due: String = sqlx::query_scalar("SELECT to_char(now()::date + 1, 'YYYY-MM-DD')")
        .fetch_one(&pool)
        .await
        .unwrap();
    let task = run::<TaskSave>(
        &ctx(&pool, &OWNER_HASH),
        TaskInput {
            id: None,
            project,
            title: "One entry".into(),
            assignee: MATE,
            due_on: due,
        },
    )
    .await
    .unwrap();
    let after_task = audit_actions(&pool).await;
    assert_eq!(after_task.len(), before + 2);
    assert_eq!(after_task.last().unwrap(), TaskSave::NAME);

    run::<Move>(
        &ctx(&pool, &OWNER_HASH),
        MoveInput {
            task,
            to: Column::Doing,
        },
    )
    .await
    .unwrap();
    let after_move = audit_actions(&pool).await;
    assert_eq!(after_move.len(), before + 3);
    assert_eq!(after_move.last().unwrap(), Move::NAME);

    // The entries name the person who acted.
    let actors: i64 = sqlx::query_scalar("SELECT count(*) FROM audit_entry WHERE actor=$1")
        .bind(OWNER)
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(actors, 3);
}

#[sqlx::test(migrations = false)]
async fn a_refused_action_adds_no_audit_entry(pool: PgPool) {
    setup(&pool).await;
    let before = audit_actions(&pool).await.len();
    // An unknown signed-in session is refused before anything is written.
    static NOBODY: [u8; 32] = [0xee; 32];
    let refused = run::<Save>(
        &ctx(&pool, &NOBODY),
        ProjectInput {
            id: None,
            name: "Refused".into(),
            starts_on: None,
            ends_on: None,
            members: vec![],
        },
    )
    .await;
    assert!(refused.is_err());
    assert_eq!(audit_actions(&pool).await.len(), before);
}

fn rust_sources(dir: &Path, out: &mut Vec<PathBuf>) {
    for entry in std::fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            rust_sources(&path, out);
        } else if path.extension().is_some_and(|e| e == "rs") {
            out.push(path);
        }
    }
}

/// Test code may insert audit rows to set up a case, so this reads only the code that ships:
/// everything before a file's first `#[cfg(test)]`, and no file under a `tests` directory or
/// named `tests.rs`.
fn shipped(path: &Path, text: &str) -> String {
    let name = path.file_name().unwrap().to_string_lossy();
    let in_tests_dir = path.components().any(|c| c.as_os_str() == "tests");
    if in_tests_dir || name == "tests.rs" || name.ends_with("_tests.rs") {
        return String::new();
    }
    text.split("#[cfg(test)]").next().unwrap_or("").to_owned()
}

#[test]
fn only_the_dispatcher_writes_audit_entries() {
    let crates = Path::new(env!("CARGO_MANIFEST_DIR")).join("..");
    let mut files = Vec::new();
    rust_sources(&crates, &mut files);
    assert!(files.len() > 50, "found the workspace sources");
    let mut writers = Vec::new();
    let mut callers = Vec::new();
    for file in files {
        let text = std::fs::read_to_string(&file).unwrap();
        let code = shipped(&file, &text);
        let rel = file
            .strip_prefix(&crates)
            .unwrap()
            .to_string_lossy()
            .replace('\\', "/");
        let inserts = code.matches("INTO audit_entry").count();
        if inserts > 0 {
            writers.push((rel.clone(), inserts));
        }
        let calls = code.matches("audit::record_").count();
        if calls > 0 {
            callers.push((rel, calls));
        }
    }
    writers.sort();
    callers.sort();
    // Two writers (a person's action and a system action), both in core's audit module.
    assert_eq!(writers, [("core/src/audit.rs".to_owned(), 2)]);
    // Called from the dispatcher only, once for a person and once for the system.
    assert_eq!(callers, [("core/src/actions/mod.rs".to_owned(), 2)]);
}
