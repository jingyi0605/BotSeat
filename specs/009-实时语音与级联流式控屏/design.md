# 设计文档 - 实时语音与级联流式控屏

状态：Done

## 1. 概述

### 1.1 目标

- 在 Rust Cargo Workspace（`botseat-core` / `botseat-db` / `botseat-messaging` / `botseat-server` / `botseat-worker` / `botseat-computer`）中原生重建完整、低延迟、强背压的实时语音与级联流式控屏体系，完整对齐 `Spec 001` 的 **`FP-067` ～ `FP-070`**；
- 严格保持 `botseat-voice.v1` 协议、18 字节二进制 Opus 音频帧与 `hello`/`ready` 能力协商 100% 向前兼容，支持单聊、最多 6 人的多 Bot 群聊、按住说话（PTT）与噪声可恢复的候选打断；
- 将 STT 与 TTS 解耦为可自由混搭的独立阶段工厂，覆盖 Volcengine / Deepgram / Gemini / OpenAI 兼容 HTTP / 本地可选 `voice-local` 容器五类引擎，并在 `localOnly = true` 时保证零云端音频外发；
- 以统一的 `RealtimeVoiceBrain` Trait 同时承载 **Gemini Live 原生全双工** 与 **“普通实时语音 + 默认 LLM”级联流式控屏（`CascadedVoiceBrain`）**，在 `botseat-computer` 暴露轻量多模态流式接口 `POST /v1/infer/stream` 并通过 `CascadedStreamParser` 实现边生成边播报/边控屏、自动无图 AX 降级、免模型 `<200ms` 急停与完整路由协商。

### 1.2 覆盖需求

- `requirements.md` 需求 1（`FP-067`）：单聊实时语音对话、Opus 全双工帧协议、VAD/Silero VAD、打断与 PTT
- `requirements.md` 需求 2（`FP-068`）：多语音引擎独立适配、设置热切换与本地 `voice-local` 按需联调
- `requirements.md` 需求 3（`FP-069`）：群聊实时语音对话、多 Bot 发言权协调、边写边读与字幕音画同步
- `requirements.md` 需求 4（`FP-070`）：实时语音控屏、Gemini Live 与“普通实时语音 + 默认 LLM”级联流式控屏
- `requirements.md` 需求 5（跨 `FP-067` ～ `FP-070`）：企业空间模型治理、隐私零泄露与能力协商边界
- `requirements.md` 需求 6（阶段 5 扩展复刻）：前后端全量复刻、三态统一语音转写（扩展 `Spec 008` `FP-065`）、单聊边写边读与慢工具旁白（`narrationModel`）、开场应答与多句问候、听写快捷键、真实本地推理与桌面端极简重构
- `requirements.md` 非功能需求 1 ～ 3

### 1.3 技术约束

- **后端主进程（`worker` 容器，`botseat-server` + `botseat-worker`）**：Rust Edition 2024、`tokio`、`axum`（HTTP/WS）、`tokio-tungstenite`（上游 WS 语音引擎客户端）、`reqwest`（`rustls-tls`，禁止重定向 `Policy::none()`）、`aes-gcm`（AES-256-GCM 密钥存储）、`libopus` 安全封装（48kHz 上行解码与 24kHz 下行编码，20ms 单声道帧）、纯 Rust `tract-onnx`（`TractSileroScorer`，零 C++ 原生动态库依赖，在独立阻塞线程池运行 Silero VAD v5 的 `[1, 576]` 64 样本滚动上下文与 `[2, 1, 128]` LSTM 循环推理；模型文件通过只读卷 `botseat_voice_models:/voice-models:ro` 挂载，缺失/损坏/异常时平滑降级 Energy VAD）。
- **虚拟电脑推理控制面（`computer` 容器，`botseat-computer` :8790）**：与 `Spec 007` 统一控制面契约并复用 `Spec 008` 四大 LLM 流式协议，统一暴露 `POST /v1/infer/stream`（`application/x-ndjson`，`BOTSEAT_CONTROL_TOKEN` Bearer 鉴权）供级联流式控屏调用，并承载 `SendToUserSpeech` 边写边读推流与 `voice-digest-silent` 记忆隔离模式。
- **可选本地语音容器（`docker/voice-local`，Docker Compose `profile: ["voice-local"]` — 正式架构例外登记）**：
  - **语言例外说明**：本仓库核心后端（`botseat-core`/`db`/`messaging`/`server`/`worker`/`computer`）与 Silero VAD 推理均严格采用纯 Rust 实现；仅显式按需可选的 `docker/voice-local/` 本地推理 Sidecar 容器采用 Python 3.12 + `sherpa-onnx` + `numpy`（`server.py`、`runtime.py`、`requirements.txt`）作为经用户确认的正式架构例外。原因是 `sherpa-onnx` 为 Linux `x86_64`/`arm64` 提供稳定的官方预编译 Python wheel 及 SenseVoice/Whisper/Kokoro 封装，可避免在主 Rust 镜像引入重型 C++/ONNX 交叉编译链。
  - **隔离边界**：核心默认部署严格为 `worker` + `computer` 2 容器；`voice-local` 默认关闭、不暴露宿主端口、不持有聊天数据库或工作区权限，仅挂载读写共享卷 `botseat_voice_models:/models`（与 `worker` 的 `/voice-models:ro` 共享同一命名卷供给已校验 Silero VAD 模型），通过 `BOTSEAT_VOICE_LOCAL_TOKEN` 鉴权提供固定目录模型生命周期管理、流式下载（`2×` 磁盘余量校验 + 60s 停滞检测 + SHA-256 原子切换）、`InferenceSlotGate`（`1 活跃 + 2 排队`，2s 超时返回 `503 voice_model_busy`）与 OpenAI 兼容 `/v1/audio/{transcriptions,speech}`。
- **数据存储**：严格引用 [Spec 002 83 表单一事实源](../002-核心领域模型与PG17数据库基座/docs/schema-and-migration.md) 锁定的 PG17 物理表 `72 voice_sessions`、`73 voice_turns`、`03 system_settings(namespace = 'voice')` 以及频道/群聊/运行表，禁止私自新增表或未登记物理列。
- **企业与隐私约束**：企业空间隐藏模型与语音自定义配置，全部实时语音走 Hub 租约网关，禁用本机语音控屏与 `voice-local` 管理；全链路日志仅允许白名单元数据，严禁落盘或打印音频字节、转写正文、图片 base64、密码框正文与密钥。

## 2. 架构

### 2.1 系统结构

```mermaid
flowchart LR
    subgraph Clients["客户端（Tauri 桌面 / 托管 Web / 移动端）"]
        Mic["48kHz Opus 麦克风 / 24kHz 扬声器\nAEC + PTT + 字幕卡"]
        HostSC["macOS 本机控屏桥接 (Spec 013)\nScreenController + axList + FrameStream"]
    end

    subgraph Worker["worker 单进程（botseat-server + botseat-worker）"]
        Routes["/api/v0/voice/*\n/api/v0/server-settings/voice*"]
        Conn["VoiceSessionConnection (botseat-voice.v1)\n18B 二进制帧 + 快速通道 + 50帧背压"]
        Media["VoiceMediaQueue + OpusCodec\n1s 前瞻 / 2s 上限 / hold&resume"]
        Classic["Classic 模式\nVoiceTurnController (Energy/Silero VAD)\n+ GroupVoiceCoordinator"]
        subgraph LiveStack["全双工与控屏协调层 (LiveVoiceCoordinator)"]
            BrainGL["GeminiLiveSession\n(BidiGenerateContent WS)"]
            BrainCas["CascadedVoiceBrain\n(VTC + CascadedStreamParser + WarmTtsPool)"]
            Screen["LiveVoiceScreen\n(1fps 节流 / AX表 / 急停词 / 动作队列)"]
            Digest["LiveVoiceDigestService\n(10min / 挂断静默消化)"]
        end
        Registry["VoiceProviderRegistry\nVolcengine | Deepgram | Gemini | Compatible | Managed"]
        PG[("PG17\nvoice_sessions\nvoice_turns\nsystem_settings")]
    end

    subgraph Computer["computer 容器 (botseat-computer :8790)"]
        InferStream["POST /v1/infer/stream\n(NDJSON 多模态流, reasoning=off)"]
        AgentExec["后台 Agent 执行 / SendToUserSpeech\nvoice-digest-silent 仅记忆模式"]
    end

    VoiceLocal["显式按需可选容器 voice-local (:8795)\nprofile: voice-local · 卷 botseat_voice_models:/models\n固定目录 + 租约 + /v1/audio/*"]
    VadVol[("共享只读卷\nbotseat_voice_models:/voice-models:ro\n(Silero VAD v5)")]
    Cloud["外部云端语音 / 企业 Hub 语音网关"]

    Mic <-->|"WS botseat-voice.v1"| Conn
    Mic -.HTTP REST.-> Routes
    HostSC <-->|"MachineRelay / ScreenFrameStream"| Screen
    Routes --> PG
    Classic -.只读加载.-> VadVol
    Conn <--> Media
    Conn <--> Classic
    Conn <--> LiveStack
    Classic --> Registry
    BrainCas --> Registry
    BrainCas -->|"POST /v1/infer/stream (NDJSON)"| InferStream
    BrainGL <--> Cloud
    Registry <--> Cloud
    Registry <-->|"内网 Bearer"| VoiceLocal
    VoiceLocal -.写入校验模型.-> VadVol
    LiveStack -->|"NON_BLOCKING 后台任务 / 静默消化"| AgentExec
    Classic <-->|"群聊接力 / 边写边读"| AgentExec
```

