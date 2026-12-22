# 补充文档：BotSeat 单静态二进制 CLI 完整外部契约

状态：Ready for Review

> 本文档是 `crates/botseat-cli`（可执行文件 `botseat` / `botseat.exe`）与桌面端（`Spec 012`）、自动化运维脚本及双容器运行时（`Spec 004` / `Spec 007`）之间的**精确外部协议基线**。所有子命令、参数名、JSON 字段、退出码与环境变量命名均须严格按本文档实现与验证。

---

## 1. 全量 41 个子命令与参数矩阵

### 全局公共参数（适用于所有业务子命令）

- `--dir <path>`：显式指定安装目录（优先级高于 `BOTSEAT_HOME`、Windows `installation-location.json` 与默认目录）
- `--language <en|zh-CN>`：覆盖输出语言（等价于设置 `BOTSEAT_LANGUAGE`）
- `-h` / `--help`、`help [topic]`：显示全局或指定子命令的双语帮助
- `-v` / `--version`、`version`：输出当前 CLI 版本（当设置了 `BOTSEAT_DESKTOP_CLI_PREPARE` 时执行版本核对并输出 `{"executable": "..."}`）

### 1.1 安装与引导（`FP-008`）

| 子命令 | 支持参数 | 说明与约束 |
| --- | --- | --- |
| `install` | `--version <v>`, `--repository <owner/repo>`, `--compose-url <url>`, `--checksum-url <url>`, `--signature-url <url>`, `--project-name <name>`, `--image-prefix <prefix>`, `--allow-prerelease`, `--allow-unsigned`, `--advanced`, `--no-setup` | 执行前置检查、下载并验签发布 Compose，生成 `0600` `.env`/`installation.json`；默认继续进入交互向导，`--no-setup` 跳过向导仅拉镜像并启动 |
| `setup` | `--advanced` | 已有安装进入交互配置向导（支持 6 种远程访问模式）；未安装时转入 `install` |
| `bootstrap` | `--json-progress`, `--engine <auto\|external\|managed>`, `--api-port <1..65535>`, `--version <v>`, `--accept-low-memory` | 无交互部署；**仅从非 TTY `stdin` 读取所有者凭据 JSON**；`stdout` 输出 NDJSON 进度流；支持 `BOTSEAT_BOOTSTRAP_CANCEL_FILE` 取消 |

### 1.2 状态、诊断与升级（`FP-009`、`FP-010`）

| 子命令 | 支持参数 | 说明与约束 |
| --- | --- | --- |
| `status`（别名 `health`） | `--json`, `--json-progress` | **绝对纯只读**；文本模式就绪返回 `0`、未就绪返回 `2`；`--json` 成功输出快照返回 `0`；`--json-progress` 在有活跃升级时回放 `@@BOTSEAT_UPDATE@@` 快照 |
| `doctor` | `--project-name <name>` | 深度探测平台/资源/引擎/密钥权限/双容器/PG17/队列/Computer 8790/推送/存储/公开就绪/转写与个人模式 40s 短推理；有 `fail` 退出 `2`，仅 `warn` 退出 `0` |
| `update` | `--version <v>`, `--repository <owner/repo>`, `--compose-url <url>`, `--checksum-url <url>`, `--signature-url <url>`, `--force`, `--allow-downgrade`, `--allow-prerelease`, `--allow-unsigned`, `--json-progress`, `--when-idle` | 持久化升级作业（断线附着、SHA-256 + Sigstore 校验、空闲检查、个人内嵌模式维护在线备份或独立 PG-only 离线维护备份/恢复、外接 DB 禁执行 `dropdb`、CLI 自举替换） |
| `migrate export` / `migrate import` | `export --output <path>`；`import --archive <path> [--source-secret-stdin]` | 老安装升级至双容器新架构的自动迁移命令：从旧安装导出 `Portable Archive v1` 并导入全新 `botseat_worker_pg` 卷（支持同密钥校验或 stdin 换密钥重加密）；绝不直接复用旧 `botseat_postgres` 卷 |

### 1.3 双容器生命周期与卸载（`FP-011`）

