-- BotSeat Rust (PG17) Single Source of Truth Schema: 83 Independent Physical Tables
-- Strictly aligned with specs/002-核心领域模型与PG17数据库基座/docs/schema-and-migration.md

-- ============================================================================
-- Domain 1: Identity, System Settings, Providers, Idempotency & Presence (01..06)
-- ============================================================================

-- 01. users
CREATE TABLE users (
    id TEXT PRIMARY KEY,
    username TEXT UNIQUE,
    display_name TEXT,
    email TEXT,
    account_source TEXT NOT NULL DEFAULT 'local',
    password_hash TEXT,
    password_algo TEXT NOT NULL DEFAULT 'argon2id',
    is_shadow BOOLEAN NOT NULL DEFAULT false,
    created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    updated_at TIMESTAMPTZ NOT NULL DEFAULT now()
);

-- 02. sessions
CREATE TABLE sessions (
    id TEXT PRIMARY KEY,
    user_id TEXT NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    token_hash TEXT UNIQUE NOT NULL,
    source TEXT NOT NULL CHECK (source IN ('local', 'hub_shadow')),
    refreshed_at TIMESTAMPTZ,
    expires_at TIMESTAMPTZ NOT NULL,
    revoked_at TIMESTAMPTZ,
    created_at TIMESTAMPTZ NOT NULL DEFAULT now()
);
CREATE INDEX idx_sessions_user_id ON sessions (user_id);
CREATE INDEX idx_sessions_expires_at ON sessions (expires_at);

-- 03. system_settings
CREATE TABLE system_settings (
    namespace TEXT PRIMARY KEY,
    value JSONB NOT NULL,
    version BIGINT NOT NULL DEFAULT 1,
    updated_at TIMESTAMPTZ NOT NULL DEFAULT now()
);

-- 04. inference_providers
CREATE TABLE inference_providers (
    id TEXT PRIMARY KEY,
    display_name TEXT NOT NULL,
    api_format TEXT NOT NULL,
    base_url TEXT NOT NULL,
    auth_kind TEXT NOT NULL,
    credentials_enc BYTEA,
    models_json JSONB NOT NULL DEFAULT '[]'::jsonb,
    is_custom BOOLEAN NOT NULL DEFAULT false,
    enabled BOOLEAN NOT NULL DEFAULT true,
    created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    updated_at TIMESTAMPTZ NOT NULL DEFAULT now()
);

-- 05. idempotency_keys
CREATE TABLE idempotency_keys (
    scope TEXT NOT NULL,
    key TEXT NOT NULL,
    status TEXT NOT NULL CHECK (status IN ('processing', 'completed', 'failed')),
    request_hash TEXT,
    response_status INT,
    response_body JSONB,
    expires_at TIMESTAMPTZ NOT NULL,
    created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    PRIMARY KEY (scope, key)
);
CREATE INDEX idx_idempotency_keys_expires_at ON idempotency_keys (expires_at);

-- 06. notification_presences
CREATE TABLE notification_presences (
    client_id TEXT PRIMARY KEY,
    user_id TEXT NOT NULL,
    platform TEXT NOT NULL,
    channel_id UUID,
    client_seq BIGINT NOT NULL DEFAULT 0,
    active BOOLEAN NOT NULL DEFAULT true,
    expires_at TIMESTAMPTZ NOT NULL,
    updated_at TIMESTAMPTZ NOT NULL DEFAULT now()
);
CREATE INDEX idx_notification_presences_user_id ON notification_presences (user_id, expires_at);

-- ============================================================================
-- Domain 2: Bots, Identity Revisions, Bot Todos, Memory & Skills (07..14)
-- ============================================================================

-- 07. bots
CREATE TABLE bots (
    id UUID PRIMARY KEY,
    owner_user_id TEXT NOT NULL REFERENCES users(id),
    name TEXT NOT NULL,
    title TEXT,
    description TEXT,
    instructions TEXT NOT NULL DEFAULT '',
    voice TEXT,
    icon TEXT,
    color TEXT,
    named_by TEXT,
    status TEXT NOT NULL CHECK (status IN ('provisioning', 'active', 'archived', 'failed')),
    onboarding_status TEXT NOT NULL,
    space_type TEXT NOT NULL CHECK (space_type IN ('personal', 'enterprise')),
    enterprise_lifecycle TEXT NOT NULL CHECK (enterprise_lifecycle IN ('active', 'frozen', 'handover_pending', 'transferred')),
    freeze_reason TEXT,
    ownership_epoch INT NOT NULL DEFAULT 1,
    environment_mode TEXT NOT NULL,
    target_computer_id UUID,
    required_isolation_rank INT NOT NULL DEFAULT 0,
    default_working_directory TEXT,
    inference_config JSONB,
    drafting_policy JSONB NOT NULL DEFAULT '{}'::jsonb,
    template_recipe JSONB,
    notify_level TEXT NOT NULL DEFAULT 'every_message',
    preferences JSONB NOT NULL DEFAULT '{}'::jsonb,
    created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    updated_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    archived_at TIMESTAMPTZ
);
CREATE INDEX idx_bots_owner_user_id ON bots (owner_user_id);
CREATE INDEX idx_bots_target_computer_id ON bots (target_computer_id) WHERE target_computer_id IS NOT NULL;

-- 08. bot_identity_revisions
CREATE TABLE bot_identity_revisions (
    id UUID PRIMARY KEY,
    bot_id UUID NOT NULL REFERENCES bots(id) ON DELETE CASCADE,
    ownership_epoch INT NOT NULL,
    content TEXT NOT NULL,
    source TEXT NOT NULL,
    run_id UUID,
    restored_from_id UUID,
    actor_user_id TEXT,
    created_at TIMESTAMPTZ NOT NULL DEFAULT now()
);
CREATE INDEX idx_bot_identity_revisions_bot_id ON bot_identity_revisions (bot_id, created_at DESC);

-- 09. bot_todo_items
CREATE TABLE bot_todo_items (
    bot_id UUID NOT NULL REFERENCES bots(id) ON DELETE CASCADE,
    id TEXT NOT NULL,
    content TEXT NOT NULL,
    status TEXT NOT NULL CHECK (status IN ('pending', 'in_progress', 'completed', 'cancelled')),
    position INT NOT NULL DEFAULT 0,
    created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    updated_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    PRIMARY KEY (bot_id, id)
);

-- 10. memory_facts
CREATE TABLE memory_facts (
    id UUID PRIMARY KEY,
    bot_id UUID REFERENCES bots(id) ON DELETE CASCADE,
    owner_user_id TEXT NOT NULL,
    namespace TEXT NOT NULL,
    scope TEXT NOT NULL CHECK (scope IN ('agent', 'user')),
    tier TEXT NOT NULL CHECK (tier IN ('profile', 'log', 'note')),
    visibility_class TEXT NOT NULL CHECK (visibility_class IN ('personal_private', 'business_approved')),
    fact TEXT NOT NULL,
    fact_hash TEXT NOT NULL,
    logical_id TEXT NOT NULL,
    source_ordinal INT NOT NULL DEFAULT 0,
    importance REAL NOT NULL DEFAULT 0.5,
    origin TEXT NOT NULL,
    turn_id TEXT,
    source_outcome_id UUID,
    ownership_epoch INT NOT NULL DEFAULT 1,
    deleted_at TIMESTAMPTZ,
    created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    updated_at TIMESTAMPTZ NOT NULL DEFAULT now()
);
CREATE INDEX idx_memory_facts_bot_ns ON memory_facts (bot_id, namespace, ownership_epoch) WHERE deleted_at IS NULL;
CREATE INDEX idx_memory_facts_owner_ns ON memory_facts (owner_user_id, namespace) WHERE deleted_at IS NULL;

-- 11. memory_revisions
CREATE TABLE memory_revisions (
    scope TEXT PRIMARY KEY,
    revision BIGINT NOT NULL DEFAULT 0,
    updated_at TIMESTAMPTZ NOT NULL DEFAULT now()
);

-- 12. memory_snapshots
CREATE TABLE memory_snapshots (
    id UUID PRIMARY KEY,
    bot_id UUID NOT NULL REFERENCES bots(id) ON DELETE CASCADE,
    seq BIGINT NOT NULL,
    kind TEXT NOT NULL,
    source TEXT NOT NULL,
    run_id UUID,
    restored_from_seq BIGINT,
    ownership_epoch INT NOT NULL,
    actor_user_id TEXT,
    fact_count INT NOT NULL,
    facts JSONB NOT NULL,
    changes JSONB NOT NULL,
    created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    UNIQUE (bot_id, seq)
);

