# 补充文档：38 服务商预设、协议线契约与企业治理门禁矩阵

> 本文档为 `Spec 008` 的施工级协议与数据查表手册，覆盖 `FP-060` ～ `FP-066` 所需的全部枚举、端点、限制常量与企业空间 `403` 拦截边界。

---

## 1. 服务商目录清单（7 内置 + 38 声明式预设）

### 1.1 7 个内置服务商（`BUILTIN_CHAT_PROVIDERS`）

| `id` | 显示名称 | 默认协议 `api` | 图标 `icon` | 认证方式 | 备注与推荐模型顺序 |
| --- | --- | --- | --- | --- | --- |
| `openai-codex` | Codex | `openai-codex-responses` | `openai` | OAuth（订阅） | 查 `chatgpt.com/backend-api/codex/models?client_version=1.0.0`，支持 Codex 生图 `gpt-image-2` |
| `claude-code` | Claude Code | `anthropic-messages` | `claude-color` | OAuth（订阅） | 目录发现附 `anthropic-beta: oauth-2025-04-20` |
| `google-ai-ultra` | Google AI Ultra | `google-interactions` | `gemini-color` | OAuth（订阅，PKCE + DPoP） | `poweredBy: "pi"`；直读计划目录（不请求 `/v1beta/models`）；推荐：`gemini-4-hydrogen` → `gemini-4-neon` → `gemini-4-carbon` → `gemini-3.5-flash-lite` |
| `openai` | OpenAI | `openai-responses` | `openai` | API Key | 支持生图/改图与转写 |
| `anthropic` | Anthropic | `anthropic-messages` | `anthropic` | API Key | 目录发现附 `anthropic-version: 2023-06-01` & `limit=1000` |
| `openrouter` | OpenRouter | `openai-completions` | `openrouter` | API Key | `/models/user` 校验 `output_modalities` 含 `text` 且 `supported_parameters` 含 `tools`；刷新端点 `max_prompt_tokens` 与分段定价；推荐：`openrouter/auto` → `~anthropic/claude-sonnet-latest` → `~openai/gpt-sol-latest` → `~google/gemini-pro-latest` |
| `opencode` | OpenCode Zen | `openai-completions` | `opencode` | API Key（含匿名公共键） | 推荐：`big-pickle` → `mimo-v2.6-flash-free` → `mimo-v2.5-free` → `deepseek-v4.1-flash-free` |

### 1.2 38 个声明式服务商预设（`INFERENCE_PROVIDER_PRESETS`）

ID 派生规则：预设默认协议（按 `openai-completions` → `openai-responses` → `anthropic-messages` 优先取第一个已声明端点）直接沿用 `preset.id`；同一厂商切换其他协议时追加后缀（`-chat` / `-responses` / `-anthropic`）。纯自定义端点生成 `custom-<slug>`（最长 48 字符小写字母数字连字符）。

