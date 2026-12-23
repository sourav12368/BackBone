use super::*;
use crate::actions::files::{self, FileState, ScanResult};
use crate::upload::test_util::{TempDir, synthetic_png};
use crate::upload::{
    DeclaredType, ObjectIdentity, ObjectKey, PrivateObjectDir, PrivateStagingDir, QuarantineState,
    StagedUpload, StagingKey, UploadKind,
};
use serde::Deserialize;

const CO1: Uuid = Uuid::from_u128(0x0190_0000_0000_7000_8000_0000_0004_0101);
const CO2: Uuid = Uuid::from_u128(0x0190_0000_0000_7000_8000_0000_0004_0202);
const BOSS: Uuid = Uuid::from_u128(0x0190_0000_0000_7000_8000_0000_0004_1101);
const NOGRANT: Uuid = Uuid::from_u128(0x0190_0000_0000_7000_8000_0000_0004_1102);
const FOREIGN: Uuid = Uuid::from_u128(0x0190_0000_0000_7000_8000_0000_0004_2201);
const BOSS_TOKEN: [u8; 32] = [0x61; 32];
const NOGRANT_TOKEN: [u8; 32] = [0x62; 32];
const FOREIGN_TOKEN: [u8; 32] = [0x63; 32];

/// What a file operation needs, as plain data so one probe action can run them all.
#[derive(Deserialize, Default, Clone)]
struct Op {
    name: String,
    id: Option<Uuid>,
    size: i64,
    staging_key: Option<String>,
    object_key: Option<String>,
    inode: u64,
    device: u64,
    secs: i64,
}
impl Validate for Op {
    fn validate(&self) -> Result<(), ActionError> {
        Ok(())
    }
}

struct Probe;
impl Action for Probe {
    const NAME: &'static str = "projects.file_probe";
    const CAPABILITY: &'static str = "projects.edit";
    const AUTHORITY: AuthorityKind = AuthorityKind::Session;
    const CHANGES_ACCESS: bool = false;
    type Input = Op;
    type Output = String;
    async fn authorize(a: &Access, _: &Op, _: &mut Tx<'_>) -> Result<Scope, ActionError> {
        Ok(a.scope)
    }
    async fn execute(
        access: &Access,
        op: Op,
        tx: &mut Tx<'_>,
    ) -> Result<(String, Vec<Event>), ActionError> {
        let id = op.id.unwrap_or_default();
        let staged = || -> Result<StagedUpload, ActionError> {
            Ok(StagedUpload {
                key: StagingKey::parse(op.staging_key.as_deref().unwrap_or(""))
                    .map_err(|_| ActionError::Invalid)?,
                kind: UploadKind::Png,
                byte_count: op.size as u64,
                state: QuarantineState::Quarantined,
                identity: ObjectIdentity {
                    device_id: op.device,
                    inode: op.inode,
                    byte_count: op.size as u64,
                },
            })
        };
        let object_key = || {
            ObjectKey::parse(op.object_key.as_deref().unwrap_or(""))
                .map_err(|_| ActionError::Invalid)
        };
        let out = match op.name.as_str() {
            "reserve" => files::reserve(access, tx, op.size).await?.to_string(),
            "quarantine" => {
                files::quarantine(access, tx, id, &staged()?, &object_key()?).await?;
                String::new()
            }
            "ready" => {
                let moved = crate::upload::MovedObject {
                    source_key: staged()?.key,
                    key: object_key()?,
                    byte_count: op.size as u64,
                    identity: staged()?.identity,
                };
                files::mark_ready(access, tx, id, &moved).await?;
                String::new()
            }
            "fail" => {
                files::fail(access, tx, id).await?;
                String::new()
            }
            "expire" => files::expire_reserved(access, tx, op.secs)
                .await?
                .to_string(),
            "info" => format!("{:?}", files::info(access, tx, id).await?.state),
            _ => return Err(ActionError::Invalid),
        };
        Ok((out, vec![]))
    }
}

fn op(name: &str) -> Op {
    Op {
        name: name.into(),
        ..Op::default()
    }
}

