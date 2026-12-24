# 需求文档 - 实时语音与级联流式控屏

状态：Done

## 简介

实时语音对话与语音控屏是 BotSeat 最具交互感的多模态体验：用户希望像打电话一样自然打断、与单个 Bot 或多 Bot 群聊实时讨论、按需完全离线使用本地语音模型保护隐私，并在无需绑定单一云端全双工模型的前提下，直接用自己已配置的普通实时语音服务与默认 LLM 实现“边说边听边控屏”。

本 Spec 对应 `Spec 001` 功能对账总表中的 **`FP-067` ～ `FP-070`**，解决以下四类核心问题：

1. **单聊实时语音稳定性与自然打断（`FP-067`）**：在 Rust 异步服务端重建低延迟、强背压的 `botseat-voice.v1` 全双工 Opus 音频通道，提供 Energy VAD 与 Silero VAD v5 双端点检测、噪声误判可恢复的候选打断（`output.hold`/`output.resume`）、确定抢话（`barge_in`）与按住说话（Push-to-Talk）。
2. **多语音引擎自由组合与离线可控（`FP-068`）**：解除 STT 与 TTS 绑定，允许 Volcengine、Deepgram、Gemini、OpenAI 兼容服务及按需本地 `voice-local` 容器自由混搭，提供 `localOnly` 纯本地防外泄开关、配置热切换排空与免建会话的连通性试听探测。
3. **群聊多 Bot 实时语音协作（`FP-069`）**：让群聊语音无缝复用群聊接力模型，支持语音点名、集体称呼、同音字纠偏、按 `@` 接力、边写边读与字幕音画严格同步。
4. **通用级联流式控屏与路由协商（`FP-070`）**：在保留 Gemini Live 原生全双工控屏的同时，通过 `botseat-computer` 轻量多模态流式推理接口 `POST /v1/infer/stream` 与逐行流式解析（`SAY:`/`ACT:`/`DONE`），让任何普通实时语音 + 默认 LLM 组合均可开启语音控屏；当默认模型不支持图片输入时自动无损降级为纯 AX 控件表模式，并提供清晰的路由协商与失败原因提示。

本能力服务于个人空间的桌面端（macOS/Windows/Linux）、托管 Web 端与跨平台移动端用户，以及企业空间经 Hub 统一治理语音模型的员工用户。

## 术语表

- **System**：基于 Rust 重写的 BotSeat 服务端（`botseat-server`、`botseat-worker`、`botseat-messaging`、`botseat-computer`）及可选本地语音服务（`voice-local`）。
- **语音会话（`VoiceSession`）**：单次实时语音通话生命周期记录（严格对应 `Spec 002` 表 `72 voice_sessions`，含 `owner_user_id TEXT`、`participant_bot_ids JSONB`、`provider_metadata JSONB`），绑定频道、默认 Bot、可选群聊参与列表与最长 30 分钟租期。
- **语音话轮（`VoiceTurn`）**：单次用户完整发言至对应回复的闭环记录（严格对应 `Spec 002` 表 `73 voice_turns`），关联幂等键 `voice:<sessionId>:<turnId>`、双向转写文本、控屏元数据与输出代次。
- **输出代次（`generation`）**：单调递增的无符号 32 位整数，用于标识当前有效播报序列；抢话、停止或取消时递增代次，使所有旧音频帧与待播任务立即失效。
- **候选打断（Candidate Barge-in）**：在 AEC 开启、支持 `pauseOutput` 且启用 `recoverNoise` 时，VAD 检测到声音先发 `output.hold` 暂停外放（最长 2 秒）；若识别出有效语义则升级为正式 `barge_in`，若为噪声或空转写则发 `output.resume` 原地续播。
- **独立阶段路由（Split STT/TTS Routing）**：分别配置 STT 与 TTS 后端（`volcengine` / `deepgram` / `gemini` / `compatible` / `managed`），由统一解析函数生成有效路由并供会话、试听、旁白共用。
- **实时大脑（`RealtimeVoiceBrain`）**：全双工实时语音与控屏的统一内部接口，具体实现包括 `GeminiLiveSession`（原生多模态全双工）与 `CascadedVoiceBrain`（普通 STT/TTS + 默认 LLM 级联流式控屏）。
- **AX 控件表（`axList`）**：macOS 宿主机导出的当前聚焦窗口精简可交互控件列表（归一化 `0..1000` 坐标、版本号 `controlVersion`、剔除密码框值）。
- **`voice-local`**：按需通过 Docker Compose `profile: ["voice-local"]` 显式启动的可选本地语音推理容器（不影响核心默认 `worker` + `computer` 2 容器部署），挂载共享卷 `botseat_voice_models:/models` 负责固定目录模型的下载、校验、加载、租约与 `/v1/audio/{transcriptions,speech}` 推理；`worker` 以只读方式挂载 `botseat_voice_models:/voice-models:ro` 读取已校验的 Silero VAD v5 模型。

## 范围说明

### In Scope

