//! Private quarantine staging storage for bounded upload streams.
//!
//! Enforces ADR 0034 storage invariants:
//! - Stages only into an existing trusted private directory (non-symlink,
//!   owner-only permissions).
//! - Assigns random server-generated opaque keys (`[0-9a-f]{64}`), never using
//!   client paths, filenames, or extensions on disk.
//! - Uses exclusive file creation (`O_CREAT | O_EXCL`) with owner-only `0o600`
//!   permissions so existing files and symlinks are never overwritten or
//!   followed.
//! - Cleans up any incomplete file on validation failure, I/O error, or drop.
//! - Leaves staged objects quarantined and unservable.

use std::fmt;
use std::fs::File;
use std::io::{self, ErrorKind, Read, Write};
use std::path::Path;

use super::sys::{
    EntryKind, ObjectIdentity, VerifiedDir, enforce_owner_only_file_mode, entry_matches_held_fd,
    generate_opaque_key, validate_opaque_key, verify_owner_only_regular_file,
};
use super::{DeclaredType, UploadError, UploadKind, UploadValidator, drive_reader};

/// Server-generated random opaque key for a staged quarantine object.
#[derive(Clone, PartialEq, Eq, Hash)]
pub struct StagingKey(String);

impl StagingKey {
    /// Generate a fresh 256-bit random opaque key using the OS CSPRNG.
    pub fn generate() -> Self {
        Self(generate_opaque_key())
    }

    /// Parse a previously generated opaque key, rejecting traversal or non-hex input.
    pub fn parse(raw: &str) -> Result<Self, UploadError> {
        validate_opaque_key(raw)?;
        Ok(Self(raw.to_owned()))
    }

    /// Opaque lowercase hexadecimal identifier.
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for StagingKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl fmt::Debug for StagingKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_tuple("StagingKey").field(&self.0).finish()
    }
}

/// Lifecycle state of an object staged by this module.
///
/// Staged objects are always quarantined and unservable until scanning and
/// promotion land in later work.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum QuarantineState {
    Quarantined,
}

impl QuarantineState {
    /// Staged objects are never servable.
    pub const fn is_servable(self) -> bool {
        false
    }
}

/// Metadata for a validated upload safely staged in private quarantine storage.
///
/// Holds no filesystem path or read handle so staged bytes cannot be served.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StagedUpload {
    pub key: StagingKey,
    pub kind: UploadKind,
    pub byte_count: u64,
    pub state: QuarantineState,
    pub identity: ObjectIdentity,
}

impl StagedUpload {
    /// Staged objects are always quarantined and unservable.
    pub const fn is_servable(&self) -> bool {
        self.state.is_servable()
    }
}

/// Handle to an existing trusted private staging directory.
#[derive(Clone)]
pub struct PrivateStagingDir {
    dir: VerifiedDir,
}

impl fmt::Debug for PrivateStagingDir {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PrivateStagingDir").finish_non_exhaustive()
    }
}

impl PrivateStagingDir {
    /// Bind to an existing private directory after verifying it is not a
    /// symlink, is a directory, and grants owner-only permissions (`0o700`).
    pub fn open(dir: impl AsRef<Path>) -> Result<Self, UploadError> {
        Ok(Self {
            dir: VerifiedDir::open(dir.as_ref())?,
        })
    }

    pub(super) fn verified_dir(&self) -> &VerifiedDir {
        &self.dir
    }

    /// Start staging a bounded upload incrementally under a fresh random key.
    pub fn begin_staging(
        &self,
        max_bytes: u64,
        declared: DeclaredType<'_>,
    ) -> Result<StagedWriter, UploadError> {
        self.begin_staging_with_key(StagingKey::generate(), max_bytes, declared)
    }

    pub(crate) fn begin_staging_with_key(
        &self,
        key: StagingKey,
        max_bytes: u64,
        declared: DeclaredType<'_>,
    ) -> Result<StagedWriter, UploadError> {
        self.dir.verify()?;
        let sink = StagingFileSink::new(self.dir.clone(), key);
        let validator = UploadValidator::new(sink, max_bytes, declared)?;
        Ok(StagedWriter {
            validator,
            max_bytes,
        })
    }

    /// Stream, validate, and stage a bounded input into a quarantined file.
    ///
    /// Fails closed on any directory, validation, or I/O error and cleans up
    /// incomplete files before returning.
    pub fn stage_stream<R: Read>(
        &self,
        reader: R,
        max_bytes: u64,
        declared: DeclaredType<'_>,
    ) -> Result<StagedUpload, UploadError> {
        let writer = self.begin_staging(max_bytes, declared)?;
        Self::drive_and_finish(writer, reader)
    }

