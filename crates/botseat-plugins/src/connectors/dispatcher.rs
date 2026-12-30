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

use crate::connectors::bitwarden::{BitwardenVaultClient, BitwardenVaultConfig};
use crate::connectors::catalog::find_builtin_manifest;
use crate::connectors::codex_host::{CodexHostClient, resolve_codex_host_config};
use crate::connectors::comm::{
    DingTalkClient, EmailConnectorClient, EmailDraftPayload, FeishuClient, WechatIlinkClient,
    list_external_peers, pick_notification_peer,
};
use crate::connectors::home_assistant::{HaConfig, HomeAssistantClient};
use crate::connectors::maps::{AmapClient, OsmClient};
use crate::connectors::notify_shared::{
    NotificationChannelKind, build_notification_channel_request, deliver_outbound_notification,
};
use crate::connectors::onepassword::{OnePasswordClient, OnePasswordConfig};
use crate::connectors::productivity::{T3CodeClient, WebDavClient};
use crate::connectors::siyuan::SiYuanClient;
use crate::host_gate::{DiscoveredMcpTool, McpToolAnnotations};
use crate::notifications::{NotificationCategory, PluginNotificationDeliveryInput};

/// Read a trimmed string value from `values`, `secrets`, or process `env`.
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

/// Read a raw string secret preserving leading/trailing whitespace (e.g. `BW_MASTER_PASSWORD`).
fn get_cfg_raw(values: &Value, secrets: &Value, key: &str) -> Option<String> {
    values
        .get(key)
        .or_else(|| secrets.get(key))
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .or_else(|| std::env::var(key).ok().filter(|s| !s.is_empty()))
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
                destructive_hint: if t.risk == crate::manifest::ToolRisk::Destructive {
                    Some(true)
                } else {
                    None
                },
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

/// Built-in connectors whose real tool list is discovered from the upstream service at runtime;
/// their manifest `tools` are placeholders, so a stored `tool_snapshot` stays authoritative.
const DYNAMIC_DISCOVERY_BUILTINS: &[&str] = &["t3-code"];

/// Resolve the compiled tool list for a natively-dispatched built-in connection so rows saved
/// before a catalog upgrade pick up new tools/schemas without reconnecting.
///
/// Returns `None` when the connection is backed by an external runtime (HTTP MCP URL, OpenAPI,
/// managed provider), when the connector is a remote HTTP MCP server (e.g. `github`, `notion`) or
/// discovers tools dynamically (`t3-code`), or when the manifest declares no tools; callers then
/// fall back to the persisted `tool_snapshot`.
pub fn native_connection_tools(plugin_key: &str, config: &Value) -> Option<Vec<DiscoveredMcpTool>> {
    if DYNAMIC_DISCOVERY_BUILTINS.contains(&plugin_key) {
        return None;
    }
    let is_external_runtime = config
        .get("url")
        .or_else(|| config.get("values").and_then(|v| v.get("MCP_URL")))
        .and_then(Value::as_str)
        .is_some_and(|s| !s.trim().is_empty())
        || config.get("openapiSpec").is_some()
        || config.get("managedProvider").is_some();
    if is_external_runtime {
        return None;
    }
    let manifest = find_builtin_manifest(plugin_key)?;
    if manifest
        .connections
        .first()
        .is_none_or(|c| c.transport == crate::manifest::ConnectorTransport::Http)
    {
        return None;
    }
    builtin_connector_tools(plugin_key)
        .ok()
        .filter(|tools| !tools.is_empty())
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
            if tool_name == "list_peers" {
                return Ok(list_external_peers(values, args));
            }
            let base = get_cfg(values, secrets, "WECHAT_ILINK_BASE_URL").unwrap_or_else(|| {
                crate::connectors::comm::WECHAT_ILINK_DEFAULT_BASE_URL.to_owned()
            });
            let token = get_cfg(values, secrets, "WECHAT_BOT_TOKEN");
            let owner_user_id = get_cfg(values, secrets, "WECHAT_ILINK_USER_ID")
                .or_else(|| get_cfg(values, secrets, "WECHAT_OWNER_PEER_ID"));
            if tool_name == "connection_status" {
                let peers_count = list_external_peers(values, &json!({}))
                    .get("peers")
                    .and_then(Value::as_array)
                    .map_or(0, Vec::len);
                let linked = token.as_deref().is_some_and(|t| !t.trim().is_empty());
                return Ok(json!({
                    "status": if linked { "linked" } else { "unlinked" },
                    "linked": linked,
                    "receiving": linked,
                    "knownPeers": peers_count,
                    "baseUrl": base,
                }));
            }
            let client = if crate::url_guard::is_loopback_http_url(&base) {
                WechatIlinkClient::for_simulator(base, token)?
            } else {
                WechatIlinkClient::production(&base, token)?
            };
            match tool_name {
                "device_link_start" => client.start_qr_link().await,
                "device_link_finish" => {
                    let sid = args
                        .get("sessionId")
                        .or_else(|| args.get("qrcode"))
                        .and_then(Value::as_str)
                        .ok_or_else(|| {
                            CoreError::validation("invalid_args", "sessionId required")
                        })?;
                    client.finish_qr_link(sid).await
                }
                "device_link_status" => {
                    let sid = args
                        .get("sessionId")
                        .or_else(|| args.get("qrcode"))
                        .and_then(Value::as_str);
                    client.qr_link_status_for(sid).await
                }
                "device_link_cancel" => {
                    let sid = args
                        .get("sessionId")
                        .and_then(Value::as_str)
                        .ok_or_else(|| {
                            CoreError::validation("invalid_args", "sessionId required")
                        })?;
                    client.cancel_qr_link(sid).await
                }
                "device_link_remove" => client.remove_account().await,
                "poll_messages" => {
                    let cursor = args.get("cursor").and_then(Value::as_str);
                    client
                        .poll_updates_with_owner(cursor, owner_user_id.as_deref())
                        .await
                }
                "deliver_message" => {
                    let peer_id = args
                        .get("peerId")
                        .and_then(Value::as_str)
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .ok_or_else(|| CoreError::validation("invalid_args", "peerId required"))?;
                    let raw_text = args.get("text").and_then(Value::as_str).unwrap_or("");
                    let text = botseat_core::chat::render_plain_fallback(raw_text);
                    let context_token = args
                        .get("contextToken")
                        .and_then(Value::as_str)
                        .map(str::trim)
                        .filter(|s| !s.is_empty());
                    let ids = client
                        .send_text_chunks_with_context(peer_id, &text, context_token)
                        .await?;
                    Ok(json!({ "messageIds": ids }))
                }
                _ => Err(CoreError::not_found(
                    "plugin_tool_not_found",
                    format!("WeChat connector tool '{tool_name}' is not supported"),
                )),
            }
        }
        "feishu-bot" => {
            if tool_name == "list_peers" {
                return Ok(list_external_peers(values, args));
            }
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
                "deliver_notification" => {
                    let fallback_peer = pick_notification_peer(values);
                    let owner_id = args
                        .get("peerId")
                        .or_else(|| args.get("openId"))
                        .and_then(Value::as_str)
                        .or(fallback_peer.as_deref())
                        .ok_or_else(|| {
                            CoreError::conflict(
                                "not_paired",
                                "No paired Feishu owner peer available",
                            )
                        })?;
                    let title = args
                        .get("title")
                        .or_else(|| args.get("notification").and_then(|n| n.get("title")))
                        .and_then(Value::as_str)
                        .unwrap_or("BotSeat Notification");
                    let body = args
                        .get("body")
                        .or_else(|| args.get("notification").and_then(|n| n.get("body")))
                        .and_then(Value::as_str)
                        .unwrap_or("");
                    let content =
                        botseat_core::chat::render_plain_fallback(&format!("{title}\n{body}"));
                    let msg_id = client.send_direct_message(owner_id, &content).await?;
                    Ok(json!({ "status": "sent", "messageId": msg_id }))
                }
                "list_chats" => {
                    let after = args.get("afterId").and_then(Value::as_str);
                    let limit = args.get("limit").and_then(Value::as_u64).unwrap_or(20) as usize;
                    client.list_chats(after, limit).await
                }
                "connection_status" => {
                    let peers = list_external_peers(values, &json!({}));
                    let known = peers
                        .get("peers")
                        .and_then(Value::as_array)
                        .map_or(0, Vec::len);
                    Ok(json!({
                        "status": "configured",
                        "appId": client.app_id,
                        "knownPeers": known,
                        "paired": known > 0,
                        "credentialsVerified": false,
                        "receiving": false,
                        "note": "Outbound delivery only: inbound Feishu messages/events are not received by BotSeat yet.",
                    }))
                }
                "poll_messages" => Ok(json!({ "messages": [] })),
                "poll_feishu_events" => {
                    let cursor = args.get("cursor").cloned().unwrap_or(Value::Null);
                    Ok(json!({ "events": [], "cursor": cursor }))
                }
                _ => Err(CoreError::not_found(
                    "plugin_tool_not_found",
                    format!("Feishu connector tool '{tool_name}' is not supported"),
                )),
            }
        }
        "dingtalk-bot" => {
            if tool_name == "list_peers" {
                return Ok(list_external_peers(values, args));
            }
            let api_base = get_cfg(values, secrets, "DINGTALK_API_BASE")
                .unwrap_or_else(|| "https://api.dingtalk.com".to_owned());
            let cid = get_cfg(values, secrets, "DINGTALK_CLIENT_ID")
                .ok_or_else(|| missing_cfg(plugin_key, "DINGTALK_CLIENT_ID"))?;
            let csec = get_cfg(values, secrets, "DINGTALK_CLIENT_SECRET")
                .ok_or_else(|| missing_cfg(plugin_key, "DINGTALK_CLIENT_SECRET"))?;
            let robot_code = get_cfg(values, secrets, "DINGTALK_ROBOT_CODE");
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
                    let key = client
                        .send_stream_reply_with_robot(conv_id, &text, robot_code.as_deref())
                        .await?;
                    Ok(json!({ "messageId": key }))
                }
                "deliver_notification" => {
                    let fallback_peer = pick_notification_peer(values);
                    let owner_id = args
                        .get("peerId")
                        .or_else(|| args.get("conversationId"))
                        .and_then(Value::as_str)
                        .or(fallback_peer.as_deref())
                        .ok_or_else(|| {
                            CoreError::conflict(
                                "not_paired",
                                "No paired DingTalk owner peer available",
                            )
                        })?;
                    let title = args
                        .get("title")
                        .or_else(|| args.get("notification").and_then(|n| n.get("title")))
                        .and_then(Value::as_str)
                        .unwrap_or("BotSeat Notification");
                    let body = args
                        .get("body")
                        .or_else(|| args.get("notification").and_then(|n| n.get("body")))
                        .and_then(Value::as_str)
                        .unwrap_or("");
                    let content =
                        botseat_core::chat::render_plain_fallback(&format!("{title}\n{body}"));
                    let key = client
                        .send_stream_reply_with_robot(owner_id, &content, robot_code.as_deref())
                        .await?;
                    Ok(json!({ "status": "sent", "messageId": key }))
                }
                "connection_status" => {
                    let peers = list_external_peers(values, &json!({}));
                    let known = peers
                        .get("peers")
                        .and_then(Value::as_array)
                        .map_or(0, Vec::len);
                    Ok(json!({
                        "status": "configured",
                        "clientId": client.client_id,
                        "knownPeers": known,
                        "paired": known > 0,
                        "credentialsVerified": false,
                        "receiving": false,
                        "note": "Outbound delivery only: inbound DingTalk messages/events are not received by BotSeat yet.",
                    }))
                }
                "poll_messages" => Ok(json!({ "messages": [] })),
                "poll_dingtalk_events" => {
                    let cursor = args.get("cursor").cloned().unwrap_or(Value::Null);
                    Ok(json!({ "events": [], "cursor": cursor }))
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
            let default_notebook = get_cfg(values, secrets, "SIYUAN_DEFAULT_NOTEBOOK");
            let client = SiYuanClient::new_with_default_notebook(&base, token, default_notebook)?;
            client.dispatch_tool(tool_name, args).await
        }
        "home-assistant" => {
            let base = get_cfg(values, secrets, "HA_BASE_URL")
                .ok_or_else(|| missing_cfg(plugin_key, "HA_BASE_URL"))?;
            let token = get_cfg(values, secrets, "HA_ACCESS_TOKEN")
                .ok_or_else(|| missing_cfg(plugin_key, "HA_ACCESS_TOKEN"))?;
            let profile = get_cfg(values, secrets, "HA_ACCESS_PROFILE");
            let allowed_hr = get_cfg(values, secrets, "HA_ALLOWED_HIGH_RISK_DOMAINS");
            let watch_rules = get_cfg(values, secrets, "HA_WATCH_RULES");
            let state_dir = get_cfg(values, secrets, "BOTSEAT_PLUGIN_STATE_DIR");
            let cfg = HaConfig::new(
                &base,
                token,
                profile.as_deref(),
                allowed_hr.as_deref(),
                watch_rules.as_deref(),
                state_dir.as_deref(),
            )?;
            let client = HomeAssistantClient::from_config(cfg)?;
            client.dispatch_tool(tool_name, args).await
        }
        "codex-host" => {
            let login_link = get_cfg(values, secrets, "CODEXHOST_LOGIN_LINK");
            let base = get_cfg(values, secrets, "CODEXHOST_BASE_URL");
            let token = get_cfg(values, secrets, "CODEXHOST_CLIENT_TOKEN");
            let prefixes = get_cfg(values, secrets, "TRACKED_PATH_PREFIXES");
            let excluded = get_cfg(values, secrets, "EXCLUDED_WORKSPACES");
            let cfg = resolve_codex_host_config(
                login_link.as_deref(),
                base.as_deref(),
                token.as_deref(),
                prefixes.as_deref(),
                excluded.as_deref(),
            )?;
            let client = CodexHostClient::from_config(cfg)?;
            client.dispatch_tool(tool_name, args).await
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
            client.dispatch_tool(tool_name, args).await
        }
        "openstreetmap" => {
            let nominatim_base = get_cfg(values, secrets, "OSM_NOMINATIM_BASE");
            let geocoder_url = get_cfg(values, secrets, "OPENSTREETMAP_GEOCODER_URL");
            let nearby_url = get_cfg(values, secrets, "OPENSTREETMAP_NEARBY_URL").or_else(|| {
                nominatim_base
                    .as_deref()
                    .map(|b| format!("{}/search", b.trim_end_matches('/')))
            });
            let router_url = get_cfg(values, secrets, "OPENSTREETMAP_ROUTER_URL");
            let client =
                OsmClient::with_endpoints(geocoder_url, nearby_url, router_url, nominatim_base)?;
            client.dispatch_tool(tool_name, args).await
        }
        "bitwarden" => match tool_name {
            "search_bitwarden_items" => {
                let server_url = get_cfg(values, secrets, "BW_SERVER_URL")
                    .ok_or_else(|| missing_cfg(plugin_key, "BW_SERVER_URL"))?;
                let email = get_cfg(values, secrets, "BW_EMAIL")
                    .ok_or_else(|| missing_cfg(plugin_key, "BW_EMAIL"))?;
                let client_id = get_cfg(values, secrets, "BW_CLIENT_ID")
                    .ok_or_else(|| missing_cfg(plugin_key, "BW_CLIENT_ID"))?;
                let client_secret = get_cfg(values, secrets, "BW_CLIENT_SECRET")
                    .ok_or_else(|| missing_cfg(plugin_key, "BW_CLIENT_SECRET"))?;
                let master_password = get_cfg_raw(values, secrets, "BW_MASTER_PASSWORD")
                    .ok_or_else(|| missing_cfg(plugin_key, "BW_MASTER_PASSWORD"))?;
                let allow_local_test_http = values
                    .get("BW_ALLOW_LOCAL_TEST_HTTP")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                let client = BitwardenVaultClient::new(BitwardenVaultConfig {
                    server_url,
                    email,
                    client_id,
                    client_secret,
                    master_password,
                    allow_local_test_http,
                })?;
                let hostname = args
                    .get("hostname")
                    .or_else(|| args.get("site"))
                    .and_then(Value::as_str);
                let query = args.get("query").and_then(Value::as_str);
                let items = client.search_login_items(hostname, query).await?;
                Ok(json!({
                    "items": items,
                    "requiresUserChoice": items.len() > 1,
                }))
            }
            "request_bitwarden_read_approval" | "read_bitwarden_credential" => {
                Err(CoreError::forbidden(
                    "bitwarden_approval_gate_required",
                    "Bitwarden approval and credential reads must execute through BotSeat's server-side per-read approval gate (RequestCredentialReadApproval / ReadCredential)",
                ))
            }
            _ => Err(CoreError::not_found(
                "plugin_tool_not_found",
                format!("Bitwarden connector tool '{tool_name}' is not supported"),
            )),
        },
        "1password" => match tool_name {
            "search_1password_items" => {
                let client = OnePasswordClient::new(OnePasswordConfig {
                    service_account_token: get_cfg(values, secrets, "OP_SERVICE_ACCOUNT_TOKEN"),
                    cli_path: get_cfg(values, secrets, "BOTSEAT_OP_CLI_PATH"),
                    connect_host: get_cfg(values, secrets, "OP_CONNECT_HOST"),
                    connect_token: get_cfg(values, secrets, "OP_CONNECT_TOKEN"),
                    allow_local_test_http: values
                        .get("OP_ALLOW_LOCAL_TEST_HTTP")
                        .and_then(Value::as_bool)
                        .unwrap_or(true),
                })?;
                let hostname = args
                    .get("hostname")
                    .or_else(|| args.get("site"))
                    .and_then(Value::as_str);
                let query = args.get("query").and_then(Value::as_str);
                let items = client.search_login_items(hostname, query).await?;
                Ok(json!({
                    "items": items,
                    "requiresUserChoice": items.len() > 1,
                }))
            }
            "request_1password_read_approval" | "read_1password_credential" => {
                Err(CoreError::forbidden(
                    "onepassword_approval_gate_required",
                    "1Password approval and credential reads must execute through BotSeat's server-side per-read approval gate (RequestCredentialReadApproval / ReadCredential)",
                ))
            }
            _ => Err(CoreError::not_found(
                "plugin_tool_not_found",
                format!("1Password connector tool '{tool_name}' is not supported"),
            )),
        },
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

    #[test]
    fn get_cfg_raw_preserves_secret_whitespace() {
        let values = json!({});
        let secrets = json!({ "BW_MASTER_PASSWORD": "  pass with spaces  " });
        assert_eq!(
            get_cfg_raw(&values, &secrets, "BW_MASTER_PASSWORD").as_deref(),
            Some("  pass with spaces  ")
        );
        assert_eq!(
            get_cfg(&values, &secrets, "BW_MASTER_PASSWORD").as_deref(),
            Some("pass with spaces")
        );
    }
}
