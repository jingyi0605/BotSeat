# Spec 009：实时语音与级联流式控屏

状态：Done（阶段 1～5 全部完成，第 2 轮独立 `/spec-review` 终审 `Go`）

## 概述

本 Spec 是 BotSeat Rust 轻量化重写工程第三波的多模态语音与实时控屏施工规格，覆盖 `Spec 001` 全量功能对账总表中的 **`FP-067` ～ `FP-070`**，在纯 Rust 后端（`botseat-core` / `botseat-db` / `botseat-messaging` / `botseat-server` / `botseat-worker` / `botseat-computer`）及可选本地语音服务（`voice-local` profile）上定义完整施工契约：

1. **单聊实时语音对话会话（`FP-067`）**：基于 `POST /api/v0/voice/sessions`、一次性重连票据与 `botseat-voice.v1` WebSocket 子协议，实现 20ms 单声道 Opus 全双工音频流（上行 48kHz→16kHz、下行 24kHz）、18 字节二进制音频帧、Energy VAD / Silero VAD v5 双端点检测、候选打断（`output.hold` / `output.resume`）与确定抢话（`barge_in`）、按住说话（Push-to-Talk）、1 秒前瞻/2 秒硬上限播放背压与字幕卡片闭环；
2. **多语音引擎独立路由与本地语音联调（`FP-068`）**：将 STT 与 TTS 解耦为独立阶段路由，原生支持 Volcengine（二进制 WS）、Deepgram（WS `linear16`）、Gemini（Live STT WS + Interactions SSE TTS）、OpenAI 兼容 HTTP 协议（multipart WAV + 流式 PCM/WAV 归一化重采样）与按需启用的可选 `voice-local` 本地离线容器（固定模型目录、SHA-256 校验、推理租约与 `release`/`balanced`/`resident` 保留策略）；提供 `localOnly` 纯本地隐私硬隔离、串行设置切换排空与连通性试听探测（`/check`）；
3. **群聊实时语音对话与发言权协调（`FP-069`）**：复用 `Spec 005` 群聊接力模型（`channel_rounds` / `channel_deliveries`）与 `voice_sessions.participant_bot_ids`，实现最多 6 名成员的群聊语音房间、语音点名（集体称呼与同音字折叠）、按 `@` 接力、被点名回合兜底、`SendToUserSpeech` 边写边读与 `unspokenRemainder` 差额补读、去 `@` 朗读及 `onAudible` + `waitForPlayback` 字幕音画同步；
4. **实时语音控屏与“普通实时语音 + 默认 LLM”级联流式控屏（`FP-070`）**：以统一 `RealtimeVoiceBrain` 抽象同时承载 **Gemini Live 原生全双工** 与 **Cascaded 默认 LLM 级联大脑**，统一调用 `botseat-computer` 控制面（`:8790`，与 `Spec 007` 对齐）的轻量多模态流式接口 `POST /v1/infer/stream`（NDJSON，`reasoning = off`），配合 `CascadedStreamParser` 逐行解析 `SAY:`/`ACT:`/`DONE` 实现边生成边播报/边控屏、最多 6 步 Observe-Plan-Act 续步、单帧视觉有界不变量、`vision_unsupported` 自动降级纯 AX 控件表、免模型 `<200ms` 急停词与高频即时指令、`NON_BLOCKING` 后台任务委派与 `voice-digest-silent` 10 分钟/挂断静默消化，以及完备的路由协商与失败原因码提示。

本 Spec 严格引用 [Spec 002 83 表单一事实源](../002-核心领域模型与PG17数据库基座/docs/schema-and-migration.md) 锁定的 PG17 物理表（`72 voice_sessions`、`73 voice_turns`、`03 system_settings` 命名空间 `voice`）与 `Spec 005`/`Spec 007` 领域模型，不新增冗余数据表或未登记列；默认核心部署拓扑严格为 `worker` + `computer` 2 容器，`worker` 仅以只读方式挂载共享卷 `botseat_voice_models:/voice-models:ro` 提供本地 Silero VAD v5 模型，`voice-local` 属显式按需启用的可选 `profile` 服务；企业空间严格遵守双仓规范，所有实时语音经 Hub 网关授权，隐藏员工端模型/语音自定义配置并禁用本机语音控屏。

## 文档导航

- 需求文档：[requirements.md](requirements.md) — 6 项核心功能需求（逐项映射 `FP-067` ～ `FP-070`、企业/隐私边界与阶段 5 全量复刻/桌面端极简重构）与 3 项非功能需求
- 设计文档：[design.md](design.md) — Rust Crate 分层架构、Opus/VAD/候选打断状态机、五类语音引擎与 `voice-local` 联调、群聊发言权协调、双脑实时控屏与级联流式协议、阶段 5 全量复刻与桌面端极简架构、错误处理、正确性属性与验证映射
- 任务清单：[tasks.md](tasks.md) — 分 5 阶段的人话版施工任务清单、明确边界与逐项验证门禁
- 补充文档：
  - [docs/protocol-and-api.md](docs/protocol-and-api.md) — HTTP REST、`botseat-voice.v1` WS 控制消息与 18 字节二进制帧格式、五类引擎线协议、`voice-local` 内网 API、`/v1/infer/stream` NDJSON 与错误码总表
  - [docs/README.md](docs/README.md) — 补充文档目录说明