- `FP-067`：单聊实时语音会话创建、重连票据、WS `botseat-voice.v1` 协议、18 字节 Opus 二进制帧、Energy/Silero VAD、候选/确定打断、PTT、输出背压与字幕卡片。
- `FP-068`：Volcengine、Deepgram、Gemini、OpenAI 兼容 HTTP 与本地 `voice-local` 五类路由适配；`system_settings(namespace = 'voice')` 加密配置、串行切换清理、`/check` 探测与试听、本地模型目录/动作/租约与保留策略。
- `FP-069`：群聊实时语音会话、成员校验（1～6 人）、语音点名（集体称呼 + 同音字折叠）、按 `@` 接力、被点名兜底、`SendToUserSpeech` 边写边读与差额补读、去 `@` 朗读及 `onAudible` 字幕音画同步。
- `FP-070`：`RealtimeVoiceBrain` 统一协调、`GeminiLiveSession` 续传与上下文预热、`POST /v1/infer/stream` 多模态 NDJSON 流式推理、`CascadedStreamParser` 逐行流式动作与口播解析、`CascadedVoiceBrain` Observe-Plan-Act 闭环、无图 AX 降级、免模型急停词与高频即时指令、后台 `NON_BLOCKING` 委派、`voice-digest-silent` 静默消化、路由模式协商（`auto`/`live`/`cascaded`/`classic`）与失败原因码提示。
- 企业空间语音治理守卫（强制走 Hub 网关、隐藏自定义模型与本地模型管理、禁用语音控屏）与客户端能力交集协商。

### Out of Scope

- 移动端原生 UI 与音频采集实现（归属 `Spec 014`）以及 macOS `screen-input` 原生 Swift/AppKit 控屏桥接代码（归属 `Spec 013`，本 Spec 仅锁定其消费的 HTTP/WS/控制面契约）；桌面端实时语音、极简语音设置页与语音便签录制层已纳入本 Spec 需求 6 端到端交付。
- 独立离线语音备忘录的既有独立配置流程本身（原归属 `Spec 008` `FP-065`）；本 Spec 需求 6.2 通过 `routing.transcribeNotes` 三态开关显式扩展并修改 `Spec 008` `FP-065` 的统一转写委托行为（已在 `Spec 008` 与 `Spec 001` 交叉登记），未启用统一委托时保持既有独立流程向后兼容。
- 企业 Hub 平台侧内部语音计费与路由私有实现（归属独立 Hub 仓库，本 Spec 仅定义 BotSeat 侧调用标准与降级拒斥策略）。

## 需求

### 需求 1：单聊实时语音对话、Opus 全双工音频流、VAD 与打断控制（对应 `FP-067`）

**用户故事：** 作为个人或企业空间用户，我希望在私聊中一键发起低延迟全双工实时语音通话，能通过语音端点检测或按住说话自然表达，并在机器人播报时随时打断而不被环境杂音误伤，以便获得接近真人通话的语音交互体验。

#### 验收标准

1. WHEN 已鉴权用户请求 `POST /api/v0/voice/sessions`（私聊频道 `bot_dm` 且 Bot 活跃） THEN System SHALL 校验 Bot 所有权、并发会话上限（同一认证会话最多 3 路未过期活跃会话）与有效路由可用性，写入 `voice_sessions`（`status = 'created'`，默认租期 30 分钟），并签发一次性短期 WS 票据返回 `path` 与 `protocols: ["botseat-voice.v1", "ticket.<opaque>"]`（响应带 `Cache-Control: no-store`）。
2. WHEN 客户端通过 `GET /api/v0/voice/sessions/:id/stream` 携带子协议 `botseat-voice.v1` 与有效 `ticket.<opaque>` 建连 THEN System SHALL 立即消耗该一次性票据、校验 `Origin`（兼容桌面原生空 Origin）、升级 WebSocket，并在收到客户端 `hello` 后返回包含编解码配置（上行 48kHz / 下行 24kHz 单声道 20ms Opus）、协商能力交集（`features`）、生效 `inputMode` 与 `vadMode`（及降级原因 `vadFallbackReason`）的 `ready` 消息。
3. WHEN 客户端上行或服务端下行音频帧时 THEN System SHALL 严格执行 18 字节二进制帧头（Magic `0x4F56`、版本 `1`、方向 `1=input`/`2=output`、32 位 `generation`、32 位 `sequence`、32 位 `timestampMs`、16 位 `payloadLength`，总长 ≤ 1500 字节、Opus 包 ≤ 1275 字节），非法帧立即拒收；上行音频排队上限为 50 帧，超限上报 `voice_input_overflow` 并回收连接，同时 `ping`/`playback.ack`/`stop`/`cancel_turn` 走快速通道不被慢 STT/推理阻塞。
4. WHEN 开放麦克风模式下收到解码降采样后的 16kHz 单声道 PCM THEN System SHALL 按配置运行 Energy VAD（默认 RMS ≥ 1400、起句 300ms、音节容差 100ms、静音结束 `endSilenceMs` 范围 `300..5000ms` 默认 `650ms`、单轮上限 `60s`）或 Silero VAD v5（从 `worker` 只读挂载卷 `botseat_voice_models:/voice-models:ro` 加载经 SHA-256 校验的 `silero_vad.onnx`，通过纯 Rust `tract-onnx` 引擎 `TractSileroScorer` 在独立阻塞线程执行 512 样本/32ms 窗推理——含 64 样本滚动上下文 `[1, 576]` 与 `[2, 1, 128]` 循环 LSTM 状态，概率阈值 `0.5`、连续 3 窗起句；模型缺失/损坏/校验失败/运行异常时诚实降级为 Energy VAD 并上报确定性 `vadFallbackReason`，如 `silero_model_missing`/`silero_model_corrupted`/`silero_checksum_mismatch`/`silero_runtime_error`），起句时补送最近 600ms 预录 `PcmPreroll` 且不重复投递当前帧。
5. WHEN 播报期间发生声音触发打断 THEN System SHALL 区分两类路径：
   - 若客户端未开启 AEC 或配置 `allowInterrupt = false`，空闲播报期不触发新话轮且清空预录，已开话轮结束后再外放，显式 `stop` 始终立即生效；
   - 若 AEC 开启、客户端协商支持 `pauseOutput` 且 `recoverNoise = true`，首次检测到疑似说话时先发 `output.hold`（冻结播放前瞻与确认超时计时，最长 2000ms），识别出有效非语气词语义（`isMeaningfulTranscript`）即确认打断、递增 `generation` 并依次下发携带**旧代次**的 `barge_in` 与 `audio.stopped(reason="barge_in")` 后再发 `transcript.final`；若确认期为空转写/纯语气词或超时未见语义，则仅对同代次发 `output.resume` 从断点续播且每轮最多候选一次。
