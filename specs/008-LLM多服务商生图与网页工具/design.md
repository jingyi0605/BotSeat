# 设计文档 - LLM 多服务商网关、生图、网页工具与用量统计

状态：Ready for Review（2026-12-22 架构增量修订）

> **2026-12-22 架构修订变更记录**
> 1. **职责边界收归 `worker`**：`ModelExecutionGateway`、`AuthSessionMgr + AccountPool`、`ImageGenerationService`、`WebTools` 全部从 `computer` 迁回 `worker`（`botseat-daemon` + `botseat-messaging`）；生图落盘通过 `Spec 007` `SandboxDriver`（有沙箱时写入工作区，无沙箱时直接落 `assets` 表并返回交付附件）；`Spec 009` 级联语音在 `worker` 进程内直调 `LlmGateway`。
> 2. **方案 B1：`LlmGateway` Trait + 按需 `pi-model-bridge`**：`botseat-messaging` 定义纯 Rust `LlmGateway` Trait，提供两个实现——`PureRustGateway`（用于企业 Hub 统一网关与轻量直连）和 `PiBridgeGateway`（经本地 Unix Socket `/run/botseat/pi-bridge.sock` 单向调用约 300 行 TS 封装的 MIT `pi-ai`，承接四大协议流式适配、跨模型 Thinking Signature/消息重写、ChatGPT/Claude/Google 订阅 OAuth 与百款模型目录；个人模式按需懒启动、空闲自动回收，企业模式 0 进程不启）。
> 3. **删除旧 Hub 过渡兼容**：移除 `OUTCOMEGO_*` / `x-outcomego-*` 兼容头与 `native → pi` 上报映射。

## 1. 概述

### 1.1 目标

- 在纯 Rust Workspace 中以零外部 JS 运行时依赖构建统一的 **LLM 多服务商网关、生图改图、网页搜索抓取、离线语音转写与多维用量计量体系**，全面承接 `FP-060` ～ `FP-066`；
- 严格基于 `Spec 002` 锁定的 PG17 物理表（`inference_providers`、`system_settings`、`model_usage_records`、`assets`）设计数据结构与索引，不引入零散历史配置表；
- 将企业空间模型治理红线（禁用自定义模型、全链路走 Hub 统一网关、Fail-Closed 绝不回退、8 字段白名单只读 Token 用量）收口到 `botseat-core` 纯守卫与双侧拦截层（`botseat-server` + `botseat-computer`），杜绝任何旁路调用。

### 1.2 覆盖需求

- `requirements.md` 需求 1（`FP-060`）：四大 LLM 协议原生流式适配与精准错误分流
- `requirements.md` 需求 2（`FP-061`）：38 声明式服务商预设与自定义服务商全生命周期管理
- `requirements.md` 需求 3（`FP-062`）：多服务商 OAuth 订阅认证与个人空间多账号池
- `requirements.md` 需求 4（`FP-063`）：网页搜索与网页抓取多提供商调度与防 SSRF 保护
- `requirements.md` 需求 5（`FP-064`）：机器人生图、改图与垫图安全限制
- `requirements.md` 需求 6（`FP-065`）：离线语音备忘录转写与凭据安全
- `requirements.md` 需求 7（`FP-066`）：个人空间多维度模型 Token 用量统计
- `requirements.md` 需求 8：企业空间模型治理红线与 Fail-Closed 隔离
- `requirements.md` 非功能需求 1 ～ 3（性能与资源边界、安全性与可靠性、可维护性与可观测性）

### 1.3 技术约束

- **语言与运行时**：Rust（Edition 2024，MSRV `1.86+`）、`tokio`、`axum`、`reqwest`（`rustls-tls` + 自定义 DNS 解析 IP 绑定）、`sqlx`（PostgreSQL 17）、`aes-gcm` + `hkdf`（统一遵循 [Spec 002/docs/schema-and-migration.md](../002-核心领域模型与PG17数据库基座/docs/schema-and-migration.md) §三 的 `BOTSEAT_AUTH_SECRET` HKDF-SHA256 密钥派生与换密钥重加密规范）、`p256` + `base64`（RFC 9449 DPoP ECDSA P-256 签名）、`sha2`、`uuid`（UUID v7）。
- **网页抓取解析**：纯 Rust HTTP 客户端（禁止自动重定向，逐跳 DNS 校验公网单播 IP 并用 `resolve_to_addrs` 固定连接目标 IP）、`flate2`/`brotli` 解压、`scraper`/`readability` 类 HTML 清洗与 Markdown 渲染（超 50,000 元素自动降级纯文本）、PDF 提取沿用低权子进程 `pdftotext`（超时 30 s、输出上限 20 MiB）。
- **语音容器解码**：共享语音管线调用受限 `ffmpeg` 子进程（强制 `-protocol_whitelist pipe` 或 M4A 的 `cache,pipe`、`-format_whitelist` 白名单、16 kHz 单声道 s16le PCM、30 s 超时）。
- **双容器职责边界（2026-12-22 修订）**：
  - `worker` 容器（`botseat-server` + `botseat-worker` + `botseat-db` + `botseat-messaging` + 按需懒启动 `pi-model-bridge`）：统一持有 PG17 存储（`inference_providers`、`system_settings`、`model_usage_records`、`assets`）、公开 `/api/v0/*` 接口、**`ModelExecutionGateway`（四大 LLM 协议流式推理、个人多账号池切槽、OAuth/DPoP 登录会话）**、**`ImageGenerationService`（`GenerateImage`）**、**`WebTools`（7 搜索 + 5 抓取 + Builtin 防 SSRF）**、离线语音转写服务、企业 Hub 授权/上报客户端、个人四维用量聚合与企业守卫，并向 `Spec 009` 级联语音提供进程内直调接口及向沙箱 ACP 提供 `/api/internal/acp-model-proxy/*`；
  - `computer` / 云沙箱（可选，`BOTSEAT_SANDBOX_PROVIDER=none` 时零容器）：不再持有任何 LLM API Key、OAuth 凭据或推理网关，仅作为纯粹的沙箱执行面接收来自 `worker` 的文件/命令/浏览器/控屏原语调用。
- **双仓边界**：BotSeat Hub 由独立仓库维护；本 Spec 仅实现员工实例侧与新代 BotSeat Hub 的单前缀公开 HTTP 协议对接（统一 `BOTSEAT_*` / `x-botseat-*`，2026-12-22 移除旧 `OUTCOMEGO_*` 兼容）。

## 2. 架构

### 2.1 系统结构