| # | 预设 `id` | 分组 `group` | 名称 | 图标 `icon` | 目录借用 `catalog` | 协议端点（`chat` / `responses` / `anthropic`） | 密钥策略 |
| --- | --- | --- | --- | --- | --- | --- | --- |
| 1 | `deepseek-api` | `vendor` | DeepSeek | `deepseek-color` | `deepseek` | chat/resp: `https://api.deepseek.com/v1`<br>anth: `https://api.deepseek.com/anthropic` | 必填 |
| 2 | `gemini-api` | `vendor` | Google Gemini | `gemini-color` | `google` | chat: `https://generativelanguage.googleapis.com/v1beta/openai` | 必填 |
| 3 | `xai-api` | `vendor` | xAI | `xai` | `xai` | chat/resp: `https://api.x.ai/v1`<br>anth: `https://api.x.ai` | 必填 |
| 4 | `mistral-api` | `vendor` | Mistral | `mistral-color` | `mistral` | chat: `https://api.mistral.ai/v1` | 必填 |
| 5 | `moonshot-api` | `vendor` | Kimi | `kimi` | `moonshotai` | chat: `https://api.moonshot.ai/v1`<br>anth: `https://api.moonshot.ai/anthropic` | 必填（Global） |
| 6 | `moonshot-cn-api` | `vendor` | Kimi (China) | `kimi` | `moonshotai-cn` | chat: `https://api.moonshot.cn/v1`<br>anth: `https://api.moonshot.cn/anthropic` | 必填 |
| 7 | `zhipu-api` | `vendor` | Zhipu GLM | `zhipu-color` | `zai` | chat: `https://open.bigmodel.cn/api/paas/v4`<br>anth: `https://open.bigmodel.cn/api/anthropic` | 必填 |
| 8 | `zai-api` | `vendor` | Z.ai | `zai` | `zai` | chat: `https://api.z.ai/api/paas/v4`<br>anth: `https://api.z.ai/api/anthropic` | 必填 |
| 9 | `minimax-api` | `vendor` | MiniMax | `minimax-color` | `minimax` | chat: `https://api.minimax.io/v1`<br>anth: `https://api.minimax.io/anthropic` | 必填（Global） |
| 10 | `minimax-cn-api` | `vendor` | MiniMax (China) | `minimax-color` | `minimax-cn` | chat: `https://api.minimaxi.com/v1`<br>anth: `https://api.minimaxi.com/anthropic` | 必填 |
| 11 | `stepfun-api` | `vendor` | StepFun | `stepfun-color` | — | chat: `https://api.stepfun.ai/v1`<br>anth: `https://api.stepfun.ai` | 必填（Global） |
| 12 | `stepfun-cn-api` | `vendor` | StepFun (China) | `stepfun-color` | — | chat: `https://api.stepfun.com/v1`<br>anth: `https://api.stepfun.com` | 必填 |
| 13 | `xiaomi-api` | `vendor` | Xiaomi MiMo | `xiaomimimo` | `xiaomi` | chat/resp: `https://api.xiaomimimo.com/v1`<br>anth: `https://api.xiaomimimo.com/anthropic` | 必填 |
| 14 | `longcat-api` | `vendor` | LongCat | `longcat` | — | chat/resp: `https://api.longcat.chat/openai/v1`<br>anth: `https://api.longcat.chat/anthropic` | 必填 |
| 15 | `qwen-intl-api` | `vendor` | Qwen | `qwen-color` | — | chat: `https://dashscope-intl.aliyuncs.com/compatible-mode/v1`<br>anth: `https://dashscope-intl.aliyuncs.com/apps/anthropic` | 必填（Global） |
| 16 | `qwen-cn-api` | `vendor` | Qwen (China) | `qwen-color` | — | chat: `https://dashscope.aliyuncs.com/compatible-mode/v1`<br>anth: `https://dashscope.aliyuncs.com/apps/anthropic` | 必填（Bailian） |
| 17 | `groq-api` | `vendor` | Groq | `groq` | `groq` | chat/resp: `https://api.groq.com/openai/v1` | 必填 |
| 18 | `baidu-qianfan-api` | `cloud` | Baidu Qianfan | `baiducloud-color` | — | chat/resp: `https://qianfan.baidubce.com/v2`<br>anth: `https://qianfan.baidubce.com/anthropic` | 必填 |
| 19 | `tencent-tokenhub-api` | `cloud` | Tencent Cloud TokenHub | `tencentcloud-color` | — | chat/resp: `https://tokenhub.tencentmaas.com/v1`<br>anth: `https://tokenhub.tencentmaas.com` | 必填（China） |
| 20 | `tencent-tokenhub-intl-api` | `cloud` | Tencent Cloud TokenHub (Global) | `tencentcloud-color` | — | chat/resp: `https://tokenhub-intl.tencentmaas.com/v1`<br>anth: `https://tokenhub-intl.tencentmaas.com` | 必填 |
| 21 | `huawei-maas-api` | `cloud` | Huawei Cloud MaaS | `huaweicloud-color` | — | chat: `https://api.modelarts-maas.com/openai/v1`<br>anth: `https://api.modelarts-maas.com/anthropic` | 必填 |
| 22 | `volcengine-ark-api` | `cloud` | Volcengine Ark | `volcengine-color` | — | chat/resp: `https://ark.cn-beijing.volces.com/api/v3` | 必填 |
| 23 | `together-api` | `relay` | Together AI | `together-color` | `together` | chat: `https://api.together.xyz/v1` | 必填 |
| 24 | `fireworks-api` | `relay` | Fireworks | `fireworks-color` | `fireworks` | chat: `https://api.fireworks.ai/inference/v1` | 必填 |
| 25 | `siliconflow-cn-api` | `relay` | SiliconFlow | `siliconcloud-color` | — | chat: `https://api.siliconflow.cn/v1` | 必填（China） |
| 26 | `siliconflow-intl-api` | `relay` | SiliconFlow (Global) | `siliconcloud-color` | — | chat: `https://api.siliconflow.com/v1` | 必填 |
| 27 | `nvidia-nim-api` | `relay` | NVIDIA NIM | `nvidia-color` | `nvidia` | chat: `https://integrate.api.nvidia.com/v1` | 必填 |
| 28 | `modelscope-api` | `relay` | ModelScope | `modelscope-color` | — | chat/resp: `https://api-inference.modelscope.cn/v1` | 必填 |
| 29 | `ollama-cloud-api` | `relay` | Ollama Cloud | `ollama` | — | chat: `https://ollama.com/v1`<br>anth: `https://ollama.com` | 必填 |
| 30 | `nous-api` | `relay` | Nous Portal | `nousresearch` | — | chat: `https://inference-api.nousresearch.com/v1` | 必填 |
| 31 | `aihubmix-api` | `relay` | AiHubMix | `aihubmix-color` | — | chat: `https://aihubmix.com/v1`<br>anth: `https://aihubmix.com` | 必填 |
| 32 | `pipellm-api` | `relay` | PipeLLM | `pipellm-color` | — | chat: `https://api.pipellm.ai/openai/v1`<br>resp: `https://api.pipellm.ai/v1`<br>anth: `https://api.pipellm.ai` | 必填 |
| 33 | `302ai-api` | `relay` | 302.AI | `ai302-color` | — | chat: `https://api.302.ai/v1`<br>anth: `https://api.302.ai` | 必填 |
| 34 | `cherryin-api` | `relay` | CherryIN | `cherryin-color` | — | chat/resp: `https://open.cherryin.ai/v1`<br>anth: `https://open.cherryin.ai` | 必填 |
| 35 | `opencode-go-api` | `relay` | OpenCode Go | `opencode` | `opencode-go` | chat/resp: `https://opencode.ai/zen/go/v1`<br>anth: `https://opencode.ai/zen/go` | 必填 |
| 36 | `magpie-local` | `local` | magpie | `magpie` | — | chat/resp: `http://127.0.0.1:3425/v1`<br>anth: `http://127.0.0.1:3425` | `keyOptional: true` |
| 37 | `ollama-local` | `local` | Ollama | `ollama` | — | chat: `http://localhost:11434/v1`<br>anth: `http://localhost:11434` | `noKey: true` |
| 38 | `lmstudio-local` | `local` | LM Studio | `lmstudio` | — | chat: `http://localhost:1234/v1` | `noKey: true` |

