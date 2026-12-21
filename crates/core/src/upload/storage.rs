//! Private same-volume atomic no-replace object storage primitive.
//!
//! Moves a previously staged regular file from [`PrivateStagingDir`] into a
//! distinct trusted [`PrivateObjectDir`] using directory-relative POSIX
//! operations and opaque server-generated [`ObjectKey`]s:
//! - Refuses client paths, traversal, symlinks, non-regular files, wrong
//!   ownership or permissions, extra hardlinks, identity mismatches, and
//!   cross-volume copies.
//! - Uses atomic same-volume no-replace semantics (`renameatx_np(RENAME_EXCL)`
//!   on Apple, `renameat2(RENAME_NOREPLACE)` on Linux with `linkat`/`unlinkat`
//!   fallback) so an existing destination object is never replaced.
//! - Preserves staged bytes on every refusal before the move commits.
//! - Leaves moved objects private and unservable without adding metadata,
//!   activation, scanning mocks, or a ready state.

use std::fmt;
use std::io::ErrorKind;
use std::path::Path;

use super::staging::{PrivateStagingDir, QuarantineState, StagedUpload, StagingKey};
use super::sys::{
    EntryKind, ObjectIdentity, VerifiedDir, generate_opaque_key, rename_no_replace,
    validate_opaque_key, verify_owner_only_regular_file,
};
use super::{MAX_UPLOAD_BYTES, UploadError};

/// Server-generated random opaque key for an object in [`PrivateObjectDir`].
#[derive(Clone, PartialEq, Eq, Hash)]
pub struct ObjectKey(String);

impl ObjectKey {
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

impl fmt::Display for ObjectKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl fmt::Debug for ObjectKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_tuple("ObjectKey").field(&self.0).finish()
    }
}

/// Result of atomically moving a quarantined staged object into a private
/// destination directory without replacing an existing object.
///
/// Holds no filesystem path or read handle and remains unservable until
/// verification and activation work outside this slice lands.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MovedObject {
    pub source_key: StagingKey,
    pub key: ObjectKey,
    pub byte_count: u64,
    pub identity: ObjectIdentity,
}

impl MovedObject {
    /// Moved objects remain unservable in this filesystem-only slice.
    pub const fn is_servable(&self) -> bool {
        false
    }
}

/// Handle to an existing trusted private destination directory (`0o700`,
/// non-symlink, owned by the current effective user).
#[derive(Clone)]
pub struct PrivateObjectDir {
    dir: VerifiedDir,
}

impl fmt::Debug for PrivateObjectDir {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PrivateObjectDir").finish_non_exhaustive()
    }
}

impl PrivateObjectDir {
    /// Bind to an existing private object directory after verifying it is not a
    /// symlink, is a directory, belongs to the current user, and grants
    /// owner-only permissions (`0o700`).
    pub fn open(dir: impl AsRef<Path>) -> Result<Self, UploadError> {
        Ok(Self {
            dir: VerifiedDir::open(dir.as_ref())?,
        })
    }

    #[cfg(test)]
    pub(super) fn with_simulated_dev(&self, dev: u64) -> Self {
        Self {
            dir: self.dir.with_simulated_dev(dev),
        }
    }

    /// Atomically move a [`StagedUpload`] from `staging` into `self` under
    /// `dest_key` on the same volume without replacing an existing object.
    ///
    /// Verifies quarantine state, directory trust, same-volume placement,
    /// owner-only regular file properties, and exact file identity (`device_id`,
    /// `inode`, `byte_count`). Preserves staged bytes on refusal.
    pub fn move_staged(
        &self,
        staging: &PrivateStagingDir,
        staged: &StagedUpload,
        dest_key: &ObjectKey,
    ) -> Result<MovedObject, UploadError> {
        match staged.state {
            QuarantineState::Quarantined => {}
        }
        self.move_with_identity(staging, &staged.key, staged.identity, dest_key)
    }

    /// Atomically move a staged file identified by `(source_key, expected)`
    /// from `staging` into `self` under `dest_key` without replacing an
    /// existing object.
    ///
    /// Refuses symlinks, directories, non-regular files, wrong ownership or
    /// permissions, extra hardlinks, identity mismatches, destination collisions,
    /// cross-volume moves, and mid-flight substitutions while preserving staged
    /// bytes on refusal.
    pub fn move_with_identity(
        &self,
        staging: &PrivateStagingDir,
        source_key: &StagingKey,
        expected: ObjectIdentity,
        dest_key: &ObjectKey,
    ) -> Result<MovedObject, UploadError> {
        self.move_with_op(staging, source_key, expected, dest_key, |src, dst| {
            rename_no_replace(src, source_key.as_str(), dst, dest_key.as_str())
        })
    }

