//! Bounded streaming validation and private quarantine staging for uploads.
//!
//! Enforces the 10 MiB hard ceiling from ADR 0034, verifies PNG, JPEG and PDF
//! magic signatures at offset 0, checks consistency between declared type
//! hints (`Content-Type` and extension) and the detected signature, and stages
//! validated streams into an existing trusted private directory under opaque
//! server-generated keys with owner-only permissions.
//!
//! Objects staged here remain quarantined and unservable: this module exposes
//! no serving, scanning, database, or HTTP endpoint functionality, and makes no
//! claim about malware safety.

use std::io::{ErrorKind, Read, Write};

use crate::actions::ActionError;

mod staging;
mod storage;
mod sys;

#[cfg(test)]
pub(crate) use staging::test_util;
pub use staging::{PrivateStagingDir, QuarantineState, StagedUpload, StagedWriter, StagingKey};
pub use storage::{MovedObject, ObjectKey, PrivateObjectDir};
pub use sys::ObjectIdentity;

/// Hard maximum size for a single uploaded attachment (10 MiB).
pub const MAX_UPLOAD_BYTES: u64 = 10 * 1024 * 1024;

const PNG_SIGNATURE: [u8; 8] = [0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A];
const JPEG_SIGNATURE: [u8; 3] = [0xFF, 0xD8, 0xFF];
const PDF_SIGNATURE: [u8; 5] = *b"%PDF-";
const MAX_SIGNATURE_LEN: usize = PNG_SIGNATURE.len();
const STREAM_BUFFER_BYTES: usize = 8192;

/// Allowed attachment formats recognised by signature and media type.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum UploadKind {
    Pdf,
    Png,
    Jpeg,
}

impl UploadKind {
    /// Canonical MIME type for this upload kind.
    pub const fn mime_type(self) -> &'static str {
        match self {
            Self::Pdf => "application/pdf",
            Self::Png => "image/png",
            Self::Jpeg => "image/jpeg",
        }
    }

    /// Canonical lowercase file extension without a leading dot.
    pub const fn extension(self) -> &'static str {
        match self {
            Self::Pdf => "pdf",
            Self::Png => "png",
            Self::Jpeg => "jpg",
        }
    }

    /// Parse a declared HTTP `Content-Type` media type against the allowlist.
    ///
    /// Optional parameters after `;` (such as `; charset=binary`) are ignored.
    /// Non-canonical types such as `image/jpg` or `application/octet-stream`
    /// are rejected.
    pub fn from_mime(raw: &str) -> Option<Self> {
        if raw.bytes().any(|b| b.is_ascii_control()) {
            return None;
        }
        let essence = raw.split(';').next()?.trim();
        if essence.eq_ignore_ascii_case("application/pdf") {
            Some(Self::Pdf)
        } else if essence.eq_ignore_ascii_case("image/png") {
            Some(Self::Png)
        } else if essence.eq_ignore_ascii_case("image/jpeg") {
            Some(Self::Jpeg)
        } else {
            None
        }
    }

    /// Parse a declared extension (with or without one leading `.`).
    ///
    /// Rejects path separators, extra dots, whitespace and control characters.
    pub fn from_extension(raw: &str) -> Option<Self> {
        let ext = raw.strip_prefix('.').unwrap_or(raw);
        if ext.is_empty() || !ext.bytes().all(|b| b.is_ascii_alphanumeric()) {
            return None;
        }
        if ext.eq_ignore_ascii_case("pdf") {
            Some(Self::Pdf)
        } else if ext.eq_ignore_ascii_case("png") {
            Some(Self::Png)
        } else if ext.eq_ignore_ascii_case("jpg") || ext.eq_ignore_ascii_case("jpeg") {
            Some(Self::Jpeg)
        } else {
            None
        }
    }
}

/// Optional client-declared type hints to cross-check against the stream bytes.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct DeclaredType<'a> {
    pub content_type: Option<&'a str>,
    pub extension: Option<&'a str>,
}

