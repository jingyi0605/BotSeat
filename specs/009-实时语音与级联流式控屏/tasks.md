# 任务清单 - 实时语音与级联流式控屏（人话版）

状态：In Review

## 这份文档是干什么的

这份任务清单把 `Spec 009`（对应 `FP-067` ～ `FP-070`）拆成按顺序落地、每一步都能跑测试验收的施工步骤，让人一眼看清先做什么、改哪里、先不碰什么、以及怎么算真正做完。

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
- 每做完一个任务，必须立刻更新这里与 `Spec 001` 对账总表

---

## 阶段 1：单聊实时语音基座、Opus 帧协议与 VAD/打断状态机（`FP-067`）

- [x] 1.1 在 `botseat-core` 与 `botseat-db` 落地语音契约、18 字节二进制帧与 PG17 仓储
  - 状态：DONE
  - 这一步到底做什么：把 `botseat-voice.v1` 协议消息、18 字节音频帧编解码、核心错误码和纯函数工具（语气词过滤 `is_meaningful_transcript`、文本规范化）写进 `botseat-core`，并在 `botseat-db` 严格按 `Spec 002` 83 表单一事实源（`002/docs/schema-and-migration.md`）写好 `72 voice_sessions`（含 `owner_user_id TEXT`、`participant_bot_ids JSONB`、`provider_metadata JSONB`）、`73 voice_turns`、`03 system_settings(namespace='voice')` 的异步读写和并发上限查询。
  - 做完你能看到什么：所有语音帧解析与数据库读写都有编译期类型校验，且 100% 对齐 `Spec 002` 83 表单一事实源、不新增冗余表或未登记物理列。
  - 先依赖什么：`Spec 002`（PG17 核心表与 `sqlx` 迁移已就绪）、`Spec 004`（鉴权与所有权守卫就绪）
  - 开始前先看：
    - `requirements.md` 需求 1
    - `design.md` §3.2.1「`VoiceFrame` 二进制帧头」、§3.2.3「`voice_sessions` 与 `voice_turns` 核心列」、§4.1
    - `docs/protocol-and-api.md` §2.1、§2.2
  - 主要改哪里：
    - `crates/botseat-core/src/lib.rs`
    - `crates/botseat-core/src/voice/{mod.rs,frame.rs,protocol.rs,text.rs}`
    - `crates/botseat-core/tests/voice_core.rs`
    - `crates/botseat-db/src/repos/voice.rs`
    - `crates/botseat-db/src/repos/mod.rs`
    - `crates/botseat-db/src/lib.rs`
    - `crates/botseat-db/tests/voice.rs`
  - 这一步先不做什么：不写上游语音服务商适配器，也不写 WebSocket 连接层。
  - 怎么算完成：
    1. 18 字节帧头魔数 `0x4F56`、方向、长度上限（1500B / Opus 1275B）校验全覆盖；
    2. `voice_sessions` 并发 3 路统计与 `voice_turns` 幂等读写通过临时 PG17 测试。
  - 怎么验证：
    - `cargo test -p botseat-core --test voice_core && bash scripts/test-db.sh -p botseat-db --test voice`
  - 对应需求：`requirements.md` 需求 1 / 验收 1.1、1.3、1.7（`FP-067`）、非功能需求 3（可观测性日志白名单基础结构）
  - 对应设计：`design.md` §3.2.1、§3.2.3、§4.1

- [x] 1.2 实现 Energy VAD、Silero VAD v5（含平滑降级）与 `VoiceTurnController` 话轮状态机
  - 状态：DONE
  - 这一步到底做什么：做出双模式语音端点检测（默认 Energy VAD + 独立线程从只读共享卷 `botseat_voice_models:/voice-models:ro` 加载 ONNX 运行 Silero VAD v5，模型缺失或异常时轮间自动退回 Energy VAD 并上报 `vadFallbackReason`），以及统一的话轮控制器：600ms 预录、候选打断 `output.hold`/`output.resume`（最长 2 秒防噪声误伤）、确定抢话 `barge_in`、无 AEC 防回声门禁与按住说话（PTT）。
  - 做完你能看到什么：环境杂音暂停后能自动恢复续播，真人插话立刻切代次停播且不丢失前 600ms 语音，按住说话松手提交、滑走取消。
  - 先依赖什么：1.1
  - 开始前先看：
    - `requirements.md` 需求 1 / 验收 1.4、1.5、1.6
    - `design.md` §2.3.1「单聊实时语音全双工流、VAD、候选打断与 PTT」、§4.2.2「`VoiceTurnController` 话轮与候选打断状态机」、§6.1、§6.2
  - 主要改哪里：
    - `crates/botseat-core/src/voice/{vad.rs,preroll.rs}`
    - `crates/botseat-server/src/voice/{silero_vad.rs,turn_controller.rs}`
    - `crates/botseat-server/tests/voice_turn_controller.rs`
  - 这一步先不做什么：不接真实网络 STT/TTS（用 Mock 流验证全部状态迁移）。
  - 怎么算完成：
    1. Energy/Silero VAD 起句、音节容差、静音封口、60s 上限和故障降级全部通过虚拟时钟单测；当前未链接重型 C++ ONNX Runtime 时，即使模型文件校验通过也诚实回落 `vadMode: energy` 并下发 `vadFallbackReason = "onnx_runtime_unavailable"`（保留 `SileroWindowScorer` Trait 供真实 ONNX 推理后端注入，严禁启发式假冒 `silero`）；
    2. 候选暂停 2s 超时恢复、有效 `partial` 立即升级抢话、`barge_in`/`audio.stopped` 携带旧代次且早于 `transcript.final` 全部断言通过；
    3. PTT `start`/`end`/`cancel`/60s 封口及忙时拒绝切换 `input.mode` 全部通过。
  - 怎么验证：
    - `cargo test -p botseat-core --test voice_core && cargo test -p botseat-server --test voice_turn_controller`
  - 对应需求：`requirements.md` 需求 1 / 验收 1.4、1.5、1.6（`FP-067`）、非功能需求 2（Silero VAD 故障平滑降级与背压可靠性）
  - 对应设计：`design.md` §2.3.1、§4.2.2、§6.1、§6.2