    pub(super) fn move_with_op<F>(
        &self,
        staging: &PrivateStagingDir,
        source_key: &StagingKey,
        expected: ObjectIdentity,
        dest_key: &ObjectKey,
        move_op: F,
    ) -> Result<MovedObject, UploadError>
    where
        F: FnOnce(&VerifiedDir, &VerifiedDir) -> Result<(), UploadError>,
    {
        if expected.byte_count == 0 || expected.byte_count > MAX_UPLOAD_BYTES {
            return Err(UploadError::IdentityMismatch);
        }

        let src_dir = staging.verified_dir();
        let src_dir_stat = src_dir.verify()?;
        let dst_dir_stat = self.dir.verify()?;

        if src_dir_stat.dev == dst_dir_stat.dev && src_dir_stat.ino == dst_dir_stat.ino {
            return Err(UploadError::UntrustedDirectory);
        }
        if src_dir_stat.dev != dst_dir_stat.dev {
            return Err(UploadError::CrossVolume);
        }

        // Fail fast if the destination key already exists (including as a symlink or directory).
        if self.dir.stat_entry_nofollow(dest_key.as_str())?.is_some() {
            return Err(UploadError::AlreadyExists);
        }

        // Inspect and pin the staged file via a directory-relative non-following open.
        let src_entry = src_dir
            .stat_entry_nofollow(source_key.as_str())?
            .ok_or(UploadError::Io(ErrorKind::NotFound))?;
        if src_entry.kind != EntryKind::Regular {
            return Err(UploadError::UntrustedObject);
        }

        let src_fd = src_dir.open_read_nofollow(source_key.as_str())?;
        let pre_identity = verify_owner_only_regular_file(
            &src_fd,
            src_dir,
            source_key.as_str(),
            Some(expected.byte_count),
        )?;
        if pre_identity != expected {
            return Err(UploadError::IdentityMismatch);
        }

        // Re-verify both directories immediately before executing the atomic rename.
        let src_dir_stat = src_dir.verify()?;
        let dst_dir_stat = self.dir.verify()?;
        if src_dir_stat.dev != dst_dir_stat.dev {
            return Err(UploadError::CrossVolume);
        }

        move_op(src_dir, &self.dir)?;

        // Verify the moved entry at destination matches the pinned source inode and
        // owner-only regular file invariants. Since the no-replace rename proved
        // `dest_key` did not exist beforehand, remove any substituted entry on mismatch.
        let dst_fd = match self.dir.open_read_nofollow(dest_key.as_str()) {
            Ok(fd) => fd,
            Err(err) => {
                if matches!(err, UploadError::UntrustedObject) {
                    let _ = self.dir.unlink_entry(dest_key.as_str());
                }
                return Err(err);
            }
        };

        let post_identity = match verify_owner_only_regular_file(
            &dst_fd,
            &self.dir,
            dest_key.as_str(),
            Some(expected.byte_count),
        ) {
            Ok(id) => id,
            Err(err) => {
                let _ = self.dir.unlink_entry(dest_key.as_str());
                return Err(err);
            }
        };

        if post_identity != pre_identity {
            let _ = self.dir.unlink_entry(dest_key.as_str());
            return Err(UploadError::IdentityMismatch);
        }

        self.dir.sync_dir()?;

        Ok(MovedObject {
            source_key: source_key.clone(),
            key: dest_key.clone(),
            byte_count: post_identity.byte_count,
            identity: post_identity,
        })
    }
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::io::Cursor;
    use std::os::unix::fs::{PermissionsExt, symlink};
    use std::path::Path;
    use std::sync::{Arc, Barrier};
    use std::thread;

    use super::*;
    use crate::actions::ActionError;
    use crate::upload::staging::test_util::{
        TempDir, real_png, synthetic_jpeg, synthetic_pdf, synthetic_png,
    };
    use crate::upload::sys::{key_to_cstr, link_and_unlink_no_replace, link_and_unlink_with_hook};
    use crate::upload::{DeclaredType, MAX_UPLOAD_BYTES, UploadKind};

    #[test]
    fn moves_staged_png_jpeg_and_pdf_atomically_preserving_inode_and_unservable_state() {
        let src_dir = TempDir::new_private();
        let dst_dir = TempDir::new_private();
        let staging = PrivateStagingDir::open(src_dir.path()).unwrap();
        let objects = PrivateObjectDir::open(dst_dir.path()).unwrap();

        let cases = [
            (real_png(), UploadKind::Png),
            (synthetic_jpeg(96), UploadKind::Jpeg),
            (synthetic_pdf(140), UploadKind::Pdf),
        ];

        for (bytes, expected_kind) in cases {
            let staged = staging
                .stage_stream(
                    Cursor::new(&bytes),
                    MAX_UPLOAD_BYTES,
                    DeclaredType::default(),
                )
                .unwrap();
            assert_eq!(staged.kind, expected_kind);
            let dest_key = ObjectKey::generate();

            let moved = objects.move_staged(&staging, &staged, &dest_key).unwrap();
            assert!(!moved.is_servable());
            assert_eq!(moved.source_key, staged.key);
            assert_eq!(moved.key, dest_key);
            assert_eq!(moved.byte_count, bytes.len() as u64);
            assert_eq!(moved.identity, staged.identity);

            // Source file was moved away, not copied.
            assert!(!src_dir.path().join(staged.key.as_str()).exists());

            let dest_path = dst_dir.path().join(dest_key.as_str());
            let meta = fs::symlink_metadata(&dest_path).unwrap();
            assert!(meta.is_file());
            assert!(!meta.file_type().is_symlink());
            assert_eq!(meta.permissions().mode() & 0o7777, 0o600);
            assert_eq!(fs::read(&dest_path).unwrap(), bytes);
        }

        assert!(src_dir.entries().is_empty());
        assert_eq!(dst_dir.entries().len(), 3);
    }

