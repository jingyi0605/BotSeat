//! Complete built-in plugin catalog: 14 core connector families + `T3 Code` (`FP-099`),
//! totaling 25 standardized `PluginManifest` definitions with English & Chinese localization.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::sync::OnceLock;

use botseat_core::CoreError;
use serde_json::json;

use crate::manifest::{
    BUILTIN_PLUGIN_AUTHOR, ComponentKind, ConnectorAuth, ConnectorDeviceLinkDef,
    ConnectorDraftsDef, ConnectorEventsDef, ConnectorMessagingDef, ConnectorMessagingInboundDef,
    ConnectorMessagingOutboundDef, ConnectorNotificationsDef, ConnectorOAuthDef, ConnectorSetupDef,
    ConnectorStorageDef, ConnectorTransport, ConnectorWorkTrackingDef, PluginConnectorDef,
    PluginEventSourceKind, PluginFieldDef, PluginLocalizedText, PluginManifest, PluginSkillDef,
    PluginToolDef, PluginToolDisplayText, RuntimeAssetPin, ToolRisk, apply_locale_overlay,
    parse_locale_tool_texts, validate_manifest,
};
use botseat_core::storage::{StorageCapabilities, StorageProviderKind};

use super::codex_host::codex_host_tool_defs;
use super::home_assistant::home_assistant_tool_defs;
use super::locales::BUILTIN_LOCALE_FILES;
use super::maps::{amap_tool_defs, osm_tool_defs};
use super::siyuan::siyuan_tool_defs;

pub const ALL_NOTIFICATION_PLUGIN_KEYS: &[&str] = &[
    "bark-notify",
    "gotify-notify",
    "ntfy-notify",
    "pushplus-notify",
    "serverchan-notify",
    "smtp-notify",
    "telegram-notify",
    "discord-notify",
    "wecom-notify",
    "feishu-notify",
    "dingtalk-notify",
];

pub const ALL_BUILTIN_PLUGIN_KEYS: &[&str] = &[
    "wechat",
    "whatsapp",
    "signal",
    "slack-stealth",
    "feishu-bot",
    "feishu-notify",
    "dingtalk-bot",
    "dingtalk-notify",
    "dingtalk-workspace",
    "email",
    "bitwarden",
    "1password",
    "notion",
    "github",
    "webdav-nas",
    "google-drive",
    "google-calendar",
    "onedrive",
    "baidu-netdisk",
    "aliyun-drive",
    "dropbox",
    "box-drive",
    "alist-drive",
    "nextcloud-nas",
    "s3-storage",
    "synology-nas",
    "fnos-nas",
    "smb-nas",
    "nfs-nas",
    "siyuan",
    "home-assistant",
    "dsh-web",
    "codex-host",
    "amap",
    "openstreetmap",
    "bark-notify",
    "gotify-notify",
    "ntfy-notify",
    "pushplus-notify",
    "serverchan-notify",
    "smtp-notify",
    "telegram-notify",
    "discord-notify",
    "wecom-notify",
    "t3-code",
];

fn infer_field_format(name: &str) -> Option<String> {
    match name {
        "EMAIL_ADDRESS" | "BW_EMAIL" | "SMTP_TO" => Some("email".to_owned()),
        // Bitwarden requires a strict https:// origin without path/query/fragment.
        "BW_SERVER_URL" => Some("https-origin".to_owned()),
        // DSH-WEB / remote MCP URLs use the `mcp-url` validation format.
        "MCP_URL" => Some("mcp-url".to_owned()),
        // Telegram proxy supports socks5:// and socks5h:// in addition to http(s)://;
        // do not restrict it to http(s)-only `url` validation.
        "TELEGRAM_PROXY_URL" => None,
        "SMTP_HOST" => Some("url".to_owned()),
        n if n.ends_with("_URL") => Some("url".to_owned()),
        _ => None,
    }
}

fn field(name: &str, label: &str, required: bool, secret: bool) -> PluginFieldDef {
    PluginFieldDef {
        name: name.to_owned(),
        label: Some(label.to_owned()),
        required,
        secret,
        default: None,
        environment: None,
        format: infer_field_format(name),
        description: None,
        placeholder: None,
        header_name: None,
        value_template: None,
        i18n: Default::default(),
    }
}

fn field_with_meta(
    name: &str,
    label: &str,
    required: bool,
    secret: bool,
    default: Option<serde_json::Value>,
    description: Option<&str>,
) -> PluginFieldDef {
    PluginFieldDef {
        name: name.to_owned(),
        label: Some(label.to_owned()),
        required,
        secret,
        default,
        environment: None,
        format: infer_field_format(name),
        description: description.map(str::to_owned),
        placeholder: None,
        header_name: None,
        value_template: None,
        i18n: Default::default(),
    }
}

fn tool(name: &str, desc: &str, risk: ToolRisk, host_only: bool) -> PluginToolDef {
    PluginToolDef {
        name: name.to_owned(),
        description: Some(desc.to_owned()),
        risk,
        input_schema: json!({"type": "object", "properties": {}}),
        read_only_hint: Some(risk == ToolRisk::Read),
        host_only,
    }
}

fn tool_with_schema(
    name: &str,
    desc: &str,
    risk: ToolRisk,
    host_only: bool,
    input_schema: serde_json::Value,
) -> PluginToolDef {
    PluginToolDef {
        name: name.to_owned(),
        description: Some(desc.to_owned()),
        risk,
        input_schema,
        read_only_hint: Some(risk == ToolRisk::Read),
        host_only,
    }
}

fn list_peers_schema() -> serde_json::Value {
    json!({
        "type": "object",
        "properties": {
            "afterPeerId": {
                "type": "string",
                "description": "Optional cursor from previous nextAfterPeerId for pagination."
            },
            "limit": {
                "type": "integer",
                "minimum": 1,
                "maximum": 100,
                "description": "Maximum peers to return (default 50, max 100)."
            }
        },
        "additionalProperties": false
    })
}

#[allow(clippy::too_many_arguments)]
fn notify_manifest(
    key: &str,
    en_name: &str,
    zh_name: &str,
    en_desc: &str,
    zh_desc: &str,
    fields: Vec<PluginFieldDef>,
    max_text_chars: usize,
    supports_priority: bool,
    instructions: Option<&str>,
) -> PluginManifest {
    PluginManifest {
        schema_version: 1,
        key: key.to_owned(),
        version: "1.0.0".to_owned(),
        name: PluginLocalizedText {
            en: en_name.to_owned(),
            zh_cn: Some(zh_name.to_owned()),
        },
        description: PluginLocalizedText {
            en: en_desc.to_owned(),
            zh_cn: Some(zh_desc.to_owned()),
        },
        components: vec![ComponentKind::Mcp],
        icon_data_url: None,
        personal_mode_only: false,
        author: Some(BUILTIN_PLUGIN_AUTHOR.to_owned()),
        connections: vec![PluginConnectorDef {
            id: key.to_owned(),
            transport: ConnectorTransport::Stdio,
            auth: ConnectorAuth::None,
            oauth: None,
            endpoint: None,
            headers: Default::default(),
            command: Some("botseat-connector".to_owned()),
            args: vec![key.to_owned()],
            cwd: None,
            env: std::collections::BTreeMap::new(),
            persistent_state: false,
            setup: Some(ConnectorSetupDef {
                instructions_i18n: Default::default(),
                fields,
                instructions: instructions.map(str::to_owned),
            }),
            // Notification channels expose ZERO Bot-visible tools; deliver_notification is host-only.
            tools: vec![tool(
                "deliver_notification",
                "Host-only outbound notification delivery",
                ToolRisk::Write,
                true,
            )],
            events: None,
            drafts: None,
            notifications: Some(ConnectorNotificationsDef {
                deliver_tool: "deliver_notification".to_owned(),
                max_text_chars: Some(max_text_chars),
                supports_priority,
            }),
            messaging: None,
            device_link: None,
            work_tracking: None,
            storage: None,
        }],
        skills: Vec::new(),
        setup_fields: Vec::new(),
        upstream: None,
        runtime_assets: Vec::new(),
    }
}

static BUILTIN_CATALOG_CACHE: OnceLock<Vec<PluginManifest>> = OnceLock::new();
static BUILTIN_CATALOG_INDEX: OnceLock<HashMap<String, usize>> = OnceLock::new();

fn cached_builtin_catalog() -> &'static [PluginManifest] {
    BUILTIN_CATALOG_CACHE
        .get_or_init(|| {
            let mut list = builtin_manifests_without_locales();
            for manifest in &mut list {
                for (key, locale, json) in BUILTIN_LOCALE_FILES {
                    if *key == manifest.key {
                        apply_locale_overlay(manifest, locale, json)
                            .expect("built-in plugin locale file must be valid");
                    }
                }
            }
            list
        })
        .as_slice()
}

fn cached_builtin_catalog_index() -> &'static HashMap<String, usize> {
    BUILTIN_CATALOG_INDEX.get_or_init(|| {
        cached_builtin_catalog()
            .iter()
            .enumerate()
            .map(|(idx, m)| (m.key.clone(), idx))
            .collect()
    })
}

/// Build the complete list of built-in `PluginManifest` definitions (14 core families + `t3-code`),
/// with the per-plugin `plugins/<key>/locales/*.json` overlays merged in.
pub fn builtin_plugin_catalog() -> Vec<PluginManifest> {
    cached_builtin_catalog().to_vec()
}

