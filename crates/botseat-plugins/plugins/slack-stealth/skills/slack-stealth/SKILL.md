---
name: slack-stealth
description: >-
  Read Slack channels and threads, search messages, send messages and reactions,
  and create new-message wake routines for channels, DMs, or the whole workspace
  using your personal Slack session.
---
# Personal Slack Connector (`slack-stealth`)

All `slack-stealth` tools are Tier 3 plugin tools. Use `FindTools` with namespace `slack-stealth` to inspect schemas and `CallTool` to invoke them.

## Available Tools
- `connection_status`: Check signed-in user & workspace info (`teamId`, `teamName`, `userId`, `userName`), session health (`valid` / `expired`), watcher mode (`rtm_web_socket` / `polling`), and retrieve `subscription_account_key`.
- `channels_list`: List workspace public channels (`C...`), private channels (`G...`), group DMs (`mpim`), and direct messages (`D...`).
- `channels_me`: List channels and DMs that your personal Slack account has joined (`users.conversations`).
- `users_search`: Resolve Slack user IDs (`U...` / `W...`) across paginated workspace users by name or email.
- `conversations_history` / `conversations_replies`: Read channel, DM, or thread history (accepts `C...`/`G...`/`D...`, `#channel-name`, or `@username`).
- `conversations_search_messages`: Search messages across the workspace (supports `filter_in_channel` and `filter_users_from`).
- `conversations_add_message`: Post a message to a channel/DM or reply to a thread (disabled in read-only mode).
- `reactions_add` / `reactions_remove`: Add or remove emoji reactions (disabled in read-only mode).

## New-Message Wake Routines
To wake a Bot when new Slack messages arrive, call `connection_status` first to get `subscription_account_key`, then create an event routine with `trigger_config`:
- **By channel or DM**:
  ```json
  {
    "type": "plugin",
    "plugin": "slack-stealth",
    "accountKey": "<subscription_account_key>",
    "events": ["message.received"],
    "resourceIds": ["C0123456789", "D0987654321"]
  }
  ```
- **By sender (optional AND filter with `resourceIds`)**: add `"actors": ["U0123456789"]`.
- **Whole workspace**: set `"allMessages": true` with empty `resourceIds` and `actors`.

## Handling Expired Sessions
If any tool reports `slack_session_expired`, do NOT retry in a loop and NEVER ask the user to paste `xoxc-` or `xoxd-` tokens into chat. Tell the user their Slack session expired and direct them to Plugin Settings to reconnect via one-click Chrome import or the secret configuration form.