### 2.2 模块职责

| 模块（Crate / 路径） | 职责 | 输入 | 输出 |
| --- | --- | --- | --- |
| `crates/botseat-core/src/voice/` | 纯领域契约与零 IO 算法：18B `VoiceFrame` 编解码、`VoiceVad` / `SileroVad` 状态机、`CascadedStreamParser`、`resolve_voice_responders` / `resolve_relay_responders` / `is_addressed_turn`、`strip_voice_mentions` / `is_meaningful_transcript` / `unspoken_remainder`、`match_emergency_stop_phrase` / `parse_instant_screen_command`、`build_live_voice_seed_context` | 字节流、PCM 能量/概率、转写文本、LLM 增量片段 | 结构化帧、VAD 事件、`SAY`/`ACT`/`DONE` 回调、点名列表、预热上下文 |
| `crates/botseat-db/src/repos/voice.rs` | `voice_sessions`、`voice_turns`、`system_settings(namespace='voice')` 异步 `sqlx` 仓储与幂等消息写入 | 会话/话轮/设置领域对象 | 持久化记录与查询视图 |
| `crates/botseat-messaging/src/voice/` | `StreamingStt` / `StreamingTts` / `VoiceSttFactory` / `VoiceTtsFactory` / `VoiceProviderRegistry`、`Volcengine` / `Deepgram` / `Gemini` / `Compatible`（WAV/PCM 归一化与连续重采样）/ `Managed` 适配器与 `WarmTtsPool` | 16kHz PCM 或待合成文本 + 路由配置 | 实时/最终转写事件、24kHz 单声道 PCM 流 |
| `crates/botseat-server/src/voice/` | HTTP/WS 路由、`VoiceService`、`VoiceSettingsService`、`VoiceLocalClient`、`VoiceSessionConnection`、`VoiceMediaQueue`、`OpusCodec`、`TractSileroScorer`（`silero_vad.rs`）、`VoiceTurnController`、`GeminiLiveSession`、`CascadedVoiceBrain`、`LiveVoiceCoordinator`、`LiveVoiceScreen`、`LiveVoicePlayback`、`LiveVoiceDigestService` | 客户端 HTTP/WS 帧、屏幕帧流、群聊结算回调 | WS 音频/控制消息、中继控屏请求、后台任务与静默消化任务 |
| `crates/botseat-worker/src/voice/` & `crates/botseat-worker/src/spec005/daemon_executor.rs` | 群聊语音回合根消息判定、单聊 `SlowToolVoiceNarrator`（`VoiceToolNarratorHook` + `narrationModel`）与边写边读回调、投递完成触发 `on_group_delivery_settled` / `on_reply_ready_with_run`、被点名兜底 `stage_addressed_fallback`、后台任务与 `voice-digest-silent` 调度 | `job_queue` / `channel_deliveries` | Computer 执行请求、Outbox 结算与语音播报触发 |
| `crates/botseat-computer/src/infer_stream.rs` & `crates/botseat-computer/src/runtime/voice_stream.rs` | 控制面 `POST /v1/infer/stream`（NDJSON 多模态流与 `vision_unsupported` 识别）、`SendToUserSpeech` 边写边读分句推流、`voice-digest-silent` 工具裁剪与零回复保障 | 流式推理请求、Agent 流式工具参数 | NDJSON `delta`/`done`/`error`、服务端 `speak_chunk` 回调 |
| `docker/voice-local/` | 可选本地离线语音 Sidecar 容器（Python + `sherpa-onnx` 正式例外）：固定模型目录与官方下载源、流式下载（2× 磁盘/60s 停滞/SHA-256 原子切换）、活跃租约、保留策略回收、`InferenceSlotGate` 与 OpenAI 兼容 `/v1/audio/*` | 内网 Bearer 管理/推理请求 | 模型状态、转写 JSON、24kHz PCM/WAV |
| `apps/desktop/src/features/voice/` & `apps/desktop/src/features/settings/VoiceSection.tsx` | 极简渐进式语音设置页、多服务商音色选择器、`libopus-wasm` 全双工音频与 18B 帧传输层、单聊/群聊通话浮层、语音便签录制条与 `dictation` 听写快捷键 | 用户操作、麦克风音频、WS/HTTP 响应 | 语音设置持久化、全双工 Opus 流与转写输入 |

### 2.3 关键流程

#### 2.3.1 单聊实时语音全双工流、VAD、候选打断与 PTT（`FP-067`）

1. **会话建连与票据鉴权**：
   - 客户端 `POST /api/v0/voice/sessions` 通过所有权守卫、并发上限校验（单认证会话最多 3 路活跃未过期会话）与有效路由检查后写入 `voice_sessions`，将已解析路由快照（含内存态临时凭据，不落库）缓存在 `VoiceService.session_snapshots`，并签发 1 次性 `ticket.<opaque>`（绑定 `sessionId`、`ownerSessionId`、`origin`、`settingsEpoch`、`expiresAt`）。
   - 客户端携带 `Sec-WebSocket-Protocol: botseat-voice.v1, ticket.<opaque>` 升级 `GET /api/v0/voice/sessions/:id/stream`，服务端原子消费并删除票据，校验 `Origin`（将桌面端 `"null"` / `"file://"` 规范化为原生无 Origin）、检查会话与快照未过期或未被设置切换吊销；若已有旧连接则以 `1000` 关闭旧连接实现无损替换。
2. **输入队列与快速通道分离**：
   - `VoiceSessionConnection` 维护两个执行路径：
     - **快速通道（Fast Path）**：`ping`、`playback.ack`、`stop`、`cancel_turn` 直接执行，绝不排在慢 STT 或模型加载之后；
     - **顺序输入队列（Ordered Input Queue）**：二进制音频帧与 `hello` / `input.mode` / `ptt.*` / `screen_control.set` 按到达顺序串行处理，音频帧队列上限 `50` 帧（1 秒音频）。握手初始化期满队列丢最旧帧防启动期误杀；运行期满队列立即发 `error(code="voice_input_overflow", retryable=true)` 并以 `1013` 关闭连接。
3. **编解码与双模式 VAD**：
   - 上行 48kHz 20ms Opus（960 样本）解码为 PCM16 后 3:1 抗混叠降采样为 16kHz（320 样本）送入 `VoiceTurnController`。
   - **Energy VAD**：计算每帧 RMS，阈值 `1400`，连续语音累计 `300ms`（允许内部 `100ms` 音节间隙）触发 `started`，静音累计达 `endSilenceMs`（默认 `650ms`，配置范围 `300..5000ms`）或总时长达 `60_000ms` 触发 `ended`。
   - **Silero VAD v5**：从 `worker` 只读挂载卷 `botseat_voice_models:/voice-models:ro` 加载经 SHA-256 校验的 `silero_vad.onnx` 并在独立工作线程运行，累积 512 样本（32ms @ 16kHz）推理语音概率，不经 RMS 预过滤；阈值 `0.5`、连续 `3` 窗触发 `started`，静音达 `endSilenceMs` 或上限 `60s` 触发 `ended`。模型缺失/损坏/初始化超时（3s）/运行报错时回退 Energy VAD（若发生在话轮中则先用能量判静收尾当前轮再永久切回），并在 `ready` 返回 `vadMode` 与 `vadFallbackReason`。
   - 起句时将最近 `600ms` 的 `PcmPreroll` 按序补送至当前话轮 STT 流，再送当前帧（严格只送一次）。
4. **候选打断（Candidate Barge-in）与无 AEC 保护**：
   - 若 `!echoCancellation || !allowInterrupt`：播报期空闲时不送 VAD、不写 `PcmPreroll`；若已有活跃收音轮则延迟外放直至该轮结束（最长等待 10s）。
   - 若 `echoCancellation && allowInterrupt` 且播报中触发 `barge_in`：
     - 同一话轮仅开启一次候选（`candidateUsed = true`），绝不重置 VAD；
     - 若客户端协商支持 `pauseOutput` 且 `recoverNoise = true`，调用 `connection.hold_output()`（冻结前瞻派发与 5s 确认超时计时）并发送 `output.hold(generation, turnId)`，启动最长 `2000ms` 定时恢复器；
     - 一旦 STT 的 `partial` 或 `final` 通过 `is_meaningful_transcript` 语义过滤（过滤“嗯/啊/uh/hmm”等纯语气词与单字杂音，放行“好/对/停/数字”等有效短答），立即取消定时器、确认打断：调用 `stop_output_generation()`（递增 `generation` 并返回被停止的**旧代次**）、发送 `barge_in(turnId, old_gen)` + `audio.stopped(old_gen, reason="barge_in")` 并取消在途 TTS，确保二者严格早于 `transcript.final`；
     - 若超时 2000ms 仍无有效语义或最终转写无效，则仅在同连接同代次时调用 `connection.resume_output()` 并发送 `output.resume(generation, turnId)` 原地续播。
