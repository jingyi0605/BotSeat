//! Stage 1.1 verification tests: manifest validation, path traversal & symlink blocking,
//! SHA-256 verification, custom MCP-JSON 4-variant parsing & masking, and proptest host-tool isolation.

use std::collections::{BTreeMap, BTreeSet};
use std::io::{Cursor, Write};

use botseat_plugins::custom_mcp::{
    CustomMcpTransport, ensure_stdio_confirmed, parse_custom_mcp_json,
};
use botseat_plugins::host_gate::{
    DiscoveredMcpTool, McpToolAnnotations, ToolInvocationContext, collect_host_tools,
    enforce_tool_invocation_gate, filter_bot_visible_tools,
};
use botseat_plugins::manifest::{
    ComponentKind, ConnectorAuth, ConnectorDeviceLinkDef, ConnectorDraftsDef, ConnectorEventsDef,
    ConnectorMessagingDef, ConnectorMessagingInboundDef, ConnectorMessagingOutboundDef,
    ConnectorNotificationsDef, ConnectorSetupDef, ConnectorTransport, MAX_PACKAGE_FILES,
    PluginConnectorDef, PluginEventSourceKind, PluginFieldDef, PluginLocalizedText, PluginManifest,
    PluginToolDef, ToolRisk, UpstreamPin, export_sanitized_zip, extract_validated_package_to_dir,
    safe_package_path, sha256_hex_bytes, validate_manifest, validate_package_files,
    validate_zip_package,
};
use botseat_plugins::redactor::MASKED_SECRET_VALUE;
use proptest::prelude::*;
use serde_json::json;
use zip::write::SimpleFileOptions;
use zip::{CompressionMethod, ZipWriter};

