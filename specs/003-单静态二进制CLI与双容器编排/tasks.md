# 任务清单 - 单静态二进制 CLI 与双容器编排（人话版）

状态：DONE（第 1、2 轮独立复核闭环，R-1/R-2/R-3 收尾完成并通过全量验收）

## 这份文档是干什么的

这份任务清单把 `Spec 003`（覆盖对账总表 `FP-007` ～ `FP-016`）拆成按顺序可落地的施工步骤，让人一眼看清：

- 先搭什么底座，再做哪些命令
- 哪一步改哪些文件、明确不碰什么
- 每做完一步具体能跑什么命令验证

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
- 每做完一个任务，必须立刻更新这里

---

## 阶段 1：单静态二进制骨架、全局协议、配置原子层与安全守卫

- [x] 1.1 搭起 `crates/botseat-cli` 命令解析、中英文双语、脱敏器与退出码底座
  - 状态：DONE
  - 这一步到底做什么：初始化 `crates/botseat-cli`，用 `clap` 实现全部 41 个子命令和全局参数解析、`--help`/`--version` 中英文双语渲染、编辑距离拼写纠错、`--password` 防明文校验、统一脱敏器 `SensitiveRedactor` 以及 `0/1/2/3/130` 退出码映射。
  - 做完你能看到什么：编译出一个零运行时依赖的 `botseat` 原生二进制，跑 `--version` / `--help` 在 20 毫秒内返回，输入错命令会给拼写建议，退出码和桌面端握手变量检查全按契约走。
  - 先依赖什么：`Spec 002` 任务 1.1（Cargo Workspace 骨架）、2.1（`botseat-core`）
  - 开始前先看：
    - `requirements.md` 需求 1、非功能需求 1/3
    - `design.md` §1.3「技术约束」、§2.2「模块职责」、§5.1「错误类型与退出码体系」
    - `docs/cli-contract.md` §1、§4
  - 主要改哪里：
    - `crates/botseat-cli/Cargo.toml`
    - `crates/botseat-cli/src/{main.rs,args.rs,i18n.rs,errors.rs,redaction.rs}`
  - 这一步先不做什么：不写具体 Docker/引擎调用和升级逻辑。
  - 怎么算完成：
    1. 全部 41 个子命令和参数矩阵通过解析单测，未知参数/明文 `--password` 准确拦截；
    2. 脱敏器覆盖密码、`.env` 密钥、代理 URL 凭据、`Authorization` 头和常见 API Key；
    3. Release 构建产物冷启动 `< 20 ms`。
  - 怎么验证：
    - 执行 `cargo test -p botseat-cli --lib`
    - 编译 Release 并实测 `time target/release/botseat --version`
  - 对应需求：`requirements.md` 需求 1（`FP-007`）、非功能需求 1/3
  - 对应设计：`design.md` §1.3、§2.2、§5.1、§6.1、`docs/cli-contract.md` §1/§4

- [x] 1.2 实现安装目录解析、原子文件存储、进程互斥锁与企业空间 Fail-Closed 守卫
  - 状态：DONE
  - 这一步到底做什么：实现跨平台安装目录解析优先级（含 Windows `installation-location.json` 盘符白名单）、`.env` 与 `installation.json` 的 `0600` 原子读写、进程存活感知互斥锁 `update.lock`、统一空间与 DB 解析器（仅按 `BOTSEAT_SERVER_KIND` 判空间、`BOTSEAT_DB_MODE` 仅判库位置、企业信号缺外部 DB 直接 Fail-Closed 终止）、企业模型守卫，以及 `CommandRunner` 子进程抽象。
  - 做完你能看到什么：所有配置文件写入不怕半途断电损坏，两个写命令同时跑会礼貌排队/报忙，企业模式下想改模型直接被稳定拦截。
  - 先依赖什么：1.1
  - 开始前先看：
    - `requirements.md` 需求 1、需求 6、非功能需求 2
    - `design.md` §2.2、§3.1、§3.2.1、§4.1、§6.4
  - 主要改哪里：
    - `crates/botseat-cli/src/config/{paths.rs,env.rs,manifest.rs,atomic.rs}`
    - `crates/botseat-cli/src/guards/{lock.rs,enterprise.rs}`
    - `crates/botseat-cli/src/process.rs`
  - 这一步先不做什么：不实现容器引擎探测和 HTTP 探针。
  - 怎么算完成：
    1. 原子写入权限在 POSIX 下严格为 `0600`，目录为 `0700`；
    2. 互斥锁能准确拒绝存活 PID 并发并回收已死亡进程遗留锁；
    3. 进程环境或 `.env` 任一标记为企业空间时，企业守卫 100% 返回 `enterprise_model_managed_by_hub`（退出码 `2`）。
  - 怎么验证：
    - 执行 `cargo test -p botseat-cli config guards`
  - 对应需求：`requirements.md` 需求 1（`FP-007`）、需求 6（`FP-012`）、非功能需求 2
  - 对应设计：`design.md` §2.2、§3.1、§3.2.1、§4.1、§6.4

