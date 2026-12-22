use super::*;
use crate::testing::*;
use backbone_core::actions::run;
use sqlx::PgPool;

const SENTINEL: &str = "sentinel-contract-name";

async fn setup(pool: &PgPool, scope: &str) {
    fixture(pool, scope).await;
    for person in [OWNER, MATE, OUTSIDER] {
        employee(pool, person).await;
    }
}

fn reserve(person: Uuid, name: &str, size_bytes: i64) -> ReserveInput {
    ReserveInput {
        person,
        kind: Kind::Contract,
        name: name.into(),
        size_bytes,
    }
}

fn pick(document: Uuid) -> DocumentInput {
    DocumentInput { document }
}

async fn make_ready(pool: &PgPool, file: Uuid) {
    sqlx::query(
        "UPDATE file_object SET state='ready', detected_type='pdf',
         storage_key=$2, ready_at=now() WHERE id=$1",
    )
    .bind(file)
    .bind(backbone_core::upload::ObjectKey::generate().as_str())
    .execute(pool)
    .await
    .unwrap();
}

async fn counts(pool: &PgPool) -> (i64, i64, i64, i64) {
    sqlx::query_as(
        "SELECT (SELECT count(*) FROM people_document),(SELECT count(*) FROM file_object),
         (SELECT count(*) FROM event),(SELECT count(*) FROM audit_entry)",
    )
    .fetch_one(pool)
    .await
    .unwrap()
}

