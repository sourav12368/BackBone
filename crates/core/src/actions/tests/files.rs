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
}

fn dirs() -> Dirs {
    let staging_tmp = TempDir::new_private();
    let objects_tmp = TempDir::new_private();
    let staging = PrivateStagingDir::open(staging_tmp.path()).unwrap();
    let objects = PrivateObjectDir::open(objects_tmp.path()).unwrap();
    Dirs {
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
    assert_eq!(files::scan_staged(), ScanResult::Unavailable);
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