- [x] 1.3 实现 Opus 编解码、`VoiceMediaQueue` 背压队列与 `VoiceSessionConnection` WS 路由
  - 状态：DONE
  - 这一步到底做什么：在 `botseat-server` 封装 48kHz→16kHz 上行解码与 24kHz 下行编码的原生 Opus 编解码器，实现 1 秒前瞻 / 2 秒硬上限 / 5 秒 `playback.ack` 停滞检测的 `VoiceMediaQueue`，并打通 `/api/v0/voice/sessions`（建会、查详情、结束、重连换票）与 `/stream` WebSocket（一次性票据、Origin 校验、快速通道与 50 帧输入背压）。
  - 做完你能看到什么：客户端能拿一次性票据连上 WS、完成 `hello`→`ready` 能力协商、双向收发 Opus 帧、断线换票重连不重放问候，输入拥堵或下游卡死能自动保护释放。
  - 先依赖什么：1.2
  - 开始前先看：
    - `requirements.md` 需求 1 / 验收 1.1、1.2、1.3、1.7、需求 5 / 验收 5.2
    - `design.md` §2.3.1、§3.3.1、§4.2.1、§6.1、§6.2
    - `docs/protocol-and-api.md` §1.1、§2
  - 主要改哪里：
    - `docker/worker.Dockerfile`（构建期 `opus-dev`、运行期 `opus`）
    - `crates/botseat-server/build.rs`（强制 `pkg-config --libs opus`，缺失直接 `panic!`）
    - `crates/botseat-server/src/voice/{mod.rs,opus.rs,media_queue.rs,connection.rs,routes.rs,service.rs}`
    - `crates/botseat-server/src/{lib.rs,state.rs,router.rs,middleware/auth.rs}`
    - `crates/botseat-server/tests/voice_ws_loopback.rs`
  - 这一步先不做什么：不接入群聊路由或语音控屏。
  - 怎么算完成：
    1. 一次性票据用完即删，错 Origin 或过期票据返 `403`；单聊 `bot_dm` 强制校验 `channel_members` 成员归属；
    2. 快速通道控制消息（`ping`/`playback.ack`/`stop`/`cancel_turn`）不被慢任务阻塞，输入超 50 帧报 `voice_input_overflow` 并以 `1013` 关闭；
    3. 单聊走默认 `DefaultVoiceTurnCommitHandler` + `/api/internal/voice/reply-ready` 自动触发真实 24kHz Opus TTS 音频帧、`reply.message`、`audio.started` 与 `turn.completed`；WS 断连宽限期与每分钟过期扫描任务回收会话、租约与并发配额。
  - 怎么验证：
    - `cargo test -p botseat-server --lib voice::opus::tests && bash scripts/test-db.sh -p botseat-server --test voice_ws_loopback`
  - 对应需求：`requirements.md` 需求 1（`FP-067`）、需求 5 / 验收 5.2、非功能需求 1（3 路并发 20ms 抖动 `< 15ms`）、非功能需求 2（50 帧输入 / 2s 输出 / 5s ack 熔断与资源释放）
  - 对应设计：`design.md` §2.3.1、§3.3.1、§4.2.1、§6.1、§6.2

### 阶段检查

- [x] 1.4 阶段 1 检查点：单聊全双工 Opus 语音主干站稳
  - 状态：DONE
  - 这一步到底做什么：联合跑一遍阶段 1 的帧解析、VAD、候选打断、PTT 与真实 Opus WS 回环测试，确认核心通道零竞态、零泄漏。
  - 做完你能看到什么：`FP-067` 的底层全双工通话链路可以稳定工作。
  - 先依赖什么：1.1、1.2、1.3
  - 开始前先看：`requirements.md` 需求 1、`design.md` §2.3.1、§6.1、§6.2
  - 主要改哪里：
    - `crates/botseat-core/src/voice/{mod.rs,frame.rs,protocol.rs,text.rs,preroll.rs,vad.rs}`
    - `crates/botseat-db/src/repos/voice.rs`
    - `crates/botseat-server/src/voice/{opus.rs,silero_vad.rs,media_queue.rs,turn_controller.rs,connection.rs,routes.rs,service.rs}`
  - 这一步先不做什么：不提前写多引擎细节或控屏。
  - 怎么算完成：
    1. 阶段 1 全部单测与 PG17 集成测试绿灯；
    2. `cargo clippy --workspace --all-targets -- -D warnings` 零告警。
  - 怎么验证：
    - `cargo clippy --workspace --all-targets -- -D warnings && cargo test -p botseat-server --test voice_turn_controller && bash scripts/test-db.sh -p botseat-db --test voice -p botseat-server --test voice_ws_loopback`
  - 对应需求：`requirements.md` 需求 1（`FP-067`）
  - 对应设计：`design.md` §2.3.1、§3.2.1、§4.2.1、§4.2.2