    #[test]
    fn accepts_minimum_and_ten_mib_boundary_moves() {
        let src_dir = TempDir::new_private();
        let dst_dir = TempDir::new_private();
        let staging = PrivateStagingDir::open(src_dir.path()).unwrap();
        let objects = PrivateObjectDir::open(dst_dir.path()).unwrap();

        let min_jpeg = vec![0xFF, 0xD8, 0xFF];
        let staged_min = staging
            .stage_stream(
                Cursor::new(&min_jpeg),
                MAX_UPLOAD_BYTES,
                DeclaredType::default(),
            )
            .unwrap();
        let moved_min = objects
            .move_staged(&staging, &staged_min, &ObjectKey::generate())
            .unwrap();
        assert_eq!(moved_min.byte_count, 3);
        assert_eq!(
            fs::read(dst_dir.path().join(moved_min.key.as_str())).unwrap(),
            min_jpeg
        );

        let max_pdf = synthetic_pdf(MAX_UPLOAD_BYTES as usize);
        let staged_max = staging
            .stage_stream(
                Cursor::new(&max_pdf),
                MAX_UPLOAD_BYTES,
                DeclaredType::default(),
            )
            .unwrap();
        let moved_max = objects
            .move_staged(&staging, &staged_max, &ObjectKey::generate())
            .unwrap();
        assert_eq!(moved_max.byte_count, MAX_UPLOAD_BYTES);
        assert_eq!(
            fs::metadata(dst_dir.path().join(moved_max.key.as_str()))
                .unwrap()
                .len(),
            MAX_UPLOAD_BYTES
        );
    }

    #[test]
    fn refuses_destination_collisions_without_replacing_and_preserves_staged_bytes() {
        let src_dir = TempDir::new_private();
        let dst_dir = TempDir::new_private();
        let outside_dir = TempDir::new_private();
        let staging = PrivateStagingDir::open(src_dir.path()).unwrap();
        let objects = PrivateObjectDir::open(dst_dir.path()).unwrap();

        let payload = synthetic_png(64);
        let staged = staging
            .stage_stream(
                Cursor::new(&payload),
                MAX_UPLOAD_BYTES,
                DeclaredType::default(),
            )
            .unwrap();

        // 1. Collision with existing regular file.
        let file_key = ObjectKey::generate();
        let existing_file = dst_dir.path().join(file_key.as_str());
        fs::write(&existing_file, b"existing-object").unwrap();
        fs::set_permissions(&existing_file, fs::Permissions::from_mode(0o600)).unwrap();

        assert_eq!(
            objects
                .move_staged(&staging, &staged, &file_key)
                .unwrap_err(),
            UploadError::AlreadyExists
        );
        assert_eq!(fs::read(&existing_file).unwrap(), b"existing-object");
        assert_eq!(
            fs::read(src_dir.path().join(staged.key.as_str())).unwrap(),
            payload
        );

        // 2. Collision with existing symlink (dangling).
        let link_key = ObjectKey::generate();
        let victim = outside_dir.path().join("victim");
        let existing_link = dst_dir.path().join(link_key.as_str());
        symlink(&victim, &existing_link).unwrap();

        assert_eq!(
            objects
                .move_staged(&staging, &staged, &link_key)
                .unwrap_err(),
            UploadError::AlreadyExists
        );
        assert!(!victim.exists());
        assert!(
            fs::symlink_metadata(&existing_link)
                .unwrap()
                .file_type()
                .is_symlink()
        );
        assert_eq!(
            fs::read(src_dir.path().join(staged.key.as_str())).unwrap(),
            payload
        );

        // 3. Collision with existing directory.
        let dir_key = ObjectKey::generate();
        let existing_subdir = dst_dir.path().join(dir_key.as_str());
        fs::create_dir(&existing_subdir).unwrap();

        assert_eq!(
            objects
                .move_staged(&staging, &staged, &dir_key)
                .unwrap_err(),
            UploadError::AlreadyExists
        );
        assert!(fs::symlink_metadata(&existing_subdir).unwrap().is_dir());
        assert_eq!(
            fs::read(src_dir.path().join(staged.key.as_str())).unwrap(),
            payload
        );
    }

