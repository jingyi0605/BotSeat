# 补充文档：实时语音与级联流式控屏协议及接口契约

> 本文档为 `Spec 009（FP-067 ～ FP-070）` 的施工级接口与线协议详表。所有对外 HTTP 路由统一以 `/api/v0/...` 为稳定前缀（同时兼容 `/api/...` 路由映射），且全部语音接口响应均强制携带 `Cache-Control: no-store`。

---

## 1. HTTP REST 接口契约（`botseat-server`）

### 1.1 实时语音会话管理

| 端点 | 方法 | 鉴权与守卫 | 核心请求/响应契约 |
| --- | --- | --- | --- |
| `/api/v0/voice/sessions` | `POST` | 所有者会话 + 企业能力头 + Bot/频道所有权守卫 | **请求**：`{ botId, channelId, clientPlatform: "macos"\|"windows"\|"ios"\|"android", clientInstanceId (8..200), timeZone?, provider?, participantBotIds? (≤6) }`。<br>**响应（201）**：`VoiceSessionTicketView`（含 `id`, `botId`, `channelId`, `participantBotIds?`, `provider`, `status: "created"`, `expiresAt`, `input`/`output` Opus 配置, `limits: { maxSessionMs: 1800000, maxTurnMs: 60000 }`, `routeSummary?`, `path: "/api/v0/voice/sessions/:id/stream"`, `protocols: ["botseat-voice.v1", "ticket.<opaque>"]`）。 |
| `/api/v0/voice/sessions/:id` | `GET` | 所有者会话 + 语音会话 Bot 所有权守卫 | 返回 `{ session: VoiceSessionView, turns: VoiceTurnView[] }`（按 `created_at ASC` 排序）。 |
| `/api/v0/voice/sessions/:id` | `DELETE` | 所有者会话 + 语音会话 Bot 所有权守卫 | 立即关闭活动连接、释放租约与快照、更新 `voice_sessions.status = 'ended'`，返回 `{ ok: true }`。 |
| `/api/v0/voice/sessions/:id/tickets` | `POST` | 所有者会话 + 语音会话 Bot 所有权守卫 | 为未结束且快照仍有效的会话签发新的一次性重连票据（`VoiceSessionTicketView`）；已结束返 `409 voice_session_ended`，快照失效返 `409 voice_session_expired`。 |
| `/api/v0/voice/sessions/:id/stream` | `GET` (WS Upgrade) | 子协议 `botseat-voice.v1` + 一次性 `ticket.<opaque>` + `Origin` 校验 | 原子消费票据后升级 WebSocket；票据无效/过期/Origin 不匹配返 `403`，设置切换中或已吊销返 `409`。 |

### 1.2 语音设置、连通性探测与本地模型管理

