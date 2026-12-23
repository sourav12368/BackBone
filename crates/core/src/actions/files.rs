//! Private attachment metadata, quota and the scan gate (decisions 0034 and 0038).
//!
//! A plugin's own authorised action calls these inside its transaction, after it has checked
//! the person's current permission, scope and membership. Every function binds to the
//! caller's company, so another company's file is `NotFound`, the same as a missing one.
//! Bytes never pass through here: `PrivateStagingDir` and `PrivateObjectDir` hold them.

use super::*;
use crate::upload::{
    MovedObject, ObjectKey, PrivateObjectDir, PrivateStagingDir, StagedUpload, UploadKind,
};

/// What the scan gate decided about staged bytes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScanResult {
    Clean,
    Infected,
    /// No scanner, or it failed or timed out. Treated as "not clean": the file stays put.
    Unavailable,
}

/// How long the whole scan may take before it counts as unavailable.
const SCAN_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(30);

/// Scans a staged file with the scanner at the socket named by `SCAN_SOCKET` (decision 0038).
/// With the setting unset, or the scanner failing, refusing or timing out, the answer is
/// `Unavailable` and the file stays where it is.
pub async fn scan(file: std::fs::File) -> ScanResult {
    match std::env::var_os("SCAN_SOCKET") {
        Some(path) if !path.is_empty() => {
            scan_at(std::path::Path::new(&path), file, SCAN_TIMEOUT).await
        }
        _ => ScanResult::Unavailable,
    }
}

/// The clamd `INSTREAM` exchange: the bytes go in length-prefixed chunks, a zero length ends
/// them, and the answer is `stream: OK`, `stream: <name> FOUND` or an error. Anything else, and
/// any I/O failure, is `Unavailable`: a file is only clean if the scanner said so.
pub async fn scan_at(
    socket: &std::path::Path,
    file: std::fs::File,
    timeout: std::time::Duration,
) -> ScanResult {
    match tokio::time::timeout(timeout, instream(socket, file)).await {
        Ok(Ok(result)) => result,
        _ => ScanResult::Unavailable,
    }
}

async fn instream(socket: &std::path::Path, file: std::fs::File) -> std::io::Result<ScanResult> {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let mut stream = tokio::net::UnixStream::connect(socket).await?;
    stream.write_all(b"zINSTREAM\0").await?;
    let mut file = tokio::fs::File::from_std(file);
    let mut buf = vec![0u8; 64 * 1024];
    loop {
        let n = file.read(&mut buf).await?;
        if n == 0 {
            break;
        }
        stream.write_all(&(n as u32).to_be_bytes()).await?;
        stream.write_all(&buf[..n]).await?;
    }
    stream.write_all(&0u32.to_be_bytes()).await?;
    stream.flush().await?;
    let mut answer = Vec::new();
    // The reply is short; bound it so a misbehaving peer cannot make us buffer without end.
    stream.take(4096).read_to_end(&mut answer).await?;
    let text = String::from_utf8_lossy(&answer);
    let text = text.trim_end_matches(['\0', '\n']);
    Ok(if text == "stream: OK" {
        ScanResult::Clean
    } else if text.ends_with(" FOUND") {
        ScanResult::Infected
    } else {
        ScanResult::Unavailable
    })
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FileState {
    Reserved,
    Quarantined,
    Ready,
    Failed,
}

impl FileState {
    fn parse(raw: &str) -> Result<Self, ActionError> {
        match raw {
            "reserved" => Ok(Self::Reserved),
            "quarantined" => Ok(Self::Quarantined),
            "ready" => Ok(Self::Ready),
            "failed" => Ok(Self::Failed),
            _ => Err(ActionError::Storage),
        }
    }
}

/// Only metadata: no path, no handle, no name.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileInfo {
    pub id: Uuid,
    pub size_bytes: i64,
    pub state: FileState,
}

fn session_only(access: &Access) -> Result<(), ActionError> {
    if access.session_id.is_none() || access.consumer.is_some() || access.actor.is_nil() {
        return Err(ActionError::Denied);
    }
    Ok(())
}

fn kind_name(kind: UploadKind) -> &'static str {
    match kind {
        UploadKind::Pdf => "pdf",
        UploadKind::Png => "png",
        UploadKind::Jpeg => "jpeg",
    }
}