async fn seed(pool: &PgPool) {
    sqlx::raw_sql("DROP INDEX company_single_install")
        .execute(pool)
        .await
        .unwrap();
    for (company, who, name) in [(CO1, BOSS, "One"), (CO2, FOREIGN, "Two")] {
        sqlx::query(
            "INSERT INTO company (id,created_by,name,timezone,currency,week_start,country)
             VALUES ($1,$2,$3,'UTC','GBP',1,'GB')",
        )
        .bind(company)
        .bind(who)
        .bind(name)
        .execute(pool)
        .await
        .unwrap();
    }
    for (person, company, email) in [
        (BOSS, CO1, "boss@example.invalid"),
        (NOGRANT, CO1, "nogrant@example.invalid"),
        (FOREIGN, CO2, "foreign@example.invalid"),
    ] {
        sqlx::query(
            "INSERT INTO person (id,company_id,created_by,name,email,status)
             VALUES ($1,$2,$1,'Synthetic',$3,'active')",
        )
        .bind(person)
        .bind(company)
        .bind(email)
        .execute(pool)
        .await
        .unwrap();
    }
    for (person, token) in [
        (BOSS, &BOSS_TOKEN),
        (NOGRANT, &NOGRANT_TOKEN),
        (FOREIGN, &FOREIGN_TOKEN),
    ] {
        sqlx::query(
            "INSERT INTO session (id,created_by,person_id,token_hash,expires_at)
             VALUES (gen_random_uuid(),$1,$1,$2,now()+interval '1 hour')",
        )
        .bind(person)
        .bind(&token[..])
        .execute(pool)
        .await
        .unwrap();
    }
    for person in [BOSS, FOREIGN] {
        sqlx::query(
            "INSERT INTO person_grant (id,created_by,person_id,capability,scope)
             VALUES (gen_random_uuid(),$1,$1,'projects.edit','own')",
        )
        .bind(person)
        .execute(pool)
        .await
        .unwrap();
    }
    sqlx::query(
        "INSERT INTO plugin_state (id,created_by,plugin,enabled)
         VALUES (gen_random_uuid(),$1,'projects',true)",
    )
    .bind(BOSS)
    .execute(pool)
    .await
    .unwrap();
}

fn boss(pool: &PgPool) -> Ctx<'_> {
    Ctx {
        pool,
        session_hash: &BOSS_TOKEN,
    }
}

async fn counts(pool: &PgPool) -> (i64, i64, i64) {
    sqlx::query_as(
        "SELECT (SELECT count(*) FROM event),(SELECT count(*) FROM audit_entry),
                (SELECT count(*) FROM file_object)",
    )
    .fetch_one(pool)
    .await
    .unwrap()
}

async fn state(pool: &PgPool, id: Uuid) -> String {
    sqlx::query_scalar("SELECT state FROM file_object WHERE id=$1")
        .bind(id)
        .fetch_one(pool)
        .await
        .unwrap()
}

async fn set_quota(pool: &PgPool, bytes: i64) {
    sqlx::query("UPDATE company SET file_quota_bytes=$1 WHERE id=$2")
        .bind(bytes)
        .bind(CO1)
        .execute(pool)
        .await
        .unwrap();
}

struct Dirs {
    _staging_tmp: TempDir,
    _objects_tmp: TempDir,
    staging: PrivateStagingDir,
    objects: PrivateObjectDir,
    staging_path: std::path::PathBuf,
}

fn dirs() -> Dirs {
    let staging_tmp = TempDir::new_private();
    let objects_tmp = TempDir::new_private();
    let staging = PrivateStagingDir::open(staging_tmp.path()).unwrap();
    let objects = PrivateObjectDir::open(objects_tmp.path()).unwrap();
    let staging_path = staging_tmp.path().to_path_buf();
    Dirs {
        staging_path,
        _staging_tmp: staging_tmp,
        _objects_tmp: objects_tmp,
        staging,
        objects,
    }
}

fn stage(d: &Dirs, len: usize) -> StagedUpload {
    d.staging
        .stage_stream(
            std::io::Cursor::new(synthetic_png(len)),
            crate::upload::MAX_UPLOAD_BYTES,
            DeclaredType {
                content_type: Some("image/png"),
                extension: Some("png"),
            },
        )
        .unwrap()
}

fn staged_op(name: &str, id: Uuid, staged: &StagedUpload, key: &ObjectKey) -> Op {
    Op {
        name: name.into(),
        id: Some(id),
        size: staged.byte_count as i64,
        staging_key: Some(staged.key.as_str().to_owned()),
        object_key: Some(key.as_str().to_owned()),
        inode: staged.identity.inode,
        device: staged.identity.device_id,
        ..Op::default()
    }
}

