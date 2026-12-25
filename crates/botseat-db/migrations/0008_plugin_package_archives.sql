-- Spec 010.6: Persist sanitized plugin package ZIP archives on drafts and installations
-- (including `previous_package_archive` for lossless rollback) so non-manifest assets
-- (connector scripts, SKILL.md files, locales, icons) survive editing, materialization
-- (`${PLUGIN_ROOT}`), rollback, and credential-free export.

ALTER TABLE plugin_drafts
    ADD COLUMN IF NOT EXISTS package_archive BYTEA;

ALTER TABLE plugin_installations
    ADD COLUMN IF NOT EXISTS package_archive BYTEA,
    ADD COLUMN IF NOT EXISTS previous_package_archive BYTEA;
