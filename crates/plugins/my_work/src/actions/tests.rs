use super::*;
use backbone_core::actions::{Ctx, run};
use sqlx::PgPool;

pub(crate) const OWNER: Uuid = Uuid::from_u128(0x11);
pub(crate) const MATE: Uuid = Uuid::from_u128(0x12);
pub(crate) const OUTSIDER: Uuid = Uuid::from_u128(0x13);
pub(crate) const LEFT: Uuid = Uuid::from_u128(0x14);

/// OWNER and MATE share a team, OUTSIDER does not, LEFT is no longer active.
pub(crate) async fn fixture(pool: &PgPool, scope: &str) {
    crate::migrate(pool).await.unwrap();
    sqlx::raw_sql(
        r#"
        INSERT INTO company (id,created_by,name,timezone,currency,week_start,country)
        VALUES ('00000000-0000-0000-0000-0000000000a1','00000000-0000-0000-0000-000000000011','One','UTC','GBP',1,'GB');
        INSERT INTO person (id,company_id,created_by,name,email,status) VALUES
          ('00000000-0000-0000-0000-000000000011','00000000-0000-0000-0000-0000000000a1','00000000-0000-0000-0000-000000000011','Owner','o@example.invalid','active'),
          ('00000000-0000-0000-0000-000000000012','00000000-0000-0000-0000-0000000000a1','00000000-0000-0000-0000-000000000011','Mate','m@example.invalid','active'),
          ('00000000-0000-0000-0000-000000000013','00000000-0000-0000-0000-0000000000a1','00000000-0000-0000-0000-000000000011','Outsider','x@example.invalid','active'),
          ('00000000-0000-0000-0000-000000000014','00000000-0000-0000-0000-0000000000a1','00000000-0000-0000-0000-000000000011','Left','e@example.invalid','inactive');
        INSERT INTO session (id,created_by,person_id,token_hash,expires_at)
        SELECT gen_random_uuid(),id,id,decode(repeat(right(id::text,2),32),'hex'),now()+interval '1 hour' FROM person;
        INSERT INTO team (id,created_by,name,manager_id)
        VALUES ('00000000-0000-0000-0000-0000000000b1','00000000-0000-0000-0000-000000000011','Crew','00000000-0000-0000-0000-000000000011');
        INSERT INTO team_member (id,created_by,team_id,person_id) VALUES
          (gen_random_uuid(),'00000000-0000-0000-0000-000000000011','00000000-0000-0000-0000-0000000000b1','00000000-0000-0000-0000-000000000011'),
          (gen_random_uuid(),'00000000-0000-0000-0000-000000000011','00000000-0000-0000-0000-0000000000b1','00000000-0000-0000-0000-000000000012');
        INSERT INTO plugin_state (id,created_by,plugin,enabled)
        VALUES (gen_random_uuid(),'00000000-0000-0000-0000-000000000011','my_work',true);
        "#,
    )
    .execute(pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO person_grant (id,created_by,person_id,capability,scope)
         SELECT gen_random_uuid(),id,id,'my_work.duties',$1 FROM person
         WHERE id<>'00000000-0000-0000-0000-000000000013'",
    )
    .bind(scope)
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

pub(crate) static OWNER_HASH: [u8; 32] = [0x11; 32];
pub(crate) static MATE_HASH: [u8; 32] = [0x12; 32];
pub(crate) static OUTSIDER_HASH: [u8; 32] = [0x13; 32];

pub(crate) fn duty(title: &str, assignee: Uuid, cadence: Cadence) -> DutyInput {
    DutyInput {
        id: None,
        title: title.into(),
        assignee,
        cadence,
        starts_on: "2027-01-04".into(),
        ends_on: None,
        project: None,
        go_ahead: false,
    }
}

/// Rows a refused action must leave untouched: duties, events, audit entries.
async fn counts(pool: &PgPool) -> (i64, i64, i64) {
    sqlx::query_as(
        "SELECT (SELECT count(*) FROM my_work_duty),(SELECT count(*) FROM event),
         (SELECT count(*) FROM audit_entry)",
    )
    .fetch_one(pool)
    .await
    .unwrap()
}

type Row = (
    Uuid,
    String,
    String,
    Option<i16>,
    Option<i16>,
    String,
    Option<String>,
);

async fn rows(pool: &PgPool) -> Vec<Row> {
    sqlx::query_as(
        "SELECT assignee_id,title,cadence,weekday,month_day,starts_on::text,ends_on::text
         FROM my_work_duty ORDER BY title",
    )
    .fetch_all(pool)
    .await
    .unwrap()
}

#[sqlx::test(migrations = "../../../migrations/core")]
async fn a_manager_saves_daily_weekly_and_monthly_duties_for_the_team(pool: PgPool) {
    fixture(&pool, "team").await;
    let c = ctx(&pool, &OWNER_HASH);
    let daily = run::<DutySave>(&c, duty("Open the till", MATE, Cadence::Daily))
        .await
        .unwrap();
    run::<DutySave>(
        &c,
        duty("Weekly stock count", MATE, Cadence::Weekly { weekday: 5 }),
    )
    .await
    .unwrap();
    let mut monthly = duty("Month-end close", OWNER, Cadence::Monthly { day: 31 });
    monthly.ends_on = Some("2027-12-31".into());
    run::<DutySave>(&c, monthly).await.unwrap();
    let s = |x: &str| x.to_owned();
    assert_eq!(
        rows(&pool).await,
        [
            (
                OWNER,
                s("Month-end close"),
                s("monthly"),
                None,
                Some(31),
                s("2027-01-04"),
                Some(s("2027-12-31"))
            ),
            (
                MATE,
                s("Open the till"),
                s("daily"),
                None,
                None,
                s("2027-01-04"),
                None
            ),
            (
                MATE,
                s("Weekly stock count"),
                s("weekly"),
                Some(5),
                None,
                s("2027-01-04"),
                None
            ),
        ]
    );
    let events: Vec<(String, Uuid)> =
        sqlx::query_as("SELECT kind,subject FROM event ORDER BY created_at LIMIT 1")
            .fetch_all(&pool)
            .await
            .unwrap();
    assert_eq!(events, [(s("duty.changed"), daily)]);
    let (_, events, audits) = counts(&pool).await;
    assert_eq!((events, audits), (3, 3));
    let actions: Vec<String> = sqlx::query_scalar("SELECT DISTINCT action FROM audit_entry")
        .fetch_all(&pool)
        .await
        .unwrap();
    assert_eq!(actions, ["my_work.duty_save"]);
}

#[sqlx::test(migrations = "../../../migrations/core")]
async fn editing_changes_the_duty_in_place(pool: PgPool) {
    fixture(&pool, "team").await;
    let c = ctx(&pool, &OWNER_HASH);
    let id = run::<DutySave>(&c, duty("Open the till", MATE, Cadence::Daily))
        .await
        .unwrap();
    let mut edit = duty("Close the till", OWNER, Cadence::Weekly { weekday: 1 });
    edit.id = Some(id);
    edit.ends_on = Some("2027-06-30".into());
    assert_eq!(run::<DutySave>(&c, edit).await, Ok(id));
    let s = |x: &str| x.to_owned();
    assert_eq!(
        rows(&pool).await,
        [(
            OWNER,
            s("Close the till"),
            s("weekly"),
            Some(1),
            None,
            s("2027-01-04"),
            Some(s("2027-06-30"))
        )]
    );
    assert_eq!(counts(&pool).await, (1, 2, 2));
}

#[sqlx::test(migrations = "../../../migrations/core")]
async fn scope_limits_who_can_be_given_a_duty_without_writing(pool: PgPool) {
    fixture(&pool, "team").await;
    let before = counts(&pool).await;
    let refused = run::<DutySave>(
        &ctx(&pool, &OWNER_HASH),
        duty("Not yours", OUTSIDER, Cadence::Daily),
    )
    .await;
    assert_eq!(refused, Err(ActionError::Denied));
    assert_eq!(counts(&pool).await, before);
    run::<DutySave>(
        &ctx(&pool, &OWNER_HASH),
        duty("Yours", MATE, Cadence::Daily),
    )
    .await
    .unwrap();
}

#[sqlx::test(migrations = "../../../migrations/core")]
async fn own_scope_can_only_set_duties_for_oneself_and_edit_only_those(pool: PgPool) {
    fixture(&pool, "own").await;
    let before = counts(&pool).await;
    assert_eq!(
        run::<DutySave>(
            &ctx(&pool, &OWNER_HASH),
            duty("For a mate", MATE, Cadence::Daily)
        )
        .await,
        Err(ActionError::Denied)
    );
    assert_eq!(counts(&pool).await, before);
    let id = run::<DutySave>(
        &ctx(&pool, &OWNER_HASH),
        duty("Mine", OWNER, Cadence::Daily),
    )
    .await
    .unwrap();
    let before = counts(&pool).await;
    let mut edit = duty("Mine, taken", MATE, Cadence::Daily);
    edit.id = Some(id);
    assert_eq!(
        run::<DutySave>(&ctx(&pool, &MATE_HASH), edit).await,
        Err(ActionError::Denied)
    );
    assert_eq!(counts(&pool).await, before);
}

#[sqlx::test(migrations = "../../../migrations/core")]
async fn unknown_duty_unknown_or_inactive_assignee_are_not_found(pool: PgPool) {
    fixture(&pool, "all").await;
    let before = counts(&pool).await;
    let c = ctx(&pool, &OWNER_HASH);
    for ghost in [LEFT, Uuid::from_u128(0x99)] {
        assert_eq!(
            run::<DutySave>(&c, duty("Ghost", ghost, Cadence::Daily)).await,
            Err(ActionError::NotFound)
        );
    }
    let mut missing = duty("Missing", OWNER, Cadence::Daily);
    missing.id = Some(Uuid::from_u128(0x98));
    assert_eq!(
        run::<DutySave>(&c, missing).await,
        Err(ActionError::NotFound)
    );
    assert_eq!(counts(&pool).await, before);
}

#[sqlx::test(migrations = "../../../migrations/core")]
async fn impossible_cadences_and_dates_are_refused(pool: PgPool) {
    fixture(&pool, "all").await;
    let c = ctx(&pool, &OWNER_HASH);
    let before = counts(&pool).await;
    for cadence in [
        Cadence::Weekly { weekday: 0 },
        Cadence::Weekly { weekday: 8 },
        Cadence::Monthly { day: 0 },
        Cadence::Monthly { day: 32 },
    ] {
        assert_eq!(
            run::<DutySave>(&c, duty("Bad", OWNER, cadence)).await,
            Err(ActionError::Invalid),
            "{cadence:?}"
        );
    }
    let mut backwards = duty("Backwards", OWNER, Cadence::Daily);
    backwards.ends_on = Some("2027-01-03".into());
    let mut feb = duty("Feb", OWNER, Cadence::Daily);
    feb.starts_on = "2027-02-29".into();
    for bad in [backwards, feb, duty("   ", OWNER, Cadence::Daily)] {
        assert_eq!(run::<DutySave>(&c, bad).await, Err(ActionError::Invalid));
    }
    assert_eq!(counts(&pool).await, before);
}

#[sqlx::test(migrations = "../../../migrations/core")]
async fn the_capability_and_the_plugin_switch_are_both_required(pool: PgPool) {
    fixture(&pool, "all").await;
    let before = counts(&pool).await;
    assert_eq!(
        run::<DutySave>(
            &ctx(&pool, &OUTSIDER_HASH),
            duty("Nope", OUTSIDER, Cadence::Daily)
        )
        .await,
        Err(ActionError::Denied)
    );
    sqlx::query("UPDATE plugin_state SET enabled=false WHERE plugin='my_work'")
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(
        run::<DutySave>(
            &ctx(&pool, &OWNER_HASH),
            duty("Nope", OWNER, Cadence::Daily)
        )
        .await,
        Err(ActionError::PluginDisabled)
    );
    assert_eq!(counts(&pool).await, before);
}

#[sqlx::test(migrations = "../../../migrations/core")]
async fn the_database_rejects_a_cadence_that_disagrees_with_its_day_columns(pool: PgPool) {
    fixture(&pool, "all").await;
    let bad = sqlx::query(
        "INSERT INTO my_work_duty (id,created_by,assignee_id,title,cadence,weekday,starts_on)
         VALUES (gen_random_uuid(),$1,$1,'x','daily',3,'2027-01-04')",
    )
    .bind(OWNER)
    .execute(&pool)
    .await;
    assert!(bad.is_err());
}

#[sqlx::test(migrations = "../../../migrations/core")]
async fn scope_all_never_reaches_a_duty_or_person_of_another_company(pool: PgPool) {
    fixture(&pool, "all").await;
    // An install has one company, so lift that guard to prove the action itself refuses to cross.
    sqlx::raw_sql(
        r#"
        DROP INDEX company_single_install;
        INSERT INTO company (id,created_by,name,timezone,currency,week_start,country)
        VALUES ('00000000-0000-0000-0000-0000000000a2','00000000-0000-0000-0000-000000000011','Two','UTC','GBP',1,'GB');
        INSERT INTO person (id,company_id,created_by,name,email,status)
        VALUES ('00000000-0000-0000-0000-000000000021','00000000-0000-0000-0000-0000000000a2',
                '00000000-0000-0000-0000-000000000011','Foreign','f@example.invalid','active');
        INSERT INTO my_work_duty (id,created_by,assignee_id,title,cadence,starts_on)
        VALUES ('00000000-0000-0000-0000-0000000000d1','00000000-0000-0000-0000-000000000021',
                '00000000-0000-0000-0000-000000000021','Foreign duty','daily','2027-01-04');
        "#,
    )
    .execute(&pool)
    .await
    .unwrap();
    let foreign = Uuid::from_u128(0x21);
    let before = counts(&pool).await;
    let c = ctx(&pool, &OWNER_HASH);
    let mut edit = duty("Taken over", OWNER, Cadence::Daily);
    edit.id = Some(Uuid::from_u128(0xd1));
    assert_eq!(run::<DutySave>(&c, edit).await, Err(ActionError::NotFound));
    assert_eq!(
        run::<DutySave>(&c, duty("To a stranger", foreign, Cadence::Daily)).await,
        Err(ActionError::NotFound)
    );
    assert_eq!(counts(&pool).await, before);
    let title: String = sqlx::query_scalar(
        "SELECT title FROM my_work_duty WHERE id='00000000-0000-0000-0000-0000000000d1'",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(title, "Foreign duty");
}

async fn revision_and_project(pool: &PgPool, id: Uuid) -> (i32, Option<Uuid>) {
    sqlx::query_as("SELECT revision, project_id FROM my_work_duty WHERE id=$1")
        .bind(id)
        .fetch_one(pool)
        .await
        .unwrap()
}

/// A go-ahead on the duty as it is now, written the way the scheduler module writes one.
async fn go_ahead(pool: &PgPool, duty: Uuid, project: Uuid) {
    sqlx::query(
        "INSERT INTO scheduler_delegation
            (id, created_by, company_id, delegator, plugin, subject, revision, project_id, assignee_id)
         SELECT gen_random_uuid(), $1, company_id, $1, 'my_work', $2, 1, $3, $4
         FROM person WHERE id=$1",
    )
    .bind(OWNER)
    .bind(duty)
    .bind(project)
    .bind(MATE)
    .execute(pool)
    .await
    .unwrap();
}

async fn live_go_aheads(pool: &PgPool, duty: Uuid) -> i64 {
    sqlx::query_scalar(
        "SELECT count(*) FROM scheduler_delegation
         WHERE plugin='my_work' AND subject=$1 AND revoked_at IS NULL",
    )
    .bind(duty)
    .fetch_one(pool)
    .await
    .unwrap()
}

#[sqlx::test(migrations = "../../../migrations/core")]
async fn a_change_to_what_a_duty_does_starts_a_revision_and_ends_its_go_ahead(pool: PgPool) {
    fixture(&pool, "team").await;
    let c = ctx(&pool, &OWNER_HASH);
    let project = Uuid::from_u128(0x77);
    let mut input = duty("Open the till", MATE, Cadence::Daily);
    input.project = Some(project);
    let id = run::<DutySave>(&c, input.clone()).await.unwrap();
    assert_eq!(revision_and_project(&pool, id).await, (1, Some(project)));
    go_ahead(&pool, id, project).await;

    // A new title alone keeps the revision and the go-ahead.
    let mut edit = DutyInput {
        id: Some(id),
        title: "Open the front till".into(),
        ..input.clone()
    };
    run::<DutySave>(&c, edit.clone()).await.unwrap();
    assert_eq!(revision_and_project(&pool, id).await, (1, Some(project)));
    assert_eq!(live_go_aheads(&pool, id).await, 1);

    // Each of these changes what the duty does: revision +1 and the go-ahead is withdrawn.
    let changes: [fn(&mut DutyInput); 5] = [
        |e| e.assignee = OWNER,
        |e| e.cadence = Cadence::Weekly { weekday: 2 },
        |e| e.starts_on = "2027-02-01".into(),
        |e| e.ends_on = Some("2027-12-31".into()),
        |e| e.project = None,
    ];
    let mut expected = 1;
    for change in changes {
        if live_go_aheads(&pool, id).await == 0 {
            go_ahead(&pool, id, project).await;
        }
        assert_eq!(live_go_aheads(&pool, id).await, 1);
        change(&mut edit);
        run::<DutySave>(&c, edit.clone()).await.unwrap();
        expected += 1;
        assert_eq!(revision_and_project(&pool, id).await.0, expected);
        assert_eq!(live_go_aheads(&pool, id).await, 0);
        // Saving the same thing again changes nothing.
        run::<DutySave>(&c, edit.clone()).await.unwrap();
        assert_eq!(revision_and_project(&pool, id).await.0, expected);
    }
}

#[sqlx::test(migrations = "../../../migrations/core")]
async fn a_nil_project_is_refused_and_writes_nothing(pool: PgPool) {
    fixture(&pool, "team").await;
    let before = counts(&pool).await;
    let mut input = duty("Open the till", MATE, Cadence::Daily);
    input.project = Some(Uuid::nil());
    assert_eq!(
        run::<DutySave>(&ctx(&pool, &OWNER_HASH), input).await.err(),
        Some(ActionError::Invalid)
    );
    assert_eq!(counts(&pool).await, before);
}