fn builtin_manifests_without_locales() -> Vec<PluginManifest> {
    let mut list = Vec::with_capacity(40);

    // 1. WeChat iLink (`wechat`)
    list.push(PluginManifest {
        schema_version: 1,
        key: "wechat".to_owned(),
        version: "1.0.0".to_owned(),
        name: PluginLocalizedText {
            en: "WeChat iLink".to_owned(),
            zh_cn: Some("微信 iLink".to_owned()),
        },
        description: PluginLocalizedText {
            en: "WeChat personal direct messaging via QR device link and 24h reply window"
                .to_owned(),
            zh_cn: Some("通过二维码扫码配对与 24 小时回复窗口接入微信单聊消息".to_owned()),
        },
        components: vec![ComponentKind::Mcp],
        icon_data_url: None,
        personal_mode_only: false,
        author: Some(BUILTIN_PLUGIN_AUTHOR.to_owned()),
        connections: vec![PluginConnectorDef {
            id: "wechat".to_owned(),
            transport: ConnectorTransport::Stdio,
            auth: ConnectorAuth::None,
            oauth: None,
            endpoint: None,
            headers: Default::default(),
            command: Some("botseat-connector".to_owned()),
            args: vec!["wechat".to_owned()],
            cwd: None,
            env: std::collections::BTreeMap::new(),
            persistent_state: true,
            setup: None,
            tools: vec![
                tool_with_schema(
                    "connection_status",
                    "Inspect this WeChat account: whether it is linked and receiving, and known peers count.",
                    ToolRisk::Read,
                    false,
                    json!({"type": "object", "properties": {}, "additionalProperties": false}),
                ),
                tool_with_schema(
                    "list_peers",
                    "List the WeChat contacts this account has observed or paired with, supporting afterPeerId and limit pagination.",
                    ToolRisk::Read,
                    false,
                    list_peers_schema(),
                ),
            ],
            events: None,
            drafts: None,
            notifications: None,
            messaging: Some(ConnectorMessagingDef {
                platform: "wechat".to_owned(),
                inbound: ConnectorMessagingInboundDef {
                    poll_tool: "poll_messages".to_owned(),
                    long_poll: true,
                },
                outbound: ConnectorMessagingOutboundDef {
                    deliver_tool: "deliver_message".to_owned(),
                    max_text_chars: Some(1800),
                    supports_media: true,
                },
                reply_window_hours: Some(24),
            }),
            device_link: Some(ConnectorDeviceLinkDef {
                start_tool: "device_link_start".to_owned(),
                finish_tool: "device_link_finish".to_owned(),
                status_tool: "device_link_status".to_owned(),
                cancel_tool: "device_link_cancel".to_owned(),
                remove_tool: "device_link_remove".to_owned(),
                max_qr_refreshes: Some(3),
            }),
            work_tracking: None,
            storage: None,
        }],
        skills: Vec::new(),
        setup_fields: Vec::new(),
        upstream: None,
        runtime_assets: Vec::new(),
    });

    // 1b. Personal WhatsApp (`whatsapp` v1.0.13, `Spec 010.5` / `FP-101`)
    {
        let wa_tools: Vec<PluginToolDef> =
            crate::connectors::whatsapp::whatsapp_tool_descriptors(false, true)
                .into_iter()
                .map(|d| PluginToolDef {
                    name: d.name,
                    description: d.description,
                    risk: d.risk.unwrap_or(ToolRisk::Read),
                    input_schema: d.input_schema,
                    read_only_hint: d.annotations.and_then(|a| a.read_only_hint),
                    host_only: d
                        .meta
                        .as_ref()
                        .and_then(|m| m.get("hostOnly"))
                        .and_then(serde_json::Value::as_bool)
                        .unwrap_or(false),
                })
                .collect();
        let mut wa_instructions_i18n = std::collections::BTreeMap::new();
        wa_instructions_i18n.insert(
            "zh-CN".to_owned(),
            "在手机 WhatsApp 中打开“设置 → 已关联设备 → 关联设备”，然后扫描此二维码。关联和初始历史同步完成前请保持 WhatsApp 打开，新二维码会自动刷新。".to_owned(),
        );
        list.push(PluginManifest {
            schema_version: 1,
            key: "whatsapp".to_owned(),
            version: "1.0.13".to_owned(),
            name: PluginLocalizedText {
                en: "WhatsApp".to_owned(),
                zh_cn: Some("WhatsApp".to_owned()),
            },
            description: PluginLocalizedText {
                en: "Watch incoming WhatsApp messages, search conversations, read history, send messages and attachments, and manage chats.".to_owned(),
                zh_cn: Some("监听 WhatsApp 新消息、搜索对话、读取历史记录、发送消息和附件，并管理聊天。".to_owned()),
            },
            components: vec![ComponentKind::Mcp, ComponentKind::Skills],
            icon_data_url: None,
            personal_mode_only: false,
            author: Some(BUILTIN_PLUGIN_AUTHOR.to_owned()),
            connections: vec![PluginConnectorDef {
                id: "whatsapp".to_owned(),
                transport: ConnectorTransport::Stdio,
                auth: ConnectorAuth::None,
            oauth: None,
                endpoint: None,
                headers: Default::default(),
                command: Some("botseat-connector".to_owned()),
                args: vec!["whatsapp".to_owned()],
                cwd: None,
                env: std::collections::BTreeMap::new(),
                persistent_state: true,
                setup: Some(ConnectorSetupDef {
                    fields: vec![
                        PluginFieldDef {
                            name: "WHATSAPP_READ_ONLY".to_owned(),
                            label: Some("Read-only mode".to_owned()),
                            required: false,
                            secret: false,
                            default: Some(json!("false")),
                            environment: Some("WHATSAPP_READ_ONLY".to_owned()),
                            format: Some("boolean".to_owned()),
                            description: Some(
                                "Enable to allow only search, read history, and media downloads while disabling sending, reactions, edits, chat updates, and history backfill.".to_owned(),
                            ),
                            placeholder: None,
                            header_name: None,
                            value_template: None,
                            i18n: Default::default(),
                        },
                        PluginFieldDef {
                            name: "WHATSAPP_MAX_MESSAGES".to_owned(),
                            label: Some("Local message storage limit".to_owned()),
                            required: false,
                            secret: false,
                            default: Some(json!("100000")),
                            environment: Some("WHATSAPP_MAX_MESSAGES".to_owned()),
                            format: None,
                            description: Some(
                                "Maximum retained messages stored locally (1,000 to 1,000,000; default 100,000).".to_owned(),
                            ),
                            placeholder: Some("100000".to_owned()),
                            header_name: None,
                            value_template: None,
                            i18n: Default::default(),
                        },
                    ],
                    instructions: Some(
                        "In WhatsApp on your phone, open Settings → Linked devices → Link a device, then scan this code. Keep WhatsApp open while linking finishes.".to_owned(),
                    ),
                    instructions_i18n: wa_instructions_i18n,
                }),
                tools: wa_tools,
                events: Some(ConnectorEventsDef {
                    source: PluginEventSourceKind::Plugin,
                    poll_tool: "whatsapp_poll_events".to_owned(),
                    interval_seconds: None,
                    long_poll: true,
                }),
                drafts: None,
                notifications: None,
                messaging: None,
                device_link: Some(ConnectorDeviceLinkDef {
                    start_tool: "whatsapp_start_link".to_owned(),
                    finish_tool: "whatsapp_finish_link".to_owned(),
                    status_tool: "whatsapp_link_status".to_owned(),
                    cancel_tool: "whatsapp_cancel_link".to_owned(),
                    remove_tool: "whatsapp_remove_account".to_owned(),
                    max_qr_refreshes: None,
                }),
                work_tracking: None,
                storage: None,
            }],
            skills: vec![
                PluginSkillDef {
                    slug: "whatsapp".to_owned(),
                    name: "whatsapp".to_owned(),
                    description: Some(
                        "Watch incoming WhatsApp messages, read conversations, resolve contacts, send messages and attachments, and manage chats.".to_owned(),
                    ),
                    path: Some("skills/whatsapp/SKILL.md".to_owned()),
                    content: Some(
                        include_str!("../../plugins/whatsapp/skills/whatsapp/SKILL.md").to_owned(),
                    ),
                    agents: Vec::new(),
                },
                PluginSkillDef {
                    slug: "whatsapp-setup".to_owned(),
                    name: "whatsapp-setup".to_owned(),
                    description: Some(
                        "Check WhatsApp sync and history coverage, explain account-settings linking, recover a disconnected session, or remove the device.".to_owned(),
                    ),
                    path: Some("skills/whatsapp-setup/SKILL.md".to_owned()),
                    content: Some(
                        include_str!("../../plugins/whatsapp/skills/whatsapp-setup/SKILL.md")
                            .to_owned(),
                    ),
                    agents: Vec::new(),
                },
            ],
            setup_fields: Vec::new(),
            upstream: None,
            runtime_assets: Vec::new(),
        });
        let slack_tools: Vec<PluginToolDef> =
            crate::connectors::slack::slack_tool_descriptors(false)
                .into_iter()
                .map(|d| PluginToolDef {
                    name: d.name,
                    description: d.description,
                    risk: d.risk.unwrap_or(ToolRisk::Read),
                    input_schema: d.input_schema,
                    read_only_hint: d.annotations.and_then(|a| a.read_only_hint),
                    host_only: d
                        .meta
                        .as_ref()
                        .and_then(|m| m.get("hostOnly"))
                        .and_then(serde_json::Value::as_bool)
                        .unwrap_or(false),
                })
                .collect();
        let mut slack_instructions_i18n = std::collections::BTreeMap::new();
        slack_instructions_i18n.insert(
            "zh-CN".to_owned(),
            "可使用本机 Chrome 一键导入已登录的个人 Slack 会话（需您显式审批），或在下方手动粘贴浏览器令牌（xoxc-）与会话 Cookie（xoxd-）。切勿在聊天对话框中发送令牌。风险提示：浏览器会话接入以您本人账号身份访问 Slack，操作可能被工作区管理员或安全审计日志可见，并可能受所在组织安全策略或 Slack 服务条款（ToS）约束，请确认合规后使用。".to_owned(),
        );
        list.push(PluginManifest {
            schema_version: 1,
            key: "slack-stealth".to_owned(),
            version: "1.0.0".to_owned(),
            name: PluginLocalizedText {
                en: "Slack (Personal)".to_owned(),
                zh_cn: Some("Slack（个人账号）".to_owned()),
            },
            description: PluginLocalizedText {
                en: "Connect your personal Slack workspace via one-click Chrome import or session tokens, read channels and threads, search/send messages, add reactions, and wake bots on new messages.".to_owned(),
                zh_cn: Some("通过本机 Chrome 一键导入或会话令牌接入个人 Slack 工作区，支持搜索与阅读频道/线程、发消息、表态以及按频道/私信/全工作区新消息唤醒机器人。".to_owned()),
            },
            components: vec![ComponentKind::Mcp, ComponentKind::Skills],
            icon_data_url: None,
            personal_mode_only: false,
            author: Some(BUILTIN_PLUGIN_AUTHOR.to_owned()),
            connections: vec![PluginConnectorDef {
                id: "slack-stealth".to_owned(),
                transport: ConnectorTransport::Stdio,
                auth: ConnectorAuth::None,
            oauth: None,
                endpoint: None,
                headers: Default::default(),
                command: Some("botseat-connector".to_owned()),
                args: vec!["slack-stealth".to_owned()],
                cwd: None,
                env: std::collections::BTreeMap::new(),
                persistent_state: true,
                setup: Some(ConnectorSetupDef {
                    fields: vec![
                        PluginFieldDef {
                            name: "SLACK_BROWSER_TOKEN".to_owned(),
                            label: Some("Slack browser token (xoxc-)".to_owned()),
                            required: true,
                            secret: true,
                            default: None,
                            environment: Some("SLACK_MCP_XOXC_TOKEN".to_owned()),
                            format: None,
                            description: Some(
                                "Personal workspace browser token starting with xoxc-. Stored encrypted and never logged.".to_owned(),
                            ),
                            placeholder: Some("xoxc-...".to_owned()),
                            header_name: None,
                            value_template: None,
                            i18n: Default::default(),
                        },
                        PluginFieldDef {
                            name: "SLACK_SESSION_COOKIE".to_owned(),
                            label: Some("Slack session cookie (xoxd-)".to_owned()),
                            required: true,
                            secret: true,
                            default: None,
                            environment: Some("SLACK_MCP_XOXD_TOKEN".to_owned()),
                            format: None,
                            description: Some(
                                "Value of Slack's HttpOnly d cookie starting with xoxd-. Stored encrypted and never logged.".to_owned(),
                            ),
                            placeholder: Some("xoxd-...".to_owned()),
                            header_name: None,
                            value_template: None,
                            i18n: Default::default(),
                        },
                        PluginFieldDef {
                            name: "SLACK_READ_ONLY".to_owned(),
                            label: Some("Read-only mode".to_owned()),
                            required: false,
                            secret: false,
                            default: Some(json!("false")),
                            environment: Some("SLACK_READ_ONLY".to_owned()),
                            format: Some("boolean".to_owned()),
                            description: Some(
                                "Enable to allow only reading channels, threads, users, search, and incoming message wake while disabling sending messages and reactions.".to_owned(),
                            ),
                            placeholder: None,
                            header_name: None,
                            value_template: None,
                            i18n: Default::default(),
                        },
                        PluginFieldDef {
                            name: "SLACK_WATCH_POLL_SECONDS".to_owned(),
                            label: Some("Fallback poll interval (seconds)".to_owned()),
                            required: false,
                            secret: false,
                            default: Some(json!("15")),
                            environment: Some("SLACK_WATCH_POLL_SECONDS".to_owned()),
                            format: None,
                            description: Some(
                                "Polling cadence (5–120s, default 15s) used automatically when a workspace disables Slack RTM WebSocket.".to_owned(),
                            ),
                            placeholder: Some("15".to_owned()),
                            header_name: None,
                            value_template: None,
                            i18n: Default::default(),
                        },
                    ],
                    instructions: Some(
                        "Connect your personal Slack workspace with one-click import from this computer's Chrome (requires your explicit approval) or paste your browser token (xoxc-) and d session cookie (xoxd-) below. Never share tokens in chat. Notice: browser-session access acts as your personal Slack account, may be visible to workspace administrators/security audit logs, and may be subject to your organization's Acceptable Use Policy or Slack Terms of Service.".to_owned(),
                    ),
                    instructions_i18n: slack_instructions_i18n,
                }),
                tools: slack_tools,
                events: Some(ConnectorEventsDef {
                    source: PluginEventSourceKind::Plugin,
                    poll_tool: "slack_poll_events".to_owned(),
                    interval_seconds: None,
                    long_poll: true,
                }),
                drafts: None,
                notifications: None,
                messaging: None,
                device_link: None,
                work_tracking: None,
                storage: None,
            }],
            skills: vec![PluginSkillDef {
                slug: "slack-stealth".to_owned(),
                name: "slack-stealth".to_owned(),
                description: Some(
                    "Read Slack channels and threads, search/send messages, add reactions, and create new-message wake routines.".to_owned(),
                ),
                path: Some("skills/slack-stealth/SKILL.md".to_owned()),
                content: Some(
                    include_str!("../../plugins/slack-stealth/skills/slack-stealth/SKILL.md")
                        .to_owned(),
                ),
                agents: Vec::new(),
            }],
            setup_fields: Vec::new(),
            runtime_assets: Vec::new(),
            upstream: None,
        });
    }

    // 1c. Personal Signal (`signal` v1.0.0, `Spec 010.7`)
    {
        let sig_tools: Vec<PluginToolDef> = crate::connectors::signal::signal_tool_descriptors()
            .into_iter()
            .map(|d| PluginToolDef {
                name: d.name,
                description: d.description,
                risk: d.risk.unwrap_or(ToolRisk::Read),
                input_schema: d.input_schema,
                read_only_hint: d.annotations.and_then(|a| a.read_only_hint),
                host_only: d
                    .meta
                    .as_ref()
                    .and_then(|m| m.get("hostOnly"))
                    .and_then(serde_json::Value::as_bool)
                    .unwrap_or(false),
            })
            .collect();
        let mut sig_instructions_i18n = std::collections::BTreeMap::new();
        sig_instructions_i18n.insert(
            "zh-CN".to_owned(),
            "在手机 Signal 中打开“设置 → 已关联设备”，然后扫描此二维码。请勿向他人泄露二维码。"
                .to_owned(),
        );
        list.push(PluginManifest {
            schema_version: 1,
            key: "signal".to_owned(),
            version: "1.0.0".to_owned(),
            name: PluginLocalizedText {
                en: "Signal".to_owned(),
                zh_cn: Some("Signal".to_owned()),
            },
            description: PluginLocalizedText {
                en: "Link a personal Signal account by QR code, read collected messages, list contacts and groups, send idempotent text messages, retrieve small attachments, and wake routines on new messages.".to_owned(),
                zh_cn: Some("通过二维码关联个人 Signal 账号，读取连接后收集的普通消息、查询联系人与群组、按唯一请求 ID 幂等发送文本、读取小体积附件，并在收到新消息时自动唤醒机器人。".to_owned()),
            },
            components: vec![ComponentKind::Mcp, ComponentKind::Skills],
            icon_data_url: None,
            personal_mode_only: false,
            author: Some(BUILTIN_PLUGIN_AUTHOR.to_owned()),
            connections: vec![PluginConnectorDef {
                id: "signal".to_owned(),
                transport: ConnectorTransport::Stdio,
                auth: ConnectorAuth::None,
            oauth: None,
                endpoint: None,
                headers: Default::default(),
                command: Some("botseat-connector".to_owned()),
                args: vec!["signal".to_owned()],
                cwd: None,
                env: std::collections::BTreeMap::new(),
                persistent_state: true,
                setup: Some(ConnectorSetupDef {
                    fields: Vec::new(),
                    instructions: Some(
                        "Open Signal on your phone, go to Settings → Linked Devices, and scan this QR code. Keep the QR code private.".to_owned(),
                    ),
                    instructions_i18n: sig_instructions_i18n,
                }),
                tools: sig_tools,
                events: Some(ConnectorEventsDef {
                    source: PluginEventSourceKind::Plugin,
                    poll_tool: "signal_poll_events".to_owned(),
                    interval_seconds: None,
                    long_poll: true,
                }),
                drafts: None,
                notifications: None,
                messaging: None,
                device_link: Some(ConnectorDeviceLinkDef {
                    start_tool: "start_link".to_owned(),
                    finish_tool: "finish_link".to_owned(),
                    status_tool: "signal_status".to_owned(),
                    cancel_tool: "cancel_link".to_owned(),
                    remove_tool: "remove_account".to_owned(),
                    max_qr_refreshes: None,
                }),
                work_tracking: None,
                storage: None,
            }],
            skills: vec![PluginSkillDef {
                slug: "signal".to_owned(),
                name: "signal".to_owned(),
                description: Some(
                    "Read collected Signal messages, list contacts and groups, send idempotent text messages, fetch small attachments, and wake routines on incoming Signal messages.".to_owned(),
                ),
                path: Some("skills/signal/SKILL.md".to_owned()),
                content: Some(
                    include_str!("../../plugins/signal/skills/signal/SKILL.md").to_owned(),
                ),
                agents: Vec::new(),
            }],
            setup_fields: Vec::new(),
            upstream: None,
            runtime_assets: crate::connectors::signal::signal_runtime_assets(),
        });
    }

    // 2. Feishu Bot & Notify
    list.push(PluginManifest {
        schema_version: 1,
        key: "feishu-bot".to_owned(),
        version: "1.0.0".to_owned(),
        name: PluginLocalizedText {
            en: "Feishu Bot".to_owned(),
            zh_cn: Some("飞书机器人".to_owned()),
        },
        description: PluginLocalizedText {
            en: "Feishu long-connection bot with owner pairing code direct chat and notifications"
                .to_owned(),
            zh_cn: Some("飞书应用长连接机器人，支持一次性配对码绑定单聊与通知".to_owned()),
        },
        components: vec![ComponentKind::Mcp],
        icon_data_url: None,
        personal_mode_only: false,
        author: Some(BUILTIN_PLUGIN_AUTHOR.to_owned()),
        connections: vec![PluginConnectorDef {
            id: "feishu-bot".to_owned(),
            transport: ConnectorTransport::Stdio,
            auth: ConnectorAuth::None,
            oauth: None,
            endpoint: None,
            headers: Default::default(),
            command: Some("botseat-connector".to_owned()),
            args: vec!["feishu-bot".to_owned()],
            cwd: None,
            env: std::collections::BTreeMap::new(),
            persistent_state: true,
            setup: Some(ConnectorSetupDef {
                instructions_i18n: Default::default(),
                fields: vec![
                    field("FEISHU_APP_ID", "App ID", true, false),
                    field("FEISHU_APP_SECRET", "App Secret", true, true),
                ],
                instructions: Some(
                    "Create a Feishu custom app and enable long-connection events.".to_owned(),
                ),
            }),
            tools: vec![
                tool_with_schema(
                    "connection_status",
                    "Check Feishu app bot connection and owner pairing status.",
                    ToolRisk::Read,
                    false,
                    json!({"type": "object", "properties": {}, "additionalProperties": false}),
                ),
                tool_with_schema(
                    "list_peers",
                    "List bound Feishu direct peers.",
                    ToolRisk::Read,
                    false,
                    list_peers_schema(),
                ),
                tool_with_schema(
                    "list_chats",
                    "List Feishu group chats accessible to the bot for routine subscriptions.",
                    ToolRisk::Read,
                    false,
                    json!({
                        "type": "object",
                        "properties": {
                            "afterId": { "type": "string", "description": "Pagination cursor from previous nextAfterId." },
                            "limit": { "type": "integer", "minimum": 1, "maximum": 100, "description": "Maximum chats to return (default 20)." }
                        },
                        "additionalProperties": false
                    }),
                ),
            ],
            events: Some(ConnectorEventsDef {
                source: PluginEventSourceKind::Plugin,
                poll_tool: "poll_feishu_events".to_owned(),
                interval_seconds: None,
                long_poll: true,
            }),
            drafts: None,
            notifications: Some(ConnectorNotificationsDef {
                deliver_tool: "deliver_notification".to_owned(),
                max_text_chars: Some(4000),
                supports_priority: false,
            }),
            messaging: Some(ConnectorMessagingDef {
                platform: "feishu".to_owned(),
                inbound: ConnectorMessagingInboundDef {
                    poll_tool: "poll_messages".to_owned(),
                    long_poll: true,
                },
                outbound: ConnectorMessagingOutboundDef {
                    deliver_tool: "deliver_message".to_owned(),
                    max_text_chars: Some(4000),
                    supports_media: true,
                },
                reply_window_hours: None,
            }),
            device_link: None,
            work_tracking: None,
            storage: None,
        }],
        skills: Vec::new(),
        setup_fields: Vec::new(),
        upstream: None,
        runtime_assets: Vec::new(),
    });
    list.push(notify_manifest(
        "feishu-notify",
        "Feishu Group Notify",
        "飞书群通知",
        "One-way Feishu custom bot webhook notification with mandatory HMAC signature",
        "飞书群机器人单向推送通知（强制加签校验）",
        vec![
            field("FEISHU_WEBHOOK_URL", "Webhook URL", true, true),
            field("FEISHU_WEBHOOK_SECRET", "Signing Secret", true, true),
        ],
        2000,
        false,
        Some("Enable signature verification in Feishu group robot settings."),
    ));

    // 3. DingTalk Bot, Notify & Workspace (`dws`)
    list.push(PluginManifest {
        schema_version: 1,
        key: "dingtalk-bot".to_owned(),
        version: "1.0.0".to_owned(),
        name: PluginLocalizedText {
            en: "DingTalk Bot".to_owned(),
            zh_cn: Some("钉钉机器人".to_owned()),
        },
        description: PluginLocalizedText {
            en: "DingTalk Stream mode app bot with owner pairing and notifications".to_owned(),
            zh_cn: Some("钉钉 Stream 模式应用机器人，支持配对单聊与通知".to_owned()),
        },
        components: vec![ComponentKind::Mcp],
        icon_data_url: None,
        personal_mode_only: false,
        author: Some(BUILTIN_PLUGIN_AUTHOR.to_owned()),
        connections: vec![PluginConnectorDef {
            id: "dingtalk-bot".to_owned(),
            transport: ConnectorTransport::Stdio,
            auth: ConnectorAuth::None,
            oauth: None,
            endpoint: None,
            headers: Default::default(),
            command: Some("botseat-connector".to_owned()),
            args: vec!["dingtalk-bot".to_owned()],
            cwd: None,
            env: std::collections::BTreeMap::new(),
            persistent_state: true,
            setup: Some(ConnectorSetupDef {
                instructions_i18n: Default::default(),
                fields: vec![
                    field("DINGTALK_CLIENT_ID", "Client ID", true, false),
                    field("DINGTALK_CLIENT_SECRET", "Client Secret", true, true),
                    field("DINGTALK_ROBOT_CODE", "Robot Code", true, true),
                ],
                instructions: Some("Enable Stream mode in DingTalk developer console.".to_owned()),
            }),
            tools: vec![
                tool_with_schema(
                    "connection_status",
                    "Check DingTalk Stream app bot connection and owner pairing status.",
                    ToolRisk::Read,
                    false,
                    json!({"type": "object", "properties": {}, "additionalProperties": false}),
                ),
                tool_with_schema(
                    "list_peers",
                    "List bound DingTalk direct peers.",
                    ToolRisk::Read,
                    false,
                    list_peers_schema(),
                ),
            ],
            events: Some(ConnectorEventsDef {
                source: PluginEventSourceKind::Plugin,
                poll_tool: "poll_dingtalk_events".to_owned(),
                interval_seconds: None,
                long_poll: true,
            }),
            drafts: None,
            notifications: Some(ConnectorNotificationsDef {
                deliver_tool: "deliver_notification".to_owned(),
                max_text_chars: Some(4000),
                supports_priority: false,
            }),
            messaging: Some(ConnectorMessagingDef {
                platform: "dingtalk".to_owned(),
                inbound: ConnectorMessagingInboundDef {
                    poll_tool: "poll_messages".to_owned(),
                    long_poll: true,
                },
                outbound: ConnectorMessagingOutboundDef {
                    deliver_tool: "deliver_message".to_owned(),
                    max_text_chars: Some(4000),
                    supports_media: true,
                },
                reply_window_hours: None,
            }),
            device_link: None,
            work_tracking: None,
            storage: None,
        }],
        skills: Vec::new(),
        setup_fields: Vec::new(),
        upstream: None,
        runtime_assets: Vec::new(),
    });
    list.push(notify_manifest(
        "dingtalk-notify",
        "DingTalk Group Notify",
        "钉钉群通知",
        "One-way DingTalk group webhook notification with mandatory HMAC signature",
        "钉钉群机器人单向推送通知（强制加签校验）",
        vec![
            field("DINGTALK_WEBHOOK_URL", "Webhook URL", true, true),
            field("DINGTALK_WEBHOOK_SECRET", "Signing Secret", true, true),
        ],
        600,
        false,
        Some("Enable HMAC signing in DingTalk custom webhook settings."),
    ));
    list.push(PluginManifest {
        schema_version: 1,
        key: "dingtalk-workspace".to_owned(),
        version: "1.1.0".to_owned(),
        name: PluginLocalizedText {
            en: "DingTalk Workspace".to_owned(),
            zh_cn: Some("钉钉工作区".to_owned()),
        },
        description: PluginLocalizedText {
            en: "Use DingTalk as the current authorized user to manage to-dos, messages, Drive files, and documents."
                .to_owned(),
            zh_cn: Some(
                "使用当前已授权的钉钉个人身份管理待办、消息、钉盘文件和文档。".to_owned(),
            ),
        },
        components: vec![ComponentKind::Skills],
        icon_data_url: None,
        personal_mode_only: false,
        author: Some(BUILTIN_PLUGIN_AUTHOR.to_owned()),
        connections: Vec::new(),
        skills: vec![
            PluginSkillDef {
                slug: "dingtalk-setup".to_owned(),
                name: "dingtalk-setup".to_owned(),
                description: Some(
                    "Install the pinned DingTalk Workspace CLI on the BotSeat worker host, manage login state, and diagnose connection failures without requiring a Bot Computer."
                        .to_owned(),
                ),
                path: Some("skills/dingtalk-setup/SKILL.md".to_owned()),
                content: Some(
                    include_str!("../../plugins/dingtalk-workspace/skills/dingtalk-setup/SKILL.md")
                        .to_owned(),
                ),
                agents: Vec::new(),
            },
            PluginSkillDef {
                slug: "dingtalk-workspace".to_owned(),
                name: "dingtalk-workspace".to_owned(),
                description: Some(
                    "Use the current authorized DingTalk user to query and handle to-dos, messages, personal IM events, Drive files, and DingTalk documents."
                        .to_owned(),
                ),
                path: Some("skills/dingtalk-workspace/SKILL.md".to_owned()),
                content: Some(
                    include_str!(
                        "../../plugins/dingtalk-workspace/skills/dingtalk-workspace/SKILL.md"
                    )
                    .to_owned(),
                ),
                agents: Vec::new(),
            },
        ],
        setup_fields: Vec::new(),
        upstream: None,
        runtime_assets: vec![
            RuntimeAssetPin {
                name: "dws-darwin-arm64".to_owned(),
                version: "v1.0.68".to_owned(),
                url: "https://github.com/DingTalk-Real-AI/dingtalk-workspace-cli/releases/download/v1.0.68/dws-darwin-arm64.tar.gz".to_owned(),
                sha256: "f517d980bdaf18bfc8b1ae92707419d8ddcbb876b4565bbf7ef235d7db79a0fb".to_owned(),
                max_bytes: 50 * 1024 * 1024,
                optional: false,
                sources: std::collections::BTreeMap::new(),
            },
            RuntimeAssetPin {
                name: "dws-darwin-amd64".to_owned(),
                version: "v1.0.68".to_owned(),
                url: "https://github.com/DingTalk-Real-AI/dingtalk-workspace-cli/releases/download/v1.0.68/dws-darwin-amd64.tar.gz".to_owned(),
                sha256: "92e49a50147d2295c129962db709ed906b88294d5975b963203eb5f72fd78c75".to_owned(),
                max_bytes: 50 * 1024 * 1024,
                optional: false,
                sources: std::collections::BTreeMap::new(),
            },
            RuntimeAssetPin {
                name: "dws-linux-arm64".to_owned(),
                version: "v1.0.68".to_owned(),
                url: "https://github.com/DingTalk-Real-AI/dingtalk-workspace-cli/releases/download/v1.0.68/dws-linux-arm64.tar.gz".to_owned(),
                sha256: "bdcc2eb51d7c5d29f0dd88a527eab2d54bb3c09f042c721c0adfb5dd641f7556".to_owned(),
                max_bytes: 50 * 1024 * 1024,
                optional: false,
                sources: std::collections::BTreeMap::new(),
            },
            RuntimeAssetPin {
                name: "dws-linux-amd64".to_owned(),
                version: "v1.0.68".to_owned(),
                url: "https://github.com/DingTalk-Real-AI/dingtalk-workspace-cli/releases/download/v1.0.68/dws-linux-amd64.tar.gz".to_owned(),
                sha256: "45be0f60c75a95d1287727ea0bfb8b2257a193106d9b008808813ce2ff167645".to_owned(),
                max_bytes: 50 * 1024 * 1024,
                optional: false,
                sources: std::collections::BTreeMap::new(),
            },
        ],
    });

    // 4. Email (IMAP / SMTP)
    list.push(PluginManifest {
        schema_version: 1,
        key: "email".to_owned(),
        version: "2.0.3".to_owned(),
        name: PluginLocalizedText {
            en: "Email (IMAP/SMTP)".to_owned(),
            zh_cn: Some("邮箱（IMAP/SMTP）".to_owned()),
        },
        description: PluginLocalizedText {
            en: "Give your Bots an inbox over IMAP and SMTP: search threads, read conversations and attachments, reply through review cards, and run routines when mail arrives."
                .to_owned(),
            zh_cn: Some(
                "通过原生 IMAP/SMTP 为机器人提供收件箱：检索线程、阅读对话与附件、经审核卡片回复，并在新邮件到达时触发例程。"
                    .to_owned(),
            ),
        },
        components: vec![ComponentKind::Mcp, ComponentKind::Skills],
        icon_data_url: None,
        personal_mode_only: false,
        author: Some(BUILTIN_PLUGIN_AUTHOR.to_owned()),
        connections: vec![PluginConnectorDef {
            id: "email".to_owned(),
            transport: ConnectorTransport::Stdio,
            auth: ConnectorAuth::None,
            oauth: None,
            endpoint: None,
            headers: Default::default(),
            command: Some("botseat-connector".to_owned()),
            args: vec!["email".to_owned()],
            cwd: None,
            env: std::collections::BTreeMap::new(),
            persistent_state: false,
            setup: Some(ConnectorSetupDef {
                instructions_i18n: Default::default(),
                fields: vec![
                    field("EMAIL_ADDRESS", "Email Address", true, false),
                    field("EMAIL_PASSWORD", "App Password", true, true),
                    field_with_meta(
                        "EMAIL_USERNAME",
                        "Sign-in Username",
                        false,
                        false,
                        Some(json!("auto")),
                        Some("auto signs in with the email address."),
                    ),
                    field_with_meta(
                        "IMAP_SERVER",
                        "IMAP Server",
                        false,
                        false,
                        Some(json!("auto")),
                        Some(
                            "auto detects it from the address, or enter host[:port] / imap://host:port.",
                        ),
                    ),
                    field_with_meta(
                        "SMTP_SERVER",
                        "SMTP Server",
                        false,
                        false,
                        Some(json!("auto")),
                        Some(
                            "auto detects it from the address, or enter host[:port] / smtp://host:port.",
                        ),
                    ),
                    field_with_meta(
                        "OWNER_ADDRESSES",
                        "Owner Addresses",
                        false,
                        false,
                        Some(json!("none")),
                        Some("Comma-separated owner email addresses; none marks all mail external."),
                    ),
                ],
                instructions: None,
            }),
            tools: vec![
                PluginToolDef {
                    name: "ListEmailInboxes".to_owned(),
                    description: Some(
                        "List connected email addresses you own for SearchEmailThreads and DraftExternalMessage."
                            .to_owned(),
                    ),
                    risk: ToolRisk::Read,
                    input_schema: json!({"type": "object", "properties": {}}),
                    read_only_hint: Some(true),
                    host_only: false,
                },
                PluginToolDef {
                    name: "SearchEmailThreads".to_owned(),
                    description: Some(
                        "Search mailbox conversations and return matching threads, newest activity and best match first."
                            .to_owned(),
                    ),
                    risk: ToolRisk::Read,
                    input_schema: json!({
                        "type": "object",
                        "properties": {
                            "query": { "type": "string", "minLength": 1, "maxLength": 1000 },
                            "inbox_email": { "type": "string" },
                            "from_address": { "type": "string" },
                            "after": { "type": "string" },
                            "before": { "type": "string" },
                            "limit": { "type": "integer", "minimum": 1, "maximum": 25 },
                            "mode": { "type": "string", "enum": ["hybrid", "keyword", "semantic"] }
                        },
                        "required": ["query"]
                    }),
                    read_only_hint: Some(true),
                    host_only: false,
                },
                PluginToolDef {
                    name: "ReadEmailThread".to_owned(),
                    description: Some(
                        "Read one email conversation in full, oldest message first, by thread_id without marking mail read."
                            .to_owned(),
                    ),
                    risk: ToolRisk::Read,
                    input_schema: json!({
                        "type": "object",
                        "properties": {
                            "thread_id": { "type": "string", "minLength": 1, "maxLength": 64 },
                            "max_messages": { "type": "integer", "minimum": 1, "maximum": 50 },
                            "body_max_chars": { "type": "integer", "minimum": 1, "maximum": 50000 }
                        },
                        "required": ["thread_id"]
                    }),
                    read_only_hint: Some(true),
                    host_only: false,
                },
                PluginToolDef {
                    name: "ReadEmailAttachment".to_owned(),
                    description: Some(
                        "Open one email attachment by attachment_id listed by ReadEmailThread."
                            .to_owned(),
                    ),
                    risk: ToolRisk::Read,
                    input_schema: json!({
                        "type": "object",
                        "properties": {
                            "attachment_id": { "type": "string", "minLength": 1, "maxLength": 32 }
                        },
                        "required": ["attachment_id"]
                    }),
                    read_only_hint: Some(true),
                    host_only: false,
                },
                PluginToolDef {
                    name: "create_draft".to_owned(),
                    description: Some(
                        "Save an email draft directly in the mailbox Drafts folder (use DraftExternalMessage for owner-reviewed sending)."
                            .to_owned(),
                    ),
                    risk: ToolRisk::Write,
                    input_schema: json!({
                        "type": "object",
                        "properties": {
                            "to": { "type": "array", "items": { "type": "string" } },
                            "cc": { "type": "array", "items": { "type": "string" } },
                            "subject": { "type": "string" },
                            "body": { "type": "string" },
                            "html": { "type": "string" }
                        }
                    }),
                    read_only_hint: Some(false),
                    host_only: false,
                },
                PluginToolDef {
                    name: "send_reviewed_email".to_owned(),
                    description: Some(
                        "Host-only: verify and send a reviewed DraftExternalMessage email card."
                            .to_owned(),
                    ),
                    risk: ToolRisk::Write,
                    input_schema: json!({"type": "object", "properties": {}}),
                    read_only_hint: Some(false),
                    host_only: true,
                },
                PluginToolDef {
                    name: "poll_new_mail".to_owned(),
                    description: Some(
                        "Host-only: collect new INBOX arrivals for email routine triggers."
                            .to_owned(),
                    ),
                    risk: ToolRisk::Read,
                    input_schema: json!({"type": "object", "properties": {}}),
                    read_only_hint: Some(true),
                    host_only: true,
                },
            ],
            events: Some(ConnectorEventsDef {
                source: PluginEventSourceKind::Email,
                poll_tool: "poll_new_mail".to_owned(),
                interval_seconds: Some(60),
                long_poll: false,
            }),
            drafts: Some(ConnectorDraftsDef {
                platform: "email".to_owned(),
                tool: "send_reviewed_email".to_owned(),
            }),
            notifications: None,
            messaging: None,
            device_link: None,
            work_tracking: None,
            storage: None,
        }],
        skills: vec![PluginSkillDef {
            slug: "email-mailbox".to_owned(),
            name: "email-mailbox".to_owned(),
            description: Some(
                "When reading, answering, sending, or searching mail in a connected Email plugin inbox, or setting up a routine that watches one."
                    .to_owned(),
            ),
            path: Some("skills/email-mailbox/SKILL.md".to_owned()),
            content: Some(
                include_str!("../../plugins/email/skills/email-mailbox/SKILL.md").to_owned(),
            ),
            agents: Vec::new(),
        }],
        setup_fields: Vec::new(),
        upstream: None,
        runtime_assets: Vec::new(),
    });

    // 5. Bitwarden / Vaultwarden
    list.push(PluginManifest {
        schema_version: 1,
        key: "bitwarden".to_owned(),
        version: "1.1.0".to_owned(),
        name: PluginLocalizedText {
            en: "Bitwarden / Vaultwarden".to_owned(),
            zh_cn: Some("Bitwarden / Vaultwarden 密码库".to_owned()),
        },
        description: PluginLocalizedText {
            en: "Multi-instance read-only vault search with pure-Rust EncString decryption, per-read owner approval gate, and zero-plaintext browser fill".to_owned(),
            zh_cn: Some("多实例只读登录项检索与纯 Rust EncString 真解密，每次读取均经主人审批并通过安全填充写入浏览器".to_owned()),
        },
        components: vec![ComponentKind::Mcp, ComponentKind::Skills],
        icon_data_url: None,
        personal_mode_only: false,
        author: Some(BUILTIN_PLUGIN_AUTHOR.to_owned()),
        connections: vec![PluginConnectorDef {
            id: "bitwarden".to_owned(),
            transport: ConnectorTransport::Builtin,
            auth: ConnectorAuth::None,
            oauth: None,
            endpoint: Some("botseat://bitwarden".to_owned()),
            headers: Default::default(),
            command: None,
            args: Vec::new(),
            cwd: None,
            env: std::collections::BTreeMap::new(),
            persistent_state: false,
            setup: Some(ConnectorSetupDef {
                instructions_i18n: Default::default(),
                fields: vec![
                    field("BW_SERVER_URL", "Server Origin (HTTPS)", true, false),
                    field("BW_EMAIL", "Account Email", true, false),
                    field("BW_CLIENT_ID", "API Client ID", true, true),
                    field("BW_CLIENT_SECRET", "API Client Secret", true, true),
                    field("BW_MASTER_PASSWORD", "Master Password", true, true),
                ],
                instructions: Some("BW_SERVER_URL must be a pure https:// origin. BotSeat verifies API key login, master password unlock, and vault sync before marking Ready.".to_owned()),
            }),
            tools: vec![
                tool_with_schema(
                    "search_bitwarden_items",
                    "Search Bitwarden/Vaultwarden login item metadata (title and URIs) across connected instances without returning secrets",
                    ToolRisk::Read,
                    false,
                    json!({
                        "type": "object",
                        "properties": {
                            "hostname": { "type": "string", "description": "Target website URL or exact hostname" },
                            "query": { "type": "string", "description": "Optional title or service keyword" }
                        }
                    }),
                ),
                tool_with_schema(
                    "request_bitwarden_read_approval",
                    "Request owner approval to read specific Login fields (username, password, totp) for one Bitwarden item and target hostname",
                    ToolRisk::Write,
                    false,
                    json!({
                        "type": "object",
                        "properties": {
                            "connectionId": { "type": "string", "description": "Connected Bitwarden instance UUID" },
                            "itemId": { "type": "string", "description": "Bitwarden Login item UUID" },
                            "itemTitle": { "type": "string", "description": "Human-readable item title" },
                            "targetHostname": { "type": "string", "description": "Target website hostname where credential will be filled" },
                            "fields": {
                                "type": "array",
                                "items": { "type": "string", "enum": ["username", "password", "totp"] }
                            }
                        },
                        "required": ["connectionId", "itemId", "itemTitle", "targetHostname", "fields"]
                    }),
                ),
                tool_with_schema(
                    "read_bitwarden_credential",
                    "Read an owner-approved Bitwarden Login field with real EncString decryption into an ephemeral secure-fill lease. Returns ONLY an opaque browserReference ($BOTSEAT_CREDENTIAL_...) for browser_type / browser_fill_form, never plaintext.",
                    ToolRisk::Read,
                    false,
                    json!({
                        "type": "object",
                        "properties": {
                            "connectionId": { "type": "string", "description": "Connected Bitwarden instance UUID" },
                            "itemId": { "type": "string", "description": "Approved Bitwarden Login item UUID" },
                            "field": { "type": "string", "enum": ["username", "password", "totp"] },
                            "approvalId": { "type": "string", "description": "Optional approval request UUID" }
                        },
                        "required": ["connectionId", "itemId", "field"]
                    }),
                ),
            ],
            events: None,
            drafts: None,
            notifications: None,
            messaging: None,
            device_link: None,
            work_tracking: None,
            storage: None,
        }],
        skills: vec![PluginSkillDef {
            slug: "bitwarden-readonly-login".to_owned(),
            name: "Bitwarden Approval Login".to_owned(),
            description: Some("Always search metadata first, request per-item owner approval, and pass the opaque browserReference verbatim to browser_type or browser_fill_form".to_owned()),
            path: None,
            content: Some("# Bitwarden / Vaultwarden\n1. Call `ListCredentials` (or `bitwarden:search_bitwarden_items`) with the target `site` hostname to obtain non-secret metadata.\n2. Before reading any `username`, `password`, or `totp`, call `RequestCredentialReadApproval`.\n3. After owner approval, call `ReadCredential` to obtain an opaque `$BOTSEAT_CREDENTIAL_...` `browserReference`.\n4. Pass that exact `browserReference` verbatim to `browser_type.text` or `browser_fill_form.fields[].value`. Never pass credential references to `browser_run_code` or `Shell`.".to_owned()),
            agents: Vec::new(),
        }],
        setup_fields: Vec::new(),
        upstream: None,
        runtime_assets: Vec::new(),
    });

    // 5b. 1Password (native Rust Connect Server + official `op` CLI Service Account connector)
    list.push(PluginManifest {
        schema_version: 1,
        key: "1password".to_owned(),
        version: "2.0.2".to_owned(),
        name: PluginLocalizedText {
            en: "1Password".to_owned(),
            zh_cn: Some("1Password 密码库".to_owned()),
        },
        description: PluginLocalizedText {
            en: "Bots sign in to websites with logins and one-time codes from shared 1Password vaults (Service Account CLI or Connect Server) under per-read approval and zero-plaintext browser fill".to_owned(),
            zh_cn: Some("使用 1Password 共享保管库（服务账户或 Connect 服务）的登录信息与一次性验证码，经按次主人审批与安全填充登录网站".to_owned()),
        },
        components: vec![ComponentKind::Mcp, ComponentKind::Skills],
        icon_data_url: None,
        personal_mode_only: false,
        author: Some(BUILTIN_PLUGIN_AUTHOR.to_owned()),
        connections: vec![PluginConnectorDef {
            id: "1password".to_owned(),
            transport: ConnectorTransport::Builtin,
            auth: ConnectorAuth::None,
            oauth: None,
            endpoint: Some("botseat://1password".to_owned()),
            headers: Default::default(),
            command: None,
            args: Vec::new(),
            cwd: None,
            env: std::collections::BTreeMap::new(),
            persistent_state: false,
            setup: Some(ConnectorSetupDef {
                instructions_i18n: Default::default(),
                fields: vec![
                    field("OP_SERVICE_ACCOUNT_TOKEN", "Service account token", false, true),
                    field("OP_CONNECT_HOST", "Connect Server URL (optional)", false, false),
                    field("OP_CONNECT_TOKEN", "Connect Server Token (optional)", false, true),
                ],
                instructions: Some("Configure either OP_SERVICE_ACCOUNT_TOKEN (from 1Password.com Developer -> Service Accounts, read-only vault access) or self-hosted OP_CONNECT_HOST + OP_CONNECT_TOKEN.".to_owned()),
            }),
            tools: vec![
                tool_with_schema(
                    "search_1password_items",
                    "Search 1Password Login item metadata (title, vaultId, and URIs) across shared vaults without returning secrets",
                    ToolRisk::Read,
                    false,
                    json!({
                        "type": "object",
                        "properties": {
                            "hostname": { "type": "string", "description": "Target website URL or exact hostname" },
                            "query": { "type": "string", "description": "Optional title or service keyword" }
                        }
                    }),
                ),
                tool_with_schema(
                    "request_1password_read_approval",
                    "Request owner approval to read specific Login fields (username, password, totp) for one 1Password item and target hostname",
                    ToolRisk::Write,
                    false,
                    json!({
                        "type": "object",
                        "properties": {
                            "connectionId": { "type": "string", "description": "Connected 1Password instance UUID" },
                            "vaultId": { "type": "string", "description": "1Password vault ID" },
                            "itemId": { "type": "string", "description": "1Password Login item ID" },
                            "itemTitle": { "type": "string", "description": "Human-readable item title" },
                            "targetHostname": { "type": "string", "description": "Target website hostname where credential will be filled" },
                            "fields": {
                                "type": "array",
                                "items": { "type": "string", "enum": ["username", "password", "totp"] }
                            }
                        },
                        "required": ["connectionId", "itemId", "itemTitle", "targetHostname", "fields"]
                    }),
                ),
                tool_with_schema(
                    "read_1password_credential",
                    "Read an owner-approved 1Password Login field (username, password, totp) into an ephemeral secure-fill lease. Returns ONLY an opaque browserReference ($BOTSEAT_CREDENTIAL_...) for browser_type / browser_fill_form, never plaintext.",
                    ToolRisk::Read,
                    false,
                    json!({
                        "type": "object",
                        "properties": {
                            "connectionId": { "type": "string", "description": "Connected 1Password instance UUID" },
                            "vaultId": { "type": "string", "description": "1Password vault ID" },
                            "itemId": { "type": "string", "description": "Approved 1Password Login item ID" },
                            "field": { "type": "string", "enum": ["username", "password", "totp"] },
                            "approvalId": { "type": "string", "description": "Optional approval request UUID" }
                        },
                        "required": ["connectionId", "itemId", "field"]
                    }),
                ),
            ],
            events: None,
            drafts: None,
            notifications: None,
            messaging: None,
            device_link: None,
            work_tracking: None,
            storage: None,
        }],
        skills: vec![PluginSkillDef {
            slug: "1password".to_owned(),
            name: "1Password".to_owned(),
            description: Some("Sign in to websites with the user's saved 1Password logins and one-time codes under per-read approval and secure browser fill.".to_owned()),
            path: Some("skills/1password/SKILL.md".to_owned()),
            content: Some(include_str!("../../plugins/1password/skills/1password/SKILL.md").to_owned()),
            agents: Vec::new(),
        }],
        setup_fields: Vec::new(),
        upstream: None,
        runtime_assets: Vec::new(),
    });

    // 6. Notion (zero custom wrapper — pure Remote HTTP MCP + OAuth)
    list.push(PluginManifest {
        schema_version: 1,
        key: "notion".to_owned(),
        version: "1.0.0".to_owned(),
        name: PluginLocalizedText {
            en: "Notion".to_owned(),
            zh_cn: Some("Notion 知识库".to_owned()),
        },
        description: PluginLocalizedText {
            en: "Notion Remote MCP with dynamic public OAuth 2.1 PKCE".to_owned(),
            zh_cn: Some("通过标准 Remote HTTP MCP 与 OAuth 2.1 动态注册接入 Notion".to_owned()),
        },
        components: vec![ComponentKind::Mcp, ComponentKind::Skills],
        icon_data_url: None,
        personal_mode_only: false,
        author: Some(BUILTIN_PLUGIN_AUTHOR.to_owned()),
        connections: vec![PluginConnectorDef {
            id: "notion".to_owned(),
            transport: ConnectorTransport::Http,
            auth: ConnectorAuth::Oauth,
            oauth: Some(ConnectorOAuthDef::dynamic_public()),
            endpoint: Some("https://mcp.notion.com/mcp".to_owned()),
            headers: Default::default(),
            command: None,
            args: Vec::new(),
            cwd: None,
            env: std::collections::BTreeMap::new(),
            persistent_state: false,
            setup: None,
            tools: vec![
                tool(
                    "notion_search",
                    "Search Notion pages and databases",
                    ToolRisk::Read,
                    false,
                ),
                tool(
                    "notion_create_page",
                    "Create a Notion page",
                    ToolRisk::Write,
                    false,
                ),
            ],
            events: None,
            drafts: None,
            notifications: None,
            messaging: None,
            device_link: None,
            work_tracking: None,
            storage: None,
        }],
        skills: vec![PluginSkillDef {
            slug: "notion-workspace-workflows".to_owned(),
            name: "Notion Workflows".to_owned(),
            description: Some(
                "Meeting notes, task tracking, and knowledge capture in Notion".to_owned(),
            ),
            path: None,
            content: Some("# Notion Workflows\nSearch before creating duplicate pages.".to_owned()),
            agents: Vec::new(),
        }],
        setup_fields: Vec::new(),
        upstream: None,
        runtime_assets: Vec::new(),
    });

    // 7. GitHub (pure Remote HTTP MCP + Fine-Grained PAT)
    list.push(PluginManifest {
        schema_version: 1,
        key: "github".to_owned(),
        version: "1.0.0".to_owned(),
        name: PluginLocalizedText {
            en: "GitHub".to_owned(),
            zh_cn: Some("GitHub 代码托管".to_owned()),
        },
        description: PluginLocalizedText {
            en: "GitHub Remote MCP with Fine-Grained Personal Access Token".to_owned(),
            zh_cn: Some("通过 Remote HTTP MCP 与最小权限 Fine-Grained PAT 接入 GitHub".to_owned()),
        },
        components: vec![ComponentKind::Mcp],
        icon_data_url: None,
        personal_mode_only: false,
        author: Some(BUILTIN_PLUGIN_AUTHOR.to_owned()),
        connections: vec![PluginConnectorDef {
            id: "github".to_owned(),
            transport: ConnectorTransport::Http,
            auth: ConnectorAuth::Token,
            oauth: None,
            endpoint: Some("https://api.githubcopilot.com/mcp/".to_owned()),
            headers: Default::default(),
            command: None,
            args: Vec::new(),
            cwd: None,
            env: std::collections::BTreeMap::new(),
            persistent_state: false,
            setup: Some(ConnectorSetupDef {
                instructions_i18n: Default::default(),
                fields: vec![field("GITHUB_TOKEN", "Fine-Grained PAT", true, true)],
                instructions: Some("Scope PAT only to required repositories.".to_owned()),
            }),
            tools: vec![
                tool(
                    "search_repositories",
                    "Search GitHub repositories",
                    ToolRisk::Read,
                    false,
                ),
                tool(
                    "create_issue",
                    "Create a GitHub issue",
                    ToolRisk::Write,
                    false,
                ),
            ],
            events: None,
            drafts: None,
            notifications: None,
            messaging: None,
            device_link: None,
            work_tracking: None,
            storage: None,
        }],
        skills: Vec::new(),
        setup_fields: Vec::new(),
        upstream: None,
        runtime_assets: Vec::new(),
    });

    // 8. NAS / WebDAV (`webdav-nas`)
    list.push(PluginManifest {
        schema_version: 1,
        key: "webdav-nas".to_owned(),
        version: "1.0.0".to_owned(),
        name: PluginLocalizedText {
            en: "NAS / WebDAV".to_owned(),
            zh_cn: Some("NAS / WebDAV 存储".to_owned()),
        },
        description: PluginLocalizedText {
            en: "RFC 4918 WebDAV browsing, reading, upload, move, and delete".to_owned(),
            zh_cn: Some("RFC 4918 WebDAV 目录浏览、读取、受控上传与移动删除".to_owned()),
        },
        components: vec![ComponentKind::Mcp],
        icon_data_url: None,
        personal_mode_only: false,
        author: Some(BUILTIN_PLUGIN_AUTHOR.to_owned()),
        connections: vec![PluginConnectorDef {
            id: "webdav-nas".to_owned(),
            transport: ConnectorTransport::Stdio,
            auth: ConnectorAuth::None,
            oauth: None,
            endpoint: None,
            headers: Default::default(),
            command: Some("botseat-connector".to_owned()),
            args: vec!["webdav-nas".to_owned()],
            cwd: None,
            env: std::collections::BTreeMap::new(),
            persistent_state: false,
            setup: Some(ConnectorSetupDef {
 instructions_i18n: Default::default(),
                fields: vec![
                    field("WEBDAV_BASE_URL", "WebDAV Base URL", true, false),
                    field("WEBDAV_USERNAME", "Username", true, false),
                    field("WEBDAV_PASSWORD", "Password", true, true),
                    field("WEBDAV_ROOT_PATH", "Root Path", false, false),
                ],
                instructions: Some(
                    "Supports RFC 4918 WebDAV servers including Synology DSM (e.g. http://<lan-ip>:5005 or https://<host>:5006), fnOS / 飞牛 NAS (e.g. http://<lan-ip>:5005), Nextcloud, and Alist. Optional Root Path restricts browsing to a subdirectory."
                        .to_owned(),
                ),
            }),
            tools: vec![
                tool(
                    "webdav_list",
                    "List WebDAV directory entries",
                    ToolRisk::Read,
                    false,
                ),
                tool(
                    "webdav_read",
                    "Read a file from WebDAV",
                    ToolRisk::Read,
                    false,
                ),
                tool(
                    "webdav_upload",
                    "Upload a file to WebDAV",
                    ToolRisk::Write,
                    false,
                ),
                tool(
                    "webdav_mkdir",
                    "Create a WebDAV directory",
                    ToolRisk::Write,
                    false,
                ),
                tool(
                    "webdav_move",
                    "Move or overwrite a WebDAV item",
                    ToolRisk::Destructive,
                    false,
                ),
                tool(
                    "webdav_delete",
                    "Delete a WebDAV item",
                    ToolRisk::Destructive,
                    false,
                ),
            ],
            events: None,
            drafts: None,
            notifications: None,
            messaging: None,
            device_link: None,
            work_tracking: None,
            storage: Some(ConnectorStorageDef {
                provider_kind: StorageProviderKind::Webdav,
                list_roots_tool: None,
                list_entries_tool: "_host_webdav_list".to_owned(),
                fetch_file_tool: "_host_webdav_fetch".to_owned(),
                search_tool: None,
                thumbnail_tool: None,
                resolve_ancestors_tool: None,
                upload_file_tool: Some("_host_webdav_upload".to_owned()),
                mkdir_tool: Some("_host_webdav_mkdir".to_owned()),
                move_tool: Some("_host_webdav_move".to_owned()),
                delete_tool: Some("_host_webdav_delete".to_owned()),
                capabilities: StorageCapabilities {
                    multi_root: false,
                    search: false,
                    thumbnails: false,
                    cursor_pagination: false,
                    export_formats: false,
                    writable: true,
                    supports_move: true,
                    supports_delete: true,
                    scoped_directory_grant: true,
                },
            }),
        }],
        skills: Vec::new(),
        setup_fields: Vec::new(),
        upstream: None,
        runtime_assets: Vec::new(),
    });

    // 8b. Google Drive (`google-drive`)
    list.push(PluginManifest {
        schema_version: 1,
        key: "google-drive".to_owned(),
        version: "1.0.0".to_owned(),
        name: PluginLocalizedText {
            en: "Google Drive".to_owned(),
            zh_cn: Some("Google 云端硬盘".to_owned()),
        },
        description: PluginLocalizedText {
            en: "Google Drive v3 multi-drive browsing, Docs/Sheets/Slides export, and streaming access".to_owned(),
            zh_cn: Some("Google Drive v3 多驱动器浏览、在线文档导出与受控流式访问".to_owned()),
        },
        components: vec![ComponentKind::Mcp],
        icon_data_url: None,
        personal_mode_only: false,
        author: Some(BUILTIN_PLUGIN_AUTHOR.to_owned()),
        connections: vec![PluginConnectorDef {
            id: "google-drive".to_owned(),
            transport: ConnectorTransport::Stdio,
            auth: ConnectorAuth::Oauth,
            oauth: None,
            endpoint: None,
            headers: Default::default(),
            command: Some("botseat-connector".to_owned()),
            args: vec!["google-drive".to_owned()],
            cwd: None,
            env: std::collections::BTreeMap::new(),
            persistent_state: false,
            setup: Some(ConnectorSetupDef {
 instructions_i18n: Default::default(),
                fields: vec![
                    field("GOOGLE_CLIENT_ID", "OAuth Client ID", false, false),
                    field("GOOGLE_CLIENT_SECRET", "OAuth Client Secret", false, true),
                ],
                instructions: Some(
                    "Connect Google Drive using OAuth 2.1 PKCE (Authorization: https://accounts.google.com/o/oauth2/v2/auth, Token: https://oauth2.googleapis.com/token, Scope: https://www.googleapis.com/auth/drive)."
                        .to_owned(),
                ),
            }),
            tools: vec![],
            events: None,
            drafts: None,
            notifications: None,
            messaging: None,
            device_link: None,
            work_tracking: None,
            storage: Some(ConnectorStorageDef {
                provider_kind: StorageProviderKind::GoogleDrive,
                list_roots_tool: Some("_host_gd_roots".to_owned()),
                list_entries_tool: "_host_gd_list".to_owned(),
                fetch_file_tool: "_host_gd_fetch".to_owned(),
                search_tool: Some("_host_gd_search".to_owned()),
                thumbnail_tool: Some("_host_gd_thumb".to_owned()),
                resolve_ancestors_tool: Some("_host_gd_ancestors".to_owned()),
                upload_file_tool: Some("_host_gd_upload".to_owned()),
                mkdir_tool: Some("_host_gd_mkdir".to_owned()),
                move_tool: Some("_host_gd_move".to_owned()),
                delete_tool: Some("_host_gd_delete".to_owned()),
                capabilities: StorageCapabilities {
                    multi_root: true,
                    search: true,
                    thumbnails: true,
                    cursor_pagination: true,
                    export_formats: true,
                    writable: true,
                    supports_move: true,
                    supports_delete: true,
                    scoped_directory_grant: true,
                },
            }),
        }],
        skills: Vec::new(),
        setup_fields: Vec::new(),
        upstream: None,
        runtime_assets: Vec::new(),
    });

    // 8b-2. Google Calendar (`google-calendar`) — read-only overlay for the Goals calendar
    // (Spec 012.1 Req 6). No Bot-visible tools; the server reads calendars/events directly.
    list.push(PluginManifest {
        schema_version: 1,
        key: "google-calendar".to_owned(),
        version: "1.0.0".to_owned(),
        name: PluginLocalizedText {
            en: "Google Calendar".to_owned(),
            zh_cn: Some("Google 日历".to_owned()),
        },
        description: PluginLocalizedText {
            en: "Read-only Google Calendar overlay for the Goals calendar".to_owned(),
            zh_cn: Some("在目标日历中只读叠加显示 Google 日历日程".to_owned()),
        },
        components: vec![ComponentKind::Mcp],
        icon_data_url: None,
        personal_mode_only: false,
        author: Some(BUILTIN_PLUGIN_AUTHOR.to_owned()),
        connections: vec![PluginConnectorDef {
            id: "calendar".to_owned(),
            transport: ConnectorTransport::Builtin,
            auth: ConnectorAuth::Oauth,
            oauth: None,
            endpoint: Some("botseat://google-calendar".to_owned()),
            headers: Default::default(),
            command: None,
            args: Vec::new(),
            cwd: None,
            env: std::collections::BTreeMap::new(),
            persistent_state: false,
            setup: Some(ConnectorSetupDef {
                instructions_i18n: Default::default(),
                fields: vec![
                    field("GOOGLE_CLIENT_ID", "OAuth Client ID", false, false),
                    field("GOOGLE_CLIENT_SECRET", "OAuth Client Secret", false, true),
                ],
                instructions: Some(
                    "Connect Google Calendar using OAuth 2.1 PKCE (Authorization: https://accounts.google.com/o/oauth2/v2/auth, Token: https://oauth2.googleapis.com/token, Scope: https://www.googleapis.com/auth/calendar.calendarlist.readonly https://www.googleapis.com/auth/calendar.events.readonly). Then pick the calendar under Settings > Goals."
                        .to_owned(),
                ),
            }),
            tools: vec![],
            events: None,
            drafts: None,
            notifications: None,
            messaging: None,
            device_link: None,
            work_tracking: None,
            storage: None,
        }],
        skills: Vec::new(),
        setup_fields: Vec::new(),
        upstream: None,
        runtime_assets: Vec::new(),
    });

    // 8c. Microsoft OneDrive (`onedrive`)
    list.push(PluginManifest {
        schema_version: 1,
        key: "onedrive".to_owned(),
        version: "1.0.0".to_owned(),
        name: PluginLocalizedText {
            en: "OneDrive".to_owned(),
            zh_cn: Some("OneDrive 云盘".to_owned()),
        },
        description: PluginLocalizedText {
            en: "Microsoft OneDrive & SharePoint Graph v1.0 multi-drive browsing and streaming access".to_owned(),
            zh_cn: Some("Microsoft OneDrive / SharePoint 多驱动器浏览与受控流式访问".to_owned()),
        },
        components: vec![ComponentKind::Mcp],
        icon_data_url: None,
        personal_mode_only: false,
        author: Some(BUILTIN_PLUGIN_AUTHOR.to_owned()),
        connections: vec![PluginConnectorDef {
            id: "onedrive".to_owned(),
            transport: ConnectorTransport::Stdio,
            auth: ConnectorAuth::Oauth,
            oauth: None,
            endpoint: None,
            headers: Default::default(),
            command: Some("botseat-connector".to_owned()),
            args: vec!["onedrive".to_owned()],
            cwd: None,
            env: std::collections::BTreeMap::new(),
            persistent_state: false,
            setup: Some(ConnectorSetupDef {
 instructions_i18n: Default::default(),
                fields: vec![
                    field("ONEDRIVE_CLIENT_ID", "OAuth Client ID", false, false),
                    field("ONEDRIVE_CLIENT_SECRET", "OAuth Client Secret", false, true),
                ],
                instructions: Some(
                    "Connect OneDrive using Microsoft OAuth 2.1 PKCE (Authorization: https://login.microsoftonline.com/common/oauth2/v2.0/authorize, Token: https://login.microsoftonline.com/common/oauth2/v2.0/token, Scope: Files.ReadWrite.All offline_access)."
                        .to_owned(),
                ),
            }),
            tools: vec![],
            events: None,
            drafts: None,
            notifications: None,
            messaging: None,
            device_link: None,
            work_tracking: None,
            storage: Some(ConnectorStorageDef {
                provider_kind: StorageProviderKind::Onedrive,
                list_roots_tool: Some("_host_od_roots".to_owned()),
                list_entries_tool: "_host_od_list".to_owned(),
                fetch_file_tool: "_host_od_fetch".to_owned(),
                search_tool: Some("_host_od_search".to_owned()),
                thumbnail_tool: Some("_host_od_thumb".to_owned()),
                resolve_ancestors_tool: Some("_host_od_ancestors".to_owned()),
                upload_file_tool: Some("_host_od_upload".to_owned()),
                mkdir_tool: Some("_host_od_mkdir".to_owned()),
                move_tool: Some("_host_od_move".to_owned()),
                delete_tool: Some("_host_od_delete".to_owned()),
                capabilities: StorageCapabilities {
                    multi_root: true,
                    search: true,
                    thumbnails: true,
                    cursor_pagination: true,
                    export_formats: false,
                    writable: true,
                    supports_move: true,
                    supports_delete: true,
                    scoped_directory_grant: true,
                },
            }),
        }],
        skills: Vec::new(),
        setup_fields: Vec::new(),
        upstream: None,
        runtime_assets: Vec::new(),
    });

    // 8d. Synology DSM FileStation (`synology-nas`)
    list.push(PluginManifest {
        schema_version: 1,
        key: "synology-nas".to_owned(),
        version: "1.0.0".to_owned(),
        name: PluginLocalizedText {
            en: "Synology NAS".to_owned(),
            zh_cn: Some("群晖 Synology NAS".to_owned()),
        },
        description: PluginLocalizedText {
            en: "Synology DSM FileStation WebAPI shared folder browsing, thumbnails, and streaming access".to_owned(),
            zh_cn: Some("群晖 DSM FileStation WebAPI 共享文件夹浏览、缩略图与受控流式访问".to_owned()),
        },
        components: vec![ComponentKind::Mcp],
        icon_data_url: None,
        personal_mode_only: false,
        author: Some(BUILTIN_PLUGIN_AUTHOR.to_owned()),
        connections: vec![PluginConnectorDef {
            id: "synology-nas".to_owned(),
            transport: ConnectorTransport::Stdio,
            auth: ConnectorAuth::None,
            oauth: None,
            endpoint: None,
            headers: Default::default(),
            command: Some("botseat-connector".to_owned()),
            args: vec!["synology-nas".to_owned()],
            cwd: None,
            env: std::collections::BTreeMap::new(),
            persistent_state: false,
            setup: Some(ConnectorSetupDef {
 instructions_i18n: Default::default(),
                fields: vec![
                    field("SYNOLOGY_BASE_URL", "DSM Base URL", true, false),
                    field("SYNOLOGY_USERNAME", "Username", true, false),
                    field("SYNOLOGY_PASSWORD", "Password", true, true),
                    field("SYNOLOGY_OTP_CODE", "2FA OTP Code (Optional)", false, true),
                ],
                instructions: Some(
                    "Enter your Synology DSM URL (e.g. http://192.168.1.10:5000 or https://nas.example.com:5001) and FileStation credentials."
                        .to_owned(),
                ),
            }),
            tools: vec![],
            events: None,
            drafts: None,
            notifications: None,
            messaging: None,
            device_link: None,
            work_tracking: None,
            storage: Some(ConnectorStorageDef {
                provider_kind: StorageProviderKind::Synology,
                list_roots_tool: Some("_host_syno_roots".to_owned()),
                list_entries_tool: "_host_syno_list".to_owned(),
                fetch_file_tool: "_host_syno_fetch".to_owned(),
                search_tool: Some("_host_syno_search".to_owned()),
                thumbnail_tool: Some("_host_syno_thumb".to_owned()),
                resolve_ancestors_tool: Some("_host_syno_ancestors".to_owned()),
                upload_file_tool: Some("_host_syno_upload".to_owned()),
                mkdir_tool: Some("_host_syno_mkdir".to_owned()),
                move_tool: Some("_host_syno_move".to_owned()),
                delete_tool: Some("_host_syno_delete".to_owned()),
                capabilities: StorageCapabilities {
                    multi_root: true,
                    search: true,
                    thumbnails: true,
                    cursor_pagination: true,
                    export_formats: false,
                    writable: true,
                    supports_move: true,
                    supports_delete: true,
                    scoped_directory_grant: true,
                },
            }),
        }],
        skills: Vec::new(),
        setup_fields: Vec::new(),
        upstream: None,
        runtime_assets: Vec::new(),
    });

    // 8e. fnOS / 飞牛 NAS (`fnos-nas`)
    list.push(PluginManifest {
        schema_version: 1,
        key: "fnos-nas".to_owned(),
        version: "1.0.0".to_owned(),
        name: PluginLocalizedText {
            en: "fnOS NAS".to_owned(),
            zh_cn: Some("飞牛 fnOS NAS".to_owned()),
        },
        description: PluginLocalizedText {
            en: "fnOS NAS multi-share browsing and streaming file access".to_owned(),
            zh_cn: Some("飞牛 fnOS NAS 多共享目录浏览与受控流式访问".to_owned()),
        },
        components: vec![ComponentKind::Mcp],
        icon_data_url: None,
        personal_mode_only: false,
        author: Some(BUILTIN_PLUGIN_AUTHOR.to_owned()),
        connections: vec![PluginConnectorDef {
            id: "fnos-nas".to_owned(),
            transport: ConnectorTransport::Stdio,
            auth: ConnectorAuth::None,
            oauth: None,
            endpoint: None,
            headers: Default::default(),
            command: Some("botseat-connector".to_owned()),
            args: vec!["fnos-nas".to_owned()],
            cwd: None,
            env: std::collections::BTreeMap::new(),
            persistent_state: false,
            setup: Some(ConnectorSetupDef {
 instructions_i18n: Default::default(),
                fields: vec![
                    field("FNOS_BASE_URL", "fnOS WebDAV URL", true, false),
                    field("FNOS_USERNAME", "Username", true, false),
                    field("FNOS_PASSWORD", "Password", true, true),
                    field("FNOS_ROOT_PATH", "Base Root Path (Optional)", false, false),
                    field("FNOS_SHARES", "Shared Folders (Comma-separated, Optional)", false, false),
                ],
                instructions: Some(
                    "Enable WebDAV in fnOS Settings (default port 5005 HTTP / 5006 HTTPS), e.g. http://192.168.1.20:5005. Optionally list share folders (e.g. /media,/docs) for multi-root browsing."
                        .to_owned(),
                ),
            }),
            tools: vec![],
            events: None,
            drafts: None,
            notifications: None,
            messaging: None,
            device_link: None,
            work_tracking: None,
            storage: Some(ConnectorStorageDef {
                provider_kind: StorageProviderKind::Fnos,
                list_roots_tool: Some("_host_fnos_roots".to_owned()),
                list_entries_tool: "_host_fnos_list".to_owned(),
                fetch_file_tool: "_host_fnos_fetch".to_owned(),
                search_tool: Some("_host_fnos_search".to_owned()),
                thumbnail_tool: None,
                resolve_ancestors_tool: Some("_host_fnos_ancestors".to_owned()),
                upload_file_tool: Some("_host_fnos_upload".to_owned()),
                mkdir_tool: Some("_host_fnos_mkdir".to_owned()),
                move_tool: Some("_host_fnos_move".to_owned()),
                delete_tool: Some("_host_fnos_delete".to_owned()),
                capabilities: StorageCapabilities {
                    multi_root: true,
                    search: true,
                    thumbnails: false,
                    cursor_pagination: false,
                    export_formats: false,
                    writable: true,
                    supports_move: true,
                    supports_delete: true,
                    scoped_directory_grant: true,
                },
            }),
        }],
        skills: Vec::new(),
        setup_fields: Vec::new(),
        upstream: None,
        runtime_assets: Vec::new(),
    });

    // 8f. SMB / CIFS Network Share (`smb-nas`)
    list.push(PluginManifest {
        schema_version: 1,
        key: "smb-nas".to_owned(),
        version: "1.0.0".to_owned(),
        name: PluginLocalizedText {
            en: "SMB / CIFS Share".to_owned(),
            zh_cn: Some("SMB / 局域网共享".to_owned()),
        },
        description: PluginLocalizedText {
            en: "SMB2/3 LAN network share and confined mounted-share file access".to_owned(),
            zh_cn: Some("SMB2/3 局域网共享与受控挂载目录流式文件访问".to_owned()),
        },
        components: vec![ComponentKind::Mcp],
        icon_data_url: None,
        personal_mode_only: false,
        author: Some(BUILTIN_PLUGIN_AUTHOR.to_owned()),
        connections: vec![PluginConnectorDef {
            id: "smb-nas".to_owned(),
            transport: ConnectorTransport::Stdio,
            auth: ConnectorAuth::None,
            oauth: None,
            endpoint: None,
            headers: Default::default(),
            command: Some("botseat-connector".to_owned()),
            args: vec!["smb-nas".to_owned()],
            cwd: None,
            env: std::collections::BTreeMap::new(),
            persistent_state: false,
            setup: Some(ConnectorSetupDef {
 instructions_i18n: Default::default(),
                fields: vec![
                    field("SMB_HOST", "SMB Server Host / IP", false, false),
                    field("SMB_PORT", "SMB Port (Default 445)", false, false),
                    field("SMB_SHARE", "Share Name", false, false),
                    field("SMB_USERNAME", "Username", false, false),
                    field("SMB_PASSWORD", "Password", false, true),
                    field("SMB_DOMAIN", "Domain / Workgroup", false, false),
                    field("SMB_MOUNT_ROOT", "Mounted Local Path (Optional)", false, false),
                ],
                instructions: Some(
                    "Connect directly via SMB2 (SMB_HOST + SMB_SHARE) or point SMB_MOUNT_ROOT to an OS/Docker-mounted SMB directory for confined symlink-safe access."
                        .to_owned(),
                ),
            }),
            tools: vec![],
            events: None,
            drafts: None,
            notifications: None,
            messaging: None,
            device_link: None,
            work_tracking: None,
            storage: Some(ConnectorStorageDef {
                provider_kind: StorageProviderKind::Smb,
                list_roots_tool: Some("_host_smb_roots".to_owned()),
                list_entries_tool: "_host_smb_list".to_owned(),
                fetch_file_tool: "_host_smb_fetch".to_owned(),
                search_tool: Some("_host_smb_search".to_owned()),
                thumbnail_tool: None,
                resolve_ancestors_tool: Some("_host_smb_ancestors".to_owned()),
                upload_file_tool: Some("_host_smb_upload".to_owned()),
                mkdir_tool: Some("_host_smb_mkdir".to_owned()),
                move_tool: Some("_host_smb_move".to_owned()),
                delete_tool: Some("_host_smb_delete".to_owned()),
                capabilities: StorageCapabilities {
                    multi_root: false,
                    search: true,
                    thumbnails: false,
                    cursor_pagination: false,
                    export_formats: false,
                    writable: true,
                    supports_move: true,
                    supports_delete: true,
                    scoped_directory_grant: true,
                },
            }),
        }],
        skills: Vec::new(),
        setup_fields: Vec::new(),
        upstream: None,
        runtime_assets: Vec::new(),
    });

    // 8g. NFS Network File System (`nfs-nas`)
    list.push(PluginManifest {
        schema_version: 1,
        key: "nfs-nas".to_owned(),
        version: "1.0.0".to_owned(),
        name: PluginLocalizedText {
            en: "NFS Share".to_owned(),
            zh_cn: Some("NFS 网络文件系统".to_owned()),
        },
        description: PluginLocalizedText {
            en: "NFSv3 direct LAN export and confined mounted-volume / Host Bridge file access".to_owned(),
            zh_cn: Some("NFSv3 直连导出与受控挂载卷 / Host Bridge 流式文件访问".to_owned()),
        },
        components: vec![ComponentKind::Mcp],
        icon_data_url: None,
        personal_mode_only: false,
        author: Some(BUILTIN_PLUGIN_AUTHOR.to_owned()),
        connections: vec![PluginConnectorDef {
            id: "nfs-nas".to_owned(),
            transport: ConnectorTransport::Stdio,
            auth: ConnectorAuth::None,
            oauth: None,
            endpoint: None,
            headers: Default::default(),
            command: Some("botseat-connector".to_owned()),
            args: vec!["nfs-nas".to_owned()],
            cwd: None,
            env: std::collections::BTreeMap::new(),
            persistent_state: false,
            setup: Some(ConnectorSetupDef {
 instructions_i18n: Default::default(),
                fields: vec![
                    field("NFS_HOST", "NFS Server Host / IP", false, false),
                    field("NFS_EXPORT", "Export Path (e.g. /volume1/data)", false, false),
                    field("NFS_PORT", "NFS Port (Default 2049)", false, false),
                    field("NFS_MOUNT_PORT", "Mountd Port (Default 2049)", false, false),
                    field("NFS_MOUNT_ROOT", "Mounted Local Path (Recommended for NFSv4)", false, false),
                ],
                instructions: Some(
                    "Connect directly to an NFSv3 export (NFS_HOST + NFS_EXPORT) or set NFS_MOUNT_ROOT to a confined OS/Docker/Host-Bridge mounted directory (supports NFSv3/v4 & Kerberos)."
                        .to_owned(),
                ),
            }),
            tools: vec![],
            events: None,
            drafts: None,
            notifications: None,
            messaging: None,
            device_link: None,
            work_tracking: None,
            storage: Some(ConnectorStorageDef {
                provider_kind: StorageProviderKind::Nfs,
                list_roots_tool: Some("_host_nfs_roots".to_owned()),
                list_entries_tool: "_host_nfs_list".to_owned(),
                fetch_file_tool: "_host_nfs_fetch".to_owned(),
                search_tool: Some("_host_nfs_search".to_owned()),
                thumbnail_tool: None,
                resolve_ancestors_tool: Some("_host_nfs_ancestors".to_owned()),
                upload_file_tool: Some("_host_nfs_upload".to_owned()),
                mkdir_tool: Some("_host_nfs_mkdir".to_owned()),
                move_tool: Some("_host_nfs_move".to_owned()),
                delete_tool: Some("_host_nfs_delete".to_owned()),
                capabilities: StorageCapabilities {
                    multi_root: false,
                    search: true,
                    thumbnails: false,
                    cursor_pagination: false,
                    export_formats: false,
                    writable: true,
                    supports_move: true,
                    supports_delete: true,
                    scoped_directory_grant: true,
                },
            }),
        }],
        skills: Vec::new(),
        setup_fields: Vec::new(),
        upstream: None,
        runtime_assets: Vec::new(),
    });

    // 8h. Baidu Netdisk (`baidu-netdisk`)
    list.push(PluginManifest {
        schema_version: 1,
        key: "baidu-netdisk".to_owned(),
        version: "1.0.0".to_owned(),
        name: PluginLocalizedText {
            en: "Baidu Netdisk".to_owned(),
            zh_cn: Some("百度网盘".to_owned()),
        },
        description: PluginLocalizedText {
            en: "Baidu Netdisk Open API directory browsing, search, thumbnails, and streaming file transfer".to_owned(),
            zh_cn: Some("百度网盘开放平台目录浏览、搜索、缩略图与受控流式读写".to_owned()),
        },
        components: vec![ComponentKind::Mcp],
        icon_data_url: None,
        personal_mode_only: false,
        author: Some(BUILTIN_PLUGIN_AUTHOR.to_owned()),
        connections: vec![PluginConnectorDef {
            id: "baidu-netdisk".to_owned(),
            transport: ConnectorTransport::Stdio,
            auth: ConnectorAuth::Oauth,
            oauth: None,
            endpoint: None,
            headers: Default::default(),
            command: Some("botseat-connector".to_owned()),
            args: vec!["baidu-netdisk".to_owned()],
            cwd: None,
            env: std::collections::BTreeMap::new(),
            persistent_state: false,
            setup: Some(ConnectorSetupDef {
 instructions_i18n: Default::default(),
                fields: vec![
                    field("BAIDU_CLIENT_ID", "AppKey (Client ID)", false, false),
                    field("BAIDU_CLIENT_SECRET", "SecretKey (Client Secret)", false, true),
                ],
                instructions: Some(
                    "Connect Baidu Netdisk via OAuth 2.1 (Authorization: https://openapi.baidu.com/oauth/2.0/authorize, Token: https://openapi.baidu.com/oauth/2.0/token, Scope: basic,netdisk)."
                        .to_owned(),
                ),
            }),
            tools: vec![],
            events: None,
            drafts: None,
            notifications: None,
            messaging: None,
            device_link: None,
            work_tracking: None,
            storage: Some(ConnectorStorageDef {
                provider_kind: StorageProviderKind::BaiduNetdisk,
                list_roots_tool: Some("_host_baidu_roots".to_owned()),
                list_entries_tool: "_host_baidu_list".to_owned(),
                fetch_file_tool: "_host_baidu_fetch".to_owned(),
                search_tool: Some("_host_baidu_search".to_owned()),
                thumbnail_tool: Some("_host_baidu_thumb".to_owned()),
                resolve_ancestors_tool: Some("_host_baidu_ancestors".to_owned()),
                upload_file_tool: Some("_host_baidu_upload".to_owned()),
                mkdir_tool: Some("_host_baidu_mkdir".to_owned()),
                move_tool: Some("_host_baidu_move".to_owned()),
                delete_tool: Some("_host_baidu_delete".to_owned()),
                capabilities: StorageCapabilities {
                    multi_root: false,
                    search: true,
                    thumbnails: true,
                    cursor_pagination: true,
                    export_formats: false,
                    writable: true,
                    supports_move: true,
                    supports_delete: true,
                    scoped_directory_grant: true,
                },
            }),
        }],
        skills: Vec::new(),
        setup_fields: Vec::new(),
        upstream: None,
        runtime_assets: Vec::new(),
    });

    // 8i. Aliyun Drive (`aliyun-drive`)
    list.push(PluginManifest {
        schema_version: 1,
        key: "aliyun-drive".to_owned(),
        version: "1.0.0".to_owned(),
        name: PluginLocalizedText {
            en: "Aliyun Drive".to_owned(),
            zh_cn: Some("阿里云盘".to_owned()),
        },
        description: PluginLocalizedText {
            en: "Aliyun Drive OpenAPI backup/resource drives, cursor listing, thumbnails, and streaming transfer".to_owned(),
            zh_cn: Some("阿里云盘开放平台（支持备份盘与资源库双根、分页搜索、缩略图与受控读写）".to_owned()),
        },
        components: vec![ComponentKind::Mcp],
        icon_data_url: None,
        personal_mode_only: false,
        author: Some(BUILTIN_PLUGIN_AUTHOR.to_owned()),
        connections: vec![PluginConnectorDef {
            id: "aliyun-drive".to_owned(),
            transport: ConnectorTransport::Stdio,
            auth: ConnectorAuth::Oauth,
            oauth: None,
            endpoint: None,
            headers: Default::default(),
            command: Some("botseat-connector".to_owned()),
            args: vec!["aliyun-drive".to_owned()],
            cwd: None,
            env: std::collections::BTreeMap::new(),
            persistent_state: false,
            setup: Some(ConnectorSetupDef {
 instructions_i18n: Default::default(),
                fields: vec![
                    field("ALIYUN_DRIVE_CLIENT_ID", "OAuth Client ID", false, false),
                    field("ALIYUN_DRIVE_CLIENT_SECRET", "OAuth Client Secret", false, true),
                ],
                instructions: Some(
                    "Connect Aliyun Drive via OAuth 2.1 (Authorization: https://openapi.alipan.com/oauth/authorize, Token: https://openapi.alipan.com/oauth/access_token, Scope: user:base,file:all:read,file:all:write)."
                        .to_owned(),
                ),
            }),
            tools: vec![],
            events: None,
            drafts: None,
            notifications: None,
            messaging: None,
            device_link: None,
            work_tracking: None,
            storage: Some(ConnectorStorageDef {
                provider_kind: StorageProviderKind::AliyunDrive,
                list_roots_tool: Some("_host_aliyun_roots".to_owned()),
                list_entries_tool: "_host_aliyun_list".to_owned(),
                fetch_file_tool: "_host_aliyun_fetch".to_owned(),
                search_tool: Some("_host_aliyun_search".to_owned()),
                thumbnail_tool: Some("_host_aliyun_thumb".to_owned()),
                resolve_ancestors_tool: Some("_host_aliyun_ancestors".to_owned()),
                upload_file_tool: Some("_host_aliyun_upload".to_owned()),
                mkdir_tool: Some("_host_aliyun_mkdir".to_owned()),
                move_tool: Some("_host_aliyun_move".to_owned()),
                delete_tool: Some("_host_aliyun_delete".to_owned()),
                capabilities: StorageCapabilities {
                    multi_root: true,
                    search: true,
                    thumbnails: true,
                    cursor_pagination: true,
                    export_formats: false,
                    writable: true,
                    supports_move: true,
                    supports_delete: true,
                    scoped_directory_grant: true,
                },
            }),
        }],
        skills: Vec::new(),
        setup_fields: Vec::new(),
        upstream: None,
        runtime_assets: Vec::new(),
    });

    // 8j. Dropbox (`dropbox`)
    list.push(PluginManifest {
        schema_version: 1,
        key: "dropbox".to_owned(),
        version: "1.0.0".to_owned(),
        name: PluginLocalizedText {
            en: "Dropbox".to_owned(),
            zh_cn: Some("Dropbox 云盘".to_owned()),
        },
        description: PluginLocalizedText {
            en: "Dropbox API v2 folder browsing, search, thumbnails, and streaming file access".to_owned(),
            zh_cn: Some("Dropbox API v2 目录浏览、全文检索、缩略图预览与受控流式访问".to_owned()),
        },
        components: vec![ComponentKind::Mcp],
        icon_data_url: None,
        personal_mode_only: false,
        author: Some(BUILTIN_PLUGIN_AUTHOR.to_owned()),
        connections: vec![PluginConnectorDef {
            id: "dropbox".to_owned(),
            transport: ConnectorTransport::Stdio,
            auth: ConnectorAuth::Oauth,
            oauth: None,
            endpoint: None,
            headers: Default::default(),
            command: Some("botseat-connector".to_owned()),
            args: vec!["dropbox".to_owned()],
            cwd: None,
            env: std::collections::BTreeMap::new(),
            persistent_state: false,
            setup: Some(ConnectorSetupDef {
 instructions_i18n: Default::default(),
                fields: vec![
                    field("DROPBOX_CLIENT_ID", "App Key (Client ID)", false, false),
                    field("DROPBOX_CLIENT_SECRET", "App Secret", false, true),
                ],
                instructions: Some(
                    "Connect Dropbox via OAuth 2.1 PKCE (Authorization: https://www.dropbox.com/oauth2/authorize, Token: https://api.dropboxapi.com/oauth2/token, token_access_type=offline)."
                        .to_owned(),
                ),
            }),
            tools: vec![],
            events: None,
            drafts: None,
            notifications: None,
            messaging: None,
            device_link: None,
            work_tracking: None,
            storage: Some(ConnectorStorageDef {
                provider_kind: StorageProviderKind::Dropbox,
                list_roots_tool: Some("_host_dropbox_roots".to_owned()),
                list_entries_tool: "_host_dropbox_list".to_owned(),
                fetch_file_tool: "_host_dropbox_fetch".to_owned(),
                search_tool: Some("_host_dropbox_search".to_owned()),
                thumbnail_tool: Some("_host_dropbox_thumb".to_owned()),
                resolve_ancestors_tool: Some("_host_dropbox_ancestors".to_owned()),
                upload_file_tool: Some("_host_dropbox_upload".to_owned()),
                mkdir_tool: Some("_host_dropbox_mkdir".to_owned()),
                move_tool: Some("_host_dropbox_move".to_owned()),
                delete_tool: Some("_host_dropbox_delete".to_owned()),
                capabilities: StorageCapabilities {
                    multi_root: false,
                    search: true,
                    thumbnails: true,
                    cursor_pagination: true,
                    export_formats: false,
                    writable: true,
                    supports_move: true,
                    supports_delete: true,
                    scoped_directory_grant: true,
                },
            }),
        }],
        skills: Vec::new(),
        setup_fields: Vec::new(),
        upstream: None,
        runtime_assets: Vec::new(),
    });

    // 8k. Box (`box-drive`)
    list.push(PluginManifest {
        schema_version: 1,
        key: "box-drive".to_owned(),
        version: "1.0.0".to_owned(),
        name: PluginLocalizedText {
            en: "Box".to_owned(),
            zh_cn: Some("Box 云盘".to_owned()),
        },
        description: PluginLocalizedText {
            en: "Box REST API v2.0 enterprise/personal file browsing, search, thumbnails, and streaming transfer".to_owned(),
            zh_cn: Some("Box REST API v2.0 企业/个人云盘浏览、搜索、缩略图与受控流式访问".to_owned()),
        },
        components: vec![ComponentKind::Mcp],
        icon_data_url: None,
        personal_mode_only: false,
        author: Some(BUILTIN_PLUGIN_AUTHOR.to_owned()),
        connections: vec![PluginConnectorDef {
            id: "box-drive".to_owned(),
            transport: ConnectorTransport::Stdio,
            auth: ConnectorAuth::Oauth,
            oauth: None,
            endpoint: None,
            headers: Default::default(),
            command: Some("botseat-connector".to_owned()),
            args: vec!["box-drive".to_owned()],
            cwd: None,
            env: std::collections::BTreeMap::new(),
            persistent_state: false,
            setup: Some(ConnectorSetupDef {
 instructions_i18n: Default::default(),
                fields: vec![
                    field("BOX_CLIENT_ID", "OAuth Client ID", false, false),
                    field("BOX_CLIENT_SECRET", "OAuth Client Secret", false, true),
                ],
                instructions: Some(
                    "Connect Box via OAuth 2.1 (Authorization: https://account.box.com/api/oauth2/authorize, Token: https://api.box.com/oauth2/token)."
                        .to_owned(),
                ),
            }),
            tools: vec![],
            events: None,
            drafts: None,
            notifications: None,
            messaging: None,
            device_link: None,
            work_tracking: None,
            storage: Some(ConnectorStorageDef {
                provider_kind: StorageProviderKind::Box,
                list_roots_tool: Some("_host_box_roots".to_owned()),
                list_entries_tool: "_host_box_list".to_owned(),
                fetch_file_tool: "_host_box_fetch".to_owned(),
                search_tool: Some("_host_box_search".to_owned()),
                thumbnail_tool: Some("_host_box_thumb".to_owned()),
                resolve_ancestors_tool: Some("_host_box_ancestors".to_owned()),
                upload_file_tool: Some("_host_box_upload".to_owned()),
                mkdir_tool: Some("_host_box_mkdir".to_owned()),
                move_tool: Some("_host_box_move".to_owned()),
                delete_tool: Some("_host_box_delete".to_owned()),
                capabilities: StorageCapabilities {
                    multi_root: false,
                    search: true,
                    thumbnails: true,
                    cursor_pagination: true,
                    export_formats: false,
                    writable: true,
                    supports_move: true,
                    supports_delete: true,
                    scoped_directory_grant: true,
                },
            }),
        }],
        skills: Vec::new(),
        setup_fields: Vec::new(),
        upstream: None,
        runtime_assets: Vec::new(),
    });

    // 8l. AList / OpenList (`alist-drive`)
    list.push(PluginManifest {
        schema_version: 1,
        key: "alist-drive".to_owned(),
        version: "1.0.0".to_owned(),
        name: PluginLocalizedText {
            en: "AList / OpenList".to_owned(),
            zh_cn: Some("AList / OpenList 聚合网盘".to_owned()),
        },
        description: PluginLocalizedText {
            en: "Connect AList / OpenList to unify 115, Quark, Tianyi, 123Pan, PikPak, and local mounts".to_owned(),
            zh_cn: Some("对接 AList / OpenList，一站聚合 115、夸克、天翼、123云盘、迅雷等国内外网盘".to_owned()),
        },
        components: vec![ComponentKind::Mcp],
        icon_data_url: None,
        personal_mode_only: false,
        author: Some(BUILTIN_PLUGIN_AUTHOR.to_owned()),
        connections: vec![PluginConnectorDef {
            id: "alist-drive".to_owned(),
            transport: ConnectorTransport::Stdio,
            auth: ConnectorAuth::None,
            oauth: None,
            endpoint: None,
            headers: Default::default(),
            command: Some("botseat-connector".to_owned()),
            args: vec!["alist-drive".to_owned()],
            cwd: None,
            env: std::collections::BTreeMap::new(),
            persistent_state: false,
            setup: Some(ConnectorSetupDef {
 instructions_i18n: Default::default(),
                fields: vec![
                    field("ALIST_BASE_URL", "AList / OpenList URL", true, false),
                    field("ALIST_TOKEN", "API Token (optional if using username/password)", false, true),
                    field("ALIST_USERNAME", "Username (optional)", false, false),
                    field("ALIST_PASSWORD", "Password (optional)", false, true),
                    field("ALIST_ROOT_PATH", "Root Path (optional, e.g. /夸克网盘)", false, false),
                ],
                instructions: Some(
                    "Enter your AList / OpenList base URL (e.g. http://192.168.1.10:5244) and either an API Token or username + password."
                        .to_owned(),
                ),
            }),
            tools: vec![],
            events: None,
            drafts: None,
            notifications: None,
            messaging: None,
            device_link: None,
            work_tracking: None,
            storage: Some(ConnectorStorageDef {
                provider_kind: StorageProviderKind::Alist,
                list_roots_tool: Some("_host_alist_roots".to_owned()),
                list_entries_tool: "_host_alist_list".to_owned(),
                fetch_file_tool: "_host_alist_fetch".to_owned(),
                search_tool: Some("_host_alist_search".to_owned()),
                thumbnail_tool: Some("_host_alist_thumb".to_owned()),
                resolve_ancestors_tool: Some("_host_alist_ancestors".to_owned()),
                upload_file_tool: Some("_host_alist_upload".to_owned()),
                mkdir_tool: Some("_host_alist_mkdir".to_owned()),
                move_tool: Some("_host_alist_move".to_owned()),
                delete_tool: Some("_host_alist_delete".to_owned()),
                capabilities: StorageCapabilities {
                    multi_root: false,
                    search: true,
                    thumbnails: true,
                    cursor_pagination: true,
                    export_formats: false,
                    writable: true,
                    supports_move: true,
                    supports_delete: true,
                    scoped_directory_grant: true,
                },
            }),
        }],
        skills: Vec::new(),
        setup_fields: Vec::new(),
        upstream: None,
        runtime_assets: Vec::new(),
    });

    // 8m. Nextcloud / ownCloud (`nextcloud-nas`)
    list.push(PluginManifest {
        schema_version: 1,
        key: "nextcloud-nas".to_owned(),
        version: "1.0.0".to_owned(),
        name: PluginLocalizedText {
            en: "Nextcloud / ownCloud".to_owned(),
            zh_cn: Some("Nextcloud / ownCloud 私有云".to_owned()),
        },
        description: PluginLocalizedText {
            en: "Nextcloud & ownCloud WebDAV files + native /core/preview thumbnails".to_owned(),
            zh_cn: Some("Nextcloud / ownCloud 私有云盘，自动挂载个人文件目录并支持原生缩略图预览".to_owned()),
        },
        components: vec![ComponentKind::Mcp],
        icon_data_url: None,
        personal_mode_only: false,
        author: Some(BUILTIN_PLUGIN_AUTHOR.to_owned()),
        connections: vec![PluginConnectorDef {
            id: "nextcloud-nas".to_owned(),
            transport: ConnectorTransport::Stdio,
            auth: ConnectorAuth::None,
            oauth: None,
            endpoint: None,
            headers: Default::default(),
            command: Some("botseat-connector".to_owned()),
            args: vec!["nextcloud-nas".to_owned()],
            cwd: None,
            env: std::collections::BTreeMap::new(),
            persistent_state: false,
            setup: Some(ConnectorSetupDef {
 instructions_i18n: Default::default(),
                fields: vec![
                    field("NEXTCLOUD_BASE_URL", "Nextcloud URL", true, false),
                    field("NEXTCLOUD_USERNAME", "Username", true, false),
                    field("NEXTCLOUD_APP_PASSWORD", "App Password", true, true),
                    field("NEXTCLOUD_ROOT_PATH", "Root Path (optional)", false, false),
                ],
                instructions: Some(
                    "Enter your Nextcloud/ownCloud instance URL (e.g. https://cloud.example.com) and an App Password generated in Personal Settings -> Security."
                        .to_owned(),
                ),
            }),
            tools: vec![],
            events: None,
            drafts: None,
            notifications: None,
            messaging: None,
            device_link: None,
            work_tracking: None,
            storage: Some(ConnectorStorageDef {
                provider_kind: StorageProviderKind::Nextcloud,
                list_roots_tool: Some("_host_nc_roots".to_owned()),
                list_entries_tool: "_host_nc_list".to_owned(),
                fetch_file_tool: "_host_nc_fetch".to_owned(),
                search_tool: Some("_host_nc_search".to_owned()),
                thumbnail_tool: Some("_host_nc_thumb".to_owned()),
                resolve_ancestors_tool: Some("_host_nc_ancestors".to_owned()),
                upload_file_tool: Some("_host_nc_upload".to_owned()),
                mkdir_tool: Some("_host_nc_mkdir".to_owned()),
                move_tool: Some("_host_nc_move".to_owned()),
                delete_tool: Some("_host_nc_delete".to_owned()),
                capabilities: StorageCapabilities {
                    multi_root: false,
                    search: true,
                    thumbnails: true,
                    cursor_pagination: false,
                    export_formats: false,
                    writable: true,
                    supports_move: true,
                    supports_delete: true,
                    scoped_directory_grant: true,
                },
            }),
        }],
        skills: Vec::new(),
        setup_fields: Vec::new(),
        upstream: None,
        runtime_assets: Vec::new(),
    });

    // 8n. S3-Compatible Object Storage (`s3-storage`)
    list.push(PluginManifest {
        schema_version: 1,
        key: "s3-storage".to_owned(),
        version: "1.0.0".to_owned(),
        name: PluginLocalizedText {
            en: "S3 Object Storage".to_owned(),
            zh_cn: Some("S3 兼容对象存储".to_owned()),
        },
        description: PluginLocalizedText {
            en: "Universal AWS SigV4 S3 protocol supporting AWS S3, Aliyun OSS, Tencent COS, Cloudflare R2 & MinIO".to_owned(),
            zh_cn: Some("通用 S3 协议（兼容 AWS S3、阿里云 OSS、腾讯云 COS、Cloudflare R2 与自建 MinIO）".to_owned()),
        },
        components: vec![ComponentKind::Mcp],
        icon_data_url: None,
        personal_mode_only: false,
        author: Some(BUILTIN_PLUGIN_AUTHOR.to_owned()),
        connections: vec![PluginConnectorDef {
            id: "s3-storage".to_owned(),
            transport: ConnectorTransport::Stdio,
            auth: ConnectorAuth::None,
            oauth: None,
            endpoint: None,
            headers: Default::default(),
            command: Some("botseat-connector".to_owned()),
            args: vec!["s3-storage".to_owned()],
            cwd: None,
            env: std::collections::BTreeMap::new(),
            persistent_state: false,
            setup: Some(ConnectorSetupDef {
 instructions_i18n: Default::default(),
                fields: vec![
                    field("S3_ENDPOINT", "Endpoint URL (e.g. https://s3.amazonaws.com or http://192.168.1.10:9000)", true, false),
                    field("S3_BUCKET", "Bucket Name", true, false),
                    field("S3_REGION", "Region (default us-east-1)", false, false),
                    field("S3_ACCESS_KEY_ID", "Access Key ID", true, true),
                    field("S3_SECRET_ACCESS_KEY", "Secret Access Key", true, true),
                    field("S3_PREFIX", "Key Prefix (optional)", false, false),
                ],
                instructions: Some(
                    "Connect any S3-compatible bucket (AWS S3, Aliyun OSS, Tencent COS, Cloudflare R2, MinIO, Backblaze B2) via AWS Signature Version 4."
                        .to_owned(),
                ),
            }),
            tools: vec![],
            events: None,
            drafts: None,
            notifications: None,
            messaging: None,
            device_link: None,
            work_tracking: None,
            storage: Some(ConnectorStorageDef {
                provider_kind: StorageProviderKind::S3,
                list_roots_tool: Some("_host_s3_roots".to_owned()),
                list_entries_tool: "_host_s3_list".to_owned(),
                fetch_file_tool: "_host_s3_fetch".to_owned(),
                search_tool: Some("_host_s3_search".to_owned()),
                thumbnail_tool: None,
                resolve_ancestors_tool: Some("_host_s3_ancestors".to_owned()),
                upload_file_tool: Some("_host_s3_upload".to_owned()),
                mkdir_tool: Some("_host_s3_mkdir".to_owned()),
                move_tool: Some("_host_s3_move".to_owned()),
                delete_tool: Some("_host_s3_delete".to_owned()),
                capabilities: StorageCapabilities {
                    multi_root: false,
                    search: true,
                    thumbnails: false,
                    cursor_pagination: true,
                    export_formats: false,
                    writable: true,
                    supports_move: true,
                    supports_delete: true,
                    scoped_directory_grant: true,
                },
            }),
        }],
        skills: Vec::new(),
        setup_fields: Vec::new(),
        upstream: None,
        runtime_assets: Vec::new(),
    });

    // 9. SiYuan Note (`siyuan`)
    list.push(PluginManifest {
        schema_version: 1,
        key: "siyuan".to_owned(),
        version: "1.0.0".to_owned(),
        name: PluginLocalizedText {
            en: "SiYuan Note".to_owned(),
            zh_cn: Some("思源笔记".to_owned()),
        },
        description: PluginLocalizedText {
            en: "Direct SiYuan Kernel HTTP API for notebooks, docs, blocks, read-only SQL, and databases".to_owned(),
            zh_cn: Some("直连思源内核 HTTP API，覆盖笔记本、文档、块、只读 SQL 与属性视图数据库".to_owned()),
        },
        components: vec![ComponentKind::Mcp],
        icon_data_url: None,
        personal_mode_only: false,
        author: Some(BUILTIN_PLUGIN_AUTHOR.to_owned()),
        connections: vec![PluginConnectorDef {
            id: "siyuan".to_owned(),
            transport: ConnectorTransport::Stdio,
            auth: ConnectorAuth::None,
            oauth: None,
            endpoint: None,
            headers: Default::default(),
            command: Some("botseat-connector".to_owned()),
            args: vec!["siyuan".to_owned()],
            cwd: None,
            env: std::collections::BTreeMap::new(),
            persistent_state: false,
            setup: Some(ConnectorSetupDef {
 instructions_i18n: Default::default(),
                fields: vec![
                    field("SIYUAN_BASE_URL", "SiYuan URL", true, false),
                    field("SIYUAN_API_TOKEN", "API Token", true, true),
                    field_with_meta(
                        "SIYUAN_DEFAULT_NOTEBOOK",
                        "Default Notebook",
                        false,
                        false,
                        Some(json!("")),
                        Some("Optional fallback notebook ID."),
                    ),
                ],
                instructions: None,
            }),
            tools: siyuan_tool_defs(),
            events: None,
            drafts: None,
            notifications: None,
            messaging: None,
            device_link: None,
            work_tracking: None,
            storage: None,
        }],
        skills: Vec::new(),
        setup_fields: Vec::new(),
        upstream: None,
        runtime_assets: Vec::new(),
    });

    // 10. HomeAssistant (`home-assistant`)
    list.push(PluginManifest {
        schema_version: 1,
        key: "home-assistant".to_owned(),
        version: "1.0.0".to_owned(),
        name: PluginLocalizedText {
            en: "Home Assistant".to_owned(),
            zh_cn: Some("HomeAssistant 智能家居".to_owned()),
        },
        description: PluginLocalizedText {
            en: "Zero-component Home Assistant REST + WebSocket integration with long-poll state events".to_owned(),
            zh_cn: Some("零 HA 侧组件安装直连 REST + WebSocket API，支持秒级状态事件唤醒".to_owned()),
        },
        components: vec![ComponentKind::Mcp],
        icon_data_url: None,
        personal_mode_only: false,
        author: Some(BUILTIN_PLUGIN_AUTHOR.to_owned()),
        connections: vec![PluginConnectorDef {
            id: "home-assistant".to_owned(),
            transport: ConnectorTransport::Stdio,
            auth: ConnectorAuth::None,
            oauth: None,
            endpoint: None,
            headers: Default::default(),
            command: Some("botseat-connector".to_owned()),
            args: vec!["home-assistant".to_owned()],
            cwd: None,
            env: std::collections::BTreeMap::new(),
            persistent_state: false,
            setup: Some(ConnectorSetupDef {
 instructions_i18n: Default::default(),
                fields: vec![
                    field("HA_BASE_URL", "Home Assistant URL", true, false),
                    field("HA_ACCESS_TOKEN", "Long-Lived Access Token", true, true),
                    field_with_meta(
                        "HA_ACCESS_PROFILE",
                        "Access Profile",
                        false,
                        false,
                        Some(json!("device_control")),
                        Some("Permission tier: read_only, device_control (default), or admin."),
                    ),
                    field_with_meta(
                        "HA_ALLOWED_HIGH_RISK_DOMAINS",
                        "Allowed High-Risk Domains",
                        false,
                        false,
                        None,
                        Some(
                            "Optional comma-separated domains (lock, alarm_control_panel, siren).",
                        ),
                    ),
                    field_with_meta(
                        "HA_WATCH_RULES",
                        "Real-Time Watch Rules",
                        false,
                        false,
                        None,
                        Some("Optional watch rules (comma-separated entity=state, domain.*=state, or a JSON array) that emit BotSeat Routine wake-up events over WebSocket."),
                    ),
                ],
                instructions: None,
            }),
            tools: home_assistant_tool_defs(),
            events: Some(ConnectorEventsDef {
                source: PluginEventSourceKind::Plugin,
                poll_tool: "_host_events_poll".to_owned(),
                interval_seconds: None,
                long_poll: true,
            }),
            drafts: None,
            notifications: None,
            messaging: None,
            device_link: None,
            work_tracking: None,
            storage: None,
        }],
        skills: Vec::new(),
        setup_fields: Vec::new(),
        upstream: None,
        runtime_assets: Vec::new(),
    });

    // 11. DSH-WEB (`dsh-web`)
    list.push(PluginManifest {
        schema_version: 1,
        key: "dsh-web".to_owned(),
        version: "1.0.0".to_owned(),
        name: PluginLocalizedText {
            en: "DSH-WEB".to_owned(),
            zh_cn: Some("DSH-WEB 编码宿主".to_owned()),
        },
        description: PluginLocalizedText {
            en: "Remote HTTP MCP coding host with one-time LAN login setup, work tracking, and signed webhooks".to_owned(),
            zh_cn: Some("在 DSH-WEB 工作区中管理会话、查看文件与 Git 状态，支持局域网账密一键配对与签名 Webhook".to_owned()),
        },
        components: vec![ComponentKind::Mcp, ComponentKind::Skills],
        icon_data_url: None,
        personal_mode_only: false,
        author: Some(BUILTIN_PLUGIN_AUTHOR.to_owned()),
        connections: vec![PluginConnectorDef {
            id: "dsh-web".to_owned(),
            transport: ConnectorTransport::Http,
            auth: ConnectorAuth::Token,
            oauth: None,
            endpoint: None,
            headers: Default::default(),
            command: None,
            args: Vec::new(),
            cwd: None,
            env: std::collections::BTreeMap::new(),
            persistent_state: false,
            setup: Some(ConnectorSetupDef {
                instructions_i18n: Default::default(),
                fields: vec![
                    field("MCP_URL", "MCP URL", true, false),
                    field("API_TOKEN", "API Token", true, true),
                    field("WEBHOOK_SECRET", "Webhook Secret", false, true),
                    field("EXCLUDED_WORKSPACES", "Excluded Workspaces", false, false),
                ],
                instructions: Some(
                    "Use one-time LAN setup with your DSH-WEB username and password, or supply MCP_URL and API_TOKEN manually."
                        .to_owned(),
                ),
            }),
            tools: vec![
                tool("workspace_list", "List managed DSH-WEB workspaces", ToolRisk::Read, false),
                tool("session_list", "List coding sessions", ToolRisk::Read, false),
                tool("session_create", "Create a coding session", ToolRisk::Write, false),
            ],
            events: Some(ConnectorEventsDef {
                source: PluginEventSourceKind::Plugin,
                poll_tool: "session_events".to_owned(),
                interval_seconds: Some(60),
                long_poll: false,
            }),
            drafts: None,
            notifications: None,
            messaging: None,
            device_link: None,
            work_tracking: Some(ConnectorWorkTrackingDef {
                scope_tool: "workspace_list".to_owned(),
                list_tool: "session_list".to_owned(),
                questions_tool: Some("session_questions".to_owned()),
                history_tool: Some("session_history".to_owned()),
                created_by_tool: Some("session_create".to_owned()),
                webhook_supported: true,
                agent_icons_path: None,
            }),
            storage: None,
        }],
        skills: vec![PluginSkillDef {
            slug: "dsh-web".to_owned(),
            name: "dsh-web".to_owned(),
            description: Some(
                "通过 DSH-WEB MCP 工具操作工作区、管理会话及消息队列、回答问题和检查终端。"
                    .to_owned(),
            ),
            path: Some("skills/dsh-web/SKILL.md".to_owned()),
            content: Some(
                include_str!("../../plugins/dsh-web/skills/dsh-web/SKILL.md").to_owned(),
            ),
            agents: Vec::new(),
        }],
        setup_fields: Vec::new(),
        upstream: None,
        runtime_assets: Vec::new(),
    });

    // 12. CodexHost (`codex-host`, 26 bot tools + 5 `_host_*` tools + agentIconsPath)
    let codex_bot_tools = codex_host_tool_defs();

    list.push(PluginManifest {
        schema_version: 1,
        key: "codex-host".to_owned(),
        version: "1.0.0".to_owned(),
        name: PluginLocalizedText {
            en: "CodexHost".to_owned(),
            zh_cn: Some("CodexHost 编码代理宿主".to_owned()),
        },
        description: PluginLocalizedText {
            en: "Multi-harness coding orchestration exposing 26 agent tools, 5 host-only tools, Group Chats, workspace files, work tracking, and dynamic Harness icons".to_owned(),
            zh_cn: Some("暴露 26 个代理工具与 5 个宿主专属工具，支持多 Harness 委派、群聊协作、工作区文件读取、工作项跟踪与动态 Harness Logo".to_owned()),
        },
        components: vec![ComponentKind::Mcp],
        icon_data_url: None,
        personal_mode_only: false,
        author: Some(BUILTIN_PLUGIN_AUTHOR.to_owned()),
        connections: vec![PluginConnectorDef {
            id: "codex-host".to_owned(),
            transport: ConnectorTransport::Stdio,
            auth: ConnectorAuth::None,
            oauth: None,
            endpoint: None,
            headers: Default::default(),
            command: Some("botseat-connector".to_owned()),
            args: vec!["codex-host".to_owned()],
            cwd: None,
            env: std::collections::BTreeMap::new(),
            persistent_state: false,
            setup: Some(ConnectorSetupDef {
                instructions_i18n: Default::default(),
                fields: vec![
                    field("CODEXHOST_LOGIN_LINK", "CodexHost Login Link", false, true),
                    field("CODEXHOST_BASE_URL", "CodexHost Base URL", false, false),
                    field("CODEXHOST_CLIENT_TOKEN", "Client Token", false, true),
                    field("TRACKED_PATH_PREFIXES", "Tracked Path Prefixes", false, false),
                    field("EXCLUDED_WORKSPACES", "Excluded Workspaces", false, false),
                ],
                instructions: None,
            }),
            tools: codex_bot_tools,
            events: Some(ConnectorEventsDef {
                source: PluginEventSourceKind::Plugin,
                poll_tool: "_host_events_poll".to_owned(),
                interval_seconds: None,
                long_poll: true,
            }),
            drafts: None,
            notifications: None,
            messaging: None,
            device_link: None,
            work_tracking: Some(ConnectorWorkTrackingDef {
                scope_tool: "_host_work_scopes".to_owned(),
                list_tool: "_host_work_sessions".to_owned(),
                questions_tool: Some("_host_work_questions".to_owned()),
                history_tool: Some("_host_work_history".to_owned()),
                created_by_tool: Some("delegate_start".to_owned()),
                webhook_supported: true,
                agent_icons_path: Some("agentIcons".to_owned()),
            }),
            storage: None,
        }],
        skills: Vec::new(),
        setup_fields: Vec::new(),
        upstream: None,
        runtime_assets: Vec::new(),
    });

    // 13. Amap & OpenStreetMap
    list.push(PluginManifest {
        schema_version: 1,
        key: "amap".to_owned(),
        version: "1.0.0".to_owned(),
        name: PluginLocalizedText {
            en: "Amap Maps".to_owned(),
            zh_cn: Some("高德地图".to_owned()),
        },
        description: PluginLocalizedText {
            en: "POI search and routing in China with automatic GCJ-02/WGS-84 boundary conversion"
                .to_owned(),
            zh_cn: Some(
                "地点与周边检索、路线规划，边界自动转换 GCJ-02 与标准 WGS-84 坐标".to_owned(),
            ),
        },
        components: vec![ComponentKind::Mcp],
        icon_data_url: None,
        personal_mode_only: false,
        author: Some(BUILTIN_PLUGIN_AUTHOR.to_owned()),
        connections: vec![PluginConnectorDef {
            id: "amap".to_owned(),
            transport: ConnectorTransport::Stdio,
            auth: ConnectorAuth::None,
            oauth: None,
            endpoint: None,
            headers: Default::default(),
            command: Some("botseat-connector".to_owned()),
            args: vec!["amap".to_owned()],
            cwd: None,
            env: std::collections::BTreeMap::new(),
            persistent_state: false,
            setup: Some(ConnectorSetupDef {
                instructions_i18n: Default::default(),
                fields: vec![
                    field("acceptAmapTerms", "Accept Amap Terms", true, false),
                    field("AMAP_API_KEY", "Amap Web Service Key", true, true),
                ],
                instructions: Some(
                    "Requires explicit acceptance of Amap Web Service terms.".to_owned(),
                ),
            }),
            tools: amap_tool_defs(),
            events: None,
            drafts: None,
            notifications: None,
            messaging: None,
            device_link: None,
            work_tracking: None,
            storage: None,
        }],
        skills: Vec::new(),
        setup_fields: Vec::new(),
        upstream: None,
        runtime_assets: Vec::new(),
    });
    list.push(PluginManifest {
        schema_version: 1,
        key: "openstreetmap".to_owned(),
        version: "1.0.0".to_owned(),
        name: PluginLocalizedText {
            en: "OpenStreetMap".to_owned(),
            zh_cn: Some("OpenStreetMap 地图".to_owned()),
        },
        description: PluginLocalizedText {
            en: "Zero-key global place search and routing via OpenStreetMap".to_owned(),
            zh_cn: Some("免账号、免 Key 的全球地点检索与路线规划".to_owned()),
        },
        components: vec![ComponentKind::Mcp],
        icon_data_url: None,
        personal_mode_only: false,
        author: Some(BUILTIN_PLUGIN_AUTHOR.to_owned()),
        connections: vec![PluginConnectorDef {
            id: "openstreetmap".to_owned(),
            transport: ConnectorTransport::Stdio,
            auth: ConnectorAuth::None,
            oauth: None,
            endpoint: None,
            headers: Default::default(),
            command: Some("botseat-connector".to_owned()),
            args: vec!["openstreetmap".to_owned()],
            cwd: None,
            env: std::collections::BTreeMap::new(),
            persistent_state: false,
            setup: None,
            tools: osm_tool_defs(),
            events: None,
            drafts: None,
            notifications: None,
            messaging: None,
            device_link: None,
            work_tracking: None,
            storage: None,
        }],
        skills: Vec::new(),
        setup_fields: Vec::new(),
        upstream: None,
        runtime_assets: Vec::new(),
    });

    // 14. All 9 standalone outbound notification channels (+ feishu-notify & dingtalk-notify = 11 total)
    list.push(notify_manifest(
        "bark-notify",
        "Bark Notify",
        "Bark 推送通知",
        "One-way iOS Bark push notifications with action priority boost",
        "iOS Bark 单向推送通知，action 类自动提权",
        vec![
            field("BARK_DEVICE_KEY", "Bark Device Key", true, true),
            field_with_meta(
                "BARK_SERVER_URL",
                "Bark Server URL",
                false,
                false,
                None,
                Some("Optional. Leave empty for https://api.day.app, or enter self-hosted URL."),
            ),
            field_with_meta(
                "BARK_GROUP",
                "Notification Group",
                false,
                false,
                Some(json!("BotSeat")),
                Some("Optional Bark notification group name (defaults to BotSeat)."),
            ),
            field_with_meta(
                "BARK_SOUND",
                "Sound",
                false,
                false,
                None,
                Some("Optional Bark sound name, e.g. bell or minuet."),
            ),
            field_with_meta(
                "BARK_LEVEL",
                "Level",
                false,
                false,
                None,
                Some("Optional: active, timeSensitive, passive, or critical."),
            ),
        ],
        1000,
        true,
        None,
    ));
    list.push(notify_manifest(
        "gotify-notify",
        "Gotify Notify",
        "Gotify 推送通知",
        "Self-hosted Gotify one-way push notifications with priority support",
        "自建 Gotify 单向推送通知，支持优先级提权",
        vec![
            field("GOTIFY_SERVER_URL", "Gotify Server URL", true, false),
            field("GOTIFY_APP_TOKEN", "Gotify App Token", true, true),
        ],
        2000,
        true,
        None,
    ));
    list.push(notify_manifest(
        "ntfy-notify",
        "Ntfy Notify",
        "Ntfy 推送通知",
        "One-way ntfy.sh or self-hosted ntfy push notifications",
        "ntfy.sh 或自建 ntfy 单向推送通知",
        vec![
            field("NTFY_SERVER_URL", "Ntfy Server URL", false, false),
            field("NTFY_TOPIC", "Topic", true, false),
            field("NTFY_ACCESS_TOKEN", "Access Token", false, true),
        ],
        2000,
        true,
        None,
    ));
    list.push(notify_manifest(
        "pushplus-notify",
        "PushPlus Notify",
        "PushPlus 推送通知",
        "One-way PushPlus WeChat relay notification",
        "PushPlus 第三方中转微信单向通知",
        vec![field("PUSHPLUS_TOKEN", "PushPlus Token", true, true)],
        2000,
        false,
        Some("Notice: Notifications are relayed via the third-party PushPlus service."),
    ));
    list.push(notify_manifest(
        "serverchan-notify",
        "ServerChan Notify",
        "Server酱 推送通知",
        "One-way ServerChan (Server酱) relay notification",
        "Server酱第三方中转单向通知",
        vec![field(
            "SERVERCHAN_SENDKEY",
            "ServerChan SendKey",
            true,
            true,
        )],
        2000,
        false,
        Some("Notice: Notifications are relayed via the third-party ServerChan service."),
    ));
    list.push(notify_manifest(
        "smtp-notify",
        "SMTP Notify",
        "SMTP 邮件通知",
        "One-way SMTP email notification channel via HTTP gateway",
        "单向 SMTP 邮件通知渠道（HTTP 网关形态）",
        vec![
            field("SMTP_HOST", "SMTP HTTP Gateway URL", true, false),
            field("SMTP_USERNAME", "Username", true, false),
            field("SMTP_PASSWORD", "Password", true, true),
            field("SMTP_TO", "Recipient Address", true, false),
        ],
        5000,
        false,
        Some(
            "Enter an http(s):// SMTP relay/gateway URL in SMTP HTTP Gateway URL; raw SMTP host:port is not yet supported directly.",
        ),
    ));
    list.push(notify_manifest(
        "telegram-notify",
        "Telegram Notify",
        "Telegram 通知",
        "One-way Telegram Bot notification with optional HTTP/SOCKS5 proxy",
        "Telegram 机器人单向推送通知，支持可选 HTTP/SOCKS5 代理",
        vec![
            field("TELEGRAM_BOT_TOKEN", "Bot Token", true, true),
            field("TELEGRAM_CHAT_ID", "Chat ID", true, false),
            field("TELEGRAM_PROXY_URL", "Optional Proxy URL", false, false),
        ],
        2000,
        false,
        None,
    ));
    list.push(notify_manifest(
        "discord-notify",
        "Discord Notify",
        "Discord Webhook 通知",
        "One-way Discord webhook notification (strict 2,000 char cap)",
        "Discord 群 Webhook 单向通知（严格限制 2,000 字符）",
        vec![field(
            "DISCORD_WEBHOOK_URL",
            "Discord Webhook URL",
            true,
            true,
        )],
        1800,
        false,
        None,
    ));
    list.push(notify_manifest(
        "wecom-notify",
        "WeCom Notify",
        "企业微信群通知",
        "One-way WeCom group robot webhook notification",
        "企业微信群机器人单向通知",
        vec![field("WECOM_WEBHOOK_URL", "WeCom Webhook URL", true, true)],
        2000,
        false,
        None,
    ));

    // 15. `T3 Code` (`t3-code`, `FP-099` — built-in personal mode, enterprise blocked by default)
    list.push(PluginManifest {
        schema_version: 1,
        key: "t3-code".to_owned(),
        version: "1.0.0".to_owned(),
        name: PluginLocalizedText {
            en: "T3 Code".to_owned(),
            zh_cn: Some("T3 Code（个人模式内置）".to_owned()),
        },
        description: PluginLocalizedText {
            en: "Personal-mode built-in T3 Code coding agent integration (blocked by default in enterprise mode unless authorized by Hub)".to_owned(),
            zh_cn: Some("个人模式内置支持的 T3 Code 编码代理集成（企业模式默认由 Hub 策略阻断）".to_owned()),
        },
        components: vec![ComponentKind::Mcp],
        icon_data_url: None,
        personal_mode_only: true,
        author: Some(BUILTIN_PLUGIN_AUTHOR.to_owned()),
        connections: vec![PluginConnectorDef {
            id: "t3-code".to_owned(),
            transport: ConnectorTransport::Stdio,
            auth: ConnectorAuth::None,
            oauth: None,
            endpoint: None,
            headers: Default::default(),
            command: Some("botseat-connector".to_owned()),
            args: vec!["t3-code".to_owned()],
            cwd: None,
            env: std::collections::BTreeMap::new(),
            persistent_state: false,
            setup: Some(ConnectorSetupDef {
 instructions_i18n: Default::default(),
                fields: vec![
                    field("T3_CODE_BASE_URL", "T3 Code Endpoint URL", true, false),
                    field("T3_CODE_ACCESS_TOKEN", "T3 Code Access Token", true, true),
                ],
                instructions: Some("Available in personal mode; enterprise spaces require explicit Hub authorization.".to_owned()),
            }),
            tools: vec![
                tool("list_projects", "List T3 Code projects", ToolRisk::Read, false),
                tool("list_sessions", "List T3 Code coding sessions", ToolRisk::Read, false),
                tool("run_task", "Dispatch a coding task to T3 Code", ToolRisk::Write, false),
                tool("_host_t3_poll", "Host-only T3 Code status poller", ToolRisk::Read, true),
            ],
            events: Some(ConnectorEventsDef {
                source: PluginEventSourceKind::Plugin,
                poll_tool: "_host_t3_poll".to_owned(),
                interval_seconds: Some(60),
                long_poll: false,
            }),
            drafts: None,
            notifications: None,
            messaging: None,
            device_link: None,
            work_tracking: None,
            storage: None,
        }],
        skills: Vec::new(),
        setup_fields: Vec::new(),
        upstream: None,
        runtime_assets: Vec::new(),
    });

    list
}

