# 0034: Private attachment storage on the files volume

- Status: Accepted
- Date: 2026-12-20
- Decided by: Owner

## Context

Projects needs attachments in #136. A guessed file ID or a copied link must never confer access to a task. Database transactions cannot roll back volume writes.

## Decision

Core owns opaque file metadata, company ID, size, detected type, creator and storage state. Projects owns the task association. The core action runner coordinates the public actions in one transaction. Projects must check current company, plugin, task membership and permission for every upload, download and unlink. Check access before accepting bytes and again before publishing. Return the same response for missing and inaccessible IDs. Never serve the volume directly.

Stream into a private staging directory on the same volume with exclusive creation. Use random server keys and directory-relative operations that refuse symlinks. Ignore client paths. Initially allow PDF, PNG and JPEG up to 10 MiB each, subject to a configured company quota. Check signatures and actual byte counts. Quarantine pending a successful malware scan. Fail closed when scanning is unavailable. Download as an attachment with a safe generated name, no sniffing and no shared caching.

Reserve quota and create pending metadata and the link via actions. Atomically move verified content into place without replacing an existing object. Mark ready through an idempotent action. Serve only ready rows. Reconcile interrupted moves and release failed reservations. Audit state changes and downloads by reference. Keep names and contents out of logs.

## Consequences

Scanning and staging need capacity and monitoring. Test forged types, overflows, traversal, cross-company requests, revoked membership, interrupted writes and restore of matching database and volume snapshots. Disable uploads during rollback. Preserve existing reads and evidence. Deletion remains subject to the owner's retention and hold decisions.
