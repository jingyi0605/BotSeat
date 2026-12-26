-- User profile avatar: content-addressed asset reference stored on the owner's `users` row.
ALTER TABLE users
    ADD COLUMN IF NOT EXISTS avatar_sha256 TEXT,
    ADD COLUMN IF NOT EXISTS avatar_mime_type TEXT;