---

## 阶段 2：多语音引擎独立路由、设置安全切换与本地 `voice-local` 联调（`FP-068`）

- [x] 2.1 在 `botseat-messaging` 实现五类独立 STT/TTS 引擎适配器与 WAV/PCM 流式归一化器
  - 状态：DONE
  - 这一步到底做什么：把 STT 和 TTS 彻底拆成 `VoiceSttFactory` / `VoiceTtsFactory` 和 `VoiceProviderRegistry`，逐个实现 Volcengine（8B 二进制 WS）、Deepgram（WS `linear16`）、Gemini（Live STT WS + Interactions SSE TTS）、OpenAI 兼容 HTTP（批量 WAV 上传 + 160 码点分句 + 连续重采样器与压缩格式魔数拦截）和 `Managed` 适配器，并实现云端 WS 的 `WarmTtsPool`。
  - 做完你能看到什么：任意 STT 与 TTS 都能自由混搭，兼容服务返回任意 8～48kHz 单/双声道 WAV 都能无缝重采样成 24kHz 单声道 PCM，遇到 MP3/Ogg 等非法格式直接报错绝不播杂音。
  - 先依赖什么：1.4
  - 开始前先看：
    - `requirements.md` 需求 2 / 验收 2.2
    - `design.md` §2.3.2「独立 STT/TTS 多引擎适配」、§3.1
    - `docs/protocol-and-api.md` §3
  - 主要改哪里：
    - `crates/botseat-messaging/Cargo.toml`
    - `crates/botseat-messaging/src/lib.rs`
    - `crates/botseat-messaging/src/voice/{mod.rs,registry.rs,warm_pool.rs,volcengine.rs,deepgram.rs,gemini.rs,compatible.rs,wav_normalizer.rs}`
    - `crates/botseat-messaging/tests/voice_providers.rs`
  - 这一步先不做什么：不写设置保存与 `voice-local` 容器管理接口。
  - 怎么算完成：
    1. 五类适配器均通过 Mock WS/HTTP 契约与超时/取消测试；
    2. `StreamingTtsAudioNormalizer` 通过任意字节分片、扩展 RIFF 块、不定长 `0xffffffff`、双声道混单声道、MP3 魔数拒绝与截断报错测试；
    3. 错误信息严禁回显 API Key 或内网令牌。
  - 怎么验证：
    - `cargo test -p botseat-messaging --test voice_providers`
  - 对应需求：`requirements.md` 需求 2 / 验收 2.2（`FP-068`）、需求 5 / 验收 5.3、非功能需求 3（`VoiceSttFactory`/`VoiceTtsFactory` Trait 解耦扩展与隐私日志白名单）
  - 对应设计：`design.md` §2.3.2、§3.1、`docs/protocol-and-api.md` §3

- [x] 2.2 实现 `VoiceSettingsService`、加密存储、`localOnly` 硬隔离、串行切换排空与 `/check` 试听
  - 状态：DONE
  - 这一步到底做什么：在 `botseat-server` 落地 `GET/PUT /api/v0/server-settings/voice` 与 `POST /check`（支持 TTS 试听直接返回 `audio/wav`）：AES-256-GCM 密文落 `system_settings(namespace='voice')`、单一 `resolve_effective_route` 函数、`localOnly=true` 强校验两侧为 `managed`、串行保存加锁并吊销不合规旧通话与票据，同时落地企业空间脱敏与 403 守卫及 Hub 语音租约网关调用钩子。
  - 做完你能看到什么：改完语音配置立刻生效，切到“仅本地”或撤密钥时会把违规的旧通话干脆踢下线而保留合规通话；点一下“测试”或“试听”就能验通配置且不污染任何聊天记录。
  - 先依赖什么：2.1
  - 开始前先看：
    - `requirements.md` 需求 2 / 验收 2.1、2.3、2.4、2.5、需求 5 / 验收 5.1、5.3
    - `design.md` §2.3.2、§3.2.2、§3.3.2、§5.3、§6.3
    - `docs/protocol-and-api.md` §1.2、§6
  - 主要改哪里：
    - `crates/botseat-server/src/voice/{settings.rs,check.rs,enterprise_gateway.rs,service.rs,routes.rs}`
    - `crates/botseat-server/tests/voice_settings_and_privacy.rs`
  - 这一步先不做什么：不写企业 Hub 私有服务端逻辑（仅通过标准化 Hub 客户端接口联调与 Mock 验证）。
  - 怎么算完成：
    1. 密钥省略保留、`null` 清除、非空替换，响应永不透出明文；
    2. `localOnly=true` 下保存非托管路由必拒，且运行时云端请求数为 `0`；
    3. 串行切换期间新会话/探测返 `409 voice_settings_switching`，不合规会话以 `1008` 清理完毕；
    4. 企业空间 GET 脱敏、PUT/`/check`/自定义 `provider` 返 `403`，语音走 Mock Hub 租约。
  - 怎么验证：
    - `bash scripts/test-db.sh -p botseat-server --test voice_settings_and_privacy`
  - 对应需求：`requirements.md` 需求 2 / 验收 2.1、2.3、2.4、2.5（`FP-068`）、需求 5 / 验收 5.1、5.3、非功能需求 2（热切换排空与连接资源回收）、非功能需求 3（结构化日志隐私白名单）
  - 对应设计：`design.md` §2.3.2、§3.2.2、§3.3.2、§6.3

