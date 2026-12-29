-- Spec 010.4.1: Per-(bot, connection, item, hostname) pre-authorized routine credential grants
-- persisted when the owner opts in on a Bitwarden / 1Password credential read approval card.
-- NEVER stores any plaintext secret; strictly bounds unattended routine reads to explicit
-- `(owner_user_id, bot_id, connection_id, item_id, vault_id, target_hostname, allowed_fields)`.

CREATE TABLE IF NOT EXISTS routine_credential_grants (
    id                 UUID        PRIMARY KEY,
    owner_user_id      TEXT        NOT NULL,
    bot_id             UUID        NOT NULL REFERENCES bots(id) ON DELETE CASCADE,
    connection_id      UUID        NOT NULL REFERENCES plugin_connections(id) ON DELETE CASCADE,
    provider           TEXT        NOT NULL CHECK (provider IN ('bitwarden', '1password')),
    item_id            TEXT        NOT NULL,
    vault_id           TEXT        NOT NULL DEFAULT '',
    item_title         TEXT        NOT NULL DEFAULT '',
    account_label      TEXT        NOT NULL DEFAULT '',
    target_hostname    TEXT        NOT NULL,
    allowed_fields     TEXT[]      NOT NULL DEFAULT '{}',
    source_approval_id UUID        REFERENCES approval_requests(id) ON DELETE SET NULL,
    created_at         TIMESTAMPTZ NOT NULL DEFAULT now(),
    updated_at         TIMESTAMPTZ NOT NULL DEFAULT now(),
    last_used_at       TIMESTAMPTZ,
    CONSTRAINT chk_routine_cred_allowed_fields
        CHECK (allowed_fields <@ ARRAY['username', 'password', 'totp']::TEXT[]),
    CONSTRAINT uq_routine_cred_grant_scope
        UNIQUE (owner_user_id, bot_id, connection_id, item_id, vault_id, target_hostname)
);

CREATE INDEX IF NOT EXISTS idx_routine_cred_grants_owner_bot
    ON routine_credential_grants (owner_user_id, bot_id);

CREATE INDEX IF NOT EXISTS idx_routine_cred_grants_connection
    ON routine_credential_grants (connection_id);
