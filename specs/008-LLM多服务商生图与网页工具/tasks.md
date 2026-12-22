# 任务清单 - LLM 多服务商网关、生图、网页工具与用量统计（人话版）

状态：Ready for Review（2026-12-22 架构增量修订）

> **2026-12-22 施工变更说明**：模型网关、OAuth/多账号池、生图与网页工具全部落位 `worker`（`botseat-messaging` / `botseat-server` / `botseat-worker`），不再依赖 `computer:8790`；任务 2.1 升级为 **方案 B1（纯 Rust `LlmGateway` Trait + `PureRustGateway` [企业 Hub / 标准直连] + `PiBridgeGateway` [封装 MIT `pi-ai` 经 Unix Socket 单向调用]）**；清理旧 Hub `OUTCOMEGO_*` / `pi` 兼容。

## 这份文档是干什么的

这份任务清单把 `FP-060` ～ `FP-066` 和企业空间模型治理红线拆成按依赖顺着就能干完的 6 个施工阶段，让人一眼看清：

- 先搭纯规则和数据底座，还是先接协议、工具与接口
- 每一步具体改哪些 Crate 和文件
- 哪一步明确先不做，免得越写越散
- 做完用哪条命令验出真结果

## 状态说明

- `TODO`：还没开始
- `IN_PROGRESS`：正在做
- `BLOCKED`：被外部问题卡住
- `IN_REVIEW`：已经有结果，等复核
- `DONE`：已经完成，并且已经回写状态
- `CANCELLED`：取消，不做了，但要写原因

规则：

- 只有 `状态：DONE` 的任务才能勾选成 `[x]`
- `BLOCKED` 必须写清楚卡在哪里
- `CANCELLED` 必须写清楚为什么不做
- 每做完一个任务，必须立刻回写状态

---

## 阶段 1：`botseat-core` 纯契约底座与 `botseat-db` PG17 仓储

- [x] 1.1 在 `botseat-core` 落地 38 预设声明式目录、错误分类器、任务分类函数与企业空间纯守卫
  - 状态：DONE
  - 这一步到底做什么：在零 IO 的 `crates/botseat-core` 里把全套静态数据与纯规则写全——38 个服务商预设与 7 个内置服务商表、协议后缀/自定义 ID 生成规则、16 个能力槽与 13 类模型错误分类器（重点分开 HTTP 429 瞬时限流与 HTTP 402 额度耗尽）、个人用量 `classify_usage_task_type`（`routine > cloud_computer > chat > other`）、企业 8 字段只读 Token 用量白名单裁剪器、企业视图脱敏函数以及生图/网页/转写纯校验函数。
  - 做完你能看到什么：所有容易写漏的边界规则（比如 38 预设无重名、企业态必拦 `403 enterprise_model_managed_by_hub`、未知 Token 绝不变成 0）全都在纯 Rust 单测和属性测试里跑通。
  - 先依赖什么：`Spec 002` 阶段 2（`botseat-core` 基础错误结构与空间模式枚举）
  - 开始前先看：
    - `requirements.md` 需求 1、需求 2、需求 7、需求 8
    - `design.md` §3.1「核心组件」、§5.1「错误类型」、§6.1、§6.2、§6.6
    - `docs/providers-and-contracts.md` §1、§2、§6
  - 主要改哪里：
    - `crates/botseat-core/src/inference/{mod.rs,presets.rs,errors.rs,reasoning.rs}`
    - `crates/botseat-core/src/model_governance/{mod.rs,guard.rs,usage.rs}`
    - `crates/botseat-core/src/web_tools.rs`
    - `crates/botseat-core/src/image_generation.rs`
    - `crates/botseat-core/src/transcription.rs`
  - 这一步先不做什么：不写 SQL、不发 HTTP 请求、不接具体协议 SSE 流。
  - 怎么算完成：
    1. `cargo tree -p botseat-core` 仍保持零网络/数据库/异步依赖；
    2. 38 预设表完整性、429 vs 402 分类、8 字段白名单裁剪与 `classify_usage_task_type` 全部单测和 `proptest` 全绿。
  - 怎么验证：
    - 执行 `cargo test -p botseat-core --all-targets && cargo clippy -p botseat-core --all-targets -- -D warnings`
  - 对应需求：`requirements.md` 需求 1（`FP-060`）、需求 2（`FP-061`）、需求 7（`FP-066`）、需求 8
  - 对应设计：`design.md` §2.2、§3.1、§5.1、§6.1、§6.2、§6.6