```mermaid
flowchart TD
    Clients["Clients (Desktop / Web / Mobile / CLI)"]

    subgraph Worker["容器 1：worker (botseat-server + botseat-worker + botseat-db)"]
        Guard["WorkspaceModelGuard\n企业空间 403 守卫 + 视图脱敏"]
        SettingsApi["Server Settings & Providers API\n/api/v0/{inference-providers,server-settings/*}"]
        TranscribeSvc["TranscriptionService\nOpenAI / Deepgram / Compatible / FFmpeg"]
        WebCfgSvc["WebProviderSettingsService\n7搜索+5抓取配置 + PG咨询锁原子游标"]
        UsageSvc["UsageMeterService\n幂等入账 + 个人四维聚合 + 8字段白名单"]
        HubClient["HubModelClient (仅企业模式)\n授权 / 网关转发 / 批量上报 / 只读用量"]
        PG[("PostgreSQL 17\ninference_providers\nsystem_settings\nmodel_usage_records\nassets")]
    end

    subgraph Computer["容器 2：computer (botseat-computer + botseat-messaging)"]
        ExecGw["ModelExecutionGateway\n个人走 AccountPool / 企业走 Hub 租约"]
        LlmAdapters["4 大 LLM 流式适配器\nOpenAI Chat / Responses\nAnthropic / Gemini+Interactions"]
        AuthPool["AuthSessionMgr + AccountPool\nOAuth/DPoP 登录 + 多账号冷却切槽"]
        ImgSvc["ImageGenerationService & GenerateImage\nOpenAI / OpenRouter / Codex + 垫图流式校验"]
        WebTools["WebTools (Search + Fetch)\n7搜索 / 5抓取 + Builtin防SSRF"]
    end

    Hub["BotSeat Hub\n/api/v1/models/* & /api/v1/me/token-usage"]
    Upstream["外部 LLM / 生图 / 搜索抓取 / 转写提供商"]

    Clients --> Guard --> SettingsApi & TranscribeSvc & UsageSvc
    SettingsApi --> WebCfgSvc
    SettingsApi & TranscribeSvc & WebCfgSvc & UsageSvc --> PG
    SettingsApi <-->|"8790 控制面"| ExecGw
    WebCfgSvc -->|"内部凭据/检查"| WebTools
    TranscribeSvc -.企业模式.-> HubClient
    TranscribeSvc -.个人模式.-> Upstream
    HubClient <--> Hub
    ExecGw --> LlmAdapters & AuthPool & ImgSvc & WebTools
    ExecGw -.企业模式 Fail-Closed.-> Hub
    LlmAdapters & ImgSvc & WebTools -.个人模式.-> Upstream
```

### 2.2 模块职责

| 模块 | 职责 | 输入 | 输出 |
| --- | --- | --- | --- |
| `crates/botseat-core` | 零 IO 纯领域契约与规则：38 预设静态目录、7 内置服务商定义、`ModelCapabilitySlot`(16 槽)、`ModelErrorCategory`(13 类) 分类器、`classify_usage_task_type`、`WorkspaceModelGuard` 纯判定与 8 字段白名单裁剪、生图/网页/转写纯校验 | 原始请求/配置/错误/用量事件结构体 | 标准化领域枚举、验证结果、脱敏视图与错误码 |
| `crates/botseat-db` | PG17 仓储（严格复用 `Spec 002` `0001_init.sql` 83 表单一事实源）：`inference_providers`、`system_settings`（6 个命名空间）、`model_usage_records`（含四维聚合查询）、`assets`（SHA-256 附件去重）及 `pg_advisory_xact_lock` 事务封装 | 领域实体、筛选周期/时区、游标变更 | 持久化记录、原子轮询凭据、聚合明细 |
| `crates/botseat-messaging` | 四大 LLM 协议原生 SSE 流式适配器、模型目录发现与分页、OpenRouter 端点上下文上限与分层定价、OAuth/PKCE/DPoP 认证引擎、个人多账号池 `AccountPool` 与 5 类 `credentialRef` 解析、错误归类与退避策略 | `InferenceRequest`、`AccountSlot`、认证指令 | 统一 `InferenceStream` 事件、精确 `UsageMetrics`、`AuthSessionView` |
| `crates/botseat-server` | `/api/v0/*` 模型/预设/认证/网页/生图/转写/用量/副作用裁决路由、企业 403 拦截与视图脱敏、`WebProviderSettingsService`、`ImageGenerationSettingsService`、`TranscriptionService`、`UsageMeterService`、`HubModelClient` | 客户端 HTTP 请求、Hub 回调/响应 | 脱敏 JSON 响应、内部控制面调用、Hub 授权与上报 |
| `crates/botseat-worker` | 消费运行期 `usage.reported` 事件并结合 `runs`/`bots` 归类幂等入账；后台定时批量将企业未上报记录 `flush_pending_reports_to_hub`；执行后台辅助推理后写入 `task_kind = 'other'` 计量 | `usage.reported` 事件、定时刷新任务 | `model_usage_records` 持久化行与 Hub 批量上报回执 |
| `crates/botseat-computer` | 8790 控制面（`POST /v1/infer`、`POST /v1/infer/stream`、`/v1/inference/*`、`/v1/image-generation/*`、`/v1/web-providers/check`）+ 企业路由门禁、`ModelExecutionGateway`、`GenerateImage` 工具（垫图流式校验/单回合计数/交付提示）、`WebTools`（7 搜索 + 5 抓取 + Builtin 防 SSRF） | Server 控制面请求、Agent 工具调用 | 流式推理/工具输出、工作区生成图片、网页搜索/Markdown 内容 |

### 2.3 关键流程

#### 2.3.1 四大协议流式推理、多账号池故障转移与企业 Fail-Closed

1. Agent 回合发起推理请求，构造 `InferenceEnvelope`（含 `invocation_id`、`space_mode`、`capability`、`provider_id`/`model_id`、`reasoning`、可选图像块与工具定义、`retry_budget`）。
2. **`ModelExecutionGateway` 判定空间模式**：
   - **企业模式（`space_mode == enterprise` 或环境标志命中）**：**绝不读取**本地 `inference_providers` 凭据或 `AccountPool`；校验请求携带的 Hub 短期执行租约（`gateway_url`、`execution_lease`、`invocation_token`），组装标准 Hub 请求头（`X-Hub-Execution-Lease`、`X-BotSeat-Capability-Slot`、`X-BotSeat-Invocation-Id`、`X-BotSeat-Enterprise-Id`、`X-BotSeat-Member-Id`），转发至 `${gateway_url}/v1/chat/completions`；若租约缺失、过期或网络不可达，立即 Fail-Closed 返回 `hub_unreachable` / `policy_unconfirmed`。
   - **个人模式**：从 `AccountPool` 按 `priority` 升序 + `profile_id` 字典序选取首个 `enabled && healthy` 且匹配 `capability` 与 `requires_image_input` 的槽位，解析其 `credentialRef` 后路由至对应协议适配器（`openai-completions`、`openai-responses`/`openai-codex-responses`、`anthropic-messages`、`google-generative-ai`/`google-interactions`）。
