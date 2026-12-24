# 需求文档 - LLM 多服务商网关、生图、网页工具与用量统计

状态：Ready for Review（2026-12-22 架构增量修订）

> **2026-12-22 变更摘要**：`ModelExecutionGateway`、OAuth/DPoP、多账号池、`WebTools`、`GenerateImage` 全部迁回 `worker`（不再依赖 `computer:8790`）；采用方案 B1（Rust 统一 `LlmGateway` Trait + 同容器按需懒启动的 `pi-model-bridge` 封装 MIT `pi-ai`，企业模式 0 进程不启）；删除旧 Hub `OUTCOMEGO_*` / `pi` 兼容（详见 [路线图文档](../../docs/development/20261222-Rakazo能力集成决策与后续演进路线图.md)）。

## 简介

BotSeat 需要为个人自托管用户和企业空间员工提供统一、稳定、低开销的模型与多模态工具能力底座，同时解决既有 TypeScript 多包实现中暴露出的关键问题：

- **协议与生态碎片化**：国内外大模型服务商、订阅认证（ChatGPT Codex、Claude Code、Google AI Ultra）、本地推理引擎（Ollama、LM Studio、magpie）并存，协议差异（流式分片、思考链参数、工具调用、上下文上限、429 与 402 错误语义）需要沉淀为声明式数据与统一 Rust 流式抽象；
- **单账号与单网页源脆弱**：个人重度使用容易遭遇单账号限流/额度耗尽或单一搜索/抓取服务不可用，需要具备健康探测、冷却恢复与可预测调度策略的多账号池及多网页提供商调度；
- **多模态与成本失控风险**：机器人生图改图与离线语音转写按次计费，且涉及外部文件上传与二进制解码，必须提供严格的输入安全校验、单回合调用上限与显式开关；
- **用量黑盒与企业治理红线**：个人用户需要按周期、模型、Bot 与任务类型看清 Token 消耗；而企业空间则必须强制收敛到 Hub 统一网关，彻底隐藏并禁用一切本地/自定义模型配置，仅向员工开放严格白名单裁剪后的本人只读 Token 用量。

本 Spec 面向个人自托管所有者、企业空间员工与下游各客户端（Desktop / Web / Mobile / CLI），将 `FP-060` ～ `FP-066` 完整沉淀为纯 Rust 施工级需求。

## 术语表

- **System**：基于 Rust 轻量化重写后的 BotSeat 系统（本 Spec 涉及 `botseat-core`、`botseat-db`、`botseat-messaging`、`botseat-server`、`botseat-worker`、`botseat-computer`）。
- **四大 LLM 协议**：`openai-completions`（OpenAI Chat Completions）、`openai-responses`（OpenAI Responses，含订阅变体 `openai-codex-responses`）、`anthropic-messages`（Anthropic Messages）与 `google-generative-ai`（Google Gemini，含订阅变体 `google-interactions`）。
- **声明式服务商预设（Preset）**：纯数据驱动的 38 个模型服务商配置项（`vendor` / `cloud` / `relay` / `local`），仅记录标识、图标、协议端点、密钥页链接与可选目录借用关系，新增厂商无需修改业务代码。
- **AccountPool（个人多账号池）**：个人空间中同一服务商下按优先级（`priority` 升序）排列的多个 API Key / OAuth 凭据槽位，支持能力过滤、4 态健康追踪、冷却期自动探活与故障自动切槽。
- **WebToolSchedule（网页工具调度表）**：分别归属搜索（`search`）与抓取（`fetch`）的有序提供商列表、调度策略（`failover` / `round_robin`）及服务端原子轮询游标（`cursor`）。
- **生图模型 / 改图模型**：全局默认 `generateModel` 用于文生图，可选 `editModel` 依附于 `generateModel`；未单独指定 `editModel` 时改图自动继承 `generateModel`。
- **能力槽（Capability Slot）**：企业空间向 Hub 统一申请授权的 16 个标准化能力标识（`chat`、`planning`、`review`、`background`、`compression`、`automation`、`image_gen`、`image_edit`、`realtime_stt`、`realtime_tts`、`voice_narration`、`transcription`、`plugin`、`template_import`、`acp`、`cli`）。
- **Fail-Closed（故障闭锁）**：企业空间下若 Hub 不可达、策略未确认或授权拒绝，立即拒绝或暂停受影响调用，**严禁**静默回退到任何本地/个人模型、个人凭据或个人网页/转写配置。

## 范围说明

### In Scope