5. **按住说话（PTT）与播放背压**：
   - `input.mode` 仅在无活跃/收尾话轮时接受切换；`hold` 模式下忽略 VAD 与 `PcmPreroll`，仅在匹配 `pressId` 的 `ptt.start` → `ptt.end` 间上送音频，`ptt.cancel` 静默作废。
   - 下行 24kHz PCM16 按每帧 480 样本（960 字节 / 20ms）编码 Opus，经 `VoiceMediaQueue` 执行 `1000ms` 前瞻窗口与 `2000ms` 队列硬上限；`playback.ack(generation, frameSequence)` 仅接收当前代次且不超过已发送最大序号的确认。

#### 2.3.2 独立 STT/TTS 多引擎适配、`localOnly` 切换与 `voice-local` 联调（`FP-068`）

1. **统一路由解析（单一事实源）**：
   - `VoiceSettingsService::resolve_effective_route()` 是全系统唯一路由解析入口（会话创建、`/check`、试听、旁白合成、离线转写复用均走此函数）。
   - 未显式配置 `routing` 时，从旧版 `defaultProvider`（`volcengine` / `deepgram`）与全局字段派生两侧；配置 `routing` 后严格按 `routing.stt` 与 `routing.tts` 独立解析，若创建会话携带冲突的旧 `provider` 参数则返回 `409 voice_route_conflict`。
   - `localOnly = true` 时强制校验两侧 `kind == "managed"`，否则保存即拒（`400 invalid_voice_settings`）。
2. **五类引擎适配器边界**：
   - `Volcengine`：二进制自定义帧头（首字节 `0x11`，类型 `1/2/9/11/15`）WS 双向流，ASR 终包标志 `0x2`（3s 终结超时，录音模式 20s），TTS 监听事件 `352` 音频帧与 `152` 结束帧。
   - `Deepgram`：`Authorization: Token <key>` 连接 `/v1/listen`（`CloseStream` 终结等待 180ms / 录音模式 20s）与 `/v1/speak`（`Speak` / `Flush`）。
   - `Gemini`：`GeminiLiveStt` 使用 `x-goog-api-key` 连 `BidiGenerateContent`（关闭服务端自动 VAD，由 BotSeat 显式发 `activityStart`/`activityEnd`）；`GeminiTts` 调用 Interactions SSE（`response_format: { type: "audio" }`）流式读取 24kHz PCM。
   - `Compatible`：
     - STT 缓存整轮 16kHz PCM（上限 `1,920,000` 字节 / 60s），`finish()` 时封装 44 字节 RIFF/WAVE 发 `POST {baseUrl}/audio/transcriptions`（15s 超时，禁重定向）；
     - TTS 先经 `split_tts_sentences`（优先句末标点，超长按 `160` 个 Unicode 码点拆分，不断代理对）逐句请求 `POST {baseUrl}/audio/speech`，经 `StreamingTtsAudioNormalizer` 拒绝 MP3/Ogg/FLAC/MP4 压缩魔数、解析任意分块 WAV 头（跳过 `LIST`/`INFO`/`JUNK`/`fact`，支持不定长 `0xffffffff`/`0x7fffffff`）、双声道混单声道并经 `ContinuousMonoResampler`（跨块保留相位与尾样本）连续重采样为 24kHz 单声道 PCM16，首包 10s / 块间空闲 10s / 单段上限 30s 与 16MiB。
   - `Managed`：复用 `Compatible` 适配器指向内网 `http://voice-local:8795/v1` 与 `BOTSEAT_VOICE_LOCAL_TOKEN`，叠加 `VoiceLocalClient` 租约与状态推送（`model.status: loading | ready | failed`）。
3. **设置串行切换与安全排空**：
   - `VoiceService::save_settings` 获取串行写锁并置 `switching_settings = true`（阻塞新会话与探测返回 `409 voice_settings_switching`）；写库成功后先中止全部在途探测与预热，再逐一筛选不满足新策略的会话（停用语音、开启 `localOnly` 后仍在跑云/兼容/Gemini Live、凭据被清除），吊销对应票据并以 `1008` 关闭连接释放全部编解码器与 `WarmTtsPool`。
4. **`voice-local` 模型生命周期与租约管理**：
   - 启动时扫描 `/models` 核对 `.verified-manifest.json` / 离线 `manifest.sha256.json`；
   - `download` 仅允许目录 ID（拒绝 `url`/`path`/`modelsDir` 等字段），检查 `2×` 磁盘余量后下载至临时目录（60s 无字节即判停滞失败）、校验 SHA-256 与必需文件列表后原子切换，保留旧可用版本防止坏包破坏；
   - 语音会话拨入时 `warm` + `POST /leases { action: "acquire" }`（引用计数 +1），断连时 `release`（引用计数 -1）；引用归零后按 `retention` 处理：`release` 立即卸载、`balanced` 空闲 300s 卸载、`resident` 常驻（OOM 时仍优先驱逐空闲模型）；推理执行受 `InferenceSlotGate`（每模型 `1 活跃 + 2 排队`，等待超 `2s` 返回 `503 voice_model_busy`）保护。

#### 2.3.3 群聊实时语音、发言权协调与字幕音画同步（`FP-069`）

```mermaid
sequenceDiagram
    participant U as 客户端
    participant VS as VoiceService
    participant CH as ChannelService / Worker
    participant CP as botseat-computer
    U->>VS: Opus 音频流
    VS->>VS: VAD/STT 产出 final 转写
    VS->>VS: resolve_voice_responders(点名/集体/同音字)
    VS->>CH: send_group_message(clientId=voice:sid:tid, responderIds, metadata.voice)
    CH->>CP: 串行 advance_round (ordinal 1, voice_speech=true)
    CP-->>VS: SendToUserSpeech 逐句回调 speak_group_chunk
    VS->>VS: strip_voice_mentions -> 按 Bot 音色入队 TTS
    VS-->>U: waitForPlayback 播完前序后发 reply.message(id=stream:run:call) + audio.started(speakerBotId) + Opus
    CP-->>CH: 投递完成，发布 Outbox (含被点名兜底)
    CH->>VS: on_group_delivery_settled(runId, roundId)
    VS->>VS: unspoken_remainder 仅补读剩余片段 + 发 replaces 完整字幕
    CH->>CH: resolve_relay_responders 解析 @ 接力 -> 立即排下一个 Bot (提前思考)
```

1. **群聊创建与点名路由**：
   - `channel.kind == "group"` 时校验 `participantBotIds` 去重为 `1..group_max_members(group_mode)`（上限 6），全部为活跃成员且含 `botId`，按频道 `ordinal` 顺序落库。
   - `resolve_voice_responders(text, participants, default_bot_id)`：先匹配中英文集体称呼（`所有人/大家/你们/你俩/两位/各位/诸位` 与词边界 `everyone/everybody/you two/you both/both of you/you all/all of you/y'all`），否则执行非 ASCII 去空白+同音字折叠子串匹配与 ASCII 词边界匹配，移除被更长名称包含的短名；未命中则返回 `[default_bot_id]`。
2. **按 `@` 接力与被点名兜底**：
   - Worker 通过查回合**根消息** `metadata.voice` 判断语音回合（子接力回合的触发消息是上一 Bot 答复，必须追溯 `root_message_id`）。
   - 投递结束时，若满足 `is_addressed_turn` 且未调用过 `SendToUser`（含 `(pass)`），由 `stage_addressed_fallback` 取最后一条非空 `agent_message` 以 `callId = fallback:<runId>` 写入 Outbox 兜底。
   - 回合最后一次投递结束后不走文本自由追问，改由 `resolve_relay_responders` 提取最新回复中的 `@` 提及（若房间仅 1 位其他成员且回复含未命中 `@xxx` 则自动匹配该成员），在未超 `GROUP_MAX_ROUNDS` 与 `GROUP_MAX_MEMBER_TURNS` 时立即于同事务链创建下一接力回合，使下一位 Bot 在上一位播报期间并行提前思考。
3. **边写边读与 `onAudible` 字幕同步**：
   - `botseat-computer` 收到 `voice_speech = true` 时启用 `SendToUserSpeech(to_room = true)`（忽略发往 `"dm"` 或其他频道的消息），按句（≥ 8 字符且遇句末标点）回调服务端 `speak_group_chunk`。
   - 服务端记录 `(runId, callId) -> { raw, generation, speakerBotId, captioned }`，去 `@` 后送入 TTS；`on_group_delivery_settled` 用 `unspoken_remainder(full, raw)` 仅补读尾部未读文字；抢话换代次后直接丢弃旧代次续句。
   - 每次入队播报在 `stream.end()` 启动并行合成后调用 `connection.wait_for_playback(generation, queued_frames * 20ms, buffered_ms + 3000ms)` 等待前序音频真正播完，随后才触发 `onAudible` 下发 `reply.message(speakerBotId, replaces?)`，保证字幕永不抢跑声音。

#### 2.3.4 路由协商与双脑实时语音控屏（`FP-070`）

1. **引擎协商矩阵（个人空间 `bot_dm`）**：