/// Fixed marketplace category ids, in display order. `custom` holds imported or third-party packages.
pub const PLUGIN_CATEGORIES: &[&str] = &[
    "messaging",
    "office",
    "notification",
    "developer",
    "storage",
    "smart_home",
    "maps",
    "security",
    "custom",
];

/// Built-in plugins promoted in the marketplace "Featured" shelf.
pub const FEATURED_PLUGIN_KEYS: &[&str] = &[
    "wechat",
    "feishu-bot",
    "dingtalk-bot",
    "email",
    "notion",
    "github",
];

/// Usage tip recipe displayed on a plugin detail page that fills the main Bot composer.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PluginUsageTip {
    pub title: PluginLocalizedText,
    pub prompt: PluginLocalizedText,
}

/// Embedded usage tips for built-in plugins (currently `dingtalk-workspace`).
pub fn builtin_plugin_usage_tips(plugin_key: &str) -> Vec<PluginUsageTip> {
    if plugin_key != "dingtalk-workspace" {
        return Vec::new();
    }
    vec![
        PluginUsageTip {
            title: PluginLocalizedText {
                en: "Review pending to-dos".to_owned(),
                zh_cn: Some("查看未完成待办".to_owned()),
            },
            prompt: PluginLocalizedText {
                en: "List all my unfinished DingTalk to-dos with a brief description of each item, including overdue status, due dates, roles, task IDs, and whether data.complete confirms that all pages were fetched. Do not modify anything.".to_owned(),
                zh_cn: Some("列出我在钉钉的全部未完成待办，为每条待办提供简短内容描述，并包括逾期状态、截止时间、当前角色、任务 ID，以及说明 data.complete 是否确认已获取全部分页。不修改任何内容。".to_owned()),
            },
        },
        PluginUsageTip {
            title: PluginLocalizedText {
                en: "Plan today’s work".to_owned(),
                zh_cn: Some("安排今天的工作".to_owned()),
            },
            prompt: PluginLocalizedText {
                en: "Review my DingTalk to-dos due today and overdue tasks. Suggest a prioritized work plan without changing the tasks.".to_owned(),
                zh_cn: Some("查看我在钉钉今天到期和已经逾期的待办，给出按优先级排列的工作计划，不修改任务。".to_owned()),
            },
        },
        PluginUsageTip {
            title: PluginLocalizedText {
                en: "Handle an approval".to_owned(),
                zh_cn: Some("处理审批申请".to_owned()),
            },
            prompt: PluginLocalizedText {
                en: "Find my pending DingTalk approval applications and summarize the applicant, dates, purpose, and current approval status. Let me choose which application to process.".to_owned(),
                zh_cn: Some("查找钉钉中待我处理的审批申请，汇总申请人、日期、事由和当前审批状态，让我选择要处理的申请。".to_owned()),
            },
        },
        PluginUsageTip {
            title: PluginLocalizedText {
                en: "Find project documents".to_owned(),
                zh_cn: Some("查找项目文档".to_owned()),
            },
            prompt: PluginLocalizedText {
                en: "Search my authorized DingTalk documents and Drive files for [project keyword]. Summarize relevant documents with their original links.".to_owned(),
                zh_cn: Some("在我有权限的钉钉文档和钉盘文件中搜索[项目关键词]，汇总相关文档并保留原始链接。".to_owned()),
            },
        },
        PluginUsageTip {
            title: PluginLocalizedText {
                en: "Update a document section".to_owned(),
                zh_cn: Some("修改文档指定章节".to_owned()),
            },
            prompt: PluginLocalizedText {
                en: "Read this authorized DingTalk document: [document link]. Update [section] with [new content], preserve other content, and read back the changed section to verify it.".to_owned(),
                zh_cn: Some("读取这篇我有权限的钉钉文档：[文档链接]。将[章节]更新为[新内容]，保留其他内容，并重新读取修改后的章节进行验证。".to_owned()),
            },
        },
        PluginUsageTip {
            title: PluginLocalizedText {
                en: "Turn a document into tasks".to_owned(),
                zh_cn: Some("从文档提取待办".to_owned()),
            },
            prompt: PluginLocalizedText {
                en: "Read [DingTalk document link] and draft action items with owners and due dates. Show me the proposed to-dos before creating them.".to_owned(),
                zh_cn: Some("读取[钉钉文档链接]，整理行动项、负责人和截止日期。在创建钉钉待办前，先展示建议清单。".to_owned()),
            },
        },
        PluginUsageTip {
            title: PluginLocalizedText {
                en: "Export a document".to_owned(),
                zh_cn: Some("导出文档".to_owned()),
            },
            prompt: PluginLocalizedText {
                en: "Export [DingTalk document link] to DOCX and provide the resulting file. Keep the original document unchanged.".to_owned(),
                zh_cn: Some("将[钉钉文档链接]导出为 DOCX 并交付文件，保持原文档不变。".to_owned()),
            },
        },
        PluginUsageTip {
            title: PluginLocalizedText {
                en: "Prepare a weekly summary".to_owned(),
                zh_cn: Some("起草周报".to_owned()),
            },
            prompt: PluginLocalizedText {
                en: "Use my DingTalk to-dos from [date range] and these authorized documents: [document links] to draft a weekly summary of completed work, blockers, and next steps. Show the draft before saving or sending it.".to_owned(),
                zh_cn: Some("根据我在[日期范围]内的钉钉待办，以及这些有权限的文档：[文档链接]，起草周报，包含已完成工作、阻塞事项和下一步计划。保存或发送前先展示草稿。".to_owned()),
            },
        },
    ]
}