- [x] 1.2 在 `botseat-db` 实现 4 张核心表仓储、加密配置读写与 `model_usage_records` 聚合查询
  - 状态：DONE
  - 这一步到底做什么：严格复用 `Spec 002` `0001_init.sql`（83 表单一事实源）已锁定的 `inference_providers`、`system_settings`、`model_usage_records`（含 `owner_user_id TEXT`、`accounting_status`、`task_kind`、`runtime_engine = 'native'` 等全部列与索引）和 `assets` 物理表，不另建增量列迁移；统一引用 `Spec 002` §三 的 `BOTSEAT_AUTH_SECRET` HKDF-SHA256 密钥派生与换密钥重加密实现服务商 CRUD（含激活态禁删检查）、6 个 `system_settings` 命名空间读写（含 `pg_advisory_xact_lock(742310, 1)` 网页轮询原子游标）以及 `model_usage_records` 按 `invocation_id` 幂等落库、`unknown → known` 升级及四维查询。
  - 做完你能看到什么：拉起一次性临时 PG17 容器，4 张表的并发抢锁轮询、幂等入账和 10 万条用量聚合都能直接跑通并达标。
  - 先依赖什么：1.1、`Spec 002` 阶段 3（PG17 `0001_init.sql` 迁移骨架与密钥派生）
  - 开始前先看：
    - `requirements.md` 需求 2、需求 4、需求 6、需求 7、非功能需求 1、非功能需求 2
    - `design.md` §3.2「数据结构与 PG17 存储契约」、§4.1「数据关系」
    - `../002-核心领域模型与PG17数据库基座/docs/schema-and-migration.md`
  - 主要改哪里：
    - `crates/botseat-db/src/repos/inference_providers.rs`
    - `crates/botseat-db/src/repos/system_settings_models.rs`
    - `crates/botseat-db/src/repos/model_usage.rs`
    - `crates/botseat-db/tests/model_gateway_pg.rs`
  - 这一步先不做什么：不写 Axum HTTP 路由，不接外部上游 API，不另建 `0004_model_usage_and_providers.sql`。
  - 怎么算完成：
    1. 严格使用 `Spec 002` `0001_init.sql` 的 4 张表名与 6 个命名空间，零新建冗余配置表或增量迁移；
    2. 并发轮询游标零丢失、同 `invocation_id` 重复写入零双计、10 万行四维聚合 `P95 < 150 ms`。
  - 怎么验证：
    - 执行 `bash scripts/test-db.sh -p botseat-db --test model_gateway_pg`
  - 对应需求：`requirements.md` 需求 2（`FP-061`）、需求 4（`FP-063`）、需求 6（`FP-065`）、需求 7（`FP-066`）
  - 对应设计：`design.md` §3.2、§4.1

### 阶段检查

- [x] 1.3 阶段 1 检查点（纯规则与 PG17 底座验收）
  - 状态：DONE
  - 这一步到底做什么：确认核心契约、加密工具和 PG17 仓储都站稳，表结构、错误码和命名空间没有前后打架。
  - 做完你能看到什么：后面写协议适配器、网页/生图工具和 HTTP 路由时可以直接拿现成仓储和规则函数装配。
  - 先依赖什么：1.1、1.2
  - 开始前先看：`requirements.md`、`design.md`、`docs/providers-and-contracts.md`
  - 主要改哪里：仅修复本阶段发现的问题，不扩新需求
  - 怎么算完成：1. `botseat-core` 单测全绿；2. `botseat-db` 临时 PG17 集成测试全绿且 `EXPLAIN ANALYZE` 命中索引。
  - 怎么验证：执行 `cargo test -p botseat-core && bash scripts/test-db.sh -p botseat-db`
  - 对应需求：`requirements.md` 需求 1 ～ 8
  - 对应设计：`design.md` §3.1、§3.2、§4.1

---

## 阶段 2：四大 LLM 流式协议、模型目录发现、OAuth/DPoP 与个人多账号池（`FP-060`、`FP-061`、`FP-062`）