### 阶段检查

- [x] 1.3 阶段 1 基础骨架检查点
  - 状态：DONE
  - 这一步到底做什么：核对 CLI 骨架、参数解析、双语输出、原子读写与安全守卫全部站稳，确认无多余重量级依赖混入。
  - 做完你能看到什么：可以放心在干净底座上并行开发容器引擎、安装升级与本地运维命令。
  - 先依赖什么：1.1、1.2
  - 开始前先看：`requirements.md` 需求 1、`design.md` §1.3、§5
  - 主要改哪里：`crates/botseat-cli/` 本阶段相关文件
  - 这一步先不做什么：不提前写具体业务子命令。
  - 怎么算完成：
    1. `cargo clippy -p botseat-cli --all-targets -- -D warnings` 与 `cargo deny check` 全绿；
    2. 单测 100% 通过。
  - 怎么验证：
    - 执行 `cargo test -p botseat-cli && cargo clippy -p botseat-cli --all-targets -- -D warnings && cargo deny check`
  - 对应需求：`requirements.md` 需求 1（`FP-007`）
  - 对应设计：`design.md` §1.3、§2.2、§5

---

## 阶段 2：引擎抽象、双容器 Compose 编排与只读观测/深度诊断

- [x] 2.1 实现 `EngineProvider`（外部 Docker、托管 Lima / WSL2）与 `engine` 子命令（含两阶段升级回滚）
  - 状态：DONE
  - 这一步到底做什么：实现 `ExternalEngine`、`ManagedLimaEngine`（macOS ≥13.5）和 `ManagedWslEngine`（Windows x64 私有发行版 `botseat-engine`），落地 `engine status/start/stop/remove/docker/enable-wsl`，以及带 `engine-recovery.json`（`quiescing` → `replacing`）两阶段恢复日志与卷备份迁移的 `engine upgrade` / `engine rollback`。
  - 做完你能看到什么：不管用户装的是本地 Docker，还是 Mac/Windows 免装 Docker 的托管引擎，都能用同一套接口探测、启停、透传命令，引擎升级中途断电也不会把数据弄丢。
  - 先依赖什么：1.3
  - 开始前先看：
    - `requirements.md` 需求 7
    - `design.md` §2.2、§3.1、§4.2.1、§6.3
    - `docs/cli-contract.md` §1.5
  - 主要改哪里：
    - `crates/botseat-cli/src/engine/{mod.rs,external.rs,managed.rs,upgrade.rs}`
    - `crates/botseat-cli/src/commands/engine.rs`
  - 这一步先不做什么：不写 `bootstrap` 完整编排流程，也不改桌面端代码。
  - 怎么算完成：
    1. `engine status --json` 精确输出状态、版本与内存，且禁止修改既有安装的 `engine.kind`；
    2. `engine upgrade` 在 `quiescing`/`replacing` 任一阶段失败均能回滚，若恢复日志残留则成功阻断其他变更命令直至 `engine rollback --yes` 完成。
  - 怎么验证：
    - 执行 `cargo test -p botseat-cli engine`（含 `MockCommandRunner` 模拟两阶段故障与恢复测试）
  - 对应需求：`requirements.md` 需求 7（`FP-013`）
  - 对应设计：`design.md` §2.2、§3.1、§4.2.1、§6.3

