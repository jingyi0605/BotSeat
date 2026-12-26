-- Spec 013.2: macOS Messages & Contacts host bridge (`FP-093` / `FP-094`)
-- 1. Extend `approval_requests.kind` CHECK constraint with `'imessage_send'`
-- 2. Add `messages_send_without_asking` and `messages_allowed_recipients` columns on `host_machines`
--    (preserves the 84-table physical schema invariant and cascades automatically on machine delete)

ALTER TABLE approval_requests
    DROP CONSTRAINT IF EXISTS approval_requests_kind_check;

ALTER TABLE approval_requests
    ADD CONSTRAINT approval_requests_kind_check
    CHECK (kind IN ('bitwarden_read', 'computer_network_policy', 'external_draft', 'host_action', 'imessage_send'));

ALTER TABLE host_machines
    ADD COLUMN IF NOT EXISTS messages_send_without_asking BOOLEAN NOT NULL DEFAULT false;

ALTER TABLE host_machines
    ADD COLUMN IF NOT EXISTS messages_allowed_recipients JSONB NOT NULL DEFAULT '[]'::jsonb;
