-- A second outgoing email template: text a plugin already rendered (decision 0045). The new
-- value only widens the check, so every old row stays valid and the previous release, which
-- never writes it, keeps working.
ALTER TABLE outbox_message DROP CONSTRAINT outbox_message_template_check;
ALTER TABLE outbox_message ADD CONSTRAINT outbox_message_template_check
    CHECK (template IN ('approval_link', 'rendered'));
