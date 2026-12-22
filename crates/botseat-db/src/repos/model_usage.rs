//! Repository for `model_usage_records`: idempotent metering, `unknown -> known` delayed upgrade,
//! personal 4-dimensional conserved aggregation (`FP-066`), and enterprise Hub reporting batch queue.

use std::collections::BTreeMap;

use botseat_core::enums::{AccountingStatus, SpaceType};
use botseat_core::model_governance::{
    PersonalTokenUsageDetailsView, PersonalUsageBotRow, PersonalUsageModelRow,
    PersonalUsagePeriodBucket, PersonalUsageSummary, PersonalUsageSummaryStatus,
    PersonalUsageTaskTypeRow, UsageClassificationInput, UsagePeriod, UsageTaskType,
    classify_usage_task_type, validate_tz_offset_minutes,
};
use botseat_core::models::ModelUsageRecord;
use chrono::{
    DateTime, Datelike, Duration, FixedOffset, NaiveDate, NaiveDateTime, TimeZone, Timelike, Utc,
};
use serde::{Deserialize, Serialize};
use sqlx::{PgPool, Row};
use uuid::Uuid;

use crate::error::DbError;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PersonalUsageSummaryView {
    pub space_mode: String,
    pub space_id: String,
    pub status: PersonalUsageSummaryStatus,
    pub invocation_count: i64,
    pub known_invocation_count: i64,
    pub unknown_invocation_count: i64,
    pub total_tokens: Option<i64>,
    pub input_tokens: Option<i64>,
    pub output_tokens: Option<i64>,
    pub window_label: String,
    pub updated_at: Option<DateTime<Utc>>,
}

#[derive(Debug, Clone)]
pub struct ModelUsageRepo {
    pool: PgPool,
}

impl ModelUsageRepo {
    pub fn new(pool: PgPool) -> Self {
        Self { pool }
    }

    /// Idempotently record a model invocation by `invocation_id`.
    ///
    /// Invariants (`FP-066`):
    /// - When `accounting_status != Known`, token columns are strictly stored as `NULL` (never forged as `0`).
    /// - Replaying the same `invocation_id` does NOT double count.
    /// - A delayed `Known` report upgrades an existing `Unknown` row and resets `reported_to_hub_at = NULL`.
    pub async fn record_usage_idempotent(&self, rec: &ModelUsageRecord) -> Result<bool, DbError> {
        let (in_tok, out_tok, cache_r, cache_w, reas_tok) =
            if rec.accounting_status == AccountingStatus::Known {
                (
                    rec.input_tokens,
                    rec.output_tokens,
                    rec.cache_read_tokens,
                    rec.cache_write_tokens,
                    rec.reasoning_tokens,
                )
            } else {
                (None, None, None, None, None)
            };

        let runtime_engine = if rec.runtime_engine.trim().is_empty() {
            "native"
        } else {
            rec.runtime_engine.as_str()
        };

        let res = sqlx::query(
            r#"
            INSERT INTO model_usage_records (
                id, invocation_id, space_mode, space_id, owner_user_id, bot_id, ownership_epoch,
                run_id, subagent_id, capability, task_kind, runtime_engine, adapter_id,
                provider_id, model_id, accounting_status, input_tokens, output_tokens,
                cache_read_tokens, cache_write_tokens, reasoning_tokens, cost_micros,
                reported_to_hub_at, created_at
            )
            VALUES (
                $1, $2, $3, $4, $5, $6, $7,
                $8, $9, $10, $11, $12, $13,
                $14, $15, $16, $17, $18,
                $19, $20, $21, $22,
                $23, $24
            )
            ON CONFLICT (invocation_id) DO UPDATE SET
                accounting_status = EXCLUDED.accounting_status,
                input_tokens = EXCLUDED.input_tokens,
                output_tokens = EXCLUDED.output_tokens,
                cache_read_tokens = EXCLUDED.cache_read_tokens,
                cache_write_tokens = EXCLUDED.cache_write_tokens,
                reasoning_tokens = EXCLUDED.reasoning_tokens,
                cost_micros = COALESCE(EXCLUDED.cost_micros, model_usage_records.cost_micros),
                provider_id = CASE
                    WHEN model_usage_records.provider_id = '' THEN EXCLUDED.provider_id
                    ELSE model_usage_records.provider_id
                END,
                model_id = CASE
                    WHEN model_usage_records.model_id = '' THEN EXCLUDED.model_id
                    ELSE model_usage_records.model_id
                END,
                reported_to_hub_at = NULL
            WHERE model_usage_records.accounting_status = 'unknown'
              AND EXCLUDED.accounting_status = 'known'
            "#,
        )
        .bind(rec.id)
        .bind(&rec.invocation_id)
        .bind(rec.space_mode.as_str())
        .bind(&rec.space_id)
        .bind(&rec.owner_user_id)
        .bind(rec.bot_id)
        .bind(rec.ownership_epoch)
        .bind(rec.run_id)
        .bind(rec.subagent_id)
        .bind(&rec.capability)
        .bind(&rec.task_kind)
        .bind(runtime_engine)
        .bind(&rec.adapter_id)
        .bind(&rec.provider_id)
        .bind(&rec.model_id)
        .bind(rec.accounting_status.as_str())
        .bind(in_tok)
        .bind(out_tok)
        .bind(cache_r)
        .bind(cache_w)
        .bind(reas_tok)
        .bind(rec.cost_micros)
        .bind(rec.reported_to_hub_at)
        .bind(rec.created_at)
        .execute(&self.pool)
        .await?;

        Ok(res.rows_affected() > 0)
    }

