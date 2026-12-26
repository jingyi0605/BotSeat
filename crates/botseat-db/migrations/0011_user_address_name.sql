-- Preferred form of address: how bots should call the user (falls back to `display_name`).
ALTER TABLE users
    ADD COLUMN IF NOT EXISTS address_name TEXT;