fn sample_manifest() -> PluginManifest {
    PluginManifest {
        schema_version: 1,
        key: "acme.demo".to_owned(),
        version: "1.2.3".to_owned(),
        name: PluginLocalizedText {
            en: "Acme Demo".to_owned(),
            zh_cn: Some("示例插件".to_owned()),
        },
        description: PluginLocalizedText {
            en: "Demo plugin".to_owned(),
            zh_cn: Some("示例说明".to_owned()),
        },
        components: vec![ComponentKind::Mcp],
        icon_data_url: None,
        personal_mode_only: false,
        author: None,
        connections: vec![PluginConnectorDef {
            id: "main".to_owned(),
            transport: ConnectorTransport::Http,
            auth: ConnectorAuth::Token,
            oauth: None,
            endpoint: Some("https://mcp.example.com/mcp".to_owned()),
            headers: Default::default(),
            command: None,
            args: Vec::new(),
            cwd: None,
            env: std::collections::BTreeMap::new(),
            persistent_state: false,
            setup: Some(ConnectorSetupDef {
                fields: vec![PluginFieldDef {
                    name: "API_TOKEN".to_owned(),
                    label: Some("API Token".to_owned()),
                    required: true,
                    secret: true,
                    default: None,
                    environment: Some("ACME_DEMO_TOKEN".to_owned()),
                    format: None,
                    description: None,
                    placeholder: None,
                    header_name: None,
                    value_template: None,
                    i18n: Default::default(),
                }],
                instructions: None,
                instructions_i18n: Default::default(),
            }),
            tools: vec![PluginToolDef {
                name: "search_items".to_owned(),
                description: Some("Search".to_owned()),
                risk: ToolRisk::Read,
                input_schema: json!({"type": "object", "properties": {}}),
                read_only_hint: Some(true),
                host_only: false,
            }],
            events: Some(ConnectorEventsDef {
                source: PluginEventSourceKind::Plugin,
                poll_tool: "_host_poll_events".to_owned(),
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
    }
}

#[test]
fn rejects_unsafe_paths_private_files_and_zip_symlinks() {
    for bad in [
        "",
        "/etc/passwd",
        "../secret.txt",
        "a/../b",
        "a/./b",
        "a\\b",
        "C:evil",
        "bad\0name",
        ".env",
        ".env.local",
        "sub/.git/config",
        "node_modules/pkg/index.js",
        "credentials.json",
        "auth.json",
    ] {
        assert!(
            safe_package_path(bad).is_err(),
            "path '{bad}' should have been rejected"
        );
    }

    assert_eq!(
        safe_package_path("skills/guide.md").unwrap(),
        "skills/guide.md"
    );

    // ZIP containing a symlink (Unix mode 0o120777) MUST be rejected
    let manifest_bytes = serde_json::to_vec(&sample_manifest()).unwrap();
    let mut cursor = Cursor::new(Vec::new());
    {
        let mut writer = ZipWriter::new(&mut cursor);
        let normal = SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);
        writer.start_file("plugin.json", normal).unwrap();
        writer.write_all(&manifest_bytes).unwrap();

        let sym_opts = SimpleFileOptions::default().compression_method(CompressionMethod::Stored);
        writer
            .add_symlink("escape_link", "/etc/passwd", sym_opts)
            .unwrap();
        writer.finish().unwrap();
    }

    let err = validate_zip_package(cursor.get_ref(), &BTreeSet::new()).unwrap_err();
    assert_eq!(err.code(), "unsafe_archive_link");
}

#[test]
fn rejects_secret_default_env_conflict_oversize_and_sha_mismatch() {
    // 1. Secret field with default value rejected
    let mut m = sample_manifest();
    m.connections[0].setup.as_mut().unwrap().fields[0].default = Some(json!("hardcoded"));
    assert_eq!(
        validate_manifest(&m, &BTreeSet::new()).unwrap_err().code(),
        "invalid_manifest"
    );

    // 2. Global environment variable conflict rejected with 409 plugin_env_conflict
    let m2 = sample_manifest();
    let existing = BTreeSet::from(["ACME_DEMO_TOKEN".to_owned()]);
    let err = validate_manifest(&m2, &existing).unwrap_err();
    assert_eq!(err.code(), "plugin_env_conflict");
    assert_eq!(err.http_status(), 409);

    // 3. Host-only role overlap rejected
    let mut m3 = sample_manifest();
    m3.connections[0].drafts = Some(ConnectorDraftsDef {
        platform: "email".to_owned(),
        tool: "_host_poll_events".to_owned(), // overlaps with events.pollTool
    });
    assert_eq!(
        validate_manifest(&m3, &BTreeSet::new()).unwrap_err().code(),
        "invalid_manifest"
    );

    // 4. Upstream SHA-256 mismatch rejected
    let mut m4 = sample_manifest();
    let good_content = b"hello skill".to_vec();
    let mut up_files = BTreeMap::new();
    up_files.insert("skills/a.md".to_owned(), "0".repeat(64));
    m4.upstream = Some(UpstreamPin {
        repository: "https://github.com/example/plugin".to_owned(),
        commit_sha: "a".repeat(40),
        files: up_files,
    });
    let mut pkg_files = BTreeMap::new();
    pkg_files.insert("plugin.json".to_owned(), serde_json::to_vec(&m4).unwrap());
    pkg_files.insert("skills/a.md".to_owned(), good_content.clone());
    assert_eq!(
        validate_package_files(pkg_files, &BTreeSet::new())
            .unwrap_err()
            .code(),
        "sha256_mismatch"
    );

    // 5. Correct SHA-256 passes + export ZIP + extract with canonicalize
    let mut m5 = m4;
    m5.upstream
        .as_mut()
        .unwrap()
        .files
        .insert("skills/a.md".to_owned(), sha256_hex_bytes(&good_content));
    let mut extra = BTreeMap::new();
    extra.insert("skills/a.md".to_owned(), good_content);
    let zip_bytes = export_sanitized_zip(&m5, &extra).unwrap();
    let validated = validate_zip_package(&zip_bytes, &BTreeSet::new()).unwrap();
    let tmp = tempfile::tempdir().unwrap();
    let extracted = extract_validated_package_to_dir(&validated, tmp.path()).unwrap();
    assert!(extracted.join("plugin.json").is_file());
    assert!(extracted.join("skills/a.md").is_file());

    // 6. Over 1,000 files rejected
    let mut too_many = BTreeMap::new();
    too_many.insert(
        "plugin.json".to_owned(),
        serde_json::to_vec(&sample_manifest()).unwrap(),
    );
    for i in 0..=MAX_PACKAGE_FILES {
        too_many.insert(format!("f/{i}.txt"), vec![b'x']);
    }
    assert_eq!(
        validate_package_files(too_many, &BTreeSet::new())
            .unwrap_err()
            .code(),
        "plugin_package_too_large"
    );
}

#[test]
fn parses_all_4_custom_mcp_json_variants_masks_secrets_and_reports_diagnostics() {
    let existing = BTreeSet::from(["existing-srv".to_owned()]);

    // Variant 1: standard mcpServers with conflict, disabled, unknown field, editor var & secrets
    let v1 = r#"{
        "mcpServers": {
            "existing-srv": {
                "url": "https://api.example.com/mcp",
                "type": "streamable-http",
                "headers": { "Authorization": "Bearer super-secret-999" }
            },
            "local-tool": {
                "command": "npx",
                "args": ["-y", "@example/mcp", "${workspaceFolder}"],
                "env": { "API_KEY": "sk-live-secret-123" },
                "envFile": ".env",
                "extraUnknown": true
            },
            "disabled-sse": {
                "url": "https://sse.example.com/events",
                "type": "sse",
                "disabled": true
            }
        }
    }"#;
    let out1 = parse_custom_mcp_json(v1, &existing);
    assert!(out1.preview.errors.is_empty());
    assert_eq!(out1.preview.servers.len(), 3);
    assert!(!out1.preview.masked_export_json.contains("super-secret-999"));
    assert!(
        !out1
            .preview
            .masked_export_json
            .contains("sk-live-secret-123")
    );
    assert!(
        out1.preview
            .masked_export_json
            .contains(MASKED_SECRET_VALUE)
    );

    let conflict_item = out1
        .preview
        .servers
        .iter()
        .find(|s| s.name == "existing-srv")
        .unwrap();
    assert!(conflict_item.conflict);
    assert!(!conflict_item.selected_by_default);
    assert_eq!(conflict_item.header_keys, vec!["Authorization".to_owned()]);

    let stdio_item = out1
        .preview
        .servers
        .iter()
        .find(|s| s.name == "local-tool")
        .unwrap();
    assert_eq!(stdio_item.transport, CustomMcpTransport::Stdio);
    assert!(stdio_item.requires_stdio_confirm);
    assert!(stdio_item.warnings.len() >= 2);
    assert!(ensure_stdio_confirmed(&out1.payloads, false).is_err());
    assert!(ensure_stdio_confirmed(&out1.payloads, true).is_ok());

    let disabled_item = out1
        .preview
        .servers
        .iter()
        .find(|s| s.name == "disabled-sse")
        .unwrap();
    assert!(disabled_item.disabled);
    assert!(!disabled_item.selected_by_default);

    // Variant 2: VS Code `servers`
    let v2 = r#"{"servers": {"vs-remote": {"url": "https://mcp.vscode.test/mcp"}}}"#;
    let out2 = parse_custom_mcp_json(v2, &BTreeSet::new());
    assert!(out2.preview.errors.is_empty());
    assert_eq!(out2.preview.servers.len(), 1);
    assert_eq!(out2.preview.servers[0].name, "vs-remote");

    // Variant 3: Single object
    let v3 = r#"{"name": "solo", "url": "https://solo.test/mcp"}"#;
    let out3 = parse_custom_mcp_json(v3, &BTreeSet::new());
    assert!(out3.preview.errors.is_empty());
    assert_eq!(out3.preview.servers[0].name, "solo");

    // Variant 4: Array
    let v4 = r#"[{"name": "a", "url": "https://a.test/mcp"}, {"name": "b", "command": "echo"}]"#;
    let out4 = parse_custom_mcp_json(v4, &BTreeSet::new());
    assert!(out4.preview.errors.is_empty());
    assert_eq!(out4.preview.servers.len(), 2);

    // Syntax error returns line & column
    let bad_syntax = "{\n  \"mcpServers\": {\n    broken\n  }\n}";
    let err_out = parse_custom_mcp_json(bad_syntax, &BTreeSet::new());
    assert_eq!(err_out.preview.errors.len(), 1);
    assert!(err_out.preview.errors[0].line.is_some());
    assert!(err_out.preview.errors[0].column.is_some());

    // Mutual exclusion error (both command and url)
    let both = r#"{"name": "bad", "command": "x", "url": "https://x.test"}"#;
    let both_out = parse_custom_mcp_json(both, &BTreeSet::new());
    assert!(!both_out.preview.errors.is_empty());
    assert_eq!(
        both_out.preview.errors[0].server_name.as_deref(),
        Some("bad")
    );
}

#[test]
fn host_gate_blocks_all_host_tools_and_enforces_research_readonly() {
    let conn = PluginConnectorDef {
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
        tools: Vec::new(),
        events: Some(ConnectorEventsDef {
            source: PluginEventSourceKind::Plugin,
            poll_tool: "poll_events".to_owned(),
            interval_seconds: Some(60),
            long_poll: false,
        }),
        drafts: Some(ConnectorDraftsDef {
            platform: "email".to_owned(),
            tool: "send_reviewed".to_owned(),
        }),
        notifications: Some(ConnectorNotificationsDef {
            deliver_tool: "deliver_notification".to_owned(),
            max_text_chars: Some(2000),
            supports_priority: false,
        }),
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
    };

    let discovered = vec![
        DiscoveredMcpTool {
            name: "list_peers".to_owned(),
            description: None,
            input_schema: json!({"type": "object"}),
            risk: Some(ToolRisk::Read),
            annotations: Some(McpToolAnnotations {
                read_only_hint: Some(true),
                ..Default::default()
            }),
            meta: None,
        },
        DiscoveredMcpTool {
            name: "create_note".to_owned(),
            description: None,
            input_schema: json!({"type": "object"}),
            risk: Some(ToolRisk::Write),
            annotations: Some(McpToolAnnotations {
                read_only_hint: Some(false),
                ..Default::default()
            }),
            meta: None,
        },
        DiscoveredMcpTool {
            name: "poll_messages".to_owned(),
            description: None,
            input_schema: json!({"type": "object"}),
            risk: None,
            annotations: None,
            meta: None,
        },
        DiscoveredMcpTool {
            name: "device_link_start".to_owned(),
            description: None,
            input_schema: json!({"type": "object"}),
            risk: None,
            annotations: None,
            meta: None,
        },
        DiscoveredMcpTool {
            name: "_host_work_scopes".to_owned(),
            description: None,
            input_schema: json!({"type": "object"}),
            risk: None,
            annotations: None,
            meta: Some(json!({"hostOnly": true})),
        },
    ];

    let visible = filter_bot_visible_tools(Some(&conn), &discovered);
    let visible_names: BTreeSet<&str> = visible.iter().map(|t| t.name.as_str()).collect();
    assert_eq!(visible_names, BTreeSet::from(["list_peers", "create_note"]));

    // Direct call to deviceLink tool -> 403 plugin_host_tool_unsupported
    let err_dl = enforce_tool_invocation_gate(
        Some(&conn),
        &discovered,
        "device_link_start",
        ToolInvocationContext::BotAgent,
    )
    .unwrap_err();
    assert_eq!(err_dl.http_status(), 403);
    assert_eq!(err_dl.code(), "plugin_host_tool_unsupported");

    // Direct call to messaging/events/meta host tool -> 404 plugin_tool_not_found
    for hidden in ["poll_messages", "_host_work_scopes", "deliver_notification"] {
        let err = enforce_tool_invocation_gate(
            Some(&conn),
            &discovered,
            hidden,
            ToolInvocationContext::BotAgent,
        )
        .unwrap_err();
        assert_eq!(err.http_status(), 404);
        assert_eq!(err.code(), "plugin_tool_not_found");
    }

    // Research readonly allows readOnlyHint=true, blocks write tool with 403 readonly_mcp_tool_required
    assert!(
        enforce_tool_invocation_gate(
            Some(&conn),
            &discovered,
            "list_peers",
            ToolInvocationContext::ResearchReadOnly,
        )
        .is_ok()
    );
    let err_ro = enforce_tool_invocation_gate(
        Some(&conn),
        &discovered,
        "create_note",
        ToolInvocationContext::ResearchReadOnly,
    )
    .unwrap_err();
    assert_eq!(err_ro.http_status(), 403);
    assert_eq!(err_ro.code(), "readonly_mcp_tool_required");

    // Host subsystem is allowed to call host tools
    assert!(
        enforce_tool_invocation_gate(
            Some(&conn),
            &discovered,
            "device_link_start",
            ToolInvocationContext::HostSubsystem,
        )
        .is_ok()
    );
}

proptest! {
    #[test]
    fn host_only_tools_and_bot_visible_tools_are_always_disjoint(
        normal_names in proptest::collection::vec("[a-z][a-z0-9_]{1,12}", 1..15),
        host_meta_names in proptest::collection::vec("[a-z][a-z0-9_]{1,12}", 1..8),
    ) {
        let mut discovered = Vec::new();
        for name in &normal_names {
            discovered.push(DiscoveredMcpTool {
                name: name.clone(),
                description: None,
                input_schema: json!({"type": "object"}),
                risk: Some(ToolRisk::Read),
                annotations: None,
                meta: None,
            });
        }
        for name in &host_meta_names {
            discovered.push(DiscoveredMcpTool {
                name: name.clone(),
                description: None,
                input_schema: json!({"type": "object"}),
                risk: None,
                annotations: None,
                meta: Some(json!({"hostOnly": true})),
            });
        }

        let conn = PluginConnectorDef {
            id: "prop".to_owned(),
            transport: ConnectorTransport::Stdio,
            auth: ConnectorAuth::None,
            oauth: None,
            endpoint: None,
            headers: Default::default(),
            command: Some("cmd".to_owned()),
            args: Vec::new(),
            cwd: None,
            env: std::collections::BTreeMap::new(),
            persistent_state: false,
            setup: None,
            tools: Vec::new(),
            events: Some(ConnectorEventsDef {
                source: PluginEventSourceKind::Plugin,
                poll_tool: "sys_poll".to_owned(),
                interval_seconds: Some(60),
                long_poll: false,
            }),
            drafts: Some(ConnectorDraftsDef {
                platform: "email".to_owned(),
                tool: "sys_draft".to_owned(),
            }),
            notifications: Some(ConnectorNotificationsDef {
                deliver_tool: "sys_notify".to_owned(),
                max_text_chars: None,
                supports_priority: false,
            }),
            messaging: None,
            device_link: None,
            work_tracking: None,
            storage: None,
        };

        let host_set = collect_host_tools(Some(&conn), &discovered);
        let visible = filter_bot_visible_tools(Some(&conn), &discovered);
        let visible_set: BTreeSet<String> = visible.into_iter().map(|t| t.name).collect();

        prop_assert!(host_set.all_host_tools.is_disjoint(&visible_set));
        for h in &host_set.all_host_tools {
            prop_assert!(enforce_tool_invocation_gate(
                Some(&conn),
                &discovered,
                h,
                ToolInvocationContext::BotAgent
            ).is_err());
        }
    }
}

#[test]
fn storage_manifest_validation_and_host_gate_isolation() {
    use botseat_core::storage::{StorageCapabilities, StorageProviderKind};
    use botseat_plugins::manifest::ConnectorStorageDef;

    let mut m = sample_manifest();
    m.connections[0].storage = Some(ConnectorStorageDef {
        provider_kind: StorageProviderKind::Custom,
        list_roots_tool: Some("_host_st_roots".to_owned()),
        list_entries_tool: "_host_st_list".to_owned(),
        fetch_file_tool: "_host_st_fetch".to_owned(),
        search_tool: Some("_host_st_search".to_owned()),
        thumbnail_tool: Some("_host_st_thumb".to_owned()),
        resolve_ancestors_tool: Some("_host_st_ancestors".to_owned()),
        upload_file_tool: Some("_host_st_upload".to_owned()),
        mkdir_tool: None,
        move_tool: None,
        delete_tool: None,
        capabilities: StorageCapabilities::default(),
    });
    assert!(validate_manifest(&m, &BTreeSet::new()).is_ok());

    // Host gate isolates all storage host tools from bots
    let discovered = vec![
        DiscoveredMcpTool {
            name: "_host_st_list".to_owned(),
            description: None,
            input_schema: json!({"type": "object"}),
            risk: Some(ToolRisk::Read),
            annotations: None,
            meta: None,
        },
        DiscoveredMcpTool {
            name: "_host_st_fetch".to_owned(),
            description: None,
            input_schema: json!({"type": "object"}),
            risk: Some(ToolRisk::Read),
            annotations: None,
            meta: None,
        },
        DiscoveredMcpTool {
            name: "search_items".to_owned(),
            description: None,
            input_schema: json!({"type": "object"}),
            risk: Some(ToolRisk::Read),
            annotations: None,
            meta: None,
        },
    ];
    let visible = filter_bot_visible_tools(Some(&m.connections[0]), &discovered);
    assert_eq!(visible.len(), 1);
    assert_eq!(visible[0].name, "search_items");

    // Duplicate role with events.pollTool fails validation
    m.connections[0].storage.as_mut().unwrap().list_entries_tool = "_host_poll_events".to_owned();
    assert!(validate_manifest(&m, &BTreeSet::new()).is_err());

    // More than one storage connector in a single manifest fails validation
    let mut m2 = sample_manifest();
    let st = ConnectorStorageDef {
        provider_kind: StorageProviderKind::Webdav,
        list_roots_tool: None,
        list_entries_tool: "_host_a_list".to_owned(),
        fetch_file_tool: "_host_a_fetch".to_owned(),
        search_tool: None,
        thumbnail_tool: None,
        resolve_ancestors_tool: None,
        upload_file_tool: None,
        mkdir_tool: None,
        move_tool: None,
        delete_tool: None,
        capabilities: StorageCapabilities::default(),
    };
    m2.connections[0].storage = Some(st.clone());
    let mut c2 = m2.connections[0].clone();
    c2.id = "second".to_owned();
    c2.setup = None;
    c2.events = None;
    c2.storage = Some(st);
    m2.connections.push(c2);
    assert!(validate_manifest(&m2, &BTreeSet::new()).is_err());
}

#[test]
fn package_locale_files_are_merged_into_setup_fields() {
    let mut files = BTreeMap::new();
    files.insert(
        "plugin.json".to_owned(),
        serde_json::to_vec(&sample_manifest()).unwrap(),
    );
    files.insert(
        "locales/zh-CN.json".to_owned(),
        r#"{"setup":{"instructions":"示例说明","fields":{"API_TOKEN":{"label":"接口令牌","description":"在控制台创建"}}}}"#
            .as_bytes()
            .to_vec(),
    );
    let pkg = validate_package_files(files, &BTreeSet::new()).unwrap();
    let setup = pkg.manifest.connections[0].setup.as_ref().unwrap();
    assert_eq!(setup.instructions_i18n["zh-CN"], "示例说明");
    let zh = &setup.fields[0].i18n["zh-CN"];
    assert_eq!(zh.label.as_deref(), Some("接口令牌"));
    assert_eq!(zh.description.as_deref(), Some("在控制台创建"));
}
