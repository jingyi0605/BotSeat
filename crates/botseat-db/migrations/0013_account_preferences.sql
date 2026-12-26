-- Store only per-account overrides. Existing installations retain their legacy
-- defaults until the owner changes a field, including explicit JSON null resets.
ALTER TABLE users ADD COLUMN preferences JSONB NOT NULL DEFAULT '{}'::jsonb;

CREATE VIEW account_preferences AS
SELECT id AS user_id,
       jsonb_build_object(
           'streamBotReplies', (SELECT value->'streamBotReplies' FROM system_settings WHERE namespace = 'features'),
           'smartEnabled', (SELECT value->'smartEnabled' FROM system_settings WHERE namespace = 'notification_preferences'),
           'botMessageLevel', (SELECT value->'botMessageLevel' FROM system_settings WHERE namespace = 'notification_preferences'),
           'overrideTimeZone', (SELECT value->'overrideTimeZone' FROM system_settings WHERE namespace = 'user_time_zone'),
           'detectedTimeZone', (SELECT value->'detectedTimeZone' FROM system_settings WHERE namespace = 'user_time_zone')
       ) || preferences AS value
FROM users;

-- Group routines can omit the executor. All members share the channel owner.
CREATE VIEW routine_owners AS
SELECT r.id, b.owner_user_id
FROM routines r JOIN bots b ON b.id = COALESCE(
    r.bot_id, r.executor_bot_id,
    (SELECT m.bot_id FROM channel_members m WHERE m.channel_id = r.channel_id ORDER BY m.ordinal LIMIT 1)
);