- [x] 2.1 在 `botseat-messaging` 实现统一 `LlmGateway` Trait、`PureRustGateway` 与 `pi-model-bridge`（方案 B1，2026-12-22 修订）
  - 状态：DONE
  - 这一步到底做什么：
    1. 在 `crates/botseat-messaging` 定义统一 `LlmGateway` Trait（`stream_turn`、`list_models`、`start_oauth`、`exchange_oauth`），输出标准化流事件（文本增量、7 档思考链增量、多模态图像输入、工具调用增量、结束原因与精确 Usage）并接入错误分类器（429 vs 402）与 `InferenceFallbackRecord`；
    2. 实现 **`PureRustGateway`**：覆盖企业 Hub 统一网关转发（Fail-Closed）与简单 OpenAI 兼容/本地端点纯 Rust 直连（企业模式绝不拉起 JS 进程）；
    3. 实现 **`PiBridgeGateway` + 极简 `pi-model-bridge`**（约 300 行 TS 封装 MIT `pi-ai`，仅监听本地 Unix Socket `/run/botseat/pi-bridge.sock`，按需懒启动 + 空闲自动回收）：直接复用 `pi-ai` 处理四大协议流式边角兼容、跨模型切换时的 Thinking Signature / 消息重写、ChatGPT Codex / Claude Pro/Max / Google AI Ultra 订阅 OAuth 与百款内置模型目录。
  - 做完你能看到什么：个人模式一键拥有成熟的百款模型协议、跨模型切换无 400 报错和全部主流订阅登录，且厂商改协议头时升级 `pi-ai` 即可跟进；企业模式 0 启动 `pi-model-bridge`，全走纯 Rust Hub 网关；业务循环与状态机 100% 留在 Rust 进程内，零双向跨语言工具回调。
  - 先依赖什么：1.3、`Spec 004` 任务 5.1（容器内 `pi-model-bridge` 托管骨架）
  - 开始前先看：
    - `docs/development/20261222-Rakazo能力集成决策与后续演进路线图.md` §2（决议 2）
    - `requirements.md` 需求 1（`FP-060`）、需求 3（`FP-062`）
    - `design.md` §2.3.1、§5.1、§5.3
  - 主要改哪里：
    - `crates/botseat-messaging/src/{gateway.rs,stream.rs,pure_rust_gateway.rs,pi_bridge_client.rs}`
    - `services/pi-model-bridge/`（极简 ~300 行 TS 协议桥）
    - `crates/botseat-messaging/tests/protocol_stream_parity.rs`
  - 这一步先不做什么：绝不把 `NativeAgentLoop` 或任何工具回调搬进 `pi-model-bridge`（保持严格单向调用）。
  - 怎么算完成：
    1. 4 大协议 + 2 个订阅变体及跨模型历史转换均通过 `LlmGateway` 契约测试；
    2. 429 / 402 / 401 / 503 错误归类与重试上限通过 Mock 对拍测试；
    3. 个人模式 `pi-model-bridge` 懒启动与空闲回收正常，企业模式断言桥进程数为 `0`。
  - 怎么验证：
    - 执行 `cargo test -p botseat-messaging --test protocol_stream_parity`
  - 对应需求：`requirements.md` 需求 1（`FP-060`）、需求 3（`FP-062`）
  - 对应设计：`design.md` §2.3.1、§3.1、§5.1

- [x] 2.2 实现模型目录自动发现、OpenRouter 上限/分层定价刷新、OAuth/DPoP 登录会话与 `AccountPool`
  - 状态：DONE
  - 这一步到底做什么：在 `botseat-messaging` 实现完整的服务商目录发现器（20 页分页、2 MiB 上限、过滤非对话模型、`catalog` 借用、`google-ai-ultra` 直读计划目录不查 `/v1beta/models`、OpenRouter 端点 `max_prompt_tokens` 与分段定价刷新）、5 态登录会话机（API Key + Codex/Claude/Google AI Ultra PKCE+RFC 9449 DPoP + `notices` 安全 `https:` 链接 + 15m 超时/30m 清理/64 上限）以及个人多账号池 `AccountPool`（优先级选槽、4 态健康与冷却自动探活、5 种 `credentialRef` 解析、故障切槽）。
  - 做完你能看到什么：连上 Mock 认证与目录接口，能走完 OAuth/DPoP 登录、自动发现模型、刷新 OpenRouter 上限，还能在 1 号账号吃 429/402 时秒切 2 号健康账号，冷却到期后自动恢复。
  - 先依赖什么：2.1
  - 开始前先看：
    - `requirements.md` 需求 2（`FP-061`）、需求 3（`FP-062`）
    - `design.md` §2.3.2、§4.2.1、§4.2.2、§6.2
    - `docs/providers-and-contracts.md` §1、§2
  - 主要改哪里：
    - `crates/botseat-messaging/src/catalog.rs`
    - `crates/botseat-messaging/src/auth_sessions.rs`
    - `crates/botseat-messaging/src/oauth_dpop.rs`
    - `crates/botseat-messaging/src/account_pool.rs`
    - `crates/botseat-messaging/tests/catalog_and_pool.rs`
  - 这一步先不做什么：暂不写服务端公开 REST 路由（留给阶段 5 统一接企业门禁）。
  - 怎么算完成：
    1. `google-ai-ultra` 目录直读零外部 `/v1beta/models` 请求，真实 PKCE + RFC 9449 DPoP 换 Token 与刷新轮换通过，DPoP 缺失 5 要素必拒；
    2. `AccountPool` 优先级排序、能力/图像输入筛选、429(60s)/402(30m)/401(禁用) 切槽与冷却恢复全绿。
  - 怎么验证：
    - 执行 `cargo test -p botseat-messaging --test catalog_and_pool`
  - 对应需求：`requirements.md` 需求 2（`FP-061`）、需求 3（`FP-062`）
  - 对应设计：`design.md` §2.3.2、§4.2.1、§4.2.2、§6.2