    #[cfg(test)]
    pub(crate) fn stage_stream_with_key<R: Read>(
        &self,
        key: StagingKey,
        reader: R,
        max_bytes: u64,
        declared: DeclaredType<'_>,
    ) -> Result<StagedUpload, UploadError> {
        let writer = self.begin_staging_with_key(key, max_bytes, declared)?;
        Self::drive_and_finish(writer, reader)
    }

    fn drive_and_finish<R: Read>(
        mut writer: StagedWriter,
        reader: R,
    ) -> Result<StagedUpload, UploadError> {
        let max_bytes = writer.max_bytes;
        if let Err(err) = drive_reader(reader, max_bytes, &mut writer.validator) {
            return Err(writer.fail_with(err));
        }
        writer.finish()
    }

    /// Re-verify a staged file that an earlier request wrote and describe it again: it must be
    /// an owner-only regular file with one link, inside the size bound, with a valid PNG, JPEG
    /// or PDF signature. Nothing is trusted from the caller but the opaque key.
    pub fn adopt(&self, key: &StagingKey) -> Result<StagedUpload, UploadError> {
        self.dir.verify()?;
        let fd = self.dir.open_read_nofollow(key.as_str())?;
        let identity = verify_owner_only_regular_file(&fd, &self.dir, key.as_str(), None)?;
        let validated = super::validate_stream(
            File::from(fd),
            io::sink(),
            super::MAX_UPLOAD_BYTES,
            DeclaredType::default(),
        )?;
        if validated.byte_count != identity.byte_count {
            return Err(UploadError::IdentityMismatch);
        }
        Ok(StagedUpload {
            key: key.clone(),
            kind: validated.kind,
            byte_count: validated.byte_count,
            state: QuarantineState::Quarantined,
            identity,
        })
    }

    /// Open a staged file for reading, for the scanner. Refuses symlinks and anything that is
    /// not an owner-only regular file.
    pub fn open_staged(&self, key: &StagingKey) -> Result<File, UploadError> {
        self.dir.verify()?;
        let fd = self.dir.open_read_nofollow(key.as_str())?;
        verify_owner_only_regular_file(&fd, &self.dir, key.as_str(), None)?;
        Ok(File::from(fd))
    }

    /// Delete a previously staged quarantined object by its opaque key.
    ///
    /// Refuses symlinks, directories, or an untrusted staging directory.
    pub fn discard(&self, key: &StagingKey) -> Result<(), UploadError> {
        self.dir.verify()?;
        let entry = self
            .dir
            .stat_entry_nofollow(key.as_str())?
            .ok_or(UploadError::Io(ErrorKind::NotFound))?;
        if entry.kind != EntryKind::Regular {
            return Err(UploadError::UntrustedDirectory);
        }
        self.dir.unlink_entry(key.as_str())?;
        Ok(())
    }
}

/// Incremental bounded staging writer that cleans up incomplete files on any
/// error or when dropped before [`StagedWriter::finish`].
pub struct StagedWriter {
    validator: UploadValidator<StagingFileSink>,
    max_bytes: u64,
}

impl StagedWriter {
    /// Number of input bytes accepted so far.
    pub fn bytes_read(&self) -> u64 {
        self.validator.bytes_read()
    }

    /// Detected format once the leading signature has been verified.
    pub fn detected_kind(&self) -> Option<UploadKind> {
        self.validator.detected_kind()
    }

    /// Validate and stage one chunk of the upload stream.
    ///
    /// Cleans up any incomplete staged file immediately on failure.
    pub fn push(&mut self, chunk: &[u8]) -> Result<(), UploadError> {
        if let Err(err) = self.validator.push(chunk) {
            return Err(self.fail_with(err));
        }
        Ok(())
    }

    /// Flush, sync, verify permissions/size, and return quarantined metadata.
    pub fn finish(mut self) -> Result<StagedUpload, UploadError> {
        let sticky = self.validator.writer_mut().sticky_error();
        let validated = match self.validator.finish() {
            Ok(v) => v,
            Err(err) => return Err(sticky.unwrap_or(err)),
        };
        let kind = validated.kind;
        let byte_count = validated.byte_count;
        let (key, identity) = validated.writer.commit(byte_count)?;
        Ok(StagedUpload {
            key,
            kind,
            byte_count,
            state: QuarantineState::Quarantined,
            identity,
        })
    }

    fn fail_with(&mut self, err: UploadError) -> UploadError {
        let sticky = self.validator.writer_mut().sticky_error();
        self.validator.writer_mut().cleanup();
        sticky.unwrap_or(err)
    }
}

struct StagingFileSink {
    dir: VerifiedDir,
    key: StagingKey,
    file: Option<File>,
    created: bool,
    committed: bool,
    sticky_error: Option<UploadError>,
}