    /// Query personal 4-dimensional conserved token usage details (`GET /api/v0/workspace/token-usage/details`).
    pub async fn query_personal_usage_details(
        &self,
        space_id: &str,
        period: UsagePeriod,
        tz_offset_minutes: i32,
        now_utc: DateTime<Utc>,
    ) -> Result<PersonalTokenUsageDetailsView, DbError> {
        let tz_min = validate_tz_offset_minutes(tz_offset_minutes)?;
        let tz = FixedOffset::east_opt(tz_min * 60).ok_or_else(|| {
            DbError::Core(botseat_core::CoreError::validation(
                "invalid_usage_timezone",
                "Invalid timezone offset",
            ))
        })?;
        let now_local = now_utc.with_timezone(&tz);

        let start_utc: Option<DateTime<Utc>> = match period {
            UsagePeriod::Today => {
                let d = now_local.date_naive();
                Some(local_midnight_utc(&tz, d))
            }
            UsagePeriod::Last7Days => {
                let d = now_local.date_naive() - Duration::days(6);
                Some(local_midnight_utc(&tz, d))
            }
            UsagePeriod::Last30Days => {
                let d = now_local.date_naive() - Duration::days(29);
                Some(local_midnight_utc(&tz, d))
            }
            UsagePeriod::CurrentMonth => {
                let d = NaiveDate::from_ymd_opt(now_local.year(), now_local.month(), 1)
                    .unwrap_or_else(|| now_local.date_naive());
                Some(local_midnight_utc(&tz, d))
            }
            UsagePeriod::All => None,
        };

        let trunc_unit = match period {
            UsagePeriod::Today => "hour",
            UsagePeriod::Last7Days | UsagePeriod::Last30Days | UsagePeriod::CurrentMonth => "day",
            UsagePeriod::All => "month",
        };

        // Single-table pre-aggregation in PostgreSQL using `date_trunc` (deferring the 3 LEFT JOINs
        // and BTRIM/COALESCE backfill until after 100k+ rows collapse into compact dimension tuples),
        // then folding into all 4 conserved dimensions in Rust in sub-millisecond time.
        let agg_rows = sqlx::query(
            r#"
            WITH raw_agg AS (
                SELECT
                    date_trunc($5, (m.created_at AT TIME ZONE 'UTC') + ($4::int * interval '1 minute')) AS bucket_local,
                    m.provider_id,
                    m.model_id,
                    m.bot_id,
                    m.subagent_id,
                    m.run_id,
                    m.task_kind,
                    m.capability,
                    COUNT(*)::bigint AS inv_cnt,
                    COUNT(*) FILTER (WHERE m.accounting_status = 'known')::bigint AS known_cnt,
                    COUNT(*) FILTER (WHERE m.accounting_status = 'unknown')::bigint AS unknown_cnt,
                    COALESCE(SUM(m.input_tokens) FILTER (WHERE m.accounting_status = 'known'), 0)::bigint AS sum_in,
                    COALESCE(SUM(m.output_tokens) FILTER (WHERE m.accounting_status = 'known'), 0)::bigint AS sum_out,
                    COALESCE(SUM(m.cache_read_tokens) FILTER (WHERE m.accounting_status = 'known'), 0)::bigint AS sum_cr,
                    COALESCE(SUM(m.cache_write_tokens) FILTER (WHERE m.accounting_status = 'known'), 0)::bigint AS sum_cw,
                    COALESCE(SUM(m.reasoning_tokens) FILTER (WHERE m.accounting_status = 'known'), 0)::bigint AS sum_rs,
                    MIN(m.created_at) AS min_created_at
                FROM model_usage_records m
                WHERE m.space_mode = 'personal'
                  AND m.space_id = $1
                  AND ($2::timestamptz IS NULL OR m.created_at >= $2)
                  AND m.created_at <= $3
                GROUP BY 1, 2, 3, 4, 5, 6, 7, 8
            )
            SELECT
                a.bucket_local,
                COALESCE(NULLIF(BTRIM(a.provider_id), ''), NULLIF(BTRIM(r.inference_provider), ''), 'unknown') AS eff_provider,
                COALESCE(NULLIF(BTRIM(a.model_id), ''), NULLIF(BTRIM(r.inference_model), ''), 'unknown') AS eff_model,
                COALESCE(sa.parent_bot_id, a.bot_id, r.bot_id) AS eff_bot_id,
                b.name AS eff_bot_name,
                a.task_kind,
                a.capability,
                r.origin AS run_origin,
                (a.bot_id IS NOT NULL OR r.bot_id IS NOT NULL) AS has_bot,
                a.inv_cnt,
                a.known_cnt,
                a.unknown_cnt,
                a.sum_in,
                a.sum_out,
                a.sum_cr,
                a.sum_cw,
                a.sum_rs,
                a.min_created_at
            FROM raw_agg a
            LEFT JOIN subagents sa ON sa.id = a.subagent_id
            LEFT JOIN runs r ON r.id = a.run_id
            LEFT JOIN bots b ON b.id = COALESCE(sa.parent_bot_id, a.bot_id, r.bot_id)
            "#,
        )
        .bind(space_id)
        .bind(start_utc)
        .bind(now_utc)
        .bind(tz_min)
        .bind(trunc_unit)
        .fetch_all(&self.pool)
        .await?;

        let mut summary_acc = DimAccumulator::default();
        let mut total_cache_read = 0_i64;
        let mut total_cache_write = 0_i64;
        let mut total_reasoning = 0_i64;
        let mut first_row_utc: Option<DateTime<Utc>> = None;

        let mut period_buckets: BTreeMap<String, DimAccumulator> = BTreeMap::new();
        let mut model_map: BTreeMap<(String, String), DimAccumulator> = BTreeMap::new();
        let mut bot_map: BTreeMap<String, (String, bool, DimAccumulator)> = BTreeMap::new();
        let mut task_map: BTreeMap<UsageTaskType, DimAccumulator> = BTreeMap::new();
        for tt in UsageTaskType::FIXED_ORDER {
            task_map.insert(tt, DimAccumulator::default());
        }

        for row in &agg_rows {
            let bucket_local: NaiveDateTime = row.try_get("bucket_local")?;
            let provider_id: String = row.try_get("eff_provider")?;
            let model_id: String = row.try_get("eff_model")?;
            let eff_bot_id: Option<Uuid> = row.try_get("eff_bot_id")?;
            let eff_bot_name: Option<String> = row.try_get("eff_bot_name")?;
            let raw_task_kind: String = row.try_get("task_kind")?;
            let capability: String = row.try_get("capability")?;
            let run_origin: Option<String> = row.try_get("run_origin")?;
            let has_bot: bool = row.try_get("has_bot")?;

            let inv_cnt: i64 = row.try_get("inv_cnt")?;
            let known_cnt: i64 = row.try_get("known_cnt")?;
            let unknown_cnt: i64 = row.try_get("unknown_cnt")?;
            let sum_in: i64 = row.try_get("sum_in")?;
            let sum_out: i64 = row.try_get("sum_out")?;
            let sum_tot = sum_in + sum_out;
            let sum_cr: i64 = row.try_get("sum_cr")?;
            let sum_cw: i64 = row.try_get("sum_cw")?;
            let sum_rs: i64 = row.try_get("sum_rs")?;
            let row_min_created: Option<DateTime<Utc>> = row.try_get("min_created_at")?;

            if let Some(mc) = row_min_created
                && first_row_utc.is_none_or(|cur| mc < cur)
            {
                first_row_utc = Some(mc);
            }

            summary_acc.merge(inv_cnt, known_cnt, unknown_cnt, sum_in, sum_out, sum_tot);
            total_cache_read += sum_cr;
            total_cache_write += sum_cw;
            total_reasoning += sum_rs;

            let bucket_key = match period {
                UsagePeriod::Today => format!(
                    "{:04}-{:02}-{:02}T{:02}:00",
                    bucket_local.year(),
                    bucket_local.month(),
                    bucket_local.day(),
                    bucket_local.hour()
                ),
                UsagePeriod::Last7Days | UsagePeriod::Last30Days | UsagePeriod::CurrentMonth => {
                    format!(
                        "{:04}-{:02}-{:02}",
                        bucket_local.year(),
                        bucket_local.month(),
                        bucket_local.day()
                    )
                }
                UsagePeriod::All => {
                    format!("{:04}-{:02}", bucket_local.year(), bucket_local.month())
                }
            };
            period_buckets.entry(bucket_key).or_default().merge(
                inv_cnt,
                known_cnt,
                unknown_cnt,
                sum_in,
                sum_out,
                sum_tot,
            );

            model_map.entry((provider_id, model_id)).or_default().merge(
                inv_cnt,
                known_cnt,
                unknown_cnt,
                sum_in,
                sum_out,
                sum_tot,
            );

            let (bot_key, bot_label, bot_deleted) = match eff_bot_id {
                Some(bid) => match eff_bot_name {
                    Some(name) => (bid.to_string(), name, false),
                    None => (bid.to_string(), "Deleted Bot".to_owned(), true),
                },
                None => ("__system__".to_owned(), "System".to_owned(), false),
            };
            bot_map
                .entry(bot_key)
                .or_insert_with(|| (bot_label, bot_deleted, DimAccumulator::default()))
                .2
                .merge(inv_cnt, known_cnt, unknown_cnt, sum_in, sum_out, sum_tot);

            let task_type = UsageTaskType::parse_opt(&raw_task_kind).unwrap_or_else(|| {
                classify_usage_task_type(&UsageClassificationInput {
                    capability: &capability,
                    run_origin: run_origin.as_deref(),
                    has_routine_origin: false,
                    used_cloud_computer_tool: false,
                    has_chat_channel_or_bot: has_bot,
                })
            });
            task_map.entry(task_type).or_default().merge(
                inv_cnt,
                known_cnt,
                unknown_cnt,
                sum_in,
                sum_out,
                sum_tot,
            );
        }

        // Seed any empty time buckets so bounded windows & `all` always have contiguous buckets
        seed_time_buckets(&mut period_buckets, period, now_local, first_row_utc, &tz);

        let status = PersonalUsageSummaryStatus::from_counts(
            summary_acc.invocations,
            summary_acc.known,
            summary_acc.unknown,
        );
        let summary_has_tokens = matches!(
            status,
            PersonalUsageSummaryStatus::Ready | PersonalUsageSummaryStatus::Partial
        );

        let summary = PersonalUsageSummary {
            status,
            invocation_count: summary_acc.invocations,
            known_invocation_count: summary_acc.known,
            unknown_invocation_count: summary_acc.unknown,
            total_tokens: summary_has_tokens.then_some(summary_acc.total_tokens),
            input_tokens: summary_has_tokens.then_some(summary_acc.input_tokens),
            output_tokens: summary_has_tokens.then_some(summary_acc.output_tokens),
            cache_read_tokens: summary_has_tokens.then_some(total_cache_read),
            cache_write_tokens: summary_has_tokens.then_some(total_cache_write),
            reasoning_tokens: summary_has_tokens.then_some(total_reasoning),
        };

        let by_period = period_buckets
            .into_iter()
            .map(|(bucket, acc)| PersonalUsagePeriodBucket {
                bucket,
                invocation_count: acc.invocations,
                known_invocation_count: acc.known,
                unknown_invocation_count: acc.unknown,
                total_tokens: (acc.known > 0).then_some(acc.total_tokens),
                input_tokens: (acc.known > 0).then_some(acc.input_tokens),
                output_tokens: (acc.known > 0).then_some(acc.output_tokens),
            })
            .collect();

        let mut by_model: Vec<PersonalUsageModelRow> = model_map
            .into_iter()
            .map(|((provider_id, model_id), acc)| PersonalUsageModelRow {
                provider_id,
                model_id,
                invocation_count: acc.invocations,
                known_invocation_count: acc.known,
                unknown_invocation_count: acc.unknown,
                total_tokens: (acc.known > 0).then_some(acc.total_tokens),
                input_tokens: (acc.known > 0).then_some(acc.input_tokens),
                output_tokens: (acc.known > 0).then_some(acc.output_tokens),
            })
            .collect();
        by_model.sort_by(|a, b| {
            b.total_tokens
                .unwrap_or(-1)
                .cmp(&a.total_tokens.unwrap_or(-1))
                .then_with(|| a.provider_id.cmp(&b.provider_id))
                .then_with(|| a.model_id.cmp(&b.model_id))
        });

        let mut by_bot: Vec<PersonalUsageBotRow> = bot_map
            .into_iter()
            .map(|(bot_id, (bot_name, deleted, acc))| PersonalUsageBotRow {
                bot_id,
                bot_name,
                deleted,
                invocation_count: acc.invocations,
                known_invocation_count: acc.known,
                unknown_invocation_count: acc.unknown,
                total_tokens: (acc.known > 0).then_some(acc.total_tokens),
                input_tokens: (acc.known > 0).then_some(acc.input_tokens),
                output_tokens: (acc.known > 0).then_some(acc.output_tokens),
            })
            .collect();
        by_bot.sort_by(|a, b| {
            b.total_tokens
                .unwrap_or(-1)
                .cmp(&a.total_tokens.unwrap_or(-1))
                .then_with(|| a.bot_id.cmp(&b.bot_id))
        });

        let by_task_type = UsageTaskType::FIXED_ORDER
            .into_iter()
            .map(|task_type| {
                let acc = task_map.remove(&task_type).unwrap_or_default();
                PersonalUsageTaskTypeRow {
                    task_type,
                    invocation_count: acc.invocations,
                    known_invocation_count: acc.known,
                    unknown_invocation_count: acc.unknown,
                    total_tokens: (acc.known > 0).then_some(acc.total_tokens),
                    input_tokens: (acc.known > 0).then_some(acc.input_tokens),
                    output_tokens: (acc.known > 0).then_some(acc.output_tokens),
                }
            })
            .collect();

        Ok(PersonalTokenUsageDetailsView {
            space_mode: "personal".to_owned(),
            period,
            granularity: period.bucket_granularity().to_owned(),
            tz_offset_minutes: tz_min,
            summary,
            by_period,
            by_model,
            by_bot,
            by_task_type,
        })
    }