- [x] 2.2 实现双容器 Compose 编排器与 `start`/`stop`/`restart`/`logs`/`containers`/`uninstall`
  - 状态：DONE
  - 这一步到底做什么：围绕严格双核心容器（`worker` `stop_grace_period: 60s` + `computer` `stop_grace_period: 30s`，按需可选 `caddy`/`voice-local`）实现 `ComposeProject`（含完整卷挂载与属主表、`botseat_worker_pg` 新卷防呆、`mem_limit`/`memswap_limit` 75% 写入、宿主机 `BOTSEAT_API_PORT` → 容器 `BOTSEAT_PORT` 映射）、端口占用与外来服务检测、服务状态解析，以及 `start`、`stop`（同步 `-t 60`/`-t 30`）、`restart`、`logs`（含脱敏 `--json`）、`containers`（含 `--stats` 与去重磁盘统计）和 `uninstall`（默认保数据，`--purge` 彻底删除）。
  - 做完你能看到什么：日常启停、单服务重启、抓脱敏日志、看容器 CPU/内存/磁盘、安全卸载全部围绕双容器丝滑工作，彻底告别 `computer-memory-init` 和各种 `*-init` 历史服务。
  - 先依赖什么：2.1
  - 开始前先看：
    - `requirements.md` 需求 5
    - `design.md` §2.3.1、§3.1、§6.1
    - `docs/cli-contract.md` §1.3、§5
  - 主要改哪里：
    - `crates/botseat-cli/src/compose/{mod.rs,ports.rs,stats.rs}`
    - `crates/botseat-cli/src/commands/lifecycle.rs`
  - 这一步先不做什么：不做升级回滚（留给阶段 3）和代理/资源配置（留给阶段 4）。
  - 怎么算完成：
    1. `restart` 仅允许 `worker`/`computer`/已启用可选 `caddy` 或 `voice-local`，`stop` 同步传入 `-t 60`（单停 `computer` `-t 30`）；`logs --json` 拒绝与 `--follow` 同用并 100% 脱敏；
    2. Compose 生成正确写入 `mem_limit`/`memswap_limit`、`botseat_worker_pg`、`botseat_agent_data` 双挂与 `worker` 只读挂载 `botseat_workspace`/`botseat_voice_models`；
    3. `containers --json --stats` 正确去重镜像与卷磁盘归属；
    4. `uninstall` 默认保留数据卷并写 `uninstalledAt`，`--purge` 彻底清理。
  - 怎么验证：
    - 执行 `cargo test -p botseat-cli compose lifecycle containers logs uninstall`
  - 对应需求：`requirements.md` 需求 5（`FP-011`）
  - 对应设计：`design.md` §2.3.1、§3.1、§6.1、`docs/cli-contract.md` §1.3/§5

- [x] 2.3 实现纯只读 `status`/`health` 与深度诊断 `doctor`
  - 状态：DONE
  - 这一步到底做什么：实现有界只读的健康快照采集器（支持 `status`/`health` 文本、`--json`、`--json-progress` 活跃升级快照）与 `doctor` 全链路深度探针（宿主机、引擎、密钥与 `0600` 权限、网络暴露、双核心容器、PG17/队列/租约/Computer 8790/推送/存储权限、公开就绪度、转写与个人模式 40s 短推理测试）。
  - 做完你能看到什么：`botseat status` 任何时候都不改动机器状态且退出码精准（就绪 `0` / 未就绪 `2`），`botseat doctor` 一眼定位故障点并区分个人/企业空间提示。
  - 先依赖什么：2.2
  - 开始前先看：
    - `requirements.md` 需求 3
    - `design.md` §2.2、§3.3.1、§6.2
    - `docs/cli-contract.md` §1.2
  - 主要改哪里：
    - `crates/botseat-cli/src/control_api.rs`
    - `crates/botseat-cli/src/commands/{status.rs,doctor.rs}`
  - 这一步先不做什么：不做自动修复动作（诊断保持只读报告与指引）。
  - 怎么算完成：
    1. `status` 运行前后安装目录哈希与容器状态 100% 不变；
    2. `doctor` 在各项故障注入下精确返回 `fail`（退出 `2`）或仅告警 `warn`（退出 `0`），企业空间跳过个人模型直连探测。
  - 怎么验证：
    - 执行 `cargo test -p botseat-cli status doctor`
  - 对应需求：`requirements.md` 需求 3（`FP-009`）
  - 对应设计：`design.md` §2.2、§3.3.1、§6.2、`docs/cli-contract.md` §1.2