/// Hold quota for a file of `size_bytes`. The company row is locked first, so reservations
/// for one company queue behind each other and cannot both pass the check.
pub async fn reserve(
    access: &Access,
    tx: &mut Tx<'_>,
    size_bytes: i64,
) -> Result<Uuid, ActionError> {
    session_only(access)?;
    if !(1..=crate::upload::MAX_UPLOAD_BYTES as i64).contains(&size_bytes) {
        return Err(ActionError::Invalid);
    }
    let company = access.company_id(tx).await?;
    let quota = sqlx::query_scalar!(
        "SELECT file_quota_bytes FROM company WHERE id = $1 FOR UPDATE",
        company
    )
    .fetch_one(&mut **tx)
    .await?;
    let held = sqlx::query_scalar!(
        r#"SELECT COALESCE(sum(size_bytes), 0)::bigint AS "held!" FROM file_object
           WHERE company_id = $1 AND state IN ('reserved', 'quarantined', 'ready')"#,
        company
    )
    .fetch_one(&mut **tx)
    .await?;
    if held.saturating_add(size_bytes) > quota {
        return Err(ActionError::Conflict);
    }
    let id = Uuid::now_v7();
    sqlx::query!(
        "INSERT INTO file_object (id, created_by, company_id, size_bytes) VALUES ($1, $2, $3, $4)",
        id,
        access.actor,
        company,
        size_bytes
    )
    .execute(&mut **tx)
    .await?;
    Ok(id)
}

/// The staged bytes exist and match the reservation: record their type and final key and
/// keep them quarantined. Repeating it with the same key does nothing.
pub async fn quarantine(
    access: &Access,
    tx: &mut Tx<'_>,
    id: Uuid,
    staged: &StagedUpload,
    key: &ObjectKey,
) -> Result<(), ActionError> {
    session_only(access)?;
    let company = access.company_id(tx).await?;
    let row = lock(tx, id, company).await?;
    let size = i64::try_from(staged.byte_count).map_err(|_| ActionError::Invalid)?;
    if row.size_bytes != size {
        return Err(ActionError::Invalid);
    }
    match row.state {
        FileState::Reserved => {}
        FileState::Quarantined if row.storage_key.as_deref() == Some(key.as_str()) => {
            return Ok(());
        }
        _ => return Err(ActionError::Conflict),
    }
    sqlx::query!(
        "UPDATE file_object SET state='quarantined', detected_type=$2, storage_key=$3
         WHERE id=$1 AND company_id=$4",
        id,
        kind_name(staged.kind),
        key.as_str(),
        company
    )
    .execute(&mut **tx)
    .await?;
    Ok(())
}

/// Mark a quarantined file `ready`, only for the key the bytes were moved to, and only once
/// the caller holds the result of a move that succeeded. Repeating it does nothing.
pub async fn mark_ready(
    access: &Access,
    tx: &mut Tx<'_>,
    id: Uuid,
    moved: &MovedObject,
) -> Result<(), ActionError> {
    session_only(access)?;
    let company = access.company_id(tx).await?;
    let row = lock(tx, id, company).await?;
    if row.storage_key.as_deref() != Some(moved.key.as_str()) {
        return Err(ActionError::Conflict);
    }
    match row.state {
        FileState::Ready => return Ok(()),
        FileState::Quarantined => {}
        _ => return Err(ActionError::Conflict),
    }
    sqlx::query!(
        "UPDATE file_object SET state='ready', ready_at=clock_timestamp()
         WHERE id=$1 AND company_id=$2",
        id,
        company
    )
    .execute(&mut **tx)
    .await?;
    Ok(())
}

/// Give up on a file that is not `ready` and release its quota. A `ready` file is never
/// failed here: unlinking one is a retention decision. Repeating it does nothing.
pub async fn fail(access: &Access, tx: &mut Tx<'_>, id: Uuid) -> Result<(), ActionError> {
    session_only(access)?;
    let company = access.company_id(tx).await?;
    let row = lock(tx, id, company).await?;
    match row.state {
        FileState::Failed => return Ok(()),
        FileState::Ready => return Err(ActionError::Conflict),
        _ => {}
    }
    sqlx::query!(
        "UPDATE file_object SET state='failed' WHERE id=$1 AND company_id=$2",
        id,
        company
    )
    .execute(&mut **tx)
    .await?;
    Ok(())
}