## FP 覆盖速查表

| 对账编号 | 能力摘要 | 对应需求 | 对应设计章节 |
| --- | --- | --- | --- |
| `FP-067` | 单聊实时语音会话、Opus 全双工流、VAD/Silero VAD、候选/确定打断（barge-in）、PTT 与字幕卡片 | `requirements.md` 需求 1、需求 5 | `design.md` §2.3.1、§3.2.1、§3.2.2、§4.2.1、`docs/protocol-and-api.md` §1–§2 |
| `FP-068` | 多语音引擎独立 STT/TTS 适配（Volcengine / Deepgram / Gemini / 兼容协议 / `voice-local`）、`localOnly` 与模型生命周期管理 | `requirements.md` 需求 2、需求 5 | `design.md` §2.3.2、§3.2.3、§4.2.4、`docs/protocol-and-api.md` §3–§4 |
| `FP-069` | 群聊实时语音对话（多 Bot 成员选择、点名与 `@` 接力、被点名兜底、边写边读、去 `@` 朗读与字幕音画同步） | `requirements.md` 需求 3 | `design.md` §2.3.3、§3.1、§4.1、`docs/protocol-and-api.md` §1.1、§2.2 |
| `FP-070` | 实时语音控屏与“普通实时语音 + 默认 LLM”级联流式控屏（`/v1/infer/stream` 逐行动作流、无图 AX 降级、急停与后台委派、路由协商与失败原因提示） | `requirements.md` 需求 4、需求 5、需求 6 | `design.md` §2.3.4、§3.2.4、§4.2.3、§5.3、§8.1、`docs/protocol-and-api.md` §5–§6 |
| `FP-065`（扩展委托） & 阶段 5 桌面端闭环 | 语音设置双兼容、三态统一语音转写（扩展并接管 `Spec 008` `FP-065`）、单聊边写边读与慢工具旁白（`narrationModel`）、开场应答与多句问候、听写快捷键、桌面端极简语音 UI 与全双工 `libopus-wasm` 通话层 | `requirements.md` 需求 6 | `design.md` §1.3、§8.1、§8.2、`docs/protocol-and-api.md` §1.2、§2.2、§4 |

## 关键架构决策基线

1. **双容器基线不膨胀**：核心默认部署严格为 `worker` + `computer` 2 容器；`worker` 通过只读卷 `botseat_voice_models:/voice-models:ro` 加载 Silero VAD v5 模型文件；`voice-local` 仅作为 Docker Compose 显式按需可选服务（`profile: ["voice-local"]`），默认关闭、不暴露宿主端口、不持有聊天数据库或工作区权限。
2. **协议 100% 向前兼容**：延续 `botseat-voice.v1` 子协议、18 字节大端二进制帧头（Magic `0x4F56`）、48kHz 上行 / 24kHz 下行 20ms 单声道 Opus 与 `hello`/`ready` 能力交集协商，新旧桌面/移动端无缝互通。
3. **单一实时大脑抽象（`RealtimeVoiceBrain`）**：Gemini Live 与普通实时语音 + 默认 LLM 级联模式共用同一套 `LiveVoiceCoordinator`、`LiveVoiceScreen`、`LiveVoicePlayback` 与 `LiveVoiceDigestService`，所有控屏安全闸门（`Esc×2`/鼠标接管/高风险确认窗/密码框隔离/免模型急停词）保持唯一事实源。
4. **严格对齐 83 表单一事实源**：所有语音设置持久化于 `Spec 002` 的 `03 system_settings(namespace = 'voice')`（密钥独立 AES-256-GCM 加密，响应永不回传明文），会话与话轮严格落 `72 voice_sessions`（含 `owner_user_id TEXT`、`participant_bot_ids JSONB`、`provider_metadata JSONB`）与 `73 voice_turns`，一切表结构以 `002/docs/schema-and-migration.md` 为唯一权威。
5. **企业空间硬隔离**：企业空间禁止自定义语音模型、地址、密钥与本地模型管理，语音 STT/TTS 必须经 Hub 授权网关流转，且明确拒绝本机语音控屏（`screen_space_unsupported`）。
6. **纯 Rust 主进程 + 可选 Python `voice-local` Sidecar 例外**：核心后端主干（`botseat-core`/`db`/`messaging`/`server`/`worker`/`computer`）与 Silero VAD v5 ONNX 推理（`tract-onnx`）均以纯 Rust 实现；仅显式按需可选的 `docker/voice-local/` 容器作为已正式登记的架构例外采用 Python + `sherpa-onnx` Sidecar（不暴露宿主端口、零 DB 访问），具体论证见 `design.md` §1.3；桌面打包配置 `apps/desktop/src-tauri/tauri.conf.json` 显式放行 `'wasm-unsafe-eval'` 以保障 `libopus-wasm` 正常运行。
