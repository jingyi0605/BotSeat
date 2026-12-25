# 任务清单 - BotSeat Rust 轻量化重写总体规划（人话版）

状态：IN_PROGRESS（2026-12-25 核对子 Spec 进度同步：M1–M4 及 5.1、6.1 已完成，6.4 `FP-097` 已决议取消，M5 剩余插件实机验收与 M6 桌面/移动端/发版进行中）

## 这份文档是干什么的

这份任务清单把 BotSeat 的 Rust 轻量化重写拆成 **6 个可以逐段交付、逐段验收的阶段（M1 → M6）**，用来让大家一眼看懂：

- 先做什么、后做什么
- 每一步到底落什么东西、不碰什么范围
- 做完后靠什么测试或现象判断是否真的站稳了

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

## 阶段 1（M1）：核心领域、状态机与 PG17 数据库基座

- [x] 1.1 搭建 Rust Cargo Workspace 骨架与质量门禁
  - 状态：DONE（见 `Spec 002` 任务 1.1–1.2）
  - 这一步到底做什么：初始化根 `Cargo.toml`（8 个核心 crate 占位）、`rust-toolchain.toml`、`deny.toml`、临时 PG17 测试脚本和基础 CI 工作流。
  - 做完你能看到什么：全仓能一键跑通 `cargo check`、`cargo clippy`、`cargo deny check`，并具备一次性 PG17 测试容器脚本。
  - 先依赖什么：无
  - 开始前先看：
    - `requirements.md` 需求 1、非功能需求 3
    - `design.md` §1.3「技术约束」、§2.1「系统结构」
  - 主要改哪里：
    - `Cargo.toml`
    - `deny.toml`
    - `scripts/test-db.sh`
    - `.github/workflows/ci.yml`
  - 这一步先不做什么：不写具体业务接口、不写桌面端、不写容器运行逻辑。
  - 怎么算完成：
    1. Workspace 8 个 crate 骨架存在且依赖方向严格单向无环
    2. `cargo clippy --workspace --all-targets -- -D warnings` 与 `cargo deny check` 全部通过
  - 怎么验证：
    - 执行 `cargo check --workspace && cargo clippy --workspace --all-targets -- -D warnings && cargo deny check`
  - 对应需求：`requirements.md` 需求 1 / 验收 1.5、非功能需求 3
  - 对应设计：`design.md` §1.3、§2.1

- [x] 1.2 实现 `botseat-core` 纯领域模型与核心状态机
  - 状态：DONE（见 `Spec 002` 任务 1.3–1.4）
  - 这一步到底做什么：把用户/空间策略、Bot 独占与离职交接、记忆分级、群聊接力、Outcome 合同与验收、决策卡片、屏幕控制租约和统一错误模型写成零 IO 的纯 Rust 类型和状态机。
  - 做完你能看到什么：所有业务规则和边界不变量都能在不启数据库、不起网络的情况下直接跑单测和随机属性测试。
  - 先依赖什么：1.1
  - 开始前先看：
    - `requirements.md` 需求 2、需求 3、需求 4、需求 6
    - `design.md` §3.1「核心组件」、§3.2「数据结构」、§4.2「状态流转」、§5「错误处理」、§6「正确性属性」
  - 主要改哪里：
    - `crates/botseat-core/src/**`
  - 这一步先不做什么：不引入 `tokio`、`sqlx`、`reqwest` 等任何 IO 依赖。
  - 怎么算完成：
    1. 核心领域类型与错误码定义齐全且可序列化为契约 JSON
    2. Outcome/Decision/ChannelRound/ControlHandoff/SpaceMode 状态机与 `proptest` 属性测试全绿，核心分支覆盖率 ≥ 90%
  - 怎么验证：
    - 执行 `cargo test -p botseat-core`
  - 对应需求：`requirements.md` 需求 2、3、4、6
  - 对应设计：`design.md` §3.1、§3.2、§4.2、§5.1、§6.1、§6.2