- [x] 2.3 对接可选本地语音容器 `voice-local` 客户端、模型管理接口与会话租约生命周期
  - 状态：DONE
  - 这一步到底做什么：实现 `VoiceLocalClient` 与 `/api/v0/server-settings/voice/models{,/actions}` 代理端点，同步 Docker Compose 中 `worker` 的只读卷挂载 `botseat_voice_models:/voice-models:ro`（供 Silero VAD v5 使用）以及显式按需可选服务 `profile: ["voice-local"]` 定义（默认关闭、不改变核心默认 2 容器部署、不暴露宿主端口、挂载 `botseat_voice_models:/models`），并在语音会话拨入/起句/断连时自动完成 `warm`、`acquire_lease`、`release_lease`、`model.status` 状态推送与 `retention` 策略同步。
  - 做完你能看到什么：不启用本地语音时核心默认部署严格为 `worker` + `computer` 2 容器；按需启用可选 `voice-local` 后可在设置页下载、校验、预热、卸载固定目录模型（并向 `worker` 只读卷提供已校验 Silero VAD 模型），通话结束按保留策略自动回收内存。
  - 先依赖什么：2.2
  - 开始前先看：
    - `requirements.md` 需求 2 / 验收 2.6
    - `design.md` §2.3.2、§4.2.4「`voice-local` 模型磁盘与内存状态机」
    - `docs/protocol-and-api.md` §1.2、§4
  - 主要改哪里：
    - `crates/botseat-server/src/voice/local_client.rs`
    - `docker/voice-local/{Dockerfile,server.py,catalog.json}`
    - `docker/docker-compose.yml`
    - `crates/botseat-server/tests/voice_local_integration.rs`
  - 这一步先不做什么：不在主 `worker` 镜像中预装模型权重，也不允许接口传入外部下载 URL 或本机路径。
  - 怎么算完成：
    1. `voice-local` 未启动时 `/models` 优雅返回 `available: false, health: "unavailable"` 而非 500；
    2. 真实 `docker/voice-local/server.py`（监听 `:8795`）端到端实测通过 `/health`、`/v1/models`、`/v1/models/download`（带 SHA-256 校验与失配 422 拒斥）、`DELETE /v1/models/:id`、`/v1/leases` 获取/续期/释放与 `release`/`balanced`/`resident` 保留策略；未打包 `sherpa-onnx` 与 Kokoro 真实权重时，`/v1/audio/transcriptions` 与 `/v1/audio/speech` 默认均诚实返回 `503 voice_local_{asr,tts}_runtime_unavailable`（严禁伪造语音；仅在集成测试显式设置 `VOICE_LOCAL_TEST_TONE=1` 时返回确定性 24kHz WAV 用于管道联调验证）；
    3. 活跃租约占用时 `unload`/`DELETE` 返回 `409 voice_model_in_use`，断连释放租约后可正常卸载；任何含 `url`/`path` 的非法模型动作请求被严格拒斥，企业空间调用直接 `403`。
  - 怎么验证：
    - `bash scripts/test-db.sh -p botseat-server --test voice_local_integration`
  - 对应需求：`requirements.md` 需求 2 / 验收 2.6（`FP-068`）、需求 5 / 验收 5.1、非功能需求 2（`voice-local` 未启动优雅降级与租约释放）
  - 对应设计：`design.md` §2.3.2、§4.2.4、`docs/protocol-and-api.md` §4

### 阶段检查

- [x] 2.4 阶段 2 检查点：多引擎路由、隐私边界与本地语音全链路验证
  - 状态：DONE
  - 这一步到底做什么：复核 5 类语音路由、热切换排空、`localOnly` 零云端外发、企业空间拒斥和 `voice-local` 租约联调，确保无隐式回退和凭据泄漏。
  - 做完你能看到什么：`FP-068` 全部能力已闭环，个人与企业、云端与本地的边界铁板一块。
  - 先依赖什么：2.1、2.2、2.3
  - 开始前先看：`requirements.md` 需求 2、需求 5、`design.md` §2.3.2、§6.3
  - 主要改哪里：
    - `crates/botseat-messaging/src/voice/{mod.rs,registry.rs,warm_pool.rs,volcengine.rs,deepgram.rs,gemini.rs,compatible.rs,wav_normalizer.rs}`
    - `crates/botseat-server/src/voice/{settings.rs,check.rs,enterprise_gateway.rs,local_client.rs}`
    - `docker/voice-local/{Dockerfile,catalog.json}` 与 `docker/docker-compose.yml`
  - 这一步先不做什么：暂不碰群聊语音和控屏。
  - 怎么算完成：
    1. `voice_providers`、`voice_settings_and_privacy`、`voice_local_integration` 全部通过；
    2. 隐私审计测试证实日志中无任何密钥、转写文本或内网令牌。
  - 怎么验证：
    - `cargo test -p botseat-messaging --test voice_providers && bash scripts/test-db.sh -p botseat-server --test voice_settings_and_privacy --test voice_local_integration`
  - 对应需求：`requirements.md` 需求 2（`FP-068`）、需求 5
  - 对应设计：`design.md` §2.3.2、§4.2.4、§6.3

---

## 阶段 3：群聊实时语音对话、多 Bot 发言权协调与边写边读同步（`FP-069`）