- `FP-060`：四大 LLM 协议原生 Rust 流式推理适配、思考链 7 档映射、多模态图像输入、多轮工具调用、上下文上限与自动压缩参数校验、13 类标准错误分类与退避重试边界；
- `FP-061`：38 个声明式服务商预设 + 7 个内置服务商目录、自定义服务商 CRUD、模型自动发现与分页、OpenRouter 端点提示词上限与分层定价、最小连通性测试与禁删激活服务商；
- `FP-062`：OAuth 浏览器登录/设备码/手动回调 5 态会话、ChatGPT Codex / Claude Code / Google AI Ultra（PKCE + RFC 9449 DPoP）订阅登录与本机凭据导入、`poweredBy: "pi"` 与 `notices` 条款透传、个人多账号池 `AccountPool` 与 5 类 `credentialRef` 解析；
- `FP-063`：7 家搜索提供商与 5 家抓取提供商（含内置防 SSRF/DNS Rebinding 抓取器）、`failover` / `round_robin` 调度、事务原子游标、真实连接检查、结果归一化与密钥脱敏；
- `FP-064`：全局生图/改图模型与单回合上限配置、按 Bot 开关、`GenerateImage` 工具、OpenAI / OpenRouter / Codex 三类适配器、垫图 16 张 / 20 MiB / 50 MiB 流式限制、路径与魔数安全、输出交付与 `assets` 衔接；
- `FP-065`：离线语音备忘录转写服务（`openai`、`deepgram`、`openai-compatible`）、模型发现与连接探测、25 MiB / 5 分钟 / 并发 2 限流、FFmpeg 白名单管道解码、密钥加密存储与端点切换密钥隔离；
- `FP-066`：全链路幂等用量计量（`model_usage_records`）、个人空间按周期/模型/Bot/互斥任务类型四维守恒聚合与历史回填；
- 企业空间全链路模型治理红线（`403 enterprise_model_managed_by_hub` 写/测/明细阻断、视图脱敏、Hub 统一授权/网关转发/批量上报、本人只读 8 字段 Token 用量、外部副作用 `paused_needs_verification` 裁决）。

### Out of Scope

- 实时全双工语音对话（Opus 音频流、VAD、打断、群聊语音与流式控屏），归属 `Spec 009`（`FP-067` ～ `FP-070`）；
- 插件市场、MCP 协议与第三方连接器框架本身，归属 `Spec 010`（`FP-071` ～ `FP-076`）；
- BotSeat Hub 服务端管理后台、企业计费结算与预算审批系统本身（由独立 Hub 仓库维护），以及新旧 Hub 跨代离职交接/组织协同，归属 `Spec 011`（`FP-077` ～ `FP-082`、`FP-097`）；
- 局部蒙版重绘、一次生图返回多张图片、单 Bot 独立生图模型覆盖。

## 需求

### 需求 1：四大 LLM 协议原生流式适配与精准错误分流（`FP-060`）

**用户故事：** 作为使用多种大模型的个人用户，我希望 BotSeat 原生流畅对接主流协议，支持思考链、识图与工具调用，并在遇到限流或网络抖动时准确区分可重试错误与额度耗尽，以便获得低延迟且不浪费额度的稳定推理体验。

#### 验收标准

1. WHEN 发起模型推理请求 THEN System SHALL 在 `worker` 的 `botseat-messaging` 中通过统一 `LlmGateway` Trait 完整支持 `openai-completions`、`openai-responses`（含 `openai-codex-responses`）、`anthropic-messages` 与 `google-generative-ai`（含 `google-interactions`）四大协议及跨模型历史/Thinking Signature 转换（个人模式优先通过同容器按需懒启动的 `pi-model-bridge` [封装 MIT `pi-ai`] 承载复杂多厂商协议与订阅 OAuth，企业模式与简单标准端点可直走纯 Rust `reqwest` 网关且企业模式绝不拉起 `pi-model-bridge`），统一输出标准化流事件（文本增量、思考增量、工具调用增量、结束原因与精确 Usage）。
2. WHEN 请求包含多模态图像输入、多轮工具声明或思考强度设置 THEN System SHALL 按目标协议准确编码图像块与工具调用，并校验所选 `reasoning` 属于该模型支持的档位集合（合法枚举 `off`、`minimal`、`low`、`medium`、`high`、`xhigh`、`max`）；对无档位模型将 `off` 视为省略该字段的哨兵而非强制禁用思考；对强制思考模型（如 Gemini 4 系列）拒绝 `off`。
3. WHEN 配置全局推理上下文参数 THEN System SHALL 校验 `contextWindowLimit` 为 `>= 16,000` 且不超过所选模型目录最大上下文窗口的安全整数，校验 `compactionThresholdPercent` 为 `50..=95`（默认 `90`）的安全整数。
4. WHEN 上游返回错误 THEN System SHALL 将错误归入标准化 `ModelErrorCategory` 并**严格区分**瞬时限流（HTTP `429` / `rate_limited`）与额度耗尽（HTTP `402` / `insufficient_quota` / `quota_exhausted`）：瞬时网络与每分钟限流遵循有界重试预算（尊重 `Retry-After` 上限），而月度限额用尽、模型不在计划内或鉴权失败 SHALL 立即终止单次尝试而不陷入盲目重试循环。
5. WHEN 推理调用发生多级配置回退（`routine` → `routine_default` → `role` → `bot` → `global`）THEN System SHALL 记录结构化 `InferenceFallbackRecord`（来源层级、目标层级、原请求模型与原因）并透传至运行结果与事件流。

