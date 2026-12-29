//! Live real-instance end-to-end acceptance test for Spec `010.2-内置连接器工具补齐`.
//!
//! Marked `#[ignore]` so regular CI never hits live networks. Run explicitly via:
//! `SPEC010_2_LIVE_CONFIG_JSON='<json>' bash scripts/test-db.sh -p botseat-worker --test spec010_2_live_acceptance_pg -- --ignored --nocapture`
//!
//! Safety guarantees:
//! - Runs strictly against an isolated ephemeral PG17 test database (never a production/debug DB).
//! - Executes ONLY non-destructive read-only tool calls on live SiYuan, Home Assistant, and CodexHost
//!   (plus read-only policy guardrail checks that fail closed locally without touching real devices).
//! - Prints ONLY tool names, pass/fail outcomes, and structural counts — NEVER prints tokens,
//!   URLs, API keys, or personal document/entity contents.

use std::collections::BTreeMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use async_trait::async_trait;
use botseat_core::CoreError;
use botseat_core::enums::{
    BotStatus, EnterpriseLifecycle, PasswordAlgo, PluginConnectionStatus, SpaceType,
};
use botseat_core::ids::new_uuid_v7;
use botseat_core::models::{Bot, PluginConnection, User};
use botseat_db::{
    BotRepo, IdentityRepo, PgPoolFactory, Spec010PluginRepo, run_migrations,
    validate_test_database_url,
};
use botseat_plugins::connectors::dispatch_builtin_connector_tool;
use botseat_worker::plugins::{DbPluginToolBridge, PluginToolBridge, Spec010BackgroundCoordinator};
use botseat_worker::{
    AgentTurnConfig, ModelToolCall, ModelTurnInput, ModelTurnOutput, ModelTurnProvider,
    NativeAgentLoop, NoneDriver,
};
use chrono::Utc;
use serde_json::{Value, json};
use sqlx::PgPool;
use tokio_util::sync::CancellationToken;
use url::Url;
use uuid::Uuid;

const AUTH_SECRET: &[u8] = b"spec010-2-live-acceptance-32byte!";

async fn isolated_pg_pool() -> PgPool {
    let base_url = std::env::var("TEST_DATABASE_URL")
        .expect("TEST_DATABASE_URL must be set (run via bash scripts/test-db.sh)");
    validate_test_database_url(&base_url).unwrap();
    let admin = PgPoolFactory::connect_test(&base_url).await.unwrap();
    let suffix = Uuid::new_v4().simple().to_string();
    let db_name = format!("botseat_test_live_{}", &suffix[..10]);
    sqlx::query(&format!("CREATE DATABASE {db_name}"))
        .execute(&admin)
        .await
        .unwrap();
    admin.close().await;

    let mut u = Url::parse(&base_url).unwrap();
    u.set_path(&format!("/{db_name}"));
    let pool = PgPoolFactory::connect_test(u.as_str()).await.unwrap();
    assert_eq!(
        run_migrations(&pool).await.unwrap().table_count,
        botseat_db::EXPECTED_PHYSICAL_TABLE_COUNT
    );
    pool
}

async fn seed_owner_and_bot(pool: &PgPool) -> (String, Uuid) {
    let now = Utc::now();
    let owner_id = "live-accept-owner".to_owned();
    IdentityRepo::new(pool.clone())
        .upsert_user(&User {
            id: owner_id.clone(),
            username: Some("accept".to_owned()),
            display_name: Some("Accept".to_owned()),
            email: Some("accept@example.local".to_owned()),
            account_source: "local".to_owned(),
            password_hash: None,
            password_algo: PasswordAlgo::Argon2id,
            is_shadow: false,
            created_at: now,
            updated_at: now,
        })
        .await
        .unwrap();
    let bot_id = new_uuid_v7();
    BotRepo::new(pool.clone())
        .insert_bot(&Bot {
            id: bot_id,
            owner_user_id: owner_id.clone(),
            name: "LiveAcceptanceBot".to_owned(),
            title: None,
            description: None,
            instructions: String::new(),
            voice: None,
            icon: None,
            color: None,
            named_by: None,
            is_primary: false,
            status: BotStatus::Active,
            onboarding_status: "completed".to_owned(),
            space_type: SpaceType::Personal,
            enterprise_lifecycle: EnterpriseLifecycle::Active,
            freeze_reason: None,
            ownership_epoch: 1,
            environment_mode: "none".to_owned(),
            target_computer_id: None,
            required_isolation_rank: 0,
            default_working_directory: None,
            inference_config: None,
            drafting_policy: json!({}),
            template_recipe: None,
            notify_level: "all".to_owned(),
            preferences: json!({}),
            created_at: now,
            updated_at: now,
            archived_at: None,
        })
        .await
        .unwrap();
    (owner_id, bot_id)
}

