---
name: 1password
description: Look up saved 1Password credentials and TOTP codes to authenticate on websites whenever a page prompts for login fields or verification codes.
---

# 1Password

Always authenticate through BotSeat's managed credential tools instead of touching secrets via raw Shell commands:

1. Search saved logins via `ListCredentials` (with `site` or `query` for the active page) or `1password:search_1password_items` to retrieve item metadata (`connectionId`, `vaultId`, `itemId`, `title`, `uris`). If more than one entry matches, ask the user to pick rather than guessing.
2. Before accessing `username`, `password`, or `totp`, submit an approval request through `RequestCredentialReadApproval` (or `1password:request_1password_read_approval`) passing `connectionId`, `vaultId`, `itemId`, `itemTitle`, `targetHostname`, and the required `fields`.
3. After the owner grants approval, invoke `ReadCredential` (or `1password:read_1password_credential`). This retrieves the approved field through 1Password Connect or the 1Password CLI (`OP_SERVICE_ACCOUNT_TOKEN`) and yields only an opaque `browserReference` token (`$BOTSEAT_CREDENTIAL_...`)—plaintext secrets are never exposed to chat or model context.
4. Pass that `browserReference` value unchanged into `browser_fill_form.fields[].value` or `browser_type.text`. Never hand credential references to `browser_run_code` or `Shell`.
5. Call `GetCredentialProviderStatus` to inspect whether 1Password or Bitwarden is linked and see how many logins are available.

Keep vault queries lean rather than polling repeatedly: 1Password allows up to 1,000 hourly reads per service account, while Individual and Families plans share a 1,000-request daily ceiling across every service account.