> 自定义无图标服务商通用图标映射：`openai-completions` → `generic-openai-chat`、`openai-responses` → `generic-openai-responses`、`anthropic-messages` → `generic-anthropic-messages`。无鉴权占位密钥固定为 `botseat-no-auth`（仅限 `openai-*` 协议）。

---

## 2. 四大 LLM 协议线契约与错误分类

### 2.1 四大协议与流式事件映射

| 协议 `api_format` | 请求路径 | 鉴权头 | 思考链与多模态要点 | Usage 提取字段 |
| --- | --- | --- | --- | --- |
| `openai-completions` | `POST {base}/chat/completions` (`stream: true`, `stream_options.include_usage: true`) | `Authorization: Bearer <key>` | 图像块 `image_url: { url: "data:..." }`；思考字段兼容 `reasoning_effort` / 厂商 `reasoning` | `prompt_tokens`、`completion_tokens`、`prompt_tokens_details.cached_tokens`、`completion_tokens_details.reasoning_tokens` |
| `openai-responses`（含 `openai-codex-responses`） | `POST {base}/responses`（Codex 指向 `chatgpt.com/backend-api/codex/responses` + `chatgpt-account-id`） | `Authorization: Bearer <key>` | `reasoning: { effort }`；事件流按 `response.output_text.delta`、`response.reasoning_summary_text.delta`、`response.function_call_arguments.delta`、`response.completed` 解析 | `input_tokens`、`output_tokens`、`input_tokens_details.cached_tokens`、`output_tokens_details.reasoning_tokens` |
| `anthropic-messages` | `POST {base}/v1/messages` | API Key：`x-api-key`；OAuth：`Authorization: Bearer` + `anthropic-beta: oauth-2025-04-20`；均带 `anthropic-version: 2023-06-01` | 图像块 `source: { type: "base64", media_type, data }`；`thinking` 块与 `tool_use` 块；事件流按 `content_block_start/delta/stop`、`message_delta` 解析 | `input_tokens`、`cache_read_input_tokens`、`output_tokens` |
| `google-generative-ai`（含 `google-interactions`） | 标准：`POST {base}/models/{id}:streamGenerateContent?alt=sse`；Ultra 订阅：`POST https://generativelanguage.googleapis.com/v1beta/interactions:createPerUserQuota` | 标准：`x-goog-api-key`；Ultra：`Authorization: DPoP <access>` + `DPoP: <RFC9449 proof>` | 图像块 `inlineData`；Gemini 4 系列思考档位不含 `off`（默认 `medium`）；`use_dpop_nonce` 自动重试最多 2 次；月度限额/非计划模型直接终止 | `promptTokenCount`、`cachedContentTokenCount`、`candidatesTokenCount`、`thoughtsTokenCount` |