async fn reserve(pool: &PgPool, size: i64) -> Result<Uuid, ActionError> {
    let out = run::<Probe>(
        &boss(pool),
        Op {
            size,
            ..op("reserve")
        },
    )
    .await?;
    Ok(out.parse().unwrap())
}

#[sqlx::test(migrations = "../../migrations/core")]
async fn a_file_is_ready_only_after_a_clean_scan_and_a_no_replace_move(pool: PgPool) {
    seed(&pool).await;
    let d = dirs();
    let staged = stage(&d, 64);
    let key = ObjectKey::generate();
    let id = reserve(&pool, 64).await.unwrap();
    assert_eq!(state(&pool, id).await, "reserved");
    run::<Probe>(&boss(&pool), staged_op("quarantine", id, &staged, &key))
        .await
        .unwrap();
    assert_eq!(state(&pool, id).await, "quarantined");
    // Without a scanner nothing moves and the staged bytes stay where they are.
    assert_eq!(
        files::scan(d.staging.open_staged(&staged.key).unwrap()).await,
        ScanResult::Unavailable
    );
    for scan in [ScanResult::Unavailable, ScanResult::Infected] {
        assert_eq!(
            files::promote_bytes(&d.staging, &d.objects, &staged, &key, scan).err(),
            Some(ActionError::Denied)
        );
    }
    assert_eq!(state(&pool, id).await, "quarantined");
    let moved =
        files::promote_bytes(&d.staging, &d.objects, &staged, &key, ScanResult::Clean).unwrap();
    // The move happened but the row is not ready until the second step.
    assert_eq!(state(&pool, id).await, "quarantined");
    let before = counts(&pool).await;
    let ready = Op {
        object_key: Some(moved.key.as_str().to_owned()),
        ..staged_op("ready", id, &staged, &key)
    };
    run::<Probe>(&boss(&pool), ready.clone()).await.unwrap();
    assert_eq!(state(&pool, id).await, "ready");
    assert_eq!(counts(&pool).await, (before.0, before.1 + 1, before.2));
    // Completing twice changes nothing.
    run::<Probe>(&boss(&pool), ready).await.unwrap();
    assert_eq!(state(&pool, id).await, "ready");
    let info = run::<Probe>(
        &boss(&pool),
        Op {
            id: Some(id),
            ..op("info")
        },
    )
    .await
    .unwrap();
    assert_eq!(info, format!("{:?}", FileState::Ready));
}

#[sqlx::test(migrations = "../../migrations/core")]
async fn refusals_change_nothing_and_leave_no_success_audit(pool: PgPool) {
    seed(&pool).await;
    let id = reserve(&pool, 10).await.unwrap();
    let d = dirs();
    let staged = stage(&d, 64);
    let key = ObjectKey::generate();
    let before = counts(&pool).await;
    // Wrong size, zero, oversize.
    for size in [0, -1, crate::upload::MAX_UPLOAD_BYTES as i64 + 1] {
        assert_eq!(
            run::<Probe>(
                &boss(&pool),
                Op {
                    size,
                    ..op("reserve")
                }
            )
            .await
            .err(),
            Some(ActionError::Invalid)
        );
    }
    // The reservation was for 10 bytes, the staged file has 64.
    assert_eq!(
        run::<Probe>(&boss(&pool), staged_op("quarantine", id, &staged, &key))
            .await
            .err(),
        Some(ActionError::Invalid)
    );
    // Not quarantined, so it cannot become ready.
    assert_eq!(
        run::<Probe>(&boss(&pool), staged_op("ready", id, &staged, &key))
            .await
            .err(),
        Some(ActionError::Conflict)
    );
    // Without the grant, and from another company, the same answer as for a missing file.
    for token in [&NOGRANT_TOKEN, &FOREIGN_TOKEN] {
        let ctx = Ctx {
            pool: &pool,
            session_hash: token,
        };
        let err = run::<Probe>(
            &ctx,
            Op {
                id: Some(id),
                ..op("fail")
            },
        )
        .await
        .err();
        assert!(matches!(
            err,
            Some(ActionError::Denied | ActionError::NotFound)
        ));
    }
    assert_eq!(
        run::<Probe>(
            &boss(&pool),
            Op {
                id: Some(Uuid::now_v7()),
                ..op("info")
            }
        )
        .await
        .err(),
        Some(ActionError::NotFound)
    );
    assert_eq!(counts(&pool).await, before);
    assert_eq!(state(&pool, id).await, "reserved");
}