-- 13. memory_curations
CREATE TABLE memory_curations (
    bot_id UUID PRIMARY KEY REFERENCES bots(id) ON DELETE CASCADE,
    enabled BOOLEAN NOT NULL DEFAULT false,
    schedule_time TEXT,
    next_run_at TIMESTAMPTZ,
    active_run_id UUID,
    lease_owner_id TEXT,
    lease_expires_at TIMESTAMPTZ,
    last_run_id UUID,
    last_run_at TIMESTAMPTZ,
    last_status TEXT,
    last_skip_reason TEXT,
    last_error TEXT,
    created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    updated_at TIMESTAMPTZ NOT NULL DEFAULT now()
);

-- 14. saved_skills
CREATE TABLE saved_skills (
    id UUID PRIMARY KEY,
    bot_id UUID REFERENCES bots(id) ON DELETE CASCADE,
    slug TEXT NOT NULL,
    name TEXT NOT NULL,
    description TEXT,
    frontmatter JSONB NOT NULL DEFAULT '{}'::jsonb,
    body TEXT NOT NULL,
    source_plugin_id TEXT,
    created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    updated_at TIMESTAMPTZ NOT NULL DEFAULT now()
);
CREATE UNIQUE INDEX idx_saved_skills_bot_slug
    ON saved_skills (COALESCE(bot_id, '00000000-0000-0000-0000-000000000000'::uuid), slug);

-- ============================================================================
-- Domain 3: Channels, Messages, Notifications & Multi-Bot Group Relay (15..24)
-- ============================================================================

-- 15. channels
CREATE TABLE channels (
    id UUID PRIMARY KEY,
    kind TEXT NOT NULL CHECK (kind IN ('bot_dm', 'agent_dm', 'group', 'external_dm', 'enterprise_channel')),
    name TEXT,
    description TEXT,
    direct_key TEXT UNIQUE,
    group_mode TEXT NOT NULL DEFAULT 'relay' CHECK (group_mode IN ('relay', 'coordinated')),
    avatar_path TEXT,
    working_directory TEXT,
    notifications_muted BOOLEAN NOT NULL DEFAULT false,
    muted_through_notification_seq BIGINT NOT NULL DEFAULT 0,
    hidden_from_sidebar BOOLEAN NOT NULL DEFAULT false,
    metadata JSONB NOT NULL DEFAULT '{}'::jsonb,
    created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    updated_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    archived_at TIMESTAMPTZ
);

-- 16. channel_members
CREATE TABLE channel_members (
    channel_id UUID NOT NULL REFERENCES channels(id) ON DELETE CASCADE,
    bot_id UUID NOT NULL REFERENCES bots(id) ON DELETE CASCADE,
    ordinal INT NOT NULL DEFAULT 0,
    created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    PRIMARY KEY (channel_id, bot_id)
);

-- 17. channel_messages
CREATE TABLE channel_messages (
    id UUID PRIMARY KEY,
    sequence BIGSERIAL UNIQUE NOT NULL,
    channel_id UUID NOT NULL REFERENCES channels(id) ON DELETE CASCADE,
    sender_kind TEXT NOT NULL CHECK (sender_kind IN ('user', 'agent', 'system')),
    sender_bot_id UUID,
    source_run_id UUID,
    conversation_source TEXT NOT NULL DEFAULT 'channel',
    upstream_item_id TEXT,
    message_status TEXT NOT NULL DEFAULT 'completed' CHECK (message_status IN ('queued', 'streaming', 'completed', 'failed')),
    client_id TEXT,
    client_id_scope TEXT,
    content TEXT NOT NULL,
    metadata JSONB NOT NULL DEFAULT '{}'::jsonb,
    created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    updated_at TIMESTAMPTZ NOT NULL DEFAULT now()
);
CREATE INDEX idx_channel_messages_channel_seq ON channel_messages (channel_id, sequence);
CREATE UNIQUE INDEX idx_channel_messages_client_id
    ON channel_messages (channel_id, client_id_scope, client_id)
    WHERE client_id IS NOT NULL;

-- 18. channel_notifications
CREATE TABLE channel_notifications (
    sequence BIGSERIAL PRIMARY KEY,
    key TEXT UNIQUE NOT NULL,
    channel_id UUID NOT NULL REFERENCES channels(id) ON DELETE CASCADE,
    bot_id UUID,
    kind TEXT NOT NULL,
    message_sequence BIGINT,
    payload JSONB NOT NULL DEFAULT '{}'::jsonb,
    revoked BOOLEAN NOT NULL DEFAULT false,
    created_at TIMESTAMPTZ NOT NULL DEFAULT now()
);
CREATE INDEX idx_channel_notifications_channel_seq ON channel_notifications (channel_id, sequence DESC);

-- 19. channel_rounds
CREATE TABLE channel_rounds (
    id UUID PRIMARY KEY,
    channel_id UUID NOT NULL REFERENCES channels(id) ON DELETE CASCADE,
    trigger_message_id UUID NOT NULL REFERENCES channel_messages(id),
    root_message_id UUID,
    round_index INT NOT NULL,
    member_turn_offset INT NOT NULL DEFAULT 0,
    initiator_bot_id UUID,
    status TEXT NOT NULL CHECK (status IN ('queued', 'running', 'completed', 'failed')),
    current_ordinal INT NOT NULL DEFAULT 0,
    completed_at TIMESTAMPTZ,
    created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    updated_at TIMESTAMPTZ NOT NULL DEFAULT now()
);
CREATE INDEX idx_channel_rounds_channel_id ON channel_rounds (channel_id, created_at DESC);

-- 20. channel_deliveries
CREATE TABLE channel_deliveries (
    id UUID PRIMARY KEY,
    round_id UUID NOT NULL REFERENCES channel_rounds(id) ON DELETE CASCADE,
    bot_id UUID NOT NULL REFERENCES bots(id),
    ordinal INT NOT NULL,
    status TEXT NOT NULL CHECK (status IN ('pending', 'queued', 'processing', 'completed', 'failed', 'skipped')),
    run_id UUID,
    error TEXT,
    started_at TIMESTAMPTZ,
    completed_at TIMESTAMPTZ,
    created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    updated_at TIMESTAMPTZ NOT NULL DEFAULT now()
);
CREATE INDEX idx_channel_deliveries_round_ordinal ON channel_deliveries (round_id, ordinal);

-- 21. channel_read_states
CREATE TABLE channel_read_states (
    channel_id UUID PRIMARY KEY REFERENCES channels(id) ON DELETE CASCADE,
    last_read_sequence BIGINT NOT NULL DEFAULT 0,
    last_read_notification_sequence BIGINT NOT NULL DEFAULT 0,
    created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    updated_at TIMESTAMPTZ NOT NULL DEFAULT now()
);

-- 22. group_goals
CREATE TABLE group_goals (
    id UUID PRIMARY KEY,
    channel_id UUID NOT NULL REFERENCES channels(id) ON DELETE CASCADE,
    title TEXT NOT NULL,
    criteria TEXT,
    status TEXT NOT NULL,
    stages JSONB NOT NULL DEFAULT '[]'::jsonb,
    revision INT NOT NULL DEFAULT 1,
    created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    updated_at TIMESTAMPTZ NOT NULL DEFAULT now()
);

-- 23. group_tasks
CREATE TABLE group_tasks (
    id UUID PRIMARY KEY,
    channel_id UUID NOT NULL REFERENCES channels(id) ON DELETE CASCADE,
    number INT NOT NULL,
    parent_id UUID REFERENCES group_tasks(id) ON DELETE SET NULL,
    title TEXT NOT NULL,
    title_key TEXT NOT NULL,
    description TEXT,
    status TEXT NOT NULL CHECK (status IN ('open', 'in_progress', 'blocked', 'done', 'cancelled')),
    revision INT NOT NULL DEFAULT 1,
    creator_bot_id UUID,
    assignee_bot_id UUID,
    note TEXT,
    evidence JSONB NOT NULL DEFAULT '[]'::jsonb,
    created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    updated_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    UNIQUE (channel_id, number)
);