| 端点 | 方法 | 空间限制 | 核心请求/响应契约 |
| --- | --- | --- | --- |
| `/api/v0/server-settings/voice` | `GET` | 个人全量 / 企业脱敏 | 返回 `VoiceSettingsView`（`enabled`, `realtimeMode`, `defaultProvider`, `providers`, `sttModel`, `ttsModel`, `voice`, `language`, `narrationModel`, `capabilities`, `interaction`, `routing`, `effectiveRoute`, `workspaceScope`）；所有密钥仅返回 `configured` 与最多末 4 位后缀。 |
| `/api/v0/server-settings/voice` | `PUT` | 仅个人（企业返 `403`） | 写入 `system_settings(namespace='voice')`。同时兼容嵌套 `providers.*` 与扁平顶层字段（`volcengineApiKey`/`geminiApiKey`/`deepgramApiKey`/`volcengineBaseUrl`/`volcengineSttUrl`/`volcengineTtsUrl`/`volcengineSttResourceId`/`volcengineTtsResourceId`/`deepgramBaseUrl`）；响应同时返回 `sttUrl`/`ttsUrl`/`sttResourceId`/`ttsResourceId` 与 `capabilities.voiceTranscription`（个人空间恒 `true`）。`interaction: null` 恢复默认；`routing: null` 恢复旧组合并清除兼容密钥；密钥省略保留、`null` 清除、非空加密替换。触发串行切换与不合规会话吊销。 |
| `/api/v0/server-settings/transcription` | `GET` / `PUT` / `POST /check` | 仅个人（企业返 `403`） | 统一语音转写三态委托（扩展 `Spec 008` `FP-065`）：当 `routing.transcribeNotes` 未设置（`None`）时走原 `ModelSettingsRepo` 独立配置；当设为 `Some(true)` 或 `Some(false)` 时，`GET` 返回当前语音 STT 合成视图，`PUT` 一律返回 `409 voice_transcription_managed`（引导在语音设置页统一修改），`POST /api/v0/transcriptions` 在 `Some(true)` 时经 FFmpeg 白名单分段委托语音 STT、在 `Some(false)` 时返回 `503 transcription_not_configured`。 |
| `/api/v0/server-settings/voice/check` | `POST` | 仅个人（企业返 `403`） | **请求**：`{ stage: "stt" \| "tts", preview?: boolean }`。<br>**响应**：普通返回 `{ stage, ok, latencyMs, code, message? }`；当 `stage="tts" && preview=true` 且成功时直接返回 `200 audio/wav`（24kHz 单声道 PCM16 WAV）。10s 超时，零创建会话/消息/Run。 |
| `/api/v0/server-settings/voice/models` | `GET` | 仅个人（企业返 `403`） | 代理 `voice-local` `GET /models`，返回 `{ available, health, catalogVersion, retention, error?, models: VoiceLocalModelView[] }`。 |
| `/api/v0/server-settings/voice/models/actions` | `POST` | 仅个人（企业返 `403`） | **请求**：`{ modelId, action: "download"\|"cancel"\|"warm"\|"unload" }`。<br>**响应**：代理至 `voice-local` 返回 `202` 与最新模型状态；活跃占用卸载返 `409 voice_model_in_use`，未知 ID 返 `404 voice_model_not_found`，未运行返 `503 voice_local_unavailable`。 |
| `/api/internal/voice/reply-ready` | `POST` | 内部控制面 Bearer `BOTSEAT_CONTROL_TOKEN` | 助手回复落库回调：`{ sessionId, channelId, botId, turnId, messageId, text, runId? }`。单聊若该 `runId` 已存在边写边读流式轨道，则按 `unspoken_remainder` 差额补读并下发 `replaces: "stream:<runId>:fallback:<runId>"`；同时单聊 `BotWake` 负载透传 `voiceSpeech: true`、`voiceNarration: true` 与 `narrationModel`。 |

---

## 2. WebSocket 协议：`botseat-voice.v1`

### 2.1 二进制音频帧布局（18 字节大端头 + Opus 载荷）

- 常量约束：`VOICE_PROTOCOL_VERSION = 1`、`VOICE_FRAME_HEADER_BYTES = 18`、`VOICE_MAX_FRAME_BYTES = 1500`、`VOICE_MAX_OPUS_PACKET_BYTES = 1275`、`VOICE_FRAME_MS = 20`、`VOICE_INPUT_SAMPLE_RATE = 48000`、`VOICE_OUTPUT_SAMPLE_RATE = 24000`。
- 帧头：`[0..2] 0x4F56` | `[2] version=1` | `[3] kind (1=input, 2=output)` | `[4..8] generation (u32 BE)` | `[8..12] sequence (u32 BE)` | `[12..16] timestampMs (u32 BE)` | `[16..18] payloadLength (u16 BE)` | `[18..18+payloadLength] Opus packet`。
- 连接保护：WS `maxPayloadLength = 1500`（二进制帧） / 控制 JSON ≤ `64 KiB`、`backpressureLimit = 2 MiB`、`idleTimeout = 60s`、输入队列硬上限 `50` 帧。

### 2.2 控制消息信封与全量消息表

所有 JSON 文本消息必须包含信封 `{ "version": 1, "sessionId": "<uuid>", "sequence": <单调递增非负整数> }`；客户端 `sequence` 未严格递增直接以 `1008` 关闭。

#### 客户端 → 服务端（`VoiceControlMessage`）