| `realtimeMode` | 条件判定 | 选中引擎 | `capabilities.screenControl` | 建连失败 / 中途断流回退 |
| --- | --- | --- | --- | --- |
| `classic` | 恒定 | Classic（VAD+STT+Agent+TTS） | `false` | — |
| `live` | `!localOnly && geminiApiKey` | `GeminiLiveSession` | `true` | 回退 Classic，发 `screen_control.state(off, live_brain_unavailable)` |
| `live` | 条件不满足 | Classic | `false` | — |
| `cascaded` | `streamInfer` 已注入 && 有效 STT/TTS 均可用 | `CascadedVoiceBrain` | `true` | 回退 Classic，发 `screen_control.state(off, live_brain_unavailable)` |
| `cascaded` | 条件不满足 | Classic | `false` | — |
| `auto`（默认） | 优先 `!localOnly && geminiApiKey` → `GeminiLiveSession`；否则若 `streamInfer` + 有效 STT/TTS → `CascadedVoiceBrain`；否则 Classic | 依序自动择优 | 命中前两者为 `true`，否则 `false` | 同上 |

> 企业空间或群聊会话恒不启用 `GeminiLiveSession` / `CascadedVoiceBrain`，企业空间 `capabilities.screenControl` 恒为 `false`。

2. **建连上下文预热（`build_live_voice_seed_context`）**：
   - `systemInstruction` 硬上限 `3,500` 字符（人设 ≤ `1,200`、已连插件/技能能力摘要 ≤ `400`、长期记忆 `profile` 最多 20 条 ≤ `1,500`、实时行为与控屏规则 ≤ `800`；中文场景自动注入简体中文约束）。
   - 近期消息按时间倒序取最多 30 条，清洗工具 JSON / 超 120 字代码块（`[代码片段已省略]`）/ base64 图片（`[图片]`/`[文件]`），单条超 `600` 字截为头 `400` + `…` + 尾 `180`，总预算 ≤ `4,500` 字且最多 `20` 条，合并相邻同角色后以 `turnComplete: false` 注入。
3. **`CascadedVoiceBrain` 逐行流式控屏与 Observe-Plan-Act 闭环**：
   - 复用 `VoiceTurnController`（支持 Energy/Silero VAD、PTT、`output.hold`/`output.resume`）与 `WarmTtsPool`（24kHz PCM）。
   - `partial` 转写实时送入 `LiveVoiceCoordinator` → `LiveVoiceScreen::hear()`：命中免模型急停词（`停/停止/停一下/别动/stop` 等，长 ≤ 6 字）时，若为终句或带句末标点立即触发 `emergency_stop` + `interrupt()`，否则经 `90ms`（播报/动作中）或 `160ms`（空闲）短防抖后急停，端到端 `< 200ms`。
   - `final` 转写先匹配本地高频即时指令（上下滚/撤销/回车/返回），未命中或继续规划时拼装协议系统提示词（声明 `SAY:` / `ACT:` / `DONE` 格式与当前工具列表）+ 滑动窗口历史（最多 16 条 / 12,000 字）+ 状态更新 + 最新 AX 控件表 + **仅最后一条用户消息附带最多 1 张最新屏幕 JPEG**，调用 `botseat-computer` 的 `POST /v1/infer/stream`。
   - 逐 `delta` 送入 `CascadedStreamParser`：
     - `SAY:` 行（或未以指令前缀开头的普通口语）逢 `。！？!?；;` 或非小数点后的 `. ` 即刻分句回调 `on_speak` → `events.output()` + 串行 `enqueue_tts()`；
     - `ACT:` 行逢换行即解析单行 JSON（支持 `{"tool":...}`、`{"name":...}` 或省略 `tool` 仅带 `{"action":...}` 自动归入 `host_screen`），校验工具白名单后立即回调 `on_action` 派发执行；
     - 忽略 Markdown 代码围栏与单行非法 JSON；遇 `DONE` 结束续步。
   - **无图 AX 自动降级**：若 `/v1/infer/stream` 返回 `{ type: "error", code: "vision_unsupported" }`，立刻在当前会话置 `vision_disabled = true`，移除全部请求图片并在协议提示词中告知模型严格依赖 `AX controls (controlIdx + controlVersion)` 与 `focus_app`，原地重试当前步一次。
   - **有界自主续步（最多 `6` 步）**：若本步派发了同步工具（`host_screen` / `enable_screen_control` / `refresh_screen_controls`），等待全部回执到达；若命中终态状态（`awaiting_user_confirmation_on_mac`、`user_stopped`、`user_took_over`、`screen_off`、`permission_missing`、`screen_space_unsupported`、`already_handled`、`cancelled`）则立刻终止续步（高风险确认窗自动口播“请在屏幕上确认或取消”）；否则等待新屏幕帧或 `120ms` 稳定期，清除前序消息中的旧截图，携带工具结果、最新 AX 控件表与最多 1 张最新帧发起下一步流式推理。
4. **异步后台任务与静默消化**：
   - `dispatch_background_task`（`NON_BLOCKING`）立即向 `botseat-worker` 投递高优先级用户任务（幂等键 `voice-task:<sessionId>:<taskId>`，显式置 `disableHostScreen = true` 防与语音抢屏）；轮询结算（超时 15 分钟），在线时 `summarize_for_speech(≤ 400 字)` 走 `WHEN_IDLE` 播报，挂断后由常规聊天链路交付完整结果。
   - `LiveVoiceDigestService` 每 10 分钟与挂断时批量抽取通话时间线（`user`/`assistant`/`screen`/`task`）以游标幂等键 `voice-digest:<digestId>:<cursor>` 入队 `voice-digest-silent`（3 次指数退避重试，终态失败写入有界 32 条内存死信队列不打明文日志）；`botseat-computer` 对 `voice-digest-silent` 移除发送消息与控屏工具且强制 `is_delivery_owed = false`，只更新长期记忆绝不产生二次回复。

## 3. 组件和接口

### 3.1 核心组件

覆盖需求：1、2、3、4、5、6

- `VoiceFrameCodec`（`botseat-core`）：18 字节二进制帧零拷贝编解码与边界验证。
- `VoiceVadEngine`（`botseat-core` + `botseat-server`）：统一 Trait 封装 `EnergyVadEngine` 与 `SileroVadEngine`（含运行中故障轮间切换）。
- `VoiceTurnController`（`botseat-server`）：管理单连接收音轮次、600ms 预录、PTT 状态机、候选打断 hold/resume/confirm 与有序提交链（最多 1 路收音 + 最多 2 路排队收尾）。
- `VoiceProviderRegistry`（`botseat-messaging`）：分离 `stt_factory` 与 `tts_factory`，装配五类引擎与 `WarmTtsPool`。
- `VoiceMediaQueue` & `LiveVoicePlayback`（`botseat-server`）：1 秒前瞻、2 秒缓冲上限、代次作废、`wait_for_playback` 与 4 秒 PCM 溢出保护。
- `RealtimeVoiceBrain`（`botseat-server`）：Trait 统一 `GeminiLiveSession` 与 `CascadedVoiceBrain`，由 `LiveVoiceCoordinator` 与 `LiveVoiceScreen` 编排。
- `StreamInferHandler` & `SendToUserSpeech`（`botseat-computer`）：多模态 NDJSON 流式推理控制面端点与边写边读句流推流器。

### 3.2 数据结构

覆盖需求：1、2、3、4、5、6

#### 3.2.1 `VoiceFrame` 二进制帧头（固定 18 字节，大端字节序）

| 字节偏移 | 长度 | 字段 | 约束与说明 |
| --- | --- | --- | --- |
| `0..2` | 2B | `magic` | 固定 `0x4F56`（ASCII `"OV"`） |
| `2` | 1B | `version` | 固定 `1` |
| `3` | 1B | `kind` | `1 = input`（上行），`2 = output`（下行） |
| `4..8` | 4B | `generation` | `u32`，输出代次（上行通常为 `0`） |
| `8..12` | 4B | `sequence` | `u32`，同代次单调递增帧序号 |
| `12..16` | 4B | `timestamp_ms` | `u32`，毫秒时间戳 |
| `16..18` | 2B | `payload_length` | `u16`，≤ `1275` 字节，且 `18 + payload_length == frame.len()` ≤ `1500` |
| `18..` | N B | `payload` | 单帧 20ms 单声道 Opus 数据包 |

#### 3.2.2 `system_settings(namespace = 'voice')` JSONB 存储结构

| 字段 | 类型 | 必填 | 说明 | 约束 |
| --- | --- | --- | --- | --- |
| `enabled` | `bool` | 是 | 实时语音总开关 | 默认 `false` |
| `realtime_mode` | `enum` | 是 | `"auto" \| "live" \| "cascaded" \| "classic"` | 默认 `"auto"` |
| `default_provider` | `enum` | 是 | `"volcengine" \| "deepgram"` | 兼容字段，默认 `"volcengine"` |
| `volcengine` / `deepgram` / `gemini` | `object` | 是 | 各云端 URL、ResourceId 与 AES-256-GCM 密文 API Key | 绝不明文返回 |
| `stt_model` / `tts_model` / `voice` / `language` / `narration_model` | `string` | 是 | 兼容模型与旁白模型覆盖 | 字符串长度 ≤ 200 |
| `interaction` | `object` | 是 | `{ endSilenceMs, vad, allowInterrupt, recoverNoise }` | `endSilenceMs ∈ [300, 5000]` |
| `routing` | `Option<object>` | 否 | `{ transcribeNotes?, localOnly, retention, stt, tts }` + 独立兼容密钥密文 | `localOnly=true` 时两侧必为 `managed` |