#[sqlx::test(migrations = "../../../migrations/core")]
async fn a_manager_reserves_a_document_and_the_name_stays_out_of_the_trail(pool: PgPool) {
    setup(&pool, "team").await;
    let before = counts(&pool).await;
    let got = run::<Reserve>(&ctx(&pool, &OWNER_HASH), reserve(MATE, SENTINEL, 1000))
        .await
        .unwrap();
    assert_eq!(
        counts(&pool).await,
        (before.0 + 1, before.1 + 1, before.2 + 1, before.3 + 1)
    );
    let row: (Uuid, String, String) =
        sqlx::query_as("SELECT person_id,kind,name FROM people_document WHERE id=$1")
            .bind(got.document)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(row, (MATE, "contract".into(), SENTINEL.into()));
    let event: (String, Uuid) = sqlx::query_as("SELECT kind,subject FROM event")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(event, ("document.reserved".to_owned(), got.document));
    let leaked: i64 = sqlx::query_scalar(
        "SELECT (SELECT count(*) FROM audit_entry WHERE audit_entry::text LIKE '%sentinel%')
              + (SELECT count(*) FROM event WHERE event::text LIKE '%sentinel%')",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(leaked, 0);
}

#[sqlx::test(migrations = "../../../migrations/core")]
async fn refused_reservations_write_nothing(pool: PgPool) {
    setup(&pool, "team").await;
    foreign_company(&pool).await;
    let c = ctx(&pool, &OWNER_HASH);
    let before = counts(&pool).await;
    // Outside the team, another company, no profile, bad names and sizes.
    assert_eq!(
        run::<Reserve>(&c, reserve(OUTSIDER, "a.pdf", 10)).await,
        Err(ActionError::NotFound)
    );
    assert_eq!(
        run::<Reserve>(&c, reserve(FOREIGN, "a.pdf", 10)).await,
        Err(ActionError::NotFound)
    );
    assert_eq!(
        run::<Reserve>(&c, reserve(LEFT, "a.pdf", 10)).await,
        Err(ActionError::NotFound)
    );
    for name in ["", "../x", "a\\b", "..", "bell\u{7}"] {
        assert_eq!(
            run::<Reserve>(&c, reserve(MATE, name, 10)).await,
            Err(ActionError::Invalid)
        );
    }
    assert_eq!(
        run::<Reserve>(&c, reserve(MATE, "a.pdf", 0)).await,
        Err(ActionError::Invalid)
    );
    assert_eq!(
        run::<Reserve>(&c, reserve(MATE, "a.pdf", 11 * 1024 * 1024)).await,
        Err(ActionError::Invalid)
    );
    revoke(&pool, OWNER, "people.edit").await;
    assert_eq!(
        run::<Reserve>(&c, reserve(MATE, "a.pdf", 10)).await,
        Err(ActionError::Denied)
    );
    assert_eq!(counts(&pool).await, before);
}

#[sqlx::test(migrations = "../../../migrations/core")]
async fn only_a_ready_file_in_scope_can_be_downloaded_and_each_download_is_audited(pool: PgPool) {
    setup(&pool, "team").await;
    let got = run::<Reserve>(
        &ctx(&pool, &OWNER_HASH),
        reserve(MATE, "contract.pdf", 1000),
    )
    .await
    .unwrap();
    let c = ctx(&pool, &MATE_HASH);
    let before = counts(&pool).await;
    // Reserved but not yet scanned and moved: it does not exist for readers.
    assert_eq!(
        run::<Fetch>(&c, pick(got.document)).await,
        Err(ActionError::NotFound)
    );
    assert_eq!(counts(&pool).await, before);
    make_ready(&pool, got.file).await;
    // A staff member with own scope reads their own document...
    revoke(&pool, MATE, "people.view").await;
    grant(&pool, MATE, "people.view", "own").await;
    let shown = run::<Fetch>(&c, pick(got.document)).await.unwrap();
    assert_eq!(
        (shown.file, shown.name.as_str(), shown.size_bytes),
        (got.file, "contract.pdf", 1000)
    );
    assert_eq!(shown.content_type, "application/pdf");
    assert!(shown.key.is_some());
    assert_eq!(
        counts(&pool).await,
        (before.0, before.1, before.2 + 1, before.3 + 1)
    );
    // ...but not someone else's.
    let other = run::<Reserve>(&ctx(&pool, &OWNER_HASH), reserve(OWNER, "mine.pdf", 10))
        .await
        .unwrap();
    make_ready(&pool, other.file).await;
    let before = counts(&pool).await;
    assert_eq!(
        run::<Fetch>(&c, pick(other.document)).await,
        Err(ActionError::NotFound)
    );
    // Outsider has no capability; switched-off plugin refuses.
    assert_eq!(
        run::<Fetch>(&ctx(&pool, &OUTSIDER_HASH), pick(got.document)).await,
        Err(ActionError::Denied)
    );
    sqlx::query("UPDATE plugin_state SET enabled=false WHERE plugin='people'")
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(
        run::<Fetch>(&c, pick(got.document)).await,
        Err(ActionError::PluginDisabled)
    );
    assert_eq!(counts(&pool).await, before);
}

#[sqlx::test(migrations = "../../../migrations/core")]
async fn unlinking_ends_access_and_keeps_the_row_and_the_file(pool: PgPool) {
    setup(&pool, "team").await;
    let got = run::<Reserve>(
        &ctx(&pool, &OWNER_HASH),
        reserve(MATE, "contract.pdf", 1000),
    )
    .await
    .unwrap();
    make_ready(&pool, got.file).await;
    let c = ctx(&pool, &OWNER_HASH);
    let before = counts(&pool).await;
    run::<Unlink>(&c, pick(got.document)).await.unwrap();
    assert_eq!(
        counts(&pool).await,
        (before.0, before.1, before.2 + 1, before.3 + 1)
    );
    let unlinked: Option<Uuid> =
        sqlx::query_scalar("SELECT unlinked_by FROM people_document WHERE id=$1")
            .bind(got.document)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(unlinked, Some(OWNER));
    let before = counts(&pool).await;
    assert_eq!(
        run::<Fetch>(&c, pick(got.document)).await,
        Err(ActionError::NotFound)
    );
    assert_eq!(
        run::<Unlink>(&c, pick(got.document)).await,
        Err(ActionError::NotFound)
    );
    assert_eq!(counts(&pool).await, before);
}

#[sqlx::test(migrations = "../../../migrations/core")]
async fn another_companys_document_does_not_exist(pool: PgPool) {
    setup(&pool, "all").await;
    foreign_company(&pool).await;
    sqlx::query("INSERT INTO file_object (id,created_by,company_id,size_bytes,state,detected_type,storage_key,ready_at) VALUES ('00000000-0000-0000-0000-0000000000f2',$1,'00000000-0000-0000-0000-0000000000a2',10,'ready','pdf',repeat('b',64),now())")
        .bind(FOREIGN).execute(&pool).await.unwrap();
    sqlx::query("INSERT INTO people_employee (id,created_by,company_id,person_id,job_title,start_date) VALUES (gen_random_uuid(),$1,'00000000-0000-0000-0000-0000000000a2',$1,'x','2020-01-01')")
        .bind(FOREIGN).execute(&pool).await.unwrap();
    sqlx::query("INSERT INTO people_document (id,created_by,company_id,person_id,file_id,kind,name) VALUES ('00000000-0000-0000-0000-0000000000f3',$1,'00000000-0000-0000-0000-0000000000a2',$1,'00000000-0000-0000-0000-0000000000f2','other','x')")
        .bind(FOREIGN).execute(&pool).await.unwrap();
    let before = counts(&pool).await;
    let c = ctx(&pool, &OWNER_HASH);
    assert_eq!(
        run::<Fetch>(&c, pick(Uuid::from_u128(0xf3))).await,
        Err(ActionError::NotFound)
    );
    assert_eq!(
        run::<Unlink>(&c, pick(Uuid::from_u128(0xf3))).await,
        Err(ActionError::NotFound)
    );
    assert_eq!(counts(&pool).await, before);
}
