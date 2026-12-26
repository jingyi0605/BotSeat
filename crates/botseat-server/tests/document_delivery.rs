mod common;

use axum::body::Body;
use axum::http::{Request, StatusCode, header};
use botseat_core::AuthMode;
use botseat_db::Spec005ChatRepo;
use common::{TestApp, response_json};
use serde_json::{Value, json};
use tempfile::TempDir;
use uuid::Uuid;

async fn personal_app() -> TestApp {
    let tmp = TempDir::new().unwrap();
    let mut cfg = botseat_server::ServerConfig::for_tests(tmp.path().to_path_buf());
    cfg.space_env.auth_mode = AuthMode::Disabled;
    TestApp::with_config(cfg, tmp).await
}

fn json_req(method: &str, uri: &str, body: Value) -> Request<Body> {
    Request::builder()
        .method(method)
        .uri(uri)
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(body.to_string()))
        .unwrap()
}

fn internal_tool_req(body: Value) -> Request<Body> {
    Request::builder()
        .method("POST")
        .uri("/api/internal/tools/call")
        .header(header::CONTENT_TYPE, "application/json")
        .header(header::AUTHORIZATION, "Bearer test-control-token-secret")
        .body(Body::from(body.to_string()))
        .unwrap()
}

#[tokio::test]
async fn web_approval_routes_only_to_the_selected_online_runner() {
    let app = personal_app().await;
    let created = response_json(
        app.send(json_req("POST", "/api/v0/bots", json!({"name":"Web bot"})))
            .await,
    )
    .await;
    let bot: Uuid = serde_json::from_value(created["bot"]["id"].clone()).unwrap();
    let dm: Uuid = serde_json::from_value(created["dmChannelId"].clone()).unwrap();
    let user = Spec005ChatRepo::new(app.pool.clone())
        .send_user_message_atomic(
            dm,
            "Make a report",
            None,
            None,
            Some(json!({"clientPlatform":"web"})),
        )
        .await
        .unwrap()
        .message;
    let run = Uuid::new_v4();
    sqlx::query("INSERT INTO runs (id, bot_id, user_message_id, channel_id, origin, status) VALUES ($1,$2,$3,$4,'user','running')")
        .bind(run).bind(bot).bind(user.id).bind(dm).execute(&app.pool).await.unwrap();
    let request = response_json(app.send(internal_tool_req(json!({
        "botId":bot,"channelId":dm,"runId":run,"toolName":"SendToUser",
        "arguments":{"type":"desktop_job","fileName":"web.txt","engine":"python","script":"print(1)"}
    }))).await).await;
    assert_eq!(
        request["message"]["metadata"]["desktopJob"]["webApproval"], true,
        "{request}"
    );
    let id = request["message"]["id"].as_str().unwrap();
    let action = |name: &str, args: Value| {
        json_req(
            "POST",
            &format!("/api/v0/channel-messages/{id}/desktop-job/{name}"),
            args,
        )
    };
    let runner = |key: Uuid, name: &str| {
        json_req(
            "POST",
            "/api/v0/desktop-jobs/runner",
            json!({"key":key,"name":name}),
        )
    };
    let local_req = response_json(
        app.send(internal_tool_req(json!({
            "botId":bot,"channelId":dm,"toolName":"SendToUser",
            "arguments":{"type":"desktop_job","fileName":"local.txt","engine":"python","script":"print(2)"}
        })))
        .await,
    )
    .await;
    assert!(local_req["message"]["metadata"]["desktopJob"]["webApproval"].is_null());
    let mac = Uuid::new_v4();
    let win = Uuid::new_v4();
    let list = response_json(app.send(runner(mac, "Mac")).await).await;
    assert_eq!(list["ids"], json!([]), "{list}");
    assert_eq!(list["assigned"], json!([]));
    assert_eq!(
        app.send(runner(win, "Windows")).await.status(),
        StatusCode::OK
    );
    for name in ["claim", "auto", "assigned"] {
        assert_eq!(
            app.send(action(name, json!({"runnerKey":mac})))
                .await
                .status(),
            StatusCode::CONFLICT
        );
    }
    let devices = response_json(app.send(action("devices", json!({}))).await).await;
    let target = &devices["devices"][0];
    assert_eq!(target["name"], "Mac", "{devices}");
    assert_eq!(devices["devices"][1]["name"], "Windows");
    assert!(!devices.to_string().contains(&mac.to_string()));
    let approve = || action("approve", json!({"deviceId":target["id"]}));
    let off = || json_req("POST", "/api/v0/desktop-jobs/runner", json!({"key":mac}));
    assert_eq!(app.send(off()).await.status(), StatusCode::OK);
    assert_eq!(app.send(approve()).await.status(), StatusCode::CONFLICT);
    app.send(runner(mac, "Mac")).await;
    assert_eq!(app.send(approve()).await.status(), StatusCode::OK);
    assert_eq!(app.send(approve()).await.status(), StatusCode::CONFLICT);
    assert_eq!(
        response_json(app.send(runner(win, "Windows")).await).await["assigned"],
        json!([])
    );
    assert_eq!(
        response_json(app.send(runner(mac, "Mac")).await).await["assigned"],
        json!([id])
    );
    let claim = |key: Uuid| action("assigned", json!({"runnerKey":key}));
    assert_eq!(app.send(claim(win)).await.status(), StatusCode::CONFLICT);
    sqlx::query("UPDATE channel_messages SET metadata=jsonb_set(metadata,'{desktopJob,expiresAt}','0') WHERE id=$1")
        .bind(Uuid::parse_str(id).unwrap()).execute(&app.pool).await.unwrap();
    assert_eq!(app.send(claim(mac)).await.status(), StatusCode::CONFLICT);
    assert_eq!(app.send(approve()).await.status(), StatusCode::OK);
    let claimed = response_json(app.send(claim(mac)).await).await;
    assert_eq!(app.send(claim(mac)).await.status(), StatusCode::CONFLICT);
    let with_receipt = |name: &str| {
        Request::post(format!("/api/v0/channel-messages/{id}/desktop-job/{name}"))
            .header("x-job-receipt", claimed["receipt"].as_str().unwrap())
            .body(Body::from("done"))
            .unwrap()
    };
    assert_eq!(
        app.send(with_receipt("start")).await.status(),
        StatusCode::OK
    );
    let file = response_json(app.send(with_receipt("complete")).await).await;
    assert_eq!(
        file["message"]["metadata"]["attachments"][0]["fileName"], "web.txt",
        "{file}"
    );
}