/// Embedded static package files for built-in plugins that ship shell scripts / reference docs.
pub fn builtin_plugin_package_files(
    plugin_key: &str,
) -> std::collections::BTreeMap<String, String> {
    let mut files = std::collections::BTreeMap::new();
    match plugin_key {
        "dingtalk-workspace" => {
            files.insert(
                "20261115-上游资产清单.json".to_owned(),
                include_str!("../../plugins/dingtalk-workspace/20261115-上游资产清单.json")
                    .to_owned(),
            );
            files.insert(
                "LICENSE".to_owned(),
                include_str!("../../plugins/dingtalk-workspace/LICENSE").to_owned(),
            );
            files.insert(
                "NOTICE".to_owned(),
                include_str!("../../plugins/dingtalk-workspace/NOTICE").to_owned(),
            );
            files.insert(
                "skills/dingtalk-setup/SKILL.md".to_owned(),
                include_str!("../../plugins/dingtalk-workspace/skills/dingtalk-setup/SKILL.md")
                    .to_owned(),
            );
            files.insert(
                "skills/dingtalk-setup/scripts/ensure-dws.sh".to_owned(),
                include_str!(
                    "../../plugins/dingtalk-workspace/skills/dingtalk-setup/scripts/ensure-dws.sh"
                )
                .to_owned(),
            );
            files.insert(
                "skills/dingtalk-setup/scripts/dws.sh".to_owned(),
                include_str!(
                    "../../plugins/dingtalk-workspace/skills/dingtalk-setup/scripts/dws.sh"
                )
                .to_owned(),
            );
            files.insert(
                "skills/dingtalk-setup/scripts/dws-status.sh".to_owned(),
                include_str!(
                    "../../plugins/dingtalk-workspace/skills/dingtalk-setup/scripts/dws-status.sh"
                )
                .to_owned(),
            );
            files.insert(
                "skills/dingtalk-setup/scripts/dws-upgrade.sh".to_owned(),
                include_str!(
                    "../../plugins/dingtalk-workspace/skills/dingtalk-setup/scripts/dws-upgrade.sh"
                )
                .to_owned(),
            );
            files.insert(
                "skills/dingtalk-setup/scripts/dws-logout.sh".to_owned(),
                include_str!(
                    "../../plugins/dingtalk-workspace/skills/dingtalk-setup/scripts/dws-logout.sh"
                )
                .to_owned(),
            );
            files.insert(
                "skills/dingtalk-setup/scripts/dws-auth-export.sh".to_owned(),
                include_str!(
                    "../../plugins/dingtalk-workspace/skills/dingtalk-setup/scripts/dws-auth-export.sh"
                )
                .to_owned(),
            );
            files.insert(
                "skills/dingtalk-setup/scripts/dws-auth-import.sh".to_owned(),
                include_str!(
                    "../../plugins/dingtalk-workspace/skills/dingtalk-setup/scripts/dws-auth-import.sh"
                )
                .to_owned(),
            );
            files.insert(
                "skills/dingtalk-workspace/SKILL.md".to_owned(),
                include_str!("../../plugins/dingtalk-workspace/skills/dingtalk-workspace/SKILL.md")
                    .to_owned(),
            );
            files.insert(
                "skills/dingtalk-workspace/references/20261115-待办操作.md".to_owned(),
                include_str!(
                    "../../plugins/dingtalk-workspace/skills/dingtalk-workspace/references/20261115-待办操作.md"
                )
                .to_owned(),
            );
            files.insert(
                "skills/dingtalk-workspace/references/20261115-消息操作.md".to_owned(),
                include_str!(
                    "../../plugins/dingtalk-workspace/skills/dingtalk-workspace/references/20261115-消息操作.md"
                )
                .to_owned(),
            );
            files.insert(
                "skills/dingtalk-workspace/references/20261115-文档操作.md".to_owned(),
                include_str!(
                    "../../plugins/dingtalk-workspace/skills/dingtalk-workspace/references/20261115-文档操作.md"
                )
                .to_owned(),
            );
        }
        "1password" => {
            files.insert(
                "skills/1password/SKILL.md".to_owned(),
                include_str!("../../plugins/1password/skills/1password/SKILL.md").to_owned(),
            );
        }
        "email" => {
            files.insert(
                "skills/email-mailbox/SKILL.md".to_owned(),
                include_str!("../../plugins/email/skills/email-mailbox/SKILL.md").to_owned(),
            );
        }
        "slack-stealth" => {
            files.insert(
                "skills/slack-stealth/SKILL.md".to_owned(),
                include_str!("../../plugins/slack-stealth/skills/slack-stealth/SKILL.md")
                    .to_owned(),
            );
        }
        "whatsapp" => {
            files.insert(
                "LICENSE".to_owned(),
                include_str!("../../plugins/whatsapp/LICENSE").to_owned(),
            );
            files.insert(
                "NOTICE.md".to_owned(),
                include_str!("../../plugins/whatsapp/NOTICE.md").to_owned(),
            );
            files.insert(
                "THIRD-PARTY-NOTICES.txt".to_owned(),
                include_str!("../../plugins/whatsapp/THIRD-PARTY-NOTICES.txt").to_owned(),
            );
            files.insert(
                "release.json".to_owned(),
                include_str!("../../plugins/whatsapp/release.json").to_owned(),
            );
            files.insert(
                "skills/whatsapp/SKILL.md".to_owned(),
                include_str!("../../plugins/whatsapp/skills/whatsapp/SKILL.md").to_owned(),
            );
            files.insert(
                "skills/whatsapp-setup/SKILL.md".to_owned(),
                include_str!("../../plugins/whatsapp/skills/whatsapp-setup/SKILL.md").to_owned(),
            );
        }
        "signal" => {
            files.insert(
                "NOTICE.md".to_owned(),
                include_str!("../../plugins/signal/NOTICE.md").to_owned(),
            );
            files.insert(
                "THIRD-PARTY-NOTICES.md".to_owned(),
                include_str!("../../plugins/signal/THIRD-PARTY-NOTICES.md").to_owned(),
            );
            files.insert(
                "release.json".to_owned(),
                include_str!("../../plugins/signal/release.json").to_owned(),
            );
            files.insert(
                "skills/signal/SKILL.md".to_owned(),
                include_str!("../../plugins/signal/skills/signal/SKILL.md").to_owned(),
            );
        }
        _ => {}
    }
    files
}