    #[test]
    fn refuses_symlinks_non_regular_files_bad_permissions_and_hardlinks_preserving_bytes() {
        let src_dir = TempDir::new_private();
        let dst_dir = TempDir::new_private();
        let outside = TempDir::new_private();
        let staging = PrivateStagingDir::open(src_dir.path()).unwrap();
        let objects = PrivateObjectDir::open(dst_dir.path()).unwrap();

        // 1. Symlink at source key.
        let target = outside.path().join("real-target");
        let target_bytes = synthetic_png(40);
        fs::write(&target, &target_bytes).unwrap();
        fs::set_permissions(&target, fs::Permissions::from_mode(0o600)).unwrap();

        let sym_staged = staging
            .stage_stream(
                Cursor::new(&target_bytes),
                MAX_UPLOAD_BYTES,
                DeclaredType::default(),
            )
            .unwrap();
        let sym_path = src_dir.path().join(sym_staged.key.as_str());
        fs::remove_file(&sym_path).unwrap();
        symlink(&target, &sym_path).unwrap();

        let dest_key = ObjectKey::generate();
        assert_eq!(
            objects
                .move_staged(&staging, &sym_staged, &dest_key)
                .unwrap_err(),
            UploadError::UntrustedObject
        );
        assert!(dst_dir.entries().is_empty());
        assert!(
            fs::symlink_metadata(&sym_path)
                .unwrap()
                .file_type()
                .is_symlink()
        );

        // 2. Non-regular directory entry at source key.
        let dir_staged = staging
            .stage_stream(
                Cursor::new(&target_bytes),
                MAX_UPLOAD_BYTES,
                DeclaredType::default(),
            )
            .unwrap();
        let entry_dir_path = src_dir.path().join(dir_staged.key.as_str());
        fs::remove_file(&entry_dir_path).unwrap();
        fs::create_dir(&entry_dir_path).unwrap();
        assert_eq!(
            objects
                .move_staged(&staging, &dir_staged, &ObjectKey::generate())
                .unwrap_err(),
            UploadError::UntrustedObject
        );
        assert!(dst_dir.entries().is_empty());

        // 3. Loosened or wrong permissions on staged file preserve staged bytes.
        let perm_bytes = synthetic_pdf(50);
        let perm_staged = staging
            .stage_stream(
                Cursor::new(&perm_bytes),
                MAX_UPLOAD_BYTES,
                DeclaredType::default(),
            )
            .unwrap();
        let perm_path = src_dir.path().join(perm_staged.key.as_str());
        for bad_mode in [0o644, 0o640, 0o604, 0o700, 0o400] {
            fs::set_permissions(&perm_path, fs::Permissions::from_mode(bad_mode)).unwrap();
            assert_eq!(
                objects
                    .move_staged(&staging, &perm_staged, &ObjectKey::generate())
                    .unwrap_err(),
                UploadError::UntrustedObject,
                "mode={bad_mode:#o}"
            );
            assert_eq!(fs::read(&perm_path).unwrap(), perm_bytes);
            assert!(dst_dir.entries().is_empty());
        }
        fs::set_permissions(&perm_path, fs::Permissions::from_mode(0o600)).unwrap();

        // 4. Extra hardlink alias (`st_nlink > 1`) is refused and preserves staged bytes.
        let alias_path = outside.path().join("alias");
        fs::hard_link(&perm_path, &alias_path).unwrap();
        assert_eq!(
            objects
                .move_staged(&staging, &perm_staged, &ObjectKey::generate())
                .unwrap_err(),
            UploadError::UntrustedObject
        );
        assert_eq!(fs::read(&perm_path).unwrap(), perm_bytes);
        assert!(dst_dir.entries().is_empty());
        fs::remove_file(&alias_path).unwrap();

        // After removing alias, the preserved staged file can now move cleanly.
        let moved = objects
            .move_staged(&staging, &perm_staged, &ObjectKey::generate())
            .unwrap();
        assert_eq!(
            fs::read(dst_dir.path().join(moved.key.as_str())).unwrap(),
            perm_bytes
        );
    }