- [x] 1.3 实现 `botseat-db` 原生 PG17 迁移、仓储与作业队列
  - 状态：DONE（见 `Spec 002` 任务 1.5–1.6）
  - 这一步到底做什么：编写 8 大数据域的 PG17 原生 SQL 迁移、强类型 `sqlx` 仓储、基于 `SKIP LOCKED` 的持久作业队列、`events` 游标日志及 `Portable Archive` 导出/导入原型。
  - 做完你能看到什么：连上一个空 PG17 临时容器就能自动建完所有表，高并发抢任务不重复，游标断层能准确检测。
  - 先依赖什么：1.2
  - 开始前先看：
    - `requirements.md` 需求 5、需求 8
    - `design.md` §3.2.3「PortableArchiveManifest」、§4.1「数据关系」
  - 主要改哪里：
    - `crates/botseat-db/migrations/**`
    - `crates/botseat-db/src/**`
  - 这一步先不做什么：不写 HTTP 路由，不引入 Node `pg-boss` 兼容表。
  - 怎么算完成：
    1. 空库迁移与重复迁移幂等通过
    2. 并发作业抢占、`bot_run_leases` 互斥、事件游标断层检测与归档读写集成测试全绿
  - 怎么验证：
    - 执行 `bash scripts/test-db.sh -p botseat-db`
  - 对应需求：`requirements.md` 需求 5 / 验收 5.3–5.4、需求 8 / 验收 8.2–8.3
  - 对应设计：`design.md` §3.2.3、§4.1、§7.2

### 阶段 1 检查

- [x] 1.4 M1 阶段检查点
  - 状态：DONE（`Spec 002` 6/6 任务与 PG17/clippy/deny 门禁均已通过）
  - 这一步到底做什么：确认领域基座和数据库层已经稳固，没有遗留循环依赖、迁移缺陷或测试直连开发库的风险。
  - 做完你能看到什么：M2 和 M3 可以放心地并行往上面盖楼。
  - 先依赖什么：1.1、1.2、1.3
  - 开始前先看：
    - `requirements.md`
    - `design.md`
    - `tasks.md`
  - 主要改哪里：M1 阶段全部相关文件
  - 这一步先不做什么：不提前写服务端接口或桌面端 UI。
  - 怎么算完成：
    1. `cargo test --workspace` 与 PG17 集成测试耗时 < 30 秒且 100% 通过
    2. `cargo deny check` 零告警
  - 怎么验证：
    - 运行全量 M1 检查命令并记录结果
  - 对应需求：`requirements.md` 需求 1、2、3、4、5、8
  - 对应设计：`design.md` §2.1、§3.2、§4.1、§4.2、§7.1、§7.2

---

## 阶段 2（M2）：单静态二进制 CLI（`botseat-cli`）

- [x] 2.1 实现核心部署、状态诊断与账户/服务商子命令
  - 状态：DONE（见 `Spec 003` 任务清单）
  - 这一步到底做什么：用纯 Rust 实现 `install`、`setup`、`bootstrap`（仅 stdin 读凭据 + `--json-progress`）、`status`/`health`、`doctor`、`start`/`stop`/`restart`/`logs`/`containers`、`provider`、`model`、`account`、`uninstall`。
  - 做完你能看到什么：一个不到 25MB、启动不到 20ms 的单二进制 `botseat` 就能完成安装、自检、查状态和管模型账号。
  - 先依赖什么：1.4
  - 开始前先看：
    - `requirements.md` 需求 1、需求 8
    - `design.md` §3.3.3「CLI 自动化部署与健康诊断」
    - `docs/api.md` 第 4 节「CLI 子命令契约」
  - 主要改哪里：
    - `crates/botseat-cli/src/**`
    - `deploy/compose.yaml`
  - 这一步先不做什么：先不做复杂托管引擎（Lima/WSL2）升级回滚细节，放到 2.2。
  - 怎么算完成：
    1. 上述全部子命令支持中英文帮助、`--dir`、标准退出码（就绪 `0` / 异常 `2`）
    2. 凭据仅经 stdin 读取，不出现在命令行参数与日志中
  - 怎么验证：
    - 跑 `botseat --help`、CLI 黑盒单测与 `bootstrap`/`status`/`doctor`/`provider`/`account` 场景测试
  - 对应需求：`requirements.md` 需求 1 / 验收 1.1、需求 8 / 验收 8.1
  - 对应设计：`design.md` §2.2、§3.3.3

- [x] 2.2 实现持久化升级回滚、引擎治理、代理与 Tailscale 子命令
  - 状态：DONE（见 `Spec 003` 16/16 与 `Spec 003.1` 9/9 任务完成记录）
  - 这一步到底做什么：补齐 `update`（断线续传附着进度、SHA-256 与签名校验、健康失败自动回滚、`--when-idle` 保护）、`engine`、`resources`、`proxy`、`autostart`、`tailscale`（绝不开 Funnel）和 `notifications`。
  - 做完你能看到什么：哪怕 SSH 断线，升级也能在后台安全跑完并在异常时自动回滚；跨平台编译出 macOS/Linux/Windows 静态二进制。
  - 先依赖什么：2.1
  - 开始前先看：
    - `requirements.md` 需求 8、非功能需求 2
    - `docs/api.md` 第 4 节「CLI 子命令契约」
  - 主要改哪里：
    - `crates/botseat-cli/src/update/**`
    - `crates/botseat-cli/src/engine/**`
    - `crates/botseat-cli/src/network/**`
  - 这一步先不做什么：不写服务端业务 API。
  - 怎么算完成：
    1. 模拟升级中途失败可自动回滚至原健康版本
    2. `--when-idle` 在有活跃任务时无副作用拒绝
    3. macOS/Linux/Windows 单二进制构建通过且体积 < 25 MB
  - 怎么验证：
    - 运行全量语言无关 CLI E2E 套件（覆盖原 `test:cli:e2e` 全部场景）
  - 对应需求：`requirements.md` 需求 8 / 验收 8.1、非功能需求 1、2
  - 对应设计：`design.md` §3.3.3、§5.3、§7.3

