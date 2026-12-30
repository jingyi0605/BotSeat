-- Spec 014.1: push relay and multi-channel delivery.
-- Adds explicit delivery channel (`provider`), per-device end-to-end payload keys, optional
-- UnifiedPush Web Push keys and last delivery diagnostics to `push_devices`.

ALTER TABLE push_devices
    ADD COLUMN provider TEXT,
    ADD COLUMN notification_scope TEXT,
    ADD COLUMN payload_key_enc BYTEA,
    ADD COLUMN payload_key_version INTEGER,
    ADD COLUMN webpush_p256dh TEXT,
    ADD COLUMN webpush_auth TEXT,
    ADD COLUMN last_delivery_result TEXT,
    ADD COLUMN last_delivery_at TIMESTAMPTZ;

UPDATE push_devices
SET provider = CASE platform WHEN 'ios' THEN 'apns' ELSE 'fcm' END
WHERE provider IS NULL;

-- Rows inserted without a provider (legacy archive imports) default from their platform.
CREATE OR REPLACE FUNCTION push_devices_default_provider() RETURNS trigger AS $$
BEGIN
    IF NEW.provider IS NULL THEN
        NEW.provider := CASE NEW.platform WHEN 'ios' THEN 'apns' ELSE 'fcm' END;
    END IF;
    RETURN NEW;
END;
$$ LANGUAGE plpgsql;

CREATE TRIGGER trg_push_devices_default_provider
    BEFORE INSERT ON push_devices
    FOR EACH ROW EXECUTE FUNCTION push_devices_default_provider();

ALTER TABLE push_devices
    ALTER COLUMN provider SET NOT NULL,
    ADD CONSTRAINT push_devices_provider_check
        CHECK (provider IN ('apns', 'fcm', 'unifiedpush', 'local_stream')),
    ADD CONSTRAINT push_devices_provider_platform_check
        CHECK ((provider = 'apns') = (platform = 'ios')),
    ADD CONSTRAINT push_devices_payload_key_version_check
        CHECK (payload_key_version IS NULL OR payload_key_version >= 1),
    ADD CONSTRAINT push_devices_last_delivery_result_check
        CHECK (last_delivery_result IS NULL OR last_delivery_result IN
            ('delivered', 'invalid_token', 'retry', 'rejected', 'skipped'));