    #[test]
    fn refuses_substitution_and_identity_mismatch_preserving_staged_bytes() {
        let src_dir = TempDir::new_private();
        let dst_dir = TempDir::new_private();
        let staging = PrivateStagingDir::open(src_dir.path()).unwrap();
        let objects = PrivateObjectDir::open(dst_dir.path()).unwrap();

        let original = synthetic_png(64);
        let staged = staging
            .stage_stream(
                Cursor::new(&original),
                MAX_UPLOAD_BYTES,
                DeclaredType::default(),
            )
            .unwrap();
        let staged_path = src_dir.path().join(staged.key.as_str());

        // 1. Expected byte count mismatch (0, overflow, or off-by-one).
        assert_eq!(
            objects
                .move_with_identity(
                    &staging,
                    &staged.key,
                    ObjectIdentity {
                        byte_count: 0,
                        ..staged.identity
                    },
                    &ObjectKey::generate(),
                )
                .unwrap_err(),
            UploadError::IdentityMismatch
        );
        assert_eq!(
            objects
                .move_with_identity(
                    &staging,
                    &staged.key,
                    ObjectIdentity {
                        byte_count: MAX_UPLOAD_BYTES + 1,
                        ..staged.identity
                    },
                    &ObjectKey::generate(),
                )
                .unwrap_err(),
            UploadError::IdentityMismatch
        );
        assert_eq!(
            objects
                .move_with_identity(
                    &staging,
                    &staged.key,
                    ObjectIdentity {
                        byte_count: staged.byte_count + 1,
                        ..staged.identity
                    },
                    &ObjectKey::generate(),
                )
                .unwrap_err(),
            UploadError::IdentityMismatch
        );
        assert_eq!(fs::read(&staged_path).unwrap(), original);
        assert!(dst_dir.entries().is_empty());

        // 2. Same-size inode substitution at the staged key is caught by identity check.
        let replacement = synthetic_jpeg(64);
        let tmp_swap = src_dir.path().join("swap");
        fs::write(&tmp_swap, &replacement).unwrap();
        fs::set_permissions(&tmp_swap, fs::Permissions::from_mode(0o600)).unwrap();
        fs::rename(&tmp_swap, &staged_path).unwrap();

        assert_eq!(
            objects
                .move_staged(&staging, &staged, &ObjectKey::generate())
                .unwrap_err(),
            UploadError::IdentityMismatch
        );
        assert_eq!(fs::read(&staged_path).unwrap(), replacement);
        assert!(dst_dir.entries().is_empty());

        // 3. Mid-move substitution between openat and rename (via move_with_op hook) is caught
        //    at destination and cleaned up so the destination dir never keeps a substituted entry.
        let clean = staging
            .stage_stream(
                Cursor::new(&original),
                MAX_UPLOAD_BYTES,
                DeclaredType::default(),
            )
            .unwrap();
        let clean_path = src_dir.path().join(clean.key.as_str());
        let dst_key = ObjectKey::generate();
        let outside = TempDir::new_private();
        let rogue_target = outside.path().join("rogue");
        fs::write(&rogue_target, b"rogue").unwrap();

        let err = objects
            .move_with_op(
                &staging,
                &clean.key,
                clean.identity,
                &dst_key,
                |src, dst| {
                    // Simulate an attacker swapping `clean.key` with a symlink right before rename.
                    fs::remove_file(&clean_path).unwrap();
                    symlink(&rogue_target, &clean_path).unwrap();
                    rename_no_replace(src, clean.key.as_str(), dst, dst_key.as_str())
                },
            )
            .unwrap_err();
        assert_eq!(err, UploadError::UntrustedObject);
        assert!(dst_dir.entries().is_empty());
    }