-- 24. group_task_requests
CREATE TABLE group_task_requests (
    request_id TEXT PRIMARY KEY,
    task_id UUID NOT NULL REFERENCES group_tasks(id) ON DELETE CASCADE,
    created_at TIMESTAMPTZ NOT NULL DEFAULT now()
);
CREATE INDEX idx_group_task_requests_task_id ON group_task_requests (task_id);

-- ============================================================================
-- Domain 4: Runs, Context, Leases, Queue, Commit-Ordered Events & Push (25..36)
-- ============================================================================

-- 25. context_sessions
CREATE TABLE context_sessions (
    id UUID PRIMARY KEY,
    bot_id UUID NOT NULL REFERENCES bots(id) ON DELETE CASCADE,
    scope TEXT NOT NULL,
    scope_id TEXT NOT NULL,
    continuity TEXT NOT NULL CHECK (continuity IN ('empty', 'attached', 'detached')),
    runtime_session_id TEXT,
    runtime_session_path TEXT,
    inference_provider TEXT,
    inference_model TEXT,
    compaction_epoch INT NOT NULL DEFAULT 0,
    last_archive_id TEXT,
    prompt_snapshot JSONB NOT NULL DEFAULT '{}'::jsonb,
    compactions JSONB NOT NULL DEFAULT '[]'::jsonb,
    file_states JSONB NOT NULL DEFAULT '{}'::jsonb,
    created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    updated_at TIMESTAMPTZ NOT NULL DEFAULT now()
);
CREATE INDEX idx_context_sessions_bot_scope ON context_sessions (bot_id, scope, scope_id);

-- 26. runs
CREATE TABLE runs (
    id UUID PRIMARY KEY,
    bot_id UUID NOT NULL REFERENCES bots(id),
    context_session_id UUID REFERENCES context_sessions(id),
    user_message_id UUID UNIQUE,
    channel_id UUID REFERENCES channels(id),
    delivery_id UUID UNIQUE,
    group_task_id UUID REFERENCES group_tasks(id),
    outcome_id UUID,
    outcome_work_item_id UUID,
    outcome_thread_id UUID,
    origin TEXT NOT NULL,
    status TEXT NOT NULL CHECK (status IN ('queued', 'running', 'completed', 'failed', 'cancelled', 'interrupted')),
    runtime_turn_id TEXT,
    runtime_engine TEXT NOT NULL DEFAULT 'native',
    runtime_adapter_id TEXT,
    ownership_epoch INT NOT NULL DEFAULT 1,
    target_computer_id UUID,
    required_isolation_rank INT NOT NULL DEFAULT 0,
    desktop_required BOOLEAN NOT NULL DEFAULT false,
    working_directory TEXT,
    external_side_effect_state TEXT NOT NULL DEFAULT 'none' CHECK (external_side_effect_state IN ('none', 'pending_verify', 'confirmed')),
    pause_reason_code TEXT,
    request_progress JSONB,
    request_next_check_at TIMESTAMPTZ,
    memory_review_pending BOOLEAN NOT NULL DEFAULT false,
    background_work_pending BOOLEAN NOT NULL DEFAULT false,
    inference_provider TEXT,
    inference_model TEXT,
    inference_fallback JSONB,
    result_summary JSONB,
    error TEXT,
    started_at TIMESTAMPTZ,
    completed_at TIMESTAMPTZ,
    created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    updated_at TIMESTAMPTZ NOT NULL DEFAULT now()
);
CREATE INDEX idx_runs_bot_id ON runs (bot_id, created_at DESC);
CREATE INDEX idx_runs_channel_id ON runs (channel_id) WHERE channel_id IS NOT NULL;
CREATE INDEX idx_runs_outcome_id ON runs (outcome_id) WHERE outcome_id IS NOT NULL;
CREATE INDEX idx_runs_outcome_work_item_id ON runs (outcome_work_item_id) WHERE outcome_work_item_id IS NOT NULL;
CREATE INDEX idx_runs_outcome_thread_id ON runs (outcome_thread_id) WHERE outcome_thread_id IS NOT NULL;
CREATE INDEX idx_runs_group_task_id ON runs (group_task_id) WHERE group_task_id IS NOT NULL;
CREATE INDEX idx_runs_request_next_check_at ON runs (request_next_check_at) WHERE request_next_check_at IS NOT NULL;

-- 27. run_items
CREATE TABLE run_items (
    id UUID PRIMARY KEY,
    run_id UUID NOT NULL REFERENCES runs(id) ON DELETE CASCADE,
    sequence INT NOT NULL,
    kind TEXT NOT NULL CHECK (kind IN ('agent_message', 'reasoning', 'command', 'file_change', 'tool', 'compaction', 'error')),
    status TEXT NOT NULL,
    payload JSONB NOT NULL,
    created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    updated_at TIMESTAMPTZ NOT NULL DEFAULT now()
);
CREATE INDEX idx_run_items_run_seq ON run_items (run_id, sequence);

-- 28. run_side_effects
CREATE TABLE run_side_effects (
    id UUID PRIMARY KEY,
    action_id TEXT UNIQUE NOT NULL,
    run_id UUID NOT NULL REFERENCES runs(id) ON DELETE CASCADE,
    bot_id UUID,
    computer_id UUID,
    action_type TEXT NOT NULL,
    classification TEXT NOT NULL,
    target_summary TEXT,
    external_ref TEXT,
    state TEXT NOT NULL CHECK (state IN ('none', 'pending_verify', 'confirmed')),
    verification_decision TEXT,
    verified_by_user_id TEXT,
    created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    updated_at TIMESTAMPTZ NOT NULL DEFAULT now()
);
CREATE INDEX idx_run_side_effects_run_id ON run_side_effects (run_id);

-- 29. automation_results
CREATE TABLE automation_results (
    run_id UUID PRIMARY KEY REFERENCES runs(id) ON DELETE CASCADE,
    message TEXT NOT NULL,
    wake_run_id UUID UNIQUE,
    acknowledged_at TIMESTAMPTZ,
    created_at TIMESTAMPTZ NOT NULL DEFAULT now()
);

-- 30. bot_run_leases
CREATE TABLE bot_run_leases (
    bot_id UUID NOT NULL REFERENCES bots(id) ON DELETE CASCADE,
    scope TEXT NOT NULL,
    run_id UUID UNIQUE NOT NULL,
    lease_token UUID NOT NULL,
    owner_worker_id TEXT NOT NULL,
    expires_at TIMESTAMPTZ NOT NULL,
    updated_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    PRIMARY KEY (bot_id, scope)
);
CREATE INDEX idx_bot_run_leases_expires_at ON bot_run_leases (expires_at);

-- 31. retired_agents
CREATE TABLE retired_agents (
    bot_id UUID PRIMARY KEY,
    enterprise_id TEXT,
    source_owner_user_id TEXT,
    target_epoch INT NOT NULL,
    cleanup_status TEXT NOT NULL,
    pending_cleanup JSONB NOT NULL DEFAULT '[]'::jsonb,
    next_retry_at TIMESTAMPTZ,
    last_error TEXT,
    retired_at TIMESTAMPTZ NOT NULL,
    updated_at TIMESTAMPTZ NOT NULL DEFAULT now()
);

-- 32. subagents
CREATE TABLE subagents (
    id UUID PRIMARY KEY,
    parent_bot_id UUID NOT NULL REFERENCES bots(id),
    child_bot_id UUID,
    parent_run_id UUID NOT NULL,
    request_run_id UUID,
    parent_channel_id UUID,
    current_run_id UUID,
    launch_call_id TEXT NOT NULL,
    subagent_type TEXT NOT NULL,
    model TEXT,
    description TEXT,
    prompt TEXT NOT NULL,
    status TEXT NOT NULL,
    attempts_json JSONB NOT NULL DEFAULT '[]'::jsonb,
    result JSONB,
    error TEXT,
    created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    updated_at TIMESTAMPTZ NOT NULL DEFAULT now()
);
CREATE INDEX idx_subagents_parent_run ON subagents (parent_run_id);

-- 33. events (strictly commit-ordered sequence via pg_advisory_xact_lock(742300, 1))
CREATE TABLE events (
    sequence BIGINT PRIMARY KEY,
    topic TEXT NOT NULL,
    entity_id TEXT,
    payload JSONB NOT NULL DEFAULT '{}'::jsonb,
    created_at TIMESTAMPTZ NOT NULL DEFAULT now()
);
CREATE INDEX idx_events_topic_seq ON events (topic, sequence DESC);