### 阶段检查

- [x] 2.3 阶段 2 检查点（LLM 网关核心验收）
  - 状态：DONE
  - 这一步到底做什么：把 `botseat-messaging` 四协议、目录发现、OAuth/DPoP 和多账号池整体跑一遍回归和 clippy，确保没有隐藏泄漏或死锁。
  - 做完你能看到什么：纯 Rust 模型网关底座已经完整可独立复用。
  - 先依赖什么：2.1、2.2
  - 开始前先看：`requirements.md` 需求 1 ～ 3、`design.md` §2.3.1、§2.3.2
  - 主要改哪里：仅修复本阶段问题
  - 怎么算完成：`botseat-messaging` 全部单测与 Mock 协议测试 100% 通过、零 clippy 告警。
  - 怎么验证：执行 `cargo test -p botseat-messaging && cargo clippy -p botseat-messaging --all-targets -- -D warnings`
  - 对应需求：`requirements.md` 需求 1 ～ 3（`FP-060` ～ `FP-062`）
  - 对应设计：`design.md` §2.3.1、§2.3.2、§4.2.1、§4.2.2

---

## 阶段 3：网页搜索与抓取多提供商调度及防 SSRF 抓取器（`FP-063`）

- [x] 3.1 实现 7 家搜索适配器、5 家抓取适配器与 `builtin` 防 SSRF/DNS Rebinding 抓取器
  - 状态：DONE
  - 这一步到底做什么：在 `worker` 侧 `botseat-messaging` 实现 7 家搜索提供商（Exa 含 503 最多 2 次指数退避、Brave 600 字/75 词限制与 422 坏键识别、Parallel、Firecrawl 500 字限制、Bing/SerpApi 200 空结果处理、Perplexity、DeepSeek）与 5 家抓取提供商（`builtin`、Exa 1,000 字摘录提示、Parallel、Firecrawl 403 拒爬识别与 PDF 页数提示、DeepSeek）；重点把 `builtin` 抓取器做扎实——每跳重定向（最多 8 跳）先解析 DNS 拦截私网/回环并固定 IP 建连、20 MiB 上限、诚实头→浏览器头重试、HTML 转 Markdown 保留表格/JSON-LD、超 50,000 元素降级纯文本、`pdftotext` 低权子进程、统一 100,000 字符截断与密钥脱敏。
  - 做完你能看到什么：不配任何 Key 时默认关闭搜索、用内置抓取安全读公开网页和 PDF，试图抓 `127.0.0.1` / `169.254.169.254` / 私有网段重定向一律当场拦下；配好任意搜索/抓取商都能产出统一结构，错误里绝对不漏 API Key。
  - 先依赖什么：1.3
  - 开始前先看：
    - `requirements.md` 需求 4（`FP-063`）
    - `design.md` §2.3.3「网页搜索/抓取调度与防 SSRF」、§6.3
    - `docs/providers-and-contracts.md` §3「网页搜索与抓取提供商协议表」
  - 主要改哪里：
    - `crates/botseat-messaging/src/web_tools/{mod.rs,public_url.rs,builtin_fetch.rs,search.rs,fetch.rs}`
    - `crates/botseat-messaging/tests/web_tools_and_images.rs`
  - 这一步先不做什么：暂不做服务端配置接口和咨询锁游标（放下一步 3.2）。
  - 怎么算完成：
    1. 7 搜索 + 5 抓取适配器请求/响应/错误映射单测全绿；
    2. SSRF/DNS Rebinding/8 跳限制/50,000 元素降级/100,000 字符截断/密钥 `[redacted]` 脱敏全部过关。
  - 怎么验证：
    - 执行 `cargo test -p botseat-messaging --test web_tools_and_images`
  - 对应需求：`requirements.md` 需求 4（`FP-063`）
  - 对应设计：`design.md` §2.3.3、§6.3

