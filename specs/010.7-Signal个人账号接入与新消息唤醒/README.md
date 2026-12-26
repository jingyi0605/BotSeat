# Spec 010.7：Signal 个人账号接入与新消息唤醒

状态：In Progress  
分支：`spec/010.7-signal`  
基线依赖：`Spec 010.5`（可复用常驻 `stdio` 连接器运行时 `PersistentConnectorSupervisor` + `LongPollSupervisor`）、`Spec 010.6`（`ManagedRuntimeCache`）、`Spec 004.2`（Tier 3 工具注入与前缀缓存架构）

## 简介

本 Spec 在 `botseat-rs` 中以纯 Rust 原生实现个人 Signal 账号连接器（`botseat-connector signal`），复刻原版 Signal 个人账号核心能力（桌面端二维码关联、本地普通消息收集、联系人与群组分页查询、基于唯一 `requestId` 的幂等发信且不确定结果绝不自动重试、小体积附件读取、移除账号并彻底删除本地状态），并在此基础上**新增**基于 `Spec 010.5` 常驻连接器运行时的实时新消息唤醒例程能力（支持按联系人 ACI/手机号、按群组/会话或全账号唤醒，具备游标提交、幂等去重与订阅时间基线过滤）。

> **运行环境边界**：上游固定版 `AsamK/signal-cli v0.14.10`、Eclipse Temurin JRE `25.0.5+8` 与 Linux `libsignal_jni.so v0.106.1` 为 `darwin-arm64`（已实机验证）及 **glibc Linux**（`linux-x64` / `linux-arm64`）运行时，**无法在默认 `alpine:3.21`（musl）`botseat-worker` 容器镜像中开箱运行**；在缺少系统 glibc 动态链接器的 musl Linux 宿主机上，连接器会在下载 ~198 MB 资产前快速失败并返回显式错误码 `signal_glibc_required`（除非显式配置兼容的 `SIGNAL_CLI_PATH`）。

## 文档导航

- [需求文档](requirements.md)：用户故事、范围边界、验收标准与非功能需求
- [设计文档](design.md)：整体架构、新消息唤醒选型与事件模型、幂等发信状态机、运行时校验与迁移/交接隔离边界
- [任务清单](tasks.md)：分阶段可追踪任务、完成标准与验证方式
- [补充文档目录](docs/README.md)：功能对账矩阵建议变更与实机/集成验收记录
