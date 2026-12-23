//! The milestone's second promise end to end: a task overdue by one day reaches My Work
//! through the real events and the real worker handler, shows first for its assignee and in
//! its manager's team view, stays out of a peer's view, and goes when the task is done.
use crate::plugins::{event_registry, migrate_all};
use backbone::my_work::{PersonalTaskQuery, TeamTaskQuery, personal_task_groups, team_task_groups};
use backbone_core::actions::{Ctx, run};
use backbone_plugin_projects::actions::board::{Column, Move, MoveInput};
use backbone_plugin_projects::actions::tasks::{TaskInput, TaskSave};
use backbone_plugin_projects::actions::{ProjectInput, Save};
use backbone_worker::events::{WorkerConfig, poll_once};
use sqlx::PgPool;
use uuid::Uuid;

pub(crate) const OWNER: Uuid = Uuid::from_u128(0x11);
pub(crate) const MATE: Uuid = Uuid::from_u128(0x12);
const PEER: Uuid = Uuid::from_u128(0x13);
pub(crate) static OWNER_HASH: [u8; 32] = [0x11; 32];
pub(crate) static MATE_HASH: [u8; 32] = [0x12; 32];
static PEER_HASH: [u8; 32] = [0x13; 32];

pub(crate) async fn setup(pool: &PgPool) {
    migrate_all(pool).await.unwrap();
    sqlx::raw_sql(
        r#"
        INSERT INTO company (id,created_by,name,timezone,currency,week_start,country)
        VALUES ('00000000-0000-0000-0000-0000000000a1','00000000-0000-0000-0000-000000000011','One','UTC','GBP',1,'GB');
        INSERT INTO person (id,company_id,created_by,name,email,status) VALUES
          ('00000000-0000-0000-0000-000000000011','00000000-0000-0000-0000-0000000000a1','00000000-0000-0000-0000-000000000011','Owner','o@example.invalid','active'),
          ('00000000-0000-0000-0000-000000000012','00000000-0000-0000-0000-0000000000a1','00000000-0000-0000-0000-000000000011','Mate','m@example.invalid','active'),
          ('00000000-0000-0000-0000-000000000013','00000000-0000-0000-0000-0000000000a1','00000000-0000-0000-0000-000000000011','Peer','p@example.invalid','active');
        INSERT INTO session (id,created_by,person_id,token_hash,expires_at)
        SELECT gen_random_uuid(),id,id,decode(repeat(right(id::text,2),32),'hex'),now()+interval '1 hour' FROM person;
        INSERT INTO team (id,created_by,name,manager_id)
        VALUES ('00000000-0000-0000-0000-0000000000b1','00000000-0000-0000-0000-000000000011','Crew','00000000-0000-0000-0000-000000000011');
        INSERT INTO team_member (id,created_by,team_id,person_id)
        SELECT gen_random_uuid(),'00000000-0000-0000-0000-000000000011','00000000-0000-0000-0000-0000000000b1',id
        FROM person WHERE id IN ('00000000-0000-0000-0000-000000000011','00000000-0000-0000-0000-000000000012');
        INSERT INTO plugin_state (id,created_by,plugin,enabled) VALUES
          (gen_random_uuid(),'00000000-0000-0000-0000-000000000011','my_work',true),
          (gen_random_uuid(),'00000000-0000-0000-0000-000000000011','projects',true);
        INSERT INTO person_grant (id,created_by,person_id,capability,scope)
        SELECT gen_random_uuid(),id,id,c,s FROM person,
          (VALUES ('my_work.view','own'),('projects.view','team'),('projects.edit','team')) AS g(c,s);
        INSERT INTO person_grant (id,created_by,person_id,capability,scope)
        VALUES (gen_random_uuid(),'00000000-0000-0000-0000-000000000011','00000000-0000-0000-0000-000000000011','my_work.team','team');
        "#,
    )
    .execute(pool)
    .await
    .unwrap();
}

pub(crate) fn ctx<'a>(pool: &'a PgPool, hash: &'static [u8; 32]) -> Ctx<'a> {
    Ctx {
        pool,
        session_hash: hash,
    }
}

