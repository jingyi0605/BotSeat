-- Routine event triggers parity + automation webhook subscription metadata +
-- single-use RoutineWebhookSecret approval card kind.

ALTER TABLE approval_requests
    DROP CONSTRAINT IF EXISTS approval_requests_kind_check;

ALTER TABLE approval_requests
    ADD CONSTRAINT approval_requests_kind_check
    CHECK (kind IN (
        'bitwarden_read',
        'computer_network_policy',
        'external_draft',
        'host_action',
        'imessage_send',
        'routine_webhook_secret'
    ));

ALTER TABLE automation_webhooks
    ADD COLUMN IF NOT EXISTS configuration JSONB NOT NULL DEFAULT '{}'::jsonb,
    ADD COLUMN IF NOT EXISTS status TEXT NOT NULL DEFAULT 'connected',
    ADD COLUMN IF NOT EXISTS status_message TEXT;