6. WHEN 客户端切换按住说话模式（`input.mode = "hold"`） THEN System SHALL 仅在空闲时接受切换并返回 `input.mode_ack(accepted=true)`（忙时返回 `accepted=false, reason="busy"`）；在 `hold` 模式下仅在 `ptt.start(pressId)` 到 `ptt.end(pressId)` 间转发音频、不注入按下前预录、不因静音提前切句，`ptt.cancel(pressId)` 丢弃未提交话轮，满 60 秒自动封口并提示 `voice_turn_limit`。
7. WHEN 输出端向客户端推送音频与字幕 THEN System SHALL 执行 1 秒播放前瞻窗口（`VOICE_PLAYBACK_LEAD_MS = 1000`）、2 秒输出队列硬上限与 5 秒 `playback.ack` 停滞检测（暂停期不计超时）；有效话轮以幂等键 `voice:<sessionId>:<turnId>` 持久化用户/助手消息到 `channel_messages` 与 `voice_turns`，断线重连通过 `POST /api/v0/voice/sessions/:id/tickets` 换票接入且不重放开场问候或已播音频。

### 需求 2：多语音引擎独立适配、设置热切换与本地 `voice-local` 联调（对应 `FP-068`）

**用户故事：** 作为个人空间所有者，我希望能够自由组合不同的云端语音服务、自建 OpenAI 兼容语音服务或本机 `voice-local` 离线模型，并在启用“仅本地”后确保音频绝对不流向任何云端，以便在音质、延迟、成本和隐私之间自由取舍。

#### 验收标准

1. WHEN 用户读写 `GET/PUT /api/v0/server-settings/voice` THEN System SHALL 将配置（含旧兼容字段、`realtimeMode`、`interaction`、`routing`）持久化至 `system_settings(namespace = 'voice')`，独立加密所有 API Key（省略保留、传 `null` 清除、非空替换），响应仅返回 `configured` 与最多末 4 位脱敏后缀，并附带只读 `effectiveRoute`（标明两侧实际模型、可用性、失败原因及 `dataLocation: local_managed | custom_compatible | cloud`）与 `capabilities`。
2. WHEN 系统解析 STT 与 TTS 路由并建立引擎实例 THEN System SHALL 通过 `VoiceProviderRegistry` 分别构造独立的 `VoiceSttFactory` 与 `VoiceTtsFactory`，完整支持 5 类路由：
   - **`volcengine`**：二进制帧 WS 流式 ASR（16kHz PCM）与单向流式 TTS（24kHz PCM），凭据失败明确提示 401/403 而不回显密钥；
   - **`deepgram`**：WS `/v1/listen` 流式 STT（`linear16` 16kHz、`interim_results=true`、`endpointing=300`）与 `/v1/speak` 流式 TTS（`linear16` 24kHz）；
   - **`gemini`**：`GeminiLiveStt`（WS `BidiGenerateContent`，显式 `activityStart`/`activityEnd` 与 `VERBATIM` 转写）与 `GeminiTts`（Interactions SSE 流式 24kHz PCM）；
   - **`compatible`**：OpenAI 兼容 HTTP `POST {baseUrl}/audio/transcriptions`（批量 16kHz 单声道 44 字节 RIFF/WAVE，上限 1,920,000 字节 / 60 秒，15 秒超时）与 `POST {baseUrl}/audio/speech`（按标点与 160 码点分句，流式解析原始 24kHz PCM 或 8～48kHz 16-bit 单/双声道 WAV 并连续重采样至 24kHz 单声道 PCM，拒绝 MP3/Ogg/FLAC/MP4 等未协商压缩头，首包与空闲各 10 秒超时、单段上限 30 秒 / 16MiB）；
   - **`managed`**：复用兼容协议对接部署内网 `voice-local`（`http://voice-local:8795/v1` + 内部 Bearer Token，地址与令牌永不暴露给客户端），仅接受固定目录内的模型与音色 ID。