    pub async fn query_personal_usage_summary(
        &self,
        space_id: &str,
        window_label: &str,
        now_utc: DateTime<Utc>,
    ) -> Result<PersonalUsageSummaryView, DbError> {
        let period = UsagePeriod::parse(Some(window_label)).unwrap_or(UsagePeriod::Last30Days);
        let details = self
            .query_personal_usage_details(space_id, period, 0, now_utc)
            .await?;
        Ok(PersonalUsageSummaryView {
            space_mode: "personal".to_owned(),
            space_id: space_id.to_owned(),
            status: details.summary.status,
            invocation_count: details.summary.invocation_count,
            known_invocation_count: details.summary.known_invocation_count,
            unknown_invocation_count: details.summary.unknown_invocation_count,
            total_tokens: details.summary.total_tokens,
            input_tokens: details.summary.input_tokens,
            output_tokens: details.summary.output_tokens,
            window_label: period.as_str().to_owned(),
            updated_at: Some(now_utc),
        })
    }

    /// List enterprise usage records not yet reported to Hub (`reported_to_hub_at IS NULL`).
    pub async fn list_unreported_enterprise_usage(
        &self,
        limit: i64,
    ) -> Result<Vec<ModelUsageRecord>, DbError> {
        let rows = sqlx::query(
            r#"
            SELECT id, invocation_id, space_mode, space_id, owner_user_id, bot_id, ownership_epoch,
                   run_id, subagent_id, capability, task_kind, runtime_engine, adapter_id,
                   provider_id, model_id, accounting_status, input_tokens, output_tokens,
                   cache_read_tokens, cache_write_tokens, reasoning_tokens, cost_micros,
                   reported_to_hub_at, created_at
            FROM model_usage_records
            WHERE space_mode = 'enterprise'
              AND reported_to_hub_at IS NULL
            ORDER BY created_at ASC
            LIMIT $1
            "#,
        )
        .bind(limit.clamp(1, 500))
        .fetch_all(&self.pool)
        .await?;

        rows.iter()
            .map(|r| -> Result<ModelUsageRecord, DbError> {
                Ok(ModelUsageRecord {
                    id: r.try_get("id")?,
                    invocation_id: r.try_get("invocation_id")?,
                    space_mode: r.try_get::<String, _>("space_mode")?.parse()?,
                    space_id: r.try_get("space_id")?,
                    owner_user_id: r.try_get("owner_user_id")?,
                    bot_id: r.try_get("bot_id")?,
                    ownership_epoch: r.try_get("ownership_epoch")?,
                    run_id: r.try_get("run_id")?,
                    subagent_id: r.try_get("subagent_id")?,
                    capability: r.try_get("capability")?,
                    task_kind: r.try_get("task_kind")?,
                    runtime_engine: r.try_get("runtime_engine")?,
                    adapter_id: r.try_get("adapter_id")?,
                    provider_id: r.try_get("provider_id")?,
                    model_id: r.try_get("model_id")?,
                    accounting_status: r.try_get::<String, _>("accounting_status")?.parse()?,
                    input_tokens: r.try_get("input_tokens")?,
                    output_tokens: r.try_get("output_tokens")?,
                    cache_read_tokens: r.try_get("cache_read_tokens")?,
                    cache_write_tokens: r.try_get("cache_write_tokens")?,
                    reasoning_tokens: r.try_get("reasoning_tokens")?,
                    cost_micros: r.try_get("cost_micros")?,
                    reported_to_hub_at: r.try_get("reported_to_hub_at")?,
                    created_at: r.try_get("created_at")?,
                })
            })
            .collect()
    }