3. **流式解析与故障切槽**：
   - 正常流式返回统一事件流（`TextDelta`、`ThinkingDelta`、`ToolCallDelta`、`Done { finish_reason, usage }`）；
   - 遇上游错误经 `classify_model_error` 归类：若为 `rate_limited`（429，默认冷却 60 s 或采用 `Retry-After`）、`account_quota_exhausted`（402，默认冷却 30 m）或 `auth_invalid`（401/403，禁用至重登），个人模式更新槽位健康态并立即 `failover` 尝试下一健康槽位（受 `max_relay_hops` 约束，不通过作业队列盲目重放）。
4. **用量采集**：推理完成后无论成功或部分完成，向上游事件流发出 `usage.reported`（含实际命中的 `provider_id`、`model_id`、`used_cloud_computer_tool`、`accounting_status` 与 5 项 Token 计数；`runtime_engine` 内部默认记 `native`，上报老 OutcomeGo Hub 时兼容映射为 `pi`），由 `botseat-worker` 按 `invocation_id` 幂等落库 `model_usage_records`。

#### 2.3.2 OAuth / DPoP 订阅登录与模型目录发现

1. 客户端调用创建会话路由 `POST /api/v0/inference-providers/:id/auth-sessions`（Server 转发至 Computer `POST /v1/inference/providers/:id/auth-sessions`；后续查询/响应/取消分别使用 `GET /api/v0/inference-provider-auth-sessions/:sid`、`POST /api/v0/inference-provider-auth-sessions/:sid/respond`、`DELETE /api/v0/inference-provider-auth-sessions/:sid`，企业模式一律直接返回 `403 enterprise_model_managed_by_hub`）。
2. `botseat-computer` 校验同服务商无并发进行中会话且总会话数 `< 64`（超限时优先回收最旧终态会话），创建 `running` 会话：
   - **API Key**：发出 `secret` 类型 `prompt`，客户端提交后校验并加密落盘；
   - **ChatGPT Codex / Claude Code / Google AI Ultra OAuth**：启动临时本地 `127.0.0.1:0` 回调监听并生成 PKCE `verifier/challenge` 与 `state`；Google AI Ultra 额外生成本地 ECDSA P-256 `dpopKey`、发出 `notices`（含 Google Unpaid Services `https:` 条款链接）并请求 `generative-language.peruserquota` scope。
3. 桌面/移动端支持本地 Loopback 自动捕获回调 URL 并调用 `POST /api/v0/inference-provider-auth-sessions/:sid/respond`，若端口被占或无本地浏览器则平滑降级为 `manual_code` 手动粘贴重定向 URL。
4. Token 交换成功后，凭据遵循 `Spec 002` §三（`BOTSEAT_AUTH_SECRET` HKDF-SHA256 派生 DEK）以 AES-256-GCM 加密写入 `inference_providers.credentials_enc`（同步刷新运行态内存），会话置为 `connected`。
5. **模型目录发现**：
   - `google-ai-ultra` 直读内置/远端计划模型目录（推荐顺序 `gemini-4-hydrogen` → `gemini-4-neon` → `gemini-4-carbon` → `gemini-3.5-flash-lite`），**严禁请求 `/v1beta/models`**；
   - `openai-codex` 请求 `https://chatgpt.com/backend-api/codex/models?client_version=1.0.0`（带 `chatgpt-account-id`，仅保留 `visibility == "list"`）；
   - 其他内置与自定义服务商构造规范化 `/models` 端点（Anthropic 附 `anthropic-version: 2023-06-01` & `limit=1000`，OAuth 附 `anthropic-beta: oauth-2025-04-20`；OpenRouter 请求 `/models/user` 并追加查询每模型端点最低 `max_prompt_tokens` 与分层定价），最多翻页 20 页、单响应体上限 2 MiB，借用预设 `catalog` 能力表并更新 `inference_providers.models_json`。

#### 2.3.3 网页搜索/抓取多提供商调度与防 SSRF 抓取

1. **配置保存**：`PATCH /api/v0/server-settings/web-providers` 在单个 PG 事务内获取咨询锁 `pg_advisory_xact_lock(742310, 1)`，校验 `schedule` 与兼容字段 `selected`，拒绝缺失必填 API Key 的启用项或删除仍在调度中的 Key；若某提供商 Key 变更，同步清空其 `check` 字段，写入 `system_settings` 的 `web_search`、`web_fetch`、`web_tool_providers` 三个命名空间（密钥字段 AES-256-GCM 加密）。
2. **运行时凭据分发**：
   - **企业模式**：返回 `mode: "hub_proxy"` 及服务端内部代理地址，经 Hub 授权后转发 `${hub_gateway}/v1/web/{search,fetch}`；
   - **个人模式**：`botseat-computer` 调用内部凭据接口；`WebProviderSettingsService` 在同一咨询锁事务中读取调度表——若为 `failover`，按原顺序返回全部 ready 项；若为 `round_robin`，按 `cursor` 旋转列表并将 `cursor = (cursor + 1) % len` 原子写回，运行时**仅尝试旋转后的第 1 项**。
3. **内置抓取（`builtin`）双阶段安全管线**：
   - 校验 URL `<= 8,000` 字符且无内嵌认证；每跳重定向（最多 8 跳）先解析 DNS 校验全部 IP 均为公网单播地址，再用固定解析 IP 建连（杜绝 DNS Rebinding）；单跳 20 s、总计 60 s、原始及解压上限 20 MiB；
   - 首轮发送诚实头（`BotSeat-WebFetch/1.0`），若遇 401/403/406/429/503、连接重置、空壳页或反爬质询，自动切换浏览器头重试 1 次并择优返回；
   - HTML 剔除隐藏样式与脚本/表单控件，保留数据表格、重复 `div` 矩阵、SVG 可访问名称与 JSON-LD；超过 50,000 DOM 元素自动降级为纯文本；PDF 经低权 `pdftotext` 提取；最终统一内联截断至 100,000 字符。

#### 2.3.4 机器人生图/改图与垫图流式校验

1. 回合初始化时，Server 下发当前回合的 `TurnImageGeneration`（仅当全局 `model` 已配置、Bot 生图开关开启、`accessMode == full`、非规划线程，且子代理属 `executor`/`knowledgeWork` 时非空；企业模式由 Hub 能力槽 `image_gen`/`image_edit` 控制）。
2. 执行 `GenerateImage(prompt, input_images?, filename?, size?)`：
   - 若存在 `input_images`（`1..=16` 张），先判定模式为 `edit`（选用 `editModel` 否则继承 `generateModel`），逐文件解析 `realpath` 校验落在工作区/归属 Bot（或父 Bot）上传目录/头像目录内；采用流式读取器边读边累加字节，单张超 20 MiB 或累计超 50 MiB 立即中止读流；逐张校验 PNG/JPEG/WEBP 魔数；
   - 通过全部本地校验后，以原子锁检查并递增回合计数器 `active.image_generation_calls`（`<= max_calls_per_turn`），防止同回合并行工具调用穿透上限；
   - 企业模式转发 Hub `/v1/images/{generations,edits}`；个人模式经 `AccountPool` 路由到 `openai`、`openrouter` 或 `codex` 适配器（超时 300 s，失败**绝不自动重试**）；
   - 校验输出图（支持 `b64_json` 与安全 HTTP(S) `url` 下载）≤ 20 MiB 且魔数为 PNG/JPEG/WEBP，清理文件名后写入 `workspace/generated-images/<stem>-<UTC时间戳>-<8位随机hex>.<ext>`，返回按回合来源定制的交付提示；Bot 随消息发出附件时自动落入服务端 `assets` 表按 SHA-256 去重。

