//! Language-agnostic full end-to-end blackbox test for Spec 006 (`FP-038` .. `FP-045`)
//! over real TCP sockets against a live `botseat-daemon --role=all` process with ephemeral PG17.

use std::io::Write;
use std::net::TcpListener;
use std::process::{Child, Command, Stdio};
use std::time::Duration;

use botseat_core::ids::new_uuid_v7;
use botseat_db::{PgPoolFactory, validate_test_database_url};
use chrono::Utc;
use serde_json::{Value, json};
use tempfile::TempDir;
use url::Url;
use uuid::Uuid;

fn daemon_bin() -> &'static str {
    env!("CARGO_BIN_EXE_botseat-daemon")
}

fn free_port() -> u16 {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    listener.local_addr().unwrap().port()
}

struct ChildGuard(Child);
impl Drop for ChildGuard {
    fn drop(&mut self) {
        #[cfg(unix)]
        unsafe {
            libc::kill(self.0.id() as libc::pid_t, libc::SIGTERM);
        }
        let _ = self.0.wait();
    }
}

async fn create_isolated_db_url() -> String {
    let base_url = std::env::var("TEST_DATABASE_URL")
        .expect("TEST_DATABASE_URL must be set (run via bash scripts/test-db.sh)");
    validate_test_database_url(&base_url).unwrap();
    let admin = PgPoolFactory::connect_test(&base_url).await.unwrap();
    let suffix = Uuid::new_v4().simple().to_string();
    let db_name = format!("botseat_test_bb_s06_{}", &suffix[..8]);
    sqlx::query(&format!("CREATE DATABASE {db_name}"))
        .execute(&admin)
        .await
        .unwrap();
    admin.close().await;
    let mut parsed = Url::parse(&base_url).unwrap();
    parsed.set_path(&format!("/{db_name}"));
    parsed.to_string()
}

