//! Outbound Plugin Notification Dispatcher (`FP-074`, Requirement 8.2):
//! - Reclaims stale `delivering` items (> 120s)
//! - Enforces strict per-subscription concurrency = 1
//! - Re-validates fact validity & suppresses duplicate notifications when same-platform
//!   `external_outbound_deliveries` already `delivered` or `uncertain` (`delivered_by_conversation`)
//! - Supports `final_only` settlement hold, 5s->300s exponential backoff up to 24h (`delivery_expired`),
//!   and immediate stop on non-retryable errors or connection disconnect.

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Arc;

use botseat_core::CoreError;
use botseat_core::enums::{ExternalOutboundStatus, OutboxStatus, PluginConnectionStatus};
use botseat_db::Spec010PluginRepo;
use botseat_plugins::connectors::{
    NotificationChannelKind, NotificationChannelRequest, deliver_outbound_notification,
    find_builtin_manifest,
};
use botseat_plugins::manifest::{ConnectorTransport, PluginConnectorDef, PluginManifest};
use botseat_plugins::mcp_client::{
    DEFAULT_HTTP_MCP_TIMEOUT, HttpMcpClient, McpTransport, StdioMcpClient,
    build_persistent_connector_spec, is_enterprise_whitelisted_persistent_connector,
    parse_mcp_call_json_content,
};
use botseat_plugins::notifications::{
    BotMessageNotifyLevel, NotificationCategory, NotificationSubscriptionConfig,
    PluginNotificationDeliveryInput, compute_notification_retry_at,
};
use botseat_plugins::package_cache::{
    ManagedRuntimeCache, PluginPackageCache, build_template_vars_with_defaults,
    resolve_stdio_connector_launch_with_manifest, substitute_template,
};
use botseat_plugins::redactor::redact_text;
use botseat_plugins::{PersistentConnectorSupervisor, SupervisedConnectorTransport};
use chrono::{DateTime, Duration, Utc};
use serde_json::{Value, json};
use sqlx::PgPool;
use uuid::Uuid;

#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct NotificationDispatchTickReport {
    pub reclaimed: u64,
    pub delivered: usize,
    pub suppressed_same_platform: usize,
    pub deferred_final_only: usize,
    pub rescheduled: usize,
    pub failed_permanent: usize,
}

pub struct PluginNotificationDispatcher {
    pool: PgPool,
    auth_secret: Vec<u8>,
    connector_supervisor: Arc<PersistentConnectorSupervisor>,
    allow_stdio: bool,
}

impl PluginNotificationDispatcher {
    pub fn new(pool: PgPool, auth_secret: Vec<u8>) -> Self {
        Self {
            pool,
            auth_secret,
            connector_supervisor: PersistentConnectorSupervisor::global(),
            allow_stdio: true,
        }
    }

    pub fn with_connector_supervisor(
        mut self,
        supervisor: Arc<PersistentConnectorSupervisor>,
    ) -> Self {
        self.connector_supervisor = supervisor;
        self
    }

    pub fn with_allow_stdio(mut self, allow_stdio: bool) -> Self {
        self.allow_stdio = allow_stdio;
        self
    }