#### 2.3.5 离线语音备忘录转写

1. 客户端上传原始音频至 `POST /api/v0/transcriptions`，服务端首先校验 MIME 白名单、信号量并发上限 `2`（超限 `429 transcription_busy`）、流式读体上限 `25 MiB`（超限 `413 audio_too_large`）与下限 `44 B`（不足 `400 empty_audio`），总超时 `120 s`。
2. **三路分流**：
   - **企业模式**：严格向 Hub 申请 `transcription` 能力槽租约并调用 `${gatewayUrl}/v1/audio/transcriptions`，完成后以 `accounting_status = "not_applicable"`（附上报体 `mediaUnits: { audioSeconds }`）幂等记账至 `model_usage_records` 并触发异步上报；
   - **个人共享语音模式**：若统一语音配置已启用听写，经受限白名单 `ffmpeg` 子进程解码为 16 kHz 单声道 PCM，按 60 秒分段切片送入共享 STT 适配器并拼接文本；
   - **个人独立转写模式**：解密 `system_settings(namespace = 'transcription')` 凭据，按 `openai`（识别 `gpt-transcribe*` 传 `languages[]` 且省略 `response_format`）、`deepgram`（`/listen?model=...&smart_format=true`，支持 `language=multi`）或 `openai-compatible` 发起请求；结果空白返回 `422 no_speech`，超 100,000 字符返回 `502`。

#### 2.3.6 个人四维用量聚合与企业只读白名单

1. 所有模型/媒体调用通过 `UsageMeterService::record_usage` 以 `ON CONFLICT (invocation_id)` 幂等落库 `model_usage_records`；仅允许已有 `accounting_status = 'unknown'` 在延迟回报到达时升级为 `'known'`（并置 `reported_to_hub_at = NULL` 触发企业补报）。
2. **个人四维明细（`GET /api/v0/workspace/token-usage/details`）**：
   - 企业空间调用直接抛出 `403 enterprise_model_managed_by_hub`；
   - 个人空间依据 `period` + `tzOffsetMinutes` 计算 UTC 闭区间与时间桶粒度（`today`→`hour` 24 桶，`7d`/`30d`/`current_month`→`day`，`all`→`month`）；
   - 单次关联查询 `model_usage_records LEFT JOIN bots LEFT JOIN subagents LEFT JOIN runs`，在内存中一次遍历同时累加 `summary`、`byPeriod`、`byModel`、`byBot`（子代理归并父 Bot、已删 Bot 标记 `deleted = true`、无 Bot 无 Run 归入 `__system__`）与 `byTaskType`（按 `classify_usage_task_type` 互斥优先级 `routine > cloud_computer > chat > other` 归类，兼容历史空字段回填）；
   - 按 `knownInvocationCount` / `unknownInvocationCount` 确定 `status`（`empty`/`ready`/`partial`/`unknown`），保证四维之和严格守恒。
3. **企业只读摘要（`GET /api/v0/workspace/token-usage`）**：
   - 优先查询 Hub `GET /api/v1/me/token-usage`，Hub 不可达时返回 `status = "unknown", totalTokens = null`；
   - 输出前强制经过 `sanitize_personal_enterprise_token_usage_view` 8 字段结构体序列化，从编译期类型层面杜绝泄露任何服务商、模型、账号、费用、预算或他人信息。

## 3. 组件和接口

### 3.1 核心组件

覆盖需求：1、2、3、4、5、6、7、8

- `LlmProtocolAdapter` Trait（`botseat-messaging`）：统一抽象 `openai-completions`、`openai-responses`（含 Codex）、`anthropic-messages`、`google-generative-ai`（含 Interactions）四大协议的流式推理与错误归类。
- `PresetCatalog & ProviderRegistry`（`botseat-core` + `botseat-messaging`）：编译期嵌入 38 个声明式服务商预设与 7 个内置服务商定义，负责 `providerId` 规范化、分页模型发现与 OpenRouter 上限/定价刷新。
- `AuthSessionManager & AccountPool`（`botseat-messaging`）：维护 OAuth/PKCE/DPoP/API Key 登录会话与个人多账号槽位健康状态机、冷却探活与 5 类 `credentialRef` 解析。
- `WebProviderScheduler & BuiltinWebFetcher`（`botseat-server` + `botseat-computer`）：服务端咨询锁事务游标 + 运行时 7 搜索 / 5 抓取适配与防 SSRF/DNS Rebinding 内置抓取器。
- `ImageGenerationService & GenerateImageTool`（`botseat-server` + `botseat-computer`）：全局/改图配置管理、OpenAI/OpenRouter/Codex 三适配、流式垫图校验与单回合原子限流。
- `TranscriptionService`（`botseat-server`）：独立转写、共享语音 FFmpeg 安全解码与企业 Hub 转写统一门面。
- `WorkspaceModelGuard & UsageMeterService & HubModelClient`（`botseat-core` + `botseat-server` + `botseat-worker`）：企业空间 Fail-Closed 门禁、视图脱敏、幂等计量、四维守恒聚合与 Hub 协议交互。

### 3.2 数据结构与 PG17 存储契约

覆盖需求：1、2、3、4、5、6、7、8（严格对齐 `Spec 002` 表名）

#### 3.2.1 `inference_providers`（对齐 `Spec 002` 域 1 表 4）

| 列名 | PG17 类型 | 必填 | 说明 | 约束 |
| --- | --- | --- | --- | --- |
| `id` | `TEXT PK` | 是 | 服务商唯一 ID（内置 ID、预设 ID/协议后缀或 `custom-<slug>`） | `^[a-z0-9][a-z0-9._-]{0,127}$` |
| `display_name` | `TEXT` | 是 | 展示名称 | `1..=100` 字符 |
| `api_format` | `TEXT` | 是 | 协议类型 | `openai-completions` \| `openai-responses` \| `openai-codex-responses` \| `anthropic-messages` \| `google-generative-ai` \| `google-interactions` |
| `base_url` | `TEXT` | 是 | API 基础 URL（无末尾斜杠、无凭据/查询串） | 合法 `http`/`https` URL |
| `auth_kind` | `TEXT` | 是 | 认证方式 | `api_key` \| `oauth` \| `none` |
| `credentials_enc` | `BYTEA NULL` | 否 | AES-256-GCM 加密的凭据包（含主 API Key / OAuth Token / `dpopKey` / `dpopNonce` 及个人多账号池 `account_slots`） | 绝不返回公开 API |
| `models_json` | `JSONB` | 是 | 已发现并缓存的模型目录快照（含 `reasoningLevels`、`contextWindow`、`maxTokens`、`input`、`cost`、`catalog`、`icon`、`poweredBy`） | 默认 `'[]'::jsonb` |
| `is_custom` | `BOOL` | 是 | 是否为用户添加的预设/自定义服务商 | 默认 `false` |
| `enabled` | `BOOL` | 是 | 是否启用 | 默认 `true` |
| `created_at` / `updated_at` | `TIMESTAMPTZ` | 是 | 创建与更新时间 | `NOT NULL DEFAULT now()` |