- [x] 3.2 实现服务端 `WebProviderSettingsService`（咨询锁轮询/故障转移）与 Hub 网页代理转发
  - 状态：DONE
  - 这一步到底做什么：在 `botseat-server` 落地 `GET/PATCH /api/v0/server-settings/web-providers`、`POST /api/v0/server-settings/web-providers/check` 以及内部凭据调度接口与企业 Hub 代理转发（`mode: "hub_proxy"` → `/v1/web/{search,fetch}`）；用 `pg_advisory_xact_lock(742310, 1)` 保护 `round_robin` 原子游标更新、改 Key 清空历史检查、并发检查期间 Key 变更自动丢弃过期结果，并接入企业 `403` 写/检拦截。
  - 做完你能看到什么：`failover` 按顺序切下一个、`round_robin` 每次只打一个并稳步推进游标、公开接口完全不吐明文 Key、企业态走 Hub 网关且禁止改配置。
  - 先依赖什么：1.2、3.1
  - 开始前先看：
    - `requirements.md` 需求 4（`FP-063`）、需求 8
    - `design.md` §2.3.3、§3.2.2、§3.3.2、§6.3
  - 主要改哪里：
    - `crates/botseat-db/src/repos/system_settings_models.rs`
    - `crates/botseat-server/src/model_gateway/web_providers.rs`
    - `crates/botseat-db/tests/model_gateway_pg.rs`
    - `tests/blackbox/spec008_llm_and_tools.rs`
  - 这一步先不做什么：不做前端设置页 UI（归属 `Spec 012`/`Spec 014`）。
  - 怎么算完成：
    1. 并发 16 协程拉取 `round_robin` 凭据游标推进精确无跳号；
    2. 改密清 `check`、禁删在用 Key、兼容旧 `selected` 字段与企业 `403` 拦截全部通过 PG17 集成测试。
  - 怎么验证：
    - 执行 `bash scripts/test-db.sh -p botseat-db --test model_gateway_pg web_providers_concurrent_round_robin_and_stale_check_discard`
  - 对应需求：`requirements.md` 需求 4（`FP-063`）、需求 8
  - 对应设计：`design.md` §2.3.3、§3.2.2、§3.3.2、§6.3

---

## 阶段 4：机器人生图/改图（`FP-064`）与离线语音备忘录转写（`FP-065`）

- [x] 4.1 实现 `ImageGenerationService`、`GenerateImage` 工具、三类生图适配器与垫图安全限制
  - 状态：DONE
  - 这一步到底做什么：在 `worker` 侧 `botseat-messaging` 实现 OpenAI（JSON 生成 + Multipart 改图）、OpenRouter（`input_references`）和 Codex OAuth（`gpt-image-2`）三类生图适配器，以及 `GenerateImage` 工具（垫图最多 16 张、单张 ≤ 20 MiB、总计 ≤ 50 MiB 流式边读边中止、PNG/JPEG/WEBP 魔数校验、`realpath` 根目录白名单含父 Bot 附件与头像、原子单回合合并计数 `1..=100`、300 秒超时失败绝不自动重试、写入 `generated-images/` 并返回对应回合交付提示）；在 `botseat-server` 实现 `GET/PUT /api/v0/server-settings/image-generation`、`POST .../test`（120s/130s 超时）、交付附件接入 `assets` 表 SHA-256 去重与企业态 Hub `/v1/images/{generations,edits}` 转发（`POST /api/internal/image-generation/execute`）。
  - 做完你能看到什么：开开关的 Bot 能文生图也能带最多 16 张垫图改图，超大/坏格式/路径越权图在发网前被秒拒，同回合并发调用不会突破单回合上限，关开关或规划线程里根本看不到该工具。
  - 先依赖什么：1.3、2.2
  - 开始前先看：
    - `requirements.md` 需求 5（`FP-064`）、需求 8
    - `design.md` §2.3.4「机器人生图/改图」、§3.2.2、§3.2.4、§6.4
    - `docs/providers-and-contracts.md` §4「生图工具与适配器契约」
  - 主要改哪里：
    - `crates/botseat-messaging/src/image_generation/{mod.rs,input_images.rs,adapters.rs,tool.rs}`
    - `crates/botseat-server/src/model_gateway/image_generation.rs`
    - `crates/botseat-messaging/tests/web_tools_and_images.rs`
    - `tests/blackbox/{spec008_llm_and_tools.rs,spec008_enterprise_governance.rs}`
  - 这一步先不做什么：不做蒙版局部重绘，不做单次生成多张图，不做单 Bot 独立生图模型。
  - 怎么算完成：
    1. 16 张/20 MiB/50 MiB 流式中止、路径越权、非 PNG/JPEG/WEBP 魔数、并发单回合计数与失败不重试全部有自动化测试通过；
    2. 清除生图模型联动清除改图模型、企业态写/测返回 `403` 且执行走 Hub `/v1/images/{generations,edits}` 网关。
  - 怎么验证：
    - 执行 `cargo test -p botseat-messaging --test web_tools_and_images && bash scripts/test-db.sh -p botseat-daemon --test spec008_llm_and_tools --test spec008_enterprise_governance`
  - 对应需求：`requirements.md` 需求 5（`FP-064`）、需求 8
  - 对应设计：`design.md` §2.3.4、§3.2.4、§6.4

