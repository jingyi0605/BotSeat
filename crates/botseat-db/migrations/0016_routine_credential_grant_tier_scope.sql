-- Spec 010.4.1+: Isolate temporary chat-only grants (`allow_in_routines = false`) from permanent
-- routine grants (`allow_in_routines = true`) by including `allow_in_routines` in the unique scope.

ALTER TABLE routine_credential_grants
    DROP CONSTRAINT IF EXISTS uq_routine_cred_grant_scope,
    ADD CONSTRAINT uq_routine_cred_grant_scope
        UNIQUE (owner_user_id, bot_id, connection_id, item_id, vault_id, target_hostname, allow_in_routines);