    /// Run a single non-blocking dispatch scan across all ready plugin connections with enabled subscriptions.
    pub async fn run_tick(
        &self,
        now: DateTime<Utc>,
    ) -> Result<NotificationDispatchTickReport, CoreError> {
        let repo = Spec010PluginRepo::new(self.pool.clone());
        let mut report = NotificationDispatchTickReport {
            reclaimed: repo
                .reclaim_stale_plugin_notifications(120)
                .await
                .map_err(|e| e.to_core_error())?,
            ..Default::default()
        };

        let connections = repo
            .list_connections(None)
            .await
            .map_err(|e| e.to_core_error())?;

        for conn in connections {
            let sub: NotificationSubscriptionConfig = conn
                .config
                .get("notification_subscription")
                .and_then(|v| serde_json::from_value(v.clone()).ok())
                .unwrap_or_default();

            if conn.status != PluginConnectionStatus::Ready || !sub.enabled {
                if let Err(err) = repo
                    .cancel_pending_notifications_for_connection(
                        conn.id,
                        "connection_not_ready_or_disabled",
                    )
                    .await
                {
                    tracing::warn!(
                        connection_id = %conn.id,
                        error = %err,
                        "Failed cancelling pending notifications for non-ready/disabled connection"
                    );
                }
                continue;
            }

            // Strictly claim at most 1 notification per subscription (concurrency = 1)
            let Some((delivery_id, payload, attempts, created_at)) = repo
                .claim_next_plugin_notification(conn.id)
                .await
                .map_err(|e| e.to_core_error())?
            else {
                continue;
            };

            // Pre-delivery Check 1: Same-platform conversation dedup (`delivered_by_conversation`)
            if let Some(source_msg_id) = payload
                .get("sourceMessageId")
                .and_then(Value::as_str)
                .and_then(|s| Uuid::parse_str(s).ok())
                && let Ok(Some(ext_del)) = repo
                    .get_outbound_delivery_by_source_message(source_msg_id)
                    .await
            {
                match ext_del.status {
                    ExternalOutboundStatus::Delivered | ExternalOutboundStatus::Uncertain => {
                        repo.finish_plugin_notification(
                            delivery_id,
                            OutboxStatus::Delivered,
                            None,
                            Some("delivered_by_conversation"),
                        )
                        .await
                        .map_err(|e| e.to_core_error())?;
                        report.suppressed_same_platform += 1;
                        continue;
                    }
                    ExternalOutboundStatus::Pending | ExternalOutboundStatus::Sending => {
                        // In-flight on same platform -> defer 5s and re-check
                        repo.finish_plugin_notification(
                            delivery_id,
                            OutboxStatus::Pending,
                            Some(now + Duration::seconds(5)),
                            None,
                        )
                        .await
                        .map_err(|e| e.to_core_error())?;
                        report.deferred_final_only += 1;
                        continue;
                    }
                    ExternalOutboundStatus::Failed => {}
                }
            }

            // Pre-delivery Check 2: `final_only` settlement hold for streaming messages
            if sub.message_level == BotMessageNotifyLevel::FinalOnly
                && payload.get("settled").and_then(Value::as_bool) == Some(false)
            {
                repo.finish_plugin_notification(
                    delivery_id,
                    OutboxStatus::Pending,
                    Some(now + Duration::seconds(5)),
                    None,
                )
                .await
                .map_err(|e| e.to_core_error())?;
                report.deferred_final_only += 1;
                continue;
            }

            let secrets = repo
                .decrypt_connection_secrets(&conn, &self.auth_secret)
                .await
                .unwrap_or(Value::Null);

            // Spec 010.6: Generic manifest-driven `notifications.deliverTool` dispatch for external MCP plugins
            let manifest = load_notif_manifest(&repo, &conn.plugin_key).await;
            let conn_def = manifest
                .as_ref()
                .and_then(|m| m.connections.first().cloned());
            if let Some(notif_def) = conn_def.as_ref().and_then(|d| d.notifications.as_ref())
                && NotificationChannelKind::from_plugin_key(&conn.plugin_key).is_none()
            {
                let category = payload
                    .get("category")
                    .and_then(|v| serde_json::from_value::<NotificationCategory>(v.clone()).ok())
                    .unwrap_or(NotificationCategory::Action);
                let title = payload
                    .get("title")
                    .and_then(Value::as_str)
                    .unwrap_or("BotSeat Notification")
                    .to_owned();
                let body = botseat_core::chat::render_plain_fallback(
                    payload.get("body").and_then(Value::as_str).unwrap_or(""),
                );
                let deliver_args = json!({
                    "deliveryId": delivery_id,
                    "category": category,
                    "title": title,
                    "body": body,
                    "occurredAt": now.to_rfc3339(),
                    "notification": {
                        "category": category,
                        "title": title,
                        "body": body,
                        "occurredAt": now.to_rfc3339(),
                    }
                });

                match self
                    .deliver_via_manifest_mcp(
                        &repo,
                        &conn,
                        manifest.as_ref(),
                        conn_def.as_ref(),
                        &secrets,
                        &notif_def.deliver_tool,
                        deliver_args,
                    )
                    .await
                {
                    Ok((true, _, _, _)) => {
                        repo.finish_plugin_notification(
                            delivery_id,
                            OutboxStatus::Delivered,
                            None,
                            None,
                        )
                        .await
                        .map_err(|e| e.to_core_error())?;
                        report.delivered += 1;
                    }
                    Ok((false, true, retry_after, err_msg)) => {
                        if let Some(next_at) = compute_notification_retry_at(
                            created_at,
                            now,
                            attempts.max(0) as u32,
                            retry_after,
                        ) {
                            repo.finish_plugin_notification(
                                delivery_id,
                                OutboxStatus::Pending,
                                Some(next_at),
                                err_msg.as_deref(),
                            )
                            .await
                            .map_err(|e| e.to_core_error())?;
                            report.rescheduled += 1;
                        } else {
                            repo.finish_plugin_notification(
                                delivery_id,
                                OutboxStatus::Failed,
                                None,
                                Some("delivery_expired"),
                            )
                            .await
                            .map_err(|e| e.to_core_error())?;
                            report.failed_permanent += 1;
                        }
                    }
                    Ok((false, false, _, err_msg)) => {
                        repo.finish_plugin_notification(
                            delivery_id,
                            OutboxStatus::Failed,
                            None,
                            err_msg.as_deref().or(Some("notification_delivery_failed")),
                        )
                        .await
                        .map_err(|e| e.to_core_error())?;
                        report.failed_permanent += 1;
                    }
                    Err(err) => {
                        if let Some(next_at) = compute_notification_retry_at(
                            created_at,
                            now,
                            attempts.max(0) as u32,
                            None,
                        ) {
                            repo.finish_plugin_notification(
                                delivery_id,
                                OutboxStatus::Pending,
                                Some(next_at),
                                Some(err.code()),
                            )
                            .await
                            .map_err(|e| e.to_core_error())?;
                            report.rescheduled += 1;
                        } else {
                            repo.finish_plugin_notification(
                                delivery_id,
                                OutboxStatus::Failed,
                                None,
                                Some("delivery_expired"),
                            )
                            .await
                            .map_err(|e| e.to_core_error())?;
                            report.failed_permanent += 1;
                        }
                    }
                }
                continue;
            }

            let Some(kind) = NotificationChannelKind::from_plugin_key(&conn.plugin_key) else {
                repo.finish_plugin_notification(
                    delivery_id,
                    OutboxStatus::Failed,
                    None,
                    Some("unsupported_notification_channel"),
                )
                .await
                .map_err(|e| e.to_core_error())?;
                report.failed_permanent += 1;
                continue;
            };
            let Some(endpoint) = secrets
                .get("WEBHOOK_URL")
                .or_else(|| secrets.get("FEISHU_WEBHOOK_URL"))
                .or_else(|| secrets.get("DINGTALK_WEBHOOK_URL"))
                .or_else(|| secrets.get("DISCORD_WEBHOOK_URL"))
                .or_else(|| secrets.get("WECOM_WEBHOOK_URL"))
                .or_else(|| {
                    conn.config
                        .get("values")
                        .and_then(|v| v.get("GOTIFY_SERVER_URL"))
                })
                .or_else(|| {
                    conn.config
                        .get("values")
                        .and_then(|v| v.get("NTFY_SERVER_URL"))
                })
                .or_else(|| {
                    conn.config
                        .get("values")
                        .and_then(|v| v.get("BARK_SERVER_URL"))
                })
                .and_then(Value::as_str)
            else {
                repo.finish_plugin_notification(
                    delivery_id,
                    OutboxStatus::Failed,
                    None,
                    Some("missing_endpoint"),
                )
                .await
                .map_err(|e| e.to_core_error())?;
                report.failed_permanent += 1;
                continue;
            };

            let category = payload
                .get("category")
                .and_then(|v| serde_json::from_value::<NotificationCategory>(v.clone()).ok())
                .unwrap_or(NotificationCategory::Action);

            let req = NotificationChannelRequest {
                kind,
                endpoint_url: endpoint.to_owned(),
                secret_token: secrets
                    .get("TOKEN")
                    .or_else(|| secrets.get("GOTIFY_APP_TOKEN"))
                    .or_else(|| secrets.get("BARK_DEVICE_KEY"))
                    .and_then(Value::as_str)
                    .map(str::to_owned),
                signing_secret: secrets
                    .get("FEISHU_WEBHOOK_SECRET")
                    .or_else(|| secrets.get("DINGTALK_WEBHOOK_SECRET"))
                    .and_then(Value::as_str)
                    .map(str::to_owned),
                target_id: conn
                    .config
                    .get("values")
                    .and_then(|v| v.get("NTFY_TOPIC").or_else(|| v.get("TELEGRAM_CHAT_ID")))
                    .and_then(Value::as_str)
                    .map(str::to_owned),
                proxy_url: conn
                    .config
                    .get("values")
                    .and_then(|v| v.get("TELEGRAM_PROXY_URL"))
                    .and_then(Value::as_str)
                    .map(str::to_owned),
                input: PluginNotificationDeliveryInput {
                    delivery_id,
                    category,
                    title: payload
                        .get("title")
                        .and_then(Value::as_str)
                        .unwrap_or("BotSeat Notification")
                        .to_owned(),
                    body: botseat_core::chat::render_plain_fallback(
                        payload.get("body").and_then(Value::as_str).unwrap_or(""),
                    ),
                    occurred_at: now,
                },
            };

            match deliver_outbound_notification(&req).await {
                Ok(out) if out.sent => {
                    repo.finish_plugin_notification(
                        delivery_id,
                        OutboxStatus::Delivered,
                        None,
                        None,
                    )
                    .await
                    .map_err(|e| e.to_core_error())?;
                    report.delivered += 1;
                }
                Ok(out) if out.retryable => {
                    if let Some(next_at) = compute_notification_retry_at(
                        created_at,
                        now,
                        attempts.max(0) as u32,
                        out.retry_after_seconds,
                    ) {
                        repo.finish_plugin_notification(
                            delivery_id,
                            OutboxStatus::Pending,
                            Some(next_at),
                            out.error.as_deref(),
                        )
                        .await
                        .map_err(|e| e.to_core_error())?;
                        report.rescheduled += 1;
                    } else {
                        repo.finish_plugin_notification(
                            delivery_id,
                            OutboxStatus::Failed,
                            None,
                            Some("delivery_expired"),
                        )
                        .await
                        .map_err(|e| e.to_core_error())?;
                        report.failed_permanent += 1;
                    }
                }
                Ok(out) => {
                    repo.finish_plugin_notification(
                        delivery_id,
                        OutboxStatus::Failed,
                        None,
                        out.error.as_deref(),
                    )
                    .await
                    .map_err(|e| e.to_core_error())?;
                    report.failed_permanent += 1;
                }
                Err(err) => {
                    repo.finish_plugin_notification(
                        delivery_id,
                        OutboxStatus::Failed,
                        None,
                        Some(err.code()),
                    )
                    .await
                    .map_err(|e| e.to_core_error())?;
                    report.failed_permanent += 1;
                }
            }
        }

        Ok(report)
    }