---

## 阶段 3：资产验签、安装引导（`bootstrap`）与持久化升级回滚体系

- [x] 3.1 实现发布资产下载、镜像回退、`SHA256SUMS` + Sigstore 验签与多源拉镜像测速
  - 状态：DONE
  - 这一步到底做什么：实现 GitHub Release 及镜像源回退下载、Compose 文件结构校验、`SHA256SUMS` 校验、Sigstore 签名验证（校验仓库发布工作流身份与透明日志，支持 `--allow-unsigned` 显式豁免），以及托管引擎的镜像仓库测速拉取。
  - 做完你能看到什么：任意篡改过的 Compose 文件或损坏的二进制包都会在落盘前被拒之门外，国内/慢网环境下托管引擎自动挑最快镜像源拉取双容器镜像。
  - 先依赖什么：2.1
  - 开始前先看：
    - `requirements.md` 需求 2、需求 4
    - `design.md` §2.2、§5.1、§8.1
  - 主要改哪里：
    - `crates/botseat-cli/src/release/{mod.rs,verify.rs,image_pull.rs}`
    - `crates/botseat-cli/assets/sigstore_trusted_root.json`
  - 这一步先不做什么：不做应用内自动更新 UI（归属 `Spec 012`）。
  - 怎么算完成：
    1. 坏摘要、坏签名、非 BotSeat Compose 均返回 `ASSET_VERIFICATION_FAILED`（退出码 `1`）；
    2. 镜像源回退与多源测速在 Mock HTTP 下全部通过。
  - 怎么验证：
    - 执行 `cargo test -p botseat-cli release`
  - 对应需求：`requirements.md` 需求 2（`FP-008`）、需求 4（`FP-010`）
  - 对应设计：`design.md` §2.2、§5.1

- [x] 3.2 实现 `install`、`setup` 与无交互 `bootstrap`（stdin JSON + `--json-progress` NDJSON）
  - 状态：DONE
  - 这一步到底做什么：实现交互式 `install` / `setup` 向导（支持 6 种访问模式与个人/企业双数据库模式配置）以及面向桌面端的无交互 `bootstrap --json-progress`：仅从 stdin 读所有者凭据 JSON、按 8 阶段输出 NDJSON、监听取消文件与信号、经 `worker` stdin 注入初始账号，并在首装失败时彻底清理半成品文件。
  - 做完你能看到什么：终端用户几步回答就能装好双容器 BotSeat，桌面端也能全程静默拉起 `bootstrap` 并渲染流畅进度条，密码在日志和进程列表中零踪迹。
  - 先依赖什么：2.2、2.3、3.1
  - 开始前先看：
    - `requirements.md` 需求 2、需求 9
    - `design.md` §2.3.1、§2.3.2、§3.3.2、§6.1
    - `docs/cli-contract.md` §1.1、§2.1、§3.1
  - 主要改哪里：
    - `crates/botseat-cli/src/commands/{install_setup.rs,bootstrap.rs}`
  - 这一步先不做什么：不做桌面端界面联调。
  - 怎么算完成：
    1. `bootstrap` 完整覆盖 8 阶段 NDJSON、stdin 超时/超长拦截、取消回滚与个人/企业 `BOTSEAT_DB_MODE` 分流；
    2. 断言明文密码绝不出现在任何 stdout 事件、子进程参数或 `logs/bootstrap-*.log` 中。
  - 怎么验证：
    - 执行 `cargo test -p botseat-cli install setup bootstrap`
  - 对应需求：`requirements.md` 需求 2（`FP-008`）、需求 9（`FP-015`）
  - 对应设计：`design.md` §2.3.1、§2.3.2、§3.3.2、§6.1、`docs/cli-contract.md` §2.1/§3.1

