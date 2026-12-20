use super::*;
use backbone_core::actions::{Ctx, run};
use sqlx::PgPool;

const OWNER: Uuid = Uuid::from_u128(0x11);
const MATE: Uuid = Uuid::from_u128(0x12);
const OUTSIDER: Uuid = Uuid::from_u128(0x13);
const LEFT: Uuid = Uuid::from_u128(0x14);

/// OWNER and MATE share a team, OUTSIDER does not, LEFT is no longer active.
async fn fixture(pool: &PgPool, scope: &str) {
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
        VALUES (gen_random_uuid(),'00000000-0000-0000-0000-000000000011','projects',true);
        "#,
    )
    .execute(pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO person_grant (id,created_by,person_id,capability,scope)
         SELECT gen_random_uuid(),id,id,'projects.edit',$1 FROM person
         WHERE id<>'00000000-0000-0000-0000-000000000013'",
    )
    .bind(scope)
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

static OWNER_HASH: [u8; 32] = [0x11; 32];
static MATE_HASH: [u8; 32] = [0x12; 32];
static OUTSIDER_HASH: [u8; 32] = [0x13; 32];

fn input(name: &str, members: Vec<Uuid>) -> ProjectInput {
    ProjectInput {
        id: None,
        name: name.into(),
        starts_on: Some("2027-01-04".into()),
        ends_on: Some("2027-03-31".into()),
        members,
    }
}

/// Rows a refused action must leave untouched: projects, members, events, audit entries.
async fn counts(pool: &PgPool) -> (i64, i64, i64, i64) {
    sqlx::query_as(
        "SELECT (SELECT count(*) FROM projects_project),(SELECT count(*) FROM projects_member),
         (SELECT count(*) FROM event),(SELECT count(*) FROM audit_entry)",
    )
    .fetch_one(pool)
    .await
    .unwrap()
}

async fn members(pool: &PgPool, id: Uuid) -> Vec<Uuid> {
    sqlx::query_scalar(
        "SELECT person_id FROM projects_member WHERE project_id=$1 ORDER BY person_id",
    )
    .bind(id)
    .fetch_all(pool)
    .await
    .unwrap()
}

#[sqlx::test(migrations = "../../../migrations/core")]
async fn team_scope_creates_a_project_with_a_team_mate(pool: PgPool) {
    fixture(&pool, "team").await;
    let id = run::<Save>(&ctx(&pool, &OWNER_HASH), input("Spring launch", vec![MATE]))
        .await
        .unwrap();
    let row: (Uuid, String, String, String) = sqlx::query_as(
        "SELECT owner_id,name,starts_on::text,ends_on::text FROM projects_project WHERE id=$1",
    )
    .bind(id)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(
        row,
        (
            OWNER,
            "Spring launch".into(),
            "2027-01-04".into(),
            "2027-03-31".into()
        )
    );
    assert_eq!(members(&pool, id).await, [OWNER, MATE]);
    let events: Vec<(String, Uuid)> = sqlx::query_as("SELECT kind,subject FROM event")
        .fetch_all(&pool)
        .await
        .unwrap();
    assert_eq!(events, [("project.created".to_owned(), id)]);
    let audits: Vec<(Uuid, String)> = sqlx::query_as("SELECT actor,action FROM audit_entry")
        .fetch_all(&pool)
        .await
        .unwrap();
    assert_eq!(audits, [(OWNER, "projects.project_save".to_owned())]);
}

#[sqlx::test(migrations = "../../../migrations/core")]
async fn team_scope_refuses_a_member_outside_the_team_without_writing(pool: PgPool) {
    fixture(&pool, "team").await;
    let before = counts(&pool).await;
    let refused = run::<Save>(
        &ctx(&pool, &OWNER_HASH),
        input("Spring launch", vec![OUTSIDER]),
    )
    .await;
    assert_eq!(refused, Err(ActionError::Denied));
    assert_eq!(counts(&pool).await, before);
    // The same request is allowed once the member is inside the caller's scope.
    run::<Save>(&ctx(&pool, &OWNER_HASH), input("Spring launch", vec![MATE]))
        .await
        .unwrap();
}

