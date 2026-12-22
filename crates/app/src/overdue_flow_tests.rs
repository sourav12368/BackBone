//! The milestone's second promise end to end: a task overdue by one day reaches My Work
//! through the real events and the real worker handler, shows first for its assignee and in
//! its manager's team view, stays out of a peer's view, and goes when the task is done.
use crate::plugins::{event_registry, migrate_all};
use backbone::my_work::{
    PersonalTaskQuery, TeamTaskQuery, personal_task_groups, team_task_groups,
};
use backbone_core::actions::{Ctx, run};
use backbone_plugin_projects::actions::board::{Column, Move, MoveInput};
use backbone_plugin_projects::actions::tasks::{TaskInput, TaskSave};
use backbone_plugin_projects::actions::{ProjectInput, Save};
use backbone_worker::events::{WorkerConfig, poll_once};
use sqlx::PgPool;
use uuid::Uuid;

const OWNER: Uuid = Uuid::from_u128(0x11);
const MATE: Uuid = Uuid::from_u128(0x12);
const PEER: Uuid = Uuid::from_u128(0x13);
static OWNER_HASH: [u8; 32] = [0x11; 32];
static MATE_HASH: [u8; 32] = [0x12; 32];
static PEER_HASH: [u8; 32] = [0x13; 32];

async fn setup(pool: &PgPool) {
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

fn ctx<'a>(pool: &'a PgPool, hash: &'static [u8; 32]) -> Ctx<'a> {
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
    let yesterday: String =
        sqlx::query_scalar("SELECT to_char(now()::date - 1, 'YYYY-MM-DD')")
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
    let (a, b) = (text.find("Late by a day"), text.find("Today"));
    assert!(a.is_some() && b.is_some() && a < b, "{text}");
    let page = backbone::my_work::screen::screen(&ctx(&pool, &OWNER_HASH), "team")
        .await
        .unwrap();
    let text = format!("{page:?}");
    assert!(text.contains("Late by a day") && text.contains("Mate"), "{text}");
    assert!(
        backbone::my_work::screen::screen(&ctx(&pool, &PEER_HASH), "team")
            .await
            .is_err()
    );
    assert!(matches!(
        backbone::my_work::screen::screen(&ctx(&pool, &MATE_HASH), "nope").await,
        Err(backbone_core::actions::ActionError::NotFound)
    ));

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