#### 3.2.3 `voice_sessions` 与 `voice_turns` 核心列（严格引用 `Spec 002` 83 表单一事实源）

物理表定义唯一以 [002/docs/schema-and-migration.md](../002-核心领域模型与PG17数据库基座/docs/schema-and-migration.md) 域 8 编号 `72`、`73` 为准，本 Spec 零私自扩表、零未登记物理列：

- **`72 voice_sessions`**：`id UUID PK`、`owner_user_id TEXT NOT NULL`（本地新建填 UUID v7 字符串，企业空间直接兼容 Hub 外部非 UUID `memberId`）、`channel_id UUID NOT NULL REFERENCES channels(id)`、`bot_id UUID NULL`、`participant_bot_ids JSONB NOT NULL DEFAULT '[]'`（群聊有序参与者 UUID 数组）、`mode TEXT NOT NULL`（如 `classic` / `gemini_live` / `cascaded` / `group`）、`provider_id TEXT NOT NULL`、`provider_metadata JSONB NOT NULL DEFAULT '{}'`（结构化承载 `owner_session_id`、`client_platform`、`client_instance_id`、`voice`、`route_summary`、`expires_at`、`close_reason`、`context_session_id` 等会话扩展元数据，绝不存密钥或音频原文）、`status TEXT NOT NULL CHECK (status IN ('created','active','closing','ended','failed'))`、`started_at TIMESTAMPTZ NULL`、`ended_at TIMESTAMPTZ NULL`、`created_at TIMESTAMPTZ`、`updated_at TIMESTAMPTZ`。
  - 常用查询索引：`(owner_user_id, status, created_at)`、`(bot_id, status)`、`(channel_id, created_at)`。
- **`73 voice_turns`**：`id UUID PK`、`session_id UUID NOT NULL REFERENCES voice_sessions(id) ON DELETE CASCADE`、`sequence INT NOT NULL`、`generation BIGINT NOT NULL DEFAULT 1`、`speaker_bot_id UUID NULL`、`status TEXT NOT NULL`（`listening|processing|speaking|output_paused|completed|superseded|interrupted|cancelled|failed`）、`transcript_user TEXT NULL`、`transcript_assistant TEXT NULL`、`screen_control_meta JSONB NULL`（结构化承载控屏动作摘要、`reason_code`、`run_id`、`user_message_id`、`assistant_message_ids`、`duration_ms`、`language` 等扩展元数据）、`started_at TIMESTAMPTZ NULL`、`completed_at TIMESTAMPTZ NULL`、`created_at TIMESTAMPTZ`。
  - 常用查询索引：`(session_id, sequence)`、`(session_id, status)`。

#### 3.2.4 `ComputerStreamInferenceRequest` 与 `ComputerStreamInferenceEvent`

| 字段 | 类型 | 必填 | 说明 | 约束 |
| --- | --- | --- | --- | --- |
| `instructions` | `String` | 是 | 系统提示词与逐行协议说明 | 非空，≤ 20,000 字 |
| `messages` | `Vec<StreamMessage>` | 是 | `{ role: user\|assistant, text, images? }` | 1～40 条，总字数 ≤ 200,000；`images` 仅 `jpeg/png/webp`，最多 2 张，单张 base64 ≤ 4,000,000 |
| `model` | `Option<String>` | 否 | `providerId/modelId` | 省略使用当前默认模型 |
| `reasoning` | `ReasoningLevel` | 否 | 思考档位 | 默认 `"off"` |
| `max_tokens` | `u32` | 否 | 最大输出 Token | `64..=8192`，默认 `1024` |
| `timeout_ms` | `u64` | 否 | 单步超时毫秒 | `1000..=90000`，默认 `30000` |

NDJSON 响应事件：`{"type":"delta","text":"..."}`、`{"type":"done","text":"...","providerId":...,"modelId":...,"usage":{...}}`、`{"type":"error","code":"...","message":"..."}`。

### 3.3 接口契约

覆盖需求：1、2、3、4、5（完整端点请求/响应示例、WS 消息体、五类引擎线协议与错误码表详见补充文档 [docs/protocol-and-api.md](docs/protocol-and-api.md)）。

#### 3.3.1 实时语音会话与重连接口

- `POST /api/v0/voice/sessions`：创建私聊或群聊语音会话并签发一次性票据（`201`，`Cache-Control: no-store`）。
- `GET /api/v0/voice/sessions/:id`：查询会话详情与有序 `turns` 列表（校验 Bot 所有权与会话归属）。
- `DELETE /api/v0/voice/sessions/:id`：主动结束会话并清理资源。
- `POST /api/v0/voice/sessions/:id/tickets`：为未结束且快照未失效的会话签发重连一次性票据。
- `GET /api/v0/voice/sessions/:id/stream`：升级 `botseat-voice.v1` 全双工 WebSocket。

#### 3.3.2 语音设置、连通性试听与本地模型管理接口

- `GET /api/v0/server-settings/voice` / `PUT /api/v0/server-settings/voice`：读写 `system_settings(namespace='voice')`；企业空间 GET 返回脱敏视图，PUT 拒绝 `403`。
- `POST /api/v0/server-settings/voice/check`：探测已保存 STT/TTS；`stage="tts" && preview=true` 返回 `audio/wav`。
- `GET /api/v0/server-settings/voice/models` / `POST /api/v0/server-settings/voice/models/actions`：代理 `voice-local` 固定目录状态查询与 `download`/`cancel`/`warm`/`unload`（返回 `202`）。

#### 3.3.3 虚拟电脑轻量多模态流式推理接口（与 `Spec 007` 对齐）

- `POST /v1/infer/stream`（`botseat-computer :8790`，与 `Spec 007` 控制面路由契约完全统一）：`BOTSEAT_CONTROL_TOKEN` 鉴权，输出 `application/x-ndjson`；级联流式控屏（`CascadedVoiceBrain`）统一经此端点发起多模态流式推理，支持取消信号瞬间中止上游 HTTP/WS 模型请求。

## 4. 数据与状态模型

### 4.1 数据关系

- `72 voice_sessions` 严格按 [002/docs/schema-and-migration.md](../002-核心领域模型与PG17数据库基座/docs/schema-and-migration.md) 归属 `owner_user_id TEXT`（个人/企业双模式兼容）、单个 `channel_id` 与默认 `bot_id`，并一对多关联 `73 voice_turns`；群聊成员清单以有序 UUID 数组保存于 `voice_sessions.participant_bot_ids (JSONB)`，会话模式写入 `voice_sessions.mode` 并结合 `channels.kind`（`bot_dm` vs `group`）校验，拒绝 `external_dm`（`409 external_channel_read_only`）。
- 每轮有效转写以幂等键 `client_id = voice:<sessionId>:<turnId>` 写入 `17 channel_messages`（`metadata.voice` 包含 `{ sessionId, turnId, durationMs, provider, language? }`），并在群聊中驱动 `19 channel_rounds` / `20 channel_deliveries`。
- `voice_sessions.provider_metadata (JSONB)` 记录实际语音引擎路由摘要、会话租期（`expires_at`）、客户端标识、关闭原因与安全错误分类；`voice_turns.screen_control_meta (JSONB)` 记录话轮关联的控屏步数、原因码与 `run_id`/`message_id` 引用；两处均严禁存储密钥、原始音频或密码框正文。

### 4.2 状态流转

#### 4.2.1 `VoiceSession` 生命周期状态机

| 状态 | 含义 | 进入条件 | 退出条件 |
| --- | --- | --- | --- |
| `created` | 已建会签票，待 WS 建连 | `POST /voice/sessions` 成功 | 完成 `hello`→`ready` 进入 `active`；超时/取消/设置吊销进入 `ended`/`failed` |
| `active` | 实时通话进行中 | WS 握手完成 | 主动挂断、30 分钟租期到期、设置切换吊销或不可恢复故障 → `closing` → `ended`/`failed` |
| `closing` | 正在排空连接与刷写摘要 | `close_session` 触发 | 资源清理与 `voice-digest-silent` 入队完毕 → `ended`/`failed` |
| `ended` / `failed` | 终态 | 正常结束或异常终止 | 终态不可重连，换票返回 `409 voice_session_ended` |

#### 4.2.2 `VoiceTurnController` 话轮与候选打断状态机

