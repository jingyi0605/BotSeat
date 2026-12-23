-- Spec 017: Per-(connection, bot) default-deny storage access grants with structured cross-volume scopes.

CREATE TABLE IF NOT EXISTS plugin_storage_bot_grants (
    connection_id          UUID        NOT NULL REFERENCES plugin_connections(id) ON DELETE CASCADE,
    bot_id                 UUID        NOT NULL REFERENCES bots(id) ON DELETE CASCADE,
    owner_user_id          TEXT        NOT NULL,
    permissions            TEXT[]      NOT NULL DEFAULT '{}',
    allowed_scopes         JSONB       NOT NULL DEFAULT '[]'::jsonb,
    require_write_approval BOOLEAN     NOT NULL DEFAULT TRUE,
    created_at             TIMESTAMPTZ NOT NULL DEFAULT now(),
    updated_at             TIMESTAMPTZ NOT NULL DEFAULT now(),
    PRIMARY KEY (connection_id, bot_id),
    CONSTRAINT chk_storage_permissions_subset
        CHECK (permissions <@ ARRAY['list', 'read', 'write', 'delete']::TEXT[]),
    CONSTRAINT chk_storage_allowed_scopes_array
        CHECK (jsonb_typeof(allowed_scopes) = 'array')
);

CREATE INDEX IF NOT EXISTS idx_plugin_storage_bot_grants_bot
    ON plugin_storage_bot_grants (bot_id);

CREATE INDEX IF NOT EXISTS idx_plugin_storage_bot_grants_owner
    ON plugin_storage_bot_grants (owner_user_id);
