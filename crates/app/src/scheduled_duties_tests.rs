//! A duty and a project working together through the real calls (decision 0041): the one
//! place both plugins are linked.
use crate::plugins::{migrate_all, register_calls};
use backbone_core::actions::{ActionError, Ctx, run};
use backbone_plugin_my_work::actions::{Cadence, DutyInput, DutySave};
use backbone_plugin_my_work::scheduled::{Pass, run_due};
use sqlx::PgPool;
use uuid::Uuid;

const OWNER: Uuid = Uuid::from_u128(0x11);
const MATE: Uuid = Uuid::from_u128(0x12);
const PROJECT: Uuid = Uuid::from_u128(0xc1);
static OWNER_HASH: [u8; 32] = [0x11; 32];

async fn setup(pool: &PgPool) {
    migrate_all(pool).await.unwrap();
    register_calls().unwrap();
    sqlx::raw_sql(
        r#"
        INSERT INTO company (id,created_by,name,timezone,currency,week_start,country)
        VALUES ('00000000-0000-0000-0000-0000000000a1','00000000-0000-0000-0000-000000000011','One','UTC','GBP',1,'GB');
        INSERT INTO person (id,company_id,created_by,name,email,status) VALUES
          ('00000000-0000-0000-0000-000000000011','00000000-0000-0000-0000-0000000000a1','00000000-0000-0000-0000-000000000011','Owner','o@example.invalid','active'),
          ('00000000-0000-0000-0000-000000000012','00000000-0000-0000-0000-0000000000a1','00000000-0000-0000-0000-000000000011','Mate','m@example.invalid','active');
        INSERT INTO session (id,created_by,person_id,token_hash,expires_at)
        SELECT gen_random_uuid(),id,id,decode(repeat(right(id::text,2),32),'hex'),now()+interval '1 hour' FROM person;
        INSERT INTO team (id,created_by,name,manager_id)
        VALUES ('00000000-0000-0000-0000-0000000000b1','00000000-0000-0000-0000-000000000011','Crew','00000000-0000-0000-0000-000000000011');
        INSERT INTO team_member (id,created_by,team_id,person_id) SELECT gen_random_uuid(),id,'00000000-0000-0000-0000-0000000000b1',id FROM person;
        INSERT INTO plugin_state (id,created_by,plugin,enabled) VALUES
          (gen_random_uuid(),'00000000-0000-0000-0000-000000000011','my_work',true),
          (gen_random_uuid(),'00000000-0000-0000-0000-000000000011','projects',true);
        INSERT INTO person_grant (id,created_by,person_id,capability,scope)
        VALUES (gen_random_uuid(),'00000000-0000-0000-0000-000000000011','00000000-0000-0000-0000-000000000011','my_work.duties','team'),
               (gen_random_uuid(),'00000000-0000-0000-0000-000000000011','00000000-0000-0000-0000-000000000011','projects.edit','team');
        INSERT INTO projects_project (id,created_by,company_id,owner_id,name)
        VALUES ('00000000-0000-0000-0000-0000000000c1','00000000-0000-0000-0000-000000000011',
                '00000000-0000-0000-0000-0000000000a1','00000000-0000-0000-0000-000000000011','Home');
        INSERT INTO projects_member (id,created_by,project_id,person_id)
        SELECT gen_random_uuid(),id,'00000000-0000-0000-0000-0000000000c1',id FROM person;
        "#,
    )
    .execute(pool)
    .await
    .unwrap();
}

async fn save(pool: &PgPool, project: Uuid, assignee: Uuid) -> Result<Uuid, ActionError> {
    let start: String = sqlx::query_scalar("SELECT to_char(now()::date, 'YYYY-MM-DD')")
        .fetch_one(pool)
        .await
        .unwrap();
    run::<DutySave>(
        &Ctx {
            pool,
            session_hash: &OWNER_HASH,
        },
        DutyInput {
            id: None,
            title: "Water plants".into(),
            assignee,
            cadence: Cadence::Daily,
            starts_on: start,
            ends_on: None,
            project: Some(project),
            go_ahead: true,
        },
    )
    .await
}

async fn tasks(pool: &PgPool) -> i64 {
    sqlx::query_scalar("SELECT count(*) FROM projects_task")
        .fetch_one(pool)
        .await
        .unwrap()
}

#[sqlx::test(migrations = false)]
async fn a_duty_creates_one_real_task_with_one_event_and_one_audit_entry(pool: PgPool) {
    setup(&pool).await;
    save(&pool, PROJECT, MATE).await.unwrap();
    assert_eq!(
        run_due(&pool).await.unwrap(),
        Pass {
            created: 1,
            refused: 0
        }
    );
    assert_eq!(run_due(&pool).await.unwrap(), Pass::default());
    let (task, assignee, creator): (Uuid, Uuid, Uuid) =
        sqlx::query_as("SELECT id, assignee_id, created_by FROM projects_task")
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!((assignee, creator), (MATE, OWNER));
    let recorded: Uuid = sqlx::query_scalar("SELECT task_id FROM my_work_occurrence")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(recorded, task);
    let events: i64 =
        sqlx::query_scalar("SELECT count(*) FROM event WHERE kind='task.created' AND subject=$1")
            .bind(task)
            .fetch_one(&pool)
            .await
            .unwrap();
    let audits: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM audit_entry WHERE action='my_work.duty_occurrence'",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!((events, audits), (1, 1));
}