- [x] 3.3 实现持久化 `update`、自动回滚、CLI 自升级、后台 `UpdateAgent` 与磁盘/镜像安全维护
  - 状态：DONE
  - 这一步到底做什么：实现独立 `detached` 升级工作进程与断线附着回放（`update-state.json` / `update-events.jsonl` / `@@BOTSEAT_UPDATE@@`）、`--when-idle` 两次忙碌检查、稳定/开发更新通道判定、个人内嵌 PG17 **维护模式在线备份或独立 PG-only 离线维护入口备份/恢复**（严禁先停 `worker` 再对已停容器 `pg_dump`；外接 PG17 跳过本地覆盖还原）、老安装 CLI 自动 `Portable Archive v1` 导出→新卷 `botseat_worker_pg` 导入迁移命令（检测旧库标志表 Fail-Closed）、单静态 CLI 暂存接力替换、跨平台后台 `UpdateAgent`，以及带符号链接守卫的 `backup-retention.json` 与 `image-retention.json` 安全清理。
  - 做完你能看到什么：关掉终端或桌面端升级照样稳稳跑完，重跑 `botseat update` 立刻接着看进度；新版本起不来会自动退回老版本和数据；升完自动清掉过期旧镜像与老备份，绝不碰用户手工文件。
  - 先依赖什么：3.1、3.2
  - 开始前先看：
    - `requirements.md` 需求 4、需求 10
    - `design.md` §2.3.3、§3.2.2、§4.2.2、§6.3、§6.5
    - `docs/cli-contract.md` §1.2、§3.2
  - 主要改哪里：
    - `crates/botseat-cli/src/update/{mod.rs,durable.rs,transaction.rs,cli_promote.rs,agent.rs}`
    - `crates/botseat-cli/src/commands/{update.rs,migrate.rs}`
    - `crates/botseat-cli/src/maintenance/{mod.rs,disk.rs}`
  - 这一步先不做什么：不写服务端 `/api/v0/internal/system/update-agent` 路由实现（归属 `Spec 004`）。
  - 怎么算完成：
    1. 断线重连附着、`--when-idle` 拒绝、稳定通道拒预发布、坏包拒装、`verifying` 失败自动回滚（含个人库还原与企业跳过 `dropdb`）集成测试全绿；
    2. 符号链接路径拦截、备份默认留 3 份、`image-retention` 保护当前/回滚两代镜像且零 `docker prune` 单测全绿。
  - 怎么验证：
    - 执行 `cargo test -p botseat-cli update maintenance`
  - 对应需求：`requirements.md` 需求 4（`FP-010`）、需求 10（`FP-016`）
  - 对应设计：`design.md` §2.3.3、§3.2.2、§4.2.2、§6.3、§6.5

### 阶段检查

- [x] 3.4 阶段 2–3 核心闭环检查点
  - 状态：DONE
  - 这一步到底做什么：检查“安装 → 状态/诊断 → 启停观测 → 升级回滚 → 磁盘维护”整条生命线已经跑通，没有缺口或设计漂移。
  - 做完你能看到什么：双容器 CLI 已经能完成最核心的部署与升级闭环，进入配置治理命令开发。
  - 先依赖什么：2.3、3.3
  - 开始前先看：`requirements.md` 需求 2–5、7、10、`design.md` §2.3、§4.2
  - 主要改哪里：`crates/botseat-cli/` 相关集成测试
  - 这一步先不做什么：不扩新需求。
  - 怎么算完成：
    1. 上述全部核心链路 Mock 集成测试 100% 通过；
    2. 所有错误码、JSON 协议字段与 `docs/cli-contract.md` 逐项对齐。
  - 怎么验证：
    - 执行 `cargo test -p botseat-cli`
  - 对应需求：`requirements.md` 需求 2–5、7、10（`FP-008` ～ `FP-011`、`FP-013`、`FP-016`）
  - 对应设计：`design.md` §2.3、§4.2、§6.1–§6.3、§6.5

---

## 阶段 4：服务商/模型/账号、资源配额、代理/自启/推送与 Tailscale 治理