| 状态 | 含义 | 进入条件 | 退出条件 |
| --- | --- | --- | --- |
| `idle` | 等待说话（持续滚动 600ms 预录） | 初始化或上一轮封口 | VAD `started` 或 `ptt.start` → `recording` |
| `recording` | 正在流式上送音频至 STT | 分配 `turnId` 并共享 STT `OnceCell/Future` | VAD `ended` / 满 60s / `ptt.end` → `finalizing`；`ptt.cancel` / `cancel_turn` → `aborted` |
| `candidate_hold`（叠加态） | 播报期检测到疑似插话，暂挂外放（≤ 2s） | `recording` 中同代次首次触发 `barge_in` 且 `pauseOutput && recoverNoise` | 有效 `partial`/`final` → 确认打断（递增 `generation`）；2s 超时或无效终态 → 同代次 `output.resume` |
| `finalizing` | 已解绑收音，按起句顺序等待 STT 结束与提交 | 封口一次（最多 2 路排队收尾） | 有效文本 → `accept_transcript` 提交；空白/语气词/报错 → 清除暂存字幕并结束 |

#### 4.2.3 `CascadedVoiceBrain` Observe-Plan-Act 状态机

| 状态 | 含义 | 进入条件 | 退出条件 |
| --- | --- | --- | --- |
| `idle` | 等待用户最终转写或空闲后台播报 | `connect` 完成 / 回合完成 / `interrupt` | 收到有效 `final` 转写或 `pending_announcements` → `streaming` |
| `streaming` | 拉取 `/v1/infer/stream` 并逐行解析 `SAY`/`ACT`/`DONE` | 发起第 `k` 步推理（`1..=6`） | 流结束且有同步工具在途 → `awaiting_tools`；无工具或遇 `DONE`/错误 → `idle`；遇 `vision_unsupported` → 置无图模式重试当前步；打断/急停 → `idle` |
| `awaiting_tools` | 等待本步全部同步工具回执 | 流结束且存在未决同步工具 | 全回执且非终态且步数 `< 6` 且未见 `DONE` → 等新帧/120ms → `streaming`（`k+1`）；命中确认窗/用户停/上限 → `idle` |
| `closed` | 会话关闭 | `close()` | 终态，立即中止全部在途流与工具 |

#### 4.2.4 `voice-local` 模型磁盘与内存状态机

- **磁盘状态**：`not_installed` → `downloading` → `verifying`（SHA-256 + 必需文件核验 + 原子切换）→ `installed`（失败或取消清理临时目录回到原状态或 `failed`）。
- **内存状态**：`unloaded` → `loading` → `ready`（受 `active_leases` 计数保护，活跃时 `unload` 拒斥 `409`；租约归零按 `release`/`balanced(300s)`/`resident` 回到 `unloaded`；加载异常 → `failed`）。

## 5. 错误处理

### 5.1 错误类型

- **鉴权、所有权与企业治理（`401`/`403`）**：未登录、Bot 越权、一次性票据无效/过期/Origin 不匹配、`enterprise_voice_unauthorized`、企业空间禁止修改语音配置或本地模型（`enterprise_model_managed_by_hub`）、企业空间禁用语音控屏（`screen_space_unsupported`）。
- **配置校验与状态冲突（`400`/`409`/`429`）**：`invalid_voice_settings`、`voice_route_conflict`、`voice_invalid_participants`、`voice_provider_unconfigured`、`voice_settings_switching`、`voice_session_ended`、`voice_session_expired`、`external_channel_read_only`、`voice_concurrency_limit`、`voice_model_not_ready`、`voice_model_in_use`、`voice_format_unsupported`。
- **实时流、上游与降级（WS `error` / `screen_control.state.reasonCode` / NDJSON `error`）**：`voice_codec_unavailable`、`voice_input_overflow`、`voice_turn_busy`、`voice_turn_limit`、`voice_stop_required`、`voice_stt_failed`、`voice_tts_failed`、`voice_check_timeout`、`voice_local_unavailable`、`voice_model_busy`、`live_brain_unavailable`、`vision_unsupported`、`model_unconfigured`、`awaiting_user_confirmation_on_mac`、`user_stopped`、`user_took_over`、`screen_off`、`permission_missing`、`ax_unsupported`。

### 5.2 统一错误响应格式

- HTTP 错误遵循全仓统一契约：`{ "error": { "code", "message", "retryable", "details" } }`。
- WebSocket 错误帧：`{ "type": "error", "version": 1, "sessionId": "...", "sequence": 12, "code": "voice_stt_failed", "message": "...", "retryable": true }`。
- `/v1/infer/stream` 错误行：`{"type":"error","code":"vision_unsupported","message":"Selected inference model does not support image input"}\n`。

### 5.3 处理策略与失败原因提示映射

1. **输入与协议校验**：HTTP 路由与 18B 二进制帧解析器第一时间拒绝非法载荷，WS 协议序列号倒退直接以 `1008` 关闭。
2. **明确失败原因提示（用户可理解、无静默假死）**：
   - `model_unconfigured`（级联模式）：直接口播并字幕提示“当前未配置默认大模型，请在设置中配置模型后再试”；
   - `vision_unsupported`（级联模式）：无感降级纯 AX 控件表并重试一次，不中断通话；
   - `live_brain_unavailable`：自动平滑切换 Classic 并向客户端下发 `screen_control.state(off, live_brain_unavailable)` 提示控屏已退出；
   - `permission_missing` / `screen_off` / `screen_space_unsupported` / `user_stopped`：均原样透传确定性 `reasonCode` 给客户端状态胶囊与模型工具回执，指引用户开启 macOS 屏幕录制/辅助功能权限或点击恢复；
   - TTS 音色被兼容服务 400 拒斥（且非 `voice_format_unsupported`、尚未产出音频）：自动用当前 TTS 路由默认音色静默重试一次，重试仍失败则下发 `voice_tts_failed` 并保留文字字幕不丢内容。
3. **资源泄漏零容忍**：所有上游请求均绑定 `CancellationToken`（`session_cancel` 派生 `turn_cancel` + 超时），任何关闭、抢话或急停在毫秒级取消全部在途任务并释放 `voice-local` 租约。

## 6. 正确性属性

### 6.1 属性 1：单轮至多一次提交与输入有界不变量

*对于任何* 并发上行音频帧、VAD 抖动、PTT 按放与重连序列，每条 `(sessionId, turnId)` 至多提交一次有效消息（受 `voice:<sessionId>:<turnId>` 幂等保护），输入队列永不超过 `50` 帧，收尾排队永不超过 `2` 轮。

**验证需求：** 需求 1、非功能需求 2

### 6.2 属性 2：输出代次单调不可逆与候选暂停不改播位

*对于任何* 抢话、候选暂停/恢复或手动停止交错序列，已停止的旧 `generation` 永不再恢复或发帧；候选暂停（`output.hold`）绝不改变已确认播放位置且不消耗 5 秒 `playback.ack` 超时窗口；确认打断时 `barge_in` 与 `audio.stopped` 恒携带被停止的旧代次且严格早于 `transcript.final`。

**验证需求：** 需求 1、需求 3

### 6.3 属性 3：`localOnly` 零云端外发与企业双仓硬隔离

*对于任何* 开启 `localOnly = true` 的会话、探测、试听或旁白请求，发往云端语音端点的网络请求数恒为 `0`；*对于任何* 企业空间请求，均拒绝自定义语音模型/密钥与 `voice-local` 管理、禁止本机语音控屏（`screen_space_unsupported`），且实时语音必经 Hub 租约网关。

**验证需求：** 需求 2、需求 4、需求 5

### 6.4 属性 4：群聊边写边读无重读与字幕音画同序

*对于任何* 群聊语音回合，投递结算仅补读 `unspoken_remainder`，绝不重播边写边读已播片段；每个 Bot 的 `reply.message` 仅在前序音频被播放确认后发出，且携带与 `audio.started` 一致的 `speakerBotId`。

**验证需求：** 需求 3

### 6.5 属性 5：级联控屏单帧视觉有界与流式即刻派发

*对于任何* 多步 Observe-Plan-Act 级联控屏对话，发往 `/v1/infer/stream` 的历史消息中屏幕帧总数恒为 `0`，仅最新观察消息可带 `≤ 1` 张图片；每条完整 `SAY:` 分句与 `ACT:` 行均在后续文本到达前即刻触发回调；遇 `vision_unsupported` 自动切换无图 AX 模式且不再带图。

**验证需求：** 需求 4、非功能需求 1

### 6.6 属性 6：急停绝对优先与安全闸门不可绕过

*对于任何* 语音控屏操作（无论 `GeminiLiveSession` 还是 `CascadedVoiceBrain`），均必经 `LiveVoiceScreen → MachineRelay → ScreenController`；命中急停词、触发高风险确认窗或用户接管时必须立即中止在途 LLM/工具并停止自主续步；密码框文本与原始音频/密钥永不写入日志。

**验证需求：** 需求 4、需求 5、非功能需求 1

## 7. 测试策略

### 7.1 单元测试

- `botseat-core`：
  - 18B `VoiceFrame` 编解码与越界/错方向/错版本属性测试；
  - `VoiceVad` 与 `SileroVad` 状态机（虚拟时钟、300ms 起句、100ms 音节容差、600ms 预录、60s 上限、运行中故障轮间降级）；
  - `CascadedStreamParser`（逐字节/逐 token 分片、`SAY:`/`ACT:`/`DONE`、围栏忽略、非法单行容错、工具白名单、省略 `tool` 默认 `host_screen`）；
  - `resolve_voice_responders`（集体称呼、同音字折叠、子串消歧、默认回落）、`resolve_relay_responders`、`strip_voice_mentions`、`is_meaningful_transcript`、`unspoken_remainder`；
  - `match_emergency_stop_phrase`、`parse_instant_screen_command`、`build_live_voice_seed_context` 字符预算截断。
