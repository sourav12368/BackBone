//! Directory-relative POSIX primitives and opaque key validation for private uploads.
//!
//! All filesystem operations in the upload subsystem go through this module so
//! directory FDs are validated with `O_DIRECTORY | O_NOFOLLOW`, entries are
//! accessed strictly relative to verified directory FDs via safe `rustix` APIs,
//! symlinks are refused, and moves fail closed unless single-syscall
//! same-volume no-replace rename (`renameat_with(..., RenameFlags::NOREPLACE)`)
//! is supported.

use std::ffi::{CStr, CString};
use std::fs::File;
use std::io::ErrorKind;
use std::os::fd::OwnedFd;
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;

use chacha20poly1305::aead::{OsRng, rand_core::RngCore};

use super::{MAX_UPLOAD_BYTES, UploadError};

pub(super) const OPAQUE_KEY_BYTES: usize = 32;

/// Generate a fresh 256-bit random opaque lowercase hexadecimal key.
pub(super) fn generate_opaque_key() -> String {
    let mut bytes = [0u8; OPAQUE_KEY_BYTES];
    OsRng.fill_bytes(&mut bytes);
    hex::encode(bytes)
}

/// Validate a 64-character lowercase hexadecimal opaque key (refusing paths,
/// separators, traversal segments, uppercase, and NUL bytes).
pub(super) fn validate_opaque_key(raw: &str) -> Result<(), UploadError> {
    if raw.len() != OPAQUE_KEY_BYTES * 2
        || !raw.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
    {
        return Err(UploadError::InvalidKey);
    }
    Ok(())
}

pub(super) fn key_to_cstr(key: &str) -> Result<CString, UploadError> {
    validate_opaque_key(key)?;
    CString::new(key).map_err(|_| UploadError::InvalidKey)
}