| `type` | 通道 | 关键字段 | 行为说明 |
| --- | --- | --- | --- |
| `hello` | 顺序队列 | `echoCancellation: bool`, `features?: VoiceFeature[]`, `inputMode?: "open"\|"hold"` | 握手初始化编解码器、协商能力交集、按策略连接 `GeminiLiveSession` / `CascadedVoiceBrain` / Classic 并回复 `ready` |
| `client_ready` | 顺序队列 | — | 客户端音频播放就绪信号（首次连接可触发问候） |
| `ping` | **快速通道** | — | 立即回复 `pong` |
| `playback.ack` | **快速通道** | `generation: u32`, `frameSequence: u32` | 推进播放确认游标并唤醒前瞻派发与 `waitForPlayback` |
| `stop` | **快速通道** | — | 停止当前输出代次并取消在途 TTS/推理（保留连接） |
| `cancel_turn` | **快速通道** | `turnId?: string` | 取消当前收音或推理话轮 |
| `input.mode` | 顺序队列 | `mode: "open"\|"hold"` | 仅空闲时切换输入模式，回 `input.mode_ack` |
| `ptt.start` / `ptt.end` / `ptt.cancel` | 顺序队列 | `pressId: string` | 按住说话开麦、封口提交、滑走/失焦取消 |
| `screen_control.set` | 顺序队列 | `enabled: bool`, `machineId?: string`, `instantCommands?: bool` | 启停个人空间 macOS 实时语音控屏 |

#### 服务端 → 客户端（`VoiceServerMessage`）

| `type` | 关键字段 | 触发条件与语义 |
| --- | --- | --- |
| `ready` | `input`, `output`, `echoCancellation`, `features?`, `inputMode?`, `vadMode?`, `vadFallbackReason?` | 握手就绪；`features` 为双方能力交集（`splitSpeech`/`pauseOutput`/`pushToTalk`/`managedModels`/`screenControl`） |
| `session.state` | `state: created\|active\|closing\|ended\|failed` | 会话状态变更通知 |
| `input.mode_ack` | `mode`, `accepted: bool`, `reason?` | `input.mode` 切换回执（忙时 `reason: "busy"`） |
| `turn.started` | `turnId` | 检测到有效起句或 `ptt.start` |
| `transcript.partial` / `transcript.final` | `turnId`, `text`, `isFinal: false\|true` | 实时/最终用户转写；无效话轮发空串 `partial` 清字幕 |
| `reply.message` | `turnId`, `messageId`, `text`, `generation`, `speakerBotId?`, `replaces?` | 助手字幕卡；首连问候使用 `messageId: "greeting:<sessionId>"`、单聊开场应答使用 `messageId: "opening:<turnId>"`；单聊/群聊边写边读经 `onAudible` 同步下发，完整消息用 `replaces` 替换 `stream:<runId>:<callId>`；协作群（`coordinated`）按 `coordinatorBotId`/`wakePolicy` 选人并按各 Bot 音色安全回退播报 |
| `audio.started` | `turnId`, `generation`, `speakerBotId?` | 该代次首帧音频进入播放 |
| `audio.stopped` | `generation`, `reason: barge_in\|stop\|cancel\|completed` | 携带**被停止的旧代次**，客户端立即丢弃 `<= generation` 的残留音频帧 |
| `output.hold` / `output.resume` | `generation`, `turnId` | 仅向声明 `pauseOutput` 的客户端发送，实现候选打断暂停与噪声误判原地续播 |
| `barge_in` | `turnId`, `generation` | 确定抢话事件（严格早于 `transcript.final`） |
| `model.status` | `stage: stt\|tts`, `status: loading\|ready\|failed`, `modelId?`, `message?` | 仅向声明 `managedModels` 的客户端推送本地模型加载进度 |
| `screen_control.state` | `enabled: bool`, `state: off\|active\|stopped\|degraded`, `machineId?`, `reasonCode?` | 控屏状态与失败/停止原因通知 |
| `voice.background_task` | `taskId`, `status: running\|completed\|failed`, `summary?` | 语音通话中 `NON_BLOCKING` 后台任务进度与完成摘要 |
| `turn.completed` | `turnId`, `userMessageId`, `runId`, `assistantMessageIds`, `status: completed\|superseded\|interrupted` | 话轮持久化完成回执 |
| `error` / `ended` / `pong` | `code`, `message`, `retryable` / `reason` | 错误上报、会话关闭原因、心跳响应 |