- `botseat-messaging`：
  - `StreamingTtsAudioNormalizer` 与 `ContinuousMonoResampler`（任意字节分片 WAV、扩展块跳过、不定长 `0xffffffff`、双声道混单声道、奇数字节跨块、MP3/Ogg 魔数拒斥、截断样本报错）；
  - 五类语音适配器 Mock WS/HTTP 契约测试与凭据脱敏断言。

### 7.2 集成测试

- 一次性 PG17 测试库（`bash scripts/test-db.sh`）：
  - `voice_sessions` / `voice_turns` / `system_settings(namespace='voice')` CRUD、并发 3 路上限、`voice:<sid>:<tid>` 幂等提交、设置热切换原子吊销受影响会话与保留合规会话；
  - 群聊语音点名、按 `@` 接力提前思考、被点名兜底与 `on_group_delivery_settled` 差额补读集成测试；
  - `voice-local` Mock/容器模型目录动作（`download`/`cancel`/`warm`/`unload`）、409 活跃占用拒卸、租约引用计数与 `retention` 回收测试。
- 协议回环集成测试：
  - 真实 Opus 编解码 + 本地 `axum` WS 服务端模拟完整通话（`hello`/`ready`、候选暂停与噪声恢复、确定抢话代次验证、PTT、重连换票、50 帧溢出与 5s ack 超时）；
  - `botseat-computer` 本地启动 `POST /v1/infer/stream` + Mock LLM 验证流式 NDJSON、`vision_unsupported` 无图 AX 自动降级、`CascadedVoiceBrain` 6 步 Observe-Plan-Act、`<200ms` 急停中断、高风险确认窗停步与 `voice-digest-silent` 零用户回复。

### 7.3 黑盒与安全对拍测试

- `localOnly = true` 断网/拦截器零云端请求计数断言测试；
- 企业空间语音治理黑盒测试（GET 脱敏、PUT/`/check`/`/models` 返 403、自定义 `provider` 返 403、控屏返 `screen_space_unsupported`、`/v1/infer/stream` 返 `enterprise_stream_unsupported`、走 Mock Hub 租约网关）；
- 结构化日志隐私审计测试（注入假密钥/假密码框/测试转写，扫描全量输出日志确认零泄露）。

### 7.4 验证映射

| 需求 | 设计章节 | 验证方式 |
| --- | --- | --- |
| `requirements.md` 需求 1（`FP-067`） | `design.md` §2.3.1、§3.2.1、§4.2.1、§4.2.2、§6.1、§6.2 | `botseat-core` 帧/VAD 单测 + 真实 Opus WS 全双工与候选打断/PTT 集成测试 |
| `requirements.md` 需求 2（`FP-068`） | `design.md` §2.3.2、§3.2.2、§4.2.4、§6.3 | 五类适配器 Mock 单测 + WAV 重采样单测 + `localOnly` 零外发与 `voice-local` 联调集成测试 |
| `requirements.md` 需求 3（`FP-069`） | `design.md` §2.3.3、§4.1、§6.4 | 点名/接力/去 `@` 单测 + PG17 群聊语音回合、边写边读与 `onAudible` 同步集成测试 |
| `requirements.md` 需求 4（`FP-070`） | `design.md` §2.3.4、§3.2.4、§4.2.3、§5.3、§6.5、§6.6 | `CascadedStreamParser` 单测 + `/v1/infer/stream` 与 `CascadedVoiceBrain` 级联控屏/无图降级/急停集成测试 |
| `requirements.md` 需求 5（企业与隐私） | `design.md` §1.3、§5.3、§6.3、§6.6 | 企业双仓治理黑盒测试 + 日志隐私白名单审计测试 |
| `requirements.md` 需求 6（阶段 5 全量复刻与桌面端极简重构） | `design.md` §1.3、§8.1、§8.2 | `voice_core` 开场/问候/协作选人单测 + 3 路并发 20ms 抖动 `< 15ms` 测试 + `voice_ws_loopback`/`voice_settings_and_privacy`/`voice_local_integration` + `docker/voice-local/test_voice_local.py` + `apps/desktop/src/test/voice-parity.test.tsx` + `pnpm run build` |

## 8. 阶段 5 扩展设计：前后端全量复刻与桌面端极简重构

### 8.1 Rust 后端与本地推理对齐设计

1. **统一设置契约与兼容层（`crates/botseat-server/src/voice/settings.rs`）**
   - `StoredProviderSecretBlock` 新增 `stt_url`、`tts_url` 字段（Volcengine 可选自定义 WS 地址）；`PublicProviderSecretView` 同时输出 `baseUrl`、`sttUrl`、`ttsUrl`、`sttResourceId`、`ttsResourceId`、`resourceId`、`configured`、`apiKeySuffix`、`stt: true`、`tts: true`，兼容新旧客户端。
   - `save_settings` 同时解析嵌套 `providers.*` 与扁平顶层字段（`volcengineApiKey`/`geminiApiKey`/`deepgramApiKey`/`volcengineBaseUrl`/`volcengineSttUrl`/`volcengineTtsUrl`/`volcengineSttResourceId`/`volcengineTtsResourceId`/`deepgramBaseUrl`），确保密钥写入、删除（`null`）与保留（省略）语义与 `OutcomeGo` 100% 一致；切换 `routing.transcribeNotes` 从开到关时取消在途转写探测并保持合规通话不断开。
   - `VoiceCapabilitiesView` 增加 `voice_transcription: bool`（个人空间恒为 `true`，表示支持统一语音转写能力；企业空间为 `false`），并将 `VoiceEffectiveRoute` 与 `VoiceRoutingView` 补齐 `localOnly`、`language`、兼容端点 `apiKeyConfigured`/`apiKeySuffix` 等前端所需字段。
   - `crates/botseat-core/src/voice/text.rs` 提供纯函数 `resolve_voice_for_tts_route(bot_voice, tts_kind, route_default_voice)`：严格按当前 TTS 引擎类型过滤不兼容的跨服务商音色 ID（Volcengine `*_bigtts`/`BV*`、Deepgram `aura-*`、Gemini 30 音色、Managed Kokoro 白名单 `MANAGED_KOKORO_VOICES`），安全回落到当前路由默认音色。
2. **统一语音转写三态委托管线（`crates/botseat-server/src/model_gateway/transcription.rs` + `crates/botseat-server/src/voice/service.rs`）**
   - `VoiceService` 暴露 `note_transcription_state()`（返回 `Option<bool>`）与 `transcribe_note(bytes, mime, cancel)`：当个人空间且 `note_transcription_state() == Some(true)` 时，经既有沙箱化 FFmpeg 白名单解码为 16kHz 单声道 `s16le` PCM 并按 `<= 60s` 分段，逐段打开 `VoiceProviderRegistry::build_stt` 推送并拼接最终文本（保留并发 2、25MB、44B、120s 超时、100k 字符上限与 `422 no_speech` 约束）。
   - 严格三态路由契约（与代码一致并交叉登记至 `Spec 008` `FP-065`）：
     - `note_transcription_state() == None`：保持既有 `ModelSettingsRepo` 独立转写配置与接口 100% 向后兼容；
     - `note_transcription_state() == Some(false)`：`GET /api/v0/server-settings/transcription` 返回合成关闭视图，`PUT /api/v0/server-settings/transcription` 返回 `409 voice_transcription_managed`，`POST /api/v0/transcriptions` 返回 `503 transcription_not_configured`；
     - `note_transcription_state() == Some(true)`：`GET /api/v0/server-settings/transcription` 返回当前有效语音 STT 的合成视图，`PUT /api/v0/server-settings/transcription` 返回 `409 voice_transcription_managed`（引导在语音设置页统一修改），`POST /check` 与 `POST /api/v0/transcriptions` 自动委托 `VoiceService`。
3. **单聊边写边读、慢工具旁白（`narrationModel`）与开场应答/多句问候**
   - **开场应答与多句问候（`crates/botseat-core/src/voice/text.rs` + `crates/botseat-server/src/voice/connection.rs`）**：实现 `is_social_utterance`、`opening_language`、`pick_opening` / `pick_opening_with_seed`（区分 `ANSWERING` 寒暄句集与 `WORKING` 工作应答句集，同连接记录 `last_opening` 避免连续重复）与多句随机 `pick_greeting`；Classic 单聊用户话轮提交瞬间立即以 `messageId = "opening:<turnId>"` 播报开场应答，首次 `client_ready` 以 `messageId = "greeting:<sessionId>"` 播报随机问候。
   - **单聊边写边读与慢工具旁白（`crates/botseat-server/src/voice/service.rs` + `crates/botseat-worker/src/agent_loop/loop_runner.rs` + `crates/botseat-worker/src/spec005/daemon_executor.rs` + `crates/botseat-worker/src/voice/group_relay.rs`）**：
     - `EffectiveVoiceRuntimePlan` 与 `VoiceSessionSnapshot` 透传 `narration_model`；单聊 `BotWake` 负载附带 `voiceSpeech: true`、`voiceNarration: true` 与 `narrationModel`；
     - `AgentLoopRunner` 新增 `VoiceToolNarratorHook` Trait，在工具调度外围自动启动/取消旁白计时器；`SlowToolVoiceNarrator` 执行 `3000ms` 沉默 + `1500ms` 开场预留窗口、单轮上限 `5` 条、`SaidLog` 去重与 `sanitize_voice_tool_label` 工具名脱敏，配置 `narrationModel` 时以 2.5s 超时调用轻量模型生成简短进展口播（失败自动回落安全中文短句）；
     - `POST /api/internal/voice/reply-ready` 接受可选 `runId`，`VoiceService::on_assistant_reply_ready_with_run` 检测到该轮已有流式播报轨道（`has_stream_track`）即按 `unspoken_remainder` 补读剩余内容并以 `replaces: "stream:<runId>:fallback:<runId>"` 替换流式字幕。
