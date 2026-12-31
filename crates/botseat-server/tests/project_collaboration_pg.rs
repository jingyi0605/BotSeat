//! Real instance callback, queue and targeted revocation checks.
mod common;
use axum::{
    body::Body,
    http::{Request, StatusCode, header},
};
use common::{TestApp, response_json};
use serde_json::{Value, json};
use uuid::Uuid;

#[tokio::test]
async fn primary_only_wake_deduplication_and_targeted_cancellation() {
    let app = TestApp::new_enterprise("enterprise-project", None).await;
    let owner = Uuid::new_v4().to_string();
    let bot = Uuid::new_v4();
    let other = Uuid::new_v4();
    sqlx::query("INSERT INTO users (id) VALUES($1)")
        .bind(&owner)
        .execute(&app.pool)
        .await
        .unwrap();
    for bid in [bot, other] {
        sqlx::query("INSERT INTO bots (id,owner_user_id,name,status,onboarding_status,space_type,enterprise_lifecycle,environment_mode,is_primary)
           VALUES($1,$2,'Employee','active','ready','enterprise','active','default_shared',$3)")
            .bind(bid).bind(&owner).bind(bid==bot).execute(&app.pool).await.unwrap();
    }
    let req = |method: &str, path: &str, body: Value| {
        Request::builder()
            .method(method)
            .uri(path)
            .header(header::CONTENT_TYPE, "application/json")
            .header(
                header::AUTHORIZATION,
                format!(
                    "Bearer {}",
                    app.state.config.control_token.as_deref().unwrap()
                ),
            )
            .body(Body::from(body.to_string()))
            .unwrap()
    };
    let identity = app
        .send(req(
            "GET",
            "/api/internal/enterprise/primary-bot",
            Value::Null,
        ))
        .await;
    assert_eq!(identity.status(), StatusCode::OK);
    assert_eq!(response_json(identity).await["botId"], json!(bot));
    let endpoint = "/api/internal/enterprise/collab/events";
    let project = Uuid::new_v4();
    let seat = Uuid::new_v4();
    let message = Uuid::new_v4();
    let eid = Uuid::new_v4();
    let wake = |id| {
        json!({"events":[{"hubEventId":eid,"eventType":"project.mentioned","payload":{
        "projectId":project,"seatId":seat,"botId":id,"ownershipEpoch":1,"messageId":message,"version":2}}]})
    };
    assert_eq!(
        app.send(req("POST", endpoint, wake(other))).await.status(),
        StatusCode::FORBIDDEN
    );
    for _ in 0..2 {
        let res = app.send(req("POST", endpoint, wake(bot))).await;
        let status = res.status();
        assert_eq!(status, StatusCode::OK, "{}", response_json(res).await);
    }
    let jobs = sqlx::query_scalar::<_, Value>(
        "SELECT payload FROM job_queue WHERE payload->>'kind'='project_mention'",
    )
    .fetch_all(&app.pool)
    .await
    .unwrap();
    assert_eq!(jobs.len(), 1);
    let channel = Uuid::parse_str(jobs[0]["channelId"].as_str().unwrap()).unwrap();
    let run = Uuid::new_v4();
    let independent = Uuid::new_v4();
    sqlx::query("INSERT INTO runs(id,bot_id,channel_id,origin,status) VALUES($1,$2,$3,'a2a','running'),($4,$2,NULL,'user','running')")
        .bind(run).bind(bot).bind(channel).bind(independent).execute(&app.pool).await.unwrap();
    let tool = |id| json!({"toolName":"SendProjectMessage","botId":id,"arguments":{"projectId":project},"runId":run});
    assert_eq!(
        app.send(req("POST", "/api/internal/tools/call", tool(other)))
            .await
            .status(),
        StatusCode::FORBIDDEN
    );
    for ver in [1, 2] {
        let stop = json!({"events":[{"hubEventId":Uuid::new_v4(),"eventType":"project.stopped",
            "payload":{"projectId":project,"seatId":seat,"botId":bot,"version":ver}}]});
        assert_eq!(
            app.send(req("POST", endpoint, stop)).await.status(),
            StatusCode::OK
        );
        for id in [run, independent] {
            let status = sqlx::query_scalar::<_, String>("SELECT status FROM runs WHERE id=$1")
                .bind(id)
                .fetch_one(&app.pool)
                .await
                .unwrap();
            assert_eq!(
                status,
                if id == run && ver == 2 {
                    "cancelled"
                } else {
                    "running"
                }
            );
        }
    }
}

#[tokio::test]
async fn own_bot_assignment_queues_one_private_draft() {
    let app = TestApp::new_enterprise("enterprise-project", None).await;
    let owner = Uuid::new_v4().to_string();
    let bot = Uuid::new_v4();
    let channel = Uuid::new_v4();
    sqlx::query("INSERT INTO users(id) VALUES($1)")
        .bind(&owner)
        .execute(&app.pool)
        .await
        .unwrap();
    sqlx::query("INSERT INTO bots(id,owner_user_id,name,status,onboarding_status,space_type,enterprise_lifecycle,environment_mode,is_primary)
      VALUES($1,$2,'Draft writer','active','ready','enterprise','active','default_shared',false)")
      .bind(bot).bind(&owner).execute(&app.pool).await.unwrap();
    sqlx::query("INSERT INTO channels(id,kind,name,group_mode,metadata) VALUES($1,'bot_dm','Draft writer','relay',$2)")
      .bind(channel).bind(json!({"botId":bot,"ownerUserId":owner})).execute(&app.pool).await.unwrap();
    sqlx::query("INSERT INTO channel_members(channel_id,bot_id,ordinal) VALUES($1,$2,0)")
        .bind(channel)
        .bind(bot)
        .execute(&app.pool)
        .await
        .unwrap();
    let task = Uuid::new_v4().to_string();
    let body = json!({"events":[{"eventType":"delegation.received","hubEventId":Uuid::new_v4(),"hubDelegationId":task,
       "payload":{"senderUserId":"alice","recipientUserId":owner,"title":"Review totals","instructions":"Prepare a draft summary","status":"accepted"}}]});
    let resp = app
        .send(
            Request::builder()
                .method("POST")
                .uri("/api/internal/enterprise/collab/events")
                .header(header::CONTENT_TYPE, "application/json")
                .header(
                    header::AUTHORIZATION,
                    format!(
                        "Bearer {}",
                        app.state.config.control_token.as_deref().unwrap()
                    ),
                )
                .body(Body::from(body.to_string()))
                .unwrap(),
        )
        .await;
    assert_eq!(resp.status(), StatusCode::OK);
    let repo = botseat_db::Spec011CollabRepo::new(app.pool.clone());
    let mut incoming = repo
        .get_delegation_by_id_or_hub("enterprise-project", &task)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(incoming.status, "accepted");
    incoming.payload["executorBotId"] = json!(bot);
    let mut wrong = incoming.clone();
    wrong.recipient_user_id = "another-owner".to_owned();
    assert!(
        botseat_server::enterprise::assignment::start(&app.state, &mut wrong)
            .await
            .is_err()
    );
    for _ in 0..2 {
        botseat_server::enterprise::assignment::start(&app.state, &mut incoming)
            .await
            .unwrap();
    }
    assert!(incoming.payload["executorTaskId"].is_string());
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT count(*) FROM bot_tasks WHERE bot_id=$1")
            .bind(bot)
            .fetch_one(&app.pool)
            .await
            .unwrap(),
        1
    );
    let saved = repo
        .get_delegation_by_id_or_hub("enterprise-project", &task)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        saved.payload["executorTaskId"],
        incoming.payload["executorTaskId"]
    );
    assert_eq!(saved.status, "accepted");
}
