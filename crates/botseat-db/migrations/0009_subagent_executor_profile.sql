-- Spec 005.3: Persist resolved executor profile and inference routing snapshot on `subagents`.
-- Global task configuration itself lives in `03 system_settings(namespace = 'tasks')` (Spec 002).

ALTER TABLE subagents
    ADD COLUMN IF NOT EXISTS executor_profile TEXT,
    ADD COLUMN IF NOT EXISTS inference_provider TEXT,
    ADD COLUMN IF NOT EXISTS inference_reasoning TEXT;
