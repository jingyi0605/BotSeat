-- Associate library entries directly with bots and schedule automatic permanent
-- deletion (7 days after bot deletion) for trashed library entries.

ALTER TABLE library_entries
    ADD COLUMN IF NOT EXISTS bot_id UUID,
    ADD COLUMN IF NOT EXISTS trash_purge_at TIMESTAMPTZ;

CREATE INDEX IF NOT EXISTS idx_library_entries_bot_id
    ON library_entries (bot_id)
    WHERE bot_id IS NOT NULL;

CREATE INDEX IF NOT EXISTS idx_library_entries_trash_purge_at
    ON library_entries (trash_purge_at)
    WHERE trashed_at IS NOT NULL AND trash_purge_at IS NOT NULL;