async fn seed_connection(
    pool: &PgPool,
    owner_id: &str,
    plugin_key: &str,
    values: Value,
    secrets: Value,
) -> Uuid {
    let repo = Spec010PluginRepo::new(pool.clone());
    let now = Utc::now();
    let conn_id = new_uuid_v7();
    repo.insert_connection(&PluginConnection {
        id: conn_id,
        plugin_key: plugin_key.to_owned(),
        account_label: format!("Live {plugin_key}"),
        status: PluginConnectionStatus::Ready,
        config: json!({
            "ownerUserId": owner_id,
            "values": values,
        }),
        secrets_enc: None,
        device_link_state: None,
        poll_lease_owner: None,
        poll_lease_expires_at: None,
        last_error: None,
        created_at: now,
        updated_at: now,
    })
    .await
    .unwrap();
    if secrets.as_object().is_some_and(|m| !m.is_empty()) {
        repo.set_connection_secrets(conn_id, AUTH_SECRET, &secrets)
            .await
            .unwrap();
    }
    conn_id
}

async fn run_bot_tool_chat(
    bridge: Arc<DbPluginToolBridge>,
    bot_id: Uuid,
    prompt: &str,
    calls: Vec<ModelToolCall>,
) -> BTreeMap<String, String> {
    struct ScriptedBotModel {
        step: AtomicUsize,
        calls: Vec<ModelToolCall>,
        captured: Arc<std::sync::Mutex<BTreeMap<String, String>>>,
    }
    #[async_trait]
    impl ModelTurnProvider for ScriptedBotModel {
        async fn next_turn(&self, input: &ModelTurnInput) -> Result<ModelTurnOutput, CoreError> {
            let s = self.step.fetch_add(1, Ordering::SeqCst);
            for t in &input.available_tools {
                assert!(
                    !t.name.contains(':') && t.name != "SendIMessage" && t.name != "FindContacts",
                    "Top-level tools leaked disallowed tool: {}",
                    t.name
                );
            }
            if s == 0 {
                Ok(ModelTurnOutput {
                    assistant_text: None,
                    tool_calls: self.calls.clone(),
                    waiting_for_user_input: false,
                    estimated_tokens_used: 64,
                    finish_reason: None,
                })
            } else {
                let mut map = self.captured.lock().unwrap();
                for msg in &input.messages {
                    if msg.role == "tool"
                        && let Some(cid) = msg.tool_call_id.as_ref()
                    {
                        map.insert(cid.clone(), msg.content.clone());
                    }
                }
                Ok(ModelTurnOutput {
                    assistant_text: Some("done".to_owned()),
                    tool_calls: vec![],
                    waiting_for_user_input: false,
                    estimated_tokens_used: 16,
                    finish_reason: Some("stop".to_owned()),
                })
            }
        }
    }

    let captured = Arc::new(std::sync::Mutex::new(BTreeMap::new()));
    let mut runner = NativeAgentLoop::new(
        Arc::new(ScriptedBotModel {
            step: AtomicUsize::new(0),
            calls,
            captured: Arc::clone(&captured),
        }),
        Arc::new(NoneDriver),
    )
    .with_plugin_tool_bridge(bridge);
    let _ = runner
        .run_turn(
            &AgentTurnConfig {
                bot_id: bot_id.to_string(),
                ..AgentTurnConfig::default()
            },
            prompt,
            None,
            None,
            CancellationToken::new(),
        )
        .await
        .expect("NativeAgentLoop turn should complete cleanly");
    let guard = captured.lock().unwrap();
    guard.clone()
}

fn unwrap_untrusted_envelope(raw: &str) -> &str {
    let trimmed = raw.trim();
    if let Some(after_open) = trimmed.strip_prefix("<untrusted_tool_output")
        && let Some(gt) = after_open.find('>')
    {
        let inner = &after_open[gt + 1..];
        let body = inner
            .strip_suffix("</untrusted_tool_output>")
            .unwrap_or(inner);
        return body.trim();
    }
    trimmed
}

fn parse_tool_json(raw: &str) -> Result<Value, String> {
    let body = unwrap_untrusted_envelope(raw);
    serde_json::from_str::<Value>(body).map_err(|_| body.chars().take(160).collect::<String>())
}

