//! Real built-in connector dispatcher powering both the `botseat-connector <plugin-key>`
//! stdio MCP binary and direct server-side built-in invocation (`P0-3`).
//!
//! ZERO fake success stubs: every tool dispatches to its real protocol client (WeChat, Feishu,
//! DingTalk, Email, WebDAV, SiYuan, HomeAssistant, CodexHost, Amap, OSM, T3 Code, and all 11
//! notification channels) or returns an explicit `connector_runtime_unavailable` /
//! `connector_config_missing` error when the underlying upstream endpoint/config is absent.

use std::collections::BTreeMap;

use botseat_core::{CoreError, DefaultEnterprisePluginPolicyHook, SpaceType};
use chrono::Utc;
use serde_json::{Value, json};
use uuid::Uuid;

use crate::connectors::catalog::find_builtin_manifest;
use crate::connectors::comm::{
    DingTalkClient, EmailConnectorClient, EmailDraftPayload, FeishuClient, WechatIlinkClient,
};
use crate::connectors::notify_shared::{
    NotificationChannelKind, build_notification_channel_request, deliver_outbound_notification,
};
use crate::connectors::productivity::{
    AmapClient, CodexHostClient, HomeAssistantClient, OsmClient, SiYuanClient, T3CodeClient,
    WebDavClient,
};
use crate::host_gate::{DiscoveredMcpTool, McpToolAnnotations};
use crate::notifications::{NotificationCategory, PluginNotificationDeliveryInput};

/// Read a string value from `values`, `secrets`, or process `env`.
fn get_cfg(values: &Value, secrets: &Value, key: &str) -> Option<String> {
    values
        .get(key)
        .or_else(|| secrets.get(key))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .or_else(|| {
            std::env::var(key)
                .ok()
                .map(|s| s.trim().to_owned())
                .filter(|s| !s.is_empty())
        })
}

fn missing_cfg(plugin_key: &str, field: &str) -> CoreError {
    CoreError::unavailable(
        "connector_runtime_unavailable",
        format!(
            "Built-in connector '{plugin_key}' is missing required runtime configuration '{field}'"
        ),
    )
}

/// Return the declared `DiscoveredMcpTool` list for a built-in connector key.
pub fn builtin_connector_tools(plugin_key: &str) -> Result<Vec<DiscoveredMcpTool>, CoreError> {
    let manifest = find_builtin_manifest(plugin_key).ok_or_else(|| {
        CoreError::not_found(
            "connector_not_found",
            format!("Unknown built-in connector '{plugin_key}'"),
        )
    })?;
    let Some(conn) = manifest.connections.first() else {
        return Ok(Vec::new());
    };
    Ok(conn
        .tools
        .iter()
        .map(|t| DiscoveredMcpTool {
            name: t.name.clone(),
            description: t.description.clone(),
            input_schema: t.input_schema.clone(),
            risk: Some(t.risk),
            annotations: Some(McpToolAnnotations {
                read_only_hint: t.read_only_hint,
                ..Default::default()
            }),
            meta: if t.host_only {
                Some(json!({"hostOnly": true}))
            } else {
                None
            },
        })
        .collect())
}

