-- Spec 005.2: daily memory curation becomes "dreaming". Dream journals live in
-- runs.result_summary->'dream'; only the per-bot dream settings/cursors are added here.
ALTER TABLE memory_curations
    ADD COLUMN apply_mode TEXT NOT NULL DEFAULT 'auto' CHECK (apply_mode IN ('auto', 'review')),
    ADD COLUMN dream_message_cursor BIGINT NOT NULL DEFAULT 0,
    ADD COLUMN pending_review_run_id UUID;