#[sqlx::test(migrations = "../../migrations/core")]
async fn quota_counts_held_files_and_failing_releases_it(pool: PgPool) {
    seed(&pool).await;
    set_quota(&pool, 100).await;
    let first = reserve(&pool, 60).await.unwrap();
    assert_eq!(reserve(&pool, 41).await.err(), Some(ActionError::Conflict));
    let second = reserve(&pool, 40).await.unwrap();
    assert_eq!(reserve(&pool, 1).await.err(), Some(ActionError::Conflict));
    run::<Probe>(
        &boss(&pool),
        Op {
            id: Some(first),
            ..op("fail")
        },
    )
    .await
    .unwrap();
    let third = reserve(&pool, 60).await.unwrap();
    assert_ne!(second, third);
    // Failing twice is harmless.
    run::<Probe>(
        &boss(&pool),
        Op {
            id: Some(first),
            ..op("fail")
        },
    )
    .await
    .unwrap();
}

#[sqlx::test(migrations = "../../migrations/core")]
async fn two_reservations_racing_for_the_last_bytes_cannot_both_win(pool: PgPool) {
    seed(&pool).await;
    set_quota(&pool, 100).await;
    let (a, b) = tokio::join!(reserve(&pool, 60), reserve(&pool, 60));
    assert_eq!(
        [a.is_ok(), b.is_ok()].iter().filter(|ok| **ok).count(),
        1,
        "{a:?} {b:?}"
    );
    let held: i64 = sqlx::query_scalar("SELECT sum(size_bytes)::bigint FROM file_object")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(held, 60);
}

#[sqlx::test(migrations = "../../migrations/core")]
async fn a_taken_final_key_keeps_the_bytes_quarantined_and_a_ready_file_cannot_fail(pool: PgPool) {
    seed(&pool).await;
    let d = dirs();
    let key = ObjectKey::generate();
    let first = stage(&d, 64);
    d.objects
        .move_staged(&d.staging, &first, &key)
        .expect("first move");
    let second = stage(&d, 80);
    let id = reserve(&pool, 80).await.unwrap();
    run::<Probe>(&boss(&pool), staged_op("quarantine", id, &second, &key))
        .await
        .unwrap();
    assert_eq!(
        files::promote_bytes(&d.staging, &d.objects, &second, &key, ScanResult::Clean).err(),
        Some(ActionError::Conflict)
    );
    assert_eq!(state(&pool, id).await, "quarantined");
    // The staged bytes are still there to discard: the refused move did not consume them.
    assert!(d.staging.discard(&second.key).is_ok());
    // A ready file stays ready.
    let ok_key = ObjectKey::generate();
    let third = stage(&d, 90);
    let ready_id = reserve(&pool, 90).await.unwrap();
    run::<Probe>(
        &boss(&pool),
        staged_op("quarantine", ready_id, &third, &ok_key),
    )
    .await
    .unwrap();
    let moved =
        files::promote_bytes(&d.staging, &d.objects, &third, &ok_key, ScanResult::Clean).unwrap();
    run::<Probe>(
        &boss(&pool),
        Op {
            object_key: Some(moved.key.as_str().to_owned()),
            ..staged_op("ready", ready_id, &third, &ok_key)
        },
    )
    .await
    .unwrap();
    assert_eq!(
        run::<Probe>(
            &boss(&pool),
            Op {
                id: Some(ready_id),
                ..op("fail")
            }
        )
        .await
        .err(),
        Some(ActionError::Conflict)
    );
    assert_eq!(state(&pool, ready_id).await, "ready");
}

#[sqlx::test(migrations = "../../migrations/core")]
async fn old_reservations_expire_and_recent_or_staged_ones_do_not(pool: PgPool) {
    seed(&pool).await;
    let stale = reserve(&pool, 10).await.unwrap();
    let fresh = reserve(&pool, 10).await.unwrap();
    sqlx::query("UPDATE file_object SET created_at = now() - interval '2 hours' WHERE id=$1")
        .bind(stale)
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(
        run::<Probe>(
            &boss(&pool),
            Op {
                secs: 5,
                ..op("expire")
            }
        )
        .await
        .err(),
        Some(ActionError::Invalid)
    );
    let released = run::<Probe>(
        &boss(&pool),
        Op {
            secs: 3600,
            ..op("expire")
        },
    )
    .await
    .unwrap();
    assert_eq!(released, "1");
    assert_eq!(state(&pool, stale).await, "failed");
    assert_eq!(state(&pool, fresh).await, "reserved");
}