/// Dispatch a real tool call for a built-in connector using configured `values` & decrypted `secrets`.
pub async fn dispatch_builtin_connector_tool(
    plugin_key: &str,
    tool_name: &str,
    args: &Value,
    values: &Value,
    secrets: &Value,
) -> Result<Value, CoreError> {
    // 1. All 11 outbound notification channels
    if let Some(kind) = NotificationChannelKind::from_plugin_key(plugin_key) {
        if tool_name != "deliver_notification" {
            return Err(CoreError::not_found(
                "plugin_tool_not_found",
                format!("Notification connector '{plugin_key}' does not implement '{tool_name}'"),
            ));
        }
        let input = PluginNotificationDeliveryInput {
            delivery_id: args
                .get("deliveryId")
                .and_then(Value::as_str)
                .and_then(|s| Uuid::parse_str(s).ok())
                .unwrap_or_else(Uuid::new_v4),
            category: args
                .get("category")
                .and_then(|v| serde_json::from_value(v.clone()).ok())
                .unwrap_or(NotificationCategory::Action),
            title: args
                .get("title")
                .and_then(Value::as_str)
                .unwrap_or("BotSeat Notification")
                .to_owned(),
            body: botseat_core::chat::render_plain_fallback(
                args.get("body").and_then(Value::as_str).unwrap_or(""),
            ),
            occurred_at: Utc::now(),
        };
        let req = build_notification_channel_request(kind, values, secrets, true, input)?;
        let outcome = deliver_outbound_notification(&req).await?;
        return Ok(serde_json::to_value(outcome).unwrap_or_else(|_| json!({})));
    }

    match plugin_key {
        "wechat" => {
            let base = get_cfg(values, secrets, "WECHAT_ILINK_BASE_URL")
                .ok_or_else(|| missing_cfg(plugin_key, "WECHAT_ILINK_BASE_URL"))?;
            let token = get_cfg(values, secrets, "WECHAT_BOT_TOKEN");
            let client =
                if base.starts_with("http://127.0.0.1") || base.starts_with("http://localhost") {
                    WechatIlinkClient::for_simulator(base, token)?
                } else {
                    WechatIlinkClient::production(&base, token)?
                };
            match tool_name {
                "device_link_start" => client.start_qr_link().await,
                "poll_messages" => {
                    let cursor = args.get("cursor").and_then(Value::as_str);
                    client.poll_updates(cursor).await
                }
                "deliver_message" => {
                    let peer_id = args.get("peerId").and_then(Value::as_str).unwrap_or("");
                    let raw_text = args.get("text").and_then(Value::as_str).unwrap_or("");
                    let text = botseat_core::chat::render_plain_fallback(raw_text);
                    let ids = client.send_text_chunks(peer_id, &text).await?;
                    Ok(json!({ "messageIds": ids }))
                }
                _ => Err(CoreError::not_found(
                    "plugin_tool_not_found",
                    format!("WeChat connector tool '{tool_name}' is not supported"),
                )),
            }
        }
        "feishu-bot" => {
            let api_base = get_cfg(values, secrets, "FEISHU_API_BASE")
                .unwrap_or_else(|| "https://open.feishu.cn".to_owned());
            let app_id = get_cfg(values, secrets, "FEISHU_APP_ID")
                .ok_or_else(|| missing_cfg(plugin_key, "FEISHU_APP_ID"))?;
            let app_secret = get_cfg(values, secrets, "FEISHU_APP_SECRET")
                .ok_or_else(|| missing_cfg(plugin_key, "FEISHU_APP_SECRET"))?;
            let client = FeishuClient::new(api_base, app_id, app_secret)?;
            match tool_name {
                "deliver_message" => {
                    let open_id = args
                        .get("peerId")
                        .or_else(|| args.get("openId"))
                        .and_then(Value::as_str)
                        .ok_or_else(|| CoreError::validation("invalid_args", "peerId required"))?;
                    let raw_text = args.get("text").and_then(Value::as_str).unwrap_or("");
                    let text = botseat_core::chat::render_plain_fallback(raw_text);
                    let msg_id = client.send_direct_message(open_id, &text).await?;
                    Ok(json!({ "messageId": msg_id }))
                }
                "connection_status" => {
                    Ok(json!({ "status": "configured", "appId": client.app_id }))
                }
                _ => Err(CoreError::not_found(
                    "plugin_tool_not_found",
                    format!("Feishu connector tool '{tool_name}' is not supported"),
                )),
            }
        }
        "dingtalk-bot" => {
            let api_base = get_cfg(values, secrets, "DINGTALK_API_BASE")
                .unwrap_or_else(|| "https://api.dingtalk.com".to_owned());
            let cid = get_cfg(values, secrets, "DINGTALK_CLIENT_ID")
                .ok_or_else(|| missing_cfg(plugin_key, "DINGTALK_CLIENT_ID"))?;
            let csec = get_cfg(values, secrets, "DINGTALK_CLIENT_SECRET")
                .ok_or_else(|| missing_cfg(plugin_key, "DINGTALK_CLIENT_SECRET"))?;
            let client = DingTalkClient::new(api_base, cid, csec)?;
            match tool_name {
                "deliver_message" => {
                    let conv_id = args
                        .get("peerId")
                        .or_else(|| args.get("conversationId"))
                        .and_then(Value::as_str)
                        .ok_or_else(|| CoreError::validation("invalid_args", "peerId required"))?;
                    let raw_text = args.get("text").and_then(Value::as_str).unwrap_or("");
                    let text = botseat_core::chat::render_plain_fallback(raw_text);
                    let key = client.send_stream_reply(conv_id, &text).await?;
                    Ok(json!({ "messageId": key }))
                }
                "connection_status" => {
                    Ok(json!({ "status": "configured", "clientId": client.client_id }))
                }
                _ => Err(CoreError::not_found(
                    "plugin_tool_not_found",
                    format!("DingTalk connector tool '{tool_name}' is not supported"),
                )),
            }
        }
        "email" => dispatch_email_connector_tool(tool_name, args, values, secrets).await,
        "webdav-nas" => {
            let base = get_cfg(values, secrets, "WEBDAV_BASE_URL")
                .ok_or_else(|| missing_cfg(plugin_key, "WEBDAV_BASE_URL"))?;
            let user = get_cfg(values, secrets, "WEBDAV_USERNAME").unwrap_or_default();
            let pass = get_cfg(values, secrets, "WEBDAV_PASSWORD").unwrap_or_default();
            let root = get_cfg(values, secrets, "WEBDAV_ROOT_PATH");
            let client = WebDavClient::new_with_root(&base, user, pass, root.as_deref())?;
            let path = args.get("path").and_then(Value::as_str).unwrap_or("");
            match tool_name {
                "webdav_list" => Ok(json!({ "xml": client.propfind(path).await? })),
                "webdav_read" => {
                    let bytes = client.get_file(path).await?;
                    Ok(json!({ "content": String::from_utf8_lossy(&bytes).to_string() }))
                }
                "webdav_upload" => {
                    let data = args
                        .get("content")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .as_bytes()
                        .to_vec();
                    client.put_file(path, data).await?;
                    Ok(json!({ "uploaded": true, "path": path }))
                }
                "webdav_mkdir" => {
                    client.mkcol(path).await?;
                    Ok(json!({ "created": true, "path": path }))
                }
                "webdav_move" => {
                    let dst = args
                        .get("destination")
                        .or_else(|| args.get("destinationPath"))
                        .and_then(Value::as_str)
                        .ok_or_else(|| {
                            CoreError::validation("invalid_args", "destination required")
                        })?;
                    let overwrite = args
                        .get("overwrite")
                        .and_then(Value::as_bool)
                        .unwrap_or(true);
                    client.move_item(path, dst, overwrite).await?;
                    Ok(json!({ "moved": true, "from": path, "to": dst }))
                }
                "webdav_delete" => {
                    client.delete_item(path).await?;
                    Ok(json!({ "deleted": true, "path": path }))
                }
                _ => Err(CoreError::not_found("plugin_tool_not_found", tool_name)),
            }
        }
        "siyuan" => {
            let base = get_cfg(values, secrets, "SIYUAN_BASE_URL")
                .ok_or_else(|| missing_cfg(plugin_key, "SIYUAN_BASE_URL"))?;
            let token = get_cfg(values, secrets, "SIYUAN_API_TOKEN")
                .ok_or_else(|| missing_cfg(plugin_key, "SIYUAN_API_TOKEN"))?;
            let client = SiYuanClient::new(&base, token)?;
            match tool_name {
                "list_notebooks" => client.list_notebooks().await,
                "sql_query" => {
                    let stmt = args
                        .get("stmt")
                        .or_else(|| args.get("sql"))
                        .and_then(Value::as_str)
                        .ok_or_else(|| CoreError::validation("invalid_args", "stmt required"))?;
                    client.query_sql(stmt).await
                }
                _ => Err(CoreError::not_found("plugin_tool_not_found", tool_name)),
            }
        }
        "home-assistant" => {
            let base = get_cfg(values, secrets, "HA_BASE_URL")
                .ok_or_else(|| missing_cfg(plugin_key, "HA_BASE_URL"))?;
            let token = get_cfg(values, secrets, "HA_ACCESS_TOKEN")
                .ok_or_else(|| missing_cfg(plugin_key, "HA_ACCESS_TOKEN"))?;
            let client = HomeAssistantClient::new(&base, token)?;
            match tool_name {
                "list_entities" => client.list_states().await,
                "call_service" => {
                    let domain = args
                        .get("domain")
                        .and_then(Value::as_str)
                        .ok_or_else(|| CoreError::validation("invalid_args", "domain required"))?;
                    let service = args
                        .get("service")
                        .and_then(Value::as_str)
                        .ok_or_else(|| CoreError::validation("invalid_args", "service required"))?;
                    let payload = args.get("data").cloned().unwrap_or_else(|| json!({}));
                    client.call_service(domain, service, payload).await
                }
                _ => Err(CoreError::not_found("plugin_tool_not_found", tool_name)),
            }
        }
        "codex-host" => {
            let base = get_cfg(values, secrets, "CODEXHOST_BASE_URL")
                .ok_or_else(|| missing_cfg(plugin_key, "CODEXHOST_BASE_URL"))?;
            let token = get_cfg(values, secrets, "CODEXHOST_CLIENT_TOKEN")
                .ok_or_else(|| missing_cfg(plugin_key, "CODEXHOST_CLIENT_TOKEN"))?;
            let client = CodexHostClient::new(&base, token)?;
            match tool_name {
                "_host_work_sessions" | "list_threads" => client.list_work_sessions().await,
                _ => Err(CoreError::unavailable(
                    "connector_runtime_unavailable",
                    format!("CodexHost tool '{tool_name}' requires live CodexHost RPC endpoint"),
                )),
            }
        }
        "amap" => {
            let base = get_cfg(values, secrets, "AMAP_API_BASE")
                .unwrap_or_else(|| "https://restapi.amap.com".to_owned());
            let key = get_cfg(values, secrets, "AMAP_API_KEY")
                .ok_or_else(|| missing_cfg(plugin_key, "AMAP_API_KEY"))?;
            let accepted = values
                .get("acceptAmapTerms")
                .and_then(|v| {
                    v.as_bool().or_else(|| {
                        v.as_str().map(|s| {
                            matches!(s.trim().to_ascii_lowercase().as_str(), "1" | "true" | "yes")
                        })
                    })
                })
                .or_else(|| {
                    std::env::var("acceptAmapTerms").ok().map(|v| {
                        matches!(v.trim().to_ascii_lowercase().as_str(), "1" | "true" | "yes")
                    })
                })
                .unwrap_or(false);
            let client = AmapClient::new(base, key, accepted)?;
            match tool_name {
                "search_places" => {
                    let kw = args
                        .get("keywords")
                        .or_else(|| args.get("query"))
                        .and_then(Value::as_str)
                        .ok_or_else(|| {
                            CoreError::validation("invalid_args", "keywords required")
                        })?;
                    client.search_places(kw).await
                }
                _ => Err(CoreError::not_found("plugin_tool_not_found", tool_name)),
            }
        }
        "openstreetmap" => {
            let base = get_cfg(values, secrets, "OSM_NOMINATIM_BASE")
                .unwrap_or_else(|| "https://nominatim.openstreetmap.org".to_owned());
            let client = OsmClient::new(base)?;
            match tool_name {
                "search_places" => {
                    let q = args
                        .get("query")
                        .and_then(Value::as_str)
                        .ok_or_else(|| CoreError::validation("invalid_args", "query required"))?;
                    client.search_places(q).await
                }
                _ => Err(CoreError::not_found("plugin_tool_not_found", tool_name)),
            }
        }
        "t3-code" => {
            let base = get_cfg(values, secrets, "T3_CODE_BASE_URL")
                .ok_or_else(|| missing_cfg(plugin_key, "T3_CODE_BASE_URL"))?;
            let token = get_cfg(values, secrets, "T3_CODE_ACCESS_TOKEN")
                .ok_or_else(|| missing_cfg(plugin_key, "T3_CODE_ACCESS_TOKEN"))?;
            let client = T3CodeClient::new(&base, token)?;
            let visible = client.discover_bot_visible_tools().await?;
            let hook = DefaultEnterprisePluginPolicyHook::new();
            client
                .invoke_tool(
                    &hook,
                    SpaceType::Personal,
                    None,
                    "local-owner",
                    &visible,
                    tool_name,
                    args.clone(),
                )
                .await
        }
        other => Err(CoreError::unavailable(
            "connector_runtime_unavailable",
            format!(
                "No native connector runtime available for '{other}' (configure MCP URL or stdio runtime)"
            ),
        )),
    }
}