#[sqlx::test(migrations = false)]
async fn a_delegator_who_loses_project_access_or_a_missing_project_creates_nothing(pool: PgPool) {
    setup(&pool).await;
    // A project that does not exist is refused at save, with nothing recorded.
    assert!(matches!(
        save(&pool, Uuid::from_u128(0xdead), MATE).await,
        Err(ActionError::NotFound)
    ));
    let go_aheads: i64 = sqlx::query_scalar("SELECT count(*) FROM scheduler_delegation")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(go_aheads, 0);
    // A go-ahead given, then projects.edit taken away: the run fails closed.
    save(&pool, PROJECT, MATE).await.unwrap();
    sqlx::query("DELETE FROM person_grant WHERE capability='projects.edit'")
        .execute(&pool)
        .await
        .unwrap();
    let pass = run_due(&pool).await.unwrap();
    assert_eq!((pass.created, pass.refused), (0, 1));
    assert_eq!(tasks(&pool).await, 0);
    let occurrences: i64 = sqlx::query_scalar("SELECT count(*) FROM my_work_occurrence")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(occurrences, 0);
}

#[sqlx::test(migrations = false)]
async fn an_assignee_who_left_the_project_is_refused_at_save_and_at_run(pool: PgPool) {
    setup(&pool).await;
    save(&pool, PROJECT, MATE).await.unwrap();
    sqlx::query("DELETE FROM projects_member WHERE person_id=$1")
        .bind(MATE)
        .execute(&pool)
        .await
        .unwrap();
    let pass = run_due(&pool).await.unwrap();
    assert_eq!((pass.created, pass.refused), (0, 1));
    assert_eq!(tasks(&pool).await, 0);
    assert!(save(&pool, PROJECT, MATE).await.is_err());
}

fn posted(pairs: &[(&str, &str)]) -> Vec<(String, String)> {
    pairs
        .iter()
        .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
        .collect()
}

fn form_of(screen: &backbone_core::screens::Screen) -> Vec<backbone_core::screens::FormField> {
    screen
        .blocks
        .iter()
        .find_map(|b| match b {
            backbone_core::screens::Block::Form { fields, .. } => Some(fields.clone()),
            _ => None,
        })
        .expect("a form")
}

#[sqlx::test(migrations = false)]
async fn the_duty_form_gives_the_go_ahead_and_the_list_can_take_it_back(pool: PgPool) {
    use backbone::my_work::duties::{act, screen};
    use backbone_core::screens::FieldKind;
    setup(&pool).await;
    let ctx = Ctx {
        pool: &pool,
        session_hash: &OWNER_HASH,
    };
    // The empty list offers a way to add one; the form has the go-ahead unticked and names the
    // projects the person works on.
    let empty = screen(&ctx, "").await.unwrap();
    assert!(format!("{empty:?}").contains("my-work-duties-empty"));
    let fields = form_of(&screen(&ctx, "new").await.unwrap());
    let go = fields.iter().find(|f| f.name == "go_ahead").unwrap();
    assert_eq!(go.kind, FieldKind::Check(false));
    let project = fields.iter().find(|f| f.name == "project").unwrap();
    assert!(
        matches!(&project.kind, FieldKind::Choice { options, .. } if options.len() == 2
            && format!("{options:?}").contains("Home"))
    );

    // Saving without ticking the box makes a duty that creates nothing.
    let today: String = sqlx::query_scalar("SELECT to_char(now()::date, 'YYYY-MM-DD')")
        .fetch_one(&pool)
        .await
        .unwrap();
    let mut form = posted(&[
        ("assignee", &OWNER.to_string()),
        ("title", "Water plants"),
        ("cadence", "weekly"),
        ("weekday", "3"),
        ("month_day", ""),
        ("starts_on", &today),
        ("ends_on", ""),
        ("project", &PROJECT.to_string()),
    ]);
    let id: Uuid = act(&ctx, "duty_save", &form)
        .await
        .unwrap()
        .parse()
        .unwrap();
    assert_eq!(run_due(&pool).await.unwrap(), Pass::default());
    let listed = format!("{:?}", screen(&ctx, "").await.unwrap());
    assert!(listed.contains("Water plants") && listed.contains("my-work-duty-not-scheduled"));
    assert!(!listed.contains("duty_withdraw"));

    // Editing it with the box ticked gives the go-ahead; the list shows since when and offers
    // to stop it, and the edit form comes back ticked.
    form.push(("id".into(), id.to_string()));
    form.push(("go_ahead".into(), "on".into()));
    act(&ctx, "duty_save", &form).await.unwrap();
    let live: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM scheduler_delegation WHERE subject=$1 AND revoked_at IS NULL",
    )
    .bind(id)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(live, 1);
    let listed = format!("{:?}", screen(&ctx, "").await.unwrap());
    assert!(listed.contains(&today) && listed.contains("duty_withdraw"));
    let again = form_of(&screen(&ctx, &id.to_string()).await.unwrap());
    assert_eq!(
        again.iter().find(|f| f.name == "go_ahead").unwrap().kind,
        FieldKind::Check(true)
    );

    // Changing what it does without ticking the box ends the go-ahead (decision 0036).
    let mut changed = form.clone();
    changed.retain(|(k, _)| k != "go_ahead" && k != "weekday");
    changed.push(("weekday".into(), "4".into()));
    act(&ctx, "duty_save", &changed).await.unwrap();
    let live: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM scheduler_delegation WHERE subject=$1 AND revoked_at IS NULL",
    )
    .bind(id)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(live, 0);

    // Give it again, then take it back from the list: nothing is created afterwards.
    act(&ctx, "duty_save", &form).await.unwrap();
    let revoked = act(&ctx, "duty_withdraw", &posted(&[("id", &id.to_string())]))
        .await
        .unwrap();
    assert_eq!(revoked, "true");
    assert_eq!(
        act(&ctx, "duty_withdraw", &posted(&[("id", &id.to_string())]))
            .await
            .unwrap(),
        "false"
    );
    assert_eq!(run_due(&pool).await.unwrap(), Pass::default());
    assert_eq!(tasks(&pool).await, 0);
}