| 子命令 | 支持参数 | 说明与约束 |
| --- | --- | --- |
| `start` | （仅全局参数） | 校验账号已完成引导、拉起托管引擎、检查端口冲突与外来服务、双容器 `up -d --remove-orphans --wait`、恢复自启与 `UpdateAgent` |
| `stop` | （仅全局参数） | 按 `stop_grace_period` 同步传入 `docker compose stop -t 60`（`worker` 60s / `computer` 30s）优雅停止双容器栈并停止/注销 `UpdateAgent`，保留数据卷与配置 |
| `restart [service]` | `--json`, `--yes` / `-y` | 不传 `service` 重启全栈；传 `service` 仅允许 `worker`、`computer`（及已显式启用的可选 `caddy`、`voice-local`） |
| `logs [service]` | `--follow` / `-f`, `--tail <n>`, `--service <name>`, `--json` | `--json` 禁止与 `--follow` 同用，`--tail` 范围 `10..1000`（默认 `200`），强制脱敏输出 `{ schemaVersion: 1, service, lines, truncated }` |
| `containers` | `--json`, `--stats` | 输出 `LocalContainersSnapshot`（`schemaVersion: 1`, `engineRunning`, `containers[]`），`--stats` 合并 CPU/内存与按单一归属去重后的 `diskUsageBytes` |
| `uninstall` | `--yes` / `-y`, `--purge` | 默认仅 `down --remove-orphans`、标记 `uninstalledAt`、保留数据卷与配置；`--purge` 彻底删除卷、托管引擎与安装目录 |

### 1.4 模型、服务商与账号管理（`FP-012`）

| 子命令 | 支持参数 | 说明与约束 |
| --- | --- | --- |
| `provider list` | （仅全局参数） | 企业空间拒绝（`enterprise_model_managed_by_hub`，退出 `2`） |
| `provider login [providerId]` | `--auth <oauth\|api-key>` | 企业空间拒绝；API Key 通过安全隐藏输入或 stdin 传递，绝不进 argv |
| `provider logout [providerId]` | （仅全局参数） | 企业空间拒绝；清除指定（或当前默认）服务商保存的凭据 |
| `provider add <providerId>` | `--name <n>`, `--base-url <url>`, `--api <openai-completions\|openai-responses\|anthropic-messages\|google-generative-ai>`, `--model <id>`, `--context-window <n>`, `--max-tokens <n>`, `--reasoning`, `--no-auth` | 企业空间拒绝；注册自定义推理服务商 |
| `provider remove <providerId>` | （仅全局参数） | 企业空间拒绝；**严格禁止删除当前激活服务商** |
| `model` | （仅全局参数） | 企业空间拒绝；需 TTY 交互终端打开模型/思考档位/转写编辑器 |
| `model list [providerId]` | （仅全局参数） | 企业空间拒绝；列出可用模型目录 |
| `model use <providerId> <modelId>` | `--thinking <off\|minimal\|low\|medium\|high\|xhigh\|max>` | 企业空间拒绝；校验模型可用性与思考档位后更新配置 |
| `model usage` | `--json` | **个人与企业空间均允许（纯只读）**；严格白名单输出 `{ spaceMode, spaceId, status, totalTokens, inputTokens, outputTokens, windowLabel, updatedAt }` |
| `account update` | `--username <name>`, `--password` | `--password` 严禁带命令行值；通过 stdin 调用 `worker` `owner-credentials` 更新凭据并吊销全部客户端会话 |

### 1.5 容器引擎与资源配额治理（`FP-013`）

| 子命令 | 支持参数 | 说明与约束 |
| --- | --- | --- |
| `engine status` | `--json`, `--engine <auto\|external\|managed>` | 探测并返回引擎类型、状态、Docker/Compose/cgroup 版本与可用内存 |
| `engine start` / `engine stop` | （仅全局参数） | 仅托管引擎（`managed-lima` / `managed-wsl`）可用 |
| `engine upgrade` | `--version <v>`, `--yes` | 仅托管引擎且需 `--yes`；执行两阶段恢复事务（`quiescing` → `replacing`）与卷备份迁移 |
| `engine rollback` | `--yes` | 仅在存在 `engine-recovery.json` 时执行，恢复旧引擎与栈后清理恢复日志 |
| `engine remove` | `--purge-data` | 仅允许在托管引擎且 `installation.json.uninstalledAt` 已置位时执行 |
| `engine docker -- <args...>` | `-- <docker-or-compose-args>` | 屏蔽宿主机 `DOCKER_HOST`/`DOCKER_CONTEXT` 透传执行；首个参数为 `compose` 时自动附加项目与 `.env` 参数 |
| `engine enable-wsl` | `--yes` | Windows x64 专属；启用 WSL2 组件并写 `deploy-state.json` |
| `resources status` | `--json` | 返回宿主机资源、双容器配额（`computerMemory`, `desktopMemory`, `computerCpu`, `workerConcurrency`）与引擎配置（含 Windows `.wslconfig` 信息） |
| `resources set` | `--computer-memory <size>`, `--desktop-memory <size>`, `--computer-cpu <n\|none>`, `--worker-concurrency <1..64>`, `--engine-memory <size>`, `--engine-cpu <n>`, `--apply-wslconfig`, `--restart-wsl`, `--json`, `--yes` / `-y` | 强制边界校验（`desktop < computer ≤ 75% engine`，`computerCpu ≤ engineCpu`），将 `computerMemory` 写入 Compose `mem_limit` 与等值 `memswap_limit`（适配 Linux `nsdelegate`），更新后仅重建受影响的 `computer` 或 `worker`，失败自动回滚 |