### 需求 2：38 声明式服务商预设与自定义服务商全生命周期管理（`FP-061`）

**用户故事：** 作为个人自托管用户，我希望开箱即用选择国内外主流云厂商、中转平台或本地推理服务，也能添加任意兼容端点并自动拉取模型列表和测试连通性，以便零代码修改快速接入新模型。

#### 验收标准

1. WHEN 客户端请求 `GET /api/v0/inference-provider-presets`（个人空间）THEN System SHALL 返回全部 38 个声明式服务商预设（覆盖 17 个 `vendor`、5 个 `cloud`、13 个 `relay`、3 个 `local`，含 DeepSeek、Google Gemini、xAI、Mistral、Kimi 国际/国内、Zhipu GLM、Z.ai、MiniMax 国际/国内、StepFun 国际/国内、Xiaomi MiMo、LongCat、Qwen 国际/国内、Groq、Baidu Qianfan、Tencent Cloud TokenHub 国内/国际、Huawei Cloud MaaS、Volcengine Ark、Together AI、Fireworks、SiliconFlow 国内/国际、NVIDIA NIM、ModelScope、Ollama Cloud、Nous Portal、AiHubMix、PipeLLM、302.AI、CherryIN、OpenCode Go、magpie、Ollama、LM Studio），并保持 7 个内置服务商（`openai-codex`、`claude-code`、`google-ai-ultra`、`openai`、`anthropic`、`openrouter`、`opencode`）可用。
2. WHEN 添加预设服务商或自定义服务商（`POST /api/v0/inference-providers`）THEN System SHALL 按规则生成稳定 `providerId`（预设默认协议沿用 `preset.id`，同厂商切换其他协议追加 `-chat`/`-responses`/`-anthropic` 后缀；纯自定义生成 `custom-<slug>`，满足 `^[a-z0-9][a-z0-9._-]{0,127}$`），校验 `baseUrl` 为不含凭据/查询串/片段且不指向具体推理子路径（`/chat/completions`、`/responses`、`/messages`、`/models`）的 HTTP(S) 地址，对 `openai-*` 空路径自动补全 `/v1`，且仅允许 `openai-*` 协议启用 `noAuth: true`（使用占位键 `botseat-no-auth`）。
3. WHEN 拉取已连接服务商的模型目录 THEN System SHALL 自动适配各协议的 `/models` 分页协议（最多 20 页、响应体 ≤ 2 MiB、游标防环），自动过滤非对话模型（嵌入/转写/TTS/生图/审核等），借用预设 `catalog` 对应的内置思考档位与请求 quirks，并对 OpenRouter 校验 `output_modalities` 含 `text` 且 `supported_parameters` 含 `tools`、同时刷新单模型端点最低 `max_prompt_tokens` 上限与分段定价。
4. WHEN 执行 `POST /api/v0/server-settings/inference/test` 或保存模型选择（`PATCH /api/v0/server-settings/inference`）THEN System SHALL 支持不传体时测试已保存模型、传体时在应用前先行探测，返回 `{ ok, providerId, modelId, latencyMs | error }`；保存前校验服务商已连接、模型存在于目录、思考档位与上下文窗口合法。
5. WHEN 删除自定义服务商（`DELETE /api/v0/inference-custom-providers/:id`）或断开服务商连接（`DELETE /api/v0/inference-providers/:id`）THEN System SHALL 在该服务商仍被全局默认推理配置激活时拒绝删除（返回 `409`）；允许删除时同步清理 `inference_providers` 记录与加密凭据，不留孤儿密钥。

### 需求 3：多服务商 OAuth 订阅认证与个人空间多账号池（`FP-062`）

**用户故事：** 作为拥有订阅账号或多个 API Key 的个人用户，我希望通过浏览器 OAuth 或设备码安全连接 ChatGPT、Claude 与 Google AI Ultra 订阅，并在同一服务商下配置多个账号槽位自动容灾切换，以便提高额度弹性并避免登录态失效阻塞任务。

#### 验收标准