-- 34. job_queue
CREATE TABLE job_queue (
    id UUID PRIMARY KEY,
    queue_name TEXT NOT NULL CHECK (queue_name IN (
        'bot-wake',
        'bot-provision',
        'transcript-project',
        'automation',
        'outcome',
        'push',
        'maintenance',
        'enterprise-collab'
    )),
    dedupe_key TEXT,
    status TEXT NOT NULL CHECK (status IN ('queued', 'running', 'completed', 'dead_letter', 'cancelled')),
    priority INT NOT NULL DEFAULT 0,
    payload JSONB NOT NULL,
    run_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    attempts INT NOT NULL DEFAULT 0,
    max_attempts INT NOT NULL DEFAULT 5,
    lease_token UUID,
    locked_by TEXT,
    lease_expires_at TIMESTAMPTZ,
    last_error TEXT,
    created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    updated_at TIMESTAMPTZ NOT NULL DEFAULT now()
);
CREATE INDEX idx_job_queue_claim
    ON job_queue (queue_name, status, priority DESC, run_at ASC);
CREATE INDEX idx_job_queue_running_lease
    ON job_queue (lease_expires_at)
    WHERE status = 'running';
CREATE UNIQUE INDEX idx_job_queue_active_dedupe
    ON job_queue (queue_name, dedupe_key)
    WHERE dedupe_key IS NOT NULL AND status IN ('queued', 'running');

-- 35. outbox_deliveries
CREATE TABLE outbox_deliveries (
    id UUID PRIMARY KEY,
    channel_key TEXT NOT NULL,
    topic TEXT NOT NULL,
    entity_id TEXT,
    payload JSONB NOT NULL,
    status TEXT NOT NULL CHECK (status IN ('pending', 'delivering', 'delivered', 'failed')),
    attempts INT NOT NULL DEFAULT 0,
    available_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    delivered_at TIMESTAMPTZ,
    last_error TEXT,
    created_at TIMESTAMPTZ NOT NULL DEFAULT now()
);
CREATE INDEX idx_outbox_deliveries_pending
    ON outbox_deliveries (status, available_at);

-- 36. push_devices
CREATE TABLE push_devices (
    id UUID PRIMARY KEY,
    user_id TEXT NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    installation_id TEXT NOT NULL,
    platform TEXT NOT NULL CHECK (platform IN ('ios', 'android')),
    token TEXT UNIQUE NOT NULL,
    auth_required BOOLEAN NOT NULL DEFAULT true,
    auth_session_id TEXT REFERENCES sessions(id) ON DELETE SET NULL,
    apns_environment TEXT,
    apns_topic TEXT,
    active BOOLEAN NOT NULL DEFAULT true,
    last_seen_at TIMESTAMPTZ,
    created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    updated_at TIMESTAMPTZ NOT NULL DEFAULT now()
);
CREATE INDEX idx_push_devices_user_active ON push_devices (user_id) WHERE active = true;

-- ============================================================================
-- Domain 5: Outcomes, Contracts, Decisions, Library & Assets (37..51)
-- ============================================================================

-- 37. assets
CREATE TABLE assets (
    sha256 TEXT PRIMARY KEY,
    byte_size BIGINT NOT NULL,
    mime_type TEXT NOT NULL,
    original_name TEXT,
    storage_path TEXT NOT NULL,
    ref_count INT NOT NULL DEFAULT 1,
    created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    last_accessed_at TIMESTAMPTZ NOT NULL DEFAULT now()
);

-- 38. outcomes
CREATE TABLE outcomes (
    id UUID PRIMARY KEY,
    owner_id TEXT NOT NULL,
    owner_user_id TEXT,
    enterprise_id TEXT,
    kind TEXT NOT NULL,
    status TEXT NOT NULL,
    urgency TEXT NOT NULL DEFAULT 'normal',
    executor TEXT NOT NULL DEFAULT 'bot',
    lead_bot_id UUID,
    channel_id UUID,
    title TEXT NOT NULL,
    summary TEXT,
    revision INT NOT NULL DEFAULT 1,
    current_contract_revision INT NOT NULL DEFAULT 0,
    due_at TIMESTAMPTZ,
    accepted_at TIMESTAMPTZ,
    brief_cache JSONB,
    metadata JSONB NOT NULL DEFAULT '{}'::jsonb,
    created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    updated_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    archived_at TIMESTAMPTZ
);
CREATE INDEX idx_outcomes_owner_status ON outcomes (owner_id, status, updated_at DESC);
CREATE INDEX idx_outcomes_owner_accepted ON outcomes (owner_id, accepted_at DESC) WHERE accepted_at IS NOT NULL;

-- 39. outcome_threads
CREATE TABLE outcome_threads (
    id UUID PRIMARY KEY,
    outcome_id UUID NOT NULL REFERENCES outcomes(id) ON DELETE CASCADE,
    bot_id UUID REFERENCES bots(id),
    role TEXT NOT NULL CHECK (role IN ('planner', 'reviewer')),
    status TEXT NOT NULL,
    created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    updated_at TIMESTAMPTZ NOT NULL DEFAULT now()
);

-- 40. outcome_thread_turns
CREATE TABLE outcome_thread_turns (
    id UUID PRIMARY KEY,
    thread_id UUID NOT NULL REFERENCES outcome_threads(id) ON DELETE CASCADE,
    sequence INT NOT NULL,
    run_id UUID UNIQUE,
    client_request_id TEXT,
    purpose TEXT NOT NULL,
    status TEXT NOT NULL,
    payload JSONB NOT NULL DEFAULT '{}'::jsonb,
    created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    updated_at TIMESTAMPTZ NOT NULL DEFAULT now()
);
CREATE UNIQUE INDEX idx_outcome_thread_turns_client_req
    ON outcome_thread_turns (thread_id, client_request_id)
    WHERE client_request_id IS NOT NULL;

-- 41. outcome_contract_revisions
CREATE TABLE outcome_contract_revisions (
    id UUID PRIMARY KEY,
    outcome_id UUID NOT NULL REFERENCES outcomes(id) ON DELETE CASCADE,
    revision INT NOT NULL,
    status TEXT NOT NULL CHECK (status IN ('draft', 'pending_approval', 'approved', 'superseded', 'closed')),
    plan_mode TEXT NOT NULL,
    goal_statement TEXT NOT NULL,
    deliverables JSONB NOT NULL DEFAULT '[]'::jsonb,
    approved_by TEXT,
    approved_at TIMESTAMPTZ,
    created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    UNIQUE (outcome_id, revision)
);

-- 42. outcome_criteria
CREATE TABLE outcome_criteria (
    id UUID PRIMARY KEY,
    contract_revision_id UUID NOT NULL REFERENCES outcome_contract_revisions(id) ON DELETE CASCADE,
    ordinal INT NOT NULL,
    statement TEXT NOT NULL,
    required BOOLEAN NOT NULL DEFAULT true,
    verification_method TEXT NOT NULL CHECK (verification_method IN ('human_review', 'deterministic_check')),
    evidence_required BOOLEAN NOT NULL DEFAULT true,
    created_at TIMESTAMPTZ NOT NULL DEFAULT now()
);

-- 43. outcome_work_items
CREATE TABLE outcome_work_items (
    id UUID PRIMARY KEY,
    outcome_id UUID NOT NULL REFERENCES outcomes(id) ON DELETE CASCADE,
    contract_revision_id UUID NOT NULL REFERENCES outcome_contract_revisions(id) ON DELETE CASCADE,
    ordinal INT NOT NULL,
    plan_key TEXT NOT NULL,
    bot_id UUID,
    executor_type TEXT NOT NULL CHECK (executor_type IN ('agent', 'human', 'remote_delegation')),
    kind TEXT NOT NULL,
    title TEXT NOT NULL,
    instructions TEXT,
    status TEXT NOT NULL,
    status_reason TEXT,
    progress INT NOT NULL DEFAULT 0,
    retry_count INT NOT NULL DEFAULT 0,
    depends_on JSONB NOT NULL DEFAULT '[]'::jsonb,
    required_isolation_rank INT NOT NULL DEFAULT 0,
    target_computer_id UUID,
    desktop_required BOOLEAN NOT NULL DEFAULT false,
    working_directory TEXT,
    scheduled_at TIMESTAMPTZ,
    started_at TIMESTAMPTZ,
    completed_at TIMESTAMPTZ,
    created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    updated_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    UNIQUE (contract_revision_id, plan_key)
);
CREATE INDEX idx_outcome_work_items_outcome_status ON outcome_work_items (outcome_id, status);