### 阶段 2 检查

- [x] 2.3 M2 阶段检查点
  - 状态：DONE（`Spec 003` 与 `Spec 003.1` 三端实机安装验证通过；正式 Tag 推 GHCR/Cosign 待发布批准）
  - 这一步到底做什么：核验 `botseat-cli` 单二进制体量、冷启动耗时和全部黑盒 E2E 门禁是否达标。
  - 做完你能看到什么：部署运维入口已完全脱离 Node/Bun，可直接承接后续 Rust 服务栈发布。
  - 先依赖什么：2.1、2.2
  - 开始前先看：
    - `requirements.md` 需求 1、需求 8、非功能需求 1
    - `tasks.md` 阶段 2
  - 主要改哪里：M2 相关代码与测试
  - 这一步先不做什么：不提前扩写图形界面。
  - 怎么算完成：
    1. 全量 CLI E2E 100% 通过
    2. 二进制体积 < 25 MB，`botseat --help` 冷启动 < 20 ms
  - 怎么验证：
    - 执行跨平台编译校验与 CLI E2E 回归脚本
  - 对应需求：`requirements.md` 需求 1、8、非功能需求 1
  - 对应设计：`design.md` §3.3.3、§7.3

---

## 阶段 3（M3）：服务端与后台调度引擎（`botseat-server` + `botseat-worker`）

- [x] 3.1 实现 `botseat-server` 鉴权、核心业务 REST API 与资产服务
  - 状态：DONE（见 `Spec 004`、`Spec 005`、`Spec 006` 完成记录）
  - 这一步到底做什么：用 `axum` 实现认证（`required`/`disabled`）、Bot、频道与群聊、Outcome 交付与验收、决策卡片收件箱、人工动作卡、例行任务、资料库与 SHA-256 资产、CalDAV/iCalendar 与系统设置接口。
  - 做完你能看到什么：所有外部客户端（包括老客户端和黑盒测试）都能通过 `/api/v0/*` 完成登录、建 Bot、发消息、走完 Outcome 和决策审批闭环。
  - 先依赖什么：1.4
  - 开始前先看：
    - `requirements.md` 需求 2、3、4、5
    - `design.md` §2.3.1、§3.3、§5.2
    - `docs/api.md` 第 1 节「HTTP REST API 契约」
  - 主要改哪里：
    - `crates/botseat-server/src/**`
  - 这一步先不做什么：VNC 与语音 WebSocket 代理分别留到 M4 与 M5 完整联调（本步只预留升级路由骨架）。
  - 怎么算完成：
    1. 全部核心 REST 分组契约实现且错误格式统一
    2. 改密/改名立即吊销全端会话
  - 怎么验证：
    - 运行认证 E2E（覆盖原 `test:auth:e2e`）与 Outcome/Decision 全链路 HTTP 黑盒测试
  - 对应需求：`requirements.md` 需求 2、3、4
  - 对应设计：`design.md` §2.3.1、§3.3.2、§5.2