- [x] 4.1 实现 `provider`、`model`（含只读 `usage`）与 `account update`
  - 状态：DONE
  - 这一步到底做什么：接入企业空间 Fail-Closed 守卫，实现 `provider list/login/logout/add/remove`（严禁删除当前激活服务商）、`model` 交互编辑器、`model list/use`、`model usage`（严格字段白名单，企业/个人均只读可用）以及 `account update`（stdin 改密并吊销全端会话）。
  - 做完你能看到什么：个人用户在终端就能配好所有模型、切思考档位、改登录密码；企业空间误敲模型修改命令立刻被安全挡回并指引看本人只读 Token 用量。
  - 先依赖什么：3.4
  - 开始前先看：
    - `requirements.md` 需求 6
    - `design.md` §3.3.1、§6.4
    - `docs/cli-contract.md` §1.4
  - 主要改哪里：
    - `crates/botseat-cli/src/commands/{provider.rs,model.rs,account.rs}`
    - `crates/botseat-cli/src/control_api.rs`
  - 这一步先不做什么：不实现 LLM 推理协议本体（归属 `Spec 008`）。
  - 怎么算完成：
    1. 尝试删除当前激活服务商必拒；
    2. 企业空间下全部写命令退出码 `2` 且返回 `enterprise_model_managed_by_hub`；
    3. `model usage --json` 严格只保留 8 个白名单字段，绝不透出费用/配额/路由；
    4. `account update` 更新 `installation.json` 并通过 stdin 向 `worker` 写入凭据。
  - 怎么验证：
    - 执行 `cargo test -p botseat-cli provider model account`
  - 对应需求：`requirements.md` 需求 6（`FP-012`）
  - 对应设计：`design.md` §3.3.1、§6.4、`docs/cli-contract.md` §1.4

- [x] 4.2 实现 `resources`、`proxy`、`autostart` 与 `notifications` 本地运维命令
  - 状态：DONE
  - 这一步到底做什么：实现 `resources status/set`（内存/CPU/并发全边界校验、同步写入 Compose `mem_limit`/`memswap_limit` 闭合 Linux `nsdelegate`、`.wslconfig` 显式 `--apply-wslconfig` 与双容器按需重建回滚）、`proxy status/set/test`（stdin JSON、回环映射、强制 `NO_PROXY`、托管引擎 Docker drop-in、4 项 HTTP/SOCKS5 探针与失败回滚）、`autostart status/set` 与 `notifications configure/status`（APNs `.p8` ≤32 KiB 校验与热更新）。
  - 做完你能看到什么：所有配额、代理、开机自启和 APNs 推送都能在命令行或桌面端一键配置、实时探测连通性，出错自动还原不把环境搞挂。
  - 先依赖什么：3.4
  - 开始前先看：
    - `requirements.md` 需求 7、需求 8
    - `design.md` §2.2、§3.3.2、§5.3
    - `docs/cli-contract.md` §1.5、§1.6、§2.2
  - 主要改哪里：
    - `crates/botseat-cli/src/commands/{resources.rs,proxy.rs,autostart.rs,notifications.rs}`
  - 这一步先不做什么：不做服务端 APNs 推送发送队列（归属 `Spec 004`）。
  - 怎么算完成：
    1. `resources set` 对 `desktopMemory >= computerMemory`、`computerMemory > 75% engineMemory`、越界 CPU/并发、缺 `--apply-wslconfig` 全部拒绝（退出码 `2`）；
    2. `proxy set` 失败时 100% 回滚 `proxy.json`、`.env`、Docker drop-in 与容器；`proxy test` 4 项探针通过且脱敏；
    3. `notifications configure` 拒绝 >32 KiB 或非法私钥，且绝不回显私钥内容。
  - 怎么验证：
    - 执行 `cargo test -p botseat-cli resources proxy autostart notifications`
  - 对应需求：`requirements.md` 需求 7（`FP-013`）、需求 8（`FP-014`）
  - 对应设计：`design.md` §2.2、§3.3.2、§5.3、`docs/cli-contract.md` §1.5/§1.6/§2.2