#### 3.2.2 `system_settings` 命名空间契约（对齐 `Spec 002` 域 1 表 3）

所有配置均落在 `system_settings(namespace PK, value JSONB, version BIGINT, updated_at TIMESTAMPTZ)`，零额外零散配置表：

| `namespace` | `value` JSONB 结构摘要 | 密钥与并发规则 |
| --- | --- | --- |
| `inference` | `{ providerId, modelId, reasoning, contextWindowLimit?, compactionThresholdPercent? }` | 仅保存逻辑选择，不含任何密钥 |
| `image_generation` | `{ model: { providerId, modelId } \| null, editModel: { providerId, modelId } \| null, maxCallsPerTurn: 1..100 \| null }` | 清除 `model` 必须同步置空 `editModel` |
| `transcription` | `{ enabled, provider, baseUrl, model, language, encryptedApiKey: base64 \| null }` | AES-256-GCM 密文；更换 `provider`/`baseUrl` 禁隐式继承旧密钥 |
| `web_search` | `{ strategy: "failover" \| "round_robin", providers: string[], cursor: int }` | `round_robin` 在 `pg_advisory_xact_lock(742310, 1)` 内原子递增 `cursor` |
| `web_fetch` | `{ strategy: "failover" \| "round_robin", providers: string[], cursor: int }` | 默认 `providers: ["builtin"]`, `strategy: "failover"` |
| `web_tool_providers` | `{ "<tool>:<provider>": { encryptedSecret: base64 \| null, check: { status, message, checkedAt } \| null } }` | 按 `(tool, provider)` 隔离存储密钥与最近检查结果；改密清空 `check` |

#### 3.2.3 `model_usage_records`（严格对齐 `Spec 002` 域 8 表 77，`0001_init.sql` 单一事实源）

`model_usage_records` 的全部物理列（含 `owner_user_id TEXT`）与高频索引均已统一收归 [Spec 002/docs/schema-and-migration.md](../002-核心领域模型与PG17数据库基座/docs/schema-and-migration.md) 的 `0001_init.sql`，本 Spec 不另建增量列迁移：

| 列名 | PG17 类型 | 说明 | 约束 / 索引 |
| --- | --- | --- | --- |
| `id` | `UUID PK` | 记录主键（UUID v7） | 主键 |
| `invocation_id` | `TEXT UNIQUE NOT NULL` | 全局唯一调用幂等键（UUID v7） | 唯一索引，防重放双计 |
| `space_mode` / `space_id` | `TEXT NOT NULL` | `personal` \| `enterprise` 与空间 ID | 联合索引前缀 |
| `owner_user_id` | `TEXT NOT NULL` | 所有者 / 员工用户 ID（统一 `TEXT`，兼容 Hub 外部 `memberId`） | 企业只读用量强制按此过滤 |
| `bot_id` / `run_id` / `subagent_id` | `UUID NULL` | 关联 Bot、Run 与子代理（`ON DELETE SET NULL`） | 删除 Bot/Run 不丢失历史用量；子代理聚合归并至父 Bot |
| `ownership_epoch` | `INT NOT NULL DEFAULT 1` | Bot 所有权纪元 | 关联 Bot 时与 `bots.ownership_epoch` 对齐 |
| `capability` | `TEXT NOT NULL` | 16 个标准能力槽之一 | `chat` / `image_gen` / `transcription` 等 |
| `task_kind` | `TEXT NOT NULL` | 归一化互斥任务类型（API 视图 `taskType`） | `routine` \| `cloud_computer` \| `chat` \| `other` |
| `runtime_engine` / `adapter_id` | `TEXT NOT NULL` / `TEXT NULL` | 运行时引擎与适配器 ID | **内部默认写入 `'native'`**（对老 OutcomeGo Hub 上报时兼容映射为 `'pi'`；ACP 写入 `'acp'`） |
| `provider_id` / `model_id` | `TEXT NOT NULL` | 实际命中的服务商与模型 ID（企业态填 `'hub-managed'` / `''` 且绝不下发员工端） | 支撑个人按模型维度聚合 |
| `accounting_status` | `TEXT NOT NULL` | 计量确定态（API 视图 `usageStatus`） | `CHECK (accounting_status IN ('known','unknown','not_applicable'))` |
| `input_tokens` / `output_tokens` / `cache_read_tokens` / `cache_write_tokens` / `reasoning_tokens` | `BIGINT NULL` | 5 项精细 Token 细项 | 非 `known` 时**严格 `NULL`**，禁止填 `0` |
| `cost_micros` | `BIGINT NULL` | 可选微元费用估算 | 绝不下发企业员工端 |
| `reported_to_hub_at` / `created_at` | `TIMESTAMPTZ` | 企业上报时间与调用发生时间 | 复合索引 `(space_mode, space_id, created_at)`、`(space_mode, space_id, task_kind, created_at)`、部分索引 `(space_mode, created_at) WHERE reported_to_hub_at IS NULL` |

#### 3.2.4 `assets` 衔接（对齐 `Spec 002` 域 5 表 37）

`GenerateImage` 产出的图片文件先落入 `computer` 工作区 `generated-images/` 目录以便 Bot 后续二次改图或校验；当 Bot 通过发送工具交付给用户或关联至 Outcome/资料空间时，服务端计算文件 `sha256` 并写入 `assets(sha256 PK, byte_size, mime_type, original_name, storage_path, ref_count, created_at, last_accessed_at)` 实现全站去重与统一附件下载。

### 3.3 接口契约

覆盖需求：1、2、3、4、5、6、7、8（全部端点与字段明细见 [docs/providers-and-contracts.md](docs/providers-and-contracts.md)）

#### 3.3.1 推理服务商与模型配置（`/api/v0/*`）