#[tokio::test]
async fn attachment_delivery_and_desktop_job() {
    let app = personal_app().await;
    let bot_res = response_json(
        app.send(json_req(
            "POST",
            "/api/v0/bots",
            json!({ "name": "Chat Bot" }),
        ))
        .await,
    )
    .await;
    let bot_id = Uuid::parse_str(bot_res["bot"]["id"].as_str().unwrap()).unwrap();
    let dm_id = Uuid::parse_str(bot_res["dmChannelId"].as_str().unwrap()).unwrap();

    let call = |arguments: Value| {
        internal_tool_req(
            json!({"botId":bot_id,"channelId":dm_id,"toolName":"SendToUser","arguments":arguments}),
        )
    };
    let mut input = None;
    for (name, fields) in [
        ("对话总结.md", json!({"content":"# 总结\n雪兔 & BotSeat"})),
        (
            "表格.xlsx",
            json!({"sheets":[{"name":"报告","rows":[["内容","数量"],["一",2]]}]}),
        ),
        (
            "报告.docx",
            json!({"content":"# 报告\n## 示例\n雪兔 <测试> & BotSeat\n- 一\n- 二\n1. 甲\n2. 乙\n| 名称 | 数量 |\n|---|---|\n| 表格内容 \\| A & B | 42 |\n| 非表格 | 保留 | 原文 |"}),
        ),
        (
            "汇报.pptx",
            json!({"slides":[{"title":"总结","body":"雪兔 <测试> & BotSeat"},{"title":"Next","body":"1\n2"}]}),
        ),
        ("data.json", json!({"content":"[1,2,3]"})),
        ("notes.txt", json!({"content":"hello"})),
        ("data.csv", json!({"content":"a,b\n1,2"})),
        ("report.html", json!({"content":"<h1>ok</h1>"})),
    ] {
        let mut args = fields.clone();
        args["type"] = json!("file");
        args["fileName"] = json!(name);
        args["clientId"] = json!(format!("send:{name}"));
        let result = response_json(app.send(call(args.clone())).await).await;
        let file = &result["message"]["metadata"]["attachments"][0];
        assert_eq!(file["fileName"], name, "{result}");
        let sha = file["sha256"].as_str().unwrap();
        if name.ends_with(".md") {
            input = Some(file.clone());
        }
        let repeated = response_json(app.send(call(args)).await).await;
        assert_eq!(repeated["duplicate"], true);
        assert_eq!(repeated["message"]["id"], result["message"]["id"]);
        let download = app
            .send(
                Request::get(format!("/api/v0/assets/{sha}"))
                    .body(Body::empty())
                    .unwrap(),
            )
            .await;
        assert_eq!(download.status(), StatusCode::OK);
        let bytes = axum::body::to_bytes(download.into_body(), 2_000_000)
            .await
            .unwrap();
        let read=response_json(app.send(internal_tool_req(json!({"botId":bot_id,"channelId":dm_id,"toolName":"ReadChannelAttachment","arguments":{"assetSha256":sha}}))).await).await;
        assert_eq!(read["result"]["kind"], "text", "{name} {read}");
        if name.ends_with(".pptx") {
            assert!(read["result"]["content"].as_str().unwrap().contains("雪兔"));
        }
        if name.ends_with('x') {
            assert!(bytes.starts_with(b"PK"));
            let mut archive = zip::ZipArchive::new(std::io::Cursor::new(&bytes)).unwrap();
            assert!(archive.by_name("[Content_Types].xml").is_ok());
            if name.ends_with(".docx") {
                use std::io::Read;
                let mut part = |name: &str| {
                    let mut xml = String::new();
                    archive
                        .by_name(name)
                        .unwrap()
                        .read_to_string(&mut xml)
                        .unwrap();
                    xml
                };
                let xml = part("word/document.xml");
                assert!(xml.contains(r#"<w:pStyle w:val="Heading1"/>"#));
                assert!(xml.contains(r#"<w:pStyle w:val="Heading2"/>"#));
                assert!(part("word/styles.xml").contains("Heading 1"));
                let numbering = part("word/numbering.xml");
                assert!(numbering.contains("bullet") && numbering.contains("decimal"));
                assert_eq!(xml.matches("<w:numPr>").count(), 4);
                assert_eq!(xml.matches("<w:tr>").count(), 2);
                assert!(xml.contains("<w:tblHeader/>"));
                assert!(xml.contains("表格内容 | A &amp; B"));
                assert!(xml.contains("| 非表格 | 保留 | 原文 |"));
                assert!(!xml.contains("|---|"));
                assert!(
                    read["result"]["content"]
                        .as_str()
                        .unwrap()
                        .contains("表格内容")
                );
            }
            if std::env::var_os("BOTSEAT_TEST_OFFICE").is_some() {
                let dir = TempDir::new().unwrap();
                let path = dir.path().join(name);
                std::fs::write(&path, &bytes).unwrap();
                let profile = url::Url::from_directory_path(dir.path().join("profile")).unwrap();
                let result = std::process::Command::new("soffice")
                    .arg(format!("-env:UserInstallation={profile}"))
                    .args(["--headless", "--convert-to", "pdf", "--outdir"])
                    .arg(dir.path())
                    .arg(&path)
                    .output()
                    .unwrap();
                assert!(
                    result.status.success() && path.with_extension("pdf").is_file(),
                    "{result:?}"
                );
                assert!(
                    std::fs::read(path.with_extension("pdf"))
                        .unwrap()
                        .starts_with(b"%PDF")
                );
            }
        } else {
            assert_eq!(
                bytes.as_ref(),
                fields["content"].as_str().unwrap().as_bytes()
            );
        }
        assert!(sqlx::query_scalar::<_,bool>("SELECT EXISTS(SELECT 1 FROM library_entries WHERE asset_sha256=$1 AND bot_id=$2 AND origin='bot')").bind(sha).bind(bot_id).fetch_one(&app.pool).await.unwrap());
    }
    for bad in [
        json!({"type":"file","fileName":"../x.md","content":"bad"}),
        json!({"type":"file","fileName":"x.json","content":"not JSON"}),
        json!({"type":"desktop_job","fileName":"report.pdf","engine":"libreoffice","inputs":[{"fileName":"unknown.docx","sha256":"missing"}]}),
    ] {
        assert!(app.send(call(bad)).await.status().is_client_error());
    }
    let pending = |query: &str| {
        Request::get(format!("/api/v0/desktop-jobs/pending{query}"))
            .body(Body::empty())
            .unwrap()
    };
    let cursor = response_json(app.send(pending("")).await).await["cursor"]
        .as_i64()
        .unwrap();
    let ask = json!({"type":"desktop_job","fileName":"report.txt","engine":"python","inputs":[input.unwrap()],"script":"import sys\nopen(sys.argv[1], 'w').write('done')"});
    let job = response_json(app.send(call(ask.clone())).await).await;
    let id = job["message"]["id"]
        .as_str()
        .unwrap_or_else(|| panic!("{job}"));
    let act = |id: &str, action: &str, key: &str| {
        Request::post(format!(
            "/api/v0/channel-messages/{id}/desktop-job/{action}"
        ))
        .header("x-job-receipt", key)
        .body(Body::from("done"))
        .unwrap()
    };
    let list = response_json(app.send(pending(&format!("?after={cursor}"))).await).await;
    assert_eq!(list["ids"], json!([id]), "{list}");
    let (a, b) = tokio::join!(app.send(act(id, "auto", "")), app.send(act(id, "auto", "")));
    let (winner, loser) = if a.status() == StatusCode::OK {
        (a, b)
    } else {
        (b, a)
    };
    assert_eq!(
        loser.status(),
        StatusCode::CONFLICT,
        "{:?}",
        response_json(loser).await
    );
    let claim = response_json(winner).await;
    let key = claim["receipt"].as_str().unwrap();
    assert!(claim["sequence"].as_i64().unwrap() > cursor);
    assert_eq!(
        app.send(act(id, "start", "wrong")).await.status(),
        StatusCode::CONFLICT
    );
    assert_eq!(
        app.send(act(id, "start", key)).await.status(),
        StatusCode::OK
    );
    assert_eq!(
        app.send(act(id, "complete", "wrong")).await.status(),
        StatusCode::CONFLICT
    );
    let (first, second) = tokio::join!(
        app.send(act(id, "complete", key)),
        app.send(act(id, "complete", key))
    );
    let (ok, other) = if first.status() == StatusCode::OK {
        (first, second)
    } else {
        (second, first)
    };
    assert_eq!(other.status(), StatusCode::CONFLICT);
    let result = response_json(ok).await;
    let sha = result["message"]["metadata"]["attachments"][0]["sha256"]
        .as_str()
        .unwrap();
    assert_eq!(
        sqlx::query_scalar::<_, i32>("SELECT ref_count FROM assets WHERE sha256=$1")
            .bind(sha)
            .fetch_one(&app.pool)
            .await
            .unwrap(),
        1
    );
    assert_eq!(
        result["message"]["metadata"]["attachments"][0]["fileName"], "report.txt",
        "{result}"
    );
    assert_eq!(
        app.send(act(id, "complete", key)).await.status(),
        StatusCode::CONFLICT
    );
    let repo = Spec005ChatRepo::new(app.pool.clone());
    assert_eq!(
        repo.get_message(Uuid::parse_str(id).unwrap())
            .await
            .unwrap()
            .unwrap()
            .metadata["desktopJob"]["state"],
        "completed"
    );
    let job = response_json(app.send(call(ask.clone())).await).await;
    let id = job["message"]["id"].as_str().unwrap();
    let old = response_json(app.send(act(id, "claim", "")).await).await;
    sqlx::query("UPDATE channel_messages SET metadata=jsonb_set(metadata,'{desktopJob,expiresAt}','0') WHERE id=$1").bind(Uuid::parse_str(id).unwrap()).execute(&app.pool).await.unwrap();
    assert_eq!(
        app.send(act(id, "auto", "")).await.status(),
        StatusCode::CONFLICT
    );
    assert_eq!(
        app.send(act(id, "start", old["receipt"].as_str().unwrap()))
            .await
            .status(),
        StatusCode::CONFLICT
    );
    let new = response_json(app.send(act(id, "claim", "")).await).await;
    assert!(new["receipt"].is_string(), "{new}");
    assert_eq!(
        app.send(act(id, "complete", old["receipt"].as_str().unwrap()))
            .await
            .status(),
        StatusCode::CONFLICT
    );
    assert_eq!(
        app.send(act(id, "fail", new["receipt"].as_str().unwrap()))
            .await
            .status(),
        StatusCode::OK
    );
    let second = response_json(
        app.send(json_req("POST", "/api/v0/bots", json!({"name":"Member"})))
            .await,
    )
    .await;
    let group = response_json(
        app.send(json_req(
            "POST",
            "/api/v0/channels",
            json!({"name":"Documents","memberBotIds":[bot_id,second["bot"]["id"]]}),
        ))
        .await,
    )
    .await;
    let group_call = |args: Value| {
        internal_tool_req(
            json!({"botId":bot_id,"channelId":group["channel"]["id"],"toolName":"SendToUser","arguments":args}),
        )
    };
    assert_eq!(
        app.send(group_call(ask.clone())).await.status(),
        StatusCode::FORBIDDEN
    );
    let group_result = response_json(
        app.send(group_call(
            json!({"type":"file","fileName":"group.md","content":"team"}),
        ))
        .await,
    )
    .await;
    assert_eq!(
        group_result["message"]["metadata"]["attachments"][0]["fileName"], "group.md",
        "{group_result}"
    );
    let job = response_json(app.send(call(ask.clone())).await).await;
    let id = job["message"]["id"].as_str().unwrap();
    let prior = response_json(app.send(act(id, "claim", "")).await).await;
    sqlx::query("UPDATE bots SET required_isolation_rank=1 WHERE id=$1")
        .bind(bot_id)
        .execute(&app.pool)
        .await
        .unwrap();
    assert_eq!(
        app.send(act(id, "start", prior["receipt"].as_str().unwrap()))
            .await
            .status(),
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        app.send(act(id, "claim", "")).await.status(),
        StatusCode::FORBIDDEN
    );
    sqlx::query("UPDATE bots SET required_isolation_rank=0 WHERE id=$1")
        .bind(bot_id)
        .execute(&app.pool)
        .await
        .unwrap();
    let job = response_json(app.send(call(ask)).await).await;
    let id = job["message"]["id"].as_str().unwrap();
    assert_eq!(
        app.send(act(id, "decline", "")).await.status(),
        StatusCode::OK
    );
    assert_eq!(
        app.send(act(id, "claim", "")).await.status(),
        StatusCode::CONFLICT
    );
}

#[tokio::test]
async fn group_inspector_isolates_files_runs_and_schedules() {
    let app = personal_app().await;
    let mut bots = vec![];
    for name in ["One", "Two"] {
        bots.push(
            response_json(
                app.send(json_req("POST", "/api/v0/bots", json!({"name":name})))
                    .await,
            )
            .await,
        );
    }
    let bot = &bots[0]["bot"]["id"];
    let dm = &bots[0]["dmChannelId"];
    let group = response_json(
        app.send(json_req(
            "POST",
            "/api/v0/channels",
            json!({"name":"Team","memberBotIds":[bot,bots[1]["bot"]["id"]]}),
        ))
        .await,
    )
    .await;
    let id = group["channel"]["id"].as_str().unwrap();
    let base = format!("/api/v0/channels/{id}");
    let get = |path: &str| json_req("GET", path, Value::Null);
    for (channel, name, content) in [
        (json!(id), "team.txt", "same"),
        (dm.clone(), "private.txt", "same"),
        (dm.clone(), "other.txt", "other"),
    ] {
        let message = response_json(app.send(internal_tool_req(json!({"botId":bot,"channelId":channel,
            "toolName":"SendToUser","arguments":{"type":"file","fileName":name,"content":content}
        }))).await).await;
        if name == "other.txt" {
            let sha = &message["message"]["metadata"]["attachments"][0]["sha256"];
            let send = json!({"content":"Shared","metadata":{"attachments":[{"assetRef":format!("asset:{}",sha.as_str().unwrap()),"fileName":"shared.txt"}]}});
            assert_eq!(
                app.send(json_req("POST", &format!("{base}/messages"), send))
                    .await
                    .status(),
                StatusCode::ACCEPTED
            );
        }
    }
    let library = format!("{base}/library");
    let files = response_json(app.send(get(&library)).await).await;
    let items = files["items"].as_array().unwrap();
    assert_eq!(items.len(), 2, "{files}");
    assert!(
        items
            .iter()
            .any(|e| e["fileName"] == "shared.txt" && e["origin"] == "user")
    );
    let entry = items.iter().find(|e| e["fileName"] == "team.txt").unwrap()["id"]
        .as_str()
        .unwrap();
    let pin = format!("/api/v0/library/entries/{entry}/pin");
    assert_eq!(
        app.send(json_req("POST", &pin, json!({"pinned":true})))
            .await
            .status(),
        StatusCode::OK
    );
    let files = response_json(app.send(get(&library)).await).await;
    assert_eq!(files["items"][0]["pinned"], true);
    let private = response_json(
        app.send(get(&format!(
            "/api/v0/library/entries?botId={}",
            bot.as_str().unwrap()
        )))
        .await,
    )
    .await;
    assert!(
        private["items"]
            .as_array()
            .unwrap()
            .iter()
            .any(|e| e["fileName"] == "private.txt" && e["pinned"] == false),
        "{private}"
    );
    for channel in [id, dm.as_str().unwrap()] {
        sqlx::query("INSERT INTO runs(id,bot_id,channel_id,origin,status) VALUES(gen_random_uuid(),$1,$2,'user','completed')")
            .bind(Uuid::parse_str(bot.as_str().unwrap()).unwrap()).bind(Uuid::parse_str(channel).unwrap()).execute(&app.pool).await.unwrap();
    }
    let log = response_json(
        app.send(get(&format!("/api/v0/activity/panel/groups/{id}")))
            .await,
    )
    .await;
    assert_eq!(log["today"].as_array().unwrap().len(), 1, "{log}");
    assert_eq!(log["today"][0]["channelId"], id);
    let routines = format!("{base}/routines");
    let result = response_json(app.send(json_req("POST",&routines,json!({"name":"Daily","prompt":"Update","scheduleKind":"cron","cronExpression":"0 9 * * *"}))).await).await;
    let list = response_json(app.send(get(&routines)).await).await;
    assert_eq!(list["routines"][0]["name"], "Daily", "{result} {list}");
}

#[tokio::test]
async fn internal_sandbox_file_deliver_and_attachment_download_roundtrip() {
    use base64::Engine as _;

    let app = personal_app().await;
    let bot_a = response_json(
        app.send(json_req("POST", "/api/v0/bots", json!({"name":"雪兔"})))
            .await,
    )
    .await;
    let bot_b = response_json(
        app.send(json_req("POST", "/api/v0/bots", json!({"name":"Other"})))
            .await,
    )
    .await;
    let bot_a_id = bot_a["bot"]["id"].as_str().unwrap();
    let bot_b_id = bot_b["bot"]["id"].as_str().unwrap();
    let dm_a_id = bot_a["dmChannelId"].as_str().unwrap();

    // Non-UTF-8 binary DOCX (PK header + invalid UTF-8 bytes)
    let docx_bytes: Vec<u8> = vec![
        0x50, 0x4B, 0x03, 0x04, 0x14, 0x00, 0xFF, 0xFE, 0x00, 0x80, 0x99, 0xAA,
    ];
    let file_name = "Token用量报告_2026-12-26.docx";
    let encoded_name =
        url::form_urlencoded::byte_serialize(file_name.as_bytes()).collect::<String>();
    let deliver_uri = format!(
        "/api/internal/channels/{dm_a_id}/deliver-file?botId={bot_a_id}&fileName={encoded_name}&clientId=send:test:1"
    );

    let deliver_req = |uri: &str, bytes: Vec<u8>| {
        Request::builder()
            .method("POST")
            .uri(uri)
            .header(header::CONTENT_TYPE, "application/octet-stream")
            .header(header::AUTHORIZATION, "Bearer test-control-token-secret")
            .body(Body::from(bytes))
            .unwrap()
    };

    // 1. Direct binary delivery to DM succeeds, stores asset, creates chat attachment + library entry
    let resp = app
        .send(deliver_req(&deliver_uri, docx_bytes.clone()))
        .await;
    assert_eq!(resp.status(), StatusCode::OK);
    let body = response_json(resp).await;
    assert_eq!(body["ok"], true);
    assert_eq!(body["duplicate"], false);
    let att = &body["message"]["metadata"]["attachments"][0];
    assert_eq!(att["fileName"], file_name);
    assert_eq!(
        att["mimeType"],
        "application/vnd.openxmlformats-officedocument.wordprocessingml.document"
    );
    assert_eq!(att["byteSize"], docx_bytes.len() as i64);
    let sha = att["sha256"].as_str().unwrap().to_owned();

    // 2. Retry with same clientId is idempotent (duplicate=true)
    let dup = response_json(
        app.send(deliver_req(&deliver_uri, docx_bytes.clone()))
            .await,
    )
    .await;
    assert_eq!(dup["duplicate"], true);
    assert_eq!(dup["message"]["id"], body["message"]["id"]);

    // 3. Unauthorized bot cannot deliver into another bot's DM
    let unauth_uri =
        format!("/api/internal/channels/{dm_a_id}/deliver-file?botId={bot_b_id}&fileName=bad.docx");
    assert_eq!(
        app.send(deliver_req(&unauth_uri, docx_bytes.clone()))
            .await
            .status(),
        StatusCode::FORBIDDEN
    );

    // 4. Empty body and path-traversal filename are rejected
    assert_eq!(
        app.send(deliver_req(&deliver_uri, Vec::new()))
            .await
            .status(),
        StatusCode::BAD_REQUEST
    );
    let bad_name_uri = format!(
        "/api/internal/channels/{dm_a_id}/deliver-file?botId={bot_a_id}&fileName=..%2Fevil.docx"
    );
    assert_eq!(
        app.send(deliver_req(&bad_name_uri, docx_bytes.clone()))
            .await
            .status(),
        StatusCode::BAD_REQUEST
    );

    // 5. Internal binary attachment download returns exact bytes + UTF-8 filename header
    let dl_req = Request::builder()
        .method("GET")
        .uri(format!(
            "/api/internal/channels/{dm_a_id}/attachments/{sha}?botId={bot_a_id}"
        ))
        .header(header::AUTHORIZATION, "Bearer test-control-token-secret")
        .body(Body::empty())
        .unwrap();
    let dl_resp = app.send(dl_req).await;
    assert_eq!(dl_resp.status(), StatusCode::OK);
    assert_eq!(
        dl_resp
            .headers()
            .get("x-asset-sha256")
            .and_then(|v| v.to_str().ok()),
        Some(sha.as_str())
    );
    let hdr_name_b64 = dl_resp
        .headers()
        .get("x-asset-file-name-b64")
        .and_then(|v| v.to_str().ok())
        .unwrap();
    let decoded_name = String::from_utf8(
        base64::engine::general_purpose::STANDARD
            .decode(hdr_name_b64)
            .unwrap(),
    )
    .unwrap();
    assert_eq!(decoded_name, file_name);
    let downloaded_bytes = axum::body::to_bytes(dl_resp.into_body(), 1024 * 1024)
        .await
        .unwrap();
    assert_eq!(downloaded_bytes.as_ref(), docx_bytes.as_slice());

    // 6. Unauthorized channel cannot download an attachment that does not belong to it
    let dm_b_id = bot_b["dmChannelId"].as_str().unwrap();
    let denied_dl = Request::builder()
        .method("GET")
        .uri(format!(
            "/api/internal/channels/{dm_b_id}/attachments/{sha}?botId={bot_b_id}"
        ))
        .header(header::AUTHORIZATION, "Bearer test-control-token-secret")
        .body(Body::empty())
        .unwrap();
    assert_eq!(app.send(denied_dl).await.status(), StatusCode::FORBIDDEN);
}
