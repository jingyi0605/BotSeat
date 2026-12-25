---
name: 1password
description: Sign in to websites with the user's saved 1Password logins and one-time codes. Use whenever a site asks for a username, password, or verification code.
---

# 1Password

Use BotSeat's controlled credential tools rather than running raw Shell commands with secrets:

1. Call `ListCredentials` (passing the live website `site` or `query`) or `1password:search_1password_items` to list matching Login metadata (`connectionId`, `vaultId`, `itemId`, `title`, `uris`). Never guess when multiple items match; let the user choose.
2. Before reading `username`, `password`, or `totp`, call `RequestCredentialReadApproval` (or `1password:request_1password_read_approval`) with `connectionId`, `vaultId`, `itemId`, `itemTitle`, `targetHostname`, and requested `fields`.
3. Once approved by the owner, call `ReadCredential` (or `1password:read_1password_credential`). It decrypts/reads the approved field through the official 1Password CLI (`OP_SERVICE_ACCOUNT_TOKEN`) or 1Password Connect and returns ONLY an opaque `browserReference` (`$BOTSEAT_CREDENTIAL_...`) without exposing plaintext to chat or model context.
4. Pass that exact `browserReference` string verbatim to `browser_type.text` or `browser_fill_form.fields[].value`. Never pass credential references to `browser_run_code` or `Shell`.
5. Use `GetCredentialProviderStatus` to check whether 1Password or Bitwarden is connected and how many saved logins are available.

1Password limits a service account to 1,000 reads per hour, and Individual or Families accounts to 1,000 requests per day across all service accounts, so read items only when needed rather than repeatedly listing the vault.