- `GET /api/v0/inference-provider-presets`：个人模式返回 38 项声明式预设；企业模式返回 `[]`。
- `GET /api/v0/server-settings?provider=<id>`：个人模式返回 `{ inference, providers, models, modelProviderId }`；企业模式返回 `{ inference: { providerId: "hub-managed", modelId: "", reasoning: "medium" }, providers: [], models: [], modelProviderId: "" }`。
- `POST /api/v0/inference-providers`、`DELETE /api/v0/inference-custom-providers/:id`、`DELETE /api/v0/inference-providers/:id`、`PATCH /api/v0/server-settings/inference`、`POST /api/v0/server-settings/inference/test`：企业模式一律返回 `403 enterprise_model_managed_by_hub`。
- OAuth / API Key 登录会话四条真实路由：创建 `POST /api/v0/inference-providers/:id/auth-sessions`、查询 `GET /api/v0/inference-provider-auth-sessions/:sid`、响应 `POST /api/v0/inference-provider-auth-sessions/:sid/respond`、取消删除 `DELETE /api/v0/inference-provider-auth-sessions/:sid`；企业模式一律返回 `403 enterprise_model_managed_by_hub`。

#### 3.3.2 网页提供商、生图与离线转写（`/api/v0/*`）

- `GET/PATCH /api/v0/server-settings/web-providers`、`POST /api/v0/server-settings/web-providers/check`：写/检接口在企业模式返回 `403 enterprise_model_managed_by_hub`；公开视图不含任何明文 API Key。
- `GET/PUT /api/v0/server-settings/image-generation`、`POST /api/v0/server-settings/image-generation/test`：企业模式 GET 返回能力开关视图（零模型、零服务商），PUT/POST 返回 `403 enterprise_model_managed_by_hub`。
- `GET/PUT /api/v0/server-settings/transcription`、`POST /api/v0/server-settings/transcription/{models,check}`、`POST /api/v0/transcriptions`：企业模式写/探测接口返回 `403 enterprise_model_managed_by_hub`，`POST /api/v0/transcriptions` 透明路由至 Hub 网关并记录 `audioSeconds`。

#### 3.3.3 工作区模型治理、Token 用量与副作用裁决（`/api/v0/*` & `/api/internal/*`）

- `GET /api/v0/workspace/model-policy?refresh=1`：返回 `WorkspaceModelPolicyView`（企业缓存 15 s，Hub 故障时 Fail-Closed 返回 `policyConfirmed: false, enabledCapabilities: []`）。
- `GET /api/v0/workspace/token-usage?window=<label>` & `GET /api/internal/workspace/token-usage`（CLI 内部令牌专用）：个人模式返回本地汇总；企业模式返回严格 8 字段白名单 `PersonalEnterpriseTokenUsageView`，`cache-control: no-store`。
- `GET /api/v0/workspace/token-usage/details?period=<today|7d|30d|current_month|all>&tzOffsetMinutes=<-840..840>`：仅个人模式可用，返回 `PersonalTokenUsageDetailsView`；企业模式强制 `403 enterprise_model_managed_by_hub`。
- `POST /api/v0/runs/:id/verification`（兼容 `/verification-decision`）：仅限该 Bot 当前 `ownership_epoch` 唯一所有者裁决 `paused_needs_verification`（`verified_continue` / `no_effect_retry` / `terminate`）。

#### 3.3.4 Computer 控制面（`8790`）与企业 Hub 网关

- Computer `8790`：`POST /v1/infer`、`POST /v1/infer/stream`（流式多模态推理，保留 `/v1/inference/*` 兼容别名）、认证会话路由（`POST /v1/inference/providers/:id/auth-sessions`、`GET/DELETE /v1/inference/auth-sessions/:sid`、`POST /v1/inference/auth-sessions/:sid/respond`）、`/v1/image-generation/{providers,verify,test}`、`/v1/web-providers/check`；企业模式下 Computer 侧二次拦截推理/认证/生图写、测、鉴权路由返回 `403 enterprise_model_managed_by_hub`。
- 企业 Hub 对接：`GET /api/v1/models/workspace-policy`、`POST /api/v1/models/authorize-invocation`、`POST /api/v1/models/gateway/v1/{chat/completions,images/generations,images/edits,audio/transcriptions,web/search,web/fetch}`、`POST /api/v1/models/usage-reports`、`GET /api/v1/me/token-usage`。

## 4. 数据与状态模型

### 4.1 数据关系

- `inference_providers` 与 `system_settings(namespace = 'inference')` 为逻辑引用关系（`providerId`）：删除自定义服务商前必须检查是否仍被全局默认推理配置激活，激活态拒绝删除（`409`）。
- `system_settings(web_search / web_fetch)` 中的 `providers[]` 仅引用提供商 ID，凭据与检查状态独立存储在 `system_settings(web_tool_providers)`，避免轮询更新游标时反复重写加密密钥。
- `model_usage_records` 外键弱引用 `bots.id` 与 `runs.id`（`ON DELETE SET NULL`），确保 Bot 删除后历史 Token 消耗依然可审计且归类为“已删除的机器人”。
- `assets` 通过 `sha256` 承接已交付的生成图片，与 `computer` 本地工作区 `generated-images/` 解耦，容器重建不丢失已交付对话图片。

### 4.2 状态流转

#### 4.2.1 认证会话状态机（`InferenceProviderAuthSession`）

| 状态 | 含义 | 进入条件 | 退出条件 |
| --- | --- | --- | --- |
| `running` | 初始化回调监听或向提供商交换凭据 | 创建会话或客户端提交 `prompt` 响应后 | 发出新交互提示进 `waiting`，或成功/失败/取消 |
| `waiting` | 等待用户输入 Key、选择项或浏览器 OAuth 回调 | 触发 `prompt`（`text`/`secret`/`select`/`manual_code`） | 收到 `respond` 回到 `running`、命中本地回调、15 分钟超时或取消 |
| `connected` | 凭据已加密保存且目录刷新完成 | 登录与 `refresh` 成功 | 终态（30 分钟后自动回收） |
| `failed` | 授权被拒、scope/ID Token/DPoP 校验失败或交换异常 | 登录流程抛错且未取消 | 终态（30 分钟后回收） |
| `cancelled` | 用户主动取消或 15 分钟超时 | `DELETE /api/v0/inference-provider-auth-sessions/:sid` 或超时裁剪 | 终态（30 分钟后回收） |

#### 4.2.2 个人多账号槽位健康状态机（`AccountSlot`）

| 状态 | 含义 | 进入条件 | 退出条件 |
| --- | --- | --- | --- |
| `healthy` | 正常可用，按 `priority` 优先调度 | 初始状态、冷却到期自动恢复或重登成功 | 遭遇 429 / 402 / 401-403 |
| `rate_limited` | 瞬时限流冷却中 | 上游 HTTP 429（默认冷却 60 s 或 `Retry-After`） | 到达 `cooldown_until` 自动转 `healthy` 探活 |
| `quota_exhausted` | 单账号额度/余额耗尽冷却中 | 上游 HTTP 402 / `insufficient_quota`（默认冷却 30 m） | 到达 `cooldown_until` 自动转 `healthy` 探活 |
| `auth_invalid` | 凭据失效停用 | 上游 HTTP 401/403 或 `credentialRef` 缺失 | 仅用户重登或更新凭据后显式转 `healthy` |

#### 4.2.3 个人用量汇总状态机（`PersonalUsageSummaryStatus`）