- [x] 3.2 实现强有序事件流、企业双仓边界接口与合体 `worker` 容器（含可选内嵌 PG17）
  - 状态：DONE（见 `Spec 004`/`004.1`/`004.2`、`Spec 005`/`005.1`/`005.2`、`Spec 006`、`Spec 011` 完成记录）
  - 这一步到底做什么：实现 SSE `/api/v0/events` + 长轮询 `/api/v0/events/poll` 游标断层恢复、企业空间模型治理与离职交接两阶段协议，完成 `botseat-worker` 调度与多 Bot 接力引擎，并用统一入口二进制（`--role=all|server|worker`）+ Rust PID 1 打包为单一 `worker` 容器（个人模式拉起内嵌 PG17 并优雅停机，企业模式自动停用内嵌 PG17）。
  - 做完你能看到什么：原来 `server`、`worker`、`postgres`、`migrate`、`asset-store-init` 五个容器彻底收编为唯一一个 `worker` 容器；企业模式零启内置 DB；重启 `computer` 不影响 `worker` 与数据库。
  - 先依赖什么：3.1
  - 开始前先看：
    - `requirements.md` 需求 1、2、3、5、非功能需求 1、2
    - `design.md` §2.1「双容器收敛边界说明」、§3.2.1、§3.3.1、§6.1、§6.4
    - `docs/development/20261215-BotSeat与Hub双仓协作规范.md`
  - 主要改哪里：
    - `crates/botseat-server/src/events/**`
    - `crates/botseat-server/src/enterprise/**`
    - `crates/botseat-worker/src/**`
    - `docker/worker.Dockerfile`
    - `deploy/compose.yaml`
  - 这一步先不做什么：不做虚拟电脑内部执行工具（留给 M4）。
  - 怎么算完成：
    1. SSE 游标过期/超前必返 `snapshot.required`
    2. 个人模式 `SIGTERM` 优雅停机（先排空业务再 `pg_ctl stop -m fast`）无脏停；企业模式 `BOTSEAT_DB_MODE=external` 零启动内嵌 PG17 进程
    3. `worker` 容器镜像体积 `110–140 MB`、Rust 业务主进程空载常驻内存 `< 40 MB`
  - 怎么验证：
    - 运行认证 E2E、健康混沌测试（覆盖原 `test:health:chaos`）、企业边界 E2E、个人/企业双模式启停信号测试与镜像体积测量
  - 对应需求：`requirements.md` 需求 1、2、3、5、非功能需求 1、2
  - 对应设计：`design.md` §2.1、§2.2、§3.2.1、§3.3.1、§6.1、§6.4

### 阶段 3 检查

- [x] 3.3 M3 阶段检查点
  - 状态：DONE（`Spec 004`～`Spec 006` 全部任务与 PG17 集成验收通过）
  - 这一步到底做什么：验证“CLI + 单一 `worker` 容器（个人内嵌 PG17 / 企业外接 PG17）”已能独立稳定拉起、扛住混沌测试并优雅停机自愈。
  - 做完你能看到什么：整个控制面已经收敛为 1 个无特权 `worker` 容器且指标全部达标。
  - 先依赖什么：2.3、3.1、3.2
  - 开始前先看：
    - `requirements.md` 需求 1–5
    - `design.md` §2.1、§7.2、§7.3
  - 主要改哪里：M3 相关文件与 Compose 联调配置
  - 这一步先不做什么：不急着做前端页面美化。
  - 怎么算完成：
    1. `test:auth:e2e`、`test:health:chaos`、Outcome/Decision/Enterprise 黑盒测试 100% 通过
    2. 个人/企业双模式数据库切换、优雅停机与内存/镜像体积全部达标
  - 怎么验证：
    - 完整拉起 Rust `worker` 容器并跑通 M3 回归套件
  - 对应需求：`requirements.md` 需求 1–5、非功能需求 1–2
  - 对应设计：`design.md` §2.1、§7.2、§7.3、§7.4

---

## 阶段 4（M4）：虚拟电脑运行时、屏幕接管与浏览器沙箱（`botseat-computer`）

- [x] 4.1 实现 `botseat-computer` 控制面、Agent 循环、原生 CDP 与文件工具
  - 状态：DONE（见 `Spec 007`、`Spec 007.1`、`Spec 007.2` 完成记录）
  - 这一步到底做什么：实现容器控制面（8790 端口）、轻量原生 Agent Tool-Use Loop、PTY 后台 Shell、原生 WebSocket CDP 浏览器管理器、纯 Rust Excel/文件工具以及容器初始化二进制 `botseat-box-init`（取代原 C/Python 容器辅助程序）。
  - 做完你能看到什么：虚拟电脑容器彻底摆脱 Node/Bun 与零散 C/Python 脚本，Agent 能在沙箱内操作浏览器、终端与文档并遵守网络出口与内存 cgroup 上限。
  - 先依赖什么：3.3
  - 开始前先看：
    - `requirements.md` 需求 1、需求 6
    - `design.md` §2.2、§3.1
    - `docs/api.md` 第 3 节「虚拟电脑与屏幕接管契约」
  - 主要改哪里：
    - `crates/botseat-computer/src/**`
    - `docker/computer.Dockerfile`
  - 这一步先不做什么：不在这步堆叠几十个外部 SaaS 插件（留给 M5）。
  - 怎么算完成：
    1. 8790 全部健康与生命周期端点就绪（含 `drain` 与 `wipe-user-state`）
    2. Linux 容器网络隔离、浏览器出口代理与 cgroup 内存上限黑盒测试通过
  - 怎么验证：
    - 运行容器镜像、网络与内存测试套件（覆盖原 `test-computer-network-linux`、`test-browser-network-linux`、`test-computer-memory-setup`、`test-screen-launcher`）
  - 对应需求：`requirements.md` 需求 1 / 验收 1.4、需求 6 / 验收 6.4
  - 对应设计：`design.md` §2.2、§3.1、§7.3