3. WHEN 用户开启 `routing.localOnly = true` THEN System SHALL 强制校验 STT 与 TTS 两侧均为 `managed`（拒绝非托管路由并报 `invalid_voice_settings`），且会话创建、连接测试、试听、预热、旁白与重试共用同一路由解析函数，确保云端语音请求数为 `0`。
4. WHEN 用户修改语音设置并触发停用语音、开启 `localOnly` 或撤回凭据 THEN System SHALL 串行加锁执行 `saveSettings`，切换期间新会话与探测返回 `409 voice_settings_switching`；写库成功后立即取消在途探测与预热、吊销受影响会话的票据并关闭不合规活跃连接（退出码 `1008`），合规通话不受影响；若连接清理失败则保持旧路由禁用并返回 `500 voice_settings_cleanup_failed`。
5. WHEN 用户调用 `POST /api/v0/server-settings/voice/check` THEN System SHALL 使用固定短样本（STT 支持免样本 `checkConnection` 或 400ms 静音帧，TTS 使用固定中/英文测试短句）探测已保存配置，10 秒超时，零创建会话/消息/Run；`stage = "tts"` 且 `preview = true` 时直接返回 `audio/wav` 试听音频。
6. WHEN 用户管理可选本地语音容器 `voice-local`（`GET /api/v0/server-settings/voice/models` 与 `POST /api/v0/server-settings/voice/models/actions`） THEN System SHALL 仅代理固定目录模型（`sensevoice-small-int8`、`whisper-large-v3-turbo-int8`、`kokoro-multi-lang-v1_1`、`silero-vad-v5`，内置官方 `k2-fsa/sherpa-onnx` 与 `snakers4/silero-vad` 下载地址），拒绝任何外部 `url`/`path` 注入参数；支持 `download`/`cancel`/`warm`/`unload`（返回 `202`，活跃租约占用时 `unload` 返回 `409 voice_model_in_use`），流式下载前校验 `2×` 磁盘余量（不足返回 `507 voice_disk_full`）、60 秒无字节判停滞（`503 voice_model_download_stalled`）、上报 `downloading`/`verifying` 进度并校验可选 SHA-256 与必需文件后原子切换；容器内通过 `sherpa-onnx` 运行真实 ASR/TTS 推理（裸机环境未安装 `sherpa-onnx` 时诚实返回 `503 voice_local_{asr,tts}_runtime_unavailable`），会话拨入时按需预热与获取租约，断连释放租约并按 `retention`（`release` / `balanced` 默认 300s / `resident`）回收内存，同时推理槽通过 `InferenceSlotGate` 按每模型 `1 活跃 + 2 排队（超时 2s 返回 503 voice_model_busy）` 限流。

### 需求 3：群聊实时语音对话、多 Bot 发言权协调与字幕音画同步（对应 `FP-069`）

**用户故事：** 作为使用多个协作 Bot 的用户，我希望在群聊中发起多人实时语音对话，能用口语点名或集体呼叫指定 Bot，让多个 Bot 按顺序接力发言、边写边读，且字幕与说话人状态严格跟上当前正在播出的声音，以便像开语音会议一样协同工作。

#### 验收标准

1. WHEN 用户对群聊频道（`channel.kind = 'group'`）创建语音会话 THEN System SHALL 校验频道未归档、`participantBotIds` 去重后数量在 `1..6` 之间（不超过该群模式上限）、所有成员均为频道活跃 Bot 且包含默认说话人 `botId`，按频道成员顺序将 `participantBotIds` 存入 `voice_sessions`；非法参数返回 `400 voice_invalid_participants`。
2. WHEN 群聊语音产生有效最终转写 THEN System SHALL 运行纯函数 `resolveVoiceResponders`（识别中英文集体称呼如“所有人/大家/你们/everyone/both of you”返回全员，识别含同音字折叠的非 ASCII Bot 名与词边界 ASCII Bot 名并去除子串重名，未命中时回落 `[defaultBotId]`），以幂等键 `voice:<sessionId>:<turnId>` 写入带 `metadata.voice` 的群聊用户消息并按有序 `responderIds` 创建 `channel_rounds` / `channel_deliveries`，同时淘汰上一条未完成的旧用户回合。
3. WHEN Worker 调度群聊语音回合的投递 THEN System SHALL 依据回合**根消息**是否包含 `metadata.voice` 识别语音回合（确保 `@` 接力子回合也能识别）：
   - 注入语音口语提示与群聊交棒提示，并在 `ComputerTurnRequest` 启用 `voice_speech = true`（不启动慢工具旁白器）；
   - 本回合全部投递完成后不创建普通自由追问回合，而是检查轮次与消息上限并用 `resolveRelayResponders` 解析最新 Bot 回复中的 `@` 点名（房间内仅 1 位其他成员且 `@xxx` 未命中已知名称时自动匹配该成员），命中则在同一事务链中提前创建下一接力回合（`round_index + 1`），让下一位 Bot 在上一位播报期间提前思考；
   - 若被点名（`isAddressedTurn` 为真）的 Bot 正常完成却未调用 `SendToUser`，系统将最后一条非空有效 `agent_message` 以 `callId = fallback:<runId>` 写入 Outbox 兜底发布，避免冷场。
4. WHEN 群聊 Bot 流式生成回复或完成投递结算 THEN System SHALL 支持“边写边读 + 差额补读”：
   - `botseat-computer` 的 `SendToUserSpeech(to_room = true)` 按句（≥ 8 字符且遇句末标点）推送至服务端 `speak_group_chunk`，经 `stripVoiceMentions` 去除 `@名字` 后按该发言 Bot 音色入队播报，并记录 `(runId, callId)` 已读原文与输出代次；
   - 投递结算触发 `on_group_delivery_settled` 时，按 `unspokenRemainder` 仅补读尚未朗读的剩余文本，不重读已播部分，也不因旧代次抢话而补播已作废回复。
5. WHEN 群聊或单聊多段语音依次播报 THEN System SHALL 延迟至前序入队音频被客户端 `playback.ack` 确认播完（`waitForPlayback`，支持暂停不计超时与防静默超时兜底）后再调用 `onAudible` 下发 `reply.message`（携带 `speakerBotId`）；边写边读流式字幕使用临时 ID `stream:<runId>:<callId>`，完整消息落库后下发带 `replaces` 字段的 `reply.message` 原地替换，且 `audio.started` 始终携带正确的 `speakerBotId`。

