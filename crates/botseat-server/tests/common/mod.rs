//! Shared hermetic PG17 test harness creating an isolated database per test inside
//! the ephemeral `TEST_DATABASE_URL` container.
#![allow(dead_code)]

use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use axum::body::{Body, to_bytes};
use axum::http::{Request, Response};
use botseat_core::{
    AuthMode, DbMode, ResolvedSpaceEnv, SandboxProviderKind, ServerKind, SpaceType,
};
use botseat_db::{PgPoolFactory, run_migrations, validate_test_database_url};
use botseat_server::{
    AppState, ComputerClient, EventWakeupHub, ServerConfig, TurnCancelOutcome, build_app,
};
use serde_json::Value;
use sqlx::PgPool;
use tempfile::TempDir;
use tokio_util::sync::CancellationToken;
use tower::ServiceExt;
use url::Url;
use uuid::Uuid;

/// Configurable mock Computer client for testing health chaos and stop races.
pub struct MockComputerClient {
    pub healthy: AtomicBool,
    pub cancel_outcome: Mutex<TurnCancelOutcome>,
    pub scripted_outcomes: Mutex<VecDeque<TurnCancelOutcome>>,
    pub fail_bg_shells: AtomicBool,
    pub cancel_calls: Mutex<Vec<(String, Uuid)>>,
    pub bg_shell_calls: Mutex<Vec<(String, Uuid, Vec<Uuid>)>>,
    pub user_form_receipt: Mutex<Option<Value>>,
    pub user_form_calls: Mutex<Vec<(String, Uuid, String)>>,
}

impl MockComputerClient {
    pub fn healthy() -> Self {
        Self {
            healthy: AtomicBool::new(true),
            cancel_outcome: Mutex::new(TurnCancelOutcome::Cancelled),
            scripted_outcomes: Mutex::new(VecDeque::new()),
            fail_bg_shells: AtomicBool::new(false),
            cancel_calls: Mutex::new(Vec::new()),
            bg_shell_calls: Mutex::new(Vec::new()),
            user_form_receipt: Mutex::new(None),
            user_form_calls: Mutex::new(Vec::new()),
        }
    }

    pub fn set_user_form_receipt(&self, receipt: Option<Value>) {
        *self.user_form_receipt.lock().unwrap() = receipt;
    }

    pub fn user_form_calls(&self) -> Vec<(String, Uuid, String)> {
        self.user_form_calls.lock().unwrap().clone()
    }

    pub fn set_healthy(&self, v: bool) {
        self.healthy.store(v, Ordering::SeqCst);
    }

    pub fn set_cancel_outcome(&self, outcome: TurnCancelOutcome) {
        *self.cancel_outcome.lock().unwrap() = outcome;
    }

    pub fn script_cancel_outcomes(&self, outcomes: impl IntoIterator<Item = TurnCancelOutcome>) {
        let mut q = self.scripted_outcomes.lock().unwrap();
        q.clear();
        q.extend(outcomes);
    }

    pub fn clear_calls(&self) {
        self.cancel_calls.lock().unwrap().clear();
    }

    pub fn calls(&self) -> Vec<(String, Uuid)> {
        self.cancel_calls.lock().unwrap().clone()
    }
}

#[async_trait]
impl ComputerClient for MockComputerClient {
    async fn probe_health(&self, _base_url: &str) -> bool {
        self.healthy.load(Ordering::SeqCst)
    }

    async fn cancel_turn(&self, base_url: &str, run_id: Uuid) -> TurnCancelOutcome {
        self.cancel_calls
            .lock()
            .unwrap()
            .push((base_url.to_owned(), run_id));
        if let Some(next) = self.scripted_outcomes.lock().unwrap().pop_front() {
            return next;
        }
        self.cancel_outcome.lock().unwrap().clone()
    }

    async fn stop_background_shells(
        &self,
        base_url: &str,
        bot_id: Uuid,
        run_ids: &[Uuid],
    ) -> Result<(), String> {
        self.bg_shell_calls
            .lock()
            .unwrap()
            .push((base_url.to_owned(), bot_id, run_ids.to_vec()));
        if self.fail_bg_shells.load(Ordering::SeqCst) {
            Err("mock background shell stop transport error".to_owned())
        } else {
            Ok(())
        }
    }