- [x] 4.2 实现一次性票据 VNC 代理、RFB 边界过滤与控制权原子仲裁
  - 状态：DONE（见 `Spec 007` 控屏与混沌测试通过记录）
  - 这一步到底做什么：在 `botseat-server` 完成 VNC WebSocket 一次性票据握手与纯 Rust RFB 帧边界拦截代理，在 `botseat-computer` 完成基于原子写盘的 `generation` 控制权仲裁器，并补齐宿主机隧道中继。
  - 做完你能看到什么：客户端看屏幕默认绝对只读，点击接管后平滑切控，断连/抢占/崩溃重启动作干净利落，绝不重放延迟按键。
  - 先依赖什么：4.1
  - 开始前先看：
    - `requirements.md` 需求 6 / 验收 6.1–6.3、非功能需求 2
    - `design.md` §2.3.2、§3.2.2、§6.2
  - 主要改哪里：
    - `crates/botseat-server/src/screen_vnc.rs`
    - `crates/botseat-computer/src/screen/**`
    - `tests/blackbox/screen_control_chaos.rs`
  - 这一步先不做什么：不写桌面端本机控屏 UI（留给 M6）。
  - 怎么算完成：
    1. 一次性票据绝不暴露 Bearer Token 或 VNC 密码
    2. 协议级屏幕接管混沌测试（随机 RFB 分片 + 授权延迟断连 + 代次切换 + 真实 `SIGKILL`）连续 20 轮零失败
  - 怎么验证：
    - 执行 `cargo test --test screen_control_chaos -- --nocapture`（循环 20 轮）
  - 对应需求：`requirements.md` 需求 6 / 验收 6.1–6.3、非功能需求 2
  - 对应设计：`design.md` §2.3.2、§3.2.2、§6.2、§7.2

### 阶段 4 检查

- [x] 4.3 M4 阶段检查点
  - 状态：DONE（`Spec 007` 19/19、`Spec 007.1` 8/8、`Spec 007.2` 11/11 全部完成）
  - 这一步到底做什么：检查极简双容器全栈（`worker` + `computer`）在真实 Docker 环境中端到端联调是否稳定 `healthy`，且重启 `computer` 不影响 `worker` 运行。
  - 做完你能看到什么：整个系统仅靠 `worker` 和 `computer` 两个容器稳定运转，彻底告别 `computer-memory-init` 与各类 `*-init` 辅助容器。
  - 先依赖什么：4.1、4.2
  - 开始前先看：
    - `requirements.md` 需求 1、需求 6
    - `design.md` §2.1、§6.2、§7.2、§7.3
  - 主要改哪里：M4 相关测试与 Docker 配置
  - 这一步先不做什么：不提前接入所有第三方插件。
  - 怎么算完成：
    1. 全部容器与控屏混沌门禁全绿
    2. Docker Compose 仅启动 `worker` 与 `computer` 两个容器即稳定 `healthy`，反复重建 `computer` 时 `worker` 与内嵌 PG17 零中断
  - 怎么验证：
    - 执行全量 M4 黑盒回归脚本
  - 对应需求：`requirements.md` 需求 1、需求 6
  - 对应设计：`design.md` §2.1、§6.2、§7.2、§7.3

---

## 阶段 5（M5）：LLM 多服务商、实时语音、插件生态与旧版数据迁移

- [x] 5.1 实现 `botseat-messaging` 四大 LLM 协议、38 预设与实时语音管线
  - 状态：DONE（`Spec 008` 15/15 与 `Spec 009` 25/25 全部完成）
  - 这一步到底做什么：实现 OpenAI Chat、OpenAI Responses、Anthropic Messages、Google Gemini 流式推理与生图适配、38 个声明式服务商预设、企业 Hub 模型网关代理与 Token 计量，以及 Opus WebSocket 实时语音与 VAD/打断/本地 `voice-local` 联调。
  - 做完你能看到什么：主流国内外模型与本地模型开箱即用，流式思考与工具调用稳定，实时语音对话可随时打断且无泄漏。
  - 先依赖什么：3.3
  - 开始前先看：
    - `requirements.md` 需求 2 / 验收 2.3、需求 7 / 验收 7.1–7.2
    - `design.md` §2.2、§3.1
  - 主要改哪里：
    - `crates/botseat-messaging/src/**`
    - `crates/botseat-server/src/voice/**`
  - 这一步先不做什么：不做前端音频波形 UI（留给 M6）。
  - 怎么算完成：
    1. 4 大协议 Mock 流式/工具调用/降级重试/Token 统计全绿
    2. 实时语音 WebSocket 回环与打断测试通过
  - 怎么验证：
    - 执行 `cargo test -p botseat-messaging` 与语音黑盒回环测试
  - 对应需求：`requirements.md` 需求 7 / 验收 7.1–7.2
  - 对应设计：`design.md` §2.2、§3.1、§7.1