1. WHEN 发起服务商认证会话（`POST /api/v0/inference-providers/:id/auth-sessions`）THEN System SHALL 支持 `api_key` 与 `oauth` 两种方式，维护 5 态生命周期（`running`、`waiting`、`connected`、`failed`、`cancelled`），限制同服务商并发仅 1 个活跃会话、全局最多 64 个会话，未终态会话 15 分钟超时自动取消、终态会话 30 分钟后清理。
2. WHEN OAuth 登录过程产生交互提示或服务条款通知 THEN System SHALL 通过会话视图透传 `authorizationUrl`、`deviceCode`、`prompt`（`text`/`secret`/`select`/`manual_code`）、结构化 `notices`（仅允许无凭据的 `https:` 链接，最近 8 条）与兼容 `messages`；对 `google-ai-ultra` 标明 `poweredBy: "pi"` 归属标识，使用 PKCE + RFC 9449 DPoP（ECDSA P-256 `dpopKey` 绑定刷新令牌）校验 `peruserquota` scope，且目录发现直接读取计划模型目录而**绝不请求 `/v1beta/models`**。
3. WHEN 通过 CLI 导入本机已有订阅凭据（Codex / Claude Code / Google AI Ultra）THEN System SHALL 校验必需字段完整性（Google AI Ultra 必须同时具备有效 `access`、`refresh` 及五要素完整 `dpopKey` `{ kty, crv, x, y, d }`），缺失时忽略而非误报可用。
4. WHEN 个人空间同一服务商配置多个账号槽位（`AccountPool`）THEN System SHALL 将传统单账号无缝映射为 `priority = 0` 默认槽位，选槽时按 `priority` 升序 + `profileId` 字典序优先选择 `enabled = true`、`healthState = healthy`、满足目标能力与 `requiresImageInput` 条件的槽位；支持 5 种凭据引用方案（`default`（同时兼容存量单账号凭据输入写法）、`env:<VAR>`、`auth:<key>`、`file:<path>`、`inline:`/`api_key:`/`oauth:`）。
5. WHEN 个人账号槽位遭遇上游故障 THEN System SHALL 按错误类型精准更新健康态并自动 `failover` 至下一个健康槽位：HTTP `429` 标记 `rate_limited`（默认冷却 60 秒，优先采用 `Retry-After`）、HTTP `402`/额度耗尽标记 `quota_exhausted`（默认冷却 30 分钟）、HTTP `401/403` 标记 `auth_invalid`（永久禁用直至重登）；冷却时间届满后自动恢复为 `healthy` 参与探活。

### 需求 4：网页搜索与网页抓取多提供商调度与防 SSRF 保护（`FP-063`）

**用户故事：** 作为让 Bot 检索互联网信息的用户，我希望搜索与抓取分别配置多个提供商并支持故障转移或轮询，开箱即可安全抓取公开网页而不泄露密钥或触碰内网地址，以便获得高可用、抗封禁的网页信息获取能力。

#### 验收标准

1. WHEN 首次部署未配置网页提供商 THEN System SHALL 将网页搜索默认置为关闭（推荐 `exa` 但不自动启用），将网页抓取默认置为内置抓取器 `builtin`；配置支持 7 家搜索提供商（`exa`、`brave`、`parallel`、`firecrawl`、`bing-serpapi`、`perplexity`、`deepseek`）与 5 家抓取提供商（`builtin`、`exa`、`parallel`、`firecrawl`、`deepseek`），各工具独立保存密钥与检查结果。
2. WHEN 保存网页提供商配置（`PATCH /api/v0/server-settings/web-providers`）THEN System SHALL 支持完整的 `schedule { strategy: "failover" | "round_robin", providers: string[] }` 与旧客户端单选字段 `selected`（两者并存时校验 `selected === schedule.providers[0]`），拒绝重复提供商、未知提供商、缺少必填 API Key 的已启用提供商，以及仍在调度列表中的提供商删 Key 请求；修改任一提供商的 API Key 时 SHALL 自动清空其历史检查结果。
3. WHEN 运行时执行搜索或抓取调度 THEN System SHALL：
   - 在 `round_robin` 策略下通过 PostgreSQL 事务咨询锁原子推进持久化 `cursor`，单次工具调用**仅尝试 1 个**选定提供商，不做隐式同请求回退；
   - 在 `failover` 策略下严格按配置顺序依次尝试，前置失败后继续下一个，全部失败时返回包含各提供商安全脱敏摘要的失败结果；
   - 公开设置接口与日志、错误信息、工具返回值中**绝不暴露**明文 API Key（强制字符串脱敏 `[redacted]`）。
