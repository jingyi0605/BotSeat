-- Move deleted bots' library files into a dedicated "archived" state (instead of trash)
-- with 7-day automatic permanent deletion, where only local download or forwarding to
-- another bot is allowed.

ALTER TABLE library_entries
    ADD COLUMN IF NOT EXISTS archived_at TIMESTAMPTZ,
    ADD COLUMN IF NOT EXISTS archive_purge_at TIMESTAMPTZ;

CREATE INDEX IF NOT EXISTS idx_library_entries_archived_at
    ON library_entries (owner_id, archived_at, updated_at DESC)
    WHERE archived_at IS NOT NULL;

CREATE INDEX IF NOT EXISTS idx_library_entries_archive_purge_at
    ON library_entries (archive_purge_at)
    WHERE archived_at IS NOT NULL AND archive_purge_at IS NOT NULL;