-- 44. outcome_human_action_cards
CREATE TABLE outcome_human_action_cards (
    work_item_id UUID PRIMARY KEY REFERENCES outcome_work_items(id) ON DELETE CASCADE,
    purpose TEXT NOT NULL,
    prerequisites JSONB NOT NULL DEFAULT '[]'::jsonb,
    steps JSONB NOT NULL DEFAULT '[]'::jsonb,
    input_fields JSONB NOT NULL DEFAULT '[]'::jsonb,
    evidence_requirements JSONB NOT NULL DEFAULT '[]'::jsonb,
    references_json JSONB NOT NULL DEFAULT '[]'::jsonb,
    requested_by_work_item_id UUID,
    source_decision_id UUID,
    draft JSONB,
    started_by TEXT,
    started_at TIMESTAMPTZ,
    updated_at TIMESTAMPTZ NOT NULL DEFAULT now()
);

-- 45. outcome_human_receipts
CREATE TABLE outcome_human_receipts (
    id UUID PRIMARY KEY,
    work_item_id UUID NOT NULL REFERENCES outcome_work_items(id) ON DELETE CASCADE,
    outcome_id UUID NOT NULL REFERENCES outcomes(id) ON DELETE CASCADE,
    sequence INT NOT NULL,
    submitted_by TEXT NOT NULL,
    payload JSONB NOT NULL DEFAULT '{}'::jsonb,
    asset_refs JSONB NOT NULL DEFAULT '[]'::jsonb,
    source_refs JSONB NOT NULL DEFAULT '[]'::jsonb,
    observations TEXT,
    status TEXT NOT NULL CHECK (status IN ('submitted', 'accepted', 'rejected')),
    review_comment TEXT,
    submitted_at TIMESTAMPTZ NOT NULL DEFAULT now()
);

-- 46. outcome_outputs
CREATE TABLE outcome_outputs (
    id UUID PRIMARY KEY,
    outcome_id UUID NOT NULL REFERENCES outcomes(id) ON DELETE CASCADE,
    work_item_id UUID,
    run_id UUID,
    kind TEXT NOT NULL CHECK (kind IN ('final_result', 'file')),
    title TEXT,
    content TEXT,
    content_ref TEXT,
    asset_sha256 TEXT REFERENCES assets(sha256),
    file_meta JSONB,
    dedupe_key TEXT,
    created_at TIMESTAMPTZ NOT NULL DEFAULT now()
);
CREATE INDEX idx_outcome_outputs_outcome_id ON outcome_outputs (outcome_id);

-- 47. outcome_evidence
CREATE TABLE outcome_evidence (
    id UUID PRIMARY KEY,
    outcome_id UUID NOT NULL REFERENCES outcomes(id) ON DELETE CASCADE,
    contract_revision_id UUID NOT NULL,
    criterion_id UUID NOT NULL REFERENCES outcome_criteria(id) ON DELETE CASCADE,
    work_item_id UUID,
    output_id UUID,
    run_id UUID,
    source_type TEXT NOT NULL,
    source_ref TEXT,
    content_summary TEXT,
    content_hash TEXT,
    credibility TEXT NOT NULL CHECK (credibility IN (
        'deterministic_check',
        'human_confirmed',
        'external_record',
        'agent_report',
        'ai_prereview'
    )),
    created_at TIMESTAMPTZ NOT NULL DEFAULT now()
);
CREATE INDEX idx_outcome_evidence_lookup
    ON outcome_evidence (outcome_id, contract_revision_id, criterion_id);

-- 48. outcome_reviews
CREATE TABLE outcome_reviews (
    id UUID PRIMARY KEY,
    outcome_id UUID NOT NULL REFERENCES outcomes(id) ON DELETE CASCADE,
    contract_revision_id UUID NOT NULL,
    criterion_id UUID NOT NULL,
    sequence INT NOT NULL,
    result TEXT NOT NULL CHECK (result IN ('PASS', 'FAIL', 'UNVERIFIED', 'WAIVED_BY_APPROVED_CHANGE')),
    evidence_ids JSONB NOT NULL DEFAULT '[]'::jsonb,
    user_confirmed BOOLEAN NOT NULL DEFAULT false,
    comment TEXT,
    reviewed_by TEXT NOT NULL,
    reviewed_at TIMESTAMPTZ NOT NULL DEFAULT now()
);

-- 49. outcome_decisions
CREATE TABLE outcome_decisions (
    id UUID PRIMARY KEY,
    outcome_id UUID NOT NULL REFERENCES outcomes(id) ON DELETE CASCADE,
    contract_revision_id UUID NOT NULL,
    run_id UUID,
    work_item_id UUID,
    idempotency_key TEXT UNIQUE,
    status TEXT NOT NULL CHECK (status IN ('open', 'presented', 'resolved', 'expired', 'withdrawn')),
    reason_code TEXT NOT NULL,
    completed_summary TEXT,
    problem_summary TEXT,
    next_step_summary TEXT,
    recommendation TEXT,
    options JSONB NOT NULL DEFAULT '[]'::jsonb,
    resolution JSONB,
    resolved_by TEXT,
    resolved_at TIMESTAMPTZ,
    expires_at TIMESTAMPTZ,
    created_at TIMESTAMPTZ NOT NULL DEFAULT now()
);
CREATE UNIQUE INDEX idx_outcome_decisions_active_work_item
    ON outcome_decisions (work_item_id)
    WHERE work_item_id IS NOT NULL AND status IN ('open', 'presented');
CREATE INDEX idx_outcome_decisions_status_expires
    ON outcome_decisions (status, expires_at);

-- 50. outcome_auto_accept_rules
CREATE TABLE outcome_auto_accept_rules (
    id UUID PRIMARY KEY,
    owner_id TEXT NOT NULL,
    name TEXT NOT NULL,
    routine_id UUID,
    bot_id UUID,
    source_kind TEXT,
    enabled BOOLEAN NOT NULL DEFAULT true,
    match_count INT NOT NULL DEFAULT 0,
    last_matched_at TIMESTAMPTZ,
    created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    updated_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    CHECK (routine_id IS NOT NULL OR bot_id IS NOT NULL)
);

-- 51. library_entries
CREATE TABLE library_entries (
    id UUID PRIMARY KEY,
    owner_id TEXT NOT NULL,
    kind TEXT NOT NULL CHECK (kind IN ('note', 'file')),
    source_kind TEXT NOT NULL,
    origin TEXT NOT NULL CHECK (origin IN ('user', 'bot')),
    dedupe_key TEXT UNIQUE,
    title TEXT NOT NULL,
    search_snippet TEXT,
    asset_sha256 TEXT REFERENCES assets(sha256),
    file_name TEXT,
    mime_type TEXT,
    pinned BOOLEAN NOT NULL DEFAULT false,
    last_opened_at TIMESTAMPTZ,
    system_tags TEXT[] NOT NULL DEFAULT '{}'::text[],
    custom_tags TEXT[] NOT NULL DEFAULT '{}'::text[],
    outcome_links JSONB NOT NULL DEFAULT '[]'::jsonb,
    trashed_at TIMESTAMPTZ,
    created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    updated_at TIMESTAMPTZ NOT NULL DEFAULT now()
);
CREATE INDEX idx_library_entries_owner_kind_trash_updated
    ON library_entries (owner_id, kind, trashed_at, updated_at DESC);
CREATE INDEX idx_library_entries_system_tags_gin ON library_entries USING GIN (system_tags);
CREATE INDEX idx_library_entries_custom_tags_gin ON library_entries USING GIN (custom_tags);
CREATE INDEX idx_library_entries_outcome_links_gin ON library_entries USING GIN (outcome_links);

-- ============================================================================
-- Domain 6: Routines, Calendar Feeds/Sync & Full-Text Search (52..58)
-- ============================================================================