### 2.2 参数校验常量与 13 类错误分类

- **思考档位枚举（7 档）**：`off` | `minimal` | `low` | `medium` | `high` | `xhigh` | `max`（默认 `medium`）。
- **上下文窗口与压缩参数**：`MIN_CONTEXT_WINDOW_LIMIT = 16_000`；`compactionThresholdPercent` ∈ `50..=95`，默认 `90`。
- **标准错误分类（`ModelErrorCategory`）**：

| 内部类别 | 契约类别 | 默认 HTTP | 允许账号切槽 | 允许队列重放 | 说明 |
| --- | --- | --- | --- | --- | --- |
| `rate_limited` | `rate_limited` | `429` | 是（60s 冷却或 `Retry-After`） | 否 | 瞬时速率限制 |
| `account_quota_exhausted` | `quota_exhausted` | `402` | 是（30m 冷却） | 否 | 单账号余额/额度耗尽（与 429 严格分离） |
| `auth_invalid` | `auth_invalid` | `401` | 是（禁用至重登） | 否 | API Key 或 OAuth 令牌失效 |
| `transient_network` | `transient_stream_stall` | `503` | 否（走有限瞬时退避） | 否 | 502/503/504/断连/超载 |
| `budget_exhausted` | `budget_exhausted` | `402` | 否 | 否 | 企业预算耗尽 |
| `capability_disabled` | `capability_disabled` | `403` | 否 | 否 | 企业能力槽未启用（企业模型写/测/鉴权统一拒绝码固定为 `enterprise_model_managed_by_hub`） |
| `no_available_model` | `no_available_model` | `503` | 否 | 否 | 无可用路由或账号 |
| `hub_unreachable` | `hub_unreachable` | `503` | 否 | 否 | 企业 Hub 不可达（Fail-Closed） |
| `policy_unconfirmed` / `cost_bearer_unknown` | `policy_unconfirmed` | `412`/`503` | 否 | 否 | 企业策略未确认或缺少成本归属 |
| `auth_revoked` / `ownership_stale` | `owner_revoked` | `403` | 否 | 否 | 员工权限封禁或 Bot 纪元过时 |
| `acp_admission_denied` | `acp_admission_denied` | `403` | 否 | 否 | 企业 ACP 准入拒绝 |
| `paused_needs_verification` | `paused_needs_verification` | `409` | 否 | 否 | 存在待核验外部副作用，等待唯一所有者裁决 |
| `cancelled` | `cancelled` | `499` | 否 | 否 | 调用取消 |

---

## 3. 网页搜索与抓取提供商协议表

### 3.1 7 家搜索提供商（`SEARCH_PROVIDER_LIST`，默认关闭，推荐 `exa`）