| 状态 | 含义 | 判定条件 | 数值与展示约束 |
| --- | --- | --- | --- |
| `empty` | 周期内零调用 | `invocationCount == 0` | 返回空态指引 |
| `ready` | 全部可计量记录均有确切 Token | `knownInvocationCount > 0 && unknownInvocationCount == 0` | 展示完整总计与四维占比 |
| `partial` | 部分调用未知，其余已知 | `knownInvocationCount > 0 && unknownInvocationCount > 0` | 展示已知合计并醒目标注 `unknownInvocationCount` |
| `unknown` | 有调用但无任何已知 Token | `knownInvocationCount == 0 && invocationCount > 0` | 所有 Token 字段严格为 `null`，绝不显示 `0` |

## 5. 错误处理

### 5.1 错误类型

- **企业模型治理类**：`enterprise_model_managed_by_hub`（403）、`hub_unreachable`（503）、`policy_unconfirmed`（412/503）、`budget_exhausted`（402）、`capability_disabled`（403）、`no_available_model`（503）、`owner_revoked`（403）、`ownership_epoch_mismatch`（409）、`acp_admission_denied`（403）、`paused_needs_verification`（409）。
- **推理与账号类**：`rate_limited`（429）、`quota_exhausted`（402）、`auth_invalid`（401）、`transient_stream_stall`（503）、`inference_timeout`（504）、`inference_cancelled`（499）、`inference_configuration`（422）、`provider_in_use`（409）。
- **网页工具类**：`invalid_web_provider_settings`（400）、`web_provider_check_unavailable`（503）、`web_provider_all_failed`（502）、私有/内网 SSRF 拦截错误。
- **生图与转写类**：`invalid_image_generation_settings`（400）、`image_provider_unavailable`（400）、`image_catalog_unavailable`（503）、`invalid_transcription_settings`（400）、`unsupported_audio`（415）、`audio_too_large`（413）、`audio_too_long`（413）、`empty_audio`（400）、`transcription_busy`（429）、`no_speech`（422）、`transcription_timeout`（504）。
- **用量与参数类**：`invalid_usage_period`（400）、`invalid_usage_timezone`（400）、`invalid_verification_decision`（400）、`run_not_awaiting_verification`（409）。

### 5.2 错误响应格式

遵循全仓统一契约（详见 `Spec 001/docs/api.md`）：

```json
{
  "error": {
    "code": "enterprise_model_managed_by_hub",
    "message": "Models, providers, and credentials are centrally managed by your enterprise Hub.",
    "retryable": false,
    "details": {
      "spaceMode": "enterprise",
      "surface": "inference_settings"
    }
  }
}
```

### 5.3 处理策略

1. **凭据零泄露脱敏**：所有面向客户端或 Agent 上下文的错误消息必须先经过密钥脱敏（替换所有已知 `secrets` 为 `[redacted]`）、剔除控制字符并截断至 `<= 500` 字符，绝不回传原始上游响应体或用户私密提示词。
2. **禁止放大重试**：作业队列仅用于进程崩溃基础设施恢复，模型业务/限流/额度/治理错误一律置 `retryableByQueue = false`，防止队列重试与账号池切槽/上游退避叠乘引发风暴；生图失败绝不自动重试。
3. **企业 Fail-Closed**：任何企业态 Hub 断连、策略过期或授权拒绝均立即返回标准错误并暂停对应能力，**零代码路径**允许回落到个人本地配置。
4. **并发与过期结果防污染**：网页提供商连接检查写回前在咨询锁事务中比对密钥指纹，若密钥已变更直接丢弃过期检查结果；转写保存强制串行写锁且更换端点必须显式重新输入或删除密钥。

## 6. 正确性属性

### 6.1 属性 1：企业空间模型治理零旁路与白名单不变量

*对于任何* 处于 `space_kind = enterprise` 的实例与任意客户端请求，系统都必须满足：全部模型/预设/认证/生图/网页/转写写测接口与个人用量明细接口恒返回 `403 enterprise_model_managed_by_hub`；`GET /api/v0/workspace/token-usage` 返回的 JSON 键集合严格是 8 个白名单键的子集；当 Hub 不可达时绝不触碰本地 `inference_providers`、`AccountPool` 或个人转写/网页凭据。

**验证需求：** 需求 8（及需求 1 ～ 7 企业边界）

### 6.2 属性 2：429 与 402 精准分离与账号池冷却恢复

*对于任何* 个人多账号池故障序列，系统都必须满足：HTTP 429 仅标记 `rate_limited` 短冷却、HTTP 402/额度耗尽标记 `quota_exhausted` 长冷却、HTTP 401/403 标记 `auth_invalid` 禁用；单次失败至多按优先级顺序切槽至未排除的健康槽位且不重复命中同一失败槽位；时间越过 `cooldown_until` 后限流/额度槽位自动恢复为 `healthy`。

**验证需求：** 需求 1、需求 3

### 6.3 属性 3：网页调度策略确定性与 SSRF 防护不变量

*对于任何* 有序网页提供商列表与目标 URL，`round_robin` 单次调用至多请求 1 个提供商且并发请求下持久化 `cursor` 单调推进无丢失；`failover` 严格按配置顺序依次尝试且不重复尝试同一提供商；内置抓取在每一跳重定向前都校验 DNS 结果全为公网单播 IP 并固定目标 IP 建连，且公开视图与错误文案永不包含明文 API Key。

**验证需求：** 需求 4

### 6.4 属性 4：生图限额原子性与垫图路径/体积/魔数边界

*对于任何* 单回合内串行或并发发起的 `GenerateImage` 调用，系统都必须满足：实际发往外部的生图+改图请求总数不超过 `maxCallsPerTurn`；前置参数/路径/体积/魔数失败绝不消耗次数；超 16 张、单张超 20 MiB、总计超 50 MiB 或符号链接逃逸允许根目录的垫图在发起任何网络请求前被流式中止拒绝；失败绝不自动重试。

**验证需求：** 需求 5

### 6.5 属性 5：转写端点密钥隔离与 FFmpeg 管道沙箱

*对于任何* 转写配置更新，若 `provider` 或 `baseUrl` 变化且未显式传入新密钥或显式删除，保存必被拒绝，绝不将旧密钥发送至新端点；任何音频解码仅允许通过 `pipe` / `cache,pipe` 协议白名单与容器格式白名单读取，绝不允许访问宿主机/容器本地文件路径或外网 URL。

**验证需求：** 需求 6

### 6.6 属性 6：个人用量四维守恒与未知绝不伪造为零

*对于任何* 个人空间用量明细响应，当 `status` 为 `ready` 或 `partial` 时，`summary.totalTokens` 严格等于 `sum(byPeriod)`、`sum(byModel)`、`sum(byBot)` 与 `sum(byTaskType)`，且四维 `invocationCount` 之和均等于 `summary.invocationCount`；对于任何 `accounting_status != 'known'` 的记录，数据库与返回体中的 Token 列恒为 `NULL`/`null`，绝不伪造为 `0`。

