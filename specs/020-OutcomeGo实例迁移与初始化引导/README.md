# Spec 020 - OutcomeGo 实例迁移与初始化引导

状态：IN_PROGRESS

## 1. 背景与目标

BotSeat（Rust 重写版）已基本完成对原 OutcomeGo（TypeScript/Node/Prisma 版）的全部核心能力重写，即将发布首个正式版本。为保障现有 OutcomeGo 用户平滑升级，本 Spec 在初始化阶段提供**“选择已有 OutcomeGo 实例并全量迁移至 BotSeat”**的端到端能力，同时彻底修复当前 `botseat-db` 旧库导出/导入链路中的数据完整性与格式兼容缺陷。

核心目标：

1. **全量、无损、可验证的数据迁移**：修复 `botseat-db` 旧库导出/导入的全部 P0/P1 缺陷（资产 `assetId` 采集与 `<sha前2位>/<sha256>` 落盘、AI 模型 `auth.json`/`models.json`/`account-credentials.json` 提取、`system_settings` camelCase 与旧密文解密重加密、`VoiceSettings`/`ApnsSettings`/`Transcription`、`NOT NULL` 外键约束、`TD-002-1` 例行任务过滤、`0002`～`0013` 字段回填，以及工作区与 `agent-data` 卷文件迁移）。
2. **双来源实例发现与在线拉取**：
   - **本机自动发现**：自动识别本机已有的 OutcomeGo（Docker Compose）实例目录（`~/.botseat`、`~/.outcomego`、Windows `%LOCALAPPDATA%\OutcomeGo|botSeat`）及 Docker `botseat_postgres` 项目。
   - **远端 SSH 主机在线拉取**：支持在初始化界面直接填写 OutcomeGo 容器所在的 SSH 主机（支持 SSH 密钥 / ssh-agent / 密码认证），免改动 OutcomeGo、免上传远端二进制、免公网暴露 5432 端口，通过 SSH 隧道与流式归档在线发现并拉取全量数据。
3. **初始化向导无缝集成**：在 CLI（`botseat migrate discover` / `botseat migrate pull` / `botseat bootstrap` / `botseat migrate push`）与桌面端初始化界面（`SignInFlow` / `LocalDeployWizard`）中统一串联“发现/选择实例 → 进度可视化 → 原子导入 → 保留原账号直接登录”。
4. **先选目标再初始化**：欢迎页仅保留连接、部署与体验。桌面端部署本机服务或连接未初始化的个人服务时，可全新创建或从 OutcomeGo 迁移。已初始化服务仍直接登录。

## 2. 文档导航

- [requirements.md](requirements.md)：需求规格与验收标准（REQ-020-1 ～ REQ-020-7）
- [design.md](design.md)：架构设计、数据转换契约、SSH 在线拉取协议与错误/回滚设计
- [tasks.md](tasks.md)：分阶段实现任务与验收追踪清单
- [docs/README.md](docs/README.md)：补充文档与联调说明目录