4. WHEN 执行搜索请求 THEN System SHALL 校验查询非空且 `<= 16,000` 字符（Brave 额外限 `<= 600` 字符且 `<= 75` 词、Firecrawl 额外限 `<= 500` 字符），单次请求超时 30 秒、响应体上限 5 MiB，Exa 遇到 HTTP `503` 时在总时限内最多指数退避重试 2 次；输出归一化去重至最多 10 条合法 HTTP(S) 无凭据 URL（标题 ≤ 500 字符、URL ≤ 8,000 字符、描述 ≤ 2,000 字符）。
5. WHEN 执行内置网页抓取（`builtin`）或第三方抓取 THEN System SHALL 校验 URL `<= 8,000` 字符、无内嵌用户名密码，在**每一跳重定向（最多 8 跳）前**执行 DNS 解析并校验全部 IP 为公网单播地址且固定连接目标 IP（防御 SSRF 与 DNS Rebinding）；单跳超时 20 秒、总超时 60 秒、原始与解压后字节上限 20 MiB；支持 gzip/deflate/br、`<meta refresh>`、诚实头失败/薄页面/质询页自动切换浏览器头重试 1 次、HTML 转 Markdown（保留数据表格/重复 div 矩阵/JSON-LD，超过 50,000 元素自动降级纯文本）、低权 `pdftotext` 提取 PDF，最终统一截断为 `100,000` 字符内联返回。
6. WHEN 执行连接检查（`POST /api/v0/server-settings/web-providers/check`）THEN System SHALL 使用已保存凭据执行真实搜索或抓取测试并将 `{ status: "passed" | "failed", message, checkedAt }` 落库；若检查期间该提供商密钥已被并发修改，SHALL 丢弃过期检查结果不覆盖新配置。

### 需求 5：机器人生图、改图与垫图安全限制（`FP-064`）

**用户故事：** 作为所有者，我希望按需为指定机器人开启生图与改图能力，灵活设置生图与改图模型及单回合调用上限，并防止越权读盘、超大图片撑爆内存或失败静默重复扣费，以便安全可控地使用 AI 图像创作。

#### 验收标准

1. WHEN 配置全局生图设置（`PUT /api/v0/server-settings/image-generation`）THEN System SHALL 支持保存 `model`（全局生图模型）、可选 `editModel`（仅在 `model` 非空时允许设置，未设置时 `effectiveEditModel = model`）与 `maxCallsPerTurn`（`null` 或 `1..=100` 整数）；清除 `model` 时自动同步清除 `editModel`；仅修改上限、清除配置或模型未变更时 SHALL 不要求 `computer` 实时在线；新增或变更模型时通过 `computer` 验证供应商已连接且受支持（`openai`、`openrouter`、`openai-codex` 及 `openai-*` 协议自定义服务商）。
2. WHEN 执行生图或改图连接测试（`POST /api/v0/server-settings/image-generation/test`）THEN System SHALL 按 `mode = "generate" | "edit"` 实际向目标模型发起 1 次请求（`edit` 使用内置示例图片），在 Computer 120 秒 / Server 130 秒超时内返回 `{ ok, message, durationMs }`。
3. WHEN 控制某 Bot 的生图权限 THEN System SHALL 对新建、模板导入及复制 Bot 默认关闭生图开关，且禁止 Bot 通过自身管理工具修改任何 Bot 的生图开关；仅当全局 `model` 已配置、Bot 开关开启、回合 `accessMode === "full"`、非 Outcome 规划线程，且若为子代理则属于 `executor` 或 `knowledgeWork`（沿用父 Bot 开关）时，向回合暴露 `GenerateImage` 工具。
4. WHEN 调用 `GenerateImage` 传入 `input_images`（垫图改图）THEN System SHALL 在发起外部请求前严格执行流式校验：数量 `1..=16` 张、单张 `<= 20 MiB`、总计 `<= 50 MiB`（读流超限立即中止，绝不无界缓冲）、二进制头魔数必须为 PNG / JPEG / WEBP、路径经 `realpath` 解析后必须位于当前工作区、归属 Bot（或子代理父 Bot）上传附件目录或 Bot/群组头像目录内，且始终保持原输入文件只读不变；若目标模型不支持改图或超张数上限，SHALL 返回明确失败原因而不丢弃输入图降级文生图。
5. WHEN 调用 `GenerateImage` 生成或修改图片 THEN System SHALL 在发起外部请求前检查并发安全的单回合合并计数（生图 + 改图不超过 `maxCallsPerTurn`，本地参数/路径/连接校验失败不计次），支持 `size`（`^\d{2,5}x\d{2,5}$`）与 `prompt`（`1..=32,000` 字符），通过对应适配器（OpenAI JSON/Multipart、OpenRouter JSON `input_references`、Codex OAuth JSON + `x-codex-image-turn-id`）发起请求，设置 300 秒超时且**失败绝不自动重试**；返回图经 ≤ 20 MiB 与 PNG/JPEG/WEBP 魔数校验后，写入 `workspace/generated-images/<clean-stem>-<timestamp>-<rand8>.<ext>`，并按回合上下文（直聊/富消息/定时自动化 `WakeParent`/子代理回传）返回精准交付提示，交付发送时经 `assets` 表 SHA-256 内容寻址存储去重。