全局限制：查询非空且 `<= 16,000` 字符、单次请求超时 `30 s`（Hub 代理 `35 s`）、响应体上限 `5 MiB`、归一化最多 `10` 条合法无凭据 HTTP(S) 结果（`title <= 500`、`url <= 8,000`、`description <= 2,000`）。

| `id` | 端点与方法 | 鉴权头 / 参数 | 请求体 / 参数要点 | 特殊规则与错误识别 |
| --- | --- | --- | --- | --- |
| `exa` | `POST https://api.exa.ai/search` | `x-api-key` | `{ query, type: "auto", numResults: 10, contents: { highlights: true } }` | 遇 HTTP `503` 在 30s 总限内指数退避重试最多 2 次 |
| `brave` | `GET https://api.search.brave.com/res/v1/web/search` | `x-subscription-token` | `q`, `count=10`, `text_decorations=false` | 限 `<= 600` 字符且 `<= 75` 词；`422` 且 `SUBSCRIPTION_TOKEN_INVALID`/`VALIDATION` 判坏键 |
| `parallel` | `POST https://api.parallel.ai/v1/search` | `x-api-key` | `{ objective: query[..5000], search_queries: [query[..200]], mode: "fast", advanced_settings: { max_results: 10, excerpt_settings: { max_chars_per_result: 1000 } } }` | 合并 `excerpts` |
| `firecrawl` | `POST https://api.firecrawl.dev/v2/search` | `Authorization: Bearer` | `{ query, limit: 10, highlights: true }` | 限 `<= 500` 字符；`body.success === false` 判失败 |
| `bing-serpapi` | `GET https://serpapi.com/search.json` | Query `api_key` | `engine=bing`, `q`, `api_key` | 200 响应若 `body.error` 命中 `hasn't returned any results` 判空结果而非故障 |
| `perplexity` | `POST https://api.perplexity.ai/search` | `Authorization: Bearer` | `{ query, max_results: 10, search_type: "fast", search_context_size: "low" }` | 读取 `results[].{title,url,snippet,date}` |
| `deepseek` | `POST https://api.deepseek.com/v1/tools/search` | `Authorization: Bearer` | `{ query, count: 10, need_content: true }` | 依次取 `summary \|\| snippet \|\| content` |

### 3.2 5 家抓取提供商（`FETCH_PROVIDER_LIST`，默认 `builtin`）

全局限制：URL `<= 8,000` 字符且公网单播 IP 校验、单次请求 `60 s`（Hub 代理 `65 s`）、下载上限 `20 MiB`、工具最终内联截断 `100,000` 字符（附 `...[N lines truncated]`）。

| `id` | 端点与方法 | 鉴权头 | 要点与特殊规则 |
| --- | --- | --- | --- |
| `builtin` | 直连目标公网 URL（无第三方） | 无 | 最多 8 跳重定向（每跳 DNS 校验公网单播 IP 并固定建连 IP）；单跳 20s；支持 gzip/deflate/br、`<meta refresh>`；诚实头失败/薄页/质询切换浏览器头重试 1 次；超 50,000 元素降级纯文本；PDF 低权 `pdftotext` |
| `exa` | `POST https://api.exa.ai/contents` | `x-api-key` | `{ urls: [url], text: true, maxAgeHours: 1, livecrawlTimeout: 15000 }`；文本恰为 1,000 字符时附带摘录提示建议改用浏览器工具 |
| `parallel` | `POST https://api.parallel.ai/v1/extract` | `x-api-key` | `{ urls: [url], advanced_settings: { full_content: true, fetch_policy: { max_age_seconds: 600, timeout_seconds: 30 } } }` |
| `firecrawl` | `POST https://api.firecrawl.dev/v2/scrape` | `Authorization: Bearer` | `{ url, formats: ["markdown"], onlyMainContent: true, maxAge: 0, timeout: 45000, skipTlsVerification: false }`；403 `do not support this site` 判站点拒爬；PDF 局部读取时附页数提示 |
| `deepseek` | `POST https://api.deepseek.com/v1/tools/fetch` | `Authorization: Bearer` | `{ url }`；读取 `title` 与 `content` |

---

## 4. 生图工具（`GenerateImage`）与适配器契约

### 4.1 限制常量