impl DeclaredType<'_> {
    /// Validate any declared hints and ensure they agree with each other.
    pub fn resolve(&self) -> Result<Option<UploadKind>, UploadError> {
        let mime_kind = match self.content_type {
            Some(raw) => Some(UploadKind::from_mime(raw).ok_or(UploadError::UnsupportedType)?),
            None => None,
        };
        let ext_kind = match self.extension {
            Some(raw) => Some(UploadKind::from_extension(raw).ok_or(UploadError::UnsupportedType)?),
            None => None,
        };
        match (mime_kind, ext_kind) {
            (Some(m), Some(e)) if m != e => Err(UploadError::TypeMismatch),
            (Some(k), _) | (_, Some(k)) => Ok(Some(k)),
            (None, None) => Ok(None),
        }
    }
}

/// Errors returned while validating a bounded upload stream.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum UploadError {
    #[error("upload.invalid_limit")]
    InvalidLimit,
    #[error("upload.empty")]
    Empty,
    #[error("upload.too_large")]
    TooLarge,
    #[error("upload.unsupported_type")]
    UnsupportedType,
    #[error("upload.invalid_signature")]
    InvalidSignature,
    #[error("upload.type_mismatch")]
    TypeMismatch,
    #[error("upload.untrusted_directory")]
    UntrustedDirectory,
    #[error("upload.untrusted_object")]
    UntrustedObject,
    #[error("upload.identity_mismatch")]
    IdentityMismatch,
    #[error("upload.cross_volume")]
    CrossVolume,
    #[error("upload.already_exists")]
    AlreadyExists,
    #[error("upload.atomic_move_unsupported")]
    AtomicMoveUnsupported,
    #[error("upload.indeterminate_move")]
    IndeterminateMove,
    #[error("upload.invalid_key")]
    InvalidKey,
    #[error("upload.io")]
    Io(ErrorKind),
}

impl UploadError {
    /// Returns `true` when an atomic rename succeeded but post-move
    /// verification or directory sync failed, leaving the destination entry
    /// untouched and unservable for reconciliation.
    pub const fn is_indeterminate(self) -> bool {
        matches!(self, Self::IndeterminateMove)
    }
}

impl From<std::io::Error> for UploadError {
    fn from(err: std::io::Error) -> Self {
        Self::Io(err.kind())
    }
}

impl From<UploadError> for ActionError {
    fn from(err: UploadError) -> Self {
        match err {
            UploadError::TooLarge => Self::TooLarge,
            UploadError::Io(_)
            | UploadError::UntrustedDirectory
            | UploadError::UntrustedObject
            | UploadError::CrossVolume
            | UploadError::AtomicMoveUnsupported
            | UploadError::IndeterminateMove => Self::Storage,
            UploadError::AlreadyExists | UploadError::IdentityMismatch => Self::Conflict,
            UploadError::InvalidLimit
            | UploadError::Empty
            | UploadError::UnsupportedType
            | UploadError::InvalidSignature
            | UploadError::TypeMismatch
            | UploadError::InvalidKey => Self::Invalid,
        }
    }
}

/// Result of streaming and validating an upload input.
///
/// Indicates that the input stayed within the configured byte bound and
/// matched the detected signature and declared type hints. It does not claim
/// the content is free of malware or structurally valid beyond its signature.
#[derive(Debug, PartialEq, Eq)]
pub struct ValidatedUpload<W> {
    pub kind: UploadKind,
    pub byte_count: u64,
    pub writer: W,
}

/// Incremental bounded validator that checks header signatures before
/// forwarding bytes to an inner [`Write`] sink.
pub struct UploadValidator<W> {
    writer: W,
    max_bytes: u64,
    expected: Option<UploadKind>,
    header: [u8; MAX_SIGNATURE_LEN],
    header_len: usize,
    detected: Option<UploadKind>,
    bytes_read: u64,
    failed: Option<UploadError>,
}