    #[allow(clippy::too_many_arguments)]
    async fn deliver_via_manifest_mcp(
        &self,
        repo: &Spec010PluginRepo,
        conn: &botseat_core::models::PluginConnection,
        manifest: Option<&PluginManifest>,
        conn_def: Option<&PluginConnectorDef>,
        secrets: &Value,
        deliver_tool: &str,
        args: Value,
    ) -> Result<(bool, bool, Option<u64>, Option<String>), CoreError> {
        let plugin_root =
            resolve_notif_package_root(&self.connector_supervisor, repo, &conn.plugin_key).await;
        let resolve_runtime_env = async {
            if let Some(m) = manifest
                && !m.runtime_assets.is_empty()
                && m.key != "whatsapp"
            {
                ManagedRuntimeCache::from_state_root(self.connector_supervisor.plugin_state_root())
                    .resolve(&m.runtime_assets)
                    .await
                    .unwrap_or_default()
            } else {
                BTreeMap::new()
            }
        };
        let call_res = if let Some(mut spec) =
            build_persistent_connector_spec(conn.id, &conn.plugin_key, &conn.config, conn_def)
        {
            if !self.allow_stdio
                && !is_enterprise_whitelisted_persistent_connector(&spec.plugin_key, &spec.command)
            {
                return Err(CoreError::forbidden(
                    "enterprise_stdio_forbidden",
                    "Enterprise space forbids local persistent stdio notification connectors",
                ));
            }
            // NEVER pass decrypted secrets into `PersistentConnectorSpec` (persisted to `supervisor.json`).
            let empty_secrets = json!({});
            let vars = build_template_vars_with_defaults(
                plugin_root.as_deref(),
                &conn.config,
                conn_def,
                manifest,
                &empty_secrets,
            );
            spec.command = substitute_template(&spec.command, &vars);
            spec.args = spec
                .args
                .into_iter()
                .map(|a| substitute_template(&a, &vars))
                .collect();
            if let Some(ref root) = plugin_root {
                spec.env
                    .insert("BOTSEAT_PLUGIN_ROOT".to_owned(), root.display().to_string());
            }
            for (k, v) in resolve_runtime_env.await {
                spec.env.insert(k, v);
            }
            let transport = SupervisedConnectorTransport::new(
                Arc::clone(&self.connector_supervisor),
                spec,
                DEFAULT_HTTP_MCP_TIMEOUT,
            );
            transport
                .call_tool(deliver_tool, args)
                .await
                .map_err(|e| e.to_core_error())?
        } else if let Some(endpoint) =
            resolve_notif_http_endpoint(&conn.config, conn_def, manifest, secrets)
        {
            let mut headers = BTreeMap::new();
            if let Some(hdrs) = secrets.get("headers").and_then(Value::as_object) {
                for (k, v) in hdrs {
                    if let Some(s) = v.as_str() {
                        headers.insert(k.clone(), s.to_owned());
                    }
                }
            }
            if !headers
                .keys()
                .any(|k| k.eq_ignore_ascii_case("authorization"))
                && let Some(tok) = secrets
                    .get("API_TOKEN")
                    .or_else(|| secrets.get("token"))
                    .or_else(|| secrets.get("GITHUB_TOKEN"))
                    .or_else(|| secrets.get("access_token"))
                    .or_else(|| secrets.get("oauth").and_then(|o| o.get("access_token")))
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
            {
                headers.insert("Authorization".to_owned(), format!("Bearer {tok}"));
            }
            let client = HttpMcpClient::new(&endpoint, headers, DEFAULT_HTTP_MCP_TIMEOUT)
                .map_err(|e| e.to_core_error())?;
            client
                .call_tool(deliver_tool, args)
                .await
                .map_err(|e| e.to_core_error())?
        } else if self.allow_stdio {
            let runtime_env = resolve_runtime_env.await;
            let launch = resolve_stdio_connector_launch_with_manifest(
                &conn.config,
                conn_def,
                manifest,
                secrets,
                plugin_root.as_deref(),
                &runtime_env,
            )
            .ok_or_else(|| {
                CoreError::unavailable(
                    "connector_transport_unavailable",
                    "No MCP transport available for notification deliverTool",
                )
            })?;
            let client = StdioMcpClient::new(
                launch.command,
                launch.args,
                launch.env,
                DEFAULT_HTTP_MCP_TIMEOUT,
            )
            .with_cwd(launch.cwd);
            client
                .call_tool(deliver_tool, args)
                .await
                .map_err(|e| e.to_core_error())?
        } else {
            return Err(CoreError::forbidden(
                "enterprise_stdio_forbidden",
                "Enterprise space forbids local stdio notification connectors",
            ));
        };

        let secret_vals = collect_notif_secret_values(secrets);
        let parsed = parse_mcp_call_json_content(&call_res);
        let sent = !call_res.is_error
            && (parsed.get("status").and_then(Value::as_str) == Some("sent")
                || parsed.get("sent").and_then(Value::as_bool) == Some(true)
                || (parsed.get("status").is_none() && parsed.get("sent").is_none()));
        let retryable = parsed
            .get("retryable")
            .and_then(Value::as_bool)
            .unwrap_or(call_res.is_error);
        let retry_after = parsed.get("retryAfterSeconds").and_then(Value::as_u64);
        let err_msg = parsed
            .get("message")
            .or_else(|| parsed.get("error"))
            .and_then(Value::as_str)
            .map(|s| redact_text(s, &secret_vals));
        Ok((sent, retryable, retry_after, err_msg))
    }
}

