-- A consent record names the privacy notice version the person was shown, and
-- the server records how consent was captured (`source`). A client cannot send
-- either as its own claim: `source` is set by the action (web_self_service).
--
-- Expand then contract: the default lets the previous release keep inserting
-- during a rolling deploy. Existing rows are marked 'unrecorded' rather than
-- pretending they were shown a notice. Drop the default once every install
-- runs this release, when the action always supplies the column.

ALTER TABLE consent
    ADD COLUMN notice_version text NOT NULL DEFAULT 'unrecorded'
        CHECK (notice_version ~ '^[a-z0-9][a-z0-9._-]{0,31}$');

COMMENT ON COLUMN consent.notice_version IS
    'Version of the privacy notice shown when consent was given; unrecorded for rows created before it was captured.';
COMMENT ON COLUMN consent.source IS
    'How consent was captured, set by the server (web_self_service for the app). Never accepted from a client.';
