-- Primary Bot designation:
-- 1. Each owner's first active bot is designated as `is_primary = TRUE`.
-- 2. Partial unique index guarantees at most one active primary bot per owner.

ALTER TABLE bots
    ADD COLUMN IF NOT EXISTS is_primary BOOLEAN NOT NULL DEFAULT FALSE;

-- Backfill existing workspaces: mark the earliest active bot per owner as primary
-- when that owner does not already have an active primary bot.
WITH earliest AS (
    SELECT DISTINCT ON (owner_user_id) id
    FROM bots
    WHERE archived_at IS NULL
    ORDER BY owner_user_id, created_at ASC, id ASC
)
UPDATE bots b
SET is_primary = TRUE
FROM earliest e
WHERE b.id = e.id
  AND NOT EXISTS (
      SELECT 1
      FROM bots p
      WHERE p.owner_user_id = b.owner_user_id
        AND p.is_primary = TRUE
        AND p.archived_at IS NULL
  );

CREATE UNIQUE INDEX IF NOT EXISTS idx_bots_one_primary_per_owner
    ON bots (owner_user_id)
    WHERE is_primary = TRUE AND archived_at IS NULL;