-- 52. routines
CREATE TABLE routines (
    id UUID PRIMARY KEY,
    bot_id UUID REFERENCES bots(id),
    channel_id UUID REFERENCES channels(id),
    executor_bot_id UUID,
    slug TEXT NOT NULL,
    name TEXT NOT NULL,
    prompt TEXT NOT NULL,
    schedule_kind TEXT NOT NULL CHECK (schedule_kind IN ('cron', 'interval', 'event')),
    cron_expression TEXT,
    interval_seconds INT,
    timezone_mode TEXT NOT NULL DEFAULT 'user',
    timezone TEXT,
    trigger_config JSONB NOT NULL DEFAULT '{}'::jsonb,
    required_isolation_rank INT NOT NULL DEFAULT 0,
    target_computer_id UUID,
    desktop_required BOOLEAN NOT NULL DEFAULT false,
    enabled BOOLEAN NOT NULL DEFAULT true,
    current_revision INT NOT NULL DEFAULT 1,
    next_run_at TIMESTAMPTZ,
    created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    updated_at TIMESTAMPTZ NOT NULL DEFAULT now()
);
CREATE INDEX idx_routines_next_run ON routines (enabled, next_run_at) WHERE enabled = true;

-- 53. routine_revisions
CREATE TABLE routine_revisions (
    id UUID PRIMARY KEY,
    routine_id UUID NOT NULL REFERENCES routines(id) ON DELETE CASCADE,
    revision INT NOT NULL,
    snapshot JSONB NOT NULL,
    created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    UNIQUE (routine_id, revision)
);

-- 54. routine_executions
CREATE TABLE routine_executions (
    id UUID PRIMARY KEY,
    routine_id UUID NOT NULL REFERENCES routines(id) ON DELETE CASCADE,
    routine_revision_id UUID NOT NULL REFERENCES routine_revisions(id) ON DELETE RESTRICT,
    run_id UUID,
    channel_message_id UUID,
    kind TEXT NOT NULL CHECK (kind IN ('scheduled', 'test')),
    status TEXT NOT NULL,
    dedupe_key TEXT UNIQUE,
    scheduled_for TIMESTAMPTZ,
    started_at TIMESTAMPTZ,
    completed_at TIMESTAMPTZ,
    error TEXT,
    created_at TIMESTAMPTZ NOT NULL DEFAULT now()
);
CREATE INDEX idx_routine_executions_routine_id ON routine_executions (routine_id, created_at DESC);

-- 55. automation_webhooks
CREATE TABLE automation_webhooks (
    id UUID PRIMARY KEY,
    owner_user_id TEXT NOT NULL,
    source_kind TEXT NOT NULL DEFAULT 'generic',
    name TEXT NOT NULL,
    routine_id UUID NOT NULL REFERENCES routines(id) ON DELETE CASCADE,
    token_hash TEXT UNIQUE NOT NULL,
    secret_enc BYTEA,
    callback_url TEXT,
    remote_webhook_id TEXT,
    enabled BOOLEAN NOT NULL DEFAULT true,
    last_triggered_at TIMESTAMPTZ,
    created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    updated_at TIMESTAMPTZ NOT NULL DEFAULT now()
);

-- 56. calendar_feeds
CREATE TABLE calendar_feeds (
    id UUID PRIMARY KEY,
    owner_id TEXT NOT NULL,
    token_hash TEXT UNIQUE NOT NULL,
    name TEXT NOT NULL,
    scope JSONB NOT NULL DEFAULT '{}'::jsonb,
    revoked_at TIMESTAMPTZ,
    created_at TIMESTAMPTZ NOT NULL DEFAULT now()
);

-- 57. calendar_sync_accounts
CREATE TABLE calendar_sync_accounts (
    id UUID PRIMARY KEY,
    owner_id TEXT NOT NULL,
    username TEXT UNIQUE NOT NULL,
    secret_hash TEXT NOT NULL,
    label TEXT,
    resources JSONB NOT NULL DEFAULT '[]'::jsonb,
    client_props JSONB NOT NULL DEFAULT '{}'::jsonb,
    revoked_at TIMESTAMPTZ,
    last_used_at TIMESTAMPTZ,
    created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    updated_at TIMESTAMPTZ NOT NULL DEFAULT now()
);

-- 58. search_documents
CREATE TABLE search_documents (
    id UUID PRIMARY KEY,
    entity_type TEXT NOT NULL,
    entity_id TEXT NOT NULL,
    owner_id TEXT NOT NULL,
    bot_id UUID,
    title TEXT NOT NULL,
    body TEXT NOT NULL,
    tsv TSVECTOR GENERATED ALWAYS AS (
        to_tsvector('simple', coalesce(title, '') || ' ' || coalesce(body, ''))
    ) STORED,
    updated_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    UNIQUE (entity_type, entity_id)
);
CREATE INDEX idx_search_documents_tsv_gin ON search_documents USING GIN (tsv);
CREATE INDEX idx_search_documents_owner ON search_documents (owner_id, entity_type);

-- ============================================================================
-- Domain 7: Plugins, External Messaging, Approvals & Process Secrets (59..71)
-- ============================================================================

-- 59. plugin_sources
CREATE TABLE plugin_sources (
    id UUID PRIMARY KEY,
    name TEXT NOT NULL,
    kind TEXT NOT NULL,
    url TEXT NOT NULL,
    enabled BOOLEAN NOT NULL DEFAULT true,
    last_synced_at TIMESTAMPTZ,
    catalog_cache JSONB NOT NULL DEFAULT '[]'::jsonb,
    created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    updated_at TIMESTAMPTZ NOT NULL DEFAULT now()
);

-- 60. plugin_installations
CREATE TABLE plugin_installations (
    id UUID PRIMARY KEY,
    plugin_key TEXT UNIQUE NOT NULL,
    version TEXT NOT NULL,
    source_id UUID REFERENCES plugin_sources(id) ON DELETE SET NULL,
    status TEXT NOT NULL CHECK (status IN ('installed', 'error')),
    manifest JSONB NOT NULL,
    install_path TEXT NOT NULL,
    sha256 TEXT NOT NULL,
    created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    updated_at TIMESTAMPTZ NOT NULL DEFAULT now()
);

-- 61. plugin_drafts
CREATE TABLE plugin_drafts (
    id UUID PRIMARY KEY,
    plugin_key TEXT NOT NULL,
    source_kind TEXT NOT NULL,
    manifest JSONB NOT NULL,
    archive_sha256 TEXT,
    validation_errors JSONB NOT NULL DEFAULT '[]'::jsonb,
    status TEXT NOT NULL DEFAULT 'draft',
    created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    updated_at TIMESTAMPTZ NOT NULL DEFAULT now()
);

-- 62. plugin_connections
CREATE TABLE plugin_connections (
    id UUID PRIMARY KEY,
    plugin_key TEXT NOT NULL,
    account_label TEXT NOT NULL,
    status TEXT NOT NULL CHECK (status IN ('disconnected', 'needs_auth', 'ready', 'error', 'revoked')),
    config JSONB NOT NULL DEFAULT '{}'::jsonb,
    secrets_enc BYTEA,
    device_link_state JSONB,
    poll_lease_owner TEXT,
    poll_lease_expires_at TIMESTAMPTZ,
    last_error TEXT,
    created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    updated_at TIMESTAMPTZ NOT NULL DEFAULT now()
);
CREATE INDEX idx_plugin_connections_key ON plugin_connections (plugin_key);

-- 63. plugin_invocations
CREATE TABLE plugin_invocations (
    id UUID PRIMARY KEY,
    call_id TEXT UNIQUE NOT NULL,
    connection_id UUID REFERENCES plugin_connections(id) ON DELETE SET NULL,
    bot_id UUID,
    run_id UUID,
    tool_name TEXT NOT NULL,
    status TEXT NOT NULL CHECK (status IN ('running', 'completed', 'failed')),
    duration_ms INT,
    error TEXT,
    created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    completed_at TIMESTAMPTZ
);

-- 64. plugin_work_items
CREATE TABLE plugin_work_items (
    id UUID PRIMARY KEY,
    connection_id UUID NOT NULL REFERENCES plugin_connections(id) ON DELETE CASCADE,
    external_id TEXT NOT NULL,
    agent_type TEXT,
    bot_id UUID,
    state TEXT NOT NULL,
    attention TEXT,
    summary JSONB NOT NULL DEFAULT '{}'::jsonb,
    updated_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    UNIQUE (connection_id, external_id)
);