/// Marketplace category of a plugin key; unknown keys fall back to `custom`.
pub fn plugin_category(plugin_key: &str) -> &'static str {
    match plugin_key {
        "wechat" | "whatsapp" | "signal" | "slack-stealth" | "feishu-bot" | "dingtalk-bot" => {
            "messaging"
        }
        "email" | "notion" | "siyuan" | "dingtalk-workspace" | "google-calendar" => "office",
        key if ALL_NOTIFICATION_PLUGIN_KEYS.contains(&key) => "notification",
        "github" | "dsh-web" | "codex-host" | "t3-code" => "developer",
        "webdav-nas" | "google-drive" | "onedrive" | "baidu-netdisk" | "aliyun-drive"
        | "dropbox" | "box-drive" | "alist-drive" | "nextcloud-nas" | "s3-storage"
        | "synology-nas" | "fnos-nas" | "smb-nas" | "nfs-nas" => "storage",
        "home-assistant" => "smart_home",
        "amap" | "openstreetmap" => "maps",
        "bitwarden" | "1password" => "security",
        _ => "custom",
    }
}

/// Settings-UI display text (title + summary, `en` / `zh-CN`) for a built-in plugin tool,
/// read from the `tools` section of `plugins/<key>/locales/*.json`.
///
/// Display-only: never used for model-facing tool descriptions.
pub fn builtin_tool_display_text(
    plugin_key: &str,
    tool_name: &str,
) -> Option<PluginToolDisplayText> {
    static TEXTS: OnceLock<BTreeMap<(String, String), PluginToolDisplayText>> = OnceLock::new();
    TEXTS
        .get_or_init(build_builtin_tool_display_texts)
        .get(&(plugin_key.to_owned(), tool_name.to_owned()))
        .cloned()
}