#[tokio::test]
async fn blackbox_spec006_full_outcome_worker_and_library_lifecycle() {
    let db_url = create_isolated_db_url().await;
    let asset_dir = TempDir::new().unwrap();
    let auth_secret = "blackbox-s006-shared-secret-32bytes!";

    // 1. Setup owner via stdin-only `owner-credentials`
    let mut oc = Command::new(daemon_bin())
        .arg("owner-credentials")
        .env("DATABASE_URL", &db_url)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    oc.stdin
        .take()
        .unwrap()
        .write_all(
            json!({"operation": "setup", "username": "s006owner", "password": "OwnerPass123!"})
                .to_string()
                .as_bytes(),
        )
        .unwrap();
    assert!(oc.wait().unwrap().success());

    // 2. Boot live `botseat-daemon --role=all` (HTTP + SSE + PG17 Worker with OutcomeQueueHandler)
    let port = free_port();
    let base = format!("http://127.0.0.1:{port}");
    let _guard = ChildGuard(
        Command::new(daemon_bin())
            .arg("--role=all")
            .env("DATABASE_URL", &db_url)
            .env("BOTSEAT_DB_MODE", "external")
            .env("BOTSEAT_SERVER_HOST", "127.0.0.1")
            .env("BOTSEAT_PORT", port.to_string())
            .env("BOTSEAT_ASSET_DIR", asset_dir.path())
            .env("BOTSEAT_AUTH_SECRET", auth_secret)
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap(),
    );

    let client = reqwest::Client::new();
    let mut ready = false;
    for _ in 0..80 {
        if let Ok(r) = client.get(format!("{base}/api/v0/health")).send().await
            && r.status().is_success()
        {
            ready = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    assert!(ready, "botseat-daemon did not become ready in time");

    // 3. Login via HTTP and obtain Bearer token
    let login = client
        .post(format!("{base}/api/v0/auth/login"))
        .json(&json!({ "username": "s006owner", "password": "OwnerPass123!" }))
        .send()
        .await
        .unwrap();
    assert_eq!(login.status().as_u16(), 200);
    let login_json: Value = login.json().await.unwrap();
    let token = login_json["token"].as_str().unwrap().to_owned();
    let owner_id = login_json["user"]["id"].as_str().unwrap().to_owned();
    let auth_hdr = format!("Bearer {token}");

    // Seed one active bot directly in PG17 for the owner
    let pool = PgPoolFactory::connect_test(&db_url).await.unwrap();
    let bot_id = new_uuid_v7();
    sqlx::query(
        r#"
        INSERT INTO bots (id, owner_user_id, name, status, onboarding_status, space_type, enterprise_lifecycle, environment_mode)
        VALUES ($1, $2, 'E2EBot', 'active', 'completed', 'personal', 'active', 'default_shared')
        "#,
    )
    .bind(bot_id)
    .bind(&owner_id)
    .execute(&pool)
    .await
    .unwrap();

    // 4. FP-038: Intake `todo:` -> 202 -> live background `OutcomeQueueHandler` classifies into `kind=todo, status=open`!
    let intake = client
        .post(format!("{base}/api/v0/outcomes/intake"))
        .header("authorization", &auth_hdr)
        .json(&json!({
            "text": "todo: prepare live demo deck",
            "botId": bot_id,
            "clientRequestId": "bb-intake-0001"
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(intake.status().as_u16(), 202);
    let intake_id = intake.json::<Value>().await.unwrap()["id"]
        .as_str()
        .unwrap()
        .to_owned();

    let mut triaged_ok = false;
    for _ in 0..40 {
        let g = client
            .get(format!("{base}/api/v0/outcomes/{intake_id}"))
            .header("authorization", &auth_hdr)
            .send()
            .await
            .unwrap()
            .json::<Value>()
            .await
            .unwrap();
        if g["kind"] == "todo" && g["status"] == "open" {
            triaged_ok = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    assert!(
        triaged_ok,
        "Background worker should triage intake todo straight to open"
    );

    // 5. FP-039..042: Full standard delivery lifecycle over live HTTP + Worker
    let std_resp = client
        .post(format!("{base}/api/v0/outcomes"))
        .header("authorization", &auth_hdr)
        .json(&json!({
            "kind": "standard",
            "title": "Blackbox Verified Release",
            "botId": bot_id,
            "autoPlan": false,
            "clientRequestId": "bb-std-create-01"
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(std_resp.status().as_u16(), 201);
    let oid = std_resp.json::<Value>().await.unwrap()["id"]
        .as_str()
        .unwrap()
        .to_owned();

    let rev_resp = client
        .post(format!("{base}/api/v0/outcomes/{oid}/revisions"))
        .header("authorization", &auth_hdr)
        .json(&json!({
            "contract": {
                "title": "Release Contract v1",
                "goalStatement": "Verify end-to-end delivery pipeline",
                "criteria": [
                    { "ordinal": 1, "statement": "Receipt uploaded", "required": true, "verificationMethod": "human_review" }
                ]
            },
            "clientRequestId": "bb-rev-create-01"
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(rev_resp.status().as_u16(), 201);
    let rev_json: Value = rev_resp.json().await.unwrap();
    let crit_id = rev_json["criteria"][0]["id"].as_str().unwrap().to_owned();
    let orig_hash = rev_json["revision"]["deliverables"]["contentHash"]
        .as_str()
        .unwrap()
        .to_owned();

    let app_resp = client
        .post(format!("{base}/api/v0/outcomes/{oid}/revisions/1/approve"))
        .header("authorization", &auth_hdr)
        .json(&json!({
            "expectedRevision": 1,
            "confirmationText": "Confirmed",
            "clientRequestId": "bb-rev-approve-01"
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(app_resp.status().as_u16(), 200);
    let wi_id = app_resp.json::<Value>().await.unwrap()["workItems"][0]["id"]
        .as_str()
        .unwrap()
        .to_owned();

    // Wait for background worker to process approved work item (without Spec 007 runtime injected,
    // it honestly transitions `statusReason` to `awaiting_runtime` instead of dangling `running`!)
    let mut processed = false;
    for _ in 0..40 {
        let g = client
            .get(format!("{base}/api/v0/outcomes/{oid}"))
            .header("authorization", &auth_hdr)
            .send()
            .await
            .unwrap()
            .json::<Value>()
            .await
            .unwrap();
        if g["workItems"][0]["status"] == "queued"
            && g["workItems"][0]["statusReason"] == "awaiting_runtime"
        {
            processed = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    assert!(
        processed,
        "Live worker without Spec 007 executor should honestly mark approved work item awaiting_runtime"
    );

    // Orthogonal due date change must keep contract revision & hash identical
    let due_resp = client
        .put(format!("{base}/api/v0/outcomes/{oid}/due"))
        .header("authorization", &auth_hdr)
        .json(&json!({
            "dueAt": (Utc::now() + chrono::Duration::days(2)).to_rfc3339(),
            "clientRequestId": "bb-due-update-01"
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(due_resp.status().as_u16(), 200);
    let due_json: Value = due_resp.json().await.unwrap();
    assert_eq!(due_json["currentContractRevision"], 1);
    assert_eq!(
        due_json["contractRevision"]["deliverables"]["contentHash"],
        orig_hash
    );

    // Upload real asset, raise decision -> resolve to manual_action -> submit receipt -> prereview -> accept
    let asset_json: Value = client
        .post(format!("{base}/api/v0/assets"))
        .header("authorization", &auth_hdr)
        .json(&json!({
            "mimeType": "text/plain",
            "fileName": "proof.txt",
            "bytesBase64": "dmVyaWZpZWQ="
        }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let sha = asset_json["sha256"].as_str().unwrap().to_owned();

    let dec_json: Value = client
        .post(format!("{base}/api/v0/outcomes/tools"))
        .header("authorization", &auth_hdr)
        .json(&json!({
            "tool": "RequestOutcomeDecision",
            "outcome_id": oid,
            "work_item_id": wi_id,
            "reason_code": "ambiguous_requirement",
            "options": [{
                "optionId": "human_step",
                "label": "Confirm manually",
                "resolutionEffect": "manual_action",
                "manualActionSnapshot": {
                    "title": "Attach proof",
                    "purpose": "Confirm release artifact",
                    "evidenceRequirements": [{ "id": "proof", "kind": "asset", "required": true, "criterionOrdinal": 1 }]
                }
            }]
        }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let dec_id = dec_json["decision"]["id"].as_str().unwrap().to_owned();

    // Inbox contains decision_pending
    let inbox: Value = client
        .get(format!("{base}/api/v0/outcome-inbox?status=pending"))
        .header("authorization", &auth_hdr)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert!(
        inbox["items"]
            .as_array()
            .unwrap()
            .iter()
            .any(|i| i["decisionId"] == dec_id)
    );

    let res_json: Value = client
        .post(format!("{base}/api/v0/decisions/{dec_id}/resolve"))
        .header("authorization", &auth_hdr)
        .json(&json!({
            "optionId": "human_step",
            "expectedContractRevision": 1,
            "clientRequestId": "bb-dec-resolve-01"
        }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let human_wi = res_json["effectResult"]["humanWorkItemId"]
        .as_str()
        .unwrap()
        .to_owned();

    let rec = client
        .post(format!("{base}/api/v0/work-items/{human_wi}/receipts"))
        .header("authorization", &auth_hdr)
        .json(&json!({
            "text": "Verified release",
            "assetRefs": [format!("asset:{sha}")],
            "autoAccept": true,
            "clientRequestId": "bb-human-rec-01"
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(rec.status().as_u16(), 201);

    // Complete agent work item so outcome enters review_pending
    sqlx::query(
        "UPDATE outcome_work_items SET status = 'completed', completed_at = now() WHERE id = $1",
    )
    .bind(Uuid::parse_str(&wi_id).unwrap())
    .execute(&pool)
    .await
    .unwrap();

    // Submit prereview, adopt, and accept (confirming handover-only returns 403 first!)
    let pr: Value = client
        .post(format!("{base}/api/v0/outcomes/tools"))
        .header("authorization", &auth_hdr)
        .json(&json!({
            "tool": "SubmitPrereview",
            "outcome_id": oid,
            "report": {
                "headline": "黑盒全链路证据完备",
                "criteria": [{ "criterionId": crit_id, "verdict": "likely_pass" }]
            }
        }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let pr_turn_id = pr["turn"]["id"].as_str().unwrap().to_owned();

    let cur: Value = client
        .get(format!("{base}/api/v0/outcomes/{oid}"))
        .header("authorization", &auth_hdr)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let cur_rev = cur["revision"].as_i64().unwrap();

    let forbidden = client
        .post(format!("{base}/api/v0/outcomes/{oid}/acceptance"))
        .header("authorization", &auth_hdr)
        .header("x-botseat-via-bot-handover-only", "true")
        .json(&json!({
            "decision": "approve",
            "expectedRevision": cur_rev,
            "clientRequestId": "bb-accept-forbid-01"
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(forbidden.status().as_u16(), 403);

    let adopt = client
        .post(format!(
            "{base}/api/v0/outcomes/{oid}/reviews/adopt-prereview"
        ))
        .header("authorization", &auth_hdr)
        .json(&json!({
            "expectedRevision": cur_rev,
            "turnId": pr_turn_id,
            "clientRequestId": "bb-adopt-01"
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(adopt.status().as_u16(), 200);

    let accept = client
        .post(format!("{base}/api/v0/outcomes/{oid}/acceptance"))
        .header("authorization", &auth_hdr)
        .json(&json!({
            "decision": "approve",
            "expectedRevision": cur_rev,
            "clientRequestId": "bb-accept-ok-01"
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(accept.status().as_u16(), 200);
    assert_eq!(accept.json::<Value>().await.unwrap()["status"], "accepted");

    // 6. Verify Library contains the receipt attachment & public event poll filters out ALL `outcome.*`!
    let lib: Value = client
        .get(format!(
            "{base}/api/v0/library/entries?scope=all&outcomeId={oid}"
        ))
        .header("authorization", &auth_hdr)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert!(!lib["items"].as_array().unwrap().is_empty());

    let poll: Value = client
        .get(format!("{base}/api/v0/events/poll?after=0&timeoutMs=10"))
        .header("authorization", &auth_hdr)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let events = poll["events"].as_array().unwrap();
    assert!(!events.is_empty());
    assert!(
        events
            .iter()
            .all(|e| !e["topic"].as_str().unwrap().starts_with("outcome."))
    );
    assert!(
        events
            .iter()
            .any(|e| e["topic"].as_str().unwrap().starts_with("goal."))
    );
    // P2-7: Confirm public `goal.*` events project allowlist fields only (no raw confirmationText)
    for ev in events {
        assert!(ev["payload"].get("confirmationText").is_none());
    }
}
