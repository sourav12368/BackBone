use super::*;
use crate::actions::tasks::{TaskInput, TaskSave};
use crate::actions::{ProjectInput, Save};
use crate::testing::*;
use backbone_core::actions::run;
use sqlx::PgPool;

async fn task(pool: &PgPool) -> Uuid {
    let project = run::<Save>(
        &ctx(pool, &OWNER_HASH),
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
    run::<TaskSave>(
        &ctx(pool, &OWNER_HASH),
        TaskInput {
            id: None,
            project,
            title: "Book the venue".into(),
            assignee: MATE,
            due_on: "2027-01-15".into(),
        },
    )
    .await
    .unwrap()
}

/// Everyone who holds `projects.edit` also holds `projects.view`.
async fn setup(pool: &PgPool) -> Uuid {
    fixture(pool, "team").await;
    sqlx::query(
        "INSERT INTO person_grant (id,created_by,person_id,capability,scope)
         SELECT gen_random_uuid(),id,id,'projects.view','team' FROM person
         WHERE id<>'00000000-0000-0000-0000-000000000013'",
    )
    .execute(pool)
    .await
    .unwrap();
    task(pool).await
}

async fn counts(pool: &PgPool) -> (i64, i64, i64, i64) {
    sqlx::query_as(
        "SELECT (SELECT count(*) FROM projects_attachment),(SELECT count(*) FROM file_object),
         (SELECT count(*) FROM event),(SELECT count(*) FROM audit_entry)",
    )
    .fetch_one(pool)
    .await
    .unwrap()
}

fn reserve(task: Uuid, name: &str, size_bytes: i64) -> ReserveInput {
    ReserveInput {
        task,
        name: name.into(),
        size_bytes,
    }
}

fn pick(attachment: Uuid) -> AttachmentInput {
    AttachmentInput { attachment }
}

async fn make_ready(pool: &PgPool, file: Uuid) {
    sqlx::query(
        "UPDATE file_object SET state='ready', detected_type='pdf',
         storage_key=repeat('a',64), ready_at=now() WHERE id=$1",
    )
    .bind(file)
    .execute(pool)
    .await
    .unwrap();
}

#[sqlx::test(migrations = "../../../migrations/core")]
async fn a_member_reserves_a_file_and_the_name_stays_out_of_the_trail(pool: PgPool) {
    let t = setup(&pool).await;
    let before = counts(&pool).await;
    let got = run::<Reserve>(
        &ctx(&pool, &MATE_HASH),
        reserve(t, "  Sentinel plan.pdf ", 1000),
    )
    .await
    .unwrap();
    assert_eq!(
        counts(&pool).await,
        (before.0 + 1, before.1 + 1, before.2 + 1, before.3 + 1)
    );
    let row: (Uuid, Uuid, String) =
        sqlx::query_as("SELECT created_by, task_id, name FROM projects_attachment WHERE id=$1")
            .bind(got.attachment)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(row, (MATE, t, "Sentinel plan.pdf".to_owned()));
    let state: String = sqlx::query_scalar("SELECT state FROM file_object WHERE id=$1")
        .bind(got.file)
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(state, "reserved");
    let leaked: i64 = sqlx::query_scalar(
        "SELECT (SELECT count(*) FROM audit_entry a WHERE a::text LIKE '%Sentinel%')
              + (SELECT count(*) FROM event e WHERE e::text LIKE '%Sentinel%')",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(leaked, 0);
}

#[sqlx::test(migrations = "../../../migrations/core")]
async fn refused_reservations_write_nothing(pool: PgPool) {
    let t = setup(&pool).await;
    foreign_company(&pool).await;
    let before = counts(&pool).await;
    let c = ctx(&pool, &OWNER_HASH);
    for (task, name, size) in [
        (Uuid::nil(), "a.pdf", 10),
        (t, "", 10),
        (t, "a/b.pdf", 10),
        (t, "a\\b.pdf", 10),
        (t, "..", 10),
        (t, "a\nb.pdf", 10),
        (t, &"x".repeat(121), 10),
        (t, "a.pdf", 0),
        (t, "a.pdf", 11 * 1024 * 1024),
    ] {
        let r = run::<Reserve>(&c, reserve(task, name, size)).await;
        assert!(
            matches!(r, Err(ActionError::Invalid)),
            "{name:?} {size}: {r:?}"
        );
    }
    assert!(matches!(
        run::<Reserve>(&c, reserve(Uuid::from_u128(0xfeed), "a.pdf", 10)).await,
        Err(ActionError::NotFound)
    ));
    // No grant at all; a grant but not a member of the project; the same answer as a missing task.
    assert!(matches!(
        run::<Reserve>(&ctx(&pool, &OUTSIDER_HASH), reserve(t, "a.pdf", 10)).await,
        Err(ActionError::Denied)
    ));
    sqlx::query(
        "INSERT INTO person_grant (id,created_by,person_id,capability,scope)
         VALUES (gen_random_uuid(),$1,$1,'projects.edit','all')",
    )
    .bind(OUTSIDER)
    .execute(&pool)
    .await
    .unwrap();
    assert!(matches!(
        run::<Reserve>(&ctx(&pool, &OUTSIDER_HASH), reserve(t, "a.pdf", 10)).await,
        Err(ActionError::NotFound)
    ));
    // A quota that is already spent is a conflict, not a half-made attachment.
    sqlx::query("UPDATE company SET file_quota_bytes = 5")
        .execute(&pool)
        .await
        .unwrap();
    assert!(matches!(
        run::<Reserve>(&c, reserve(t, "a.pdf", 10)).await,
        Err(ActionError::Conflict)
    ));
    assert_eq!(counts(&pool).await, before);
}

#[sqlx::test(migrations = "../../../migrations/core")]
async fn only_a_ready_file_of_a_current_member_can_be_downloaded(pool: PgPool) {
    let t = setup(&pool).await;
    let got = run::<Reserve>(&ctx(&pool, &OWNER_HASH), reserve(t, "plan.pdf", 1000))
        .await
        .unwrap();
    let mate = ctx(&pool, &MATE_HASH);
    // Not ready yet: the same answer as a file that does not exist.
    assert!(matches!(
        run::<Fetch>(&mate, pick(got.attachment)).await,
        Err(ActionError::NotFound)
    ));
    make_ready(&pool, got.file).await;
    let before = counts(&pool).await;
    let out = run::<Fetch>(&mate, pick(got.attachment)).await.unwrap();
    assert_eq!(
        out,
        Download {
            file: got.file,
            name: "plan.pdf".into(),
            size_bytes: 1000,
            content_type: "application/pdf",
            key: out.key.clone(),
        }
    );
    assert_eq!(
        counts(&pool).await,
        (before.0, before.1, before.2 + 1, before.3 + 1)
    );
    // Unknown id, a person with no grant, and a person who left the project.
    assert!(matches!(
        run::<Fetch>(&mate, pick(Uuid::from_u128(0xbad))).await,
        Err(ActionError::NotFound)
    ));
    assert!(matches!(
        run::<Fetch>(&ctx(&pool, &OUTSIDER_HASH), pick(got.attachment)).await,
        Err(ActionError::Denied)
    ));
    sqlx::query("DELETE FROM projects_member WHERE person_id=$1")
        .bind(MATE)
        .execute(&pool)
        .await
        .unwrap();
    assert!(matches!(
        run::<Fetch>(&mate, pick(got.attachment)).await,
        Err(ActionError::NotFound)
    ));
}

#[sqlx::test(migrations = "../../../migrations/core")]
async fn a_download_needs_its_grant_and_the_plugin_switched_on(pool: PgPool) {
    let t = setup(&pool).await;
    let got = run::<Reserve>(&ctx(&pool, &OWNER_HASH), reserve(t, "plan.pdf", 10))
        .await
        .unwrap();
    make_ready(&pool, got.file).await;
    let mate = ctx(&pool, &MATE_HASH);
    sqlx::query("UPDATE plugin_state SET enabled=false WHERE plugin='projects'")
        .execute(&pool)
        .await
        .unwrap();
    assert!(matches!(
        run::<Fetch>(&mate, pick(got.attachment)).await,
        Err(ActionError::PluginDisabled)
    ));
    sqlx::query("UPDATE plugin_state SET enabled=true WHERE plugin='projects'")
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query("DELETE FROM person_grant WHERE capability='projects.view' AND person_id=$1")
        .bind(MATE)
        .execute(&pool)
        .await
        .unwrap();
    assert!(matches!(
        run::<Fetch>(&mate, pick(got.attachment)).await,
        Err(ActionError::Denied)
    ));
}

#[sqlx::test(migrations = "../../../migrations/core")]
async fn unlinking_ends_access_and_keeps_the_row_and_the_file(pool: PgPool) {
    let t = setup(&pool).await;
    let got = run::<Reserve>(&ctx(&pool, &OWNER_HASH), reserve(t, "plan.pdf", 10))
        .await
        .unwrap();
    make_ready(&pool, got.file).await;
    let mate = ctx(&pool, &MATE_HASH);
    run::<Unlink>(&mate, pick(got.attachment)).await.unwrap();
    let (rows, files, _, _) = counts(&pool).await;
    assert_eq!((rows, files), (1, 1));
    let by: Option<Uuid> =
        sqlx::query_scalar("SELECT unlinked_by FROM projects_attachment WHERE id=$1")
            .bind(got.attachment)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(by, Some(MATE));
    for _ in 0..2 {
        assert!(matches!(
            run::<Fetch>(&mate, pick(got.attachment)).await,
            Err(ActionError::NotFound)
        ));
    }
    let before = counts(&pool).await;
    assert!(matches!(
        run::<Unlink>(&mate, pick(got.attachment)).await,
        Err(ActionError::NotFound)
    ));
    assert_eq!(counts(&pool).await, before);
}

#[sqlx::test(migrations = "../../../migrations/core")]
async fn another_companys_attachment_does_not_exist(pool: PgPool) {
    let t = setup(&pool).await;
    let got = run::<Reserve>(&ctx(&pool, &OWNER_HASH), reserve(t, "plan.pdf", 10))
        .await
        .unwrap();
    make_ready(&pool, got.file).await;
    foreign_company(&pool).await;
    sqlx::query("UPDATE person SET company_id='00000000-0000-0000-0000-0000000000a2' WHERE id=$1")
        .bind(MATE)
        .execute(&pool)
        .await
        .unwrap();
    for r in [
        run::<Fetch>(&ctx(&pool, &MATE_HASH), pick(got.attachment))
            .await
            .map(|_| ()),
        run::<Unlink>(&ctx(&pool, &MATE_HASH), pick(got.attachment)).await,
    ] {
        assert!(matches!(r, Err(ActionError::NotFound)), "{r:?}");
    }
}

fn scratch_root() -> std::path::PathBuf {
    use std::os::unix::fs::DirBuilderExt;
    let root = std::env::temp_dir().join(format!(
        "bb-projects-files-{}-{}",
        std::process::id(),
        Uuid::now_v7()
    ));
    std::fs::DirBuilder::new()
        .mode(0o700)
        .create(&root)
        .unwrap();
    root
}

fn png(len: usize) -> Vec<u8> {
    let mut bytes = vec![0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A];
    bytes.resize(len, 0xAA);
    bytes
}

#[sqlx::test(migrations = "../../../migrations/core")]
async fn staged_bytes_become_readable_only_after_a_clean_move(pool: PgPool) {
    use backbone_core::actions::files::{FileStores, Promotion, scan_and_promote};
    let t = setup(&pool).await;
    let root = scratch_root();
    FileStores::open(&root).unwrap().install();
    let stores = FileStores::current().unwrap();
    let mate = ctx(&pool, &MATE_HASH);
    let got = run::<Reserve>(&mate, reserve(t, "photo.png", 300))
        .await
        .unwrap();

    // Publishing before anything is staged, or staging a key nothing was written under, fails.
    assert!(matches!(
        run::<Publish>(&mate, pick(got.attachment)).await,
        Err(ActionError::Conflict)
    ));
    let missing = StagingKey::generate();
    assert!(matches!(
        run::<Stage>(
            &mate,
            StageInput {
                attachment: got.attachment,
                staging_key: missing.as_str().into()
            }
        )
        .await,
        Err(ActionError::Invalid)
    ));

    // A staged file of the wrong size for the reservation is refused.
    let wrong = stores
        .staging
        .stage_stream(
            std::io::Cursor::new(png(301)),
            backbone_core::upload::MAX_UPLOAD_BYTES,
            Default::default(),
        )
        .unwrap();
    assert!(matches!(
        run::<Stage>(
            &mate,
            StageInput {
                attachment: got.attachment,
                staging_key: wrong.key.as_str().into()
            }
        )
        .await,
        Err(ActionError::Invalid)
    ));

    let staged = stores
        .staging
        .stage_stream(
            std::io::Cursor::new(png(300)),
            backbone_core::upload::MAX_UPLOAD_BYTES,
            Default::default(),
        )
        .unwrap();
    // Another person who is not a member cannot stage into it.
    assert!(
        run::<Stage>(
            &ctx(&pool, &OUTSIDER_HASH),
            StageInput {
                attachment: got.attachment,
                staging_key: staged.key.as_str().into()
            }
        )
        .await
        .is_err()
    );
    let out = run::<Stage>(
        &mate,
        StageInput {
            attachment: got.attachment,
            staging_key: staged.key.as_str().into(),
        },
    )
    .await
    .unwrap();
    // Quarantined bytes cannot be downloaded or published until they are moved.
    assert!(matches!(
        run::<Fetch>(&mate, pick(got.attachment)).await,
        Err(ActionError::NotFound)
    ));
    assert!(matches!(
        run::<Publish>(&mate, pick(got.attachment)).await,
        Err(ActionError::Conflict)
    ));
    // Without a scanner nothing moves.
    let key = backbone_core::upload::ObjectKey::parse(&out.object_key).unwrap();
    assert_eq!(scan_and_promote(&staged.key, &key).await, Promotion::Failed);
    assert!(stores.staging.adopt(&staged.key).is_ok());
    // A clean scan moves the bytes; then publishing makes them readable, and a repeat is fine.
    let moved = backbone_core::actions::files::promote_bytes(
        &stores.staging,
        &stores.objects,
        &staged,
        &key,
        backbone_core::actions::files::ScanResult::Clean,
    )
    .unwrap();
    assert_eq!(moved.byte_count, 300);
    run::<Publish>(&mate, pick(got.attachment)).await.unwrap();
    run::<Publish>(&mate, pick(got.attachment)).await.unwrap();
    let download = run::<Fetch>(&mate, pick(got.attachment)).await.unwrap();
    assert_eq!(download.content_type, "image/png");
    let file = backbone_core::actions::files::open_object(download.key.as_ref().unwrap()).unwrap();
    assert_eq!(file.metadata().unwrap().len(), 300);
    assert!(
        !serde_json::to_string(&download)
            .unwrap()
            .contains(key.as_str())
    );
    // A readable attachment cannot be abandoned.
    assert!(matches!(
        run::<Abandon>(&mate, pick(got.attachment)).await,
        Err(ActionError::Conflict)
    ));
    let _ = std::fs::remove_dir_all(&root);
}

#[sqlx::test(migrations = "../../../migrations/core")]
async fn an_abandoned_upload_releases_its_quota_and_leaves_the_task(pool: PgPool) {
    let t = setup(&pool).await;
    let mate = ctx(&pool, &MATE_HASH);
    let got = run::<Reserve>(&mate, reserve(t, "a.pdf", 500))
        .await
        .unwrap();
    run::<Abandon>(&mate, pick(got.attachment)).await.unwrap();
    let (state, unlinked): (String, bool) = sqlx::query_as(
        "SELECT f.state, a.unlinked_at IS NOT NULL FROM file_object f
         JOIN projects_attachment a ON a.file_id=f.id WHERE f.id=$1",
    )
    .bind(got.file)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!((state.as_str(), unlinked), ("failed", true));
    // Gone from the task: a second abandon or a stage is `NotFound`.
    assert!(matches!(
        run::<Abandon>(&mate, pick(got.attachment)).await,
        Err(ActionError::NotFound)
    ));
}