-- 65. plugin_activities
CREATE TABLE plugin_activities (
    id UUID PRIMARY KEY,
    connection_id UUID,
    plugin_key TEXT NOT NULL,
    bot_id UUID,
    kind TEXT NOT NULL,
    summary TEXT NOT NULL,
    payload JSONB NOT NULL DEFAULT '{}'::jsonb,
    created_at TIMESTAMPTZ NOT NULL DEFAULT now()
);

-- 66. external_messaging_bindings
CREATE TABLE external_messaging_bindings (
    id UUID PRIMARY KEY,
    platform TEXT NOT NULL,
    connection_id UUID UNIQUE NOT NULL REFERENCES plugin_connections(id) ON DELETE CASCADE,
    bot_id UUID NOT NULL REFERENCES bots(id) ON DELETE CASCADE,
    enabled BOOLEAN NOT NULL DEFAULT true,
    inbound_cursor TEXT,
    poll_lease_owner TEXT,
    poll_lease_expires_at TIMESTAMPTZ,
    reply_window_hours INT,
    config JSONB NOT NULL DEFAULT '{}'::jsonb,
    created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    updated_at TIMESTAMPTZ NOT NULL DEFAULT now()
);
CREATE INDEX idx_external_messaging_bindings_bot_id ON external_messaging_bindings (bot_id);

-- 67. external_channel_mappings
CREATE TABLE external_channel_mappings (
    id UUID PRIMARY KEY,
    platform TEXT NOT NULL,
    connection_id UUID NOT NULL REFERENCES plugin_connections(id) ON DELETE CASCADE,
    external_chat_id TEXT NOT NULL,
    bot_id UUID NOT NULL REFERENCES bots(id),
    channel_id UUID NOT NULL REFERENCES channels(id),
    last_inbound_at TIMESTAMPTZ,
    window_reminder_sent_at TIMESTAMPTZ,
    created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    updated_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    UNIQUE (connection_id, external_chat_id)
);

-- 68. external_message_receipts
CREATE TABLE external_message_receipts (
    id UUID PRIMARY KEY,
    connection_id UUID NOT NULL REFERENCES plugin_connections(id) ON DELETE CASCADE,
    provider_message_id TEXT NOT NULL,
    content_hash TEXT NOT NULL,
    channel_message_id UUID,
    received_at TIMESTAMPTZ NOT NULL,
    UNIQUE (connection_id, provider_message_id)
);

-- 69. external_outbound_deliveries
CREATE TABLE external_outbound_deliveries (
    id UUID PRIMARY KEY,
    connection_id UUID NOT NULL REFERENCES plugin_connections(id) ON DELETE CASCADE,
    mapping_id UUID NOT NULL REFERENCES external_channel_mappings(id) ON DELETE CASCADE,
    delivery_key TEXT UNIQUE NOT NULL,
    source_message_id UUID,
    status TEXT NOT NULL CHECK (status IN ('pending', 'sending', 'delivered', 'failed', 'uncertain')),
    lease_owner TEXT,
    lease_expires_at TIMESTAMPTZ,
    provider_message_id TEXT,
    payload JSONB NOT NULL,
    attempts INT NOT NULL DEFAULT 0,
    last_error TEXT,
    created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    updated_at TIMESTAMPTZ NOT NULL DEFAULT now()
);

-- 70. approval_requests
CREATE TABLE approval_requests (
    id UUID PRIMARY KEY,
    kind TEXT NOT NULL CHECK (kind IN ('bitwarden_read', 'computer_network_policy', 'external_draft', 'host_action')),
    owner_user_id TEXT NOT NULL,
    bot_id UUID,
    run_id UUID,
    channel_id UUID,
    message_id UUID,
    source_call_id TEXT UNIQUE,
    status TEXT NOT NULL CHECK (status IN (
        'verification_pending',
        'approval_pending',
        'pending',
        'approved',
        'denied',
        'expired',
        'consumed'
    )),
    policy_version BIGINT,
    read_lease_digest TEXT,
    request_payload JSONB NOT NULL,
    decision_payload JSONB,
    expires_at TIMESTAMPTZ,
    decided_at TIMESTAMPTZ,
    consumed_at TIMESTAMPTZ,
    created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    updated_at TIMESTAMPTZ NOT NULL DEFAULT now()
);
CREATE INDEX idx_approval_requests_owner_status ON approval_requests (owner_user_id, kind, status);

-- 71. process_secrets
CREATE TABLE process_secrets (
    owner_key TEXT NOT NULL,
    name TEXT NOT NULL,
    bot_id UUID REFERENCES bots(id) ON DELETE CASCADE,
    protected BOOLEAN NOT NULL DEFAULT false,
    secret_enc BYTEA NOT NULL,
    created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    updated_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    PRIMARY KEY (owner_key, name)
);

-- ============================================================================
-- Domain 8: Voice, Virtual Computers, Host Machines, Usage & Enterprise (72..83)
-- ============================================================================

-- 72. voice_sessions
CREATE TABLE voice_sessions (
    id UUID PRIMARY KEY,
    owner_user_id TEXT NOT NULL,
    channel_id UUID NOT NULL REFERENCES channels(id),
    bot_id UUID,
    participant_bot_ids JSONB NOT NULL DEFAULT '[]'::jsonb,
    mode TEXT NOT NULL,
    provider_id TEXT NOT NULL,
    provider_metadata JSONB NOT NULL DEFAULT '{}'::jsonb,
    status TEXT NOT NULL CHECK (status IN ('created', 'active', 'closing', 'ended', 'failed')),
    started_at TIMESTAMPTZ,
    ended_at TIMESTAMPTZ,
    created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    updated_at TIMESTAMPTZ NOT NULL DEFAULT now()
);

-- 73. voice_turns
CREATE TABLE voice_turns (
    id UUID PRIMARY KEY,
    session_id UUID NOT NULL REFERENCES voice_sessions(id) ON DELETE CASCADE,
    sequence INT NOT NULL,
    generation BIGINT NOT NULL DEFAULT 1,
    speaker_bot_id UUID,
    status TEXT NOT NULL,
    transcript_user TEXT,
    transcript_assistant TEXT,
    screen_control_meta JSONB,
    started_at TIMESTAMPTZ,
    completed_at TIMESTAMPTZ,
    created_at TIMESTAMPTZ NOT NULL DEFAULT now()
);
CREATE INDEX idx_voice_turns_session_seq ON voice_turns (session_id, sequence);

-- 74. computers
CREATE TABLE computers (
    id UUID PRIMARY KEY,
    owner_user_id TEXT NOT NULL,
    enterprise_id TEXT,
    name TEXT NOT NULL,
    role TEXT NOT NULL CHECK (role IN ('default', 'dedicated', 'ephemeral')),
    lifecycle_state TEXT NOT NULL CHECK (lifecycle_state IN (
        'provisioning',
        'ready',
        'degraded',
        'draining',
        'frozen',
        'revoked',
        'reclaimed'
    )),
    isolation_rank INT NOT NULL DEFAULT 0,
    base_url TEXT NOT NULL,
    control_token_enc BYTEA,
    control_epoch BIGINT NOT NULL DEFAULT 1,
    capabilities JSONB NOT NULL DEFAULT '{}'::jsonb,
    browser_profile_mode TEXT NOT NULL DEFAULT 'shared',
    image_ref TEXT,
    last_heartbeat_at TIMESTAMPTZ,
    created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    updated_at TIMESTAMPTZ NOT NULL DEFAULT now()
);
CREATE INDEX idx_computers_owner ON computers (owner_user_id, lifecycle_state);

-- 75. host_machines
CREATE TABLE host_machines (
    id UUID PRIMARY KEY,
    owner_user_id TEXT NOT NULL,
    machine_id UUID UNIQUE NOT NULL,
    device_kind TEXT NOT NULL CHECK (device_kind IN ('desktop', 'mobile')),
    hardware_fingerprint_hash TEXT NOT NULL,
    display_name TEXT NOT NULL,
    transport TEXT NOT NULL,
    bridge_url TEXT,
    credential_hash TEXT NOT NULL,
    auth_session_id TEXT REFERENCES sessions(id) ON DELETE SET NULL,
    enabled BOOLEAN NOT NULL DEFAULT true,
    capabilities JSONB NOT NULL DEFAULT '{}'::jsonb,
    last_seen_at TIMESTAMPTZ,
    created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    updated_at TIMESTAMPTZ NOT NULL DEFAULT now()
);
CREATE INDEX idx_host_machines_owner_fp ON host_machines (owner_user_id, hardware_fingerprint_hash);