- [x] 3.1 实现群聊语音点名、按 `@` 接力解析与被点名兜底纯逻辑及 Worker 钩子
  - 状态：DONE
  - 这一步到底做什么：在 `botseat-core` 实现 `resolve_voice_responders`（中英文集体称呼、同音字折叠、子串消歧、默认说话人回落）、`resolve_relay_responders`（含单对手 `@xxx` 自动兜底）、`is_addressed_turn`、`strip_voice_mentions` 与 `unspoken_remainder`；在 `botseat-worker` 对根消息带 `metadata.voice` 的群聊回合注入语音/交棒提示、开启 `voice_speech = true`、落盘被点名兜底 `fallback:<runId>`，并在投递结算时通过 `on_group_delivery_settled` 通知 `VoiceService`、同事务提前创建下一 `@` 接力回合。
  - 做完你能看到什么：在群里喊“大家怎么看”或口语叫错同音字也能准确点中对应 Bot；一个 Bot 说完 `@` 另一个 Bot 时，下一位立刻在后台开始想，且被点名绝不会静默冷场。
  - 先依赖什么：1.4、`Spec 005`（群聊 `channel_rounds` / `channel_deliveries` 已就绪）
  - 开始前先看：
    - `requirements.md` 需求 3 / 验收 3.1、3.2、3.3
    - `design.md` §2.3.3「群聊实时语音、发言权协调与字幕音画同步」、§6.4
  - 主要改哪里：
    - `crates/botseat-core/src/voice/{group_routing.rs,text.rs}`
    - `crates/botseat-worker/src/voice/{mod.rs,group_relay.rs}`（含生产 `HttpGroupVoiceSettlementNotifier` 与 `HttpVoiceReplyReadyNotifier`）
    - `crates/botseat-worker/src/{lib.rs,spec005/relay.rs}`
    - `crates/botseat-daemon/src/main.rs`（生产装配注入 HTTP 语音回调 notifier）
    - `crates/botseat-server/src/voice/service.rs`
    - `crates/botseat-worker/tests/group_voice_relay.rs`
  - 这一步先不做什么：先不做边写边读流式句推送（放 3.2）。
  - 怎么算完成：
    1. 群聊建会校验 1～6 名活跃成员且包含默认 Bot，非法返回 `400 voice_invalid_participants`；
    2. 集体称呼、同音字、子串去重、单对手 `@` 接力和被点名兜底单测/集成测试全过；
    3. 抢话发新消息能正确淘汰旧群聊回合且不重复创建重复消息。
  - 怎么验证：
    - `cargo test -p botseat-core --test voice_core && bash scripts/test-db.sh -p botseat-worker --test group_voice_relay`
  - 对应需求：`requirements.md` 需求 3 / 验收 3.1、3.2、3.3（`FP-069`）
  - 对应设计：`design.md` §2.3.3、§4.1、§6.4

- [x] 3.2 打通 `SendToUserSpeech` 边写边读、差额补读与 `onAudible` 字幕音画同步
  - 状态：DONE
  - 这一步到底做什么：在 `botseat-computer` 落地 `SendToUserSpeech(to_room)` 流式切句推流（≥ 8 字符且遇句末标点），在 `botseat-server` 落地 `speak_group_chunk`（记录 `(runId, callId)` 已读原文与代次、去 `@` 按对应 Bot 音色入队 TTS），在投递结算时用 `unspoken_remainder` 只补读未读尾句；并在播报链加入 `wait_for_playback` + `onAudible` 回调，等前序音频播完才下发 `reply.message(speakerBotId, replaces?)`。
  - 做完你能看到什么：群聊 Bot 写出一句就读出一句，念的时候自动去掉 `@名字`，字幕严格跟着当前开口的 Bot 切换且完整落库后无缝替换临时流式字幕，绝不重读已播片段。
  - 先依赖什么：2.4、3.1
  - 开始前先看：
    - `requirements.md` 需求 3 / 验收 3.4、3.5
    - `design.md` §2.3.3、§6.4
    - `docs/protocol-and-api.md` §2.2
  - 主要改哪里：
    - `crates/botseat-computer/src/runtime/{voice_stream.rs,adapter.rs}`
    - `crates/botseat-computer/src/routes/mod.rs`（`/v1/turns` 识别 `voiceSpeech` 并通过 `SendToUserSpeech::for_group_room` 实时推流至 `/api/internal/voice/group-speech-chunk`）
    - `crates/botseat-server/src/voice/{service.rs,media_queue.rs,connection.rs,routes.rs}`
    - `crates/botseat-server/tests/group_voice_streaming.rs`
  - 这一步先不做什么：不在群聊启用本机语音控屏（控屏仅限个人 `bot_dm`）。
  - 怎么算完成：
    1. 边写边读 + 结算补读总朗读文本与原文去 `@` 后完全一致，零重复、零漏句；
    2. 抢话换代次后旧回复续句与结算补读立即作废；
    3. `reply.message` 严格在前序音频 `playback.ack` 追上后发送，且 `replaces` 正确指向 `stream:<runId>:<callId>`。
  - 怎么验证：
    - `bash scripts/test-db.sh -p botseat-server --test group_voice_streaming`
  - 对应需求：`requirements.md` 需求 3 / 验收 3.4、3.5（`FP-069`）
  - 对应设计：`design.md` §2.3.3、§6.4

### 阶段检查