#[sqlx::test(migrations = "../../../migrations/core")]
async fn own_scope_allows_only_the_caller_as_member(pool: PgPool) {
    fixture(&pool, "own").await;
    let before = counts(&pool).await;
    let refused = run::<Save>(&ctx(&pool, &OWNER_HASH), input("Solo", vec![MATE])).await;
    assert_eq!(refused, Err(ActionError::Denied));
    assert_eq!(counts(&pool).await, before);
    let id = run::<Save>(&ctx(&pool, &OWNER_HASH), input("Solo", vec![]))
        .await
        .unwrap();
    assert_eq!(members(&pool, id).await, [OWNER]);
}

#[sqlx::test(migrations = "../../../migrations/core")]
async fn an_unknown_or_inactive_person_is_not_found(pool: PgPool) {
    fixture(&pool, "all").await;
    let before = counts(&pool).await;
    for missing in [LEFT, Uuid::from_u128(0x99)] {
        let refused = run::<Save>(&ctx(&pool, &OWNER_HASH), input("Ghosts", vec![missing])).await;
        assert_eq!(refused, Err(ActionError::NotFound));
    }
    assert_eq!(counts(&pool).await, before);
}

#[sqlx::test(migrations = "../../../migrations/core")]
async fn edit_replaces_members_and_audits_once(pool: PgPool) {
    fixture(&pool, "team").await;
    let id = run::<Save>(&ctx(&pool, &OWNER_HASH), input("Alpha", vec![MATE]))
        .await
        .unwrap();
    let mut edit = input("Alpha two", vec![]);
    edit.id = Some(id);
    edit.ends_on = None;
    run::<Save>(&ctx(&pool, &OWNER_HASH), edit).await.unwrap();
    assert_eq!(members(&pool, id).await, [OWNER]);
    let ends: Option<String> =
        sqlx::query_scalar("SELECT ends_on::text FROM projects_project WHERE id=$1")
            .bind(id)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(ends, None);
    let kinds: Vec<String> = sqlx::query_scalar("SELECT kind FROM event ORDER BY created_at")
        .fetch_all(&pool)
        .await
        .unwrap();
    assert_eq!(kinds, ["project.created", "project.updated"]);
    let audits: i64 = sqlx::query_scalar("SELECT count(*) FROM audit_entry")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(audits, 2);
}

#[sqlx::test(migrations = "../../../migrations/core")]
async fn editing_a_project_owned_outside_your_scope_is_refused(pool: PgPool) {
    fixture(&pool, "own").await;
    let id = run::<Save>(&ctx(&pool, &OWNER_HASH), input("Mine", vec![]))
        .await
        .unwrap();
    let before = counts(&pool).await;
    let mut edit = input("Hijacked", vec![]);
    edit.id = Some(id);
    assert_eq!(
        run::<Save>(&ctx(&pool, &MATE_HASH), edit).await,
        Err(ActionError::Denied)
    );
    assert_eq!(counts(&pool).await, before);
}

#[sqlx::test(migrations = "../../../migrations/core")]
async fn invalid_dates_and_duplicate_names_are_refused(pool: PgPool) {
    fixture(&pool, "all").await;
    run::<Save>(&ctx(&pool, &OWNER_HASH), input("Alpha", vec![]))
        .await
        .unwrap();
    let before = counts(&pool).await;
    for (start, end) in [
        ("2027-04-01", "2027-03-31"),
        ("2027-02-30", "2027-03-31"),
        ("2027-1-04", "2027-03-31"),
        ("2027-01-04", "not a date"),
    ] {
        let mut bad = input("Beta", vec![]);
        bad.starts_on = Some(start.into());
        bad.ends_on = Some(end.into());
        assert_eq!(
            run::<Save>(&ctx(&pool, &OWNER_HASH), bad).await,
            Err(ActionError::Invalid),
            "{start} to {end}"
        );
    }
    assert_eq!(
        run::<Save>(&ctx(&pool, &OWNER_HASH), input("  alpha ", vec![])).await,
        Err(ActionError::Conflict)
    );
    assert_eq!(
        run::<Save>(&ctx(&pool, &OWNER_HASH), input("   ", vec![])).await,
        Err(ActionError::Invalid)
    );
    assert_eq!(counts(&pool).await, before);
    let mut leap = input("Leap", vec![]);
    leap.starts_on = Some("2028-02-29".into());
    leap.ends_on = None;
    run::<Save>(&ctx(&pool, &OWNER_HASH), leap).await.unwrap();
}