impl StagingFileSink {
    fn new(dir: VerifiedDir, key: StagingKey) -> Self {
        Self {
            dir,
            key,
            file: None,
            created: false,
            committed: false,
            sticky_error: None,
        }
    }

    fn sticky_error(&self) -> Option<UploadError> {
        self.sticky_error
    }

    fn open_exclusive(&mut self) -> io::Result<()> {
        let file = match self.dir.open_exclusive_owner_only(self.key.as_str()) {
            Ok(file) => file,
            Err(UploadError::Io(kind)) => {
                return Err(io::Error::new(kind, "exclusive staging create failed"));
            }
            Err(err) => {
                self.sticky_error = Some(err);
                return Err(io::Error::new(
                    ErrorKind::PermissionDenied,
                    "untrusted staging directory",
                ));
            }
        };
        self.created = true;
        self.file = Some(file);

        if let Err(err) = self.enforce_and_verify_initial() {
            self.sticky_error = Some(err);
            self.cleanup();
            return Err(io::Error::new(
                ErrorKind::PermissionDenied,
                "staged file failed owner-only verification",
            ));
        }
        Ok(())
    }

    fn enforce_and_verify_initial(&self) -> Result<ObjectIdentity, UploadError> {
        let file = self
            .file
            .as_ref()
            .ok_or(UploadError::Io(ErrorKind::NotFound))?;
        if !entry_matches_held_fd(file, &self.dir, self.key.as_str()) {
            return Err(UploadError::IdentityMismatch);
        }
        enforce_owner_only_file_mode(file)?;
        verify_owner_only_regular_file(file, &self.dir, self.key.as_str(), None)
    }

    fn verify_committed_file(&self, expected_bytes: u64) -> Result<ObjectIdentity, UploadError> {
        let file = self
            .file
            .as_ref()
            .ok_or(UploadError::Io(ErrorKind::NotFound))?;
        verify_owner_only_regular_file(file, &self.dir, self.key.as_str(), Some(expected_bytes))
    }

    fn cleanup(&mut self) {
        let file = self.file.take();
        if self.created && !self.committed {
            self.created = false;
            if let Some(ref file) = file
                && entry_matches_held_fd(file, &self.dir, self.key.as_str())
            {
                let _ = self.dir.unlink_entry(self.key.as_str());
            }
        }
        drop(file);
    }

    fn commit(mut self, expected_bytes: u64) -> Result<(StagingKey, ObjectIdentity), UploadError> {
        if let Some(err) = self.sticky_error {
            self.cleanup();
            return Err(err);
        }
        if let Err(err) = self.dir.verify() {
            self.cleanup();
            return Err(err);
        }
        let Some(file) = self.file.as_ref() else {
            self.cleanup();
            return Err(UploadError::Empty);
        };
        if let Err(err) = file.sync_all() {
            self.cleanup();
            return Err(UploadError::Io(err.kind()));
        }
        let identity = match self.verify_committed_file(expected_bytes) {
            Ok(identity) => identity,
            Err(err) => {
                self.cleanup();
                return Err(err);
            }
        };
        self.committed = true;
        drop(self.file.take());
        Ok((self.key.clone(), identity))
    }
}

impl Write for StagingFileSink {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        if self.file.is_none() {
            self.open_exclusive()?;
        }
        let file = self.file.as_mut().expect("opened above");
        file.write(buf)
    }

    fn flush(&mut self) -> io::Result<()> {
        match self.file.as_mut() {
            Some(file) => file.flush(),
            None => Ok(()),
        }
    }
}

impl Drop for StagingFileSink {
    fn drop(&mut self) {
        self.cleanup();
    }
}

#[cfg(test)]
pub(crate) mod test_util {
    use std::fs;
    use std::os::unix::fs::PermissionsExt;
    use std::path::{Path, PathBuf};
    use std::sync::atomic::{AtomicU64, Ordering};

    use chacha20poly1305::aead::{OsRng, rand_core::RngCore};

    static TEMP_SEQ: AtomicU64 = AtomicU64::new(1);

    pub(crate) struct TempDir {
        path: PathBuf,
    }

    impl TempDir {
        pub(crate) fn new_private() -> Self {
            Self::with_mode(0o700)
        }

        pub(crate) fn with_mode(mode: u32) -> Self {
            let mut nonce = [0u8; 8];
            OsRng.fill_bytes(&mut nonce);
            let seq = TEMP_SEQ.fetch_add(1, Ordering::Relaxed);
            let name = format!(
                "bb-upload-staging-test-{}-{}-{}",
                std::process::id(),
                seq,
                hex::encode(nonce)
            );
            let path = std::env::temp_dir().join(name);
            fs::create_dir(&path).unwrap();
            fs::set_permissions(&path, fs::Permissions::from_mode(mode)).unwrap();
            Self { path }
        }