- [x] 3.3 阶段 3 检查点：群聊实时语音协同与音画同步验收
  - 状态：DONE
  - 这一步到底做什么：回放完整多 Bot 群聊语音场景（点名→边写边读→`@` 接力→抢话打断→重连），确认不会出现串音、重复播报或字幕抢跑。
  - 做完你能看到什么：`FP-069` 已具备端到端多 Bot 语音会议能力。
  - 先依赖什么：3.1、3.2
  - 开始前先看：`requirements.md` 需求 3、`design.md` §2.3.3、§6.4
  - 主要改哪里：
    - `crates/botseat-core/src/voice/{group_routing.rs,text.rs}`
    - `crates/botseat-computer/src/runtime/voice_stream.rs`
    - `crates/botseat-worker/src/voice/group_relay.rs`
    - `crates/botseat-server/src/voice/{connection.rs,service.rs,routes.rs}`
  - 这一步先不做什么：暂不开启控屏代码。
  - 怎么算完成：
    1. `group_voice_relay` 与 `group_voice_streaming` 全绿；
    2. 个人单聊既有测试无回归。
  - 怎么验证：
    - `bash scripts/test-db.sh -p botseat-worker --test group_voice_relay -p botseat-server --test group_voice_streaming`
  - 对应需求：`requirements.md` 需求 3（`FP-069`）
  - 对应设计：`design.md` §2.3.3、§6.4

---

## 阶段 4：双脑实时语音控屏、`/v1/infer/stream` 级联流式控屏与终验（`FP-070`）

- [x] 4.1 在 `botseat-computer` 实现 `POST /v1/infer/stream` 多模态 NDJSON 流式推理与 `voice-digest-silent` 隔离
  - 状态：DONE
  - 这一步到底做什么：在 `botseat-computer` 控制面（`:8790`，与 `Spec 007` 对齐）统一新增 `POST /v1/infer/stream`，复用 `Spec 008` 默认模型解析、账号池选槽与四协议底层流式推理，强制默认 `reasoning = "off"`、校验图片张数与大小、模型不支持识图时立即返回 `{ type: "error", code: "vision_unsupported" }`、企业模式直接拒绝 `enterprise_stream_unsupported`；同时落地 `voice-digest-silent` 请求源隔离（移除发送消息与控屏工具且强制 `is_delivery_owed = false`）。
  - 做完你能看到什么：服务端可以用极低延迟向默认大模型发单张最新屏幕帧并逐 token 拿到 NDJSON 文本流，取消信号能秒断上游请求，静默消化任务只更新记忆绝不发消息。
  - 先依赖什么：`Spec 007`（8790 控制面骨架）、`Spec 008`（四协议流式适配与账号池）
  - 开始前先看：
    - `requirements.md` 需求 4 / 验收 4.1、4.5、需求 5 / 验收 5.1
    - `design.md` §2.3.4、§3.2.4、§3.3.3
    - `docs/protocol-and-api.md` §5.1
  - 主要改哪里：
    - `crates/botseat-core/src/voice/infer_stream.rs`
    - `crates/botseat-computer/src/{lib.rs,infer_stream.rs,routes/mod.rs}`
    - `crates/botseat-computer/tests/infer_stream.rs`
  - 这一步先不做什么：不在 `botseat-computer` 解析 `SAY:`/`ACT:`（解析归 `botseat-core`/`botseat-server`）。
  - 怎么算完成：
    1. 请求校验、NDJSON `delta`/`done`/`error` 流式输出、取消中止与超时全通过测试；
    2. 文本模型收图返回 `vision_unsupported`，企业模式返回 `enterprise_stream_unsupported`；
    3. `voice-digest-silent` 工具清单不含 `SendToUser` 与 `host_screen` 且不产生对外消息。
  - 怎么验证：
    - `cargo test -p botseat-core --test voice_cascaded_parser && cargo test -p botseat-computer --test infer_stream`
  - 对应需求：`requirements.md` 需求 4 / 验收 4.1、4.5（`FP-070`）、需求 5 / 验收 5.1、非功能需求 1（单帧有界与低延迟流式推理）、非功能需求 2（`vision_unsupported` 可恢复错误与取消中止）
  - 对应设计：`design.md` §2.3.4、§3.2.4、§3.3.3、`docs/protocol-and-api.md` §5.1

- [x] 4.2 实现 `CascadedStreamParser`、`build_live_voice_seed_context` 与急停/高频即时指令纯逻辑
  - 状态：DONE
  - 这一步到底做什么：在 `botseat-core` 编写零 IO 的逐行流式解析器 `CascadedStreamParser`（支持 `SAY:` 即时分句、`ACT:` 单行 JSON 立即派发、省略 `tool` 默认 `host_screen`、`DONE` 终结、围栏与残缺行容错）、建连上下文分预算构建器（`systemInstruction ≤ 3500`、`turns ≤ 4500`、噪声清洗）以及免模型急停词与高频即时指令匹配器。
  - 做完你能看到什么：任意切碎成单字节流推送的 LLM 文本都能在第一句标点或第一行 JSON 结束瞬间触发口播与控屏回调，急停词匹配微秒级完成。
  - 先依赖什么：1.1
  - 开始前先看：
    - `requirements.md` 需求 4 / 验收 4.3、4.4、4.5
    - `design.md` §2.3.4、§6.5、§6.6
    - `docs/protocol-and-api.md` §5.2
  - 主要改哪里：
    - `crates/botseat-core/src/voice/{cascaded_parser.rs,seed_context.rs,instant_commands.rs}`
    - `crates/botseat-core/tests/voice_cascaded_parser.rs`
  - 这一步先不做什么：不写网络调用与宿主机中继。
  - 怎么算完成：
    1. 逐字符流式分片、围栏忽略、白名单拦截、非法单行不崩溃单测覆盖率 ≥ 95%；
    2. 上下文预热严格遵守 3500 / 4500 字符与 20 条消息硬上限且不截断 UTF-8 多字节字符；
    3. 急停词与上下滚/撤销/回车/返回即时指令匹配准确无误伤。
  - 怎么验证：
    - `cargo test -p botseat-core --test voice_cascaded_parser`
  - 对应需求：`requirements.md` 需求 4 / 验收 4.3、4.4、4.5（`FP-070`）
  - 对应设计：`design.md` §2.3.4、§6.5、§6.6、`docs/protocol-and-api.md` §5.2