    pub async fn mark_reported_to_hub(&self, invocation_ids: &[String]) -> Result<u64, DbError> {
        if invocation_ids.is_empty() {
            return Ok(0);
        }
        let res = sqlx::query(
            r#"
            UPDATE model_usage_records
            SET reported_to_hub_at = now()
            WHERE invocation_id = ANY($1)
            "#,
        )
        .bind(invocation_ids)
        .execute(&self.pool)
        .await?;
        Ok(res.rows_affected())
    }

    pub async fn get_by_invocation_id(
        &self,
        invocation_id: &str,
    ) -> Result<Option<ModelUsageRecord>, DbError> {
        let row = sqlx::query(
            r#"
            SELECT id, invocation_id, space_mode, space_id, owner_user_id, bot_id, ownership_epoch,
                   run_id, subagent_id, capability, task_kind, runtime_engine, adapter_id,
                   provider_id, model_id, accounting_status, input_tokens, output_tokens,
                   cache_read_tokens, cache_write_tokens, reasoning_tokens, cost_micros,
                   reported_to_hub_at, created_at
            FROM model_usage_records
            WHERE invocation_id = $1
            "#,
        )
        .bind(invocation_id)
        .fetch_optional(&self.pool)
        .await?;

        row.map(|r| -> Result<ModelUsageRecord, DbError> {
            Ok(ModelUsageRecord {
                id: r.try_get("id")?,
                invocation_id: r.try_get("invocation_id")?,
                space_mode: r.try_get::<String, _>("space_mode")?.parse()?,
                space_id: r.try_get("space_id")?,
                owner_user_id: r.try_get("owner_user_id")?,
                bot_id: r.try_get("bot_id")?,
                ownership_epoch: r.try_get("ownership_epoch")?,
                run_id: r.try_get("run_id")?,
                subagent_id: r.try_get("subagent_id")?,
                capability: r.try_get("capability")?,
                task_kind: r.try_get("task_kind")?,
                runtime_engine: r.try_get("runtime_engine")?,
                adapter_id: r.try_get("adapter_id")?,
                provider_id: r.try_get("provider_id")?,
                model_id: r.try_get("model_id")?,
                accounting_status: r.try_get::<String, _>("accounting_status")?.parse()?,
                input_tokens: r.try_get("input_tokens")?,
                output_tokens: r.try_get("output_tokens")?,
                cache_read_tokens: r.try_get("cache_read_tokens")?,
                cache_write_tokens: r.try_get("cache_write_tokens")?,
                reasoning_tokens: r.try_get("reasoning_tokens")?,
                cost_micros: r.try_get("cost_micros")?,
                reported_to_hub_at: r.try_get("reported_to_hub_at")?,
                created_at: r.try_get("created_at")?,
            })
        })
        .transpose()
    }
}