#[sqlx::test(migrations = "../../migrations/core")]
async fn the_sweep_removes_only_object_files_no_row_needs(pool: PgPool) {
    seed(&pool).await;
    let d = dirs();
    let root = d._objects_tmp.path().to_path_buf();
    let put = |age_secs: u64| {
        let key = ObjectKey::generate();
        let path = root.join(key.as_str());
        let file = std::fs::File::create_new(&path).unwrap();
        std::fs::set_permissions(&path, std::os::unix::fs::PermissionsExt::from_mode(0o600))
            .unwrap();
        file.set_modified(std::time::SystemTime::now() - std::time::Duration::from_secs(age_secs))
            .unwrap();
        key
    };
    let row = |key: &ObjectKey, state: &str| {
        let key = key.as_str().to_owned();
        let pool = pool.clone();
        let state = state.to_owned();
        async move {
            sqlx::query(
                "INSERT INTO file_object (id, created_by, company_id, size_bytes, detected_type, state, storage_key, ready_at)
                 VALUES (gen_random_uuid(), $1, $2, 10, 'png', $3, $4, CASE WHEN $3 = 'ready' THEN now() END)",
            )
            .bind(BOSS)
            .bind(CO1)
            .bind(state)
            .bind(key)
            .execute(&pool)
            .await
            .unwrap();
        }
    };
    let ready = put(7200);
    let quarantined = put(7200);
    let failed = put(7200);
    let missing = put(7200);
    let recent_orphan = put(5);
    row(&ready, "ready").await;
    row(&quarantined, "quarantined").await;
    row(&failed, "failed").await;
    // A stray file that is not a key is left alone.
    std::fs::write(root.join("notes.txt"), b"x").unwrap();

    assert_eq!(
        files::sweep_orphan_objects(&pool, &d.objects, 5)
            .await
            .err(),
        Some(ActionError::Invalid)
    );
    assert_eq!(
        files::sweep_orphan_objects(&pool, &d.objects, 3600)
            .await
            .unwrap(),
        2
    );
    let there = |key: &ObjectKey| root.join(key.as_str()).exists();
    assert!(there(&ready) && there(&quarantined) && there(&recent_orphan));
    assert!(!there(&failed) && !there(&missing));
    assert!(root.join("notes.txt").exists());
    // Repeating it finds nothing more.
    assert_eq!(
        files::sweep_orphan_objects(&pool, &d.objects, 3600)
            .await
            .unwrap(),
        0
    );
}

#[sqlx::test(migrations = "../../migrations/core")]
async fn failing_a_quarantined_file_releases_its_quota_and_keeps_its_key(pool: PgPool) {
    seed(&pool).await;
    set_quota(&pool, 100).await;
    let d = dirs();
    let staged = stage(&d, 64);
    let key = ObjectKey::generate();
    let id = reserve(&pool, 64).await.unwrap();
    run::<Probe>(&boss(&pool), staged_op("quarantine", id, &staged, &key))
        .await
        .unwrap();
    // The quota is held while it is quarantined.
    assert_eq!(reserve(&pool, 40).await.err(), Some(ActionError::Conflict));
    let fail = Op {
        id: Some(id),
        ..op("fail")
    };
    run::<Probe>(&boss(&pool), fail.clone()).await.unwrap();
    assert_eq!(state(&pool, id).await, "failed");
    let kept: Option<String> =
        sqlx::query_scalar("SELECT storage_key FROM file_object WHERE id=$1")
            .bind(id)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(kept.as_deref(), Some(key.as_str()));
    // Failing again is harmless and writes no second state change.
    run::<Probe>(&boss(&pool), fail).await.unwrap();
    assert_eq!(state(&pool, id).await, "failed");
    // The quota came back.
    reserve(&pool, 40).await.unwrap();
}

/// A stand-in scanner that answers every INSTREAM with `reply`, after reading the whole stream.
async fn fake_scanner(
    path: &std::path::Path,
    reply: &'static [u8],
) -> tokio::task::JoinHandle<Vec<u8>> {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let listener = tokio::net::UnixListener::bind(path).unwrap();
    tokio::spawn(async move {
        let (mut conn, _) = listener.accept().await.unwrap();
        let mut command = [0u8; 10];
        conn.read_exact(&mut command).await.unwrap();
        assert_eq!(&command, b"zINSTREAM\0");
        let mut received = Vec::new();
        loop {
            let mut len = [0u8; 4];
            conn.read_exact(&mut len).await.unwrap();
            let len = u32::from_be_bytes(len) as usize;
            if len == 0 {
                break;
            }
            let mut chunk = vec![0u8; len];
            conn.read_exact(&mut chunk).await.unwrap();
            received.extend_from_slice(&chunk);
        }
        conn.write_all(reply).await.unwrap();
        received
    })
}

