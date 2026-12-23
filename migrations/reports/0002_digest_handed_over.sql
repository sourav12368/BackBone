-- An email digest is handed to the shared outgoing queue (decisions 0045 and 0046). Until the
-- queue reports back, it is `handed_over` and remembers the queue message it became. The check
-- only gains a value, so every old row stays valid. No foreign key: the queue deletes finished
-- messages on its own schedule and a digest outlives them.
ALTER TABLE reports_digest ADD COLUMN outbox_message_id uuid;
ALTER TABLE reports_digest DROP CONSTRAINT reports_digest_status_check;
ALTER TABLE reports_digest ADD CONSTRAINT reports_digest_status_check
    CHECK (status IN ('queued', 'handed_over', 'sent', 'failed', 'skipped'));
ALTER TABLE reports_digest ADD CONSTRAINT reports_digest_handed_over_message
    CHECK (status <> 'handed_over' OR outbox_message_id IS NOT NULL);
CREATE INDEX reports_digest_handed_over ON reports_digest (created_at) WHERE status = 'handed_over';