#[derive(Debug, Default, Clone)]
struct DimAccumulator {
    invocations: i64,
    known: i64,
    unknown: i64,
    input_tokens: i64,
    output_tokens: i64,
    total_tokens: i64,
}

impl DimAccumulator {
    fn merge(
        &mut self,
        invocations: i64,
        known: i64,
        unknown: i64,
        input_tokens: i64,
        output_tokens: i64,
        total_tokens: i64,
    ) {
        self.invocations += invocations;
        self.known += known;
        self.unknown += unknown;
        self.input_tokens += input_tokens;
        self.output_tokens += output_tokens;
        self.total_tokens += total_tokens;
    }
}

fn local_midnight_utc(tz: &FixedOffset, date: NaiveDate) -> DateTime<Utc> {
    let naive = date.and_hms_opt(0, 0, 0).expect("valid midnight");
    tz.from_local_datetime(&naive)
        .single()
        .expect("fixed offset is unambiguous")
        .with_timezone(&Utc)
}

fn seed_time_buckets(
    map: &mut BTreeMap<String, DimAccumulator>,
    period: UsagePeriod,
    now_local: DateTime<FixedOffset>,
    first_row_utc: Option<DateTime<Utc>>,
    tz: &FixedOffset,
) {
    match period {
        UsagePeriod::Today => {
            let d = now_local.date_naive();
            for h in 0..24 {
                let key = format!(
                    "{:04}-{:02}-{:02}T{:02}:00",
                    d.year(),
                    d.month(),
                    d.day(),
                    h
                );
                map.entry(key).or_default();
            }
        }
        UsagePeriod::Last7Days => {
            let today = now_local.date_naive();
            for offset in (0..7).rev() {
                let d = today - Duration::days(offset);
                let key = format!("{:04}-{:02}-{:02}", d.year(), d.month(), d.day());
                map.entry(key).or_default();
            }
        }
        UsagePeriod::Last30Days => {
            let today = now_local.date_naive();
            for offset in (0..30).rev() {
                let d = today - Duration::days(offset);
                let key = format!("{:04}-{:02}-{:02}", d.year(), d.month(), d.day());
                map.entry(key).or_default();
            }
        }
        UsagePeriod::CurrentMonth => {
            let today = now_local.date_naive();
            for day in 1..=today.day() {
                let key = format!("{:04}-{:02}-{:02}", today.year(), today.month(), day);
                map.entry(key).or_default();
            }
        }
        UsagePeriod::All => {
            if let Some(first_utc) = first_row_utc {
                let first_local = first_utc.with_timezone(tz);
                let mut y = first_local.year();
                let mut m = first_local.month();
                let end_y = now_local.year();
                let end_m = now_local.month();
                while (y, m) <= (end_y, end_m) {
                    map.entry(format!("{y:04}-{m:02}")).or_default();
                    if m == 12 {
                        y += 1;
                        m = 1;
                    } else {
                        m += 1;
                    }
                }
            }
        }
    }
}

#[allow(dead_code)]
fn _assert_space_type(_: SpaceType) {}
