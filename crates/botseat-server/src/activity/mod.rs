//! Activity feed, needs-me queue, plugin-work, and 3-layer Activity Status Panel
//! with structured allowlist projection, bounded fixed-length secret masking, and
//! `PanelApprovalPorts` trait decoupling (`FP-023`).

pub mod mask;
pub mod panel;
pub mod routes;
pub mod service;

use async_trait::async_trait;
use botseat_core::enums::JobQueueName;
use botseat_core::models::EnqueueJob;
use botseat_db::JobQueueRepo;
use chrono::Utc;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sqlx::{PgPool, Row};
use uuid::Uuid;

use crate::error::{ApiError, ApiResult};

/// Approval decision direction supported by the Activity Status Panel.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PanelApprovalAction {
    Approve,
    Reject,
}

impl PanelApprovalAction {
    pub const fn as_str(&self) -> &'static str {
        match self {
            Self::Approve => "approve",
            Self::Reject => "reject",
        }
    }
}

/// Wire response for `POST /api/v0/activity/panel/approvals/:id/(approve|reject)`.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PanelApprovalDecisionResponse {
    pub id: Uuid,
    pub kind: String,
    pub action: String,
    pub status: String,
    pub pending: bool,
    pub idempotent: bool,
}

/// Cross-Spec decoupling port for routing Activity Panel approve/reject actions to real
/// underlying domain mechanisms (Spec 005 cards, Spec 006 outcome contracts, Spec 010 external drafts).
#[async_trait]
pub trait PanelApprovalPorts: Send + Sync {
    async fn resolve_approval(
        &self,
        pool: &PgPool,
        approval_id: Uuid,
        bot_id: Option<Uuid>,
        actor_user_id: &str,
        action: PanelApprovalAction,
    ) -> ApiResult<PanelApprovalDecisionResponse>;
}

/// Default database-backed implementation operating directly on `approval_requests`,
/// `outcome_contract_revisions`, and `outcome_decisions` (no extra tables).
pub struct DefaultPanelApprovalPorts;