---

## 3. 五类语音引擎适配器契约（`botseat-messaging`）

| 路由 `kind` | STT 协议与参数 | TTS 协议与参数 | 能力与默认参数 |
| --- | --- | --- | --- |
| `volcengine` | WS `{baseUrl}/api/v3/sauc/bigmodel_async`，头 `X-Api-Key` / `X-Api-Resource-Id`（默认 `volc.seedasr.sauc.duration`），自定义 8B 帧头（`0x11`），16kHz PCM | WS `{baseUrl}/api/v3/tts/unidirectional/stream`，`X-Api-Resource-Id`（默认 `seed-tts-2.0`），请求 24kHz PCM，读事件 `352` 音频与 `152` 结束 | `partial=true`, `warmable=true`, `format="pcm"`；默认音色 `zh_female_vv_uranus_bigtts` |
| `deepgram` | WS `/v1/listen?encoding=linear16&sample_rate=16000&channels=1&interim_results=true&endpointing=300`，头 `Authorization: Token <key>` | WS `/v1/speak?encoding=linear16&sample_rate=24000`，发 `{"type":"Speak","text"}` 与 `{"type":"Flush"}` | `partial=true`, `warmable=true`, `format="pcm"`；默认 `nova-3` / `aura-2-thalia-en` |
| `gemini` | WS `BidiGenerateContent`，头 `x-goog-api-key`，禁自动 VAD，发 `activityStart`/`audio(pcm;rate=16000)`/`activityEnd`，`VERBATIM` 模式 | HTTP SSE `POST .../v1beta/interactions`，`response_format: {type:"audio"}`，解析 `step.delta(type="audio")` 24kHz PCM | `partial=true`, `warmable=false`, `format="pcm"`；默认 `gemini-transcribe-live-1` / `gemini-3.8-flash-tts` / `Kore`（30 预置音色白名单） |
| `compatible` | 批量缓冲 ≤ `1,920,000` 字节（60s），封装 44B WAV 发 `POST {baseUrl}/audio/transcriptions`（15s 超时，禁重定向） | 按标点 + 160 码点分句发 `POST {baseUrl}/audio/speech`，支持 `pcm`（24kHz s16le）或 `wav`（8～48kHz 16-bit 单/双声道连续重采样），首包/空闲各 10s，单段 ≤ 30s / 16MiB | `partial=false`, `warmable=false`, `format="pcm"\|"wav"` |
| `managed` | 复用 `compatible` 指向内网 `http://voice-local:8795/v1` + `BOTSEAT_VOICE_LOCAL_TOKEN` | 同左，叠加会话级 `acquire`/`release` 租约与 `model.status` | 仅允许目录模型 ID 与白名单音色，支持 `localOnly=true` |

---

## 4. 可选本地语音容器 `voice-local` 内网接口（`:8795`）