    #[test]
    fn refuses_cross_volume_and_untrusted_directories_and_traversal() {
        let src_dir = TempDir::new_private();
        let dst_dir = TempDir::new_private();
        let staging = PrivateStagingDir::open(src_dir.path()).unwrap();
        let objects = PrivateObjectDir::open(dst_dir.path()).unwrap();

        let payload = synthetic_png(48);
        let staged = staging
            .stage_stream(
                Cursor::new(&payload),
                MAX_UPLOAD_BYTES,
                DeclaredType::default(),
            )
            .unwrap();
        let staged_path = src_dir.path().join(staged.key.as_str());

        // 1. Cross-volume device mismatch refuses without copying and preserves staged bytes.
        let different_dev = staged.identity.device_id.wrapping_add(1);
        let foreign_objects = objects.with_simulated_dev(different_dev);
        assert_eq!(
            foreign_objects
                .move_staged(&staging, &staged, &ObjectKey::generate())
                .unwrap_err(),
            UploadError::CrossVolume
        );
        assert_eq!(fs::read(&staged_path).unwrap(), payload);
        assert!(dst_dir.entries().is_empty());

        // 2. Kernel EXDEV error also refuses as CrossVolume and preserves staged bytes.
        assert_eq!(
            objects
                .move_with_op(
                    &staging,
                    &staged.key,
                    staged.identity,
                    &ObjectKey::generate(),
                    |_, _| Err(UploadError::CrossVolume),
                )
                .unwrap_err(),
            UploadError::CrossVolume
        );
        assert_eq!(fs::read(&staged_path).unwrap(), payload);
        assert!(dst_dir.entries().is_empty());

        // 3. Same directory used for both staging and destination is refused.
        let same_as_staging = PrivateObjectDir::open(src_dir.path()).unwrap();
        assert_eq!(
            same_as_staging
                .move_staged(&staging, &staged, &ObjectKey::generate())
                .unwrap_err(),
            UploadError::UntrustedDirectory
        );
        assert_eq!(fs::read(&staged_path).unwrap(), payload);

        // 4. Untrusted destination directories (relative, traversal, symlink, bad mode, missing).
        assert_eq!(
            PrivateObjectDir::open(Path::new("")).unwrap_err(),
            UploadError::UntrustedDirectory
        );
        assert_eq!(
            PrivateObjectDir::open(Path::new("relative/objects")).unwrap_err(),
            UploadError::UntrustedDirectory
        );
        assert_eq!(
            PrivateObjectDir::open(dst_dir.path().join("..")).unwrap_err(),
            UploadError::UntrustedDirectory
        );
        assert_eq!(
            PrivateObjectDir::open(dst_dir.path().join(".")).unwrap_err(),
            UploadError::UntrustedDirectory
        );
        assert_eq!(
            PrivateObjectDir::open(dst_dir.path().join("missing")).unwrap_err(),
            UploadError::Io(ErrorKind::NotFound)
        );

        let link_dir = src_dir.path().join("dst-link");
        symlink(dst_dir.path(), &link_dir).unwrap();
        assert_eq!(
            PrivateObjectDir::open(&link_dir).unwrap_err(),
            UploadError::UntrustedDirectory
        );
        fs::remove_file(&link_dir).unwrap();

        for bad_mode in [0o755, 0o750, 0o701, 0o777, 0o500] {
            let bad_dir = TempDir::with_mode(bad_mode);
            assert_eq!(
                PrivateObjectDir::open(bad_dir.path()).unwrap_err(),
                UploadError::UntrustedDirectory
            );
        }

        // Mid-flight destination dir permission loosening refuses and preserves staged bytes.
        fs::set_permissions(dst_dir.path(), fs::Permissions::from_mode(0o755)).unwrap();
        assert_eq!(
            objects
                .move_staged(&staging, &staged, &ObjectKey::generate())
                .unwrap_err(),
            UploadError::UntrustedDirectory
        );
        assert_eq!(fs::read(&staged_path).unwrap(), payload);
        fs::set_permissions(dst_dir.path(), fs::Permissions::from_mode(0o700)).unwrap();

        // 5. ObjectKey parser rejects traversal, paths, uppercase, and invalid lengths.
        let valid = ObjectKey::generate();
        assert_eq!(ObjectKey::parse(valid.as_str()).unwrap(), valid);
        for bad in [
            "",
            ".",
            "..",
            "../secret",
            "dir/file",
            "dir\\file",
            "file.pdf",
            &"a".repeat(63),
            &"a".repeat(65),
            &"A".repeat(64),
            &format!("{}\0", "a".repeat(63)),
            &format!("{} ", "a".repeat(63)),
        ] {
            assert_eq!(
                ObjectKey::parse(bad).unwrap_err(),
                UploadError::InvalidKey,
                "bad={bad:?}"
            );
        }

        assert_eq!(
            ActionError::from(UploadError::AlreadyExists),
            ActionError::Conflict
        );
        assert_eq!(
            ActionError::from(UploadError::IdentityMismatch),
            ActionError::Conflict
        );
        assert_eq!(
            ActionError::from(UploadError::CrossVolume),
            ActionError::Storage
        );
        assert_eq!(
            ActionError::from(UploadError::UntrustedObject),
            ActionError::Storage
        );
    }

