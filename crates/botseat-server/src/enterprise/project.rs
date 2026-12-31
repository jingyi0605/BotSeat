//! Project tools always use the current primary's database identity.
use axum::{Json, extract::State};
use botseat_core::{
    enterprise::OutboundCollabSanitizer,
    enums::JobQueueName,
    ids::new_uuid_v7,
    models::{Bot, EnqueueJob, EnterpriseCollabEvent},
};
use botseat_db::JobQueueRepo;
use botseat_hub_protocol::collab::ProjectMention;
use serde_json::{Value, json};
use uuid::Uuid;

use crate::{
    error::{ApiError, ApiResult},
    state::AppState,
};

fn denied() -> ApiError {
    ApiError::forbidden(
        "primary_bot_required",
        "An active enterprise primary bot is required",
    )
}

pub async fn primary(State(state): State<AppState>) -> ApiResult<Json<Value>> {
    if !state.config.is_enterprise() {
        return Err(denied());
    }
    let mut identities=sqlx::query_scalar::<_,Value>("SELECT jsonb_build_object('botId',id,'ownerUserId',owner_user_id,
        'name',name,'ownershipEpoch',ownership_epoch,'instanceId',$1::text) FROM bots WHERE is_primary AND status='active'
        AND space_type='enterprise' AND enterprise_lifecycle='active' AND archived_at IS NULL LIMIT 2")
        .bind(&state.config.instance_id).fetch_all(&state.pool).await?;
    if identities.len() != 1 {
        return Err(denied());
    }
    Ok(Json(identities.remove(0)))
}

pub async fn invoke(
    state: &AppState,
    bot: &Bot,
    name: &str,
    input: &Value,
    grant: Option<(Uuid, i64)>,
) -> ApiResult<Value> {
    let project = input["projectId"]
        .as_str()
        .and_then(|s| Uuid::parse_str(s).ok())
        .ok_or_else(|| {
            ApiError::bad_request("project_id_required", "Specify an authorized project ID")
        })?;
    for field in ["content", "summary", "title", "instructions", "feedback"] {
        if let Some(text) = input[field].as_str() {
            OutboundCollabSanitizer::scan_text(field, text)?;
        }
    }
    if let Some(resources) = input["resources"].as_array() {
        for resource in resources {
            OutboundCollabSanitizer::scan_text("resource", resource.as_str().unwrap_or_default())?;
        }
    }
    state
        .enterprise
        .hub_client
        .project_action(
            &state.config,
            bot,
            project,
            &json!({"action":name,"input":input,"grantVersion":grant.map(|g|g.1),"grantSeatId":grant.map(|g|g.0)}),
        )
        .await
}

/// Commit the event and wake together so an interrupted delivery can safely retry.
pub async fn enqueue(state: &AppState, event: &EnterpriseCollabEvent) -> ApiResult<bool> {
    let m: ProjectMention = serde_json::from_value(event.payload.clone()).map_err(|_| denied())?;
    let bot = Uuid::parse_str(&m.bot_id).map_err(|_| denied())?;
    let project = Uuid::parse_str(&m.project_id).map_err(|_| denied())?;
    let message = Uuid::parse_str(&m.message_id).map_err(|_| denied())?;
    let mut tx = state.pool.begin().await?;
    let owner:String=sqlx::query_scalar("SELECT owner_user_id FROM bots WHERE id=$1 AND is_primary AND status='active'
        AND space_type='enterprise' AND enterprise_lifecycle='active' AND archived_at IS NULL AND ownership_epoch=$2 FOR SHARE")
        .bind(bot).bind(m.ownership_epoch).fetch_optional(&mut *tx).await?.ok_or_else(denied)?;
    let inserted=sqlx::query("INSERT INTO enterprise_collab_events(id,direction,enterprise_id,dedupe_key,event_type,hub_delegation_id,
        hub_channel_id,payload,status,attempts,available_at,processed_at,created_at)
        VALUES($1,'inbound',$2,$3,$4,$5,$6,$7,'processed',0,now(),now(),now())
        ON CONFLICT(direction,enterprise_id,dedupe_key) DO NOTHING")
        .bind(event.id).bind(&event.enterprise_id).bind(&event.dedupe_key).bind(&event.event_type)
        .bind(&event.hub_delegation_id).bind(&event.hub_channel_id).bind(&event.payload).execute(&mut *tx).await?;
    if inserted.rows_affected() == 0 {
        return Ok(false);
    }
    let channel:Uuid=sqlx::query_scalar("INSERT INTO channels(id,kind,name,direct_key,group_mode,metadata,hidden_from_sidebar,created_at,updated_at)
        VALUES($1,'agent_dm','Project collaboration',$2,'relay',$3,true,now(),now())
        ON CONFLICT(direct_key) DO UPDATE SET updated_at=now() RETURNING id")
        .bind(new_uuid_v7()).bind(format!("project:{project}:{bot}:{}:{}:{message}",m.ownership_epoch,m.version))
        .bind(json!({"ownerUserId":owner,"fromOwner":m.from_owner,"senderSeatId":m.sender_seat_id,"hubProjectId":project,"grantVersion":m.version,"seatId":m.seat_id,"hubDelegationId":event.hub_delegation_id,"messageId":message})).fetch_one(&mut *tx).await?;
    sqlx::query("INSERT INTO channel_members(channel_id,bot_id,ordinal,created_at) VALUES($1,$2,0,now()) ON CONFLICT DO NOTHING")
        .bind(channel).bind(bot).execute(&mut *tx).await?;
    let mut job = EnqueueJob::new(
        JobQueueName::BotWake,
        json!({"kind":"project_mention","fromOwner":m.from_owner,"botId":bot,"channelId":channel,
       "projectId":project,"messageId":message,"version":m.version,"ownershipEpoch":m.ownership_epoch}),
    );
    job.dedupe_key = Some(format!("project:{message}:{bot}"));
    JobQueueRepo::enqueue_deduped_in_tx(&mut tx, &job).await?;
    tx.commit().await?;
    Ok(true)
}

/// Match only turns that used the invalidated seat version. Another project,
/// the owner’s DM and subsequent re-authorizations must remain untouched.
pub async fn stop(state: &AppState, event: &EnterpriseCollabEvent) -> ApiResult<()> {
    let p = &event.payload;
    let id = |k: &str| {
        p[k].as_str()
            .and_then(|x| Uuid::parse_str(x).ok())
            .ok_or_else(denied)
    };
    let bot = id("botId")?;
    let project = id("projectId")?;
    let seat = id("seatId")?;
    let version = p["version"].as_i64().ok_or_else(denied)?;
    sqlx::query("UPDATE runs r SET status='cancelled',pause_reason_code='project_revoked',completed_at=now(),updated_at=now()
      FROM channels c WHERE c.id=r.channel_id AND r.bot_id=$1 AND r.status IN ('queued','running')
      AND c.metadata @> $2 AND ($3::text IS NULL OR c.metadata->>'hubDelegationId'=$3)")
      .bind(bot).bind(json!({"hubProjectId":project,"seatId":seat,"grantVersion":version}))
      .bind(&event.hub_delegation_id).execute(&state.pool).await?;
    Ok(())
}
