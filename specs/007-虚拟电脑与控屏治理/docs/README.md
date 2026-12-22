# 补充文档目录 - 虚拟电脑与控屏治理（Spec 007）

状态：Ready for Review

本目录存放 `Spec 007` 的施工级协议契约、线协议明细与混沌验收参考文档，供 `crates/botseat-computer`、`crates/botseat-box-init`、`crates/botseat-server` 与 `crates/botseat-worker` 实现与黑盒对拍直接查表使用。

## 文档列表

- [computer-control-protocol.md](computer-control-protocol.md)：
  1. Computer 控制面 `8790` 全量 HTTP 端点与控制代际（`X-BotSeat-Control-Epoch`）契约表
  2. VNC 一次性票据握手、纯 Rust RFB 3.8 逐帧边界解析表与 `generation` 原子控制权租约状态机
  3. 协议级屏幕接管与真实 `SIGKILL` 混沌验收场景矩阵（分层：日常确定性单次崩溃恢复与核心混沌 + 发布前重度随机/20 轮强杀回归）
  4. `botseat-box-init` `nsdelegate` 兼容 cgroup v2 子组治理与 `table inet botseat_network` 分阶段安装/回滚规则表
  5. 多云电脑执行环境控制契约、受控本机授权边界、ACP 事件扩展与自装软件重放清单结构