/// Dispatch native IMAP/SMTP email tools (with HTTP gateway fallback when `SMTP_GATEWAY_URL` is set).
async fn dispatch_email_connector_tool(
    tool_name: &str,
    args: &Value,
    values: &Value,
    secrets: &Value,
) -> Result<Value, CoreError> {
    use crate::connectors::email::{
        MailCursor, Mailbox, ReviewedSendInput, SearchMailInput, load_settings,
    };

    let http_gateway = get_cfg(values, secrets, "SMTP_GATEWAY_URL")
        .or_else(|| get_cfg(values, secrets, "SMTP_SERVER"))
        .filter(|s| s.starts_with("http://") || s.starts_with("https://"));

    if let Some(ref gw_url) = http_gateway
        && matches!(tool_name, "send_reviewed_email" | "create_draft")
    {
        let addr = get_cfg(values, secrets, "EMAIL_ADDRESS")
            .ok_or_else(|| missing_cfg("email", "EMAIL_ADDRESS"))?;
        let owners = get_cfg(values, secrets, "OWNER_ADDRESSES")
            .map(|s| {
                s.split(',')
                    .map(|x| x.trim().to_owned())
                    .filter(|x| !x.is_empty())
                    .collect()
            })
            .unwrap_or_default();
        let client = EmailConnectorClient::new(addr, owners, Some(gw_url.clone()))?;
        return match tool_name {
            "send_reviewed_email" => {
                let action = args.get("action").and_then(Value::as_str).unwrap_or("send");
                let draft: EmailDraftPayload = serde_json::from_value(
                    args.get("draft").cloned().unwrap_or_else(|| args.clone()),
                )
                .map_err(|e| CoreError::validation("invalid_draft", e.to_string()))?;
                if action == "verify" {
                    client.verify_draft_route(&draft)?;
                    return Ok(json!({
                        "identity": client.account_address,
                        "sendingAddresses": [client.account_address],
                    }));
                }
                let call_id = args
                    .get("callId")
                    .and_then(Value::as_str)
                    .unwrap_or("email-send");
                let sent = client.send_reviewed_email(call_id, &draft).await?;
                Ok(serde_json::to_value(sent).unwrap_or_else(|_| json!({})))
            }
            "create_draft" => {
                let draft_url =
                    get_cfg(values, secrets, "IMAP_DRAFT_URL").unwrap_or_else(|| gw_url.clone());
                let http = reqwest::Client::builder()
                    .timeout(std::time::Duration::from_secs(15))
                    .build()
                    .map_err(|e| CoreError::unavailable("email_client_init", e.to_string()))?;
                let resp = http
                    .post(&draft_url)
                    .json(&json!({"action": "create_draft", "args": args}))
                    .send()
                    .await
                    .map_err(|e| CoreError::unavailable("email_draft_failed", e.to_string()))?;
                if !resp.status().is_success() {
                    return Err(CoreError::unavailable(
                        "email_draft_failed",
                        format!("Mailbox draft endpoint returned {}", resp.status()),
                    ));
                }
                let msg = EmailConnectorClient::maybe_append_draft_reminder(
                    "create_draft",
                    "Draft saved in mailbox",
                );
                Ok(json!({ "content": msg }))
            }
            _ => unreachable!(),
        };
    }

    let settings = load_settings(|k| get_cfg(values, secrets, k)).await?;
    let attachments_dir =
        get_cfg(values, secrets, "EMAIL_ATTACHMENTS_DIR").map(std::path::PathBuf::from);
    let mailbox = Mailbox::new(settings, attachments_dir);

    match tool_name {
        "verify_connection" => {
            mailbox.verify().await?;
            Ok(json!({
                "connected": true,
                "address": mailbox.settings().address,
                "detectedBy": mailbox.settings().detected_by,
            }))
        }
        "ListEmailInboxes" | "list_inboxes" => {
            let pid = get_cfg(values, secrets, "BOTSEAT_PLUGIN_ACCOUNT_ID");
            let text = mailbox.list_inboxes(pid.as_deref());
            Ok(json!({
                "content": text,
                "inboxes": [{
                    "address": mailbox.settings().address,
                    "detectedBy": mailbox.settings().detected_by,
                }]
            }))
        }
        "SearchEmailThreads" | "search_mail" => {
            let input: SearchMailInput = serde_json::from_value(args.clone())
                .map_err(|e| CoreError::validation("invalid_args", e.to_string()))?;
            let text = mailbox.search(&input).await?;
            Ok(json!({ "content": text }))
        }
        "ReadEmailThread" | "read_mail" => {
            let thread_id = args
                .get("thread_id")
                .or_else(|| args.get("threadId"))
                .or_else(|| args.get("message_id"))
                .or_else(|| args.get("messageId"))
                .and_then(Value::as_str)
                .ok_or_else(|| CoreError::validation("invalid_args", "thread_id required"))?;
            let max_messages = args
                .get("max_messages")
                .or_else(|| args.get("maxMessages"))
                .and_then(Value::as_u64)
                .map(|v| v as usize);
            let body_max_chars = args
                .get("body_max_chars")
                .or_else(|| args.get("bodyMaxChars"))
                .and_then(Value::as_u64)
                .map(|v| v as usize);
            let text = mailbox
                .read_thread(thread_id, max_messages, body_max_chars)
                .await?;
            Ok(json!({ "content": text }))
        }
        "ReadEmailAttachment" | "read_attachment" => {
            let att_id = args
                .get("attachment_id")
                .or_else(|| args.get("attachmentId"))
                .and_then(Value::as_str)
                .ok_or_else(|| CoreError::validation("invalid_args", "attachment_id required"))?;
            let text = mailbox.read_attachment(att_id).await?;
            Ok(json!({ "content": text }))
        }
        "create_draft" => {
            let to: Vec<String> = args
                .get("to")
                .and_then(Value::as_array)
                .map(|a| {
                    a.iter()
                        .filter_map(|v| v.as_str().map(str::to_owned))
                        .collect()
                })
                .unwrap_or_default();
            let cc: Vec<String> = args
                .get("cc")
                .and_then(Value::as_array)
                .map(|a| {
                    a.iter()
                        .filter_map(|v| v.as_str().map(str::to_owned))
                        .collect()
                })
                .unwrap_or_default();
            let subject = args.get("subject").and_then(Value::as_str).unwrap_or("");
            let body = args.get("body").and_then(Value::as_str).unwrap_or("");
            let html = args
                .get("html")
                .or_else(|| args.get("htmlBody"))
                .and_then(Value::as_str);
            let text = mailbox.create_draft(&to, &cc, subject, body, html).await?;
            Ok(json!({ "content": text }))
        }
        "send_reviewed_email" => {
            let action = args.get("action").and_then(Value::as_str).unwrap_or("send");
            let draft: EmailDraftPayload =
                serde_json::from_value(args.get("draft").cloned().unwrap_or_else(|| args.clone()))
                    .map_err(|e| CoreError::validation("invalid_draft", e.to_string()))?;
            if action == "verify" {
                return mailbox
                    .verify_draft(
                        &draft.from,
                        draft.reply_to_message_id.as_deref(),
                        draft.forward_message_id.as_deref(),
                    )
                    .await;
            }
            // Always verify sender identity right before sending.
            mailbox
                .verify_draft(
                    &draft.from,
                    draft.reply_to_message_id.as_deref(),
                    draft.forward_message_id.as_deref(),
                )
                .await?;
            let sent = mailbox
                .send(&ReviewedSendInput {
                    to: draft.to,
                    cc: draft.cc,
                    subject: draft.subject,
                    text: draft.body,
                    html: draft.html,
                    in_reply_to: draft.reply_to_message_id,
                    forward_message_id: draft.forward_message_id,
                    attachments: draft.attachments,
                })
                .await?;
            Ok(serde_json::to_value(sent).unwrap_or_else(|_| json!({})))
        }
        "poll_new_mail" => {
            let cursor: Option<MailCursor> = args.get("cursor").and_then(|v| {
                if v.is_null() {
                    None
                } else if let Some(s) = v.as_str() {
                    serde_json::from_str::<MailCursor>(s).ok()
                } else {
                    serde_json::from_value::<MailCursor>(v.clone()).ok()
                }
            });
            let result = mailbox.poll(cursor.as_ref()).await?;
            Ok(json!({
                "events": result.events,
                "cursor": result.cursor,
                "nextCursor": result.cursor,
            }))
        }
        _ => Err(CoreError::not_found(
            "plugin_tool_not_found",
            format!("Email connector tool '{tool_name}' is not supported"),
        )),
    }
}