    #[test]
    fn duplicate_and_interrupted_moves_preserve_existing_and_staged_bytes() {
        let src_dir = TempDir::new_private();
        let dst_dir = TempDir::new_private();
        let staging = PrivateStagingDir::open(src_dir.path()).unwrap();
        let objects = PrivateObjectDir::open(dst_dir.path()).unwrap();

        let payload = synthetic_png(72);
        let staged = staging
            .stage_stream(
                Cursor::new(&payload),
                MAX_UPLOAD_BYTES,
                DeclaredType::default(),
            )
            .unwrap();
        let dest_key = ObjectKey::generate();

        // 1. Interrupted fallback move (after linkat, before unlinkat) rolls back destination
        //    and preserves staged bytes cleanly so a subsequent retry succeeds.
        let err = objects
            .move_with_op(
                &staging,
                &staged.key,
                staged.identity,
                &dest_key,
                |src, dst| {
                    let s = key_to_cstr(staged.key.as_str())?;
                    let d = key_to_cstr(dest_key.as_str())?;
                    link_and_unlink_with_hook(src.dir_fd(), &s, dst.dir_fd(), &d, || {
                        Err(UploadError::Io(ErrorKind::Interrupted))
                    })
                },
            )
            .unwrap_err();
        assert_eq!(err, UploadError::Io(ErrorKind::Interrupted));
        assert!(!dst_dir.path().join(dest_key.as_str()).exists());
        assert_eq!(
            fs::read(src_dir.path().join(staged.key.as_str())).unwrap(),
            payload
        );

        // Retry after simulated interruption succeeds.
        let moved = objects.move_staged(&staging, &staged, &dest_key).unwrap();
        assert_eq!(
            fs::read(dst_dir.path().join(moved.key.as_str())).unwrap(),
            payload
        );
        assert!(!src_dir.path().join(staged.key.as_str()).exists());

        // 2. Duplicate move of the same staged upload to the same key fails with AlreadyExists
        //    and leaves the already-moved destination bytes untouched.
        assert_eq!(
            objects
                .move_staged(&staging, &staged, &dest_key)
                .unwrap_err(),
            UploadError::AlreadyExists
        );
        assert_eq!(
            fs::read(dst_dir.path().join(dest_key.as_str())).unwrap(),
            payload
        );

        // 3. Duplicate move of the same staged upload to a new key fails with NotFound.
        assert_eq!(
            objects
                .move_staged(&staging, &staged, &ObjectKey::generate())
                .unwrap_err(),
            UploadError::Io(ErrorKind::NotFound)
        );
        assert_eq!(
            fs::read(dst_dir.path().join(dest_key.as_str())).unwrap(),
            payload
        );

        // 4. Fallback linkat+unlinkat path also enforces no-replace and succeeds cleanly.
        let fallback_staged = staging
            .stage_stream(
                Cursor::new(&payload),
                MAX_UPLOAD_BYTES,
                DeclaredType::default(),
            )
            .unwrap();
        assert_eq!(
            objects
                .move_with_op(
                    &staging,
                    &fallback_staged.key,
                    fallback_staged.identity,
                    &dest_key,
                    |src, dst| {
                        let s = key_to_cstr(fallback_staged.key.as_str())?;
                        let d = key_to_cstr(dest_key.as_str())?;
                        link_and_unlink_no_replace(src.dir_fd(), &s, dst.dir_fd(), &d)
                    },
                )
                .unwrap_err(),
            UploadError::AlreadyExists
        );
        assert_eq!(
            fs::read(src_dir.path().join(fallback_staged.key.as_str())).unwrap(),
            payload
        );

        let fallback_dest = ObjectKey::generate();
        let fallback_moved = objects
            .move_with_op(
                &staging,
                &fallback_staged.key,
                fallback_staged.identity,
                &fallback_dest,
                |src, dst| {
                    let s = key_to_cstr(fallback_staged.key.as_str())?;
                    let d = key_to_cstr(fallback_dest.as_str())?;
                    link_and_unlink_no_replace(src.dir_fd(), &s, dst.dir_fd(), &d)
                },
            )
            .unwrap();
        assert_eq!(fallback_moved.identity, fallback_staged.identity);
        assert!(!src_dir.path().join(fallback_staged.key.as_str()).exists());
        assert_eq!(
            fs::read(dst_dir.path().join(fallback_dest.as_str())).unwrap(),
            payload
        );
    }