/// Fail reservations of the caller's company older than `max_age_secs` that never got their
/// bytes staged, so their quota comes back. Returns how many were released.
pub async fn expire_reserved(
    access: &Access,
    tx: &mut Tx<'_>,
    max_age_secs: i64,
) -> Result<u64, ActionError> {
    session_only(access)?;
    if max_age_secs < 60 {
        return Err(ActionError::Invalid);
    }
    let company = access.company_id(tx).await?;
    let released = sqlx::query!(
        "UPDATE file_object SET state='failed'
         WHERE company_id=$1 AND state='reserved'
           AND created_at < clock_timestamp() - make_interval(secs => $2::double precision)",
        company,
        max_age_secs as f64
    )
    .execute(&mut **tx)
    .await?;
    Ok(released.rows_affected())
}

/// Maintenance for every company, run by the process itself with no person: fail reservations
/// older than `max_age_secs` that never got bytes, so their quota comes back. Returns how many.
pub async fn expire_all_reserved(
    pool: &sqlx::PgPool,
    max_age_secs: i64,
) -> Result<u64, ActionError> {
    if max_age_secs < 60 {
        return Err(ActionError::Invalid);
    }
    let released = sqlx::query!(
        "UPDATE file_object SET state='failed'
         WHERE state='reserved'
           AND created_at < clock_timestamp() - make_interval(secs => $1::double precision)",
        max_age_secs as f64
    )
    .execute(pool)
    .await?;
    Ok(released.rows_affected())
}

/// Maintenance with no person: deletes object files that no file row needs. A file is needed
/// only while its row is `quarantined` or `ready` under that key; bytes whose row is failed or
/// missing (a move that was never published) are removed. Files changed in the last
/// `min_age_secs` are left alone, so a move that is about to be published is never touched.
/// Returns how many were removed.
pub async fn sweep_orphan_objects(
    pool: &sqlx::PgPool,
    objects: &crate::upload::PrivateObjectDir,
    min_age_secs: u64,
) -> Result<u64, ActionError> {
    if min_age_secs < 60 {
        return Err(ActionError::Invalid);
    }
    let now = std::time::SystemTime::now();
    let old: Vec<crate::upload::ObjectKey> = objects
        .list()
        .map_err(|_| ActionError::Storage)?
        .into_iter()
        .filter(|(_, changed)| {
            now.duration_since(*changed)
                .is_ok_and(|age| age.as_secs() >= min_age_secs)
        })
        .map(|(key, _)| key)
        .collect();
    let names: Vec<String> = old.iter().map(|key| key.as_str().to_owned()).collect();
    let needed: std::collections::HashSet<String> = sqlx::query_scalar!(
        r#"SELECT storage_key AS "storage_key!" FROM file_object
           WHERE storage_key = ANY($1) AND state IN ('quarantined', 'ready')"#,
        &names
    )
    .fetch_all(pool)
    .await?
    .into_iter()
    .collect();
    let mut removed = 0;
    for key in old {
        if !needed.contains(key.as_str()) && objects.remove(&key).is_ok() {
            removed += 1;
        }
    }
    Ok(removed)
}

/// The file's metadata, or `NotFound` whether it is missing or belongs to another company.
pub async fn info(access: &Access, tx: &mut Tx<'_>, id: Uuid) -> Result<FileInfo, ActionError> {
    session_only(access)?;
    let company = access.company_id(tx).await?;
    let row = sqlx::query!(
        "SELECT size_bytes, state FROM file_object WHERE id=$1 AND company_id=$2",
        id,
        company
    )
    .fetch_optional(&mut **tx)
    .await?
    .ok_or(ActionError::NotFound)?;
    Ok(FileInfo {
        id,
        size_bytes: row.size_bytes,
        state: FileState::parse(&row.state)?,
    })
}