#[sqlx::test(migrations = "../../../migrations/core")]
async fn a_caller_without_the_capability_or_with_the_plugin_off_is_refused(pool: PgPool) {
    fixture(&pool, "all").await;
    let before = counts(&pool).await;
    assert_eq!(
        run::<Save>(&ctx(&pool, &OUTSIDER_HASH), input("Nope", vec![])).await,
        Err(ActionError::Denied)
    );
    sqlx::query("UPDATE plugin_state SET enabled=false WHERE plugin='projects'")
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(
        run::<Save>(&ctx(&pool, &OWNER_HASH), input("Nope", vec![])).await,
        Err(ActionError::PluginDisabled)
    );
    assert_eq!(counts(&pool).await, before);
}

#[sqlx::test(migrations = "../../../migrations/core")]
async fn scope_all_never_reaches_a_project_or_person_of_another_company(pool: PgPool) {
    fixture(&pool, "all").await;
    foreign_company(&pool).await;
    let before = counts(&pool).await;
    let c = ctx(&pool, &OWNER_HASH);
    let mut edit = input("Taken over", vec![]);
    edit.id = Some(FOREIGN_PROJECT);
    assert_eq!(run::<Save>(&c, edit).await, Err(ActionError::NotFound));
    assert_eq!(
        run::<Save>(&c, input("With a stranger", vec![FOREIGN])).await,
        Err(ActionError::NotFound)
    );
    assert_eq!(counts(&pool).await, before);
    let name: String = sqlx::query_scalar("SELECT name FROM projects_project WHERE id=$1")
        .bind(FOREIGN_PROJECT)
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(name, "Foreign project");
}

const FOREIGN: Uuid = Uuid::from_u128(0x21);
const FOREIGN_PROJECT: Uuid = Uuid::from_u128(0xe1);

/// A second company with one person who owns one project. An install has a single
/// company, so lift that guard here to prove the actions refuse to cross companies.
async fn foreign_company(pool: &PgPool) {
    sqlx::raw_sql(
        r#"
        DROP INDEX company_single_install;
        INSERT INTO company (id,created_by,name,timezone,currency,week_start,country)
        VALUES ('00000000-0000-0000-0000-0000000000a2','00000000-0000-0000-0000-000000000011','Two','UTC','GBP',1,'GB');
        INSERT INTO person (id,company_id,created_by,name,email,status)
        VALUES ('00000000-0000-0000-0000-000000000021','00000000-0000-0000-0000-0000000000a2',
                '00000000-0000-0000-0000-000000000011','Foreign','f@example.invalid','active');
        INSERT INTO projects_project (id,created_by,company_id,owner_id,name)
        VALUES ('00000000-0000-0000-0000-0000000000e1','00000000-0000-0000-0000-000000000021',
                '00000000-0000-0000-0000-0000000000a2','00000000-0000-0000-0000-000000000021','Foreign project');
        INSERT INTO projects_member (id,created_by,project_id,person_id)
        VALUES (gen_random_uuid(),'00000000-0000-0000-0000-000000000021',
                '00000000-0000-0000-0000-0000000000e1','00000000-0000-0000-0000-000000000021');
        "#,
    )
    .execute(pool)
    .await
    .unwrap();
}

#[sqlx::test(migrations = "../../../migrations/core")]
async fn the_same_project_name_is_allowed_in_another_company_but_not_twice_in_one(pool: PgPool) {
    fixture(&pool, "all").await;
    foreign_company(&pool).await;
    let c = ctx(&pool, &OWNER_HASH);
    run::<Save>(&c, input("Foreign project", vec![]))
        .await
        .unwrap();
    assert_eq!(
        run::<Save>(&c, input("FOREIGN PROJECT", vec![])).await,
        Err(ActionError::Conflict)
    );
}
