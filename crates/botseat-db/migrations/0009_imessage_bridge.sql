-- Spec 013.2: macOS Messages & Contacts host bridge (`FP-093` / `FP-094`)
-- 1. Extend `approval_requests.kind` CHECK constraint with `'imessage_send'`
-- 2. Add `messages_send_without_asking` column to `host_machines`
-- 3. Create `messages_allowed_recipients` per-machine allowlist table

ALTER TABLE approval_requests
    DROP CONSTRAINT IF EXISTS approval_requests_kind_check;

ALTER TABLE approval_requests
    ADD CONSTRAINT approval_requests_kind_check
    CHECK (kind IN ('bitwarden_read', 'computer_network_policy', 'external_draft', 'host_action', 'imessage_send'));

ALTER TABLE host_machines
    ADD COLUMN IF NOT EXISTS messages_send_without_asking BOOLEAN NOT NULL DEFAULT false;

CREATE TABLE IF NOT EXISTS messages_allowed_recipients (
    machine_id UUID NOT NULL REFERENCES host_machines(machine_id) ON DELETE CASCADE,
    recipient TEXT NOT NULL,
    recipient_name TEXT,
    created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    PRIMARY KEY (machine_id, recipient)
);