/// Move quarantined bytes to their final key if, and only if, the scan was clean. Any other
/// result, or a failed move, leaves the staged bytes where they are. Touches no database:
/// call it between the two transactions, then pass its result to [`mark_ready`].
pub fn promote_bytes(
    staging: &PrivateStagingDir,
    objects: &PrivateObjectDir,
    staged: &StagedUpload,
    key: &ObjectKey,
    scan: ScanResult,
) -> Result<MovedObject, ActionError> {
    if scan != ScanResult::Clean {
        return Err(ActionError::Denied);
    }
    objects
        .move_staged(staging, staged, key)
        .map_err(|_| ActionError::Conflict)
}

/// Where file bytes live: a private staging directory and a private object directory on the
/// same volume, set once when the process starts.
#[derive(Clone)]
pub struct FileStores {
    pub staging: PrivateStagingDir,
    pub objects: PrivateObjectDir,
}

static STORES: std::sync::RwLock<Option<std::sync::Arc<FileStores>>> = std::sync::RwLock::new(None);

impl FileStores {
    /// Opens `<FILES_DIR>/staging` and `<FILES_DIR>/objects`, creating them owner-only if they
    /// are missing. `None` when `FILES_DIR` is unset: uploads are then off.
    pub fn from_env() -> Result<Option<Self>, ActionError> {
        let Some(root) = std::env::var_os("FILES_DIR").filter(|v| !v.is_empty()) else {
            return Ok(None);
        };
        Self::open(std::path::Path::new(&root)).map(Some)
    }

    /// Opens `<root>/staging` and `<root>/objects`, creating them owner-only if missing.
    pub fn open(root: &std::path::Path) -> Result<Self, ActionError> {
        use std::os::unix::fs::DirBuilderExt;
        let make = |name: &str| -> Result<std::path::PathBuf, ActionError> {
            let path = root.join(name);
            let mut builder = std::fs::DirBuilder::new();
            builder.recursive(true).mode(0o700);
            builder.create(&path).map_err(|_| ActionError::Storage)?;
            Ok(path)
        };
        let staging =
            PrivateStagingDir::open(make("staging")?).map_err(|_| ActionError::Storage)?;
        let objects = PrivateObjectDir::open(make("objects")?).map_err(|_| ActionError::Storage)?;
        Ok(Self { staging, objects })
    }

    /// Makes these the stores every file action uses.
    pub fn install(self) {
        *STORES.write().unwrap_or_else(|e| e.into_inner()) = Some(std::sync::Arc::new(self));
    }

    /// The installed stores, or `Unavailable`-style failure when uploads are off.
    pub fn current() -> Result<std::sync::Arc<Self>, ActionError> {
        STORES
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
            .ok_or(ActionError::Storage)
    }
}

/// Staged bytes that a person's request wrote are checked again and recorded as quarantined
/// for this file, under a fresh object key that is returned. Repeating it for a file that is
/// already quarantined is a `Conflict`, because the first call chose the key.
pub async fn stage_uploaded(
    access: &Access,
    tx: &mut Tx<'_>,
    id: Uuid,
    staging_key: &crate::upload::StagingKey,
) -> Result<ObjectKey, ActionError> {
    let stores = FileStores::current()?;
    let staged = stores
        .staging
        .adopt(staging_key)
        .map_err(|_| ActionError::Invalid)?;
    let key = ObjectKey::generate();
    quarantine(access, tx, id, &staged, &key).await?;
    Ok(key)
}

/// The key a quarantined file will be moved to, or `NotFound`.
pub async fn quarantined_key(
    access: &Access,
    tx: &mut Tx<'_>,
    id: Uuid,
) -> Result<ObjectKey, ActionError> {
    session_only(access)?;
    let company = access.company_id(tx).await?;
    let row = lock(tx, id, company).await?;
    match (row.state, row.storage_key) {
        (FileState::Quarantined, Some(key)) => {
            ObjectKey::parse(&key).map_err(|_| ActionError::Storage)
        }
        _ => Err(ActionError::NotFound),
    }
}