async fn load_notif_manifest(repo: &Spec010PluginRepo, plugin_key: &str) -> Option<PluginManifest> {
    if let Some(m) = find_builtin_manifest(plugin_key) {
        return Some(m);
    }
    repo.get_installation(plugin_key)
        .await
        .ok()
        .flatten()
        .and_then(|inst| serde_json::from_value::<PluginManifest>(inst.manifest).ok())
}

async fn resolve_notif_package_root(
    supervisor: &PersistentConnectorSupervisor,
    repo: &Spec010PluginRepo,
    plugin_key: &str,
) -> Option<PathBuf> {
    if let Ok(Some(inst)) = repo.get_installation(plugin_key).await {
        let p = PathBuf::from(&inst.install_path);
        if p.is_absolute() && p.is_dir() && p.join(".package.json").is_file() {
            return Some(p);
        }
    }
    if let Ok(Some(archive)) = repo.get_installation_package_archive(plugin_key).await {
        let cache = PluginPackageCache::from_state_root(supervisor.plugin_state_root());
        if let Ok(mat) = cache.materialize_zip(&archive) {
            return Some(mat.root_dir);
        }
    }
    None
}

fn collect_notif_secret_values(secrets: &Value) -> Vec<&str> {
    let mut out = Vec::new();
    fn walk<'a>(val: &'a Value, out: &mut Vec<&'a str>) {
        match val {
            Value::String(s) if !s.trim().is_empty() => out.push(s.as_str()),
            Value::Array(arr) => {
                for item in arr {
                    walk(item, out);
                }
            }
            Value::Object(map) => {
                for v in map.values() {
                    walk(v, out);
                }
            }
            _ => {}
        }
    }
    walk(secrets, &mut out);
    out
}

fn resolve_notif_http_endpoint(
    cfg: &Value,
    conn_def: Option<&PluginConnectorDef>,
    manifest: Option<&PluginManifest>,
    secrets: &Value,
) -> Option<String> {
    let resolve_candidate = |raw: &str| -> Option<String> {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            return None;
        }
        if trimmed.contains("${") {
            let vars = build_template_vars_with_defaults(None, cfg, conn_def, manifest, secrets);
            let resolved = substitute_template(trimmed, &vars);
            if resolved.contains("${") || resolved.trim().is_empty() {
                return None;
            }
            Some(resolved)
        } else {
            Some(trimmed.to_owned())
        }
    };
    if let Some(explicit) = cfg
        .get("url")
        .or_else(|| cfg.get("values").and_then(|v| v.get("MCP_URL")))
        .or_else(|| cfg.get("values").and_then(|v| v.get("mcpUrl")))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        return resolve_candidate(explicit);
    }
    let def = conn_def?;
    if def.transport != ConnectorTransport::Http {
        return None;
    }
    let ep = def.endpoint.as_deref()?;
    resolve_candidate(ep)
}