### 1.6 代理、自启、推送与 Tailscale（`FP-014`、`FP-015`）

| 子命令 | 支持参数 | 说明与约束 |
| --- | --- | --- |
| `proxy status` | `--json` | 返回脱敏 `LocalProxyConfig`（`hasPassword: bool`，绝不回显明文口令） |
| `proxy set` | `--config-stdin`, `--yes` / `-y`, `--json` | 仅从 stdin 读取 `LocalProxyUpdate` JSON；映射回环主机、合并强制 `NO_PROXY`、写入托管引擎 Docker drop-in 并重建双容器；失败全回滚 |
| `proxy test` | `--config-stdin`, `--json` | 仅从 stdin 读取配置并执行 `proxy-tcp`、`model-api`、`github`、`registry` 4 项探测（HTTP/HTTPS/SOCKS5） |
| `autostart status` | `--json` | 返回 `LocalAutostartStatus`（`external` 引擎返回 `serviceSupported: false`） |
| `autostart set` | `--enabled <true\|false>`, `--json` | 注册/注销托管引擎登录自启项并持久化至 `installation.json` |
| `notifications configure` | `--config <json>` 或 (`--key-file <p8>` + `--key-id` + `--team-id` + `--topic`) | 单文件 ≤ 32 KiB，本地校验后经控制面 `PUT /api/internal/server-settings/notifications` 热生效，绝不回显私钥 |
| `notifications status` | （仅全局参数） | 仅打印白名单状态元数据（`source`, `topic`, `issue`/`missing`） |
| `tailscale enable` | `--https-port <1..65535>`, `--json` | 仅限 `external` 引擎；严禁开启 Funnel；写 `tailscale-routes.json`；验证 DNS/TLS/健康，失败全回滚 |
| `tailscale status` | `--json` | 检查节点、路由归属（`botseat|external|none`）与端点验证；异常时退出 `2` |
| `tailscale disable` | `--json` | 切回 `local` 并仅清理未变更的自管路由，保留用户自有路由 |

---

## 2. Stdin JSON 输入协议

### 2.1 `botseat bootstrap --json-progress` 凭据协议

- 读取约束：禁止 TTY；上限 `4,096` 字节；读取超时 `1,500 ms`。

```json
{
  "schemaVersion": 1,
  "owner": {
    "username": "alice",
    "password": "<strong-password-never-logged>"
  }
}
```

### 2.2 `botseat proxy set/test --config-stdin` 代理协议

```json
{
  "schemaVersion": 1,
  "mode": "manual",
  "protocol": "http",
  "host": "127.0.0.1",
  "port": 7890,
  "username": null,
  "password": null,
  "clearPassword": false,
  "noProxy": "internal.corp.local",
  "applyToContainers": true,
  "applyToDockerDaemon": true,
  "systemResolved": null
}
```

- 强制保留的 `NO_PROXY` 项（自动去重前置）：`127.0.0.1,localhost,::1,worker,computer,10.0.0.0/8,172.16.0.0/12,192.168.0.0/16,host.docker.internal`（兼容保留 `postgres,server` 防止历史扩展误走代理）。

---

## 3. `--json-progress` 流式输出线协议

### 3.1 `bootstrap --json-progress`（每行一个 JSON，无前缀）

公共封装字段：`schemaVersion: 1`、`ts`（RFC 3339 UTC）、`type`、`message?`（已脱敏）。