        pub(crate) fn path(&self) -> &Path {
            &self.path
        }

        pub(crate) fn entries(&self) -> Vec<PathBuf> {
            fs::read_dir(&self.path)
                .unwrap()
                .map(|entry| entry.unwrap().path())
                .collect()
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            // Restore owner permissions before cleanup in case a test made the dir read-only.
            let _ = fs::set_permissions(&self.path, fs::Permissions::from_mode(0o700));
            let _ = fs::remove_dir_all(&self.path);
        }
    }

    pub(crate) fn real_png() -> Vec<u8> {
        let mut data = Vec::new();
        let mut encoder = png::Encoder::new(&mut data, 2, 2);
        encoder.set_color(png::ColorType::Rgba);
        encoder.set_depth(png::BitDepth::Eight);
        let mut writer = encoder.write_header().unwrap();
        writer.write_image_data(&[255; 16]).unwrap();
        writer.finish().unwrap();
        data
    }

    pub(crate) fn synthetic_png(total_len: usize) -> Vec<u8> {
        let mut out = vec![0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A];
        if total_len > out.len() {
            out.resize(total_len, 0xAA);
        }
        out
    }

    pub(crate) fn synthetic_jpeg(total_len: usize) -> Vec<u8> {
        let mut out = vec![0xFF, 0xD8, 0xFF, 0xE0];
        if total_len > out.len() {
            out.resize(total_len, 0xBB);
        }
        out
    }

    pub(crate) fn synthetic_pdf(total_len: usize) -> Vec<u8> {
        let mut out = b"%PDF-1.7\n".to_vec();
        if total_len > out.len() {
            out.resize(total_len, b' ');
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::io::Cursor;
    use std::os::unix::fs::{PermissionsExt, symlink};

    use super::test_util::{TempDir, real_png, synthetic_jpeg, synthetic_pdf, synthetic_png};
    use super::*;
    use crate::actions::ActionError;
    use crate::upload::MAX_UPLOAD_BYTES;

    struct RepeatingReader {
        prefix: &'static [u8],
        pos: u64,
        total: u64,
        consumed: u64,
    }

    impl RepeatingReader {
        fn new(prefix: &'static [u8], total: u64) -> Self {
            Self {
                prefix,
                pos: 0,
                total,
                consumed: 0,
            }
        }
    }

    impl Read for RepeatingReader {
        fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            if self.pos >= self.total {
                return Ok(0);
            }
            let avail = (self.total - self.pos).min(buf.len() as u64) as usize;
            for slot in &mut buf[..avail] {
                let idx = self.pos as usize;
                *slot = self.prefix.get(idx).copied().unwrap_or(0x42);
                self.pos += 1;
            }
            self.consumed += avail as u64;
            Ok(avail)
        }
    }

    struct FailAfterHeaderReader {
        header: &'static [u8],
        sent: bool,
    }

    impl Read for FailAfterHeaderReader {
        fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            if !self.sent {
                self.sent = true;
                let n = self.header.len().min(buf.len());
                buf[..n].copy_from_slice(&self.header[..n]);
                return Ok(n);
            }
            Err(io::Error::new(ErrorKind::BrokenPipe, "stream aborted"))
        }
    }

    #[test]
    fn stages_valid_png_jpeg_and_pdf_with_opaque_keys_owner_permissions_and_quarantine() {
        let dir = TempDir::new_private();
        let staging = PrivateStagingDir::open(dir.path()).unwrap();

        let cases = [
            (
                real_png(),
                UploadKind::Png,
                DeclaredType {
                    content_type: Some("image/png"),
                    extension: Some("png"),
                },
            ),
            (
                synthetic_jpeg(96),
                UploadKind::Jpeg,
                DeclaredType {
                    content_type: Some("image/jpeg"),
                    extension: Some(".jpeg"),
                },
            ),
            (
                synthetic_pdf(140),
                UploadKind::Pdf,
                DeclaredType {
                    content_type: Some("application/pdf"),
                    extension: Some("pdf"),
                },
            ),
        ];

        let mut seen_keys = Vec::new();
        for (bytes, expected_kind, declared) in cases {
            let staged = staging
                .stage_stream(Cursor::new(&bytes), MAX_UPLOAD_BYTES, declared)
                .unwrap();
            assert_eq!(staged.kind, expected_kind);
            assert_eq!(staged.byte_count, bytes.len() as u64);
            assert_eq!(staged.state, QuarantineState::Quarantined);
            assert!(!staged.is_servable());
            assert_eq!(staged.key.as_str().len(), 64);
            assert!(
                staged
                    .key
                    .as_str()
                    .bytes()
                    .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
            );
            assert!(!seen_keys.contains(&staged.key));
            seen_keys.push(staged.key.clone());

            let on_disk = dir.path().join(staged.key.as_str());
            let meta = fs::symlink_metadata(&on_disk).unwrap();
            assert!(meta.is_file());
            assert!(!meta.file_type().is_symlink());
            assert_eq!(meta.permissions().mode() & 0o7777, 0o600);
            assert_eq!(fs::read(&on_disk).unwrap(), bytes);
        }

        assert_eq!(dir.entries().len(), 3);
    }