- [x] 4.3 实现 `RealtimeVoiceBrain` 双脑（`GeminiLiveSession` + `CascadedVoiceBrain`）与路由协商装配
  - 状态：DONE
  - 这一步到底做什么：在 `botseat-server` 实现 `RealtimeVoiceBrain` Trait 的两套引擎：
    1. `GeminiLiveSession`（WS `BidiGenerateContent`、滑动窗口压缩、`goAway` 无感 `sessionResumption`、双向转写与 `controlsContext` 附带）；
    2. `CascadedVoiceBrain`（串联 `VoiceTurnController` + `/v1/infer/stream` + `CascadedStreamParser` + `WarmTtsPool`、最多 6 步 Observe-Plan-Act、单帧视觉有界清除历史旧图、`vision_unsupported` 自动切换无图 AX 模式重试一次、打断瞬间中止流与在途工具）；
    同时在 `VoiceService` 与 `VoiceSettingsService` 落地 `realtimeMode: auto|live|cascaded|classic` 协商、建连失败/断流自动回退 Classic 与准确计算 `capabilities.screenControl`。
  - 做完你能看到什么：不管用户配的是 Gemini 还是火山/Deepgram/兼容/本地语音，只要配了默认大模型就能进入实时语音控屏；模型不支持识图自动用 AX 控件表继续干活；上游断流自动退回普通语音并给出明确状态原因。
  - 先依赖什么：2.4、4.1、4.2
  - 开始前先看：
    - `requirements.md` 需求 4 / 验收 4.2、4.3、4.4
    - `design.md` §2.3.4「路由协商与双脑实时语音控屏」、§4.2.3「`CascadedVoiceBrain` Observe-Plan-Act 状态机」、§5.3、§6.5
  - 主要改哪里：
    - `crates/botseat-server/src/voice/{brain.rs,gemini_live_session.rs,cascaded_brain.rs,service.rs,settings.rs}`
    - `crates/botseat-server/tests/voice_cascaded_brain.rs`
  - 这一步先不做什么：不写 macOS 桌面端原生 Swift/AppKit 控屏代码（归 `Spec 013`，此处对接 `LiveScreenBridge` Trait）。
  - 怎么算完成：
    1. `auto`/`live`/`cascaded`/`classic` 四模式与 `localOnly`、企业空间的路由决策矩阵 100% 匹配设计表；
    2. 6 步 Observe-Plan-Act 续步中历史消息携带旧图数为 `0`，`vision_unsupported` 自动降级纯 AX 并重试成功；
    3. `GeminiLiveSession` `goAway` 续传、`CascadedVoiceBrain` 打断立即 `abort` HTTP 流与取消工具全通过测试。
  - 怎么验证：
    - `cargo test -p botseat-server --test voice_cascaded_brain`
  - 对应需求：`requirements.md` 需求 4 / 验收 4.2、4.3、4.4（`FP-070`）、非功能需求 1（`<100ms` TTS 合成 / `<20ms` 动作派发 / 单帧有界）、非功能需求 2（`vision_unsupported` 与 `live_brain_unavailable` 降级）、非功能需求 3（`RealtimeVoiceBrain` Trait 解耦与结构化耗时打点）
  - 对应设计：`design.md` §2.3.4、§4.2.3、§5.3、§6.5

- [x] 4.4 实现 `LiveVoiceCoordinator`、`LiveVoiceScreen`、后台异步委派与 10 分钟/挂断静默消化
  - 状态：DONE
  - 这一步到底做什么：把双脑接入统一协调器 `LiveVoiceCoordinator` 与安全控屏代理 `LiveVoiceScreen`：1fps 变化帧节流与 3 秒断流降级 `degraded`、最多 80 控件归一化 `0..1000` AX 表与密码框正文剔除、最多 32 步 `sequence` 串行队列、`<200ms` 免模型急停词与高频即时指令、高风险确认窗提醒并停步、`NON_BLOCKING` 后台任务委派（`disableHostScreen=true`，在线 `WHEN_IDLE` 口播 ≤ 400 字摘要、挂断仍交付聊天）以及 `LiveVoiceDigestService`（10 分钟/挂断游标去重 + 3 次退避重试 + 32 条内存死信队列）。
  - 做完你能看到什么：语音控屏全程走唯一安全闸门，喊一声“停” 200ms 内刹住，碰到高风险弹窗立刻提醒去屏幕上点确认绝不越权，重活交给后台不卡通话，通话完记忆自动沉淀不重复刷屏。
  - 先依赖什么：4.3、`Spec 005`（消息与记忆）、`Spec 013`（`LiveScreenBridge` 接口契约，本步先用 Mock 桥接验证）
  - 开始前先看：
    - `requirements.md` 需求 4 / 验收 4.5、需求 5、非功能需求 1、2
    - `design.md` §2.3.4、§5.3、§6.6
    - `docs/protocol-and-api.md` §2.2、§6
  - 主要改哪里：
    - `crates/botseat-server/src/voice/{coordinator.rs,live_screen.rs,digest.rs}`
    - `crates/botseat-server/tests/voice_live_screen_e2e.rs`
  - 这一步先不做什么：不写 Tauri 桌面端页面或浮层 UI（归 `Spec 012` / `Spec 013`）。
  - 怎么算完成：
    1. 急停词在 `partial` 阶段 `<200ms` 触发 `emergency_stop` + `interrupt()` 且完全不调用 LLM；
    2. 密码框控件在发往大脑的 AX 表中仅保留 `{ idx, secure: true }`，零正文泄漏；
    3. 高风险确认窗触发口播并立即停止自主续步；
    4. 后台任务在线 `WHEN_IDLE` 播报、挂断回落聊天、静默消化 10 分钟/挂断幂等入队全过。
  - 怎么验证：
    - `bash scripts/test-db.sh -p botseat-server --test voice_live_screen_e2e`
  - 对应需求：`requirements.md` 需求 4 / 验收 4.5（`FP-070`）、需求 5、非功能需求 1（`<200ms` 急停）、非功能需求 2（异常断连资源回收与静默消化）、非功能需求 3（`tracing` 耗时与隐私白名单）
  - 对应设计：`design.md` §2.3.4、§5.3、§6.6

