---
name: whatsapp-setup
description: Diagnose WhatsApp sync and archive coverage, guide QR linking in account settings, restore disconnected sessions, or unlink an account.
---

# WhatsApp Setup and Recovery

Always run diagnostics against the target WhatsApp account's tools. On the bot computer, every BotSeat WhatsApp account maintains an isolated linked-device session and local archive. Seeing the plugin's MCP tools online only confirms connector transport is up, not that a phone is paired—always begin with `connection_status`.

## Pairing a Device via Account Settings

Guide the user to open the target account under BotSeat plugin settings and select **Connect / Start QR pairing**. That settings panel displays the live QR code, rotates it automatically, and provides **Cancel** and **Refresh QR** controls. On the handset, navigate to **WhatsApp → Linked devices → Link a device** (scanning from the profile QR screen will not pair a device) and keep WhatsApp open until approval and initial sync finish.

BotSeat owns the entire pairing flow:
- Never invoke hidden lifecycle tools, emit QR codes inside chat, prompt for a phone number or pairing code, install an external WhatsApp client, or inspect private session files.
- Starting a fresh pairing attempt cancels the prior pending approval. Each attempt runs on a fixed ten-minute expiration timer; a momentarily blank QR area usually indicates startup or code rotation. Verify readiness through `connection_status` rather than assuming saved credentials mean the session is live.
- If the handset displays **"Check your connection"**, review public status fields (`pairing_running`, `connection_state`, `pairing.requires_rescan`, `qr_secret_rotated`). Fresh codes appear automatically in settings, and a quick phone error by itself does not prove a network outage or passkey block. When the phone reports it cannot link devices right now, have the user cancel pairing in settings, respect any cooldown shown by WhatsApp, and wait until they confirm linking is available again before retrying.
- Passkey-protected device linking is not supported upstream. Report that limitation clearly so the user can review their Linked devices settings rather than cycling QR codes repeatedly.

Once the phone approves the link, BotSeat waits for both the send delegate and background sync to become ready, while older history may continue arriving afterward. Confirm health via `connection_status` and a known thread without asserting the archive is exhaustive. Avoid disrupting healthy sessions during routine updates or restart checks.

## Sync Recovery and Archive Diagnostics

- **Logged out or unauthenticated (`logged_out`):** Have the user re-link the account in BotSeat settings; devices revoked on the phone must be paired anew.
- **Authenticated but stopped or offline:** Review `connection_status` and call `restart_sync` when recovery is requested. Wait for startup to finish before attempting sends—send tools explicitly state when no attempt was made due to sync not being ready.
- **Verifying real health:** An active worker process and recent timestamp alone do not guarantee an up-to-date or complete store. Examine `local_health`, source metadata on query results, and `history_coverage`. When another process holds the store lock, a local doctor reporting `connected: false` does not by itself mean background sync has stopped.
- **Storage limits:** If sync pauses or warns about capacity, explain both the configured message cap and the 512 MB database ceiling. Never purge retained history automatically to unblock sync; an admin may adjust the configured message cap under account settings if that threshold was reached.
- **Fetching older history:** On an explicit backfill request, first check `history_coverage` and resolve the target chat. Call `backfill_history` to pull a bounded batch from the primary phone (this briefly pauses and restarts live sync). Begin with a single call requesting 50 messages. Because the handset must be online and still hold those messages, a timeout or empty batch does not prove messages were deleted—do not loop backfill calls endlessly.

## Disconnecting vs. Removing an Account

When the user explicitly asks to remove WhatsApp, direct them to delete the account from BotSeat's plugin settings page. Removal halts the connector and erases BotSeat's managed private session and local message archive, whereas **Disconnect** retains that state for later reconnection. The user may also revoke the companion device from **WhatsApp → Linked devices** on their phone. Deleting BotSeat's local data leaves the primary WhatsApp account and handset history untouched, and any attachments already exported into `WHATSAPP_MEDIA_ROOT` (default `/data/plugin-media`) remain on disk.