- [ ] 5.2 实现 `botseat-plugins` 权限门禁引擎、MCP 与核心连接器，并验证旧版数据迁移
  - 状态：IN_PROGRESS（`Spec 010`、`010.2`、`010.3`、`010.4`、`010.6` 与 `Portable Archive` 已完成；`Spec 010.1`/`010.5` 及部分第三方真实账号实机验收待补齐，Signal/Slack 规划在 `Spec 010.7`/`010.8`）
  - 这一步到底做什么：实现插件清单安全校验、MCP 客户端（stdio/HTTP/SSE）、宿主专属工具严格隔离、外部草稿审阅与 Bitwarden 审批读门禁，交付首批核心原生连接器（自定义 MCP、微信 iLink、飞书、钉钉、Email、Notion、GitHub、NAS/WebDAV、Bitwarden），并完成从现有 BotSeat 测试库导出 `Portable Archive` 再导入新 Rust 版本的端到端实测。
  - 做完你能看到什么：Bot 无法触达宿主专属工具或绕过审批发外部消息，常用生态全部跑通，老用户数据可一键无损迁入新系统。
  - 先依赖什么：4.3、5.1
  - 开始前先看：
    - `requirements.md` 需求 7 / 验收 7.3、需求 8 / 验收 8.3
    - `design.md` §3.2.3、§6.3
  - 主要改哪里：
    - `crates/botseat-plugins/src/**`
    - `crates/botseat-db/src/archive/**`
  - 这一步先不做什么：不一次性复刻长尾冷门插件，留待社区按新 SDK 扩展。
  - 怎么算完成：
    1. 插件安全边界测试（路径穿越、宿主工具不可见、未审批拒绝外发/读凭据）100% 通过
    2. 旧版测试库经 `Portable Archive` 迁移导入后，Bot/记忆/频道/Outcome/资产 SHA-256 逐项核对 100% 一致
  - 怎么验证：
    - 执行插件安全黑盒套件与旧版迁移实测脚本
  - 对应需求：`requirements.md` 需求 7 / 验收 7.3、需求 8 / 验收 8.3
  - 对应设计：`design.md` §3.2.3、§6.3、§7.2

### 阶段 5 检查

- [ ] 5.3 M5 阶段检查点
  - 状态：IN_PROGRESS（等待 5.2 插件实机验收全部收口）
  - 这一步到底做什么：确认全部纯 Rust 后端、CLI、虚拟电脑、模型、语音、插件与数据迁移链路已具备生产级能力。
  - 做完你能看到什么：哪怕不靠旧桌面端，通过 CLI、API 或独立 Android 端已经能跑通完整业务。
  - 先依赖什么：5.1、5.2
  - 开始前先看：
    - `requirements.md` 需求 1–8
    - `design.md` 全文
  - 主要改哪里：M5 相关代码与回归测试
  - 这一步先不做什么：不跳过迁移完整性核对直接进桌面端。
  - 怎么算完成：
    1. M1–M5 全部黑盒与混沌回归套件 100% 通过
    2. 后端性能与内存指标全部满足非功能需求 1
  - 怎么验证：
    - 运行后端全量 CI 门禁流水线
  - 对应需求：`requirements.md` 需求 1–8、非功能需求 1–3
  - 对应设计：`design.md` §7.4

---

## 阶段 6（M6）：轻量桌面端（macOS 26 液态玻璃）、托管 Web 与正式发布