    #[test]
    fn concurrent_races_on_same_source_and_same_destination_are_atomic_and_preserve_losers() {
        // Race A: 8 threads race to move the same staged object to distinct destination keys.
        // Exactly one succeeds; the rest fail cleanly with NotFound.
        {
            let src_dir = TempDir::new_private();
            let dst_dir = TempDir::new_private();
            let staging = PrivateStagingDir::open(src_dir.path()).unwrap();
            let objects = PrivateObjectDir::open(dst_dir.path()).unwrap();

            let payload = synthetic_pdf(128);
            let staged = staging
                .stage_stream(
                    Cursor::new(&payload),
                    MAX_UPLOAD_BYTES,
                    DeclaredType::default(),
                )
                .unwrap();

            let threads = 8;
            let barrier = Arc::new(Barrier::new(threads));
            let mut handles = Vec::with_capacity(threads);
            for _ in 0..threads {
                let staging = staging.clone();
                let objects = objects.clone();
                let staged = staged.clone();
                let barrier = Arc::clone(&barrier);
                handles.push(thread::spawn(move || {
                    let dest_key = ObjectKey::generate();
                    barrier.wait();
                    objects.move_staged(&staging, &staged, &dest_key)
                }));
            }

            let mut successes = Vec::new();
            let mut not_found = 0usize;
            for h in handles {
                match h.join().unwrap() {
                    Ok(moved) => successes.push(moved),
                    Err(UploadError::Io(ErrorKind::NotFound)) => not_found += 1,
                    Err(other) => panic!("unexpected race error: {other:?}"),
                }
            }

            assert_eq!(successes.len(), 1);
            assert_eq!(not_found, threads - 1);
            assert!(src_dir.entries().is_empty());
            assert_eq!(dst_dir.entries().len(), 1);
            assert_eq!(
                fs::read(dst_dir.path().join(successes[0].key.as_str())).unwrap(),
                payload
            );
        }

        // Race B: 8 threads stage distinct payloads and race to claim the same destination key.
        // Exactly one succeeds; all 7 losers fail with AlreadyExists and preserve staged bytes.
        {
            let src_dir = TempDir::new_private();
            let dst_dir = TempDir::new_private();
            let staging = PrivateStagingDir::open(src_dir.path()).unwrap();
            let objects = PrivateObjectDir::open(dst_dir.path()).unwrap();
            let contested_key = ObjectKey::generate();

            let threads = 8;
            let mut staged_items = Vec::with_capacity(threads);
            for i in 0..threads {
                let mut payload = synthetic_png(48);
                payload[16] = i as u8;
                let staged = staging
                    .stage_stream(
                        Cursor::new(&payload),
                        MAX_UPLOAD_BYTES,
                        DeclaredType::default(),
                    )
                    .unwrap();
                staged_items.push((staged, payload));
            }

            let barrier = Arc::new(Barrier::new(threads));
            let mut handles = Vec::with_capacity(threads);
            for (staged, payload) in staged_items {
                let staging = staging.clone();
                let objects = objects.clone();
                let key = contested_key.clone();
                let barrier = Arc::clone(&barrier);
                handles.push(thread::spawn(move || {
                    barrier.wait();
                    let res = objects.move_staged(&staging, &staged, &key);
                    (staged, payload, res)
                }));
            }

            let mut winner: Option<Vec<u8>> = None;
            let mut losers = 0usize;
            for h in handles {
                let (staged, payload, res) = h.join().unwrap();
                match res {
                    Ok(moved) => {
                        assert!(winner.is_none());
                        assert_eq!(moved.key, contested_key);
                        assert!(!src_dir.path().join(staged.key.as_str()).exists());
                        winner = Some(payload);
                    }
                    Err(UploadError::AlreadyExists) => {
                        losers += 1;
                        assert_eq!(
                            fs::read(src_dir.path().join(staged.key.as_str())).unwrap(),
                            payload
                        );
                    }
                    Err(other) => panic!("unexpected collision race error: {other:?}"),
                }
            }

            let winner_bytes = winner.expect("one racer must win the destination key");
            assert_eq!(losers, threads - 1);
            assert_eq!(dst_dir.entries().len(), 1);
            assert_eq!(src_dir.entries().len(), threads - 1);
            assert_eq!(
                fs::read(dst_dir.path().join(contested_key.as_str())).unwrap(),
                winner_bytes
            );
        }

        // Race C: Concurrent symlink substitution against move_staged never leaves a symlink
        // in destination.
        {
            let src_dir = TempDir::new_private();
            let dst_dir = TempDir::new_private();
            let outside = TempDir::new_private();
            let staging = PrivateStagingDir::open(src_dir.path()).unwrap();
            let objects = PrivateObjectDir::open(dst_dir.path()).unwrap();
            let victim = outside.path().join("victim");
            fs::write(&victim, b"victim").unwrap();

            for _ in 0..32 {
                let payload = synthetic_png(32);
                let staged = staging
                    .stage_stream(
                        Cursor::new(&payload),
                        MAX_UPLOAD_BYTES,
                        DeclaredType::default(),
                    )
                    .unwrap();
                let staged_path = src_dir.path().join(staged.key.as_str());
                let dest_key = ObjectKey::generate();
                let barrier = Arc::new(Barrier::new(2));

                let b1 = Arc::clone(&barrier);
                let swap_path = staged_path.clone();
                let victim_path = victim.clone();
                let swapper = thread::spawn(move || {
                    b1.wait();
                    let _ = fs::remove_file(&swap_path);
                    let _ = symlink(&victim_path, &swap_path);
                });

                let b2 = Arc::clone(&barrier);
                let staging_c = staging.clone();
                let objects_c = objects.clone();
                let staged_c = staged.clone();
                let dest_c = dest_key.clone();
                let mover = thread::spawn(move || {
                    b2.wait();
                    objects_c.move_staged(&staging_c, &staged_c, &dest_c)
                });

                swapper.join().unwrap();
                match mover.join().unwrap() {
                    Ok(moved) => {
                        let dest_path = dst_dir.path().join(moved.key.as_str());
                        let meta = fs::symlink_metadata(&dest_path).unwrap();
                        assert!(meta.is_file() && !meta.file_type().is_symlink());
                        assert_eq!(fs::read(&dest_path).unwrap(), payload);
                    }
                    Err(
                        UploadError::UntrustedObject
                        | UploadError::IdentityMismatch
                        | UploadError::Io(ErrorKind::NotFound),
                    ) => {
                        assert!(!dst_dir.path().join(dest_key.as_str()).exists());
                    }
                    Err(other) => panic!("unexpected substitution race error: {other:?}"),
                }
                let _ = fs::remove_file(&staged_path);
            }
        }
    }
}