/// Fan events out and run the My Work handler until nothing is left.
async fn drain(pool: &PgPool) {
    let registry = event_registry().unwrap();
    let config = WorkerConfig::default();
    for _ in 0..5 {
        let mut sink = |_: &'static str| {};
        poll_once(pool, &registry, &config, &mut sink)
            .await
            .unwrap();
    }
}

#[sqlx::test(migrations = false)]
async fn a_task_overdue_by_one_day_shows_first_and_to_the_manager_and_goes_when_done(pool: PgPool) {
    setup(&pool).await;
    let project = run::<Save>(
        &ctx(&pool, &OWNER_HASH),
        ProjectInput {
            id: None,
            name: "Spring launch".into(),
            starts_on: None,
            ends_on: None,
            members: vec![MATE],
        },
    )
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO projects_member (id,created_by,project_id,person_id) VALUES (gen_random_uuid(),$1,$2,$3)",
    )
    .bind(OWNER)
    .bind(project)
    .bind(PEER)
    .execute(&pool)
    .await
    .unwrap();
    let yesterday: String = sqlx::query_scalar("SELECT to_char(now()::date - 1, 'YYYY-MM-DD')")
        .fetch_one(&pool)
        .await
        .unwrap();
    let today: String = sqlx::query_scalar("SELECT to_char(now()::date, 'YYYY-MM-DD')")
        .fetch_one(&pool)
        .await
        .unwrap();
    let mut ids = Vec::new();
    for (title, due) in [("Today", &today), ("Late by a day", &yesterday)] {
        ids.push(
            run::<TaskSave>(
                &ctx(&pool, &OWNER_HASH),
                TaskInput {
                    id: None,
                    project,
                    title: title.into(),
                    assignee: MATE,
                    due_on: due.clone(),
                },
            )
            .await
            .unwrap(),
        );
    }
    let (due_today, late) = (ids[0], ids[1]);
    drain(&pool).await;

    let mine = personal_task_groups(&ctx(&pool, &MATE_HASH), PersonalTaskQuery::default())
        .await
        .unwrap();
    assert_eq!(
        mine.groups.overdue.iter().map(|t| t.id).collect::<Vec<_>>(),
        [late]
    );
    assert_eq!(
        mine.groups.today.iter().map(|t| t.id).collect::<Vec<_>>(),
        [due_today]
    );

    let team = team_task_groups(&ctx(&pool, &OWNER_HASH), TeamTaskQuery::default())
        .await
        .unwrap();
    assert_eq!(
        team.groups.overdue.iter().map(|t| t.id).collect::<Vec<_>>(),
        [late]
    );

    // The screens show the same: titles and names read live, overdue before today.
    let page = backbone::my_work::screen::screen(&ctx(&pool, &MATE_HASH), "")
        .await
        .unwrap();
    let text = format!("{page:?}");
    // Each title links to its task page in Projects.
    assert!(
        text.contains("LinkTo") && text.contains("plugin: \"projects\"") && text.contains("task/"),
        "{text}"
    );
    let (a, b) = (text.find("Late by a day"), text.find("Today"));
    assert!(a.is_some() && b.is_some() && a < b, "{text}");
    let page = backbone::my_work::screen::screen(&ctx(&pool, &OWNER_HASH), "team")
        .await
        .unwrap();
    let text = format!("{page:?}");
    assert!(
        text.contains("Late by a day") && text.contains("Mate"),
        "{text}"
    );
    assert!(
        backbone::my_work::screen::screen(&ctx(&pool, &PEER_HASH), "team")
            .await
            .is_err()
    );
    assert!(matches!(
        backbone::my_work::screen::screen(&ctx(&pool, &MATE_HASH), "nope").await,
        Err(backbone_core::actions::ActionError::NotFound)
    ));

    // The duties pages are routed: neither answers "no such page".
    for path in ["duties", "duties/new"] {
        assert!(!matches!(
            backbone::my_work::screen::screen(&ctx(&pool, &MATE_HASH), path).await,
            Err(backbone_core::actions::ActionError::NotFound)
        ));
    }

    // A peer outside the manager's team sees nothing of it, in either view.
    let peer = personal_task_groups(&ctx(&pool, &PEER_HASH), PersonalTaskQuery::default())
        .await
        .unwrap();
    assert!(peer.groups.overdue.is_empty() && peer.groups.today.is_empty());
    assert!(
        team_task_groups(&ctx(&pool, &PEER_HASH), TeamTaskQuery::default())
            .await
            .is_err()
    );

    // Completing it on the board takes it out of both views.
    run::<Move>(
        &ctx(&pool, &MATE_HASH),
        MoveInput {
            task: late,
            to: Column::Done,
        },
    )
    .await
    .unwrap();
    drain(&pool).await;
    let mine = personal_task_groups(&ctx(&pool, &MATE_HASH), PersonalTaskQuery::default())
        .await
        .unwrap();
    assert!(mine.groups.overdue.is_empty());
    let team = team_task_groups(&ctx(&pool, &OWNER_HASH), TeamTaskQuery::default())
        .await
        .unwrap();
    assert!(team.groups.overdue.is_empty());
}