### 需求 4：实时语音控屏与“普通实时语音 + 默认 LLM”级联流式控屏（对应 `FP-070`）

**用户故事：** 作为个人空间 macOS 桌面用户，我希望在实时语音通话中无论是否配置了 Gemini Live，都能用自己现有的普通实时语音（如火山引擎/Deepgram/OpenAI 兼容/本地语音）配合默认大模型开启实时语音控屏，边听机器人简短口播边看它逐行执行操作；即使默认大模型不支持识图也能自动降级用无障碍控件表操控，并且随时喊“停”就能在 200ms 内立刻刹住。

#### 验收标准

1. WHEN `botseat-computer` 控制面（`:8790`，与 `Spec 007` 协议统一）收到 `POST /v1/infer/stream` 请求（Bearer `BOTSEAT_CONTROL_TOKEN` 鉴权） THEN System SHALL 严格校验请求载荷（`instructions` ≤ 20,000 字、`messages` 1～40 条总文本 ≤ 200,000 字、图片仅 `image/jpeg|png|webp` 最多 2 张且单张 base64 ≤ 4,000,000 字符、`maxTokens` 64～8192 默认 1024、`timeoutMs` 1000～90000 默认 30000），在个人空间调用默认模型（或指定 `provider/model`）底层流式接口且默认关闭思考（`reasoning = "off"`），持续输出 `application/x-ndjson` 事件流（`delta` / `done` / `error`）；若所选模型不支持图片输入且请求含图，必须立即返回 `{ type: "error", code: "vision_unsupported" }`；企业空间直接拒绝（`enterprise_stream_unsupported`）。
2. WHEN 服务端在个人空间 `bot_dm` 会话执行路由协商（`realtimeMode: "auto" | "live" | "cascaded" | "classic"`） THEN System SHALL 按确定优先级决策并在 `GET /api/v0/server-settings/voice` 同步准确计算 `capabilities.screenControl`：
   - `classic`：始终走经典 VAD→STT→Agent→TTS 链路，`screenControl = false`；
   - `live`：要求 `!localOnly && geminiApiKey` 才启用 `GeminiLiveSession`；
   - `cascaded`：要求 `streamInfer` 可用且有效 STT/TTS 均可用才启用 `CascadedVoiceBrain`；
   - `auto`（默认）：优先 `GeminiLiveSession`（当 `!localOnly && geminiApiKey`），其次 `CascadedVoiceBrain`（当 `streamInfer` 与有效 STT/TTS 可用），否则回退 `classic`；
   - 若全双工/级联大脑建连失败或通话中触发 `unavailable()`，系统必须自动平滑降级到 `classic`，撤回 `screenControl` 能力并发送 `screen_control.state(state="off", reasonCode="live_brain_unavailable")`；未启用控屏或处于不支持环境收到 `screen_control.set` 时明确返回对应 `reasonCode`（`screen_space_unsupported` / `screen_off` / `permission_missing` / `user_stopped` / `user_took_over` / `input_monitor_unavailable` / `screen_voice_session_revoked`）。
3. WHEN `RealtimeVoiceBrain`（`GeminiLiveSession` 或 `CascadedVoiceBrain`）建连初始化 THEN System SHALL 通过 `build_live_voice_seed_context` 按字符预算预热上下文（`systemInstruction` ≤ 3,500 字：人设 ≤ 1,200 + 能力 ≤ 400 + 长期记忆 ≤ 1,500 + 规则 ≤ 800；历史 `turns` ≤ 4,500 字且最多 20 条，清洗工具 JSON/超长代码块/base64 图片，单条超 600 字做头 400 + 尾 180 截断）；`GeminiLiveSession` 启用 `contextWindowCompression` 滑动窗口与 `sessionResumption`（收到 `goAway` 携带 `handle` 无感续连）。
4. WHEN `CascadedVoiceBrain` 收到用户有效最终转写并调用 `/v1/infer/stream` THEN System SHALL 通过零 IO 的 `CascadedStreamParser` 逐 token 增量解析：
   - 遇到 `SAY:` 行（或非指令口语正文）在标点处即时分句，立刻回调 `output` 与 `WarmTtsPool` 合成 24kHz PCM，无需等整段响应结束；
   - 遇到完整 `ACT: {...}` 单行 JSON（支持 `tool`/`name` 或省略 `tool` 仅含 `action` 默认映射为 `host_screen`），校验工具白名单后立即回调 `tool` 派发执行；忽略 Markdown 代码围栏与单行非法 JSON 不中断话轮；
   - 遇到 `DONE` 标记结束本轮续步；
   - 若步内调用返回 `vision_unsupported`，自动置 `visionDisabled = true`、移除全部图片并在系统提示声明仅用 AX 控件表与 `focus_app` 原地重试当前步一次；
   - 同步工具全部回执后（若未触发终态且步数 < 上限默认 `6` 步且未见 `DONE`），等待新帧或 120ms 稳定期，将紧凑工具结果、最新 AX 控件表与**最多 1 张最新屏幕帧**（严格清除历史消息中的全部旧截图）送入下一步 Observe-Plan-Act 推理。