- [x] 6.1 搭建 Tauri v2 宿主与 macOS 26 原生 `NSGlassEffectView` 液态玻璃验证骨架
  - 状态：DONE（见 `Spec 012` 阶段 0–1 全部完成记录）
  - 这一步到底做什么：初始化 `apps/desktop`（Tauri v2 Rust 宿主 + 轻量前端骨架），率先实现 `MacGlassHost`（macOS 26+ 原生 `NSGlassEffectView`、macOS 14/15 自动降级 `NSVisualEffectView`、Windows Mica/Acrylic），并打通托盘、全局快捷键、OAuth 深度链接与本地 `botseat-cli` 托管部署调用。
  - 做完你能看到什么：在 macOS 26 真机上打开窗口即可看到通透流畅的原生液态玻璃侧边栏、标题栏与悬浮 `BotDock`，无白底闪烁，缩放圆角与明暗切换丝滑。
  - 先依赖什么：5.3
  - 开始前先看：
    - `requirements.md` 需求 9、非功能需求 1
    - `design.md` §2.3.3「macOS 26 原生液态玻璃混合渲染架构」、§8.1「风险」
  - 主要改哪里：
    - `apps/desktop/src-tauri/**`
    - `apps/desktop/src/**`
  - 这一步先不做什么：先不堆满全部业务二级设置页，先锁死液态玻璃合成与窗口生命周期质量。
  - 怎么算完成：
    1. macOS 26 真机实测液态玻璃侧边栏/标题栏/悬浮窗效果达标，老 macOS 自动降级正常
    2. 桌面安装包体量处于 `10–25 MB` 区间、冷启动 `< 500 ms`
  - 怎么验证：
    - macOS 26 / 15 与 Windows 真机视觉及内存/冷启动实测
  - 对应需求：`requirements.md` 需求 9 / 验收 9.1、9.2、9.4、非功能需求 1 / 验收 1.3
  - 对应设计：`design.md` §2.3.3、§8.1

- [ ] 6.2 完成全量核心页面、VNC 接管视图、本机控屏与同源托管 Web 端
  - 状态：IN_PROGRESS（`Spec 013`/`013.1` 与 `Spec 012` 阶段 2–4、`Spec 012.1` 已完成；`Spec 012` 阶段 5–6 跨 Spec 联调与多端真机走查收尾中）
  - 这一步到底做什么：在轻量前端中实现个人/企业双入口登录、聊天与多 Bot 群聊、Outcome 计划/交付依据/决策卡片收件箱、例行任务、资料库与富媒体预览（Markdown/KaTeX/Mermaid/Shiki/PDF/Excel）、虚拟电脑 VNC 接管视图、实时语音面板，并将同一套构建产物挂载至 `botseat-server` 提供桌面与移动浏览器访问。
  - 做完你能看到什么：桌面端与浏览器 Web 端功能齐备、企业空间自动隐藏全部模型设置仅示只读 Token 用量、手机浏览器 `dvh` 安全区适配完善，同时补齐 Rust 原生本机屏幕抓取与确认浮层。
  - 先依赖什么：6.1
  - 开始前先看：
    - `requirements.md` 需求 2、4、6、9
    - `design.md` §2.3.3、§3.1
    - `docs/api.md`
  - 主要改哪里：
    - `apps/desktop/src/**`
    - `apps/desktop/src-tauri/src/host_screen/**`
    - `crates/botseat-server/src/web_static.rs`
  - 这一步先不做什么：不引入重型 Electron 依赖或无必要的第三方膨胀包。
  - 怎么算完成：
    1. 全部核心用户旅程 E2E 冒烟通过（含企业空间隐藏模型设置、决策卡片审批、VNC 观察→接管→释放）
    2. 桌面端空载内存控制在 `80–150 MB`；移动端浏览器布局无错位
  - 怎么验证：
    - 执行桌面端 + 托管 Web 端 E2E 验收与性能预算检查
  - 对应需求：`requirements.md` 需求 2、4、6、9
  - 对应设计：`design.md` §2.3.3、§7.3

- [ ] 6.3 实现 Flutter + Rust Core 跨平台移动端（`Spec 014`）
  - 状态：IN_PROGRESS（`Spec 014` 阶段 0 已完成，阶段 1 内核代码通过/真机受阻，阶段 2–3 与 4.1/5.3 Flutter 界面开发中，实时语音/VNC/网络共享/推送待实现）
  - 这一步到底做什么：按 `Spec 014` 完成基于 Flutter + Rust Core 的跨平台 iOS & Android 客户端（功能对齐现有 Android 端，双端视觉统一采用 iOS 26 液态玻璃风格；Android 延续现有 `com.botseat.android` 包名与更新信任链；iOS 保留 Notification Service Extension 与 `dev.botseat.mobile` 包身份）。
  - 做完你能看到什么：iOS 与 Android 双端具备完整聊天、Outcome、决策、实时语音/Opus、VNC 接管、移动网络出口与推送能力，且老 Android 用户可平滑覆盖升级。
  - 先依赖什么：6.2
  - 开始前先看：`specs/014-Flutter跨平台移动端液态玻璃/README.md`、`requirements.md`
  - 主要改哪里：`apps/mobile/**`、`crates/botseat-mobile-ffi/**`
  - 这一步先不做什么：首期不做 Siri / App Intents / Spotlight（见 `Spec 014` Out of Scope）。
  - 怎么算完成：1. iOS 与 Android 真机全功能回归与液态玻璃视觉走查通过；2. 老 Android 存量草稿/发件箱迁移与签名更新验签通过。
  - 怎么验证：执行 `Spec 014` 全部真机与 FFI 测试矩阵
  - 对应需求：`requirements.md` 成功定义（`FP-096`）
  - 对应设计：`design.md` §1.3、§2.1