fn scratch(name: &str) -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!("bb-scan-{}-{name}", std::process::id()));
    let _ = std::fs::remove_file(&dir);
    dir
}

#[tokio::test]
async fn the_scanner_client_sends_every_byte_and_maps_the_answer() {
    let d = dirs();
    let staged = stage(&d, 150_000);
    for (reply, want) in [
        (&b"stream: OK\0"[..], ScanResult::Clean),
        (
            &b"stream: Eicar-Test-Signature FOUND\0"[..],
            ScanResult::Infected,
        ),
        (
            &b"INSTREAM size limit exceeded. ERROR\0"[..],
            ScanResult::Unavailable,
        ),
        (&b"garbage"[..], ScanResult::Unavailable),
        (&b""[..], ScanResult::Unavailable),
    ] {
        let socket = scratch("reply");
        let server = fake_scanner(&socket, Box::leak(reply.to_vec().into_boxed_slice())).await;
        let got = files::scan_at(
            &socket,
            d.staging.open_staged(&staged.key).unwrap(),
            std::time::Duration::from_secs(5),
        )
        .await;
        assert_eq!(got, want, "{reply:?}");
        assert_eq!(server.await.unwrap().len() as u64, staged.byte_count);
        let _ = std::fs::remove_file(&socket);
    }
}

#[tokio::test]
async fn a_missing_a_silent_or_a_hung_up_scanner_is_unavailable() {
    use tokio::io::AsyncReadExt;
    let d = dirs();
    let staged = stage(&d, 64);
    let open = || d.staging.open_staged(&staged.key).unwrap();
    let t = std::time::Duration::from_millis(300);
    // Nothing listening.
    assert_eq!(
        files::scan_at(&scratch("none"), open(), t).await,
        ScanResult::Unavailable
    );
    // Accepts and never answers: the timeout turns it into Unavailable.
    let socket = scratch("silent");
    let listener = tokio::net::UnixListener::bind(&socket).unwrap();
    let hold = tokio::spawn(async move {
        let (mut conn, _) = listener.accept().await.unwrap();
        let mut sink = Vec::new();
        let _ = conn.read_to_end(&mut sink).await;
    });
    assert_eq!(
        files::scan_at(&socket, open(), t).await,
        ScanResult::Unavailable
    );
    hold.abort();
    // Unset: Unavailable without connecting anywhere.
    assert_eq!(files::scan(open()).await, ScanResult::Unavailable);
    let _ = std::fs::remove_file(&socket);
}

#[test]
fn adopting_re_verifies_what_is_on_disk() {
    let d = dirs();
    let staged = stage(&d, 64);
    let again = d.staging.adopt(&staged.key).unwrap();
    assert_eq!(
        (again.kind, again.byte_count, again.identity),
        (staged.kind, staged.byte_count, staged.identity)
    );
    // A key nothing was staged under, and a staged file that is not a PNG/JPEG/PDF.
    assert!(
        d.staging
            .adopt(&crate::upload::StagingKey::generate())
            .is_err()
    );
    let key = crate::upload::StagingKey::generate();
    let path = d.staging_path.join(key.as_str());
    std::fs::write(&path, b"not an allowed type at all").unwrap();
    std::fs::set_permissions(&path, std::os::unix::fs::PermissionsExt::from_mode(0o600)).unwrap();
    assert!(d.staging.adopt(&key).is_err());
    // An object is adopted only with its exact size.
    let object = ObjectKey::generate();
    let moved =
        files::promote_bytes(&d.staging, &d.objects, &staged, &object, ScanResult::Clean).unwrap();
    assert!(d.objects.adopt(&object, staged.byte_count).is_ok());
    assert!(d.objects.adopt(&object, staged.byte_count + 1).is_err());
    assert_eq!(moved.byte_count, staged.byte_count);
    assert!(d.objects.open_object(&object).is_ok());
    assert!(d.objects.open_object(&ObjectKey::generate()).is_err());
}