fn build_builtin_tool_display_texts() -> BTreeMap<(String, String), PluginToolDisplayText> {
    let mut out: BTreeMap<(String, String), PluginToolDisplayText> = BTreeMap::new();
    // Base locale first so `en` always seeds the entry before translations attach.
    let mut files: Vec<&(&str, &str, &str)> = BUILTIN_LOCALE_FILES.iter().collect();
    files.sort_by_key(|(_, locale, _)| *locale != crate::manifest::BASE_LOCALE);
    for (key, locale, json) in files {
        let texts =
            parse_locale_tool_texts(json).expect("built-in plugin locale file must be valid");
        for (tool, text) in texts {
            let Some(title) = text.title.filter(|t| !t.trim().is_empty()) else {
                continue;
            };
            let description = text.description.filter(|d| !d.trim().is_empty());
            let id = ((*key).to_owned(), tool);
            if *locale == crate::manifest::BASE_LOCALE {
                out.insert(
                    id,
                    PluginToolDisplayText {
                        title: PluginLocalizedText {
                            en: title,
                            zh_cn: None,
                        },
                        description: description.map(|en| PluginLocalizedText { en, zh_cn: None }),
                    },
                );
            } else if *locale == "zh-CN" {
                if let Some(entry) = out.get_mut(&id) {
                    entry.title.zh_cn = Some(title);
                    if let (Some(desc), Some(zh)) = (entry.description.as_mut(), description) {
                        desc.zh_cn = Some(zh);
                    }
                }
            }
        }
    }
    out
}