impl<W: Write> UploadValidator<W> {
    /// Start a bounded validator with `max_bytes` in `1..=MAX_UPLOAD_BYTES`.
    pub fn new(writer: W, max_bytes: u64, declared: DeclaredType<'_>) -> Result<Self, UploadError> {
        if max_bytes == 0 || max_bytes > MAX_UPLOAD_BYTES {
            return Err(UploadError::InvalidLimit);
        }
        let expected = declared.resolve()?;
        Ok(Self {
            writer,
            max_bytes,
            expected,
            header: [0; MAX_SIGNATURE_LEN],
            header_len: 0,
            detected: None,
            bytes_read: 0,
            failed: None,
        })
    }

    /// Number of input bytes accepted so far.
    pub fn bytes_read(&self) -> u64 {
        self.bytes_read
    }

    /// Detected format once enough leading bytes have arrived.
    pub fn detected_kind(&self) -> Option<UploadKind> {
        self.detected
    }

    pub(crate) fn writer_mut(&mut self) -> &mut W {
        &mut self.writer
    }

    /// Validate and forward one chunk of the upload stream.
    ///
    /// Returns [`UploadError::TooLarge`] before forwarding any chunk that would
    /// exceed `max_bytes`, and holds back up to 8 leading bytes until the file
    /// signature and declared type consistency are verified. Any error puts the
    /// validator into a terminal failed state so subsequent calls to `push` and
    /// `finish` also fail with that error.
    pub fn push(&mut self, chunk: &[u8]) -> Result<(), UploadError> {
        if let Some(err) = self.failed {
            return Err(err);
        }
        if let Err(err) = self.push_inner(chunk) {
            self.failed = Some(err);
            return Err(err);
        }
        Ok(())
    }

    fn push_inner(&mut self, chunk: &[u8]) -> Result<(), UploadError> {
        if chunk.is_empty() {
            return Ok(());
        }
        let chunk_len = u64::try_from(chunk.len()).map_err(|_| UploadError::TooLarge)?;
        let next_total = self
            .bytes_read
            .checked_add(chunk_len)
            .ok_or(UploadError::TooLarge)?;
        if next_total > self.max_bytes {
            return Err(UploadError::TooLarge);
        }

        if self.detected.is_some() {
            self.writer.write_all(chunk)?;
            self.bytes_read = next_total;
            return Ok(());
        }

        let take = chunk.len().min(MAX_SIGNATURE_LEN - self.header_len);
        self.header[self.header_len..self.header_len + take].copy_from_slice(&chunk[..take]);
        let next_header_len = self.header_len + take;

        if let Some(kind) = check_prefix(&self.header[..next_header_len])? {
            if let Some(expected) = self.expected
                && expected != kind
            {
                return Err(UploadError::TypeMismatch);
            }
            self.header_len = next_header_len;
            self.detected = Some(kind);
            self.writer.write_all(&self.header[..self.header_len])?;
            if take < chunk.len() {
                self.writer.write_all(&chunk[take..])?;
            }
            self.bytes_read = next_total;
        } else {
            self.header_len = next_header_len;
            self.bytes_read = next_total;
        }

        Ok(())
    }

    /// Finalise the stream after EOF, ensuring no prior failure, non-empty input
    /// and a complete signature.
    pub fn finish(mut self) -> Result<ValidatedUpload<W>, UploadError> {
        if let Some(err) = self.failed {
            return Err(err);
        }
        if self.bytes_read == 0 {
            return Err(UploadError::Empty);
        }
        let kind = self.detected.ok_or(UploadError::InvalidSignature)?;
        self.writer.flush()?;
        Ok(ValidatedUpload {
            kind,
            byte_count: self.bytes_read,
            writer: self.writer,
        })
    }
}