### 需求 6：离线语音备忘录转写与凭据安全（`FP-065`）

**用户故事：** 作为希望通过语音快速输入消息的用户，我希望配置独立或复用统一语音体系的离线转写服务，安全保存密钥并在发送前检查和编辑识别文字，以便高效准确地完成语音听写。

#### 验收标准

1. WHEN 配置个人空间转写服务（`PUT /api/v0/server-settings/transcription`）THEN System SHALL 支持 `openai`（固定 `https://api.openai.com/v1`）、`deepgram`（固定 `https://api.deepgram.com/v1`）与 `openai-compatible`（校验无凭据/查询串/片段的 HTTP(S) `baseUrl`，密钥可选），校验 `language`（ISO 简码、空串自动检测或 Deepgram `multi`）；密钥以 AES-256-GCM 加密存储，公开视图仅返回 `hasApiKey` 与明文长度 `> 4` 时的末 4 位 `apiKeySuffix`；切换 `provider` 或 `baseUrl` 时若原已存密钥，**必须显式提供替换密钥或显式删除**，绝不把旧密钥隐式发送到新端点。
2. WHEN 执行转写模型发现（`POST /api/v0/server-settings/transcription/models`）与连通性检查（`POST /api/v0/server-settings/transcription/check`）THEN System SHALL 在不持久化草稿的前提下验证端点与凭据（Deepgram 额外调用 `/auth/token` 校验密钥并仅筛选 `batch === true` 离线模型），返回分级诊断 `{ level: "pass" | "warn" | "fail", status: "missing" | "ready" | "unverified" | "unavailable" | "invalid", detail }`；当 `Spec 009` 需求 6.2 的统一语音转写接管听写（`routing.transcribeNotes` 非 `None`）时，`GET /api/v0/server-settings/transcription` 返回当前语音 STT 合成视图，`PUT` 返回 `409 voice_transcription_managed`，`POST /check` 与 `POST /api/v0/transcriptions` 自动按三态语义复用共享 STT 管线（`Some(true)`）或返回 `503 transcription_not_configured`（`Some(false)`）。
3. WHEN 上传语音备忘录（`POST /api/v0/transcriptions`）THEN System SHALL 校验 MIME 类型（仅允许 WAV、WebM、M4A、MP3、MP4、OGG、FLAC）、全局并发上限为 2（超限返回 `429 transcription_busy`）、音频字节 `44 B ..= 25 MiB`（超限 `413 audio_too_large`，过短 `400 empty_audio`）与总超时 120 秒；结果文本上限 100,000 字符，空白结果返回 `422 no_speech`；音频文件仅在内存中转写不落盘为永久对话附件。
4. WHEN 共享 STT 管线需要解码容器音频 THEN System SHALL 使用严格受限参数调用 FFmpeg（`-protocol_whitelist pipe` 或 M4A 的 `cache,pipe`、`-format_whitelist` 白名单、`-t 301` 限制 5 分钟、转 16 kHz 单声道 s16le PCM、30 秒超时），严禁播放列表或容器引用服务器本地文件或外部网络地址；超过单批 60 秒上限的录音 SHALL 分片连续转写并拼接，绝不静默丢弃后半段。

### 需求 7：个人空间多维度模型 Token 用量统计（`FP-066`）

**用户故事：** 作为个人自托管用户，我希望在模型设置页和详情视图中清晰查看不同时间段、不同模型、不同 Bot 以及对话/例程/云电脑/后台任务各自的 Token 消耗，以便优化模型选型并掌控算力开销。

#### 验收标准