- **Docker Compose 约束**：核心默认部署严格为 `worker` + `computer` 2 容器；`worker` 以只读方式挂载共享卷 `botseat_voice_models:/voice-models:ro` 读取本地 Silero VAD v5 模型；`voice-local` 属显式按需可选服务，置于 `profile: ["voice-local"]`，默认关闭、不暴露宿主端口，挂载同一命名卷 `botseat_voice_models:/models`（读写）管理模型下载与校验；`worker` 通过环境变量 `BOTSEAT_VOICE_LOCAL_URL`（默认 `http://voice-local:8795`）与 `BOTSEAT_VOICE_LOCAL_TOKEN`（`Authorization: Bearer <token>` 常量时间比对）访问。
- **内网端点**：
  - `GET /health`（免鉴权）：返回 `{ status: "ready"|"degraded", loadedModels: string[] }`；
  - `GET /models`：返回固定目录及每个模型的 `diskStatus`、`memoryStatus`、`sizeBytes`、`downloadedBytes`、`activeLeases`、`error`；
  - `POST /models/actions`：接受 `{ modelId, action: "download"|"cancel"|"warm"|"unload", retention? }`，拒绝含 `url`/`downloadUrl`/`path`/`filePath`/`modelsDir`/`source` 的请求，返回 `202`；
  - `POST /retention`：同步 `{ retention: "release"|"balanced"|"resident" }`；
  - `POST /leases`：会话生命周期调用 `{ modelId, action: "acquire"|"release" }`；
  - `POST /v1/audio/transcriptions`：multipart `file`（≤ 4MiB）+ `model` + 可选 `language` → `{ text }`；
  - `POST /v1/audio/speech`：JSON `{ model, input (≤4096字), voice?, response_format: "pcm"|"wav" }` → 24kHz 单声道 `audio/pcm`（附头 `X-Audio-Sample-Rate: 24000`, `X-Audio-Channels: 1`, `X-Audio-Format: s16le`）或 `audio/wav`。
- **固定模型目录（`catalogVersion: "2026.12.15-v1"`）**：
  - STT：`sensevoice-small-int8`（中/英/日/韩/粤）、`whisper-large-v3-turbo-int8`（中/英）；
  - TTS：`kokoro-multi-lang-v1_1`（14 个白名单中英文音色，默认 `zf_001`）；
  - VAD：`silero-vad-v5`（16kHz 512 样本 ONNX）。

---

## 5. 级联流式控屏协议（`POST /v1/infer/stream` & 逐行语法）

### 5.1 `botseat-computer` 控制面 `POST /v1/infer/stream`（与 `Spec 007` 对齐）

- **端点与鉴权**：级联流式控屏统一调用 `botseat-computer` 控制面（`:8790`，与 `Spec 007` 对齐）的 `POST /v1/infer/stream`，使用 `Authorization: Bearer <BOTSEAT_CONTROL_TOKEN>` 鉴权；企业模式直接返回 `{ "type": "error", "code": "enterprise_stream_unsupported" }`。
- **响应头**：`Content-Type: application/x-ndjson; charset=utf-8`、`Cache-Control: no-store`。
- **NDJSON 事件**：
  - `{"type":"delta","text":"SAY: 好的，我帮你打开设置。"}`
  - `{"type":"done","text":"...","providerId":"openai","modelId":"gpt-4o","usage":{"inputTokens":820,"outputTokens":42}}`
  - `{"type":"error","code":"vision_unsupported","message":"Selected inference model does not support image input"}`

### 5.2 逐行流式指令语法（`CascadedStreamParser`）

- **`SAY: <口语>`**（兼容中文冒号 `SAY：` 及无指令前缀的普通口语文本）：按 `。！？!?；;` 或非小数点后的 `. ` 即时分句回调 `on_speak` 送入 TTS。
- **`ACT: <单行 JSON>`**（兼容 `ACT：`）：遇到换行立即解析并按工具白名单派发：
  - 控件索引操作：`ACT: {"tool":"host_screen","action":"click","controlIdx":3,"controlVersion":2}`
  - 归一化坐标操作（`0..1000`）：`ACT: {"tool":"host_screen","action":"click","x":500,"y":300}`
  - 顺序宏操作（≤ 32 步）：`ACT: {"tool":"host_screen","action":"sequence","steps":[{"action":"focus_app","app":"Safari"},{"action":"key","key":"cmd+l"},{"action":"type","text":"https://example.com","pressEnter":true}]}`
  - 开启/刷新控屏：`ACT: {"tool":"enable_screen_control"}` / `ACT: {"tool":"refresh_screen_controls"}`
  - 后台重任务：`ACT: {"tool":"dispatch_background_task","goal":"...","contextSummary":"..."}`
  - 简写兼容：省略 `"tool"` 仅含 `"action"` 自动归入 `"host_screen"`。