- [x] 4.3 实现 `tailscale` 私有 HTTPS 编排与远程访问公开就绪度探测
  - 状态：DONE
  - 这一步到底做什么：实现 `tailscale enable/status/disable`、Tailscale CLI 状态解析、严禁启用 Funnel 与冲突检测、`tailscale-routes.json` 自管路由所有权台账、DNS/TLS 证书/端点健康探测，以及失败自动回滚不静默降级 HTTP。
  - 做完你能看到什么：在装有 Tailscale 的宿主机一条命令开出带证书的私有 HTTPS 地址，绝不误开公网 Funnel，关闭时只拆自己建的映射、不碰用户原有映射。
  - 先依赖什么：3.4
  - 开始前先看：
    - `requirements.md` 需求 9
    - `design.md` §2.2、§4.1、§5.3
    - `docs/cli-contract.md` §1.6
  - 主要改哪里：
    - `crates/botseat-cli/src/commands/tailscale.rs`
    - `crates/botseat-cli/src/network/{mod.rs,tailscale.rs,readiness.rs}`
  - 这一步先不做什么：不自动安装 Tailscale 客户端或代用户登录 Tailscale。
  - 怎么算完成：
    1. 检测到 `AllowFunnel`、前台 Serve 或其他路由冲突时必拒，绝不覆盖；
    2. 启用中途验证失败时完整回滚新建路由、旧 `.env` 与容器栈；
    3. `disable` 保留用户既有复用映射，发现被外部修改的自管映射时保留并报错（退出码 `2`）。
  - 怎么验证：
    - 执行 `cargo test -p botseat-cli tailscale public_readiness`
  - 对应需求：`requirements.md` 需求 9（`FP-015`）
  - 对应设计：`design.md` §2.2、§4.1、§5.3、`docs/cli-contract.md` §1.6

---

## 阶段 5：跨平台单静态打包、真实双容器 E2E 黑盒验收

- [x] 5.1 编写跨平台构建矩阵、冷启动/体积门禁与真实双容器黑盒 E2E 测试
  - 状态：DONE
  - 这一步到底做什么：配置 Linux（x86_64/arm64 musl）、macOS（arm64/x86_64）、Windows（x64）静态构建流程，并编写自动化 CLI 黑盒 E2E 套件，在真实 Docker 双容器环境下全流程实测个人内嵌 PG17 与企业外部 DB 两种模式。
  - 做完你能看到什么：三大平台产出单文件 `≤ 15 MiB`、冷启动 `< 20 ms` 的 `botseat` 二进制，并有完整黑盒 E2E 报告证明升级回滚、双模式数据库、企业守卫和清理台账全部真实可用。
  - 先依赖什么：4.1、4.2、4.3（真实容器 E2E 在 `Spec 004` / `Spec 007` 镜像就绪后执行全栈实跑，前期可用轻量化 Stub 镜像完成 CLI 编排黑盒验收）
  - 开始前先看：
    - `requirements.md` 非功能需求 1–3、成功定义
    - `design.md` §7.2、§7.3、§7.4
  - 主要改哪里：
    - `crates/botseat-cli/tests/e2e_dual_container.rs`
    - `.github/workflows/cli-release.yml`
  - 这一步先不做什么：不发布正式 GitHub Release 或签名桌面端安装包（桌面端归属 `Spec 012`）。
  - 怎么算完成：
    1. 三平台静态构建成功（Linux x86_64/aarch64 musl、macOS arm64/x86_64、Windows x64 `+crt-static`），全平台体积 `≤ 15 MiB`、冷启动 `< 20 ms`；
    2. `.github/workflows/cli-release.yml` 的 `release` 聚合发布作业统一汇总 5 平台二进制与规范 `compose.yaml`，产出统一 `SHA256SUMS` 与基于 GitHub Actions OIDC 的 Cosign/Sigstore `.sigstore.json` 签名包并支持 tag 自动上传 Release 资产；
    3. CLI 黑盒 E2E 完整覆盖 `FP-007` ～ `FP-016`（含 CLI 自升级下载→SHA-256 校验→暂存→健康复验→原子替换黑盒测试、持久化后台更新断连附着、真实 Docker 双容器编排与 PG17 `migrate export/import`）且 100% 通过。
  - 怎么验证：
    - 执行 `cargo test -p botseat-cli --all-targets`、`bash scripts/test-db.sh -p botseat-cli --test migrate_pg17` 与 CI 跨平台构建/聚合签名验收脚本
  - 对应需求：`requirements.md` 全部需求与非功能需求（`FP-007` ～ `FP-016`）
  - 对应设计：`design.md` §7.1–§7.4