| `type` | 附加字段 | 说明 |
| --- | --- | --- |
| `stage` | `stage: "detect"\|"engine"\|"release"\|"configure"\|"pull"\|"start"\|"health"\|"owner"`, `status: "started"\|"progress"\|"completed"\|"skipped"\|"failed"`, `current?`, `total?` | 8 阶段进度推进 |
| `pull-retry` | `stage: "pull"`, `attempt: number`, `total: number` | 镜像拉取重试提示 |
| `log` | `stage?`, `message: string` | 脱敏过程日志行 |
| `action-required` | `action: { kind: "elevate"\|"reboot"\|"install-engine"\|"free-disk"\|"free-port"\|"confirm-low-memory", detail? }` | 引导桌面端展示明确交互动作 |
| `error` | `stage`, `code: DeployErrorCode`, `retryable: bool`, `field?: "username"\|"password"\|"apiPort"\|"stdin"`, `action?` | 终态错误事件 |
| `result` | `result: { url, username, directory, engine, version }` | 部署成功终态事件 |

### 3.2 `update --json-progress` 与 `status --json-progress`（固定前缀行协议）

- 固定前缀：`@@BOTSEAT_UPDATE@@`
- 线格式示例：

```text
@@BOTSEAT_UPDATE@@{"phase":"pulling","message":"Pulling BotSeat 0.9.0 container images","version":"0.9.0","jobId":"9f3c7c20-2e38-4b77-9254-a1c8e12b7130","safeToCloseDesktop":true}
```

- 规范 `phase` 集合：`checking`、`updating-cli`、`downloading`、`pulling`、`backing-up`、`restarting`、`verifying`、`rolling-back`、`complete`、`error`。

---

## 4. 退出码与错误码映射总表

| 错误码 / 场景 | 退出码 | `retryable` | 典型触发场景 |
| --- | --- | --- | --- |
| 正常完成 / `status` 为 `RUNNING` / `doctor` 无 `fail` | `0` | — | 成功执行 |
| `ASSET_VERIFICATION_FAILED` | `1` | `false` | Compose 校验、`SHA256SUMS` 或 Sigstore 签名失败 |
| `UNKNOWN` / 一般未分类异常 | `1` | `true` | 意外 IO 或运行时异常 |
| `INVALID_INPUT` | `2` | `true` | 参数非法、stdin JSON 格式错、配额越界、缺 `--apply-wslconfig` |
| `enterprise_model_managed_by_hub` | `2` | `false` | 企业员工实例下执行模型/服务商修改命令 |
| `status` 非 `RUNNING` / `doctor` 含 `fail` / Tailscale 状态异常 | `2` | `true` | 栈未就绪、探针失败、Serve 路由冲突或缺失 |
| `PORT_IN_USE` / `DISK_SPACE_LOW` / `MEMORY_LOW` | `2` | `true` | 端口被占用（含 `6200–6299` 冲突）、磁盘/内存不足 |
| `ENGINE_UNAVAILABLE` / `ENGINE_INCOMPATIBLE` / `VIRTUALIZATION_DISABLED` / `WSL_NOT_ENABLED` / `REBOOT_REQUIRED` / `ELEVATION_DENIED` / `WINDOWS_UNSUPPORTED` / `MACOS_UNSUPPORTED` | `2` | 视宿主机前提（多为 `false`） | 引擎未安装/版本过低/不支持 cgroup 或虚拟化未开 |
| `ENGINE_START_FAILED` / `ASSET_DOWNLOAD_FAILED` / `IMAGE_PULL_FAILED` / `STACK_START_FAILED` / `HEALTH_TIMEOUT` / `OWNER_CREATE_FAILED` / `BUSY` / `CLI_VERSION_MISMATCH` | `3` | `true` | 网络/启动/健康超时、存在活跃互斥锁、CLI 与桌面端版本不匹配 |
| `CANCELLED` | `130` | `true` | 收到 `SIGINT` / `SIGTERM` 或取消标记文件 |

---

## 5. 双容器 Compose、卷契约与 `.env` 关键环境变量

### 5.1 关键环境变量契约（统一空间与 DB 解析器）