/// Find a built-in plugin manifest by key using the cached O(1) index.
pub fn find_builtin_manifest(plugin_key: &str) -> Option<PluginManifest> {
    let idx = *cached_builtin_catalog_index().get(plugin_key)?;
    cached_builtin_catalog().get(idx).cloned()
}

/// Validate every single manifest in the built-in catalog:
/// - Passes `validate_manifest` with zero global environment collisions
/// - Every manifest has non-empty English and Chinese (`zhCn`) names/descriptions
/// - Every notification-only channel has 0 Bot-visible tools.
pub fn validate_builtin_catalog() -> Result<usize, CoreError> {
    let catalog = builtin_plugin_catalog();
    let mut global_envs = BTreeSet::new();
    let mut keys = BTreeSet::new();

    for manifest in &catalog {
        if !keys.insert(manifest.key.clone()) {
            return Err(CoreError::validation(
                "duplicate_builtin_plugin",
                format!("Duplicate built-in plugin key '{}'", manifest.key),
            ));
        }
        validate_manifest(manifest, &global_envs)?;
        if manifest
            .name
            .zh_cn
            .as_deref()
            .unwrap_or("")
            .trim()
            .is_empty()
            || manifest
                .description
                .zh_cn
                .as_deref()
                .unwrap_or("")
                .trim()
                .is_empty()
        {
            return Err(CoreError::validation(
                "missing_zh_translation",
                format!(
                    "Built-in plugin '{}' is missing zhCn translation",
                    manifest.key
                ),
            ));
        }
        for field in &manifest.setup_fields {
            if let Some(env) = &field.environment {
                global_envs.insert(env.clone());
            }
        }
        for conn in &manifest.connections {
            if let Some(setup) = &conn.setup {
                for field in &setup.fields {
                    if let Some(env) = &field.environment {
                        global_envs.insert(env.clone());
                    }
                }
            }
            if ALL_NOTIFICATION_PLUGIN_KEYS.contains(&manifest.key.as_str()) {
                let discovered: Vec<crate::host_gate::DiscoveredMcpTool> = conn
                    .tools
                    .iter()
                    .map(|t| crate::host_gate::DiscoveredMcpTool {
                        name: t.name.clone(),
                        description: t.description.clone(),
                        input_schema: t.input_schema.clone(),
                        risk: Some(t.risk),
                        annotations: None,
                        meta: if t.host_only {
                            Some(json!({"hostOnly": true}))
                        } else {
                            None
                        },
                    })
                    .collect();
                let visible = crate::host_gate::filter_bot_visible_tools(Some(conn), &discovered);
                if !visible.is_empty() {
                    return Err(CoreError::validation(
                        "notification_exposed_bot_tool",
                        format!(
                            "Notification plugin '{}' must expose 0 Bot-visible tools",
                            manifest.key
                        ),
                    ));
                }
            }
        }
    }

    Ok(catalog.len())
}