- [ ] 6.4 完成原 OutcomeGo Hub 混合联调与 H1 灰度共存验证（`FP-097`）
  - 状态：CANCELLED（2026-12-22 正式决议废止旧 OutcomeGo Hub 双前缀兼容层 `FP-097`，仅保留新代单前缀 `BOTSEAT_*` / `x-botseat-hub-*` 协议，见 `feature-parity-matrix.md` 与 `Spec 011`）
  - 这一步到底做什么：使用真实老版 OutcomeGo Hub 对拍 Rust `worker` 容器的双前缀 env/header、Ed25519 验签、Shadow Session、Bot 注册、跨员工委派与跨代离职交接。
  - 做完你能看到什么：新旧员工实例在同一老版 Hub 下稳定共存，企业断连严格暂停绝不回退个人服务器。
  - 先依赖什么：6.2
  - 开始前先看：`docs/hub-compatibility-and-evolution.md`、`specs/011-企业空间接入与原Hub兼容/docs/hub-protocol-contract.md`
  - 主要改哪里：`tests/blackbox/hub_compat/**`
  - 这一步先不做什么：不合入独立 Hub 仓私有源码。
  - 怎么算完成：1. `hub-compatibility-and-evolution.md` §4 跨仓联调验收矩阵 100% 通过。
  - 怎么验证：执行老版 Hub + Rust `worker` 混合联调矩阵
  - 对应需求：`requirements.md` 需求 2（`FP-097`）
  - 对应设计：`design.md` §1.3、§7.3

- [ ] 6.5 建设全平台正式发布与公证签名流水线
  - 状态：IN_PROGRESS（`.github/workflows/cli-release.yml` 与 `release-desktop.yml` 已落地；正式签名/公证密钥 CI 首跑与移动端发版流水线待补齐）
  - 这一步到底做什么：完善 GitHub Actions 多平台发布流水线（单静态 CLI、macOS Developer ID 签名与 Apple 公证 DMG、Windows/Linux 安装包、Android 签名 APK 与更新清单、多架构 Docker 镜像与 `cargo-deny` 合规报告）。
  - 做完你能看到什么：一条自动化发版链路产出全平台轻量化构建物并附带完整 SHA-256 与签名票据。
  - 先依赖什么：6.3、6.4
  - 开始前先看：`requirements.md` 非功能需求 1–3、成功定义
  - 主要改哪里：`.github/workflows/release.yml`、`docs/release/**`
  - 这一步先不做什么：不做 Mac App Store 沙盒上架。
  - 怎么算完成：1. 全平台产物构建、签名/公证与 Docker 多架构推送预演通过。
  - 怎么验证：核对预发布产物 SHA-256、公证票据与镜像体量预算
  - 对应需求：`requirements.md` 非功能需求 1–3、成功定义
  - 对应设计：`design.md` §1.3、§7.4

### 最终检查

- [ ] 6.6 最终检查点（Spec 001 总验收）
  - 状态：TODO
  - 这一步到底做什么：对 M1–M6 全部需求、性能指标、黑盒回归套件、真机液态玻璃体验与旧版数据迁移做总验收，确保达到正式发布标准。
  - 做完你能看到什么：一份完整的端到端验收记录，证明 BotSeat Rust 轻量化版本已可正式替代旧版上线。
  - 先依赖什么：6.5
  - 开始前先看：
    - `requirements.md`
    - `design.md`
    - `tasks.md`
    - `docs/api.md`
  - 主要改哪里：`specs/001-BotSeat-Rust轻量化重写总体规划/docs/acceptance-result.md`
  - 这一步先不做什么：不再追加新需求。
  - 怎么算完成：
    1. `requirements.md` 全部 9 项功能需求与 3 项非功能需求逐条有实测证据
    2. 全量单元、PG17 集成、混沌与 E2E 黑盒套件 100% 通过
    3. 遗留风险与后续子规格规划已清晰记录
  - 怎么验证：
    - 按 `design.md` §7.4 验证映射表逐项核对并归档结果
  - 对应需求：`requirements.md` 全部需求
  - 对应设计：`design.md` 全文