    #[test]
    fn consecutive_identical_uploads_use_distinct_keys_and_never_overwrite() {
        let dir = TempDir::new_private();
        let staging = PrivateStagingDir::open(dir.path()).unwrap();
        let payload = synthetic_png(48);

        let first = staging
            .stage_stream(
                Cursor::new(&payload),
                MAX_UPLOAD_BYTES,
                DeclaredType::default(),
            )
            .unwrap();
        let second = staging
            .stage_stream(
                Cursor::new(&payload),
                MAX_UPLOAD_BYTES,
                DeclaredType::default(),
            )
            .unwrap();

        assert_ne!(first.key, second.key);
        assert_eq!(dir.entries().len(), 2);
        assert_eq!(
            fs::read(dir.path().join(first.key.as_str())).unwrap(),
            payload
        );
        assert_eq!(
            fs::read(dir.path().join(second.key.as_str())).unwrap(),
            payload
        );
    }

    #[test]
    fn incremental_staged_writer_handles_split_chunks_and_discards_cleanly() {
        let dir = TempDir::new_private();
        let staging = PrivateStagingDir::open(dir.path()).unwrap();
        let payload = synthetic_pdf(64);

        let mut writer = staging
            .begin_staging(
                MAX_UPLOAD_BYTES,
                DeclaredType {
                    content_type: Some("application/pdf"),
                    extension: Some(".pdf"),
                },
            )
            .unwrap();

        writer.push(&[]).unwrap();
        for chunk in payload.chunks(3) {
            writer.push(chunk).unwrap();
        }
        assert_eq!(writer.detected_kind(), Some(UploadKind::Pdf));
        assert_eq!(writer.bytes_read(), 64);

        let staged = writer.finish().unwrap();
        assert!(!staged.is_servable());
        assert_eq!(
            fs::read(dir.path().join(staged.key.as_str())).unwrap(),
            payload
        );

        staging.discard(&staged.key).unwrap();
        assert!(dir.entries().is_empty());
        assert_eq!(
            staging.discard(&staged.key).unwrap_err(),
            UploadError::Io(ErrorKind::NotFound)
        );
    }

    #[test]
    fn accepts_exact_ten_mib_and_minimum_signature_boundaries() {
        let dir = TempDir::new_private();
        let staging = PrivateStagingDir::open(dir.path()).unwrap();

        let mut max_reader = RepeatingReader::new(b"%PDF-", MAX_UPLOAD_BYTES);
        let max_staged = staging
            .stage_stream(&mut max_reader, MAX_UPLOAD_BYTES, DeclaredType::default())
            .unwrap();
        assert_eq!(max_staged.kind, UploadKind::Pdf);
        assert_eq!(max_staged.byte_count, MAX_UPLOAD_BYTES);
        assert_eq!(max_reader.consumed, MAX_UPLOAD_BYTES);
        assert_eq!(
            fs::metadata(dir.path().join(max_staged.key.as_str()))
                .unwrap()
                .len(),
            MAX_UPLOAD_BYTES
        );
        staging.discard(&max_staged.key).unwrap();

        for (sig, kind) in [
            (
                &[0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A][..],
                UploadKind::Png,
            ),
            (&[0xFF, 0xD8, 0xFF][..], UploadKind::Jpeg),
            (&b"%PDF-"[..], UploadKind::Pdf),
        ] {
            let staged = staging
                .stage_stream(Cursor::new(sig), sig.len() as u64, DeclaredType::default())
                .unwrap();
            assert_eq!(staged.kind, kind);
            assert_eq!(staged.byte_count, sig.len() as u64);
            staging.discard(&staged.key).unwrap();
        }
        assert!(dir.entries().is_empty());
    }

