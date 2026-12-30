-- Spec 023: Automatic Background Delegation (bot_tasks, subagent_messages)
-- and Temporary Sessions (channels.kind = 'bot_side_chat').

-- 1. Extend channels.kind to include 'bot_side_chat'
ALTER TABLE channels DROP CONSTRAINT IF EXISTS channels_kind_check;
ALTER TABLE channels
    ADD CONSTRAINT channels_kind_check
    CHECK (kind IN (
        'bot_dm',
        'bot_side_chat',
        'agent_dm',
        'group',
        'external_dm',
        'enterprise_channel'
    ));

-- Idempotent creation index for bot_side_chat scoped by (botId, createdByUserId, ownershipEpoch, clientId)
CREATE UNIQUE INDEX IF NOT EXISTS idx_channels_side_chat_client_id
    ON channels (
        (metadata->'sideChat'->>'botId'),
        (metadata->'sideChat'->>'createdByUserId'),
        (metadata->'sideChat'->>'ownershipEpoch'),
        (metadata->'sideChat'->>'clientId')
    )
    WHERE kind = 'bot_side_chat'
      AND metadata->'sideChat'->>'clientId' IS NOT NULL;

-- Efficient listing of active side chats for a bot and ownership epoch
CREATE INDEX IF NOT EXISTS idx_channels_side_chat_bot_epoch
    ON channels (
        (metadata->'sideChat'->>'botId'),
        (metadata->'sideChat'->>'ownershipEpoch'),
        updated_at DESC
    )
    WHERE kind = 'bot_side_chat' AND archived_at IS NULL;

-- 2. Durable user-facing parallel tasks table
CREATE TABLE IF NOT EXISTS bot_tasks (
    id UUID PRIMARY KEY,
    bot_id UUID NOT NULL REFERENCES bots(id) ON DELETE CASCADE,
    owner_user_id TEXT NOT NULL,
    ownership_epoch INT NOT NULL,
    origin_channel_id UUID NOT NULL REFERENCES channels(id) ON DELETE CASCADE,
    origin_message_id UUID REFERENCES channel_messages(id) ON DELETE SET NULL,
    assignment_no INT NOT NULL DEFAULT 1,
    generation BIGINT NOT NULL DEFAULT 1,
    delivery_mode TEXT NOT NULL DEFAULT 'panel' CHECK (delivery_mode IN ('panel', 'legacy')),
    viewed_generation BIGINT NOT NULL DEFAULT 0,
    result_ref JSONB,
    active_subagent_id UUID,
    latest_run_id UUID REFERENCES runs(id) ON DELETE SET NULL,
    title TEXT NOT NULL,
    status TEXT NOT NULL CHECK (status IN (
        'queued',
        'running',
        'waiting_approval',
        'completed',
        'failed',
        'cancelled'
    )),
    workspace_subdir TEXT NOT NULL,
    result_summary TEXT,
    last_error TEXT,
    created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    updated_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    completed_at TIMESTAMPTZ
);

CREATE UNIQUE INDEX IF NOT EXISTS idx_bot_tasks_origin_assignment
    ON bot_tasks (origin_channel_id, origin_message_id, assignment_no)
    WHERE origin_message_id IS NOT NULL;

CREATE INDEX IF NOT EXISTS idx_bot_tasks_bot_epoch_updated
    ON bot_tasks (bot_id, ownership_epoch, updated_at DESC);

CREATE INDEX IF NOT EXISTS idx_bot_tasks_origin_channel_created
    ON bot_tasks (origin_channel_id, created_at DESC);

-- 3. Link internal subagents to user-facing bot_tasks
ALTER TABLE subagents
    ADD COLUMN IF NOT EXISTS task_id UUID REFERENCES bot_tasks(id) ON DELETE SET NULL,
    ADD COLUMN IF NOT EXISTS task_generation BIGINT;

CREATE INDEX IF NOT EXISTS idx_subagents_bot_channel_status
    ON subagents (parent_bot_id, parent_channel_id, status);

CREATE INDEX IF NOT EXISTS idx_subagents_task_id
    ON subagents (task_id)
    WHERE task_id IS NOT NULL;

-- 4. Persisted step-boundary steering inbox for subagents and tasks
CREATE TABLE IF NOT EXISTS subagent_messages (
    id UUID PRIMARY KEY,
    subagent_id UUID NOT NULL REFERENCES subagents(id) ON DELETE CASCADE,
    task_id UUID REFERENCES bot_tasks(id) ON DELETE CASCADE,
    sender_kind TEXT NOT NULL CHECK (sender_kind IN ('parent_agent', 'user_steer')),
    client_id TEXT NOT NULL,
    sequence BIGINT NOT NULL,
    content TEXT NOT NULL CHECK (length(btrim(content)) > 0),
    consumed_at TIMESTAMPTZ,
    created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    UNIQUE (subagent_id, client_id),
    UNIQUE (subagent_id, sequence)
);

CREATE INDEX IF NOT EXISTS idx_subagent_messages_unconsumed
    ON subagent_messages (subagent_id, sequence)
    WHERE consumed_at IS NULL;

CREATE INDEX IF NOT EXISTS idx_subagent_messages_task_id
    ON subagent_messages (task_id, sequence)
    WHERE task_id IS NOT NULL;