1. WHEN 个人或企业空间发生任意模型调用（主推理、ACP、后台辅助推理、生图、语音转写）THEN System SHALL 生成唯一 `invocation_id` 并幂等写入 `model_usage_records`（`runtime_engine` 严格按真实执行引擎记录并上报——原生推理记为 `native`，ACP 记为 `acp`，绝不进行任何伪装映射）：重复回放不双计；延迟回报允许将既有 `unknown` 记录升级为 `known`（企业模式同时重置 `reported_to_hub_at = NULL` 触发补报）；`accounting_status`（API 视图 `usageStatus`）为 `unknown` 或 `not_applicable` 时，Token 计数列 SHALL 严格存为 `NULL`，**绝不伪造为 `0`**。
2. WHEN 写入个人空间调用计量记录 THEN System SHALL 同步采集实际命中的 `provider_id`、`model_id` 与归一化互斥 `task_kind`（API 视图 `taskType`，严格按优先级 `routine > cloud_computer > chat > other` 归类，禁止包含消息正文或工具参数），且后台辅助推理（规划、分诊、摘要、压缩等）写入失败时仅记录结构化告警、绝不阻塞主业务流程。
3. WHEN 查询个人空间四维详细用量（`GET /api/v0/workspace/token-usage/details`）THEN System SHALL 校验 `period`（`today` / `7d` / `30d` / `current_month` / `all`，默认 `30d`）与 `tzOffsetMinutes`（`-840..=840` 整数，默认 `0`），按本地时区补齐空时间桶（`today` 按小时、`7d`/`30d`/`current_month` 按天、`all` 按首条记录所在月至当月），并返回 `summary`、`byPeriod`、`byModel`、`byBot`（子代理归并至父 Bot，已删 Bot 标记 `deleted: true`，无 Bot 无 Run 归入 `__system__`）与 `byTaskType`（固定 4 项顺序输出）；对历史 `provider_id`/`model_id`/`task_kind` 为空的旧记录，通过 `LEFT JOIN runs` 读时回填兼容。
4. WHEN 计算汇总状态与占比 THEN System SHALL 严格区分 4 种状态：`empty`（0 次调用）、`ready`（全部已知或存在已知且无未知）、`partial`（既有已知又有未知，提示 `unknownInvocationCount`）、`unknown`（有调用但全部未知，Token 数值全部为 `null`）；在 `ready` 与 `partial` 下，四维 `totalTokens` 与 `invocationCount` 之和必须各自严格守恒等于 `summary`。
5. WHEN 通过 CLI 或通用接口查询个人/企业摘要（`GET /api/v0/workspace/token-usage`、`GET /api/internal/workspace/token-usage`）THEN System SHALL 保持既有路径与 `cache-control: no-store` 契约，不破坏外部脚本与客户端兼容性。

### 需求 8：企业空间模型治理红线与 Fail-Closed 隔离（贯穿 `FP-060` ～ `FP-066`）

**用户故事：** 作为企业管理员与企业员工，我希望企业空间彻底消除员工私配或旁路调用外部/本地模型的可能，所有模型、生图、网页与转写能力统一经由 BotSeat Hub 授权与计量，同时员工仅能查看本人的只读 Token 用量汇总，以便满足企业安全合规与统一成本治理要求。

#### 验收标准

1. WHEN 系统处于企业空间（`space_kind = enterprise`）且客户端调用任意模型/生图/网页提供商/转写配置写入、测试、认证会话或个人用量明细端点（包含 `worker` Server 侧 `/api/v0/inference-providers*`、`/api/v0/inference-provider-auth-sessions/*`、`/api/v0/server-settings/{inference,image-generation,web-providers,transcription}*`、`/api/v0/workspace/token-usage/details`；注：原 Computer `8790` 侧 `POST /v1/infer`、`POST /v1/infer/stream`、`/v1/inference/*`、`/v1/image-generation/*` 端点已由 2026-12-22 架构演进取代——全量模型与工具执行面迁回 `worker`，`8790` 不再暴露任何模型配置或执行入口，全部拦截由 `worker` 统一强制执行）THEN System SHALL 一律返回 HTTP `403` 且错误码 `enterprise_model_managed_by_hub`，绝不落库或读取本地凭据文件。
2. WHEN 企业空间返回设置与业务视图（`GET /api/v0/server-settings`、`GET /api/v0/inference-provider-presets`、`GET /api/v0/settings`、Bot/Routine/OutcomeThread/Feature/Task/ImageGeneration/Transcription/Voice 视图）THEN System SHALL 自动脱敏隐藏全部模型、服务商、密钥与覆盖字段（`providers: []`、`models: []`、预设返回 `[]`、`inference.providerId = "hub-managed"`），且在 `GET /api/v0/workspace/model-policy` 返回 `allowModelConfiguration: false`、`hideModelSettings: true`、`modelSourceMode: "hub_managed"`。
3. WHEN 企业空间执行推理、生图/改图、网页搜索/抓取或语音转写 THEN System SHALL 强制经由 Hub 授权接口（`POST /api/v1/models/authorize-invocation`）获取短期执行租约并转发至 Hub 统一网关（`/api/v1/models/gateway/v1/{chat/completions,images/generations,images/edits,audio/transcriptions,web/search,web/fetch}`），调用完成后按 `invocation_id` 幂等批量上报至 `POST /api/v1/models/usage-reports`；若 Hub 不可达、租约无效或策略未确认（`policyConfirmed = false`），SHALL 严格 Fail-Closed 返回 `hub_unreachable` / `policy_unconfirmed`，**严禁**回退到个人服务器、个人模型或本地密钥。
4. WHEN 企业员工查询 Token 用量（`GET /api/v0/workspace/token-usage`）THEN System SHALL 通过严格 8 字段白名单裁剪器输出 `PersonalEnterpriseTokenUsageView`（仅允许 `spaceMode`、`spaceId`、`status`、`totalTokens`、`inputTokens`、`outputTokens`、`windowLabel`、`updatedAt`），从结构上禁止返回任何 `providerId`、`modelId`、`account`、`cost`、`budget`、`quota` 或他人数据；Hub 不可达时返回 `status: "unknown", totalTokens: null`。
5. WHEN 企业空间调用因挂起外部副作用进入 `paused_needs_verification` 状态 THEN System SHALL 仅允许该 Bot 当前有效所有权纪元（`ownership_epoch`）的唯一所有者调用 `POST /api/v0/runs/:id/verification` 提交 `verified_continue`、`no_effect_retry` 或 `terminate` 裁决，冻结/交接中 Bot 或非所有者请求一律返回 `403`/`409`。