| 常量 | 数值 | 说明 |
| --- | --- | --- |
| `IMAGE_GENERATION_MAX_CALLS_LIMIT` | `100` | `maxCallsPerTurn` 最大允许配置值（`1..=100` 或 `null`） |
| `IMAGE_GENERATION_MAX_INPUTS` | `16` | 单次改图最多垫图数量 |
| `IMAGE_GENERATION_MAX_BYTES` | `20 MiB`（`20,971,520 B`） | 单张输入图或单张生成结果最大字节数 |
| `IMAGE_GENERATION_MAX_TOTAL_INPUT_BYTES` | `50 MiB`（`52,428,800 B`） | 单次调用全部输入垫图累计最大字节数（流式读取中止） |
| `IMAGE_TOOL_TIMEOUT_MS` | `300,000 ms`（300 s） | 回合内工具执行超时（失败绝不自动重试） |
| `IMAGE_TEST_UPSTREAM_TIMEOUT_MS` / `SERVER` | `120,000 ms` / `130,000 ms` | 测试生成/测试改图超时 |
| `MAX_PROMPT_LENGTH` / `SIZE_FORMAT` | `32,000` 字符 / `^\d{2,5}x\d{2,5}$` | 提示词长度与尺寸校验正则 |
| 允许魔数格式 | PNG / JPEG / WEBP | 仅允许 `89 50 4E 47 0D 0A 1A 0A`、`FF D8 FF`、`RIFF....WEBP` |

### 4.2 三类生图适配器

| 适配器 | 适用服务商 | 候选模型发现路径 | 生图 / 改图端点与请求形态 |
| --- | --- | --- | --- |
| `openai` | `openai` 及 `openai-*` 自定义服务商 | 自定义先查 `/models?kind=image` 回退 `/models` | 生图：`POST /images/generations` JSON；改图：`POST /images/edits` `multipart/form-data`（单图 `image`，多图 `image[]`） |
| `openrouter` | `openrouter` | `GET /images/models`（过滤纯 SVG，读取 `input_references.max/min`） | `POST /images` JSON（改图传 `input_references: [{ type: "image_url", image_url: { url: "data:..." } }]`） |
| `codex` | `openai-codex`（OAuth） | 静态返回 `gpt-image-2`（`textToImage: true, editing: true`） | `POST https://chatgpt.com/backend-api/codex/images/{generations,edits}` JSON + `chatgpt-account-id` + `x-codex-image-turn-id` |

---

## 5. 离线语音转写契约

- **支持音频 MIME**：`audio/webm`、`audio/wav`、`audio/x-wav`、`audio/wave`、`audio/mp4`、`audio/m4a`、`audio/x-m4a`、`video/mp4`、`audio/mpeg`、`audio/mp3`、`audio/ogg`、`audio/flac`。
- **关键限流与阈值**：`MIN_VOICE_NOTE_MS = 500`（最低 44 字节）、`MAX_VOICE_NOTE_MS = 300_000`（5 分钟）、`MAX_VOICE_NOTE_BYTES = 25 MiB`、最大并发 `2`（超限 `429 transcription_busy`）、总超时 `120 s`、转录文本上限 `100,000` 字符、空白返回 `422 no_speech`。
- **三类提供商差异**：
  - `openai`：固定 `https://api.openai.com/v1`，`Bearer` 鉴权，`POST /audio/transcriptions` multipart；`^gpt-transcribe(?:-|$)` 省略 `response_format` 并用 `languages[]`；
  - `deepgram`：固定 `https://api.deepgram.com/v1`，`Token` 鉴权，探测额外查 `GET /auth/token`，模型发现仅保留 `batch === true`，转写 `POST /listen?model=...&smart_format=true`（支持 `language=multi`，空则 `detect_language=true`）；
  - `openai-compatible`：用户自填 HTTP(S) `baseUrl`，密钥可选，兼容标准 `/models` 与 `/audio/transcriptions`。

---

## 6. 全量 HTTP / 8790 / Hub 端点与企业空间治理门禁矩阵