- [x] 4.2 实现离线语音备忘录转写服务、FFmpeg 安全解码与端点密钥防误发
  - 状态：DONE
  - 这一步到底做什么：在 `botseat-server` 落地 `GET/PUT /api/v0/server-settings/transcription`、`POST .../models`、`POST .../check` 与 `POST /api/v0/transcriptions`，支持 `openai`（含 `gpt-transcribe*` 特殊表单字段）、`deepgram`（`/auth/token` 探测、仅筛 `batch === true` 模型、支持 `language=multi`）与 `openai-compatible`；严格落位 25 MiB / 5 分钟 / 并发 2 限流（`429 transcription_busy`）、120 s 超时、AES-256-GCM 密钥存储（仅吐 `>4` 字符时末 4 位）、换端点必须重填或显式删 Key、共享语音 FFmpeg 白名单管道解码（`-protocol_whitelist pipe`/`cache,pipe`、60s 分段拼接），以及企业态直走 Hub `/v1/audio/transcriptions` 并记 `not_applicable` 用量。
  - 做完你能看到什么：上传 WAV/M4A/WebM/MP3/OGG/FLAC 录音能直接转成文字，同时跑 3 个请求第 3 个立刻收到 `429`，改 `baseUrl` 不删旧 Key 会被拦下，企业模式自动切 Hub 转写并计量。
  - 先依赖什么：1.2
  - 开始前先看：
    - `requirements.md` 需求 6（`FP-065`）、需求 8
    - `design.md` §2.3.5「离线语音备忘录转写」、§6.5
    - `docs/providers-and-contracts.md` §5「离线语音转写契约」
  - 主要改哪里：
    - `crates/botseat-db/src/repos/system_settings_models.rs`
    - `crates/botseat-server/src/model_gateway/transcription.rs`
    - `docker/worker.Dockerfile`（补齐 `ffmpeg` 与 `poppler-utils`）
    - `tests/blackbox/spec008_llm_and_tools.rs`
  - 这一步先不做什么：不做全双工实时语音 WebSocket / Opus / VAD（归属 `Spec 009`）。
  - 怎么算完成：
    1. 3 种提供商协议、模型发现与连接探测、`apiKeySuffix` 掩码、换端点密钥隔离全部通过单测与集成测试；
    2. 并发上限 2、25 MiB 超限、空白音频 `422 no_speech`、FFmpeg 真实 WAV 正向解码与播放列表外链白名单拒绝、企业 Hub 转写记账全部通过。
  - 怎么验证：
    - 执行 `bash scripts/test-db.sh -p botseat-db --test model_gateway_pg transcription_settings_enforce_endpoint_secret_isolation && bash scripts/test-db.sh -p botseat-daemon --test spec008_llm_and_tools`
  - 对应需求：`requirements.md` 需求 6（`FP-065`）、需求 8
  - 对应设计：`design.md` §2.3.5、§6.5

### 阶段检查

- [x] 4.3 阶段 3–4 检查点（多模态工具与网页调度验收）
  - 状态：DONE
  - 这一步到底做什么：把网页搜索/抓取、生图/改图与离线语音转写三条工具链整体串测一次，确认密钥脱敏、体积限流和错误提示统一无漏网。
  - 做完你能看到什么：除聊天推理外，Bot 的全部工具级外部能力（搜网页、抓网页、画图改图、听写语音）都已完整跑通。
  - 先依赖什么：3.2、4.1、4.2
  - 开始前先看：`requirements.md` 需求 4 ～ 6、`design.md` §6.3 ～ §6.5
  - 主要改哪里：仅修复本阶段发现的问题
  - 怎么算完成：阶段 3 与阶段 4 全部单元和 PG17 集成测试全绿。
  - 怎么验证：执行 `cargo test -p botseat-messaging --test web_tools_and_images && bash scripts/test-db.sh -p botseat-daemon --test spec008_llm_and_tools`
  - 对应需求：`requirements.md` 需求 4 ～ 6（`FP-063` ～ `FP-065`）
  - 对应设计：`design.md` §2.3.3 ～ §2.3.5、§6.3 ～ §6.5

---

## 阶段 5：个人四维 Token 用量统计（`FP-066`）与全链路企业模型治理闭环