/// Marks a quarantined file ready once its bytes are really in the object directory at the
/// recorded key with the reserved size. Repeating it does nothing.
pub async fn publish(access: &Access, tx: &mut Tx<'_>, id: Uuid) -> Result<(), ActionError> {
    session_only(access)?;
    let company = access.company_id(tx).await?;
    let row = lock(tx, id, company).await?;
    let key = match (&row.state, &row.storage_key) {
        (FileState::Ready, _) => return Ok(()),
        (FileState::Quarantined, Some(key)) => {
            ObjectKey::parse(key).map_err(|_| ActionError::Storage)?
        }
        _ => return Err(ActionError::Conflict),
    };
    let size = u64::try_from(row.size_bytes).map_err(|_| ActionError::Storage)?;
    let moved = FileStores::current()?
        .objects
        .adopt(&key, size)
        .map_err(|_| ActionError::Conflict)?;
    mark_ready(access, tx, id, &moved).await
}

/// How a scan-and-move attempt ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Promotion {
    /// Clean, and now at its object key.
    Moved,
    Infected,
    /// The scanner could not say, or the bytes could not be checked or moved.
    Failed,
}

/// Scans the staged bytes and, only if the scan says clean, moves them to `object_key`.
/// Touches no database: call it between the transaction that quarantined the file and the one
/// that publishes it.
pub async fn scan_and_promote(
    staging_key: &crate::upload::StagingKey,
    object_key: &ObjectKey,
) -> Promotion {
    let Ok(stores) = FileStores::current() else {
        return Promotion::Failed;
    };
    let Ok(staged) = stores.staging.adopt(staging_key) else {
        return Promotion::Failed;
    };
    let Ok(handle) = stores.staging.open_staged(staging_key) else {
        return Promotion::Failed;
    };
    match scan(handle).await {
        ScanResult::Infected => Promotion::Infected,
        ScanResult::Unavailable => Promotion::Failed,
        ScanResult::Clean => {
            match promote_bytes(
                &stores.staging,
                &stores.objects,
                &staged,
                object_key,
                ScanResult::Clean,
            ) {
                Ok(_) => Promotion::Moved,
                Err(_) => Promotion::Failed,
            }
        }
    }
}

/// Deletes staged bytes that will not be used. Missing bytes are fine.
pub fn discard_staged(staging_key: &crate::upload::StagingKey) {
    if let Ok(stores) = FileStores::current() {
        let _ = stores.staging.discard(staging_key);
    }
}

/// A ready file's key and type, for the download handler. `NotFound` unless it is `ready`.
pub async fn ready_object(
    access: &Access,
    tx: &mut Tx<'_>,
    id: Uuid,
) -> Result<(ObjectKey, &'static str), ActionError> {
    session_only(access)?;
    let company = access.company_id(tx).await?;
    let row = sqlx::query!(
        "SELECT state, storage_key, detected_type FROM file_object WHERE id=$1 AND company_id=$2",
        id,
        company
    )
    .fetch_optional(&mut **tx)
    .await?
    .ok_or(ActionError::NotFound)?;
    if FileState::parse(&row.state)? != FileState::Ready {
        return Err(ActionError::NotFound);
    }
    let key = row
        .storage_key
        .as_deref()
        .and_then(|k| ObjectKey::parse(k).ok())
        .ok_or(ActionError::Storage)?;
    let content_type = match row.detected_type.as_deref() {
        Some("pdf") => "application/pdf",
        Some("png") => "image/png",
        Some("jpeg") => "image/jpeg",
        _ => return Err(ActionError::Storage),
    };
    Ok((key, content_type))
}

/// Opens a ready object for reading. The key comes from [`ready_object`] inside an action.
pub fn open_object(key: &ObjectKey) -> Result<std::fs::File, ActionError> {
    FileStores::current()?
        .objects
        .open_object(key)
        .map_err(|_| ActionError::NotFound)
}

struct Locked {
    size_bytes: i64,
    state: FileState,
    storage_key: Option<String>,
}

async fn lock(tx: &mut Tx<'_>, id: Uuid, company: Uuid) -> Result<Locked, ActionError> {
    let row = sqlx::query!(
        "SELECT size_bytes, state, storage_key FROM file_object
         WHERE id=$1 AND company_id=$2 FOR UPDATE",
        id,
        company
    )
    .fetch_optional(&mut **tx)
    .await?
    .ok_or(ActionError::NotFound)?;
    Ok(Locked {
        size_bytes: row.size_bytes,
        state: FileState::parse(&row.state)?,
        storage_key: row.storage_key,
    })
}