### 最终检查

- [x] 4.5 最终检查点：`Spec 009` 全量对账（`FP-067` ～ `FP-070`）与合规审计
  - 状态：DONE（第 2 轮独立复核 `9529c052-4769-4a72-b710-54df7f9e0166` 裁决 `Conditional Go`〔0 P0〕，放行项 `R-1` `voice-local` 无真实 TTS 运行时诚实返回 `503`、`P2-1` 补齐 `tool_dispatch_ms`/`setup_ms`/`opening_ms` 白名单日志及 4 项跨 Spec/运行时边界已完整登记，合入 `main` 四 Spec 联合回归全绿）
  - 这一步到底做什么：把阶段 1～4 的单测、PG17 集成测试、隐私零泄露审计、企业双仓守卫和 `cargo clippy` / `cargo deny` 一次性通跑并逐条核对 `FP-067` ～ `FP-070`。
  - 做完你能看到什么：`Spec 009` 的需求、设计、代码、测试与 `Spec 001` 功能对账总表 100% 闭环，可以安全进入独立复核与下游联调阶段。
  - 先依赖什么：1.4、2.4、3.3、4.4
  - 开始前先看：
    - `requirements.md` 全部需求与成功定义
    - `design.md` §6「正确性属性」、§7.4「验证映射」
    - `docs/protocol-and-api.md` 全文
  - 主要改哪里：
    - `specs/009-实时语音与级联流式控屏/tasks.md`
    - `specs/001-BotSeat-Rust轻量化重写总体规划/docs/feature-parity-matrix.md`
  - 这一步先不做什么：不再追加新需求或扩展未在 `FP-067` ～ `FP-070` 范围内的能力。
  - 怎么算完成：
    1. `FP-067` ～ `FP-070` 全部验收项与 6 条正确性属性均有自动化绿灯证据；
    2. 企业空间边界与日志隐私白名单审计零违规；
    3. `cargo fmt --all -- --check`、`cargo clippy --workspace --all-targets -- -D warnings` 与 `cargo deny check licenses bans advisories` 零告警；
    4. 风险与待确认项已诚实逐条登记（见下方列表）。
  - 风险与待确认项（第 2 轮复核 `Conditional Go` 已知边界登记）：
    1. **R-2（跨 Spec 执行器联调缺口）**：`botseat-daemon` 当前 `bot_run_executor: None` 且 `turn_worker.rs` 向 `:8790 /v1/turns` 转发时尚未透传 `voiceSpeech`/`voiceSessionId`/`voiceCallbackUrl`/`voiceCallbackToken`/`requestSource`/`allowedTools`，待执行器接线后生产端到端触发；
    2. **`voice-local` 推理运行时未打包**：`sherpa-onnx` 与 Kokoro 真实推理权重尚未打包进轻量镜像，无真实运行时默认返回 `503 voice_local_{asr,tts}_runtime_unavailable`（仅显式设置 `VOICE_LOCAL_TEST_TONE=1` 才生成集成测试 WAV）；
    3. **`catalog.json` 校验和待补**：真实模型 `sha256` / `url` 待在 Linux amd64/arm64 上实测下载后填充；
    4. **Silero ONNX Runtime 未链接**：当前无原生 ONNX Runtime，默认诚实回落 `Energy` 并返回 `vadFallbackReason = "onnx_runtime_unavailable"`。
  - 怎么验证：
    - `cargo fmt --all -- --check && cargo clippy --workspace --all-targets -- -D warnings && cargo deny check licenses bans advisories && cargo tree -p botseat-core --edges normal --depth 1 && cargo test -p botseat-core -p botseat-messaging -p botseat-computer --all-targets && bash scripts/test-db.sh -p botseat-db --test voice -p botseat-server --test voice_ws_loopback --test voice_local_integration --test voice_settings_and_privacy --test group_voice_streaming --test voice_cascaded_brain --test voice_live_screen_e2e --test voice_turn_controller -p botseat-worker --test group_voice_relay`
  - 对应需求：`requirements.md` 全部功能需求（需求 1 ～ 5：`FP-067` ～ `FP-070`）与全部非功能需求（非功能需求 1：性能与实时性、非功能需求 2：可靠性与容错、非功能需求 3：可维护性与可观测性）
  - 对应设计：`design.md` 全文