    #[test]
    fn cleans_up_incomplete_files_on_overflow_io_error_and_drop() {
        let dir = TempDir::new_private();
        let staging = PrivateStagingDir::open(dir.path()).unwrap();

        // 1. Overflow at MAX_UPLOAD_BYTES + 1 cleans up the partial file.
        let mut overflow_reader = RepeatingReader::new(
            &[0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A],
            MAX_UPLOAD_BYTES + 100,
        );
        let err = staging
            .stage_stream(
                &mut overflow_reader,
                MAX_UPLOAD_BYTES,
                DeclaredType::default(),
            )
            .unwrap_err();
        assert_eq!(err, UploadError::TooLarge);
        assert_eq!(overflow_reader.consumed, MAX_UPLOAD_BYTES + 1);
        assert!(dir.entries().is_empty());

        // 2. Reader failure after header was already flushed to disk cleans up.
        let err = staging
            .stage_stream(
                FailAfterHeaderReader {
                    header: b"%PDF-1.7\n",
                    sent: false,
                },
                MAX_UPLOAD_BYTES,
                DeclaredType::default(),
            )
            .unwrap_err();
        assert_eq!(err, UploadError::Io(ErrorKind::BrokenPipe));
        assert!(dir.entries().is_empty());

        // 3. StagedWriter::push overflow immediately deletes partial file before drop.
        let mut writer = staging.begin_staging(10, DeclaredType::default()).unwrap();
        writer.push(b"%PDF-1.7").unwrap();
        assert_eq!(dir.entries().len(), 1);
        assert_eq!(writer.push(b"123"), Err(UploadError::TooLarge));
        assert!(dir.entries().is_empty());
        assert_eq!(writer.push(b"4"), Err(UploadError::TooLarge));
        assert_eq!(writer.finish().unwrap_err(), UploadError::TooLarge);
        assert!(dir.entries().is_empty());

        // 4. Dropping an unfinished StagedWriter after header write cleans up.
        {
            let mut abandoned = staging
                .begin_staging(MAX_UPLOAD_BYTES, DeclaredType::default())
                .unwrap();
            abandoned.push(b"%PDF-1.7\nbody").unwrap();
            assert_eq!(dir.entries().len(), 1);
        }
        assert!(dir.entries().is_empty());
    }

    #[test]
    fn refuses_validation_errors_without_touching_disk() {
        let dir = TempDir::new_private();
        let staging = PrivateStagingDir::open(dir.path()).unwrap();

        assert_eq!(
            staging
                .stage_stream(Cursor::new(b""), MAX_UPLOAD_BYTES, DeclaredType::default())
                .unwrap_err(),
            UploadError::Empty
        );
        assert_eq!(
            staging
                .stage_stream(
                    Cursor::new(b"<html>bad</html>"),
                    MAX_UPLOAD_BYTES,
                    DeclaredType::default(),
                )
                .unwrap_err(),
            UploadError::InvalidSignature
        );
        assert_eq!(
            staging
                .stage_stream(
                    Cursor::new(synthetic_png(32)),
                    MAX_UPLOAD_BYTES,
                    DeclaredType {
                        content_type: Some("image/jpeg"),
                        extension: None,
                    },
                )
                .unwrap_err(),
            UploadError::TypeMismatch
        );
        assert_eq!(
            staging
                .stage_stream(
                    Cursor::new(synthetic_png(32)),
                    MAX_UPLOAD_BYTES,
                    DeclaredType {
                        content_type: Some("image/svg+xml"),
                        extension: None,
                    },
                )
                .unwrap_err(),
            UploadError::UnsupportedType
        );
        assert_eq!(
            staging
                .stage_stream(Cursor::new(synthetic_png(32)), 0, DeclaredType::default(),)
                .unwrap_err(),
            UploadError::InvalidLimit
        );
        assert_eq!(
            staging
                .stage_stream(
                    Cursor::new(synthetic_png(32)),
                    MAX_UPLOAD_BYTES + 1,
                    DeclaredType::default(),
                )
                .unwrap_err(),
            UploadError::InvalidLimit
        );
        assert!(dir.entries().is_empty());
    }

