# Spec 008：LLM 多服务商网关、生图、网页工具与用量统计

状态：Ready for Review（2026-12-22 架构增量修订）

> **2026-12-22 架构修订变更记录**
> 依据 [20261222-Rakazo能力集成决策与后续演进路线图](../../docs/development/20261222-Rakazo能力集成决策与后续演进路线图.md)，本 Spec 做以下 3 项核心修订：
> 1. **全量模型与工具网关迁回 `worker` 容器**：`ModelExecutionGateway`、OAuth/DPoP 登录会话、个人多账号池 `AccountPool`、`WebTools`（7 搜索 + 5 抓取）与 `GenerateImage` 全部从 `computer` 迁回 `worker`（`botseat-daemon` + `botseat-messaging`）。凭据永不进入沙箱、`Spec 009` 级联语音进程内直调无需跳 `computer:8790`、且 `sandbox=none` 单容器模式 100% 可用。
> 2. **确立方案 B1：Rust `LlmGateway` Trait + 轻量 `pi-model-bridge`（封装 MIT `pi-ai`）**：Rust 掌控 `NativeAgentLoop`、多账号池健康状态机、企业 Hub Fail-Closed 网关与计量；多厂商流式协议细节、跨模型历史消息/Thinking Signature 转换、ChatGPT/Claude/Google 订阅 OAuth 与百款内置模型目录交由同容器按需懒启动的 `pi-model-bridge`（Unix Socket `/run/botseat/pi-bridge.sock`，约 300 行 TS，**企业模式 0 进程不启动**，空闲自动回收）；简单标准端点与企业 Hub 网关仍走纯 Rust `reqwest` 直连。
> 3. **移除旧 Hub 过渡兼容**：删除 `OUTCOMEGO_*` / `x-outcomego-*` 兼容头与 `runtime_engine` 对老 Hub 上报 `"pi"` 的伪装映射。

## 概述

本 Spec 是 BotSeat Rust 轻量化重写工程（第三波）的**多服务商模型网关、生图改图、网页搜索抓取、离线语音转写与多维用量统计施工级规格**，全面承接 [Spec 001 总体规划](../001-BotSeat-Rust轻量化重写总体规划/README.md) 对账总表中的 **`FP-060` ～ `FP-066`**，并严格对齐 [Spec 002 核心领域模型与 PG17 数据库基座](../002-核心领域模型与PG17数据库基座/docs/schema-and-migration.md) 锁定的 4 张核心物理表与 6 个系统配置命名空间：

- **`inference_providers`**：内置与自定义 LLM 服务商注册表、协议格式、加密凭据（`credentials_enc`）与模型目录快照（`models_json`）
- **`system_settings`**：强类型 JSONB 命名空间配置，精准使用 `inference`、`image_generation`、`transcription`、`web_search`、`web_fetch`、`web_tool_providers`
- **`model_usage_records`**（表 77，含 `owner_user_id TEXT`、`accounting_status`、`task_kind`、`runtime_engine = 'native'` 等全部物理列，已统一收归 `0001_init.sql`）：个人与企业全链路幂等调用计量事实表（按 `invocation_id` 唯一键防重复入账，支撑个人四维聚合与企业 Hub 批量上报；2026-12-22 移除老 Hub `pi` 映射壳）
- **`assets`**（表 37）：SHA-256 内容寻址附件资产表（承接生图/改图成品的附件交付、去重存储与资料空间联动）

本 Spec 覆盖的 7 项核心能力与 1 项全局治理红线如下：