#[cfg(test)]
mod category_tests {
    use super::*;

    #[test]
    fn every_builtin_plugin_has_a_fixed_category() {
        for key in ALL_BUILTIN_PLUGIN_KEYS {
            let category = plugin_category(key);
            assert_ne!(category, "custom", "{key} must map to a fixed category");
            assert!(PLUGIN_CATEGORIES.contains(&category));
        }
        for key in FEATURED_PLUGIN_KEYS {
            assert!(ALL_BUILTIN_PLUGIN_KEYS.contains(key));
        }
        assert_eq!(plugin_category("feishu-notify"), "notification");
        assert_eq!(plugin_category("my-private-mcp"), "custom");
    }

    #[test]
    fn builtin_catalog_declares_email_and_url_field_formats() {
        let email_manifest = find_builtin_manifest("email").expect("email manifest");
        let email_field = email_manifest.connections[0]
            .setup
            .as_ref()
            .unwrap()
            .fields
            .iter()
            .find(|f| f.name == "EMAIL_ADDRESS")
            .unwrap();
        assert_eq!(email_field.format.as_deref(), Some("email"));

        let dsh_manifest = find_builtin_manifest("dsh-web").expect("dsh-web manifest");
        let mcp_url = dsh_manifest.connections[0]
            .setup
            .as_ref()
            .unwrap()
            .fields
            .iter()
            .find(|f| f.name == "MCP_URL")
            .unwrap();
        assert_eq!(mcp_url.format.as_deref(), Some("mcp-url"));

        let bw_manifest = find_builtin_manifest("bitwarden").expect("bitwarden manifest");
        let bw_url = bw_manifest.connections[0]
            .setup
            .as_ref()
            .unwrap()
            .fields
            .iter()
            .find(|f| f.name == "BW_SERVER_URL")
            .unwrap();
        assert_eq!(bw_url.format.as_deref(), Some("https-origin"));
        let bw_email = bw_manifest.connections[0]
            .setup
            .as_ref()
            .unwrap()
            .fields
            .iter()
            .find(|f| f.name == "BW_EMAIL")
            .unwrap();
        assert_eq!(bw_email.format.as_deref(), Some("email"));

        let smtp_manifest = find_builtin_manifest("smtp-notify").expect("smtp-notify manifest");
        let smtp_host = smtp_manifest.connections[0]
            .setup
            .as_ref()
            .unwrap()
            .fields
            .iter()
            .find(|f| f.name == "SMTP_HOST")
            .unwrap();
        assert_eq!(smtp_host.format.as_deref(), Some("url"));

        let tg_manifest = find_builtin_manifest("telegram-notify").expect("telegram-notify");
        let tg_proxy = tg_manifest.connections[0]
            .setup
            .as_ref()
            .unwrap()
            .fields
            .iter()
            .find(|f| f.name == "TELEGRAM_PROXY_URL")
            .unwrap();
        assert_eq!(tg_proxy.format, None);
    }

    #[test]
    fn every_bot_visible_builtin_tool_has_bilingual_display_text() {
        let has_cjk = |s: &str| s.chars().any(|c| ('\u{4e00}'..='\u{9fff}').contains(&c));
        let mut checked = 0;
        for manifest in builtin_plugin_catalog() {
            for connector in &manifest.connections {
                for tool in connector.tools.iter().filter(|t| !t.host_only) {
                    let id = format!("{}:{}", manifest.key, tool.name);
                    let text = builtin_tool_display_text(&manifest.key, &tool.name)
                        .unwrap_or_else(|| panic!("{id}: missing locales tools entry"));
                    assert!(!text.title.en.trim().is_empty(), "{id}: empty en title");
                    let zh_title = text.title.zh_cn.as_deref().unwrap_or_default();
                    assert!(
                        has_cjk(zh_title),
                        "{id}: zh-CN title missing or not Chinese"
                    );
                    let desc = text
                        .description
                        .as_ref()
                        .unwrap_or_else(|| panic!("{id}: missing description"));
                    assert!(!desc.en.trim().is_empty(), "{id}: empty en description");
                    assert!(
                        desc.zh_cn.as_deref().is_some_and(has_cjk),
                        "{id}: zh-CN description missing or not Chinese"
                    );
                    checked += 1;
                }
            }
        }
        assert!(
            checked >= 165,
            "expected every visible built-in tool, got {checked}"
        );
    }

    #[test]
    fn locale_tool_entries_reference_existing_tools() {
        let catalog = builtin_plugin_catalog();
        for (key, locale, json) in BUILTIN_LOCALE_FILES {
            let manifest = catalog
                .iter()
                .find(|m| m.key == *key)
                .unwrap_or_else(|| panic!("{key}: locale file without built-in manifest"));
            let names: BTreeSet<&str> = manifest
                .connections
                .iter()
                .flat_map(|c| c.tools.iter().map(|t| t.name.as_str()))
                .collect();
            for tool in parse_locale_tool_texts(json).expect("valid locale").keys() {
                assert!(
                    names.contains(tool.as_str()),
                    "{key}/{locale}: stale tools entry '{tool}'"
                );
            }
        }
    }

    #[test]
    fn tool_display_text_never_changes_model_facing_descriptions() {
        let raw = builtin_manifests_without_locales();
        for manifest in builtin_plugin_catalog() {
            let base = raw
                .iter()
                .find(|m| m.key == manifest.key)
                .expect("same key");
            for (localized, original) in manifest.connections.iter().zip(&base.connections) {
                let a: Vec<_> = localized
                    .tools
                    .iter()
                    .map(|t| (&t.name, &t.description))
                    .collect();
                let b: Vec<_> = original
                    .tools
                    .iter()
                    .map(|t| (&t.name, &t.description))
                    .collect();
                assert_eq!(
                    a, b,
                    "{}: tool descriptions changed by locale overlay",
                    manifest.key
                );
            }
        }
    }

    #[test]
    fn every_builtin_setup_field_has_zh_cn_translation_from_plugin_directory() {
        for manifest in builtin_plugin_catalog() {
            for connector in &manifest.connections {
                let Some(setup) = connector.setup.as_ref() else {
                    continue;
                };
                if setup.instructions.is_some() {
                    assert!(
                        setup.instructions_i18n.contains_key("zh-CN"),
                        "{}: setup instructions lack zh-CN translation",
                        manifest.key
                    );
                }
                for field in &setup.fields {
                    let zh = field.i18n.get("zh-CN").unwrap_or_else(|| {
                        panic!("{}.{}: missing zh-CN translation", manifest.key, field.name)
                    });
                    assert!(
                        zh.label.as_deref().is_some_and(|v| !v.trim().is_empty()),
                        "{}.{}: zh-CN label is empty",
                        manifest.key,
                        field.name
                    );
                    if field.description.is_some() {
                        assert!(
                            zh.description.is_some(),
                            "{}.{}: zh-CN description missing",
                            manifest.key,
                            field.name
                        );
                    }
                    // Every translated label/description must contain Chinese characters
                    // unless it is a pure product/term name.
                    let has_cjk =
                        |s: &str| s.chars().any(|c| ('\u{4e00}'..='\u{9fff}').contains(&c));
                    if let Some(desc) = &zh.description {
                        assert!(
                            has_cjk(desc),
                            "{}.{}: zh-CN description not Chinese",
                            manifest.key,
                            field.name
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn email_fields_are_localized_with_placeholders() {
        let manifest = find_builtin_manifest("email").expect("email manifest");
        let fields = &manifest.connections[0].setup.as_ref().unwrap().fields;
        let address = fields.iter().find(|f| f.name == "EMAIL_ADDRESS").unwrap();
        assert_eq!(address.i18n["zh-CN"].label.as_deref(), Some("邮箱地址"));
        assert_eq!(address.placeholder.as_deref(), Some("name@example.com"));
        let owner = fields.iter().find(|f| f.name == "OWNER_ADDRESSES").unwrap();
        assert!(
            owner.i18n["zh-CN"]
                .description
                .as_deref()
                .unwrap()
                .contains("主人邮箱")
        );
    }

    #[test]
    fn cached_find_builtin_manifest_matches_full_catalog() {
        let catalog = builtin_plugin_catalog();
        for manifest in &catalog {
            let found = find_builtin_manifest(&manifest.key)
                .unwrap_or_else(|| panic!("missing cached manifest for {}", manifest.key));
            assert_eq!(found.key, manifest.key);
            assert_eq!(found.version, manifest.version);
            assert_eq!(found.connections.len(), manifest.connections.len());
        }
        assert!(find_builtin_manifest("non-existent-plugin-key").is_none());
    }
}