    #[test]
    fn refuses_untrusted_staging_directories_and_midflight_tampering() {
        // Non-existent directory.
        let missing = std::env::temp_dir().join("bb-upload-nonexistent-dir-277");
        assert_eq!(
            PrivateStagingDir::open(&missing).unwrap_err(),
            UploadError::Io(ErrorKind::NotFound)
        );

        // Relative path and parent traversal.
        assert_eq!(
            PrivateStagingDir::open(Path::new("relative/staging")).unwrap_err(),
            UploadError::UntrustedDirectory
        );
        let dir = TempDir::new_private();
        assert_eq!(
            PrivateStagingDir::open(dir.path().join("..")).unwrap_err(),
            UploadError::UntrustedDirectory
        );

        // Regular file instead of directory.
        let file_path = dir.path().join("not-a-dir");
        fs::write(&file_path, b"x").unwrap();
        assert_eq!(
            PrivateStagingDir::open(&file_path).unwrap_err(),
            UploadError::UntrustedDirectory
        );

        // Symlink to a valid 0o700 directory.
        let target = TempDir::new_private();
        let link_path = dir.path().join("link-dir");
        symlink(target.path(), &link_path).unwrap();
        assert_eq!(
            PrivateStagingDir::open(&link_path).unwrap_err(),
            UploadError::UntrustedDirectory
        );

        // Non-owner-only or missing-owner-rwx directory permissions.
        for bad_mode in [0o755, 0o750, 0o710, 0o704, 0o701, 0o777, 0o500] {
            let bad_dir = TempDir::with_mode(bad_mode);
            assert_eq!(
                PrivateStagingDir::open(bad_dir.path()).unwrap_err(),
                UploadError::UntrustedDirectory,
                "mode={bad_mode:#o}"
            );
        }

        // Mid-flight permission loosening after open() fails closed before file creation.
        let tampered_dir = TempDir::new_private();
        let staging = PrivateStagingDir::open(tampered_dir.path()).unwrap();
        fs::set_permissions(tampered_dir.path(), fs::Permissions::from_mode(0o755)).unwrap();
        assert_eq!(
            staging
                .stage_stream(
                    Cursor::new(synthetic_png(32)),
                    MAX_UPLOAD_BYTES,
                    DeclaredType::default(),
                )
                .unwrap_err(),
            UploadError::UntrustedDirectory
        );
        assert!(tampered_dir.entries().is_empty());

        // Mid-flight permission loosening after header write fails finish() and cleans up.
        let finish_tamper_dir = TempDir::new_private();
        let finish_staging = PrivateStagingDir::open(finish_tamper_dir.path()).unwrap();
        let mut writer = finish_staging
            .begin_staging(MAX_UPLOAD_BYTES, DeclaredType::default())
            .unwrap();
        writer.push(b"%PDF-1.7\n").unwrap();
        assert_eq!(finish_tamper_dir.entries().len(), 1);
        fs::set_permissions(finish_tamper_dir.path(), fs::Permissions::from_mode(0o755)).unwrap();
        assert_eq!(
            writer.finish().unwrap_err(),
            UploadError::UntrustedDirectory
        );
        assert!(finish_tamper_dir.entries().is_empty());
    }

    #[test]
    fn exclusive_create_refuses_overwrite_and_dangling_symlinks() {
        let dir = TempDir::new_private();
        let staging = PrivateStagingDir::open(dir.path()).unwrap();

        // 1. Existing regular file at the target key is never overwritten.
        let key1 = StagingKey::generate();
        let existing_path = dir.path().join(key1.as_str());
        fs::write(&existing_path, b"sentinel-bytes").unwrap();

        let err = staging
            .stage_stream_with_key(
                key1.clone(),
                Cursor::new(synthetic_png(32)),
                MAX_UPLOAD_BYTES,
                DeclaredType::default(),
            )
            .unwrap_err();
        assert_eq!(err, UploadError::Io(ErrorKind::AlreadyExists));
        assert_eq!(fs::read(&existing_path).unwrap(), b"sentinel-bytes");

        // 2. Dangling symlink at the target key is never followed or removed.
        let outside = TempDir::new_private();
        let outside_victim = outside.path().join("victim");
        let key2 = StagingKey::generate();
        let symlink_path = dir.path().join(key2.as_str());
        symlink(&outside_victim, &symlink_path).unwrap();

        let err = staging
            .stage_stream_with_key(
                key2.clone(),
                Cursor::new(synthetic_pdf(32)),
                MAX_UPLOAD_BYTES,
                DeclaredType::default(),
            )
            .unwrap_err();
        assert_eq!(err, UploadError::Io(ErrorKind::AlreadyExists));
        assert!(!outside_victim.exists());
        assert!(
            fs::symlink_metadata(&symlink_path)
                .unwrap()
                .file_type()
                .is_symlink()
        );

        // 3. discard() also refuses symlinks.
        assert_eq!(
            staging.discard(&key2).unwrap_err(),
            UploadError::UntrustedDirectory
        );
        assert!(
            fs::symlink_metadata(&symlink_path)
                .unwrap()
                .file_type()
                .is_symlink()
        );
    }

    #[test]
    fn key_parser_rejects_client_paths_and_non_hex_inputs_and_maps_errors() {
        let valid = StagingKey::generate();
        assert_eq!(StagingKey::parse(valid.as_str()).unwrap(), valid);

        for bad in [
            "",
            ".",
            "..",
            "../secret",
            "dir/file",
            "dir\\file",
            "file.png",
            &"a".repeat(63),
            &"a".repeat(65),
            &"A".repeat(64),
            &format!("{}\0", "a".repeat(63)),
            &format!("{} ", "a".repeat(63)),
        ] {
            assert_eq!(
                StagingKey::parse(bad).unwrap_err(),
                UploadError::InvalidKey,
                "bad={bad:?}"
            );
        }

        assert_eq!(
            ActionError::from(UploadError::UntrustedDirectory),
            ActionError::Storage
        );
        assert_eq!(
            ActionError::from(UploadError::InvalidKey),
            ActionError::Invalid
        );
    }