### 最终检查

- [x] 5.2 Spec 003 最终验收检查点
  - 状态：DONE
  - 这一步到底做什么：逐条核对 `FP-007` ～ `FP-016`、`requirements.md`、`design.md`、`docs/cli-contract.md` 与实际测试证据，确认无遗漏后回写状态并放行 `Spec 012` 桌面端集成。
  - 做完你能看到什么：`FP-007` ～ `FP-016` 全部可追踪关闭，第一波（`Spec 002` + `Spec 003`）底座与 CLI 双双交付就绪。
  - 先依赖什么：5.1
  - 开始前先看：
    - `requirements.md`
    - `design.md`
    - `tasks.md`
    - `docs/cli-contract.md`
  - 主要改哪里：回写本 `tasks.md` 与 `Spec 001/docs/feature-parity-matrix.md`
  - 这一步先不做什么：不再追加新需求。
  - 怎么算完成：
    1. `FP-007` ～ `FP-016` 全部回填 `DONE` 并附真实命令/测试证据；
    2. `cargo fmt`、`cargo clippy`、`cargo deny check`、全量单测、黑盒 E2E（含 CLI 自升级原子替换、持久化后台更新、Sigstore 验签反例与真实 Docker 双容器 E2E）及临时 PG17 `migrate_pg17` 100% 通过；
    3. 已完成 `Spec 003` 与 `Spec 004` `design.md` 的在线/离线数据库维护参数双向互链（`pg_dump -U botseat -d botseat --clean --if-exists` / `botseat-worker-init --pg-only-maintenance -- pg_dump|psql ...`），并登记真机承接项（macOS Lima / Windows WSL2 宿主真机冒烟随 M2/M3 实机阶段验证，CI 聚合发布作业已完整承接 `compose.yaml` + `SHA256SUMS` + Cosign `.sigstore.json` 产物）。
  - 怎么验证：
    - 按 `design.md` §7.4 验证映射逐项复核
  - 对应需求：`requirements.md` 全部需求（`FP-007` ～ `FP-016`）
  - 对应设计：`design.md` 全文、`docs/cli-contract.md` 全文

---

## 阶段 6：2026-12-22 架构增量适配（BYO Sandbox 单容器编排 + 去旧 Hub 兼容）

- [ ] 6.1 完成 `Spec 003` 2026-12-22 架构增量收口（基于已完成阶段 1～5 增量改造）
  - 状态：TODO
  - 这一步到底做什么：在不破坏已通过验收的阶段 1～5 主链路前提下，按 [20261222-Rakazo能力集成决策与后续演进路线图](../../docs/development/20261222-Rakazo能力集成决策与后续演进路线图.md) §3.1 完成 3 处精准增量改动：
    1. **新增 `--sandbox` / `BOTSEAT_SANDBOX_PROVIDER` 编排模式**：支持 `none` / `docker`（默认）/ `local-vm` / `wuying` / `e2b` / `daytona` / `boat`，非 `docker` 模式通过 `COMPOSE_PROFILES=worker-only` 仅拉取并启动单 `worker` 容器；
    2. **生命周期与诊断自适应**：当 `BOTSEAT_SANDBOX_PROVIDER != docker` 时，`bootstrap`/`status`/`doctor`/`start`/`stop`/`restart`/`update` 不再要求本地 `computer` 容器运行，改为按目标沙箱驱动探测配置与连通性（`none` 模式跳过沙箱探测）；
    3. **清理旧版 OutcomeGo Hub 兼容**：在 `SpaceEnvResolver` 与 `guards::enterprise` 中移除 `OUTCOMEGO_*` 历史前缀回退解析与迁移告警，统一仅识别 `BOTSEAT_*`。
  - 先依赖什么：5.2（已完成）
  - 开始前先看：`docs/development/20261222-Rakazo能力集成决策与后续演进路线图.md` §2、§3.1，本 Spec `README.md` 与 `design.md` 顶部 2026-12-22 变更记录
