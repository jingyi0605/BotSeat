# 004.1 机器人对话打断任务

[需求](requirements.md) · [设计](design.md)

- [x] 1 服务端与执行链路
  - 状态：DONE
  - 依赖：Spec 004 FP-024。需求 2、3，设计 §2、§3。
  - 入口：botseat-server/src/stop、botseat-worker/src/spec005/relay.rs、botseat-db/src/repos/spec005_chat.rs。
  - 验收：取消终态可靠、无迟到回复，接力与整轮停止符合选择。通过临时 PG17 测试验证。
- [x] 2 桌面对话入口
  - 状态：DONE
  - 依赖：任务 1 活动和历史字段。需求 1、3，设计 §1、§3。
  - 入口：apps/desktop/src/features/chat/ChatView.tsx、lib/api-client.ts。
  - 验收：目标选择、草稿优先、结果提示与重试正确。通过类型检查和 Vitest 验证。
- [x] 3 业务验收与独立复核
  - 状态：DONE
  - 依赖：任务 1、2。需求 1 至 3，设计 §1 至 §3。
  - 入口：tests/blackbox、apps/desktop/src/test。
  - 验收：验证实际发送、停止、继续对话和群聊选择，执行工程检查并由独立 Agent 复核，最多两轮。

## 2026-12-23 验收结果

- 任务 1 和 3 通过 `bash scripts/test-db.sh -p botseat-server --test stop_integration -p botseat-worker --test spec005_worker_integration -p botseat-daemon --test tool_injection_and_create_agent_e2e` 验证，6 项通过。再次单独执行 stop_integration 通过。一次性 PG17 配合真实本机 daemon 和可控模型端点，验证在途模型连接关闭、私聊后续消息、群聊继续接力和整轮跳过。未接入外部模型或生产库。
- 任务 2 通过桌面端 `pnpm typecheck` 和 `pnpm exec vitest run src/test/conversation-stop.test.tsx src/test/features-2-2.test.tsx`，17 项通过。界面使用组件测试，未操作打包客户端。
- 两轮独立复核已完成。首轮发现并发轮次误停、远端失败阻塞接力、后台语音误选。补充回归测试后，第二轮确认三项均已解决。
- `cargo fmt --check`、`cargo clippy --workspace --all-targets -- -D warnings` 和 `cargo deny check` 通过。桌面全量测试一次完整运行通过 123/125，auth-and-events.test.tsx 中两项设置入口测试仍按旧菜单定位。后续全量重跑收到 SIGTERM，未修改无关菜单与测试断言。