- [x] 5.1 打通全链路用量采集（推理/ACP/后台/生图/转写）与个人四维守恒聚合 API
  - 状态：DONE
  - 这一步到底做什么：在 `botseat-server`（真流式 ACP 代理边转发边提取 Usage、生图/转写记录用量）、`botseat-worker`（注册 `TranscriptProject` 队列消费 `usage.reported` 结合 `runs`/`bots` 落库、周期性 `enterprise-usage-flush` 批量上报 Hub，以及后台辅助推理落库 `task_kind = 'other'`；内部与上报统一使用规范化 `runtime_engine = "native" | "acp"`）与 `botseat-server`（`GET /api/v0/workspace/token-usage/details`、`GET /api/v0/workspace/token-usage`、`GET /api/internal/workspace/token-usage`）打通完整计量链路，实现按周期（含 `tzOffsetMinutes` 空桶补齐）、按模型（含历史 `runs` 回填）、按 Bot（子代理归并父 Bot、已删 Bot 标注、`__system__`）与按任务类型 4 维聚合。
  - 做完你能看到什么：发几条对话、跑一个例程、调一次云电脑和后台总结后，调 `/api/v0/workspace/token-usage/details` 能精确看到 4 个维度的数据，且四维之和一分不差等于总计，上游没给 Token 的记录明确标 `partial`/`unknown` 而绝不显示 0。
  - 先依赖什么：1.3、2.3、4.3
  - 开始前先看：
    - `requirements.md` 需求 7（`FP-066`）
    - `design.md` §2.3.6「个人四维用量聚合」、§3.2.3、§4.2.3、§6.6
  - 主要改哪里：
    - `crates/botseat-worker/src/{runtime.rs,usage_projection.rs}`
    - `crates/botseat-worker/tests/usage_projection_integration.rs`
    - `crates/botseat-server/src/model_gateway/{acp_proxy.rs,usage.rs}`
    - `crates/botseat-db/tests/model_gateway_pg.rs`
  - 这一步先不做什么：不做客户端 UI 弹窗与图表（归属 `Spec 012`/`Spec 014`）。
  - 怎么算完成：
    1. `ready`/`partial` 态四维 `totalTokens` 与 `invocationCount` 守恒断言及 10 万行 `P95 < 150ms` 实测 100% 通过；
    2. `unknown` 记录存 `NULL`、子代理归并父 Bot、已删 Bot 标注、旧空字段读时回填、Worker 消费 `usage.reported` 队列与周期性幂等上报 Hub 全部过关。
  - 怎么验证：
    - 执行 `bash scripts/test-db.sh -p botseat-db --test model_gateway_pg && bash scripts/test-db.sh -p botseat-worker --test usage_projection_integration`
  - 对应需求：`requirements.md` 需求 7（`FP-066`）
  - 对应设计：`design.md` §2.3.6、§3.2.3、§4.2.3、§6.6

- [x] 5.2 接入全套推理设置路由、HubModelClient、企业 403 门禁与副作用裁决端点
  - 状态：DONE
  - 这一步到底做什么：补齐 `botseat-server` 全部推理/预设/认证会话公开路由（`/api/v0/inference-provider-presets`、`/api/v0/inference-providers`、`POST /api/v0/inference-providers/:id/auth-sessions`、`GET/DELETE /api/v0/inference-provider-auth-sessions/:sid`、`POST /api/v0/inference-provider-auth-sessions/:sid/respond`、`/api/v0/server-settings{,/inference,/inference/test}`），在 `botseat-daemon` 个人空间注入 `PiModelBridgeSupervisor` 租约到 `RoutedLlmGateway`（企业空间绝对零启动）；同步落地企业专用 `HubModelClient`（`workspace-policy` 15s 缓存且缺 `policyConfirmed` 默认 Fail-Closed `false`、`authorize-invocation`、网关转发、复用统一 `post_hub_usage_reports` 批量幂等上报规范化 `runtimeEngine`、`me/token-usage` 8 字段白名单）、企业 `403 enterprise_model_managed_by_hub` 路由拦截与全视图脱敏（含 `GET /api/v0/settings` 与 Bot 视图），以及事务原子防重的 `POST /api/v0/runs/:id/verification` 单一所有者/纪元副作用裁决接口（恢复时入队 `bot-wake`）。
  - 做完你能看到什么：切到个人模式能完整增删测配 38 预设、自定义服务商与持久化 `AccountPool`；切到企业模式后，所有模型写/测/认证/明细口子全部硬拒 `403`，所有设置接口吐出零模型零服务商脱敏视图，断开 Hub 立刻 Fail-Closed 绝不偷跑个人模型，员工只能查到干干净净 8 个字段的本人 Token 用量。
  - 先依赖什么：2.3、4.3、5.1
  - 开始前先看：
    - `requirements.md` 需求 2、需求 3、需求 8
    - `design.md` §2.1、§3.3「接口契约」、§5.2、§6.1
    - `docs/providers-and-contracts.md` §6「HTTP/Hub 端点与企业门禁矩阵」
  - 主要改哪里：
    - `crates/botseat-server/src/model_gateway/{mod.rs,inference_routes.rs,hub_client.rs,acp_proxy.rs,usage.rs,image_generation.rs,web_providers.rs,transcription.rs}`
    - `crates/botseat-server/src/settings/sidebar.rs`
    - `crates/botseat-daemon/src/{main.rs,pi_bridge.rs}`
    - `tests/blackbox/spec008_enterprise_governance.rs`
  - 这一步先不做什么：不做企业离职交接、组织目录与跨员工委派（归属 `Spec 011`）。
  - 怎么算完成：
    1. 企业模式全量拦截清单 100% 返回 `403 enterprise_model_managed_by_hub` 且 `pi-model-bridge` 零启动；
    2. Hub 断连下推理/生图/搜索/抓取/转写全部 Fail-Closed，零访问本地 `inference_providers` 或个人凭据；
    3. `GET /api/v0/workspace/token-usage` 响应严格仅含 8 字段白名单，`POST /api/v0/runs/:id/verification` 拦住非所有者、旧纪元及并发重放（409）。
  - 怎么验证：
    - 执行 `bash scripts/test-db.sh -p botseat-daemon --test spec008_enterprise_governance`
  - 对应需求：`requirements.md` 需求 2（`FP-061`）、需求 3（`FP-062`）、需求 8
  - 对应设计：`design.md` §2.1、§3.3、§5.2、§6.1