/// Stream from `reader` into `writer`, enforcing `max_bytes <= MAX_UPLOAD_BYTES`,
/// PNG/JPEG/PDF signatures and declared type consistency.
///
/// Stops reading immediately if the stream exceeds `max_bytes` by even one byte
/// or once an invalid or mismatched header is seen.
pub fn validate_stream<R: Read, W: Write>(
    reader: R,
    writer: W,
    max_bytes: u64,
    declared: DeclaredType<'_>,
) -> Result<ValidatedUpload<W>, UploadError> {
    let mut validator = UploadValidator::new(writer, max_bytes, declared)?;
    drive_reader(reader, max_bytes, &mut validator)?;
    validator.finish()
}

pub(crate) fn drive_reader<R: Read, W: Write>(
    mut reader: R,
    max_bytes: u64,
    validator: &mut UploadValidator<W>,
) -> Result<(), UploadError> {
    let mut buf = [0u8; STREAM_BUFFER_BYTES];

    loop {
        // Read at most one byte past the remaining allowance so an oversized
        // stream fails without draining unbounded input.
        let remaining = max_bytes - validator.bytes_read();
        let to_read = buf.len().min((remaining.saturating_add(1)) as usize);
        match reader.read(&mut buf[..to_read]) {
            Ok(0) => break,
            Ok(n) => validator.push(&buf[..n])?,
            Err(err) if err.kind() == ErrorKind::Interrupted => continue,
            Err(err) => return Err(UploadError::Io(err.kind())),
        }
    }

    Ok(())
}

fn check_prefix(prefix: &[u8]) -> Result<Option<UploadKind>, UploadError> {
    if prefix.is_empty() {
        return Ok(None);
    }
    match prefix[0] {
        b if b == PNG_SIGNATURE[0] => check_match(prefix, &PNG_SIGNATURE, UploadKind::Png),
        b if b == JPEG_SIGNATURE[0] => check_match(prefix, &JPEG_SIGNATURE, UploadKind::Jpeg),
        b if b == PDF_SIGNATURE[0] => check_match(prefix, &PDF_SIGNATURE, UploadKind::Pdf),
        _ => Err(UploadError::InvalidSignature),
    }
}

fn check_match(
    prefix: &[u8],
    expected: &[u8],
    kind: UploadKind,
) -> Result<Option<UploadKind>, UploadError> {
    if prefix.len() < expected.len() {
        if expected.starts_with(prefix) {
            Ok(None)
        } else {
            Err(UploadError::InvalidSignature)
        }
    } else if prefix.starts_with(expected) {
        Ok(Some(kind))
    } else {
        Err(UploadError::InvalidSignature)
    }
}

#[cfg(test)]
mod tests {
    use std::io::{self, Cursor};

    use super::*;

    fn synthetic_png(total_len: usize) -> Vec<u8> {
        let mut out = PNG_SIGNATURE.to_vec();
        if total_len > out.len() {
            out.resize(total_len, 0xAA);
        }
        out
    }

    fn real_png() -> Vec<u8> {
        let mut data = Vec::new();
        let mut encoder = png::Encoder::new(&mut data, 2, 2);
        encoder.set_color(png::ColorType::Rgba);
        encoder.set_depth(png::BitDepth::Eight);
        let mut writer = encoder.write_header().unwrap();
        writer.write_image_data(&[255; 16]).unwrap();
        writer.finish().unwrap();
        data
    }

    fn synthetic_jpeg(total_len: usize) -> Vec<u8> {
        let mut out = vec![0xFF, 0xD8, 0xFF, 0xE0];
        if total_len > out.len() {
            out.resize(total_len, 0xBB);
        }
        out
    }

    fn synthetic_pdf(total_len: usize) -> Vec<u8> {
        let mut out = b"%PDF-1.7\n".to_vec();
        if total_len > out.len() {
            out.resize(total_len, b' ');
        }
        out
    }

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