/// Five overdue tasks, two candidates per page: three pages, nothing repeated or lost, and
/// the controls point at the neighbouring pages only.
#[sqlx::test(migrations = false)]
async fn my_work_pages_walk_every_task_once_and_refuse_pages_that_do_not_exist(pool: PgPool) {
    use backbone::my_work::screen::{personal, team};
    use backbone_core::actions::ActionError;
    use backbone_core::screens::Block;
    setup(&pool).await;
    let project = run::<Save>(
        &ctx(&pool, &OWNER_HASH),
        ProjectInput {
            id: None,
            name: "Spring launch".into(),
            starts_on: None,
            ends_on: None,
            members: vec![MATE],
        },
    )
    .await
    .unwrap();
    for days in 1..=5 {
        let due: String = sqlx::query_scalar("SELECT to_char(now()::date - $1::int, 'YYYY-MM-DD')")
            .bind(days)
            .fetch_one(&pool)
            .await
            .unwrap();
        run::<TaskSave>(
            &ctx(&pool, &OWNER_HASH),
            TaskInput {
                id: None,
                project,
                title: format!("Late {days}"),
                assignee: MATE,
                due_on: due,
            },
        )
        .await
        .unwrap();
    }
    drain(&pool).await;
    let mate = ctx(&pool, &MATE_HASH);
    let links = |screen: &backbone_core::screens::Screen| {
        screen
            .blocks
            .iter()
            .filter_map(|b| match b {
                Block::Link { label, to }
                    if label.starts_with("my-work-p") || label.starts_with("my-work-n") =>
                {
                    Some((*label, to.clone()))
                }
                _ => None,
            })
            .collect::<Vec<_>>()
    };
    let mut seen = Vec::new();
    for page in 0..3 {
        let screen = personal(&mate, page, Some(2)).await.unwrap();
        let text = format!("{screen:?}");
        for days in 1..=5 {
            if text.contains(&format!("Late {days}\"")) {
                seen.push(days);
            }
        }
        let wanted: Vec<(&str, String)> = match page {
            0 => vec![("my-work-next", "page/1".into())],
            1 => vec![
                ("my-work-previous", String::new()),
                ("my-work-next", "page/2".into()),
            ],
            _ => vec![("my-work-previous", "page/1".into())],
        };
        assert_eq!(links(&screen), wanted, "page {page}");
    }
    seen.sort();
    assert_eq!(seen, [1, 2, 3, 4, 5]);
    assert!(matches!(
        personal(&mate, 3, Some(2)).await,
        Err(ActionError::NotFound)
    ));
    // Paths: only canonical page numbers are accepted.
    for bad in [
        "page/0", "page/01", "page/x", "page/51", "page/-1", "page/1/2",
    ] {
        assert!(
            matches!(
                backbone::my_work::screen::screen(&mate, bad).await,
                Err(ActionError::Invalid | ActionError::NotFound)
            ),
            "{bad}"
        );
    }
    assert!(
        backbone::my_work::screen::screen(&mate, "page/1")
            .await
            .is_err()
    );
    // The manager's view pages the same way, and its first page links onward.
    let owner = ctx(&pool, &OWNER_HASH);
    let first = team(&owner, 0, Some(2)).await.unwrap();
    assert_eq!(
        links(&first),
        vec![("my-work-next", "team/page/1".to_owned())]
    );
    assert!(matches!(
        team(&owner, 3, Some(2)).await,
        Err(ActionError::NotFound)
    ));
}