---

## 阶段 6：全量黑盒对拍、性能验证与最终交付检查

- [x] 6.1 编写并运行 `Spec 008` 端到端黑盒对拍测试套件（覆盖 `FP-060` ～ `FP-066` 与企业红线）
  - 状态：DONE
  - 这一步到底做什么：补齐端到端黑盒测试，在真实 PG17 + 启动的 `botseat-server` / 真实 `botseat-daemon --role=all` 子进程 + 真实 `@mariozechner/pi-ai` `pi-model-bridge` + 本地 Mock 上游（4 协议 SSE、PKCE+DPoP OAuth、7 搜索/5 抓取、3 生图、3 转写、Mock Hub）上，把 `FP-060` ～ `FP-066` 全部主链路和异常/安全链路自动跑通一遍。
  - 做完你能看到什么：一条命令跑完整个 `Spec 008` 黑盒对拍，产出通过证据，不用靠肉眼点一遍祈祷没坏。
  - 先依赖什么：5.2
  - 开始前先看：
    - `requirements.md` 成功定义
    - `design.md` §7「测试策略」
  - 主要改哪里：
    - `tests/blackbox/spec008_llm_and_tools.rs`
    - `tests/blackbox/spec008_enterprise_governance.rs`
  - 这一步先不做什么：不再新增需求或改动已有协议字段。
  - 怎么算完成：
    1. 7 项 FP + 企业红线 + 真实 `botseat-daemon --role=all` 冒烟用例 100% 通过；
    2. `cargo clippy --workspace --all-targets -- -D warnings` 与 `cargo deny check licenses bans advisories` 全绿。
  - 怎么验证：
    - 执行 `bash scripts/test-db.sh -p botseat-daemon --test spec008_llm_and_tools --test spec008_enterprise_governance && cargo clippy --workspace --all-targets -- -D warnings && cargo deny check licenses bans advisories`
  - 对应需求：`requirements.md` 需求 1 ～ 8、非功能需求 1 ～ 3
  - 对应设计：`design.md` §7.1 ～ §7.4

### 最终检查

- [x] 6.2 `Spec 008` 最终检查点
  - 状态：DONE
  - 复核与验收记录：第 2 轮独立只读复核裁决 **`Conditional Go`**（0 P0 / 0 P1），且已全部收口 P2 放行建议（精确钉死 `@mariozechner/pi-ai` `0.73.1` + `bun.lock` 锁文件、全量多阶段 `worker.Dockerfile` 实测 `509 MB` 并对齐预算注释、个人非订阅 API Key 断桥优雅降级 `PureRustGateway`、10 万行四维聚合 20 采样严格 P95 = `123.53 ms`）。`usage.reported` 队列生产端投递方衔接纳入后续 Agent 循环联调追踪。
  - 这一步到底做什么：逐项对账 `FP-060` ～ `FP-066`、PG17 4 张表和企业治理红线，确认没有遗漏、漂移或未闭环的风险项。
  - 做完你能看到什么：`requirements.md`、`design.md`、`tasks.md`、`docs/providers-and-contracts.md` 与测试证据全部一一对应，达到交付门槛。
  - 先依赖什么：6.1
  - 开始前先看：
    - `requirements.md`
    - `design.md`
    - `tasks.md`
    - `docs/providers-and-contracts.md`
  - 主要改哪里：回写任务状态与最终验收记录，不追加新需求
  - 怎么算完成：
    1. `FP-060` ～ `FP-066` 每项均有对应实现任务与黑盒验证命令；
    2. 企业模型治理红线与双仓边界 100% 满足；
    3. 全部测试与静态检查命令全绿。
  - 怎么验证：
    - 核对 `design.md` §7.4 验证映射表并确认全部测试绿灯
  - 对应需求：`requirements.md` 全部需求（`FP-060` ～ `FP-066` + 需求 8）
  - 对应设计：`design.md` 全文