    async fn fill_user_form_with_auth(
        &self,
        base_url: &str,
        _control_token: Option<&str>,
        _control_epoch: Option<i64>,
        bot_id: Uuid,
        spec: &botseat_core::chat::UserFormSpec,
        _values: &serde_json::Map<String, Value>,
    ) -> Result<Option<Value>, String> {
        self.user_form_calls.lock().unwrap().push((
            base_url.to_owned(),
            bot_id,
            spec.title.clone(),
        ));
        Ok(self.user_form_receipt.lock().unwrap().clone())
    }
}

/// Isolated test environment with its own migrated PG17 database & temporary asset store.
pub struct TestApp {
    pub pool: PgPool,
    pub state: AppState,
    pub computer: Arc<MockComputerClient>,
    pub _tmp_dir: TempDir,
}

impl TestApp {
    pub async fn new_personal() -> Self {
        let tmp = TempDir::new().expect("create temp asset dir");
        let assets = tmp.path().join("assets");
        std::fs::create_dir_all(&assets).expect("create isolated assets dir");
        let cfg = ServerConfig::for_tests(assets);
        Self::with_config(cfg, tmp).await
    }

    pub async fn new_enterprise(enterprise_id: &str, hub_pub_pem: Option<String>) -> Self {
        let tmp = TempDir::new().expect("create temp asset dir");
        let assets = tmp.path().join("assets");
        std::fs::create_dir_all(&assets).expect("create isolated assets dir");
        let mut cfg = ServerConfig::for_tests(assets);
        cfg.space_env = ResolvedSpaceEnv {
            server_kind: ServerKind::EnterpriseEmployeeInstance,
            space_type: SpaceType::Enterprise,
            db_mode: DbMode::External,
            database_url: None,
            auth_mode: AuthMode::Required,
            sandbox_provider: SandboxProviderKind::Docker,
            enterprise_id: Some(enterprise_id.to_owned()),
            enterprise_name: Some("Acme Corp".to_owned()),
            hub_url: Some("https://hub.acme.example".to_owned()),
            hub_instance_token: Some("inst-tok".to_owned()),
            has_enterprise_signal: true,
        };
        cfg.hub_public_key_pem = hub_pub_pem;
        Self::with_config(cfg, tmp).await
    }

    pub async fn with_config(cfg: ServerConfig, tmp: TempDir) -> Self {
        let pool = create_isolated_test_pool().await;
        let report = run_migrations(&pool)
            .await
            .expect("run 83-table migrations");
        assert_eq!(
            report.table_count,
            botseat_db::EXPECTED_PHYSICAL_TABLE_COUNT
        );

        let computer = Arc::new(MockComputerClient::healthy());
        let wakeup = Arc::new(EventWakeupHub::new());
        let shutdown = CancellationToken::new();
        let state = AppState::new(pool.clone(), cfg, wakeup, shutdown)
            .with_computer_client(computer.clone());

        Self {
            pool,
            state,
            computer,
            _tmp_dir: tmp,
        }
    }

    pub async fn send(&self, req: Request<Body>) -> Response<Body> {
        let app = build_app(self.state.clone());
        app.oneshot(req).await.expect("oneshot request")
    }
}

pub async fn create_isolated_test_pool() -> PgPool {
    let base_url = std::env::var("TEST_DATABASE_URL")
        .expect("TEST_DATABASE_URL must be set (run via bash scripts/test-db.sh)");
    validate_test_database_url(&base_url).expect("validate TEST_DATABASE_URL");

    let admin_pool = PgPoolFactory::connect_test(&base_url)
        .await
        .expect("connect admin test pool");

    let suffix = Uuid::new_v4().simple().to_string();
    let db_name = format!("botseat_test_{}", &suffix[..16]);
    sqlx::query(&format!("CREATE DATABASE {db_name}"))
        .execute(&admin_pool)
        .await
        .expect("create isolated test database");
    admin_pool.close().await;

    let mut parsed = Url::parse(&base_url).expect("parse TEST_DATABASE_URL");
    parsed.set_path(&format!("/{db_name}"));
    PgPoolFactory::connect_test(parsed.as_str())
        .await
        .expect("connect isolated test pool")
}

pub async fn response_json(resp: Response<Body>) -> Value {
    let bytes = to_bytes(resp.into_body(), 10 * 1024 * 1024)
        .await
        .expect("read body");
    serde_json::from_slice(&bytes).expect("parse JSON response")
}

pub const ENTERPRISE_CAPS_HEADER: &str = "space_isolation_v1,hide_model_settings_v1,enterprise_disconnect_fail_closed_v1,bot_ownership_guard_v1";