/// Verified POSIX file identity for an owner-only regular file.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct ObjectIdentity {
    pub device_id: u64,
    pub inode: u64,
    pub byte_count: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct DirStat {
    pub dev: u64,
    pub ino: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct FileStat {
    pub dev: u64,
    pub ino: u64,
    pub mode: u32,
    pub uid: u32,
    pub nlink: u64,
    pub size: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum EntryKind {
    Regular,
    Directory,
    Symlink,
    Other,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct EntryStat {
    pub kind: EntryKind,
    pub dev: u64,
    pub ino: u64,
    pub mode: u32,
    pub uid: u32,
    pub nlink: u64,
}

/// Verified handle to an existing private `0o700` directory owned by the
/// current effective user and opened with `O_DIRECTORY | O_NOFOLLOW`.
#[derive(Clone)]
pub(super) struct VerifiedDir {
    root: PathBuf,
    fd: Arc<OwnedFd>,
    dev: u64,
    ino: u64,
    #[cfg(test)]
    dev_override: Option<u64>,
}

impl VerifiedDir {
    pub fn open(path: &Path) -> Result<Self, UploadError> {
        let raw_bytes = path.as_os_str().as_encoded_bytes();
        if path.as_os_str().is_empty()
            || !path.is_absolute()
            || path
                .components()
                .any(|c| matches!(c, Component::ParentDir | Component::CurDir))
            || raw_bytes
                .split(|&b| b == b'/')
                .any(|seg| seg == b"." || seg == b"..")
        {
            return Err(UploadError::UntrustedDirectory);
        }

        // Refuse symlinks and non-directories at the caller-supplied path before canonicalizing.
        let initial_stat = lstat_path(path)?;
        verify_owner_only_dir_entry(initial_stat)?;

        let canonical = std::fs::canonicalize(path)?;
        let fd = open_dir_nofollow(&canonical)?;
        let fd_stat = fstat_fd(&fd)?;
        verify_owner_only_dir_stat(fd_stat)?;

        let path_stat = lstat_path(&canonical)?;
        verify_owner_only_dir_entry(path_stat)?;
        if path_stat.dev != fd_stat.dev || path_stat.ino != fd_stat.ino {
            return Err(UploadError::UntrustedDirectory);
        }

        Ok(Self {
            root: canonical,
            fd: Arc::new(fd),
            dev: fd_stat.dev,
            ino: fd_stat.ino,
            #[cfg(test)]
            dev_override: None,
        })
    }

    pub fn root_path(&self) -> &Path {
        &self.root
    }

    pub fn dir_fd(&self) -> &OwnedFd {
        &self.fd
    }

    /// Verify that the directory FD and its canonical path still refer to the
    /// exact same non-symlink directory `(dev, ino)` (even if permissions changed).
    pub fn verify_same_dir_location(&self) -> Result<(), UploadError> {
        let fd_stat = fstat_fd(&self.fd)?;
        if !is_dir_mode(fd_stat.mode)
            || fd_stat.nlink == 0
            || fd_stat.dev != self.dev
            || fd_stat.ino != self.ino
        {
            return Err(UploadError::UntrustedDirectory);
        }

        let path_stat = lstat_path(&self.root)?;
        if path_stat.kind != EntryKind::Directory
            || path_stat.dev != self.dev
            || path_stat.ino != self.ino
        {
            return Err(UploadError::UntrustedDirectory);
        }

        Ok(())
    }

    /// Re-verify that the directory FD and its canonical path are still an
    /// intact, unlinked-free, owner-only `0o700` directory with unchanged `(dev, ino)`.
    pub fn verify(&self) -> Result<DirStat, UploadError> {
        let fd_stat = fstat_fd(&self.fd)?;
        verify_owner_only_dir_stat(fd_stat)?;
        if fd_stat.nlink == 0 || fd_stat.dev != self.dev || fd_stat.ino != self.ino {
            return Err(UploadError::UntrustedDirectory);
        }

        let path_stat = lstat_path(&self.root)?;
        verify_owner_only_dir_entry(path_stat)?;
        if path_stat.dev != self.dev || path_stat.ino != self.ino {
            return Err(UploadError::UntrustedDirectory);
        }

        Ok(DirStat {
            dev: self.effective_dev(),
            ino: self.ino,
        })
    }

    fn effective_dev(&self) -> u64 {
        #[cfg(test)]
        if let Some(dev) = self.dev_override {
            return dev;
        }
        self.dev
    }

    #[cfg(test)]
    pub(super) fn with_simulated_dev(&self, dev: u64) -> Self {
        let mut cloned = self.clone();
        cloned.dev_override = Some(dev);
        cloned
    }

    pub fn open_exclusive_owner_only(&self, key: &str) -> Result<File, UploadError> {
        let name = key_to_cstr(key)?;
        self.verify()?;
        openat_exclusive_owner_only(&self.fd, &name)
    }

    pub fn open_read_nofollow(&self, key: &str) -> Result<OwnedFd, UploadError> {
        let name = key_to_cstr(key)?;
        self.verify()?;
        openat_read_nofollow(&self.fd, &name)
    }

    pub fn stat_entry_nofollow(&self, key: &str) -> Result<Option<EntryStat>, UploadError> {
        let name = key_to_cstr(key)?;
        fstatat_nofollow(&self.fd, &name)
    }

    pub fn unlink_entry(&self, key: &str) -> Result<(), UploadError> {
        let name = key_to_cstr(key)?;
        unlinkat_entry(&self.fd, &name)
    }

    pub fn sync_dir(&self) -> Result<(), UploadError> {
        fsync_fd(&self.fd)
    }
}

pub(super) fn entry_matches_held_fd(
    fd: &impl std::os::fd::AsFd,
    dir: &VerifiedDir,
    key: &str,
) -> bool {
    if dir.verify_same_dir_location().is_err() {
        return false;
    }
    let Ok(Some(entry)) = dir.stat_entry_nofollow(key) else {
        return false;
    };
    if entry.kind != EntryKind::Regular {
        return false;
    }
    let Ok(file_stat) = fstat_fd(fd) else {
        return false;
    };
    file_stat.dev == entry.dev && file_stat.ino == entry.ino
}

pub(super) fn verify_owner_only_regular_file(
    fd: &impl std::os::fd::AsFd,
    dir: &VerifiedDir,
    key: &str,
    expected_bytes: Option<u64>,
) -> Result<ObjectIdentity, UploadError> {
    let entry = dir
        .stat_entry_nofollow(key)?
        .ok_or(UploadError::Io(ErrorKind::NotFound))?;
    if entry.kind != EntryKind::Regular {
        return Err(UploadError::UntrustedObject);
    }

    let file_stat = fstat_fd(fd)?;
    if file_stat.dev != entry.dev || file_stat.ino != entry.ino {
        return Err(UploadError::IdentityMismatch);
    }

    verify_file_stat_owner_only(file_stat, dir.verify()?.dev, expected_bytes)
}

pub(super) fn verify_file_stat_owner_only(
    stat: FileStat,
    expected_dir_dev: u64,
    expected_bytes: Option<u64>,
) -> Result<ObjectIdentity, UploadError> {
    if !is_regular_mode(stat.mode) {
        return Err(UploadError::UntrustedObject);
    }
    if stat.uid != current_euid() {
        return Err(UploadError::UntrustedObject);
    }
    if (stat.mode & 0o7777) != 0o600 {
        return Err(UploadError::UntrustedObject);
    }
    if stat.nlink != 1 {
        return Err(UploadError::UntrustedObject);
    }
    if stat.dev != expected_dir_dev {
        return Err(UploadError::CrossVolume);
    }
    if let Some(expected) = expected_bytes
        && (expected == 0 || expected > MAX_UPLOAD_BYTES || stat.size != expected)
    {
        return Err(UploadError::IdentityMismatch);
    }
    Ok(ObjectIdentity {
        device_id: stat.dev,
        inode: stat.ino,
        byte_count: stat.size,
    })
}

#[cfg(unix)]
pub(super) fn enforce_owner_only_file_mode(fd: &impl std::os::fd::AsFd) -> Result<(), UploadError> {
    use rustix::fs::{Mode, fchmod};
    use rustix::io::retry_on_intr;

    let mode = Mode::from_raw_mode(0o600);
    retry_on_intr(|| fchmod(fd, mode)).map_err(map_errno)
}

#[cfg(not(unix))]
pub(super) fn enforce_owner_only_file_mode(_fd: &OwnedFd) -> Result<(), UploadError> {
    Err(UploadError::UntrustedDirectory)
}

pub(super) fn rename_no_replace(
    src_dir: &VerifiedDir,
    src_key: &str,
    dst_dir: &VerifiedDir,
    dst_key: &str,
) -> Result<(), UploadError> {
    let src_name = key_to_cstr(src_key)?;
    let dst_name = key_to_cstr(dst_key)?;
    renameat_no_replace_raw(src_dir.dir_fd(), &src_name, dst_dir.dir_fd(), &dst_name)
}

#[cfg(unix)]
pub(super) fn current_euid() -> u32 {
    rustix::process::geteuid().as_raw()
}

#[cfg(not(unix))]
pub(super) fn current_euid() -> u32 {
    0
}

#[cfg(unix)]
fn is_dir_mode(mode: u32) -> bool {
    use rustix::fs::FileType;
    #[allow(clippy::cast_possible_truncation)]
    let file_type = FileType::from_raw_mode(mode as _);
    file_type == FileType::Directory
}

#[cfg(not(unix))]
fn is_dir_mode(_mode: u32) -> bool {
    false
}

#[cfg(unix)]
fn is_regular_mode(mode: u32) -> bool {
    use rustix::fs::FileType;
    #[allow(clippy::cast_possible_truncation)]
    let file_type = FileType::from_raw_mode(mode as _);
    file_type == FileType::RegularFile
}

#[cfg(not(unix))]
fn is_regular_mode(_mode: u32) -> bool {
    false
}

#[cfg(unix)]
fn verify_owner_only_dir_entry(stat: EntryStat) -> Result<(), UploadError> {
    if stat.kind != EntryKind::Directory {
        return Err(UploadError::UntrustedDirectory);
    }
    if stat.uid != current_euid() {
        return Err(UploadError::UntrustedDirectory);
    }
    if (stat.mode & 0o077) != 0 || (stat.mode & 0o700) != 0o700 || (stat.mode & 0o6000) != 0 {
        return Err(UploadError::UntrustedDirectory);
    }
    Ok(())
}

#[cfg(not(unix))]
fn verify_owner_only_dir_entry(_stat: EntryStat) -> Result<(), UploadError> {
    Err(UploadError::UntrustedDirectory)
}

#[cfg(unix)]
fn verify_owner_only_dir_stat(stat: FileStat) -> Result<(), UploadError> {
    use rustix::fs::FileType;
    #[allow(clippy::cast_possible_truncation)]
    let file_type = FileType::from_raw_mode(stat.mode as _);
    if file_type != FileType::Directory {
        return Err(UploadError::UntrustedDirectory);
    }
    if stat.uid != current_euid() {
        return Err(UploadError::UntrustedDirectory);
    }
    if (stat.mode & 0o077) != 0 || (stat.mode & 0o700) != 0o700 || (stat.mode & 0o6000) != 0 {
        return Err(UploadError::UntrustedDirectory);
    }
    Ok(())
}

#[cfg(not(unix))]
fn verify_owner_only_dir_stat(_stat: FileStat) -> Result<(), UploadError> {
    Err(UploadError::UntrustedDirectory)
}

#[cfg(unix)]
fn map_errno(err: rustix::io::Errno) -> UploadError {
    UploadError::Io(std::io::Error::from(err).kind())
}

#[cfg(unix)]
// Field widths differ by platform (u16 mode on macOS, u32 on Linux).
#[allow(clippy::unnecessary_cast, clippy::useless_conversion)]
fn map_stat_to_entry(st: &rustix::fs::Stat) -> EntryStat {
    use rustix::fs::FileType;
    let kind = match FileType::from_raw_mode(st.st_mode) {
        FileType::RegularFile => EntryKind::Regular,
        FileType::Directory => EntryKind::Directory,
        FileType::Symlink => EntryKind::Symlink,
        _ => EntryKind::Other,
    };
    EntryStat {
        kind,
        dev: st.st_dev as u64,
        ino: st.st_ino as u64,
        mode: u32::from(st.st_mode),
        uid: st.st_uid,
        nlink: u64::from(st.st_nlink),
    }
}

#[cfg(unix)]
// Field widths differ by platform (u16 mode on macOS, u32 on Linux).
#[allow(clippy::unnecessary_cast, clippy::useless_conversion)]
fn map_stat_to_file(st: &rustix::fs::Stat) -> Result<FileStat, UploadError> {
    let size = u64::try_from(st.st_size).map_err(|_| UploadError::UntrustedObject)?;
    Ok(FileStat {
        dev: st.st_dev as u64,
        ino: st.st_ino as u64,
        mode: u32::from(st.st_mode),
        uid: st.st_uid,
        nlink: u64::from(st.st_nlink),
        size,
    })
}

#[cfg(unix)]
fn lstat_path(path: &Path) -> Result<EntryStat, UploadError> {
    use std::os::unix::fs::MetadataExt;

    let meta = std::fs::symlink_metadata(path)?;
    let ft = meta.file_type();
    let kind = if ft.is_symlink() {
        EntryKind::Symlink
    } else if ft.is_dir() {
        EntryKind::Directory
    } else if ft.is_file() {
        EntryKind::Regular
    } else {
        EntryKind::Other
    };
    Ok(EntryStat {
        kind,
        dev: meta.dev(),
        ino: meta.ino(),
        mode: meta.mode(),
        uid: meta.uid(),
        nlink: meta.nlink(),
    })
}

#[cfg(unix)]
fn open_dir_nofollow(path: &Path) -> Result<OwnedFd, UploadError> {
    use rustix::fs::{Mode, OFlags, open};
    use rustix::io::{Errno, retry_on_intr};

    let flags = OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC;
    match retry_on_intr(|| open(path, flags, Mode::empty())) {
        Ok(fd) => Ok(fd),
        Err(Errno::LOOP | Errno::NOTDIR) => Err(UploadError::UntrustedDirectory),
        Err(err) => Err(map_errno(err)),
    }
}

#[cfg(unix)]
fn fstat_fd(fd: &impl std::os::fd::AsFd) -> Result<FileStat, UploadError> {
    use rustix::fs::fstat;
    use rustix::io::retry_on_intr;

    let st = retry_on_intr(|| fstat(fd)).map_err(map_errno)?;
    map_stat_to_file(&st)
}

#[cfg(unix)]
fn fstatat_nofollow(dir_fd: &OwnedFd, name: &CStr) -> Result<Option<EntryStat>, UploadError> {
    use rustix::fs::{AtFlags, statat};
    use rustix::io::{Errno, retry_on_intr};

    match retry_on_intr(|| statat(dir_fd, name, AtFlags::SYMLINK_NOFOLLOW)) {
        Ok(st) => Ok(Some(map_stat_to_entry(&st))),
        Err(Errno::NOENT) => Ok(None),
        Err(err) => Err(map_errno(err)),
    }
}

#[cfg(unix)]
fn openat_exclusive_owner_only(dir_fd: &OwnedFd, name: &CStr) -> Result<File, UploadError> {
    use rustix::fs::{Mode, OFlags, openat};
    use rustix::io::retry_on_intr;

    let flags = OFlags::WRONLY | OFlags::CREATE | OFlags::EXCL | OFlags::NOFOLLOW | OFlags::CLOEXEC;
    let mode = Mode::from_raw_mode(0o600);
    let fd = retry_on_intr(|| openat(dir_fd, name, flags, mode)).map_err(map_errno)?;
    Ok(File::from(fd))
}

#[cfg(unix)]
fn openat_read_nofollow(dir_fd: &OwnedFd, name: &CStr) -> Result<OwnedFd, UploadError> {
    use rustix::fs::{Mode, OFlags, openat};
    use rustix::io::{Errno, retry_on_intr};

    let flags = OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::CLOEXEC;
    match retry_on_intr(|| openat(dir_fd, name, flags, Mode::empty())) {
        Ok(fd) => Ok(fd),
        Err(Errno::LOOP) => Err(UploadError::UntrustedObject),
        Err(err) => Err(map_errno(err)),
    }
}

#[cfg(unix)]
fn unlinkat_entry(dir_fd: &OwnedFd, name: &CStr) -> Result<(), UploadError> {
    use rustix::fs::{AtFlags, unlinkat};
    use rustix::io::retry_on_intr;

    retry_on_intr(|| unlinkat(dir_fd, name, AtFlags::empty())).map_err(map_errno)
}

#[cfg(unix)]
fn fsync_fd(fd: &OwnedFd) -> Result<(), UploadError> {
    use rustix::fs::fsync;
    use rustix::io::retry_on_intr;

    retry_on_intr(|| fsync(fd)).map_err(map_errno)
}

#[cfg(unix)]
pub(super) fn map_move_errno(err: rustix::io::Errno) -> UploadError {
    use rustix::io::Errno;
    match err {
        Errno::EXIST => UploadError::AlreadyExists,
        Errno::XDEV => UploadError::CrossVolume,
        Errno::NOENT => UploadError::Io(ErrorKind::NotFound),
        Errno::NOSYS | Errno::INVAL | Errno::NOTSUP => UploadError::AtomicMoveUnsupported,
        Errno::LOOP | Errno::ISDIR | Errno::NOTDIR => UploadError::UntrustedObject,
        other => map_errno(other),
    }
}

#[cfg(unix)]
fn renameat_no_replace_raw(
    src_dir_fd: &OwnedFd,
    src_name: &CStr,
    dst_dir_fd: &OwnedFd,
    dst_name: &CStr,
) -> Result<(), UploadError> {
    renameat_no_replace_with(|| {
        rustix::fs::renameat_with(
            src_dir_fd,
            src_name,
            dst_dir_fd,
            dst_name,
            rustix::fs::RenameFlags::NOREPLACE,
        )
    })
}

#[cfg(unix)]
pub(super) fn renameat_no_replace_with<F>(mut rename_call: F) -> Result<(), UploadError>
where
    F: FnMut() -> rustix::io::Result<()>,
{
    rustix::io::retry_on_intr(&mut rename_call).map_err(map_move_errno)
}

#[cfg(not(unix))]
fn lstat_path(_path: &Path) -> Result<EntryStat, UploadError> {
    Err(UploadError::UntrustedDirectory)
}

#[cfg(not(unix))]
fn open_dir_nofollow(_path: &Path) -> Result<OwnedFd, UploadError> {
    Err(UploadError::UntrustedDirectory)
}

#[cfg(not(unix))]
fn fstat_fd(_fd: &OwnedFd) -> Result<FileStat, UploadError> {
    Err(UploadError::UntrustedDirectory)
}

#[cfg(not(unix))]
fn fstatat_nofollow(_dir_fd: &OwnedFd, _name: &CStr) -> Result<Option<EntryStat>, UploadError> {
    Err(UploadError::UntrustedDirectory)
}

#[cfg(not(unix))]
fn openat_exclusive_owner_only(_dir_fd: &OwnedFd, _name: &CStr) -> Result<File, UploadError> {
    Err(UploadError::UntrustedDirectory)
}

#[cfg(not(unix))]
fn openat_read_nofollow(_dir_fd: &OwnedFd, _name: &CStr) -> Result<OwnedFd, UploadError> {
    Err(UploadError::UntrustedDirectory)
}

#[cfg(not(unix))]
fn unlinkat_entry(_dir_fd: &OwnedFd, _name: &CStr) -> Result<(), UploadError> {
    Err(UploadError::UntrustedDirectory)
}

#[cfg(not(unix))]
fn fsync_fd(_fd: &OwnedFd) -> Result<(), UploadError> {
    Err(UploadError::UntrustedDirectory)
}

#[cfg(not(unix))]
fn renameat_no_replace_raw(
    _src_dir_fd: &OwnedFd,
    _src_name: &CStr,
    _dst_dir_fd: &OwnedFd,
    _dst_name: &CStr,
) -> Result<(), UploadError> {
    Err(UploadError::UntrustedDirectory)
}