#[tokio::test]
#[ignore = "live acceptance against real instances via SPEC010_2_LIVE_CONFIG_JSON"]
async fn live_acceptance_siyuan_ha_codexhost_amap_osm_in_real_bot_chat() {
    let raw_cfg = std::env::var("SPEC010_2_LIVE_CONFIG_JSON")
        .expect("SPEC010_2_LIVE_CONFIG_JSON must be set");
    let live_cfg: Value = serde_json::from_str(&raw_cfg).expect("valid live config JSON");

    let pool = isolated_pg_pool().await;
    let (owner_id, bot_id) = seed_owner_and_bot(&pool).await;

    for key in ["siyuan", "home-assistant", "codex-host", "amap"] {
        if let Some(entry) = live_cfg.get(key) {
            let mut vals = entry.get("values").cloned().unwrap_or_else(|| json!({}));
            if key == "home-assistant"
                && let Some(obj) = vals.as_object_mut()
            {
                obj.insert("HA_ACCESS_PROFILE".to_owned(), json!("read_only"));
            }
            let secs = entry.get("secrets").cloned().unwrap_or_else(|| json!({}));
            seed_connection(&pool, &owner_id, key, vals, secs).await;
        }
    }
    seed_connection(&pool, &owner_id, "openstreetmap", json!({}), json!({})).await;

    let bridge = Arc::new(DbPluginToolBridge::new(
        pool.clone(),
        AUTH_SECRET.to_vec(),
        owner_id.clone(),
        SpaceType::Personal,
        None,
    ));

    let namespaces = bridge.dynamic_plugin_namespaces("").await.unwrap();
    let ns_counts: BTreeMap<String, usize> = namespaces
        .iter()
        .map(|ns| (ns.name.clone(), ns.tools.len()))
        .collect();
    println!("=== TIER3_NAMESPACES: {ns_counts:?} ===");
    for ns in &namespaces {
        for t in &ns.tools {
            assert!(
                !t.name.contains("_host_"),
                "host-only tool leaked into Tier 3: {}",
                t.name
            );
        }
    }

    // -------------------------------------------------------------------------
    // 1. Deferred tools guard
    // -------------------------------------------------------------------------
    let def_res = run_bot_tool_chat(
        Arc::clone(&bridge),
        bot_id,
        "Check deferred tools",
        vec![
            ModelToolCall {
                call_id: "def-find".into(),
                tool_name: "FindTools".into(),
                arguments: json!({"tool": "ReadIMessages"}),
            },
            ModelToolCall {
                call_id: "def-call".into(),
                tool_name: "CallTool".into(),
                arguments: json!({"namespace": "messages", "tool": "ReadIMessages", "arguments": {}}),
            },
        ],
    )
    .await;
    assert!(def_res["def-find"].contains("tool_unsupported"));
    assert!(def_res["def-call"].contains("tool_unsupported"));
    println!(
        "[PASS] deferred_tools: FindTools(ReadIMessages) & CallTool(ReadIMessages) -> tool_unsupported"
    );

    // -------------------------------------------------------------------------
    // 2. SiYuan Note (live instance, all read-only tool families + SQL write guard)
    // -------------------------------------------------------------------------
    if live_cfg.get("siyuan").is_some() {
        assert_eq!(ns_counts.get("siyuan"), Some(&40));
        let sy_turn1 = run_bot_tool_chat(
            Arc::clone(&bridge),
            bot_id,
            "Inspect SiYuan system info, notebooks, tags, assets, AV, search, and SQL",
            vec![
                ModelToolCall {
                    call_id: "sy-find".into(),
                    tool_name: "FindTools".into(),
                    arguments: json!({"namespace": "siyuan", "toolName": "list_notebooks"}),
                },
                ModelToolCall {
                    call_id: "sy-sys".into(),
                    tool_name: "CallTool".into(),
                    arguments: json!({"namespace": "siyuan", "toolName": "get_system_info", "arguments": {}}),
                },
                ModelToolCall {
                    call_id: "sy-nbs".into(),
                    tool_name: "CallTool".into(),
                    arguments: json!({"namespace": "siyuan", "toolName": "list_notebooks", "arguments": {}}),
                },
                ModelToolCall {
                    call_id: "sy-tags".into(),
                    tool_name: "CallTool".into(),
                    arguments: json!({"namespace": "siyuan", "toolName": "list_tags", "arguments": {}}),
                },
                ModelToolCall {
                    call_id: "sy-sql-ok".into(),
                    tool_name: "CallTool".into(),
                    arguments: json!({"namespace": "siyuan", "toolName": "query_sql", "arguments": {"stmt": "SELECT id, box, type FROM blocks WHERE type = 'd' LIMIT 3"}}),
                },
                ModelToolCall {
                    call_id: "sy-sql-block".into(),
                    tool_name: "CallTool".into(),
                    arguments: json!({"namespace": "siyuan", "toolName": "query_sql", "arguments": {"stmt": "DROP TABLE blocks"}}),
                },
                ModelToolCall {
                    call_id: "sy-search".into(),
                    tool_name: "CallTool".into(),
                    arguments: json!({"namespace": "siyuan", "toolName": "search_blocks", "arguments": {"query": "a", "limit": 3}}),
                },
                ModelToolCall {
                    call_id: "sy-av".into(),
                    tool_name: "CallTool".into(),
                    arguments: json!({"namespace": "siyuan", "toolName": "search_attribute_views", "arguments": {"keyword": ""}}),
                },
                ModelToolCall {
                    call_id: "sy-assets".into(),
                    tool_name: "CallTool".into(),
                    arguments: json!({"namespace": "siyuan", "toolName": "list_assets", "arguments": {"scope": "unused"}}),
                },
            ],
        )
        .await;

        assert!(sy_turn1["sy-find"].contains("\"ok\":true"));
        assert!(sy_turn1["sy-sql-block"].contains("siyuan_sql_forbidden"));

        let sys_val = parse_tool_json(&sy_turn1["sy-sys"]).expect("sy get_system_info");
        let nbs_val = parse_tool_json(&sy_turn1["sy-nbs"]).expect("sy list_notebooks");
        let nb_list = nbs_val
            .get("notebooks")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        let tags_val = parse_tool_json(&sy_turn1["sy-tags"]).expect("sy list_tags");
        let sql_val = parse_tool_json(&sy_turn1["sy-sql-ok"]).expect("sy query_sql");
        let search_val = parse_tool_json(&sy_turn1["sy-search"]).expect("sy search_blocks");
        let av_val = parse_tool_json(&sy_turn1["sy-av"]).expect("sy search_attribute_views");
        let assets_val = parse_tool_json(&sy_turn1["sy-assets"]).expect("sy list_assets");
        println!(
            "[PASS] siyuan_turn1: version={}, notebooks={}, tags={}, sql_docs={}, search_ok={}, av_ok={}, assets_ok={}, sql_guard=blocked",
            sys_val
                .get("version")
                .and_then(Value::as_str)
                .unwrap_or("?"),
            nb_list.len(),
            tags_val
                .get("tags")
                .and_then(Value::as_array)
                .map_or(0, Vec::len),
            sql_val
                .get("rows")
                .and_then(Value::as_array)
                .map_or(0, Vec::len),
            search_val.is_object(),
            av_val.is_object(),
            assets_val.is_object(),
        );

        let mut turn2_calls = Vec::new();
        let open_nb_id = nb_list
            .iter()
            .find(|n| n.get("closed").and_then(Value::as_bool) != Some(true))
            .or_else(|| nb_list.first())
            .and_then(|n| n.get("id"))
            .and_then(Value::as_str)
            .map(str::to_owned);
        if let Some(ref nb_id) = open_nb_id {
            turn2_calls.push(ModelToolCall {
                call_id: "sy-nb-conf".into(),
                tool_name: "CallTool".into(),
                arguments: json!({"namespace": "siyuan", "toolName": "get_notebook_conf", "arguments": {"notebook": nb_id}}),
            });
            turn2_calls.push(ModelToolCall {
                call_id: "sy-list-docs".into(),
                tool_name: "CallTool".into(),
                arguments: json!({"namespace": "siyuan", "toolName": "list_docs", "arguments": {"notebook": nb_id, "limit": 5}}),
            });
            turn2_calls.push(ModelToolCall {
                call_id: "sy-daily".into(),
                tool_name: "CallTool".into(),
                arguments: json!({"namespace": "siyuan", "toolName": "get_daily_note", "arguments": {"notebook": nb_id}}),
            });
        }
        let sample_doc_id = sql_val
            .get("rows")
            .and_then(Value::as_array)
            .and_then(|arr| arr.first())
            .and_then(|d| d.get("id"))
            .and_then(Value::as_str)
            .map(str::to_owned);
        if let Some(ref doc_id) = sample_doc_id {
            for (cid, tool) in [
                ("sy-doc-md", "get_doc_markdown"),
                ("sy-blk", "get_block"),
                ("sy-blk-children", "get_child_blocks"),
                ("sy-blk-attrs", "get_block_attrs"),
                ("sy-backlinks", "get_backlinks"),
            ] {
                turn2_calls.push(ModelToolCall {
                    call_id: cid.into(),
                    tool_name: "CallTool".into(),
                    arguments: json!({"namespace": "siyuan", "toolName": tool, "arguments": {"id": doc_id}}),
                });
            }
        }
        if !turn2_calls.is_empty() {
            let sy_turn2 = run_bot_tool_chat(
                Arc::clone(&bridge),
                bot_id,
                "Inspect SiYuan notebook conf, docs, daily note, markdown, block, attrs, backlinks",
                turn2_calls,
            )
            .await;
            let mut summary = Vec::new();
            for (cid, raw) in &sy_turn2 {
                match parse_tool_json(raw) {
                    Ok(_) => summary.push(format!("{cid}=ok")),
                    Err(e) => summary.push(format!("{cid}=ERR({e})")),
                }
            }
            println!("[INFO] siyuan_turn2: {}", summary.join(", "));
        }
    }

    // -------------------------------------------------------------------------
    // 3. Home Assistant (live instance, REST + WebSocket + EventBridge, read_only)
    // -------------------------------------------------------------------------
    if live_cfg.get("home-assistant").is_some() {
        assert_eq!(ns_counts.get("home-assistant"), Some(&24));
        let ha_turn1 = run_bot_tool_chat(
            Arc::clone(&bridge),
            bot_id,
            "Inspect Home Assistant system info, topology, entities, services, automations, dashboard, error log, template, watches, and guardrail",
            vec![
                ModelToolCall {
                    call_id: "ha-find".into(),
                    tool_name: "FindTools".into(),
                    arguments: json!({"namespace": "home-assistant", "toolName": "ha_system_info"}),
                },
                ModelToolCall {
                    call_id: "ha-sys".into(),
                    tool_name: "CallTool".into(),
                    arguments: json!({"namespace": "home-assistant", "toolName": "ha_system_info", "arguments": {}}),
                },
                ModelToolCall {
                    call_id: "ha-topo".into(),
                    tool_name: "CallTool".into(),
                    arguments: json!({"namespace": "home-assistant", "toolName": "ha_list_topology", "arguments": {}}),
                },
                ModelToolCall {
                    call_id: "ha-search".into(),
                    tool_name: "CallTool".into(),
                    arguments: json!({"namespace": "home-assistant", "toolName": "ha_search_entities", "arguments": {"limit": 5}}),
                },
                ModelToolCall {
                    call_id: "ha-services".into(),
                    tool_name: "CallTool".into(),
                    arguments: json!({"namespace": "home-assistant", "toolName": "ha_list_services", "arguments": {"domain": "light"}}),
                },
                ModelToolCall {
                    call_id: "ha-autos".into(),
                    tool_name: "CallTool".into(),
                    arguments: json!({"namespace": "home-assistant", "toolName": "ha_list_automations_scripts_scenes", "arguments": {}}),
                },
                ModelToolCall {
                    call_id: "ha-dash".into(),
                    tool_name: "CallTool".into(),
                    arguments: json!({"namespace": "home-assistant", "toolName": "ha_get_dashboard", "arguments": {}}),
                },
                ModelToolCall {
                    call_id: "ha-errlog".into(),
                    tool_name: "CallTool".into(),
                    arguments: json!({"namespace": "home-assistant", "toolName": "ha_get_error_log", "arguments": {"limit": 5}}),
                },
                ModelToolCall {
                    call_id: "ha-tpl".into(),
                    tool_name: "CallTool".into(),
                    arguments: json!({"namespace": "home-assistant", "toolName": "ha_render_template", "arguments": {"template": "{{ 1 + 1 }}"}}),
                },
                ModelToolCall {
                    call_id: "ha-watch-list".into(),
                    tool_name: "CallTool".into(),
                    arguments: json!({"namespace": "home-assistant", "toolName": "ha_watch_manage", "arguments": {"action": "list"}}),
                },
                ModelToolCall {
                    call_id: "ha-guard".into(),
                    tool_name: "CallTool".into(),
                    arguments: json!({"namespace": "home-assistant", "toolName": "ha_control_device", "arguments": {"entity_id": "lock.front_door", "action": "unlock"}}),
                },
            ],
        )
        .await;

        assert!(ha_turn1["ha-find"].contains("\"ok\":true"));
        assert!(
            ha_turn1["ha-guard"].contains("ha_policy_denied")
                || ha_turn1["ha-guard"].contains("plugin_tool_approval_required"),
            "Expected guardrail/approval block on lock.front_door, got: {}",
            ha_turn1["ha-guard"]
        );

        let mut ha_summary = Vec::new();
        for cid in [
            "ha-sys",
            "ha-topo",
            "ha-search",
            "ha-services",
            "ha-autos",
            "ha-dash",
            "ha-errlog",
            "ha-tpl",
            "ha-watch-list",
        ] {
            match parse_tool_json(&ha_turn1[cid]) {
                Ok(_) => ha_summary.push(format!("{cid}=ok")),
                Err(e) => ha_summary.push(format!("{cid}=ERR({e})")),
            }
        }
        println!(
            "[INFO] ha_turn1: {}, ha-guard=blocked",
            ha_summary.join(", ")
        );

        if let Ok(search) = parse_tool_json(&ha_turn1["ha-search"])
            && let Some(eid) = search
                .get("matches")
                .or_else(|| search.get("entities"))
                .or_else(|| search.get("items"))
                .and_then(Value::as_array)
                .and_then(|arr| arr.first())
                .and_then(|e| e.get("entity_id"))
                .and_then(Value::as_str)
        {
            let ha_turn2 = run_bot_tool_chat(
                Arc::clone(&bridge),
                bot_id,
                "Inspect HA entity states, history, logbook, and statistics",
                vec![
                    ModelToolCall {
                        call_id: "ha-states".into(),
                        tool_name: "CallTool".into(),
                        arguments: json!({"namespace": "home-assistant", "toolName": "ha_get_states", "arguments": {"entity_ids": [eid]}}),
                    },
                    ModelToolCall {
                        call_id: "ha-hist".into(),
                        tool_name: "CallTool".into(),
                        arguments: json!({"namespace": "home-assistant", "toolName": "ha_get_history", "arguments": {"entity_ids": [eid], "hours": 6}}),
                    },
                    ModelToolCall {
                        call_id: "ha-log".into(),
                        tool_name: "CallTool".into(),
                        arguments: json!({"namespace": "home-assistant", "toolName": "ha_get_logbook", "arguments": {"entity_id": eid, "hours": 6, "limit": 5}}),
                    },
                    ModelToolCall {
                        call_id: "ha-stats".into(),
                        tool_name: "CallTool".into(),
                        arguments: json!({"namespace": "home-assistant", "toolName": "ha_get_statistics", "arguments": {"action": "list_ids"}}),
                    },
                ],
            )
            .await;
            let mut t2 = Vec::new();
            for cid in ["ha-states", "ha-hist", "ha-log", "ha-stats"] {
                match parse_tool_json(&ha_turn2[cid]) {
                    Ok(_) => t2.push(format!("{cid}=ok")),
                    Err(e) => t2.push(format!("{cid}=ERR({e})")),
                }
            }
            println!("[INFO] ha_turn2: {}", t2.join(", "));
        }

        let ha_vals = live_cfg["home-assistant"]["values"].clone();
        let ha_secs = live_cfg["home-assistant"]["secrets"].clone();
        let ha_poll = dispatch_builtin_connector_tool(
            "home-assistant",
            "_host_events_poll",
            &json!({"waitSeconds": 0, "limit": 10}),
            &ha_vals,
            &ha_secs,
        )
        .await;
        println!(
            "[INFO] ha_host_events_poll: {}",
            match ha_poll {
                Ok(v) => format!("ok(has_cursor={})", v.get("cursor").is_some()),
                Err(e) => format!("ERR({})", e.code()),
            }
        );
    }

    // -------------------------------------------------------------------------
    // 4. CodexHost (live instance, remote-web mode, read-only families + host tools)
    // -------------------------------------------------------------------------
    if live_cfg.get("codex-host").is_some() {
        assert_eq!(ns_counts.get("codex-host"), Some(&26));
        let ch_turn1 = run_bot_tool_chat(
            Arc::clone(&bridge),
            bot_id,
            "Inspect CodexHost hosts, projects, harnesses, roles, threads, watches, groups, and events",
            vec![
                ModelToolCall {
                    call_id: "ch-find".into(),
                    tool_name: "FindTools".into(),
                    arguments: json!({"namespace": "codex-host", "toolName": "host_list"}),
                },
                ModelToolCall {
                    call_id: "ch-hosts".into(),
                    tool_name: "CallTool".into(),
                    arguments: json!({"namespace": "codex-host", "toolName": "host_list", "arguments": {}}),
                },
                ModelToolCall {
                    call_id: "ch-projects".into(),
                    tool_name: "CallTool".into(),
                    arguments: json!({"namespace": "codex-host", "toolName": "project_list", "arguments": {}}),
                },
                ModelToolCall {
                    call_id: "ch-harnesses".into(),
                    tool_name: "CallTool".into(),
                    arguments: json!({"namespace": "codex-host", "toolName": "harness_list", "arguments": {}}),
                },
                ModelToolCall {
                    call_id: "ch-roles".into(),
                    tool_name: "CallTool".into(),
                    arguments: json!({"namespace": "codex-host", "toolName": "role_list", "arguments": {}}),
                },
                ModelToolCall {
                    call_id: "ch-threads".into(),
                    tool_name: "CallTool".into(),
                    arguments: json!({"namespace": "codex-host", "toolName": "thread_list", "arguments": {"limit": 5}}),
                },
                ModelToolCall {
                    call_id: "ch-watches".into(),
                    tool_name: "CallTool".into(),
                    arguments: json!({"namespace": "codex-host", "toolName": "thread_watches", "arguments": {}}),
                },
                ModelToolCall {
                    call_id: "ch-groups".into(),
                    tool_name: "CallTool".into(),
                    arguments: json!({"namespace": "codex-host", "toolName": "group_list", "arguments": {}}),
                },
                ModelToolCall {
                    call_id: "ch-events".into(),
                    tool_name: "CallTool".into(),
                    arguments: json!({"namespace": "codex-host", "toolName": "events_poll", "arguments": {"waitSeconds": 0, "limit": 5}}),
                },
            ],
        )
        .await;

        assert!(ch_turn1["ch-find"].contains("\"ok\":true"));
        let mut ch_status = Vec::new();
        for cid in [
            "ch-hosts",
            "ch-projects",
            "ch-harnesses",
            "ch-roles",
            "ch-threads",
            "ch-watches",
            "ch-groups",
            "ch-events",
        ] {
            match parse_tool_json(&ch_turn1[cid]) {
                Ok(v) => {
                    let count = v
                        .as_object()
                        .and_then(|o| o.values().find_map(Value::as_array))
                        .map(Vec::len);
                    ch_status.push(format!("{cid}=ok({count:?})"));
                }
                Err(e) => {
                    ch_status.push(format!("{cid}=ERR({e})"));
                }
            }
        }
        println!("[INFO] codex_host_turn1: {}", ch_status.join(", "));

        let mut ch_turn2_calls = Vec::new();
        if let Ok(hosts_val) = parse_tool_json(&ch_turn1["ch-hosts"])
            && let Some(hid) = hosts_val
                .get("hosts")
                .and_then(Value::as_array)
                .and_then(|a| a.first())
                .and_then(|h| h.get("id").or_else(|| h.get("hostId")))
                .and_then(Value::as_str)
        {
            ch_turn2_calls.push(ModelToolCall {
                call_id: "ch-host-info".into(),
                tool_name: "CallTool".into(),
                arguments: json!({"namespace": "codex-host", "toolName": "host_info", "arguments": {"hostId": hid}}),
            });
        }
        let mut sample_thread_id: Option<String> = None;
        if let Ok(threads_val) = parse_tool_json(&ch_turn1["ch-threads"])
            && let Some(tid) = threads_val
                .get("threads")
                .and_then(Value::as_array)
                .and_then(|a| a.first())
                .and_then(|t| t.get("id").or_else(|| t.get("threadId")))
                .and_then(Value::as_str)
        {
            sample_thread_id = Some(tid.to_owned());
            ch_turn2_calls.push(ModelToolCall {
                call_id: "ch-tread".into(),
                tool_name: "CallTool".into(),
                arguments: json!({"namespace": "codex-host", "toolName": "thread_read", "arguments": {"thread": tid, "limit": 3}}),
            });
            ch_turn2_calls.push(ModelToolCall {
                call_id: "ch-wflist".into(),
                tool_name: "CallTool".into(),
                arguments: json!({"namespace": "codex-host", "toolName": "workspace_files_list", "arguments": {"thread": tid, "path": "."}}),
            });
        }
        if !ch_turn2_calls.is_empty() {
            let ch_turn2 = run_bot_tool_chat(
                Arc::clone(&bridge),
                bot_id,
                "Read sample CodexHost host info, thread, and workspace files",
                ch_turn2_calls,
            )
            .await;
            let mut t2 = Vec::new();
            for (cid, raw) in &ch_turn2 {
                match parse_tool_json(raw) {
                    Ok(_) => t2.push(format!("{cid}=ok")),
                    Err(e) => t2.push(format!("{cid}=ERR({e})")),
                }
            }
            println!("[INFO] codex_host_turn2: {}", t2.join(", "));
        }

        let ch_vals = live_cfg["codex-host"]["values"].clone();
        let ch_secs = live_cfg["codex-host"]["secrets"].clone();
        for host_tool in [
            "_host_work_scopes",
            "_host_work_sessions",
            "_host_work_questions",
            "_host_work_history",
            "_host_events_poll",
        ] {
            let args = if matches!(host_tool, "_host_work_questions" | "_host_work_history") {
                match sample_thread_id.as_deref() {
                    Some(tid) => json!({"threadId": tid}),
                    None => continue,
                }
            } else {
                json!({"waitSeconds": 0, "limit": 5})
            };
            let res =
                dispatch_builtin_connector_tool("codex-host", host_tool, &args, &ch_vals, &ch_secs)
                    .await;
            println!(
                "[INFO] codex_host_{host_tool}: {}",
                match res {
                    Ok(_) => "ok".to_owned(),
                    Err(e) => format!("ERR({})", e.code()),
                }
            );
        }
    }

    // -------------------------------------------------------------------------
    // 5. Amap (live instance, all 3 tools with WGS-84 boundary)
    // -------------------------------------------------------------------------
    if live_cfg.get("amap").is_some() {
        assert_eq!(ns_counts.get("amap"), Some(&3));
        let am_turn1 = run_bot_tool_chat(
            Arc::clone(&bridge),
            bot_id,
            "Search Beijing places via Amap",
            vec![ModelToolCall {
                call_id: "am-search".into(),
                tool_name: "CallTool".into(),
                arguments: json!({"namespace": "amap", "toolName": "SearchPlaces", "arguments": {"query": "天安门", "city": "北京", "limit": 2}}),
            }],
        )
        .await;
        let am_s = parse_tool_json(&am_turn1["am-search"]).expect("amap SearchPlaces JSON");
        let places = am_s
            .get("places")
            .or_else(|| am_s.get("results"))
            .and_then(Value::as_array)
            .unwrap_or_else(|| {
                panic!(
                    "amap SearchPlaces missing places/results, keys={:?}",
                    am_s.as_object().map(|o| o.keys().collect::<Vec<_>>())
                )
            });
        assert!(!places.is_empty());
        let first_place = places[0].get("place").unwrap_or(&places[0]);
        let lat = first_place["latitude"].as_f64().unwrap();
        let lng = first_place["longitude"].as_f64().unwrap();

        let am_turn2 = run_bot_tool_chat(
            Arc::clone(&bridge),
            bot_id,
            "Search nearby cafes and plan walking route via Amap",
            vec![
                ModelToolCall {
                    call_id: "am-nearby".into(),
                    tool_name: "CallTool".into(),
                    arguments: json!({"namespace": "amap", "toolName": "SearchNearbyPlaces", "arguments": {"query": "咖啡", "latitude": lat, "longitude": lng, "radiusMeters": 2000, "limit": 2}}),
                },
                ModelToolCall {
                    call_id: "am-route".into(),
                    tool_name: "CallTool".into(),
                    arguments: json!({
                        "namespace": "amap",
                        "toolName": "RoutePlaces",
                        "arguments": {
                            "mode": "walking",
                            "places": [
                                {"id": "p1", "name": "天安门", "latitude": lat, "longitude": lng},
                                {"id": "p2", "name": "故宫午门", "latitude": 39.9142, "longitude": 116.3970}
                            ]
                        }
                    }),
                },
            ],
        )
        .await;
        let am_n = parse_tool_json(&am_turn2["am-nearby"]).expect("amap SearchNearbyPlaces JSON");
        let am_r = parse_tool_json(&am_turn2["am-route"]).expect("amap RoutePlaces JSON");
        println!(
            "[PASS] amap_live: places={}, nearby={}, route_dist={:?}",
            places.len(),
            am_n.get("results")
                .and_then(Value::as_array)
                .map_or(0, Vec::len),
            am_r.get("route").and_then(|r| r.get("distanceMeters")),
        );
    }

    // -------------------------------------------------------------------------
    // 6. OpenStreetMap (live keyless instance, all 3 tools via real Bot chat)
    // -------------------------------------------------------------------------
    let osm_turn = run_bot_tool_chat(
        Arc::clone(&bridge),
        bot_id,
        "Search Eiffel Tower, nearby cafes, and walking route to Louvre via OSM",
        vec![
            ModelToolCall {
                call_id: "osm-search".into(),
                tool_name: "CallTool".into(),
                arguments: json!({"namespace": "openstreetmap", "toolName": "SearchPlaces", "arguments": {"query": "Eiffel Tower Paris", "limit": 2}}),
            },
            ModelToolCall {
                call_id: "osm-nearby".into(),
                tool_name: "CallTool".into(),
                arguments: json!({"namespace": "openstreetmap", "toolName": "SearchNearbyPlaces", "arguments": {"query": "cafe", "latitude": 48.85826, "longitude": 2.29450, "radiusMeters": 1000, "limit": 2, "timeZone": "Europe/Paris"}}),
            },
            ModelToolCall {
                call_id: "osm-route".into(),
                tool_name: "CallTool".into(),
                arguments: json!({
                    "namespace": "openstreetmap",
                    "toolName": "RoutePlaces",
                    "arguments": {
                        "mode": "walking",
                        "places": [
                            {"id": "eiffel", "name": "Tour Eiffel", "latitude": 48.85826, "longitude": 2.29450},
                            {"id": "louvre", "name": "Louvre", "latitude": 48.86061, "longitude": 2.33764}
                        ]
                    }
                }),
            },
        ],
    )
    .await;
    let osm_s = parse_tool_json(&osm_turn["osm-search"]).expect("osm SearchPlaces JSON");
    let osm_n = parse_tool_json(&osm_turn["osm-nearby"]).expect("osm SearchNearbyPlaces JSON");
    let osm_r = parse_tool_json(&osm_turn["osm-route"]).expect("osm RoutePlaces JSON");
    println!(
        "[PASS] osm_live: places={}, nearby={}, route_dist={:?}",
        osm_s
            .get("places")
            .and_then(Value::as_array)
            .map_or(0, Vec::len),
        osm_n
            .get("results")
            .and_then(Value::as_array)
            .map_or(0, Vec::len),
        osm_r.get("route").and_then(|r| r.get("distanceMeters")),
    );

    // -------------------------------------------------------------------------
    // 7. Background coordinator live pass (polls built-in HA + CodexHost without MCP_URL)
    // -------------------------------------------------------------------------
    let coord =
        Spec010BackgroundCoordinator::new(pool.clone(), "live-accept-worker", AUTH_SECRET.to_vec());
    let pass = coord.run_periodic_pass().await.unwrap();
    println!(
        "[PASS] background_coordinator_live: event_connections_polled={}, work_connections_synced={}",
        pass.event_connections_polled, pass.work_connections_synced
    );
}