- **`DONE`**：显式声明本轮完结，停止 Observe-Plan-Act 续步。
- **容错规则**：自动忽略 ` ``` ` / `~~~` 代码围栏与单行残缺 JSON，绝不因单行格式偏差中断整轮通话。

---

## 6. 核心错误码与失败原因提示总表

| 错误码 / `reasonCode` | 载体 | 触发条件 | 系统动作与用户提示语义 |
| --- | --- | --- | --- |
| `voice_unavailable` | HTTP 404 | 个人空间实时语音开关未启用 | 提示在语音设置中开启实时语音 |
| `voice_provider_unconfigured` | HTTP 409 | 有效 STT/TTS 路由未就绪且无可用 Live 降级 | 提示补齐 STT 或 TTS 配置并测试 |
| `voice_route_conflict` | HTTP 409 | 已配独立路由时传冲突旧 `provider` 覆盖 | 提示取消旧覆盖参数并重读有效路由 |
| `voice_invalid_participants` | HTTP 400 | 群聊成员空、超 6 人、含非活跃成员或不含默认 Bot | 提示重新选择群聊语音参与者 |
| `voice_concurrency_limit` | HTTP 429 | 单认证会话活跃未过期语音通话 ≥ 3 路 | 提示先挂断其他语音会话 |
| `voice_settings_switching` | HTTP 409 | 正在原子切换语音配置并清理旧连接 | 客户端退避重试 |
| `enterprise_voice_unauthorized` | HTTP 403 | 企业空间无法确认 Hub 语音授权 | 暂停企业语音，绝不回落个人配置 |
| `voice_input_overflow` | WS error + 1013 | 上行音频队列满 50 帧 | 回收连接并提示重新拨入 |
| `voice_turn_busy` / `voice_turn_limit` | WS error | 已有 2 轮收尾中 / 单轮达 60s 上限 | 提示稍后再说或重新按下 PTT |
| `voice_stop_required` | WS error | 无 AEC 时播报期尝试 PTT 开麦 | 提示先停止播放再说话 |
| `voice_model_not_ready` / `voice_model_busy` | HTTP 409 / 503 | 本地模型未下载加载 / `InferenceSlotGate` 推理槽（1 活跃 + 2 排队）等待超 2s | 提示查看本地模型状态或稍后重试 |
| `voice_disk_full` / `voice_model_download_stalled` | HTTP 507 / 503 | 本地模型下载前磁盘可用余量不足 `2×` 模型大小 / 连续 60 秒无新字节 | 中止下载并清理临时文件，提示释放磁盘空间或检查网络 |
| `voice_transcription_managed` | HTTP 409 | 已启用统一语音转写管理（`routing.transcribeNotes` 非 `None`）时调用 `PUT /api/v0/server-settings/transcription` | 引导用户在「设置 → 语音」中统一维护转写开关与 STT 引擎 |
| `voice_format_unsupported` | HTTP 400 / WS error | 兼容 TTS 返回 MP3/Ogg/非法 WAV 头 | 保留文字字幕，提示检查合成格式 |
| `live_brain_unavailable` | `screen_control.state` | Gemini Live 或 Cascaded 建连/运行异常 | 自动回退 Classic 并关闭语音控屏 |
| `vision_unsupported` | NDJSON error | 默认 LLM 不支持图片输入 | 会话内自动切纯 AX 模式并重试当前步 |
| `model_unconfigured` | NDJSON error | 未配置默认大模型或鉴权缺失 | 口播提示“当前未配置默认大模型” |
| `screen_space_unsupported` | `screen_control.state` | 企业空间或非支持平台尝试控屏 | 拒绝开启，提示当前空间不支持本机控屏 |
| `permission_missing` / `screen_off` | `screen_control.state` | 缺 macOS 辅助功能/录屏权限或宿主机未连 | 提示检查桌面端权限与连接状态 |
| `awaiting_user_confirmation_on_mac` | 工具回执 | 命中高风险动作弹窗 | 口播“请在屏幕上确认或取消”并停止续步 |
| `user_stopped` / `user_took_over` | `screen_control.state` | 急停词、`Esc×2` 或用户移动鼠标接管 | 立即中断音频与在途步骤，暂停至用户手动恢复 |