1. **四大 LLM 协议原生流式适配（`FP-060`）**：在 `botseat-messaging` 中以纯 Rust 原生实现 `openai-completions`（OpenAI Chat）、`openai-responses`（OpenAI Responses，含 `openai-codex-responses`）、`anthropic-messages`（Anthropic Messages）与 `google-generative-ai`（Google Gemini，含 `google-interactions` 订阅协议）四类流式推理适配，完整覆盖文本流、7 档思考链（`off`～`max`）、多模态图像输入、工具调用、上下文窗口与自动压缩阈值（`16,000+` / `50–95%`）以及 429 瞬时限流与 402 额度耗尽精准分流的错误分类。
2. **38 声明式服务商预设与自定义服务商管理（`FP-061`）**：以纯声明式清单内置 38 个国内外与本地模型服务商预设（17 家厂商直连 + 5 家云厂商 + 13 家中转/聚合平台 + 3 家本地引擎）及 7 个内置服务商（`openai-codex`、`claude-code`、`google-ai-ultra`、`openai`、`anthropic`、`openrouter`、`opencode`），支持自定义端点 CRUD、自动模型发现与分页、OpenRouter 端点上下文上限与分层定价刷新、无密钥本地端点（`botseat-no-auth`）、连通性最小测试与禁删激活服务商保护。
3. **多服务商 OAuth 浏览器登录、订阅认证与个人多账号池（`FP-062`）**：实现 5 态登录会话状态机（支持 `auth_url`、`device_code`、`manual_code`、`notices` 条款透传与 `poweredBy: "pi"` 来源标识），覆盖 ChatGPT Codex OAuth、Claude Code OAuth 与 Google AI Ultra（PKCE + RFC 9449 DPoP + `peruserquota` 计划目录直读）；在个人空间提供多账号池 `AccountPool`（优先级排序、能力/图像输入筛选、4 态健康跟踪与冷却自动探活、5 类 `credentialRef` 解析与故障自动切槽）。
4. **网页搜索与网页抓取多提供商调度（`FP-063`）**：覆盖 7 家搜索提供商（Exa、Brave、Parallel、Firecrawl、Bing/SerpApi、Perplexity、DeepSeek）与 5 家抓取提供商（内置防 SSRF/DNS Rebinding 抓取器、Exa、Parallel、Firecrawl、DeepSeek），支持 `failover`（故障转移）与 `round_robin`（事务咨询锁原子轮询）双策略、真实连通性检查、密钥脱敏与内容截断（100,000 字符内联上限）。
5. **机器人生图与改图能力（`FP-064`）**：实现全局生图模型与可选改图模型（默认继承生图模型）、单回合上限（`1..=100` 合并计数，失败不重试）、按 Bot 独立开关（默认关闭）、`GenerateImage` 工具及 OpenAI / OpenRouter / Codex 三类适配器；严格守住垫图安全边界（最多 16 张、单张 ≤ 20 MiB、总计 ≤ 50 MiB 流式中止校验、PNG/JPEG/WEBP 魔数校验与工作区/附件/头像路径限制）。
6. **离线语音备忘录转写（`FP-065`）**：支持 `openai`（含 `gpt-transcribe`）、`deepgram`（含 `multi` 与 `batch` 模型筛选）与 `openai-compatible`（含自托管本地转写），覆盖模型发现、连接校验、25 MiB / 5 分钟 / 并发 2 限流、FFmpeg 白名单管道安全解码与共享语音识别复用，以及更换端点防隐式带走旧密钥保护。
7. **个人空间多维 Token 用量统计（`FP-066`）**：打通主推理、ACP、后台辅助推理、生图与转写全链路计量采集，实现个人空间按周期（`today`/`7d`/`30d`/`current_month`/`all` + 时区偏移）、按模型、按 Bot（子代理归并父 Bot、已删 Bot 标注）与按互斥任务类型（`routine > cloud_computer > chat > other`）的四维守恒统计，严守“未知状态绝不伪造为零”。
8. **企业空间模型治理红线（贯穿 `FP-060` ～ `FP-066`）**：企业空间全面禁止添加、修改、测试或认证任何自定义/本地模型、生图、网页提供商与转写配置（一律返回 `403 enterprise_model_managed_by_hub`），视图全量隐藏模型设置，推理/生图/网页搜索抓取/转写全部强制经由 Hub 统一网关授权与转发（Fail-Closed，Hub 断连绝不回退个人模型），员工仅可见严格 8 字段白名单裁剪后的本人只读 Token 用量汇总。

## 文档导航

- 需求文档：[requirements.md](requirements.md) — 8 项核心功能需求（逐一映射 `FP-060` ～ `FP-066` 及企业空间治理红线）、3 项非功能需求与量化成功定义
- 设计文档：[design.md](design.md) — Rust Workspace 模块拓扑、PG17 表与 JSONB 精确映射、四大流式协议/多账号池/网页调度/生图/转写/用量统计核心架构、状态机、错误处理、6 条正确性属性与验证映射
- 任务清单：[tasks.md](tasks.md) — 人话版 6 阶段施工任务清单（逐项追踪 `FP-060` ～ `FP-066`，含依赖、改哪里、先不做什么与验收命令）
- 补充文档：
  - [docs/providers-and-contracts.md](docs/providers-and-contracts.md) — 38 个声明式服务商预设完整清单、7 个内置服务商、四大 LLM 协议线契约、7 搜索 + 5 抓取提供商协议表、生图/转写限制与全部 HTTP/8790/Hub 接口及企业门禁矩阵
  - [docs/README.md](docs/README.md) — 补充文档目录说明
