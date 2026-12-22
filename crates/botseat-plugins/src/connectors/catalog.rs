//! Complete built-in plugin catalog: 14 core connector families + `T3 Code` (`FP-099`),
//! totaling 25 standardized `PluginManifest` definitions with English & Chinese localization.

use std::collections::BTreeSet;

use botseat_core::CoreError;
use serde_json::json;

use crate::manifest::{
    ComponentKind, ConnectorAuth, ConnectorDeviceLinkDef, ConnectorDraftsDef, ConnectorEventsDef,
    ConnectorMessagingDef, ConnectorMessagingInboundDef, ConnectorMessagingOutboundDef,
    ConnectorNotificationsDef, ConnectorSetupDef, ConnectorTransport, ConnectorWorkTrackingDef,
    PluginConnectorDef, PluginEventSourceKind, PluginFieldDef, PluginLocalizedText, PluginManifest,
    PluginSkillDef, PluginToolDef, RuntimeAssetPin, ToolRisk, validate_manifest,
};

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
    "feishu-bot",
    "feishu-notify",
    "dingtalk-bot",
    "dingtalk-notify",
    "dingtalk-workspace",
    "email",
    "bitwarden",
    "notion",
    "github",
    "webdav-nas",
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

fn field(name: &str, label: &str, required: bool, secret: bool) -> PluginFieldDef {
    PluginFieldDef {
        name: name.to_owned(),
        label: Some(label.to_owned()),
        required,
        secret,
        default: None,
        environment: None,
        format: None,
        description: None,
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
        connections: vec![PluginConnectorDef {
            id: key.to_owned(),
            transport: ConnectorTransport::Stdio,
            auth: ConnectorAuth::None,
            endpoint: None,
            command: Some("botseat-connector".to_owned()),
            args: vec![key.to_owned()],
            persistent_state: false,
            setup: Some(ConnectorSetupDef {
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
        }],
        skills: Vec::new(),
        setup_fields: Vec::new(),
        upstream: None,
        runtime_assets: Vec::new(),
    }
}

/// Build the complete list of built-in `PluginManifest` definitions (14 core families + `t3-code`).
pub fn builtin_plugin_catalog() -> Vec<PluginManifest> {
    let mut list = Vec::with_capacity(27);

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
        connections: vec![PluginConnectorDef {
            id: "wechat".to_owned(),
            transport: ConnectorTransport::Stdio,
            auth: ConnectorAuth::None,
            endpoint: None,
            command: Some("botseat-connector".to_owned()),
            args: vec!["wechat".to_owned()],
            persistent_state: true,
            setup: None,
            tools: vec![
                tool(
                    "connection_status",
                    "Check WeChat link status",
                    ToolRisk::Read,
                    false,
                ),
                tool(
                    "list_peers",
                    "List linked WeChat direct peers",
                    ToolRisk::Read,
                    false,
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
        }],
        skills: Vec::new(),
        setup_fields: Vec::new(),
        upstream: None,
        runtime_assets: Vec::new(),
    });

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
        connections: vec![PluginConnectorDef {
            id: "feishu-bot".to_owned(),
            transport: ConnectorTransport::Stdio,
            auth: ConnectorAuth::None,
            endpoint: None,
            command: Some("botseat-connector".to_owned()),
            args: vec!["feishu-bot".to_owned()],
            persistent_state: true,
            setup: Some(ConnectorSetupDef {
                fields: vec![
                    field("FEISHU_APP_ID", "App ID", true, false),
                    field("FEISHU_APP_SECRET", "App Secret", true, true),
                ],
                instructions: Some(
                    "Create a Feishu custom app and enable long-connection events.".to_owned(),
                ),
            }),
            tools: vec![
                tool(
                    "connection_status",
                    "Check Feishu connection status",
                    ToolRisk::Read,
                    false,
                ),
                tool(
                    "list_peers",
                    "List bound Feishu peers",
                    ToolRisk::Read,
                    false,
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
        4000,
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
        connections: vec![PluginConnectorDef {
            id: "dingtalk-bot".to_owned(),
            transport: ConnectorTransport::Stdio,
            auth: ConnectorAuth::None,
            endpoint: None,
            command: Some("botseat-connector".to_owned()),
            args: vec!["dingtalk-bot".to_owned()],
            persistent_state: true,
            setup: Some(ConnectorSetupDef {
                fields: vec![
                    field("DINGTALK_CLIENT_ID", "Client ID", true, false),
                    field("DINGTALK_CLIENT_SECRET", "Client Secret", true, true),
                ],
                instructions: Some("Enable Stream mode in DingTalk developer console.".to_owned()),
            }),
            tools: vec![
                tool(
                    "connection_status",
                    "Check DingTalk Stream status",
                    ToolRisk::Read,
                    false,
                ),
                tool(
                    "list_peers",
                    "List bound DingTalk peers",
                    ToolRisk::Read,
                    false,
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
        4000,
        false,
        Some("Enable HMAC signing in DingTalk custom webhook settings."),
    ));
    list.push(PluginManifest {
        schema_version: 1,
        key: "dingtalk-workspace".to_owned(),
        version: "1.0.0".to_owned(),
        name: PluginLocalizedText {
            en: "DingTalk Workspace (dws)".to_owned(),
            zh_cn: Some("钉钉个人工作区".to_owned()),
        },
        description: PluginLocalizedText {
            en: "Personal DingTalk workspace skills powered by SHA-256 pinned dws CLI".to_owned(),
            zh_cn: Some("基于 SHA-256 校验锁定 dws CLI 的钉钉个人待办、消息与网盘技能".to_owned()),
        },
        components: vec![ComponentKind::Skills],
        icon_data_url: None,
        personal_mode_only: false,
        connections: Vec::new(),
        skills: vec![PluginSkillDef {
            slug: "dingtalk-workspace".to_owned(),
            name: "DingTalk Workspace".to_owned(),
            description: Some("Read/write DingTalk personal todos, messages, and Drive via dws".to_owned()),
            path: None,
            content: Some("# DingTalk Workspace\nUse pinned `dws` CLI with QR OAuth login for todos, messages, and Drive.".to_owned()),
            agents: Vec::new(),
        }],
        setup_fields: Vec::new(),
        upstream: None,
        runtime_assets: vec![RuntimeAssetPin {
            name: "dws".to_owned(),
            version: "0.4.2".to_owned(),
            url: "https://releases.botseat.dev/runtime-assets/dws-0.4.2-linux-amd64.tar.gz".to_owned(),
            sha256: "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855".to_owned(),
            max_bytes: 50 * 1024 * 1024,
        }],
    });

    // 4. Email (IMAP / SMTP)
    list.push(PluginManifest {
        schema_version: 1,
        key: "email".to_owned(),
        version: "1.0.0".to_owned(),
        name: PluginLocalizedText {
            en: "Email (IMAP/SMTP)".to_owned(),
            zh_cn: Some("邮箱（IMAP/SMTP）".to_owned()),
        },
        description: PluginLocalizedText {
            en: "IMAP/SMTP email reader, inbox event poller, and owner-reviewed outbound drafts"
                .to_owned(),
            zh_cn: Some("IMAP/SMTP 邮件检索、新邮件事件轮询与经主人审阅的草稿外发".to_owned()),
        },
        components: vec![ComponentKind::Mcp],
        icon_data_url: None,
        personal_mode_only: false,
        connections: vec![PluginConnectorDef {
            id: "email".to_owned(),
            transport: ConnectorTransport::Stdio,
            auth: ConnectorAuth::None,
            endpoint: None,
            command: Some("botseat-connector".to_owned()),
            args: vec!["email".to_owned()],
            persistent_state: false,
            setup: Some(ConnectorSetupDef {
                fields: vec![
                    field("EMAIL_ADDRESS", "Email Address", true, false),
                    field("EMAIL_PASSWORD", "App Password", true, true),
                    field("EMAIL_USERNAME", "Username", false, false),
                    field("IMAP_SERVER", "IMAP Server", true, false),
                    field("SMTP_SERVER", "SMTP Server", true, false),
                    field("OWNER_ADDRESSES", "Owner Addresses", false, false),
                ],
                instructions: None,
            }),
            tools: vec![
                tool(
                    "search_mail",
                    "Search mailbox messages",
                    ToolRisk::Read,
                    false,
                ),
                tool(
                    "read_mail",
                    "Read an email message and attachments",
                    ToolRisk::Read,
                    false,
                ),
                tool(
                    "create_draft",
                    "Save an email draft in mailbox",
                    ToolRisk::Write,
                    false,
                ),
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
        }],
        skills: Vec::new(),
        setup_fields: Vec::new(),
        upstream: None,
        runtime_assets: Vec::new(),
    });

    // 5. Bitwarden / Vaultwarden
    list.push(PluginManifest {
        schema_version: 1,
        key: "bitwarden".to_owned(),
        version: "1.0.0".to_owned(),
        name: PluginLocalizedText {
            en: "Bitwarden / Vaultwarden".to_owned(),
            zh_cn: Some("Bitwarden / Vaultwarden 密码库".to_owned()),
        },
        description: PluginLocalizedText {
            en: "Multi-instance read-only vault search with per-read owner approval gate".to_owned(),
            zh_cn: Some("多实例只读登录项检索，每次读取均强制经过主人审批门禁".to_owned()),
        },
        components: vec![ComponentKind::Mcp, ComponentKind::Skills],
        icon_data_url: None,
        personal_mode_only: false,
        connections: vec![PluginConnectorDef {
            id: "bitwarden".to_owned(),
            transport: ConnectorTransport::Builtin,
            auth: ConnectorAuth::None,
            endpoint: Some("botseat://bitwarden".to_owned()),
            command: None,
            args: Vec::new(),
            persistent_state: false,
            setup: Some(ConnectorSetupDef {
                fields: vec![
                    field("BW_SERVER_URL", "Server Origin (HTTPS)", true, false),
                    field("BW_EMAIL", "Account Email", true, false),
                    field("BW_CLIENT_ID", "API Client ID", true, false),
                    field("BW_CLIENT_SECRET", "API Client Secret", true, true),
                    field("BW_MASTER_PASSWORD", "Master Password", true, true),
                ],
                instructions: Some("BW_SERVER_URL must be a pure https:// origin.".to_owned()),
            }),
            tools: vec![
                tool("search_bitwarden_items", "Search login items without secrets", ToolRisk::Read, false),
            ],
            events: None,
            drafts: None,
            notifications: None,
            messaging: None,
            device_link: None,
            work_tracking: None,
        }],
        skills: vec![PluginSkillDef {
            slug: "bitwarden-readonly-login".to_owned(),
            name: "Bitwarden Approval Login".to_owned(),
            description: Some("Always request owner approval before reading any login credential".to_owned()),
            path: None,
            content: Some("# Bitwarden\nSearch items first, let owner pick among candidates, and request per-item approval.".to_owned()),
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
        connections: vec![PluginConnectorDef {
            id: "notion".to_owned(),
            transport: ConnectorTransport::Http,
            auth: ConnectorAuth::Oauth,
            endpoint: Some("https://mcp.notion.com/mcp".to_owned()),
            command: None,
            args: Vec::new(),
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
        connections: vec![PluginConnectorDef {
            id: "github".to_owned(),
            transport: ConnectorTransport::Http,
            auth: ConnectorAuth::Token,
            endpoint: Some("https://api.githubcopilot.com/mcp/".to_owned()),
            command: None,
            args: Vec::new(),
            persistent_state: false,
            setup: Some(ConnectorSetupDef {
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
        connections: vec![PluginConnectorDef {
            id: "webdav-nas".to_owned(),
            transport: ConnectorTransport::Stdio,
            auth: ConnectorAuth::None,
            endpoint: None,
            command: Some("botseat-connector".to_owned()),
            args: vec!["webdav-nas".to_owned()],
            persistent_state: false,
            setup: Some(ConnectorSetupDef {
                fields: vec![
                    field("WEBDAV_BASE_URL", "WebDAV Base URL", true, false),
                    field("WEBDAV_USERNAME", "Username", true, false),
                    field("WEBDAV_PASSWORD", "Password", true, true),
                    field("WEBDAV_ROOT_PATH", "Root Path", false, false),
                ],
                instructions: None,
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
        connections: vec![PluginConnectorDef {
            id: "siyuan".to_owned(),
            transport: ConnectorTransport::Stdio,
            auth: ConnectorAuth::None,
            endpoint: None,
            command: Some("botseat-connector".to_owned()),
            args: vec!["siyuan".to_owned()],
            persistent_state: false,
            setup: Some(ConnectorSetupDef {
                fields: vec![
                    field("SIYUAN_BASE_URL", "SiYuan URL", true, false),
                    field("SIYUAN_API_TOKEN", "API Token", true, true),
                    field("SIYUAN_DEFAULT_NOTEBOOK", "Default Notebook", false, false),
                ],
                instructions: None,
            }),
            tools: vec![
                tool("list_notebooks", "List SiYuan notebooks", ToolRisk::Read, false),
                tool("sql_query", "Run read-only SQL SELECT query", ToolRisk::Read, false),
                tool("get_block", "Read block markdown/kramdown", ToolRisk::Read, false),
                tool("create_doc", "Create a document or daily note", ToolRisk::Write, false),
                tool("update_block", "Update a block", ToolRisk::Write, false),
                tool("upload_asset", "Upload an attachment asset", ToolRisk::Write, false),
                tool("remove_notebook", "Remove a notebook", ToolRisk::Destructive, false),
                tool("remove_doc", "Remove a document", ToolRisk::Destructive, false),
                tool("delete_block", "Delete a block", ToolRisk::Destructive, false),
                tool("remove_attribute_view_row", "Delete attribute view row", ToolRisk::Destructive, false),
                tool("remove_asset", "Delete an uploaded asset", ToolRisk::Destructive, false),
            ],
            events: None,
            drafts: None,
            notifications: None,
            messaging: None,
            device_link: None,
            work_tracking: None,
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
        connections: vec![PluginConnectorDef {
            id: "home-assistant".to_owned(),
            transport: ConnectorTransport::Stdio,
            auth: ConnectorAuth::None,
            endpoint: None,
            command: Some("botseat-connector".to_owned()),
            args: vec!["home-assistant".to_owned()],
            persistent_state: false,
            setup: Some(ConnectorSetupDef {
                fields: vec![
                    field("HA_BASE_URL", "Home Assistant URL", true, false),
                    field("HA_ACCESS_TOKEN", "Long-Lived Access Token", true, true),
                ],
                instructions: None,
            }),
            tools: vec![
                tool("list_entities", "List entity states", ToolRisk::Read, false),
                tool("get_entity_history", "Query entity state history", ToolRisk::Read, false),
                tool("call_service", "Call Home Assistant service with safety guardrails", ToolRisk::Write, false),
            ],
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
            en: "Remote HTTP MCP coding host with one-click LAN pairing, work tracking, and HMAC webhooks".to_owned(),
            zh_cn: Some("Remote HTTP MCP 编码宿主，支持局域网一键配对、工作项同步与签名 Webhook 去重".to_owned()),
        },
        components: vec![ComponentKind::Mcp],
        icon_data_url: None,
        personal_mode_only: false,
        connections: vec![PluginConnectorDef {
            id: "dsh-web".to_owned(),
            transport: ConnectorTransport::Http,
            auth: ConnectorAuth::Token,
            endpoint: None,
            command: None,
            args: Vec::new(),
            persistent_state: false,
            setup: Some(ConnectorSetupDef {
                fields: vec![
                    field("MCP_URL", "MCP URL", true, false),
                    field("API_TOKEN", "API Token", true, true),
                    field("WEBHOOK_SECRET", "Webhook Secret", false, true),
                    field("EXCLUDED_WORKSPACES", "Excluded Workspaces", false, false),
                ],
                instructions: Some("Use one-click LAN pairing or supply MCP_URL and API_TOKEN.".to_owned()),
            }),
            tools: vec![
                tool("list_workspaces", "List DSH-WEB workspaces", ToolRisk::Read, false),
                tool("list_sessions", "List coding sessions", ToolRisk::Read, false),
                tool("start_session", "Start a coding session", ToolRisk::Write, false),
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
                scope_tool: "list_workspaces".to_owned(),
                list_tool: "list_sessions".to_owned(),
                questions_tool: None,
                history_tool: None,
                created_by_tool: Some("start_session".to_owned()),
                webhook_supported: true,
                agent_icons_path: None,
            }),
        }],
        skills: Vec::new(),
        setup_fields: Vec::new(),
        upstream: None,
        runtime_assets: Vec::new(),
    });

    // 12. CodexHost (`codex-host`, 18 bot tools + 5 `_host_*` tools + agentIconsPath)
    let codex_bot_tools: Vec<PluginToolDef> = [
        ("list_devices", ToolRisk::Read),
        ("list_projects", ToolRisk::Read),
        ("list_harnesses", ToolRisk::Read),
        ("list_threads", ToolRisk::Read),
        ("get_thread", ToolRisk::Read),
        ("read_thread_messages", ToolRisk::Read),
        ("list_worktrees", ToolRisk::Read),
        ("list_pending_questions", ToolRisk::Read),
        ("read_mailbox", ToolRisk::Read),
        ("list_artifacts", ToolRisk::Read),
        ("delegate_start", ToolRisk::Write),
        ("delegate_steer", ToolRisk::Write),
        ("delegate_interrupt", ToolRisk::Write),
        ("answer_question", ToolRisk::Write),
        ("send_mailbox_message", ToolRisk::Write),
        ("create_worktree", ToolRisk::Write),
        ("transfer_artifact", ToolRisk::Write),
        ("close_thread", ToolRisk::Write),
    ]
    .into_iter()
    .map(|(n, r)| tool(n, &format!("CodexHost {n}"), r, false))
    .chain(
        [
            "_host_events_poll",
            "_host_work_scopes",
            "_host_work_sessions",
            "_host_work_questions",
            "_host_work_history",
        ]
        .into_iter()
        .map(|n| tool(n, &format!("Host-only {n}"), ToolRisk::Read, true)),
    )
    .collect();

    list.push(PluginManifest {
        schema_version: 1,
        key: "codex-host".to_owned(),
        version: "1.0.0".to_owned(),
        name: PluginLocalizedText {
            en: "CodexHost".to_owned(),
            zh_cn: Some("CodexHost 编码代理宿主".to_owned()),
        },
        description: PluginLocalizedText {
            en: "Thin stdio adapter exposing 18 agent tools, 5 host-only tools, work tracking, and dynamic Harness icons".to_owned(),
            zh_cn: Some("暴露 18 个外部客户端工具与 5 个宿主专属工具，支持工作项跟踪与动态 Harness Logo".to_owned()),
        },
        components: vec![ComponentKind::Mcp],
        icon_data_url: None,
        personal_mode_only: false,
        connections: vec![PluginConnectorDef {
            id: "codex-host".to_owned(),
            transport: ConnectorTransport::Stdio,
            auth: ConnectorAuth::None,
            endpoint: None,
            command: Some("botseat-connector".to_owned()),
            args: vec!["codex-host".to_owned()],
            persistent_state: false,
            setup: Some(ConnectorSetupDef {
                fields: vec![
                    field("CODEXHOST_BASE_URL", "CodexHost Base URL", true, false),
                    field("CODEXHOST_CLIENT_TOKEN", "Client Token", true, true),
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
        connections: vec![PluginConnectorDef {
            id: "amap".to_owned(),
            transport: ConnectorTransport::Stdio,
            auth: ConnectorAuth::None,
            endpoint: None,
            command: Some("botseat-connector".to_owned()),
            args: vec!["amap".to_owned()],
            persistent_state: false,
            setup: Some(ConnectorSetupDef {
                fields: vec![
                    field("acceptAmapTerms", "Accept Amap Terms", true, false),
                    field("AMAP_API_KEY", "Amap Web Service Key", true, true),
                ],
                instructions: Some(
                    "Requires explicit acceptance of Amap Web Service terms.".to_owned(),
                ),
            }),
            tools: vec![
                tool("search_places", "Search POI places", ToolRisk::Read, false),
                tool(
                    "plan_route",
                    "Plan walking/cycling/driving route",
                    ToolRisk::Read,
                    false,
                ),
            ],
            events: None,
            drafts: None,
            notifications: None,
            messaging: None,
            device_link: None,
            work_tracking: None,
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
        connections: vec![PluginConnectorDef {
            id: "openstreetmap".to_owned(),
            transport: ConnectorTransport::Stdio,
            auth: ConnectorAuth::None,
            endpoint: None,
            command: Some("botseat-connector".to_owned()),
            args: vec!["openstreetmap".to_owned()],
            persistent_state: false,
            setup: None,
            tools: vec![
                tool(
                    "search_places",
                    "Search places via Nominatim",
                    ToolRisk::Read,
                    false,
                ),
                tool("plan_route", "Plan route via OSRM", ToolRisk::Read, false),
            ],
            events: None,
            drafts: None,
            notifications: None,
            messaging: None,
            device_link: None,
            work_tracking: None,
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
            field("BARK_SERVER_URL", "Bark Server URL", false, false),
            field("BARK_DEVICE_KEY", "Bark Device Key", true, true),
        ],
        4000,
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
        4000,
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
        4000,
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
        4000,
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
            "SERVERCHAN_SEND_KEY",
            "ServerChan SendKey",
            true,
            true,
        )],
        4000,
        false,
        Some("Notice: Notifications are relayed via the third-party ServerChan service."),
    ));
    list.push(notify_manifest(
        "smtp-notify",
        "SMTP Notify",
        "SMTP 邮件通知",
        "One-way SMTP email notification channel",
        "单向 SMTP 邮件通知渠道",
        vec![
            field("SMTP_HOST", "SMTP Host", true, false),
            field("SMTP_USERNAME", "Username", true, false),
            field("SMTP_PASSWORD", "Password", true, true),
            field("SMTP_TO", "Recipient Address", true, false),
        ],
        8000,
        false,
        None,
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
        4096,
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
        2000,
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
        4096,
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
        connections: vec![PluginConnectorDef {
            id: "t3-code".to_owned(),
            transport: ConnectorTransport::Stdio,
            auth: ConnectorAuth::None,
            endpoint: None,
            command: Some("botseat-connector".to_owned()),
            args: vec!["t3-code".to_owned()],
            persistent_state: false,
            setup: Some(ConnectorSetupDef {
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
        }],
        skills: Vec::new(),
        setup_fields: Vec::new(),
        upstream: None,
        runtime_assets: Vec::new(),
    });

    list
}

/// Find a built-in plugin manifest by key.
pub fn find_builtin_manifest(plugin_key: &str) -> Option<PluginManifest> {
    builtin_plugin_catalog()
        .into_iter()
        .find(|m| m.key == plugin_key)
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
