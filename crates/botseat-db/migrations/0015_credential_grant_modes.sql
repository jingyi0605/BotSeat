-- Spec 010.4.1+: Extend `routine_credential_grants` to support tiered approval-free credential
-- grants (short-term interactive chat grants with explicit `expires_at`, and permanent grants
-- covering both interactive chat and unattended routines) without breaking existing rows.

ALTER TABLE routine_credential_grants
    ADD COLUMN IF NOT EXISTS allow_in_chat     BOOLEAN     NOT NULL DEFAULT TRUE,
    ADD COLUMN IF NOT EXISTS allow_in_routines BOOLEAN     NOT NULL DEFAULT TRUE,
    ADD COLUMN IF NOT EXISTS expires_at        TIMESTAMPTZ;

CREATE INDEX IF NOT EXISTS idx_routine_cred_grants_expires
    ON routine_credential_grants (expires_at)
    WHERE expires_at IS NOT NULL;