/// Build an environment map from `values` & `secrets` for spawning `botseat-connector <plugin-key>`.
pub fn build_connector_env_map(values: &Value, secrets: &Value) -> BTreeMap<String, String> {
    let mut env = BTreeMap::new();
    for src in [values, secrets] {
        if let Some(obj) = src.as_object() {
            for (k, v) in obj {
                match v {
                    Value::String(s) if !s.is_empty() => {
                        env.insert(k.clone(), s.clone());
                    }
                    Value::Bool(b) => {
                        env.insert(k.clone(), b.to_string());
                    }
                    Value::Number(n) => {
                        env.insert(k.clone(), n.to_string());
                    }
                    _ => {}
                }
            }
        }
    }
    env
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{Arc, Mutex};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    async fn spawn_capture_server(
        response_body: &'static str,
    ) -> (String, Arc<Mutex<Vec<String>>>) {
        let captured = Arc::new(Mutex::new(Vec::<String>::new()));
        let state = Arc::clone(&captured);
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            while let Ok((mut stream, _)) = listener.accept().await {
                let state = Arc::clone(&state);
                tokio::spawn(async move {
                    let mut buf = vec![0u8; 16_384];
                    if let Ok(n) = stream.read(&mut buf).await {
                        let req_text = String::from_utf8_lossy(&buf[..n]).into_owned();
                        state.lock().unwrap().push(req_text);
                    }
                    let resp = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                        response_body.len(),
                        response_body
                    );
                    let _ = stream.write_all(resp.as_bytes()).await;
                    let _ = stream.shutdown().await;
                });
            }
        });
        (format!("http://{addr}"), captured)
    }

    #[tokio::test]
    async fn dispatcher_degrades_rich_blocks_before_wechat_and_notification_delivery() {
        let rich = "周报如下：\n```chart\n{\"type\":\"hbar\",\"title\":\"内存\",\"unit\":\"GB\",\"data\":[{\"label\":\"Mac Studio\",\"value\":192}]}\n```\n```datatable\n{\"columns\":[{\"key\":\"k\",\"label\":\"项\"},{\"key\":\"v\",\"label\":\"值\"}],\"rows\":[{\"k\":\"进度\",\"v\":\"92%\"}]}\n```\n```html-preview\n<div>demo</div>\n```";

        // 1. WeChat deliver_message
        let (wx_url, wx_captured) = spawn_capture_server(r#"{"message_id":"wx-1"}"#).await;
        let _ = dispatch_builtin_connector_tool(
            "wechat",
            "deliver_message",
            &json!({ "peerId": "user-1", "text": rich }),
            &json!({ "WECHAT_ILINK_BASE_URL": wx_url }),
            &json!({ "WECHAT_BOT_TOKEN": "tok-1" }),
        )
        .await
        .expect("wechat deliver_message should succeed");
        let wx_reqs = wx_captured.lock().unwrap().join("\n");
        assert!(wx_reqs.contains("Mac Studio：192 GB"), "got: {wx_reqs}");
        assert!(wx_reqs.contains("| 项 | 值 |"), "got: {wx_reqs}");
        assert!(wx_reqs.contains("[HTML 内容，请在 BotSeat 中查看]"));
        assert!(!wx_reqs.contains("```chart"));
        assert!(!wx_reqs.contains("```datatable"));
        assert!(!wx_reqs.contains("```html-preview"));

        // 2. Feishu deliver_message
        let (fs_url, fs_captured) =
            spawn_capture_server(r#"{"code":0,"data":{"message_id":"om_1"}}"#).await;
        let _ = dispatch_builtin_connector_tool(
            "feishu-bot",
            "deliver_message",
            &json!({ "peerId": "ou_1", "text": rich }),
            &json!({ "FEISHU_API_BASE": fs_url, "FEISHU_APP_ID": "cli_1" }),
            &json!({ "FEISHU_APP_SECRET": "sec-1" }),
        )
        .await
        .expect("feishu deliver_message should succeed");
        let fs_reqs = fs_captured.lock().unwrap().join("\n");
        assert!(fs_reqs.contains("Mac Studio：192 GB"), "got: {fs_reqs}");
        assert!(!fs_reqs.contains("```chart"));

        // 3. DingTalk deliver_message
        let (dt_url, dt_captured) = spawn_capture_server(r#"{"processQueryKey":"dt_1"}"#).await;
        let _ = dispatch_builtin_connector_tool(
            "dingtalk-bot",
            "deliver_message",
            &json!({ "peerId": "conv_1", "text": rich }),
            &json!({ "DINGTALK_API_BASE": dt_url, "DINGTALK_CLIENT_ID": "dt_app" }),
            &json!({ "DINGTALK_CLIENT_SECRET": "sec-2" }),
        )
        .await
        .expect("dingtalk deliver_message should succeed");
        let dt_reqs = dt_captured.lock().unwrap().join("\n");
        assert!(dt_reqs.contains("Mac Studio：192 GB"), "got: {dt_reqs}");
        assert!(!dt_reqs.contains("```chart"));

        // 4. Notification deliver_notification: prove degrade runs BEFORE 600-char DingTalk truncation
        // Raw JSON chart has >700 chars of whitespace padding before the actual value; if truncated
        // first, the closing fence and data would be destroyed instead of rendering clean plain text.
        let padded_chart = format!(
            "```chart\n{{{}\"type\":\"hbar\",\"title\":\"内存\",\"unit\":\"GB\",\"data\":[{{\"label\":\"Mac Studio\",\"value\":192}}]}}\n```",
            " ".repeat(700)
        );
        let (ding_notify_url, ding_notify_captured) =
            spawn_capture_server(r#"{"errcode":0,"errmsg":"ok"}"#).await;
        let _ = dispatch_builtin_connector_tool(
            "dingtalk-notify",
            "deliver_notification",
            &json!({ "title": "Report", "body": padded_chart }),
            &json!({}),
            &json!({ "DINGTALK_WEBHOOK_URL": ding_notify_url, "DINGTALK_WEBHOOK_SECRET": "sec-dt-1" }),
        )
        .await
        .expect("dingtalk-notify deliver_notification should succeed");
        let dn_reqs = ding_notify_captured.lock().unwrap().join("\n");
        assert!(dn_reqs.contains("Mac Studio：192 GB"), "got: {dn_reqs}");
        assert!(!dn_reqs.contains("```chart"));
    }
}