5. WHEN 控屏开启后用户发出语音或宿主机上报事件 THEN System SHALL 经 `LiveVoiceCoordinator` 与 `LiveVoiceScreen` 完整维持安全与低延迟闭环：
   - 帧流按 1fps 节流并仅推变化帧，断流超过 3 秒上报 `screen_control.state(state="degraded")`；
   - `axList` 最多保留 80 个控件、归一化 `0..1000` 坐标、自动剔除 `secure`/`AXSecureTextField` 字段正文并递增 `controlVersion`，动作执行支持 `sequence`（最多 32 步）；
   - 流式 `partial` 转写命中急停词（“停/停止/停一下/别动/stop”等）在 `< 200ms` 内免模型直接执行 `emergency_stop` 并打断音频与在途 LLM/工具；
   - `final` 转写命中高频即时指令（上下滚动/撤销/回车/返回）直接本地排队执行并防模型重复执行；
   - 宿主机弹出高风险确认窗（`awaiting_user_confirmation_on_mac`）时立刻口播“请在屏幕上确认或取消”并停止自主续步，绝不替用户确认；
   - 复杂重任务（Shell/文件/代码/搜索/插件）经 `dispatch_background_task`（`NON_BLOCKING`）派发后台运行（显式设置 `disableHostScreen = true`），通话在线时 `WHEN_IDLE` 口播 ≤ 400 字摘要，挂断后完整结果仍投递至聊天；
   - 通话每 10 分钟与挂断时以游标去重触发 `voice-digest-silent` 静默消化（3 次指数退避重试 + 有界内存死信队列），`botseat-computer` 侧移除发消息与控屏工具且强制零用户回复。

### 需求 5：企业空间语音治理、隐私保护与能力协商边界（横切 `FP-067` ～ `FP-070`）

**用户故事：** 作为企业管理员与注重隐私的个人用户，我希望企业空间严格遵守 Hub 统一模型与语音治理、不泄露模型配置也不开放本机语音控屏，同时所有语音链路日志均严禁记录音频字节、转写原文、密码框内容与密钥，以便满足企业合规与个人隐私要求。

#### 验收标准

1. WHEN 服务运行于企业空间（`space_type = 'enterprise'`） THEN System SHALL：
   - 在 `GET /api/v0/server-settings/voice` 脱敏模型/提供商/密钥细节并将 `capabilities.screenControl = false`、`capabilities.managedModels = false`；
   - 拒绝 `PUT /api/v0/server-settings/voice`、`POST /check`、`GET /models`、`POST /models/actions` 与创建会话时的自定义 `provider` 覆盖（返回 `403` 企业托管错误）；
   - 创建语音会话前确认企业语音策略授权（否则返回 `403 enterprise_voice_unauthorized`），强制按真实 `bot.owner_user_id` 与 `bot.ownership_epoch` 向 Hub 申请 `realtime_stt` / `realtime_tts` 租约网关与临时令牌，绝不回落个人配置或 `voice-local`；
   - 强制拒绝 `screen_control.set`（返回 `screen_space_unsupported`）与个人 `/v1/infer/stream`（返回 `enterprise_stream_unsupported`）。
2. WHEN 客户端与服务端执行 `hello`/`ready` 握手 THEN System SHALL 对客户端声明的 `features` 与服务端支持集合取交集（`splitSpeech`、`pauseOutput`、`pushToTalk`、`managedModels`、`screenControl`），只向已协商支持该特性的客户端发送对应扩展控制消息（如 `output.hold`/`output.resume`/`model.status`/`screen_control.state`），保证旧客户端零解析崩溃。
3. WHEN 任意语音组件写日志或返回错误 THEN System SHALL 仅记录结构化元数据（`sessionId`、`turnId`、`engine`、`sttKind`、`ttsKind`、耗时、安全错误码与 `reasonCode`），严禁出现原始音频字节、转写文本、口播正文、图片 base64、密码框内容、API Key 或内网令牌。

### 需求 6：前后端全量复刻、统一语音转写与桌面端极简体验（扩展 `FP-067` ～ `FP-070`）

**用户故事：** 作为个人或企业桌面端用户，我希望语音设置页遵循极简渐进式信息架构（避免过多冗长说明文字），并且单聊实时语音、全双工实时语音、群语音与语音便签转写能够在桌面端与 Rust 后端完整端到端贯通，体验与参考实现（`OutcomeGo`）功能完全对齐。

#### 验收标准

1. WHEN 用户打开「设置 → 语音」 THEN System SHALL 以极简分组卡片呈现并按所选语音服务商渐进式展开：
   - 顶层主卡片仅展示：`启用实时语音`、`实时语音模式`（自动 / Gemini Live / 默认模型 + 语音 / 经典）、`语音服务商`（Gemini Live Voice / Volcengine / Deepgram / 本地语音 / 自定义组合）、`启用语音转写`（共享当前语音 STT 引擎）、当前在线服务商 `API 密钥`（含官方控制台 `获取密钥` 外链与 `删除密钥` 按钮）以及默认折叠的 `当前音频处理位置与隐私`；
   - 音色与连通性卡片展示 `默认音色`（含中文友好音色名、火山可搜索分组选择器、Gemini 30 音色、Deepgram 与本地 Kokoro 音色）与 `连接测试`（`测试连接` + `试听音色` 播放真实 `audio/wav`）；
   - `语音交互` 卡片展示 `默认输入模式（仅本设备）`（自由对话 / 按键说话，键名 `open`/`hold`）、`停顿多久后发送`（5 档预设 500/650/900/1500/2500ms + 自定义 ms 输入）、`说话检测`（能量阈值检测 / Silero 神经 VAD）、`允许打断播报` 与 `误打断自动恢复`；
   - 本地语音模型管理仅在 STT/TTS 选择 `managed` 本地语音时显示，且字段与操作（`download`/`cancel`/`warm`/`unload`）与后端 `VoiceLocalModelView` 100% 对齐；低频高级项（播报模型、Volcengine URL/ResourceId、Deepgram Base URL）折叠至 `高级设置`；
   - 企业空间严格隐藏全部模型/提供商/密钥/音色/试听/本地模型控制项，仅展示只读状态、本机输入模式、停顿与 VAD 只读参数及麦克风诊断。