    struct InterruptedOnceReader<'a> {
        inner: Cursor<&'a [u8]>,
        interrupted: bool,
    }

    impl Read for InterruptedOnceReader<'_> {
        fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            if !self.interrupted {
                self.interrupted = true;
                return Err(io::Error::new(ErrorKind::Interrupted, "retry"));
            }
            self.inner.read(buf)
        }
    }

    struct FailingReader;

    impl Read for FailingReader {
        fn read(&mut self, _buf: &mut [u8]) -> io::Result<usize> {
            Err(io::Error::new(ErrorKind::BrokenPipe, "disconnected"))
        }
    }

    #[test]
    fn accepts_valid_png_jpeg_and_pdf_with_consistent_declarations() {
        let png_bytes = real_png();
        let res = validate_stream(
            Cursor::new(&png_bytes),
            Vec::new(),
            MAX_UPLOAD_BYTES,
            DeclaredType {
                content_type: Some("IMAGE/PNG; charset=binary"),
                extension: Some(".PNG"),
            },
        )
        .unwrap();
        assert_eq!(res.kind, UploadKind::Png);
        assert_eq!(res.byte_count, png_bytes.len() as u64);
        assert_eq!(res.writer, png_bytes);

        let jpeg_bytes = synthetic_jpeg(64);
        let res = validate_stream(
            Cursor::new(&jpeg_bytes),
            Vec::new(),
            MAX_UPLOAD_BYTES,
            DeclaredType {
                content_type: Some("image/jpeg"),
                extension: Some("jpeg"),
            },
        )
        .unwrap();
        assert_eq!(res.kind, UploadKind::Jpeg);
        assert_eq!(res.byte_count, 64);
        assert_eq!(res.writer, jpeg_bytes);

        let pdf_bytes = synthetic_pdf(128);
        let res = validate_stream(
            Cursor::new(&pdf_bytes),
            Vec::new(),
            MAX_UPLOAD_BYTES,
            DeclaredType {
                content_type: Some("application/pdf"),
                extension: Some("pdf"),
            },
        )
        .unwrap();
        assert_eq!(res.kind, UploadKind::Pdf);
        assert_eq!(res.byte_count, 128);
        assert_eq!(res.writer, pdf_bytes);
    }

    #[test]
    fn accepts_signature_only_when_no_type_is_declared() {
        for (bytes, expected_kind) in [
            (PNG_SIGNATURE.to_vec(), UploadKind::Png),
            (JPEG_SIGNATURE.to_vec(), UploadKind::Jpeg),
            (PDF_SIGNATURE.to_vec(), UploadKind::Pdf),
        ] {
            let res = validate_stream(
                Cursor::new(&bytes),
                Vec::new(),
                MAX_UPLOAD_BYTES,
                DeclaredType::default(),
            )
            .unwrap();
            assert_eq!(res.kind, expected_kind);
            assert_eq!(res.writer, bytes);
        }
    }

    #[test]
    fn chunked_push_is_invariant_across_single_byte_and_split_headers() {
        let payload = synthetic_png(40);
        let mut validator = UploadValidator::new(
            Vec::new(),
            MAX_UPLOAD_BYTES,
            DeclaredType {
                content_type: Some("image/png"),
                extension: Some("png"),
            },
        )
        .unwrap();

        validator.push(&[]).unwrap();
        for byte in payload.iter().copied() {
            assert_eq!(
                validator.detected_kind(),
                validator.bytes_read().ge(&8).then_some(UploadKind::Png)
            );
            validator.push(&[byte]).unwrap();
        }
        validator.push(&[]).unwrap();

        let res = validator.finish().unwrap();
        assert_eq!(res.kind, UploadKind::Png);
        assert_eq!(res.byte_count, 40);
        assert_eq!(res.writer, payload);
    }

    #[test]
    fn accepts_exact_ten_mib_boundary_without_over_reading() {
        assert_eq!(MAX_UPLOAD_BYTES, 10_485_760);
        let mut reader = RepeatingReader::new(&PDF_SIGNATURE, MAX_UPLOAD_BYTES);
        let res = validate_stream(
            &mut reader,
            io::sink(),
            MAX_UPLOAD_BYTES,
            DeclaredType {
                content_type: Some("application/pdf"),
                extension: Some("pdf"),
            },
        )
        .unwrap();
        assert_eq!(res.kind, UploadKind::Pdf);
        assert_eq!(res.byte_count, MAX_UPLOAD_BYTES);
        assert_eq!(reader.consumed, MAX_UPLOAD_BYTES);
    }

    #[test]
    fn refuses_ten_mib_plus_one_byte_and_stops_streaming_immediately() {
        let mut reader = RepeatingReader::new(&PNG_SIGNATURE, MAX_UPLOAD_BYTES * 2);
        let err = validate_stream(
            &mut reader,
            io::sink(),
            MAX_UPLOAD_BYTES,
            DeclaredType::default(),
        )
        .unwrap_err();
        assert_eq!(err, UploadError::TooLarge);
        assert_eq!(reader.consumed, MAX_UPLOAD_BYTES + 1);
    }

    #[test]
    fn refuses_tighter_caller_bound_before_forwarding_overflow_chunk() {
        let mut sink = Vec::new();
        let mut validator = UploadValidator::new(&mut sink, 12, DeclaredType::default()).unwrap();
        validator.push(&PNG_SIGNATURE).unwrap();
        assert_eq!(validator.push(&[1, 2, 3, 4, 5]), Err(UploadError::TooLarge));
        assert_eq!(validator.bytes_read(), 8);
        assert_eq!(validator.push(&[1]), Err(UploadError::TooLarge));
        assert_eq!(validator.push(&[]), Err(UploadError::TooLarge));
        assert_eq!(validator.finish().unwrap_err(), UploadError::TooLarge);
        assert_eq!(sink, PNG_SIGNATURE);
    }

    #[derive(Debug)]
    struct PartialFailWriter {
        written: Vec<u8>,
        fail_after: usize,
        writes_attempted: usize,
        flushes_attempted: usize,
    }

    impl PartialFailWriter {
        fn new(fail_after: usize) -> Self {
            Self {
                written: Vec::new(),
                fail_after,
                writes_attempted: 0,
                flushes_attempted: 0,
            }
        }
    }

    impl Write for PartialFailWriter {
        fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
            self.writes_attempted += 1;
            if self.written.len() >= self.fail_after {
                return Err(io::Error::new(ErrorKind::WriteZero, "disk full"));
            }
            let allow = (self.fail_after - self.written.len()).min(buf.len());
            self.written.extend_from_slice(&buf[..allow]);
            Ok(allow)
        }

        fn flush(&mut self) -> io::Result<()> {
            self.flushes_attempted += 1;
            Ok(())
        }
    }

    #[test]
    fn failed_partial_writer_is_terminal_for_subsequent_push_and_finish() {
        // Case 1: header succeeds, second chunk fails partway through write_all.
        let mut sink = PartialFailWriter::new(10);
        let mut validator =
            UploadValidator::new(&mut sink, MAX_UPLOAD_BYTES, DeclaredType::default()).unwrap();
        validator.push(&PNG_SIGNATURE).unwrap();
        assert_eq!(
            validator.push(&[1, 2, 3, 4]),
            Err(UploadError::Io(ErrorKind::WriteZero))
        );
        assert_eq!(validator.bytes_read(), 8);
        assert_eq!(
            validator.push(&[5]),
            Err(UploadError::Io(ErrorKind::WriteZero))
        );
        assert_eq!(
            validator.push(&[]),
            Err(UploadError::Io(ErrorKind::WriteZero))
        );
        assert_eq!(
            validator.finish().unwrap_err(),
            UploadError::Io(ErrorKind::WriteZero)
        );
        assert_eq!(sink.written.len(), 10);
        assert_eq!(sink.flushes_attempted, 0);

        // Case 2: single chunk writes header then fails partway writing remainder.
        let mut sink = PartialFailWriter::new(9);
        let mut validator =
            UploadValidator::new(&mut sink, MAX_UPLOAD_BYTES, DeclaredType::default()).unwrap();
        let payload = synthetic_png(16);
        assert_eq!(
            validator.push(&payload),
            Err(UploadError::Io(ErrorKind::WriteZero))
        );
        assert_eq!(validator.bytes_read(), 0);
        assert_eq!(
            validator.push(&[0xFF]),
            Err(UploadError::Io(ErrorKind::WriteZero))
        );
        assert_eq!(
            validator.finish().unwrap_err(),
            UploadError::Io(ErrorKind::WriteZero)
        );
        assert_eq!(sink.written.len(), 9);
        assert_eq!(sink.writes_attempted, 3);
        assert_eq!(sink.flushes_attempted, 0);
    }

    #[test]
    fn refuses_invalid_size_limits() {
        assert_eq!(
            validate_stream(
                Cursor::new(b"%PDF-1.7"),
                Vec::new(),
                0,
                DeclaredType::default()
            )
            .unwrap_err(),
            UploadError::InvalidLimit
        );
        assert_eq!(
            validate_stream(
                Cursor::new(b"%PDF-1.7"),
                Vec::new(),
                MAX_UPLOAD_BYTES + 1,
                DeclaredType::default(),
            )
            .unwrap_err(),
            UploadError::InvalidLimit
        );
    }

    #[test]
    fn refuses_empty_and_truncated_or_forged_signatures_without_writing() {
        assert_eq!(
            validate_stream(
                Cursor::new(b""),
                Vec::new(),
                MAX_UPLOAD_BYTES,
                DeclaredType::default(),
            )
            .unwrap_err(),
            UploadError::Empty
        );

        let invalid_inputs: &[&[u8]] = &[
            &PNG_SIGNATURE[..7],
            b"\x89PNG\n\x1a\n",
            &JPEG_SIGNATURE[..2],
            &[0xFF, 0xD8, 0x00, 0xE0],
            &PDF_SIGNATURE[..4],
            b" %PDF-1.7\n",
            b"<html><script>alert(1)</script></html>",
            b"PK\x03\x04zip",
            b"MZexecutable",
        ];

        for bytes in invalid_inputs {
            let mut sink = Vec::new();
            let mut validator =
                UploadValidator::new(&mut sink, MAX_UPLOAD_BYTES, DeclaredType::default()).unwrap();
            let push_res = validator.push(bytes);
            let err = match push_res {
                Ok(()) => validator.finish().unwrap_err(),
                Err(e) => e,
            };
            assert_eq!(err, UploadError::InvalidSignature, "bytes={bytes:?}");
            assert!(sink.is_empty(), "invalid signature must write 0 bytes");
        }
    }

    #[test]
    fn refuses_type_mismatches_between_claims_and_signature_without_writing() {
        let png = synthetic_png(32);
        let jpeg = synthetic_jpeg(32);
        let pdf = synthetic_pdf(32);

        let mismatch_cases: &[(&[u8], DeclaredType<'_>)] = &[
            (
                &png,
                DeclaredType {
                    content_type: Some("image/jpeg"),
                    extension: None,
                },
            ),
            (
                &jpeg,
                DeclaredType {
                    content_type: Some("application/pdf"),
                    extension: None,
                },
            ),
            (
                &pdf,
                DeclaredType {
                    content_type: Some("image/png"),
                    extension: None,
                },
            ),
            (
                &png,
                DeclaredType {
                    content_type: None,
                    extension: Some("pdf"),
                },
            ),
            (
                &png,
                DeclaredType {
                    content_type: Some("image/png"),
                    extension: Some("jpg"),
                },
            ),
        ];

        for (bytes, declared) in mismatch_cases {
            let mut sink = Vec::new();
            let err = validate_stream(Cursor::new(bytes), &mut sink, MAX_UPLOAD_BYTES, *declared)
                .unwrap_err();
            assert_eq!(err, UploadError::TypeMismatch);
            assert!(sink.is_empty(), "mismatched upload must write 0 bytes");
        }
    }

    #[test]
    fn refuses_unsupported_mime_types_and_unsafe_extensions() {
        let png = synthetic_png(32);

        for bad_mime in [
            "",
            "   ",
            "text/html",
            "image/svg+xml",
            "image/gif",
            "image/jpg",
            "application/octet-stream",
            "image/png\r\nX-Test: 1",
        ] {
            let err = validate_stream(
                Cursor::new(&png),
                io::sink(),
                MAX_UPLOAD_BYTES,
                DeclaredType {
                    content_type: Some(bad_mime),
                    extension: None,
                },
            )
            .unwrap_err();
            assert_eq!(err, UploadError::UnsupportedType, "mime={bad_mime:?}");
        }

        for bad_ext in [
            "",
            ".",
            "..",
            "..png",
            "a.png",
            "png.exe",
            "svg",
            "html",
            "exe",
            "png/extra",
            "png\\extra",
            "png\0",
            " png",
            "png ",
        ] {
            let err = validate_stream(
                Cursor::new(&png),
                io::sink(),
                MAX_UPLOAD_BYTES,
                DeclaredType {
                    content_type: None,
                    extension: Some(bad_ext),
                },
            )
            .unwrap_err();
            assert_eq!(err, UploadError::UnsupportedType, "ext={bad_ext:?}");
        }
    }

    #[test]
    fn stream_retries_interrupted_reads_and_surfaces_other_io_errors() {
        let pdf = synthetic_pdf(24);
        let reader = InterruptedOnceReader {
            inner: Cursor::new(&pdf),
            interrupted: false,
        };
        let res = validate_stream(
            reader,
            Vec::new(),
            MAX_UPLOAD_BYTES,
            DeclaredType::default(),
        )
        .unwrap();
        assert_eq!(res.kind, UploadKind::Pdf);
        assert_eq!(res.writer, pdf);

        let err = validate_stream(
            FailingReader,
            io::sink(),
            MAX_UPLOAD_BYTES,
            DeclaredType::default(),
        )
        .unwrap_err();
        assert_eq!(err, UploadError::Io(ErrorKind::BrokenPipe));
    }

    #[test]
    fn maps_upload_errors_to_action_errors_and_canonical_metadata() {
        assert_eq!(
            ActionError::from(UploadError::TooLarge),
            ActionError::TooLarge
        );
        for err in [
            UploadError::Io(ErrorKind::Other),
            UploadError::UntrustedDirectory,
            UploadError::UntrustedObject,
            UploadError::CrossVolume,
            UploadError::AtomicMoveUnsupported,
            UploadError::IndeterminateMove,
        ] {
            assert_eq!(ActionError::from(err), ActionError::Storage);
        }
        assert!(UploadError::IndeterminateMove.is_indeterminate());
        assert!(!UploadError::AlreadyExists.is_indeterminate());
        for err in [UploadError::AlreadyExists, UploadError::IdentityMismatch] {
            assert_eq!(ActionError::from(err), ActionError::Conflict);
        }
        for err in [
            UploadError::InvalidLimit,
            UploadError::Empty,
            UploadError::UnsupportedType,
            UploadError::InvalidSignature,
            UploadError::TypeMismatch,
            UploadError::InvalidKey,
        ] {
            assert_eq!(ActionError::from(err), ActionError::Invalid);
        }

        assert_eq!(UploadKind::Pdf.mime_type(), "application/pdf");
        assert_eq!(UploadKind::Pdf.extension(), "pdf");
        assert_eq!(UploadKind::Png.mime_type(), "image/png");
        assert_eq!(UploadKind::Png.extension(), "png");
        assert_eq!(UploadKind::Jpeg.mime_type(), "image/jpeg");
        assert_eq!(UploadKind::Jpeg.extension(), "jpg");
    }
}