4. **Gemini 协议、全双工 PTT、租约续租与群语音协同（`botseat-messaging` / `botseat-core` / `botseat-server` / `botseat-worker`）**
   - `GeminiTtsSession` 对齐官方 Interactions API 请求格式及 SSE `event_type == "step.delta"` + `delta.type == "audio"` 解析；`GeminiLiveSttFactory` 等待 `setupComplete` 后才发 `activityStart` 与音频，设置 `VERBATIM` 与 `interimInputTranscription`，`check_connection()` 仅验证 `setupComplete`。
   - `GeminiLiveSession` 支持 `BOTSEAT_GEMINI_LIVE_MODEL`、`thinkingConfig`、`setupComplete` 后发送种子上下文、`end_input()`（`audioStreamEnd: true`）；`connection.rs` 在 Gemini Live 下支持 `input.mode`/`ptt.*` 缓冲、首连问候及 `managed` 租约 25s 保活续租。
   - `group_routing.rs` + `service.rs` + `group_relay.rs` 实现 `resolve_coordinated_voice_responders`、记忆种子加载与 Bot 专属 `voice` 透传。
5. **纯 Rust Silero VAD v5（`tract-onnx`）与 `docker/voice-local/` 真实 `sherpa-onnx` 运行时**
   - `crates/botseat-server/src/voice/silero_vad.rs` 实现 `TractSileroScorer`：基于纯 Rust `tract-onnx` 加载只读卷 `silero_vad.onnx`（校验可选 SHA-256 清单），维护 64 样本滚动上下文（`input: [1, 576]`）与 `[2, 1, 128]` LSTM 状态执行 512 样本/32ms 窗口真实推理；模型缺失/损坏/运行异常时诚实降级 Energy VAD 并上报 `vadFallbackReason`。
   - `docker/voice-local/`（`Dockerfile`、`requirements.txt`、`catalog.json`、`runtime.py`、`server.py`、`test_voice_local.py`）：内置 `sherpa-onnx` + `numpy` 依赖、`SherpaOnnxBackend`（SenseVoice/Whisper ASR 与 Kokoro TTS 14 音色映射）与 `k2-fsa/sherpa-onnx` / `snakers4/silero-vad` 官方下载地址；流式下载前校验 `2×` 磁盘余量（`507 voice_disk_full`）、60s 停滞超时（`503 voice_model_download_stalled`）、防路径穿越安全解压与原子目录切换；推理入口由 `InferenceSlotGate`（`1 活跃 + 2 排队`，超时 2s 返回 `503 voice_model_busy`）保护。

### 8.2 桌面端极简架构设计（`apps/desktop`）

1. **极简渐进式信息架构（语音设置页）**
   - 顶层主卡片仅展示核心控制项（`启用实时语音`、`实时语音模式`、`语音服务商`、`启用语音转写`、当前在线服务商 API 密钥与外链/删除按钮、折叠的隐私与音频位置说明），避免冗余解释文字；
   - 音色与连通性卡片展示 `默认音色`（随当前 TTS 服务商动态切换）与 `测试连接` / `试听音色`；
   - `语音交互` 卡片包含 `默认输入模式（仅本设备）`、5 档停顿预设 + 自定义 ms、`说话检测`、`允许打断播报` 与 `误打断自动恢复`；
   - 本地模型管理仅在选择 `managed` 本地语音时展开，低频参数（播报模型、自定义 URL/ResourceId）折叠在 `高级设置` 中；企业空间严格隐藏全部模型/服务商/密钥/音色控制项。
2. **目录与模块划分**
   - `apps/desktop/public/worklets/live-voice-capture.js`：极简 `AudioWorkletProcessor`（`botseat-voice-capture`）低延迟采集麦克风 PCM。
   - `apps/desktop/src/lib/voice-catalog.ts`：完整 Volcengine 分组音色库、Gemini 30 音色、Deepgram Aura 2 音色、Managed Kokoro 14 音色、中文友好展示名与 `resolveBotVoicePickerState()`。
   - `apps/desktop/src/lib/live-voice-transport.ts`：`LiveVoiceTransport`（WS `botseat-voice.v1` 控制信令 + 18B `0x4F56` 帧编解码 + `PttController` + `localStorage["botseat:voice-input-mode"]` `open`/`hold` 订阅）。
   - `apps/desktop/src/lib/live-voice-audio.ts`：`LiveVoiceAudio`（`libopus-wasm` 48kHz 编码 / 24kHz 解码 + `PlaybackOutputScheduler` 无损暂停/恢复与 `playback.ack` + 麦克风权限/HTTPS 安全上下文能力评估）。
   - `apps/desktop/src/i18n/voice.ts`：集中维护 100% 对称的中英文语音文案（前端业务组件零硬编码中文）。
   - `apps/desktop/src/features/voice/useLiveVoice.ts`、`apps/desktop/src/features/voice/LiveVoiceLayer.tsx` 与 `apps/desktop/src/features/voice/live-voice.css`：单聊与群聊实时语音通话层，适配 `botseat-rs` 设计令牌。
   - `apps/desktop/src/features/voice/useVoiceRecorder.ts`、`apps/desktop/src/features/voice/VoiceMemoLayer.tsx` 与 `apps/desktop/src/features/voice/voice-memo.css`：极简液态玻璃风格输入框录音条（Canvas 声波、计时、丢弃/发送、转写中与失败重试）。
   - `apps/desktop/src/features/voice/VoicePickers.tsx`：`VolcengineVoiceSelect`、`ProviderVoiceSelect`、`BotProviderVoiceSelect`、`VoiceKeyLink`。
   - `apps/desktop/src/features/settings/VoiceSection.tsx`：按极简渐进式层次重构，与 `apps/desktop/src/features/settings/SettingsUi.tsx` 原语无缝融合。
   - 接入点与打包 CSP：`apps/desktop/src/app/WorkspaceShell.tsx`（监听 `dictation` 快捷键透传 `dictationSignal`）、`apps/desktop/src/features/chat/ChatView.tsx`（单聊/群聊顶部实时语音入口 + 输入框语音便签按钮、录制层与 `dictationSignal` 联动）、`apps/desktop/src/features/workspace/BotSettingsPanel.tsx`（`BotProviderVoiceSelect`）、`apps/desktop/src-tauri/tauri.conf.json`（CSP 增加 `script-src 'self' 'wasm-unsafe-eval';` 保障打包产物加载 `libopus-wasm`）。

## 9. 风险与待确认项

### 9.1 风险

- **Rust `libopus` 动态库与纯 Rust `tract-onnx` CPU 推理开销**：`libopus` 在 Linux 容器镜像中需通过 `opus-dev`/`opus` 固定链接；`tract-onnx` 在独立阻塞线程池执行 32ms Silero VAD 窗口推理（每次 < 1ms），并保留运行期错误无缝降级 Energy VAD 机制。
- **级联模式弱视觉或非协议遵循模型的输出漂移**：部分默认 LLM 可能忽略 `SAY:`/`ACT:` 前缀或包裹 Markdown 代码块；`CascadedStreamParser` 已内置围栏忽略与普通口语兜底，仍需在实测阶段用主流国内/海外模型集合验证 `ACT:` JSON 产出稳定性。
- **慢批量 STT 与 2 秒候选暂停窗口的竞态**：批量 HTTP STT（兼容服务 / `voice-local`）无 `partial` 输出，若识别耗时超过 2000ms，候选暂停会先恢复外放再于 `final` 到达后停播；需在实测文档中记录不同本地模型的实测 P95 延迟以供后续调优。

### 9.2 待确认项

- **本地语音模型可选 SHA-256 固定值与离线镜像包**：`docker/voice-local/catalog.json` 已内置官方 `k2-fsa/sherpa-onnx` 与 `snakers4/silero-vad` 下载地址，生产离线内网部署可通过 `VOICE_LOCAL_MIRROR_DIR` 或自定义 `manifest.sha256.json` 进一步锁定哈希值。
- **打包后 Tauri WebKit 实机音频验收**：`apps/desktop/src-tauri/tauri.conf.json` 已补齐 `script-src 'self' 'wasm-unsafe-eval';`，发布桌面安装包前建议在 macOS/Windows 打包产物上实机验证一次 `libopus-wasm` 通话链路。
