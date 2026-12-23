-- A group copy has its own filename, pins and trash state even when the same
-- asset was sent privately. Keep the library copy if the chat is removed.
ALTER TABLE library_entries ADD COLUMN group_channel_id UUID;
CREATE UNIQUE INDEX idx_library_group_asset
    ON library_entries (group_channel_id, asset_sha256)
    WHERE group_channel_id IS NOT NULL;

-- Recover historical files from the actual messages, never from a member's DM.
WITH attachments AS (
    SELECT DISTINCT ON (c.id, a.sha256)
           c.id AS channel_id, c.metadata->>'ownerUserId' AS owner_id,
           CASE WHEN m.sender_kind = 'user' THEN 'user' ELSE 'bot' END AS origin,
           a.sha256, COALESCE(NULLIF(att->>'fileName', ''), left(a.sha256, 8)) AS name,
           a.mime_type, m.created_at
    FROM channels c
    JOIN channel_messages m ON m.channel_id = c.id
    CROSS JOIN LATERAL jsonb_array_elements(
        CASE WHEN jsonb_typeof(m.metadata->'attachments') = 'array'
             THEN m.metadata->'attachments' ELSE '[]'::jsonb END
    ) att
    JOIN assets a ON a.sha256 = COALESCE(att->>'sha256', substring(att->>'assetRef' FROM '^asset:(.+)$'))
    WHERE c.kind = 'group' AND c.metadata->>'ownerUserId' IS NOT NULL
      AND m.sender_kind IN ('user', 'agent')
    ORDER BY c.id, a.sha256, m.sequence DESC
)
INSERT INTO library_entries (id, owner_id, group_channel_id, kind, source_kind, origin,
                             title, file_name, asset_sha256, mime_type, created_at, updated_at)
SELECT gen_random_uuid(), owner_id, channel_id, 'file', 'chat_attachment', origin,
       name, name, sha256, mime_type, created_at, created_at
FROM attachments;