2. WHEN 用户配置或使用统一语音转写（`routing.transcribeNotes` 三态委托，显式扩展并修改 `Spec 008` `FP-065` 行为）并在聊天输入框录制语音便签 THEN System SHALL：
   - 在 `GET /api/v0/server-settings/voice` 中，个人空间恒宣告 `capabilities.voiceTranscription = true`（表示支持统一语音转写能力，企业空间为 `false`）；
   - 通过 `note_transcription_state()` 严格执行三态委托语义：
     - **`None`**（未显式设置 `routing.transcribeNotes`）：保持 `Spec 008` `FP-065` 既有 `ModelSettingsRepo` 独立转写配置与接口完全向后兼容；
     - **`Some(false)`**（已切入统一语音管理且关闭语音转写）：`GET /api/v0/server-settings/transcription` 返回合成关闭视图，`PUT /api/v0/server-settings/transcription` 返回 `409 voice_transcription_managed`，`POST /api/v0/transcriptions` 拒斥并返回 `503 transcription_not_configured`；
     - **`Some(true)`**（启用统一语音转写）：`GET /api/v0/server-settings/transcription` 返回当前有效语音 STT 的合成视图，`PUT /api/v0/server-settings/transcription` 返回 `409 voice_transcription_managed`（引导在语音设置页统一修改），`POST /check` 与 `POST /api/v0/transcriptions` 自动复用当前保存的语音 STT 引擎（Gemini / Volcengine / Deepgram / Local / Compatible），经 FFmpeg 安全白名单管道解码为 16kHz 单声道 PCM 并按 `<=60s` 分段转写拼接；
   - 在聊天输入框内提供极简语音便签录制条（实时声波、计时、丢弃、发送、转写中状态与失败一键重试），转写完成后将文字插入输入框光标处。
3. WHEN 用户在单聊或群聊中发起实时语音通话 THEN System SHALL：
   - 桌面端通过 `AudioWorklet` + `libopus-wasm`（48kHz 上行 / 24kHz 下行 20ms Opus）、18 字节二进制帧协议 `LiveVoiceTransport`、`PlaybackOutputScheduler`（支持 `output.hold`/`output.resume` 精确采样边界暂停恢复与 `playback.ack`）以及 `PttController` 完成全双工通话；
   - 界面提供单聊通话弹窗与最小化悬浮胶囊、自由对话/按键说话模式切换（支持按住按钮/空格说话、上滑或 Esc 取消、窗口失焦自动防粘连取消）、静音/扬声器/停止播报/挂断、实时字幕、后台任务与本地模型预热徽标、以及控屏开关（激活时自动折叠为悬浮胶囊）；
   - 群聊语音支持通话前勾选参与机器人与默认主讲人，通话中以多人头像网格展示说话波纹与归属字幕；后端支持 `coordinated` 协作群语音路由（按 `coordinatorBotId`/`wakePolicy` 选人）并按每个 Bot 的 `voice` 经 `resolve_voice_for_tts_route` 安全回退后合成播报。
4. WHEN Rust 后端执行设置保存、Gemini 全双工/STT/TTS 与首连会话 THEN System SHALL：
   - `PUT /api/v0/server-settings/voice` 同时兼容嵌套 `providers.*` 与 `OutcomeGo` 扁平字段（含 `volcengineApiKey`、`geminiApiKey`、`deepgramApiKey`、`volcengineBaseUrl`、`volcengineSttUrl`、`volcengineTtsUrl`、`volcengineSttResourceId`、`volcengineTtsResourceId`、`deepgramBaseUrl`），并在响应中返回 `sttUrl`/`ttsUrl`/`sttResourceId`/`ttsResourceId`；
   - 对齐 Gemini Interactions TTS 请求体/SSE `step.delta` 解析、Gemini Live STT `setupComplete` 等待与 `VERBATIM`/`interimInputTranscription`/连通性探针、Gemini Live 全双工可配置模型与 `thinkingConfig`/`setupComplete` 顺序及 PTT 缓冲（`ptt.*` + `audioStreamEnd`）；
   - 首连 `client_ready` 在 Classic/群聊模式下播报一次自然问候语（重连不重复播报），种子上下文加载机器人长期记忆，并补齐长通话 `voice-local` 租约保活续租；
   - 机器人右栏设置页在个人空间按当前有效 TTS 路由渲染对应音色选择器（企业空间隐藏）。
5. WHEN 单聊 Classic 实时语音回合进入 Agent 执行（含工具调用） THEN System SHALL 实现单聊边写边读与慢工具语音旁白（对齐 `OutcomeGo` 运行时）：
   - `VoiceService` 派发单聊 `BotWake` 负载时透传 `voiceSpeech = true`、`voiceNarration = true` 及个人空间配置的 `narrationModel`；
   - 执行器对单聊语音回合同时启用 `SendToUserSpeech` 流式朗读（写一句读一句）与 `SlowToolVoiceNarrator`（经 `VoiceToolNarratorHook` 挂载在工具调度外围：沉默达 `3000ms` 且越过 `1500ms` 开场预留窗口后触发，单轮上限 `5` 条，受 `SaidLog` 去重与工具名白名单脱敏 `sanitize_voice_tool_label` 保护，绝不暴露参数/路径/命令/报错；若配置 `narrationModel` 则以 2.5s 超时调用轻量模型生成口语进展并在超时/失败时自动回落安全中文短句；工具结束即取消计时器）；
   - 助手完整回复落库回调 `POST /api/internal/voice/reply-ready`（携带 `runId`）时，`on_assistant_reply_ready_with_run` 检测到该轮已有边写边读轨道即转交 `unspoken_remainder` 差额补读并下发 `replaces: "stream:<runId>:fallback:<runId>"` 替换临时流式字幕，避免重读。