## 非功能需求

### 非功能需求 1：性能与资源边界

1. WHEN `botseat-messaging` 流式解析四大 LLM 协议 SSE 事件 THEN System SHALL 以零额外缓冲拷贝的方式逐事件转发，首 Token 网关转发开销 `< 2 ms`；自定义/内置模型目录拉取单次超时 `<= 8 s`、响应体硬上限 `2 MiB`。
2. WHEN 执行个人空间四维用量查询（`GET /api/v0/workspace/token-usage/details`）且单库累计 100,000 条 `model_usage_records` THEN System SHALL 依托复合索引在 `P95 < 150 ms` 内返回完整四维聚合结果。
3. WHEN 执行垫图加载、网页下载或语音转写上传 THEN System SHALL 全程流式限流（垫图单张 20 MiB/总计 50 MiB、网页 20 MiB/单条搜索响应 5 MiB、语音 25 MiB 且并发上限 2），绝不发生无界内存膨胀。

### 非功能需求 2：安全性与可靠性

1. WHEN 持久化或传输任何 API Key、OAuth Refresh Token、DPoP 私钥或 Hub 内部令牌 THEN System SHALL 使用 AES-256-GCM 静态加密存储（`credentials_enc` / 加密 JSONB 字段），严禁写入明文日志、错误响应、工具返回、事件流或客户端响应。
2. WHEN 执行内置网页抓取或第三方回调链接透传 THEN System SHALL 严格校验公网单播 IP（防 SSRF / DNS Rebinding / 内网探测）、仅允许无凭据 HTTP(S) URL，并确保 OAuth 通知链接仅接受安全 `https:` 地址。
3. WHEN 遭遇并发更新（网页轮询游标、连接检查写回、相同 `invocation_id` 重复上报、同回合并发多次生图）THEN System SHALL 通过数据库唯一约束、事务咨询锁与原子计数器保证零竞态、零双计与零超限。

### 非功能需求 3：可维护性与可观测性

1. WHEN 新增一家符合三大标准协议的 LLM 服务商或新的网页提供商 THEN System SHALL 支持通过向声明式预设表追加元数据（或实现单一 Rust Adapter Trait）完成接入，不改动路由与核心调度主干。
2. WHEN 发生推理故障、账号切换、网页故障转移、生图调用或企业门禁拦截 THEN System SHALL 输出结构化 `tracing` 日志（含 `invocation_id`、`space_mode`、`capability`、`provider_id`、错误分类与耗时，不含任何敏感内容或凭据）。

## 成功定义

- `FP-060` ～ `FP-066` 全部 7 项能力及企业空间模型治理红线均具备可运行的纯 Rust 实现并通过对应单测、临时 PostgreSQL 17 集成测试与协议级 Mock 对拍测试；
- 38 个声明式服务商预设 + 7 个内置服务商加载、4 大 LLM 协议流式对拍、OAuth/DPoP 与多账号池切槽、7 搜索 + 5 抓取提供商调度与防 SSRF 测试、生图/垫图限制测试、语音转写与四维用量守恒测试 100% 通过；
- 企业空间安全回归 100% 通过：全部模型配置写/测/明细端点返回 `403 enterprise_model_managed_by_hub`，Hub 断连零个人模型回退，员工只读用量严格满足 8 字段白名单零泄露。