#[async_trait]
impl PanelApprovalPorts for DefaultPanelApprovalPorts {
    async fn resolve_approval(
        &self,
        pool: &PgPool,
        approval_id: Uuid,
        bot_id: Option<Uuid>,
        actor_user_id: &str,
        action: PanelApprovalAction,
    ) -> ApiResult<PanelApprovalDecisionResponse> {
        let mut tx = pool.begin().await?;

        // 1. Check `approval_requests`
        if let Some(row) = sqlx::query(
            r#"
            SELECT id, kind, status, request_payload, expires_at, message_id
            FROM approval_requests
            WHERE id = $1
            FOR UPDATE
            "#,
        )
        .bind(approval_id)
        .fetch_optional(&mut *tx)
        .await?
        {
            let kind: String = row.try_get("kind")?;
            let status: String = row.try_get("status")?;
            let request_payload: Value = row.try_get("request_payload")?;
            let expires_at: Option<chrono::DateTime<Utc>> = row.try_get("expires_at")?;
            let message_id: Option<Uuid> = row.try_get("message_id")?;

            let target_status = match action {
                PanelApprovalAction::Approve => "approved",
                PanelApprovalAction::Reject => "denied",
            };

            // Already decided in same direction -> idempotent 200
            if status == target_status
                || (action == PanelApprovalAction::Approve && status == "consumed")
            {
                tx.commit().await?;
                return Ok(PanelApprovalDecisionResponse {
                    id: approval_id,
                    kind,
                    action: action.as_str().to_owned(),
                    status,
                    pending: false,
                    idempotent: true,
                });
            }

            // Allow owner revocation of an approved-but-unconsumed `bitwarden_read` approval
            let revoking_credential_approval = kind == "bitwarden_read"
                && status == "approved"
                && action == PanelApprovalAction::Reject;

            // Already decided in opposite direction -> 409 (except revoking unconsumed credential read)
            if matches!(status.as_str(), "approved" | "denied" | "consumed")
                && !revoking_credential_approval
            {
                tx.commit().await?;
                return Err(ApiError::conflict(
                    "approval_already_decided",
                    format!(
                        "Approval is already '{status}' and cannot be changed to '{target_status}'"
                    ),
                ));
            }

            // Expired check
            if status == "expired" || expires_at.is_some_and(|exp| exp <= Utc::now()) {
                sqlx::query(
                    "UPDATE approval_requests SET status = 'expired', read_lease_digest = NULL, updated_at = now() WHERE id = $1",
                )
                .bind(approval_id)
                .execute(&mut *tx)
                .await?;
                if let Some(msg_id) = message_id {
                    let _ = sqlx::query(
                        r#"
                        UPDATE channel_messages
                        SET metadata = jsonb_set(
                                COALESCE(metadata, '{}'::jsonb),
                                '{cardState}',
                                CASE
                                    WHEN COALESCE(metadata->>'type', '') = 'external-draft' THEN '"dismissed"'::jsonb
                                    ELSE '"rejected"'::jsonb
                                END,
                                true
                            ),
                            updated_at = now()
                        WHERE id = $1
                        "#,
                    )
                    .bind(msg_id)
                    .execute(&mut *tx)
                    .await;
                }
                tx.commit().await?;
                return Err(ApiError::conflict(
                    "approval_expired",
                    "Approval request has expired",
                ));
            }

            // Multi-option / interactive card requires completion in chat card
            let requires_card = request_payload
                .get("requiresChatCard")
                .and_then(Value::as_bool)
                .unwrap_or(false)
                || request_payload
                    .get("options")
                    .and_then(Value::as_array)
                    .is_some_and(|arr| arr.len() > 1);
            if requires_card && action == PanelApprovalAction::Approve {
                tx.commit().await?;
                return Err(ApiError::conflict(
                    "approval_requires_chat_card",
                    "This request requires interactive selection in the chat card",
                ));
            }

            let read_lease_digest =
                if kind == "bitwarden_read" && action == PanelApprovalAction::Approve {
                    Some(botseat_plugins::manifest::sha256_hex_bytes(
                        format!("{approval_id}:{actor_user_id}:{}", Uuid::new_v4()).as_bytes(),
                    ))
                } else {
                    None
                };

            sqlx::query(
                r#"
                UPDATE approval_requests
                SET status = $2,
                    read_lease_digest = CASE
                        WHEN $5 THEN NULL
                        ELSE COALESCE($3, read_lease_digest)
                    END,
                    decision_payload = $4,
                    decided_at = now(),
                    updated_at = now()
                WHERE id = $1
                "#,
            )
            .bind(approval_id)
            .bind(target_status)
            .bind(&read_lease_digest)
            .bind(json!({
                "action": action.as_str(),
                "decidedBy": actor_user_id,
                "source": "activity_panel",
                "revoked": revoking_credential_approval,
            }))
            .bind(revoking_credential_approval)
            .execute(&mut *tx)
            .await?;

            if let Some(msg_id) = message_id {
                let card_state = if action == PanelApprovalAction::Approve {
                    "\"approved\""
                } else {
                    "\"rejected\""
                };
                let _ = sqlx::query(
                    r#"
                    UPDATE channel_messages
                    SET metadata = jsonb_set(metadata, '{cardState}', $2::jsonb, true),
                        updated_at = now()
                    WHERE id = $1
                    "#,
                )
                .bind(msg_id)
                .bind(card_state)
                .execute(&mut *tx)
                .await;
            }

            tx.commit().await?;

            // Spec 004: rejecting wakes the bot idempotently with key `panel-reject:<approvalId>`
            if action == PanelApprovalAction::Reject
                && let Some(bid) = bot_id
            {
                let queue = JobQueueRepo::new(pool.clone());
                let mut job = EnqueueJob::new(
                    JobQueueName::BotWake,
                    json!({
                        "botId": bid,
                        "reason": "panel_approval_rejected",
                        "approvalId": approval_id,
                    }),
                );
                job.dedupe_key = Some(format!("panel-reject:{approval_id}"));
                let _ = queue.enqueue(&job).await;
            }

            return Ok(PanelApprovalDecisionResponse {
                id: approval_id,
                kind,
                action: action.as_str().to_owned(),
                status: target_status.to_owned(),
                pending: false,
                idempotent: false,
            });
        }

        // 2. Check `outcome_contract_revisions` (pending contract approvals — Spec 006 linkage)
        if let Some(row) = sqlx::query(
            r#"
            SELECT ocr.id, ocr.outcome_id, ocr.revision, ocr.status, o.owner_id
            FROM outcome_contract_revisions ocr
            INNER JOIN outcomes o ON o.id = ocr.outcome_id
            WHERE ocr.id = $1
            FOR UPDATE OF ocr
            "#,
        )
        .bind(approval_id)
        .fetch_optional(&mut *tx)
        .await?
        {
            let outcome_id: Uuid = row.try_get("outcome_id")?;
            let rev_num: i32 = row.try_get("revision")?;
            let status: String = row.try_get("status")?;
            let owner_id: String = row.try_get("owner_id")?;

            // Enforce independent Outcome acceptance ownership guard
            botseat_core::OwnershipGuard::check_outcome_acceptance(
                actor_user_id,
                &owner_id,
                false,
                false,
            )?;

            let target_status = match action {
                PanelApprovalAction::Approve => "approved",
                PanelApprovalAction::Reject => "closed",
            };
            if status == target_status {
                tx.commit().await?;
                return Ok(PanelApprovalDecisionResponse {
                    id: approval_id,
                    kind: "outcome_contract".to_owned(),
                    action: action.as_str().to_owned(),
                    status,
                    pending: false,
                    idempotent: true,
                });
            }
            if matches!(status.as_str(), "approved" | "closed" | "superseded") {
                tx.commit().await?;
                return Err(ApiError::conflict(
                    "approval_already_decided",
                    "Contract revision has already been decided",
                ));
            }

            botseat_db::OutcomeRepo::lock_outcome_in_tx(&mut tx, outcome_id).await?;
            if action == PanelApprovalAction::Approve {
                let _ = botseat_db::OutcomeRepo::approve_contract_revision_in_tx(
                    &mut tx,
                    outcome_id,
                    approval_id,
                    rev_num,
                    actor_user_id,
                )
                .await?;
            } else {
                sqlx::query(
                    "UPDATE outcome_contract_revisions SET status = 'closed' WHERE id = $1",
                )
                .bind(approval_id)
                .execute(&mut *tx)
                .await?;
            }
            let _ = botseat_db::OutcomeRepo::recompute_standard_outcome_status_in_tx(
                &mut tx,
                outcome_id,
                actor_user_id,
            )
            .await?;

            if action == PanelApprovalAction::Approve {
                botseat_db::OutcomeRepo::emit_outcome_event_in_tx(
                    &mut tx,
                    &botseat_db::OutcomeEventMeta {
                        internal_topic:
                            botseat_core::event_topics::OUTCOME_CONTRACT_REVISION_APPROVED,
                        outcome_id,
                        contract_revision: Some(rev_num),
                        work_item_id: None,
                        run_id: None,
                        actor_id: actor_user_id,
                        correlation_id: None,
                        idempotency_key: None,
                        payload: json!({
                            "revision": rev_num,
                            "revisionId": approval_id,
                            "source": "activity_panel",
                        }),
                    },
                )
                .await?;
            }

            tx.commit().await?;

            if action == PanelApprovalAction::Reject
                && let Some(bid) = bot_id
            {
                let queue = JobQueueRepo::new(pool.clone());
                let mut job = EnqueueJob::new(
                    JobQueueName::BotWake,
                    json!({
                        "botId": bid,
                        "reason": "panel_contract_rejected",
                        "approvalId": approval_id,
                    }),
                );
                job.dedupe_key = Some(format!("panel-reject:{approval_id}"));
                let _ = queue.enqueue(&job).await;
            }

            return Ok(PanelApprovalDecisionResponse {
                id: approval_id,
                kind: "outcome_contract".to_owned(),
                action: action.as_str().to_owned(),
                status: target_status.to_owned(),
                pending: false,
                idempotent: false,
            });
        }

        tx.commit().await?;
        Err(ApiError::not_found(
            "approval_not_found",
            "Approval item not found",
        ))
    }
}