| 变量名 | 默认值 | 个人空间（`BOTSEAT_SERVER_KIND=personal`） | 企业空间（`BOTSEAT_SERVER_KIND=enterprise_employee_instance`） |
| --- | --- | --- | --- |
| `BOTSEAT_VERSION` | 当前发布版本 | 决定 `worker` / `computer` 镜像标签 | 同左 |
| `BOTSEAT_SERVER_KIND` | `personal` | **唯一空间模式真源**（已删除 `BOTSEAT_SPACE_MODE`），值为 `personal` | `enterprise_employee_instance`（或检测到非空 `BOTSEAT_HUB_URL`/`BOTSEAT_ENTERPRISE_ID` 等任一企业信号即触发企业守卫与 Fail-Closed 校验） |
| `BOTSEAT_DB_MODE` | `embedded`（个人）/ `external`（企业） | **仅决定数据库位置**：默认 `embedded`（内嵌 PG17 挂新卷 `botseat_worker_pg`），**也允许设为 `external` 外接个人 PG17** | 强制 `external`；**若任一企业信号存在但外部 `DATABASE_URL` 缺失或不完整，在触碰数据目录与 `initdb` 前 Fail-Closed 终止**；配置完整时 `worker` 0 进程启动内嵌 PG17 |
| `DATABASE_URL` | （内嵌模式由容器内自动生成） | 内嵌模式指向本地 PG17；外接模式指向外部 PG17 | 必填，指向企业外部 PostgreSQL 17 |
| `BOTSEAT_ACCESS_MODE` | `local` | `local`/`private`/`tailscale`/`https`/`proxy`/`http` | 同左（由企业部署策略控制） |
| `COMPOSE_PROFILES` | `direct` | 默认严格仅启动 2 个核心容器（`worker` + `computer`）；按需显式追加 `https`（启用 `caddy`）或 `voice-local`（启用个人离线语音） | 默认严格仅 `worker` + `computer`；按需显式启用 `https`（`caddy`） |
| `BOTSEAT_API_PORT` | `8787` | **宿主机暴露端口**（映射至 `${BOTSEAT_BIND_HOST:-127.0.0.1}:${BOTSEAT_API_PORT}:${BOTSEAT_PORT}`） | 同左 |
| `BOTSEAT_PORT` | `8787` | **容器内 `botseat-daemon` 监听端口**（不与宿主机端口混淆） | 同左 |
| `BOTSEAT_VIEWER_PORT_START` / `END` | `6200` / `6299` | 本地与 HTTPS 模式绑定 `127.0.0.1` | 同左 |
| `BOTSEAT_UPDATE_CHANNEL` | `stable`（预发布版为 `beta`） | 控制更新通道与 `UpdateAgent` 预发布放行 | 同左 |
| `BOTSEAT_BACKUP_RETENTION_COUNT` | `3` | 个人内嵌 PG17 升级备份保留份数（`0` 表示全部保留） | 外接 PG17 模式不执行本地 `dropdb` 覆盖式备份 |
| `BOTSEAT_COMPUTER_MEMORY_LIMIT` / `DESKTOP_MEMORY_LIMIT` | 按宿主/引擎内存 75% 封顶（上限 `12g` / `10g`） | **CLI 直接写入 Compose `mem_limit` 与等值 `memswap_limit`（禁 swap）**；`computer` PID 1 校验根上限后管理 `supervisor`/`desktops` 子组（Linux `nsdelegate` 闭环） | 同左 |
| `BOTSEAT_WORKER_CONCURRENCY` | `min(8, max(1, cpus))` | `1..64` | 同左 |

### 5.2 容器停机宽限期与命名卷挂载契约

- **固定 `stop_grace_period`**：`worker` 固定 **`60s`**、`computer` 固定 **`30s`**；CLI `stop` / `update` / `restart` 同步传入 `docker compose stop -t 60`（单停 `computer` `-t 30`）。
- **核心卷挂载与属主责任**：
  - `botseat_worker_pg` → `worker:/data/postgres:rw`（个人内嵌 PG17 专用新卷，**严禁复用旧 `botseat_postgres`**，发现旧库标志表 Fail-Closed 终止并引导 `botseat migrate export/import`）；
  - `botseat_assets` → `worker:/data/assets:rw`；
  - `botseat_agent_data` → **双挂** `worker:/data/agent-data:rw` 与 `computer:/home/box/agent-data:rw`；
  - `botseat_workspace` → `computer:/workspace:rw` 与 **`worker:/workspace:ro`**；
  - `botseat_voice_models` → **`worker:/voice-models:ro`**（启用 `voice-local` 时同步挂载 `voice-local:/voice-models:rw`）；
  - `botseat_computer_home` (`computer:/home/box:rw`)、`botseat_computer_local` (`computer:/usr/local:rw`)、`botseat_box_store` (`computer:/var/lib/botseat-box:rw`)，均由 `computer` PID 1 `botseat-box-init` 初始化属主。