6. WHEN Classic 单聊用户发声完毕或首次建连就绪 THEN System SHALL 提供即刻开场应答与多句随机问候：
   - 用户最终转写提交瞬间，服务端立即调用 `pick_opening`（经 `is_social_utterance` 区分寒暄问候 `ANSWERING` 与工作指令 `WORKING` 短句集，按语种选句并记忆上一次开场句避免连续重复）以 `messageId = "opening:<turnId>"` 播报即时开场应答，消除等待模型首字时的冷场；
   - 首次 `client_ready` 通过多句随机 `pick_greeting`（区分中/英文与单聊/群聊句库）播报自然问候（`messageId = "greeting:<sessionId>"`），断线重连不重复播报。
7. WHEN 用户通过键盘快捷键触发听写或运行打包后的 Tauri 桌面端 THEN System SHALL：
   - `WorkspaceShell` 监听用户键盘绑定中的 `dictation` 快捷键并通过 `dictationSignal` 驱动 `ChatView` 一键开始/停止语音便签录制（焦点在输入框内外均可生效，企业暂停态自动屏蔽）；
   - `apps/desktop/src-tauri/tauri.conf.json` 的安全 CSP 显式包含 `script-src 'self' 'wasm-unsafe-eval';`，确保 `libopus-wasm` 在 Tauri WebKit 打包产物中正常执行 `WebAssembly.instantiate`。

## 非功能需求

### 非功能需求 1：性能与实时性

1. WHEN 用户在实时语音控屏模式下说出急停词 THEN System SHALL 在 `200ms` 内完成免模型匹配并下发桌面 `emergency_stop` 与音频停止，无需等待 LLM 返回。
2. WHEN 使用 `CascadedVoiceBrain` 发起级联流式控屏 THEN System SHALL 在收到第一句 `SAY:` 标点后 `< 100ms` 内启动 TTS 合成，收到完整 `ACT:` 行后 `< 20ms` 内派发工具调用，且单次 `/v1/infer/stream` 请求历史消息严禁携带超过 `1` 张屏幕帧。
3. WHEN 单 `worker` 实例并发承载 3 路实时语音会话 THEN System SHALL 保持 Opus 20ms 帧端到端处理抖动 `< 15ms`，无内存泄漏或未释放任务句柄。

### 非功能需求 2：可靠性与容错

1. WHEN 下游客户端消费过慢、输入过载或播放确认停滞 THEN System SHALL 严格执行输入 50 帧上限、输出 1 秒前瞻 / 2 秒缓存上限与 5 秒 `playback.ack` 超时熔断，绝不引发服务端无界内存增长。
2. WHEN Silero VAD 模型缺失/推理出错、Gemini Live 断流、默认模型不支持图片、或 `voice-local` 未启动 THEN System SHALL 分别平滑降级至 Energy VAD、Classic 链路、纯 AX 控件表模式或返回明确可恢复错误码（`voice_local_unavailable` / `voice_model_not_ready` / `voice_model_busy`），不导致 `worker` 进程崩溃或影响其他会话。
3. WHEN 语音连接异常断开、设置热切换、进程收到 `SIGTERM` 或通话达 30 分钟租期上限 THEN System SHALL 释放全部 Opus 编解码器、VAD 线程、活跃 STT/TTS 连接、WarmTtsPool、`voice-local` 租约、定时器和在途 HTTP/LLM 流，并异步刷写未消化的 `voice-digest-silent` 与终态 `voice_sessions`。

### 非功能需求 3：可维护性与可观测性

1. WHEN 扩展新的语音引擎或实时多模态大脑 THEN System SHALL 仅通过实现 `VoiceSttFactory` / `VoiceTtsFactory` 或 `RealtimeVoiceBrain` Trait 注册接入，无需改动 `VoiceSessionConnection`、`VoiceTurnController`、`LiveVoiceCoordinator` 或 `LiveVoiceScreen` 核心逻辑。
2. WHEN 排查延迟或异常通话 THEN System SHALL 输出单行结构化 `tracing` 耗时指标（`stt_final_ms`、`opening_ms`、`accepted_ms`、`first_text_ms`、`first_tts_sent_ms`、`first_audio_ms`、`setup_ms`、`tool_dispatch_ms`、`resumption_count`、`reason_code`），且全程满足隐私白名单。

## 成功定义

- `FP-067` ～ `FP-070` 全部验收标准均存在对应的 Rust 单元测试、PG17 集成测试或黑盒协议测试并全部通过；
- 模拟 Opus WebSocket 通话、Silero/Energy VAD 候选打断与恢复、PTT、5 类路由与 `localOnly` 零外发验证、群聊多 Bot 点名/接力/边写边读同步、以及 `/v1/infer/stream` 级联流式控屏 + `vision_unsupported` 无图 AX 降级测试全部绿灯；
- `cargo clippy --workspace --all-targets -- -D warnings` 与 `cargo deny check` 零告警；
- 企业空间语音治理与日志隐私审计测试 100% 通过。