-- 76. host_machine_grants
CREATE TABLE host_machine_grants (
    id UUID PRIMARY KEY,
    machine_id UUID NOT NULL REFERENCES host_machines(id) ON DELETE CASCADE,
    owner_user_id TEXT NOT NULL,
    scope_type TEXT NOT NULL,
    scope_id TEXT NOT NULL,
    allowed_capabilities TEXT[] NOT NULL DEFAULT '{}'::text[],
    allow_browser_egress BOOLEAN NOT NULL DEFAULT false,
    allow_host_shell BOOLEAN NOT NULL DEFAULT false,
    allow_file_transfer BOOLEAN NOT NULL DEFAULT false,
    expires_at TIMESTAMPTZ,
    revoked_at TIMESTAMPTZ,
    created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    updated_at TIMESTAMPTZ NOT NULL DEFAULT now()
);
CREATE INDEX idx_host_machine_grants_machine ON host_machine_grants (machine_id, revoked_at);

-- 77. model_usage_records
CREATE TABLE model_usage_records (
    id UUID PRIMARY KEY,
    invocation_id TEXT UNIQUE NOT NULL,
    space_mode TEXT NOT NULL CHECK (space_mode IN ('personal', 'enterprise')),
    space_id TEXT NOT NULL,
    owner_user_id TEXT NOT NULL,
    bot_id UUID,
    ownership_epoch INT NOT NULL DEFAULT 1,
    run_id UUID,
    subagent_id UUID,
    capability TEXT NOT NULL,
    task_kind TEXT NOT NULL,
    runtime_engine TEXT NOT NULL,
    adapter_id TEXT,
    provider_id TEXT NOT NULL,
    model_id TEXT NOT NULL,
    accounting_status TEXT NOT NULL CHECK (accounting_status IN ('known', 'unknown', 'not_applicable')),
    input_tokens BIGINT,
    output_tokens BIGINT,
    cache_read_tokens BIGINT,
    cache_write_tokens BIGINT,
    reasoning_tokens BIGINT,
    cost_micros BIGINT,
    reported_to_hub_at TIMESTAMPTZ,
    created_at TIMESTAMPTZ NOT NULL DEFAULT now()
);
CREATE INDEX idx_model_usage_owner_created ON model_usage_records (owner_user_id, created_at DESC);
CREATE INDEX idx_model_usage_unreported ON model_usage_records (space_mode, created_at) WHERE reported_to_hub_at IS NULL;

-- 78. bot_handovers
CREATE TABLE bot_handovers (
    handover_id TEXT PRIMARY KEY,
    bot_id UUID NOT NULL,
    enterprise_id TEXT NOT NULL,
    direction TEXT NOT NULL,
    trigger_type TEXT NOT NULL,
    source_owner_user_id TEXT NOT NULL,
    target_owner_user_id TEXT NOT NULL,
    source_epoch INT NOT NULL,
    target_epoch INT NOT NULL,
    status TEXT NOT NULL,
    idempotency_key TEXT UNIQUE NOT NULL,
    handover_format TEXT NOT NULL DEFAULT 'portable-archive-v1',
    bundle_sha256 TEXT,
    created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    updated_at TIMESTAMPTZ NOT NULL DEFAULT now()
);
CREATE INDEX idx_bot_handovers_bot_id ON bot_handovers (bot_id, created_at DESC);

-- 79. enterprise_channel_bindings
CREATE TABLE enterprise_channel_bindings (
    id UUID PRIMARY KEY,
    channel_id UUID UNIQUE NOT NULL REFERENCES channels(id) ON DELETE CASCADE,
    enterprise_id TEXT NOT NULL,
    hub_channel_id TEXT NOT NULL,
    project_id TEXT,
    after_sequence BIGINT NOT NULL DEFAULT 0,
    last_synced_sequence BIGINT NOT NULL DEFAULT 0,
    history_visible_from_seq BIGINT NOT NULL DEFAULT 0,
    member_role TEXT NOT NULL,
    permissions JSONB NOT NULL DEFAULT '{}'::jsonb,
    created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    updated_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    UNIQUE (enterprise_id, hub_channel_id)
);

-- 80. enterprise_delegations
CREATE TABLE enterprise_delegations (
    id UUID PRIMARY KEY,
    hub_delegation_id TEXT NOT NULL,
    direction TEXT NOT NULL CHECK (direction IN ('inbound', 'outbound')),
    idempotency_key TEXT UNIQUE NOT NULL,
    enterprise_id TEXT NOT NULL,
    outcome_id UUID,
    work_item_id UUID,
    contract_revision_id UUID,
    origin_initiator_user_id TEXT NOT NULL,
    origin_outcome_ref TEXT,
    origin_scope_ceiling JSONB NOT NULL DEFAULT '{}'::jsonb,
    parent_delegation_id UUID,
    sender_user_id TEXT NOT NULL,
    recipient_user_id TEXT NOT NULL,
    status TEXT NOT NULL,
    acceptance_lock_version INT NOT NULL DEFAULT 1,
    payload JSONB NOT NULL DEFAULT '{}'::jsonb,
    created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    updated_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    UNIQUE (direction, hub_delegation_id)
);
CREATE INDEX idx_enterprise_delegations_recipient ON enterprise_delegations (recipient_user_id, status);

-- 81. enterprise_delegation_rules
CREATE TABLE enterprise_delegation_rules (
    id UUID PRIMARY KEY,
    enterprise_id TEXT NOT NULL,
    owner_user_id TEXT NOT NULL,
    name TEXT NOT NULL,
    hub_rule_id TEXT,
    allowed_sender_user_ids TEXT[] NOT NULL DEFAULT '{}'::text[],
    allowed_project_ids TEXT[] NOT NULL DEFAULT '{}'::text[],
    max_risk_level TEXT NOT NULL,
    executor_bot_id UUID,
    enabled BOOLEAN NOT NULL DEFAULT true,
    expires_at TIMESTAMPTZ,
    match_count INT NOT NULL DEFAULT 0,
    last_matched_at TIMESTAMPTZ,
    created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    updated_at TIMESTAMPTZ NOT NULL DEFAULT now()
);

-- 82. enterprise_collab_events
CREATE TABLE enterprise_collab_events (
    id UUID PRIMARY KEY,
    direction TEXT NOT NULL CHECK (direction IN ('inbound', 'outbound')),
    enterprise_id TEXT NOT NULL,
    dedupe_key TEXT NOT NULL,
    event_type TEXT NOT NULL,
    hub_delegation_id TEXT,
    hub_channel_id TEXT,
    payload JSONB NOT NULL,
    status TEXT NOT NULL,
    attempts INT NOT NULL DEFAULT 0,
    available_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    processed_at TIMESTAMPTZ,
    last_error TEXT,
    created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    UNIQUE (direction, enterprise_id, dedupe_key)
);
CREATE INDEX idx_enterprise_collab_events_pending ON enterprise_collab_events (direction, status, available_at);

-- 83. enterprise_assets
CREATE TABLE enterprise_assets (
    id UUID PRIMARY KEY,
    asset_kind TEXT NOT NULL CHECK (asset_kind IN (
        'template_provenance',
        'enterprise_skill',
        'knowledge_mount',
        'handover_manifest'
    )),
    enterprise_id TEXT NOT NULL,
    owner_user_id TEXT NOT NULL,
    bot_id UUID,
    entity_type TEXT,
    entity_id TEXT,
    asset_key TEXT NOT NULL,
    asset_version TEXT NOT NULL,
    policy_version TEXT,
    policy_status TEXT NOT NULL,
    content_sha256 TEXT,
    local_rel_path TEXT,
    metadata JSONB NOT NULL DEFAULT '{}'::jsonb,
    created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    updated_at TIMESTAMPTZ NOT NULL DEFAULT now()
);
CREATE INDEX idx_enterprise_assets_owner_kind ON enterprise_assets (owner_user_id, asset_kind);
CREATE INDEX idx_enterprise_assets_entity ON enterprise_assets (entity_type, entity_id) WHERE entity_id IS NOT NULL;