**验证需求：** 需求 7

## 7. 测试策略

### 7.1 单元测试

- `botseat-core`：38 个声明式预设完整性（无重复 ID、端点格式合法、协议后缀推导）、13 类错误分类器（重点覆盖 429 vs 402、Hub 错误映射）、`classify_usage_task_type` 全分支优先级、企业 8 字段白名单裁剪器、生图/网页/转写输入校验与 `proptest` 属性测试；
- `botseat-messaging`：4 大 LLM 协议（OpenAI Chat/Responses/Codex、Anthropic、Gemini/Interactions）Mock SSE 流式解析、思考档位映射与多模态/工具调用编码单测；`AccountPool` 选槽/冷却/切槽与 5 类 `credentialRef` 解析单测；DPoP JWK 校验与 `google-ai-ultra` 目录直读零网络请求单测；
- `botseat-computer`：内置抓取器 SSRF/私网 IP/DNS Rebinding/8 跳限制/诚实头→浏览器头重试/50,000 元素降级单测；7 搜索 + 5 抓取适配器请求与错误归类单测；`GenerateImage` 流式 20 MiB/50 MiB 中止、路径穿越拒绝、魔数校验与并发单回合计数单测。

### 7.2 集成测试

- 一次性临时 PG17 容器测试（`bash scripts/test-db.sh`）：
  - `inference_providers` 与 `system_settings` 6 个命名空间加密读写、激活服务商禁删（`409`）；
  - `WebProviderSettingsService` 咨询锁高并发 `round_robin` 游标无丢失、改密清空 `check` 与并发过期检查丢弃；
  - `UsageMeterService` 幂等写入、`unknown → known` 延迟升级、100,000 条样本下四维聚合 `P95 < 150 ms` 与四维守恒、已删 Bot 与子代理归并、历史 `NULL` 回填；
  - `TranscriptionService` AES-256-GCM 密钥轮换、换端点防带旧密、并发上限 2 返回 `429` 与 FFmpeg 白名单拒绝恶意播放列表。

### 7.3 端到端与黑盒对拍测试

- 4 大协议 + 38 预设本地 Mock 服务器全链路对话、工具调用、连通性测试与断流恢复黑盒测试；
- 企业双仓模型治理安全黑盒套件：验证所有模型/生图/网页/转写写测与用量明细路由返回 `403 enterprise_model_managed_by_hub`、Hub 断连零个人回退、员工只读用量 8 字段严格断言、`paused_needs_verification` 单一所有者与纪元校验；
- 生图/改图（Mock OpenAI/OpenRouter/Codex）→ `generated-images/` → 交付落盘 `assets` 表 SHA-256 去重端到端测试。

### 7.4 验证映射

| 需求 | 设计章节 | 验证方式 |
| --- | --- | --- |
| 需求 1（`FP-060`） | `design.md` §2.3.1、§3.1、§5.1 | `botseat-messaging` 四协议流式 Mock 对拍 + 错误分类单测 |
| 需求 2（`FP-061`） | `design.md` §3.1、§3.2.1、§3.3.1 | 38 预设完整性单测 + PG17 服务商 CRUD/禁删/分页发现集成测试 |
| 需求 3（`FP-062`） | `design.md` §2.3.2、§4.2.1、§4.2.2 | OAuth/DPoP 会话机测试 + `AccountPool` 冷却切槽与 `credentialRef` 单测 |
| 需求 4（`FP-063`） | `design.md` §2.3.3、§3.2.2、§6.3 | 7 搜索 + 5 抓取 Mock 测试 + PG 咨询锁并发轮询 + SSRF 防护单测 |
| 需求 5（`FP-064`） | `design.md` §2.3.4、§3.2.4、§6.4 | 生图/改图三适配器测试 + 16 张/20M/50M/路径/并发上限黑盒测试 |
| 需求 6（`FP-065`） | `design.md` §2.3.5、§3.2.2、§6.5 | 转写 3 模式测试 + 换端点密钥隔离 + 并发 2 限流 + FFmpeg 白名单测试 |
| 需求 7（`FP-066`） | `design.md` §2.3.6、§3.2.3、§4.2.3、§6.6 | `bash scripts/test-db.sh` 四维守恒、时区桶、历史回填与 10w 行性能测试 |
| 需求 8（企业治理红线） | `design.md` §2.1、§3.3.3、§5.3、§6.1 | 企业空间全路由 `403`、视图脱敏、Hub 断连 Fail-Closed 与 8 字段白名单黑盒测试 |

## 8. 风险与待确认项

### 8.1 风险

1. **Google AI Ultra 第三方试点策略与 DPoP Nonce 抖动**：Google 订阅 OAuth 强绑定 ECDSA P-256 `dpopKey` 且存在服务端 `use_dpop_nonce` 轮转与试点周期限制；实现时需内置 `use_dpop_nonce` 最多 2 次自动重试，并将 `SERVICE_DISABLED` / 月度限额用尽标记为不可重试直出清晰提示，同时在 UI 明确标注 `poweredBy: "pi"`。
2. **Rust HTML Readability 与超大型规范页内存峰值**：类似 WHATWG HTML 规范（>30 万 DOM 节点）的页面极易导致同步 DOM 解析 OOM 或阻塞 Tokio 线程；必须严格执行 50,000 节点硬门槛降级纯文本，且将重 CPU HTML 清洗放入 `tokio::task::spawn_blocking` 隔离线程池。
3. **跨容器密钥派生与换密钥重加密**：`inference_providers.credentials_enc`、`system_settings` 密文字段等所有加密数据的密钥派生与轮换统一引用 [Spec 002/docs/schema-and-migration.md](../002-核心领域模型与PG17数据库基座/docs/schema-and-migration.md) §三（`BOTSEAT_AUTH_SECRET` → HKDF-SHA256 派生独立 DEK 执行 AES-256-GCM 加密，并支持同密钥迁移与 `--source-secret-stdin` 换密钥重加密）；`computer` 在个人模式下按需经内部控制面或统一派生 DEK 解密，避免明文凭据落入普通环境变量或日志。

### 8.2 待确认项与已锁定对齐结论

1. **PG17 `model_usage_records` 已收归单一事实源（已锁定）**：`model_usage_records` 全部列（含 `owner_user_id TEXT`、`accounting_status`、`task_kind`、`runtime_engine = 'native'`、`cache_read_tokens`、`cache_write_tokens`、`reasoning_tokens`、`reported_to_hub_at`）及索引已全部纳入 `Spec 002` `0001_init.sql`，不再另建独立增量迁移文件。
2. **个人多账号池 UI 暴露粒度**：`AccountPool` 的后端数据模型与运行时多槽位容灾在本 Spec 完整就绪，桌面端/移动端首期是否同时开放多槽位管理表单，或先通过 CLI 管理并由 `Spec 012`/`Spec 014` 承接 UI，可在第五波客户端细化时确认。