#[sqlx::test(migrations = false)]
async fn the_duty_form_refuses_what_it_should_and_shows_nothing_of_other_peoples_duties(
    pool: PgPool,
) {
    use backbone::my_work::duties::{act, duty_input, screen};
    setup(&pool).await;
    let owner = Ctx {
        pool: &pool,
        session_hash: &OWNER_HASH,
    };
    let today: String = sqlx::query_scalar("SELECT to_char(now()::date, 'YYYY-MM-DD')")
        .fetch_one(&pool)
        .await
        .unwrap();
    let base = posted(&[
        ("assignee", &OWNER.to_string()),
        ("title", "Water plants"),
        ("cadence", "daily"),
        ("weekday", "1"),
        ("month_day", ""),
        ("starts_on", &today),
        ("ends_on", ""),
        ("project", ""),
    ]);
    // A go-ahead needs a project: nothing is written.
    let mut no_project = base.clone();
    no_project.push(("go_ahead".into(), "on".into()));
    assert_eq!(
        act(&owner, "duty_save", &no_project).await,
        Err(ActionError::Invalid)
    );
    // A project the person is not part of is refused as a whole, and the duty is not kept.
    let other = Uuid::from_u128(0xc2);
    sqlx::query(
        "INSERT INTO projects_project (id,created_by,company_id,owner_id,name)
         VALUES ($1,$2,'00000000-0000-0000-0000-0000000000a1',$2,'Elsewhere')",
    )
    .bind(other)
    .bind(MATE)
    .execute(&pool)
    .await
    .unwrap();
    let mut foreign = base.clone();
    foreign.retain(|(k, _)| k != "project");
    foreign.push(("project".into(), other.to_string()));
    foreign.push(("go_ahead".into(), "on".into()));
    assert!(act(&owner, "duty_save", &foreign).await.is_err());
    let duties: i64 = sqlx::query_scalar("SELECT count(*) FROM my_work_duty")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(duties, 0);
    // Malformed posts are invalid, never half-read.
    for bad in [
        vec![("surprise", "1")],
        vec![("title", "twice")],
        vec![("cadence", "hourly")],
        vec![("go_ahead", "yes")],
        vec![("assignee", "not-a-uuid")],
    ] {
        let mut form = base.clone();
        if bad[0].0 == "title" || bad[0].0 == "go_ahead" || bad[0].0 == "surprise" {
            form.push((bad[0].0.into(), bad[0].1.into()));
        } else {
            form.retain(|(k, _)| k != bad[0].0);
            form.push((bad[0].0.into(), bad[0].1.into()));
        }
        assert_eq!(
            duty_input(&form).err(),
            Some(ActionError::Invalid),
            "{bad:?}"
        );
    }
    assert_eq!(
        act(&owner, "nothing", &base).await,
        Err(ActionError::NotFound)
    );
    // Someone's duty is not another person's page: the mate holds no duties grant at all.
    let id = act(&owner, "duty_save", &base).await.unwrap();
    let mate = Ctx {
        pool: &pool,
        session_hash: &[0x12; 32],
    };
    assert!(screen(&mate, "").await.is_err());
    assert!(matches!(
        screen(&mate, "new").await,
        Err(ActionError::Denied)
    ));
    assert!(screen(&mate, &id).await.is_err());
    assert!(matches!(
        screen(&owner, &Uuid::from_u128(5).to_string()).await,
        Err(ActionError::NotFound)
    ));
    assert!(matches!(
        screen(&owner, "nope").await,
        Err(ActionError::Invalid)
    ));
}