    #[test]
    fn cleanup_and_failed_finish_preserve_substituted_entries_without_altering_permissions() {
        let dir = TempDir::new_private();
        let staging = PrivateStagingDir::open(dir.path()).unwrap();

        // 1. Substituted regular file before drop is preserved intact with original mode.
        let drop_key = StagingKey::generate();
        let drop_path = dir.path().join(drop_key.as_str());
        {
            let mut writer = staging
                .begin_staging_with_key(drop_key.clone(), MAX_UPLOAD_BYTES, DeclaredType::default())
                .unwrap();
            writer.push(b"%PDF-1.7\n").unwrap();

            let replacement = dir.path().join("replacement-drop");
            fs::write(&replacement, b"unrelated-replacement-drop").unwrap();
            fs::set_permissions(&replacement, fs::Permissions::from_mode(0o644)).unwrap();
            fs::rename(&replacement, &drop_path).unwrap();
        }
        assert_eq!(fs::read(&drop_path).unwrap(), b"unrelated-replacement-drop");
        assert_eq!(
            fs::symlink_metadata(&drop_path)
                .unwrap()
                .permissions()
                .mode()
                & 0o7777,
            0o644
        );
        fs::remove_file(&drop_path).unwrap();

        // 2. Substituted symlink before drop is preserved intact.
        let outside = TempDir::new_private();
        let victim = outside.path().join("victim");
        fs::write(&victim, b"keep-me").unwrap();
        let sym_key = StagingKey::generate();
        let sym_path = dir.path().join(sym_key.as_str());
        {
            let mut writer = staging
                .begin_staging_with_key(sym_key.clone(), MAX_UPLOAD_BYTES, DeclaredType::default())
                .unwrap();
            writer.push(b"%PDF-1.7\n").unwrap();

            fs::remove_file(&sym_path).unwrap();
            symlink(&victim, &sym_path).unwrap();
        }
        assert!(
            fs::symlink_metadata(&sym_path)
                .unwrap()
                .file_type()
                .is_symlink()
        );
        assert_eq!(fs::read(&victim).unwrap(), b"keep-me");
        fs::remove_file(&sym_path).unwrap();

        // 3. Substituted file before finish() fails with IdentityMismatch and leaves the
        //    replacement file intact with its permissions untouched.
        let finish_key = StagingKey::generate();
        let finish_path = dir.path().join(finish_key.as_str());
        let mut finish_writer = staging
            .begin_staging_with_key(
                finish_key.clone(),
                MAX_UPLOAD_BYTES,
                DeclaredType::default(),
            )
            .unwrap();
        finish_writer.push(b"%PDF-1.7\n").unwrap();

        let replacement_finish = dir.path().join("replacement-finish");
        fs::write(&replacement_finish, b"123456789").unwrap();
        fs::set_permissions(&replacement_finish, fs::Permissions::from_mode(0o644)).unwrap();
        fs::rename(&replacement_finish, &finish_path).unwrap();

        assert_eq!(
            finish_writer.finish().unwrap_err(),
            UploadError::IdentityMismatch
        );
        assert_eq!(fs::read(&finish_path).unwrap(), b"123456789");
        assert_eq!(
            fs::symlink_metadata(&finish_path)
                .unwrap()
                .permissions()
                .mode()
                & 0o7777,
            0o644
        );
        fs::remove_file(&finish_path).unwrap();

        // 4. Substituted file before failed push cleanup (TooLarge) is preserved intact.
        let push_key = StagingKey::generate();
        let push_path = dir.path().join(push_key.as_str());
        let mut push_writer = staging
            .begin_staging_with_key(push_key.clone(), 10, DeclaredType::default())
            .unwrap();
        push_writer.push(b"%PDF-1.7").unwrap();

        let replacement_push = dir.path().join("replacement-push");
        fs::write(&replacement_push, b"unrelated-push-entry").unwrap();
        fs::set_permissions(&replacement_push, fs::Permissions::from_mode(0o644)).unwrap();
        fs::rename(&replacement_push, &push_path).unwrap();

        assert_eq!(push_writer.push(b"123"), Err(UploadError::TooLarge));
        assert_eq!(fs::read(&push_path).unwrap(), b"unrelated-push-entry");
        assert_eq!(
            fs::symlink_metadata(&push_path)
                .unwrap()
                .permissions()
                .mode()
                & 0o7777,
            0o644
        );
    }
}