| 平面 | 方法与路径 | 个人空间行为 | 企业空间行为（强制红线） |
| --- | --- | --- | --- |
| Server | `GET /api/v0/inference-provider-presets` | 返回 38 项声明式预设 | 返回 `[]` |
| Server | `GET /api/v0/server-settings` | 返回服务商、模型与推理设置 | 脱敏返回 `providerId: "hub-managed"`, `providers: []`, `models: []` |
| Server | `POST /api/v0/inference-providers` | 添加预设/自定义服务商 | `403 enterprise_model_managed_by_hub` |
| Server | `DELETE /api/v0/inference-custom-providers/:id` / `DELETE /api/v0/inference-providers/:id` | 删除自定义（禁删激活项）或断开连接 | `403 enterprise_model_managed_by_hub` |
| Server | `PATCH /api/v0/server-settings/inference` / `POST .../inference/test` | 保存或最小测试推理模型 | `403 enterprise_model_managed_by_hub` |
| Server | 创建：`POST /api/v0/inference-providers/:id/auth-sessions`<br>查询：`GET /api/v0/inference-provider-auth-sessions/:sid`<br>响应：`POST /api/v0/inference-provider-auth-sessions/:sid/respond`<br>取消删除：`DELETE /api/v0/inference-provider-auth-sessions/:sid` | 管理 OAuth/API Key 登录会话 | `403 enterprise_model_managed_by_hub` |
| Server | `GET /api/v0/server-settings/web-providers` | 返回无密钥调度与检查状态 | 返回脱敏只读视图 |
| Server | `PATCH /api/v0/server-settings/web-providers` / `POST .../check` | 保存调度/密钥或真实连接检查 | `403 enterprise_model_managed_by_hub` |
| Server | `GET /api/v0/server-settings/image-generation` | 返回模型、上限与候选列表 | 返回 `{ enterpriseManaged: true, imageGenerateEnabled, imageEditEnabled, model: null, providers: [] }` |
| Server | `PUT /api/v0/server-settings/image-generation` / `POST .../test` | 保存生图配置或执行测试 | `403 enterprise_model_managed_by_hub` |
| Server | `GET /api/v0/server-settings/transcription` | 返回脱敏配置（含 `hasApiKey` / `apiKeySuffix`） | 仅返回 Hub `transcription` 能力槽是否启用，其余置空 |
| Server | `PUT /api/v0/server-settings/transcription` / `POST .../{models,check}` | 保存配置、发现模型或探测连接 | `403 enterprise_model_managed_by_hub` |
| Server | `POST /api/v0/transcriptions` | 走个人独立转写或共享 STT | 强制经 Hub 授权并转发 `/v1/audio/transcriptions` + 记 `audioSeconds` |
| Server | `GET /api/v0/workspace/model-policy` | `allowModelConfiguration: true` | 拉 Hub 策略（15s 缓存）；断连 Fail-Closed `policyConfirmed: false` |
| Server | `GET /api/v0/workspace/token-usage` & `GET /api/internal/workspace/token-usage` | 本地个人汇总 | 拉 Hub 本人用量，严格 8 字段白名单裁剪；断连 `status: "unknown", totalTokens: null` |
| Server | `GET /api/v0/workspace/token-usage/details` | 返回 4 维守恒详细用量 | `403 enterprise_model_managed_by_hub` |
| Server | `POST /api/v0/runs/:id/verification` | 裁决待核验外部副作用 | 校验单一所有者 + 当前 `ownership_epoch` + `active` 状态 |
| Computer 8790 | `POST /v1/infer`、`POST /v1/infer/stream`（含 `/v1/inference/*` 兼容别名）、`POST /v1/inference/providers/:id/auth-sessions`、`GET/DELETE /v1/inference/auth-sessions/:sid`、`POST /v1/inference/auth-sessions/:sid/respond`、`/v1/image-generation/*` 写/测/鉴权端点 | 执行流式推理、目录验证、登录会话、生图测试（内部 `runtime_engine = "native"`） | 二次门禁：`403 enterprise_model_managed_by_hub` |
| Hub 出站 | `POST /api/v1/models/authorize-invocation` & `/api/v1/models/gateway/v1/*` & `/api/v1/models/usage-reports` | **永不调用** | 全量推理/生图/网页/转写唯一通道；上报老 OutcomeGo Hub 时 `runtime_engine = "native"` 兼容映射为 `"pi"`；断连 Fail-Closed 绝不回退个人模型 |
