# 设计文档 - 项目空间侧边栏（实例侧）

状态：Draft

## 1. 概述

### 1.1 目标

- 项目群与常规群聊在侧边栏交互上完全一致。
- 定时任务复用本地 Routine 引擎执行，Hub 只做登记汇总。
- 知识库内容只经本地代理流转，不在实例持久化（机器人 `saveToWorkspace` 除外）。

### 1.2 覆盖需求

- `requirements.md` 需求 1 ～ 6

### 1.3 技术约束

- 后端：Rust（`botseat-server`、`botseat-worker`、`botseat-core`、`botseat-hub-protocol`），PG17 迁移在 `crates/botseat-db/migrations/`。
- 前端：React（`apps/desktop`），复用 `BotInspector` 外壳样式（`bs-inspector-mode-header`、`bs-inspector-scroll`）、`SegmentedControl`、`GroupMembersSection` / `LibraryView` 视觉规范、`InspectorRoutineEditor` 表单。
- 工具：严格遵守 `docs/开发规范/20261224-机器人提示词与工具注入架构及新增工具开发规范.md`。
- 协议：Hub Spec 015 `design.md` §3.3 是接口真源，本仓库 `botseat-hub-protocol` 新增对应 DTO 与路径常量。

## 2. 架构

### 2.1 系统结构

```
apps/desktop
  WorkspaceShell ──(胶囊点击 → inspectorOpen)──▶ ProjectInspector（features/enterprise）
     ├─ ProjectMembersSection
     ├─ ProjectSchedulesPanel ──▶ ProjectScheduleEditor（复用 InspectorRoutineEditor 表单）
     └─ ProjectKnowledgePanel
        │ EnterpriseClient（/api/enterprise/projects/{id}/...）
        ▼
botseat-server
  enterprise::project_routes      本地代理（成员/知识库/定时任务）
  enterprise::project_schedules   项目 Routine 创建、Hub 登记、运行结果上报（新）
  enterprise::collab_routes       project.knowledge_changed / schedule_changed → 本地 SSE
  routines 引擎                    project 绑定检查（授权/暂停）→ 在本地项目群频道执行
  spec005::internal_tools         ProjectSpaceListKnowledge / ProjectSpaceReadKnowledge 路由
        │
        ▼
BotSeat Hub（Spec 015 接口）
```

### 2.2 模块职责

| 模块 | 职责 |
| --- | --- |
| `botseat-hub-protocol::project` | `ProjectKnowledgeItemView`、`ProjectKnowledgeListResult`、`ProjectScheduleView`、`ProjectScheduleUpsert`、`ProjectScheduleRunReport`，路径常量与事件枚举 |
| `botseat-server::enterprise::project_routes` | 本地代理接口（§3.3），上传/下载流式转发 |
| `botseat-server::enterprise::project_schedules`（新） | 创建/更新/删除项目 Routine，登记 Hub；运行前授权检查与运行后上报 |
| `botseat-server` routine 调度 | 识别 `trigger_config.projectId`，执行前调用授权检查，执行后上报 |
| `botseat-core::tool_contracts` + `assets/tool_contracts.json` | 两个 Tier 3 工具契约 |
| `botseat-server::spec005::internal_tools`、`botseat-worker::spec005::internal_tool_bridge` | 工具路由；`saveToWorkspace` 写入机器人工作区 |
| `apps/desktop/src/features/enterprise/ProjectInspector*.tsx`（新） | 侧边栏 UI |
| `apps/desktop/src/app/WorkspaceShell.tsx` | 胶囊与侧边栏挂载 |
| `apps/desktop/src/i18n/{enterprise,builtin-tools}.ts` | 文案与工具目录 |

### 2.3 关键流程

#### 2.3.1 打开侧边栏

1. `ProjectChatView` 胶囊 `onClick` 改为调用新 prop `onOpenInspector`；`WorkspaceShell` 将 `inspectorOpen` 置为 true，`inspector` 目标在选中项目时为 `{ kind: "project", project }`。
2. `WorkspaceShell` 现有检查器容器（停靠/浮动、`usePresence`、`useChatColumnWidthLock`）原样复用，只把内容替换为 `ProjectInspector`。
3. 胶囊在 `inspectorOpen` 时隐藏，与 `renderFloatingBotPill` 一致；去掉右侧操作胶囊。

#### 2.3.2 定时任务创建与执行

1. 桌面端 `POST /api/enterprise/projects/{id}/schedules`（表单同 `CreateOrUpdateRoutineInput`）。
2. 服务端校验本实例在该项目有席位，取席位主机器人 `botId` 与本地项目群 `localChannelId`，创建 Routine：`bot_id = executor_bot_id = 主机器人`，`channel_id = 本地项目群`，`trigger_config.projectId/seatId`。
3. 调用 Hub `PUT /api/v1/projects/{id}/schedules/{routineId}` 登记；登记失败则回滚本地 Routine 并返回错误。
4. 调度触发：检查企业连接与席位授权，不满足则记录跳过并上报；满足则按群 Routine 方式在本地项目群执行，主机器人消息由 `ProjectChatBridge` 出站转发（需确认桥接对非 `@` 触发的主机器人消息同样转发，不满足时在本任务补齐）。
5. 执行结束上报 `POST .../runs`（状态、下次运行时间）。
6. 编辑/启停/删除：先改本地 Routine，再同步 Hub；Hub 同步失败时保留本地修改并在侧边栏标记“未同步”，下次刷新自动重试。

登记自愈（`sync_project_schedules`，在列表查询与席位授权成功后执行）：

- 席位恢复 `AUTHORIZED` 后，本地项目 Routine 若在 Hub 上为 `paused` 或缺失，重新 `PUT` 登记；席位 ID 变化（移除后重新加入）时同步更新 `trigger_config.seatId`。
- 主机器人更换后，把本人项目 Routine 的 `bot_id` / `executor_bot_id` 与项目群成员改到新的主机器人并重新登记；上报主机器人变更时、以及每次向 Hub 登记前执行同样的改绑，不跨所有者迁移。
- 运行上报收到 404 时先重新登记，再重试一次。
- Hub 仅有一个 `cronExpression` 展示字段，多条 cron 表达式用 `"; "` 连接。
- 交付物存入知识库透传 Hub 的 200（已存在）/ 201（新建）。

#### 2.3.3 知识库

1. 列表：代理 Hub `GET .../knowledge`，透传 `canDelete` 与存储状态。
2. 上传：桌面端以原始请求体 + `x-botseat-file-name` 头上传到本地代理，服务端流式转发 Hub（不落盘）。
3. 预览/下载：本地代理 `GET .../knowledge/{itemId}/content`，桌面端复用现有附件预览组件（以 URL 或 Blob 形式）。
4. 机器人工具：`ProjectSpaceReadKnowledge` 以实例令牌 + 席位调用 Hub `mode=text`；`saveToWorkspace` 时以 `mode=binary` 下载到机器人工作区 `project-knowledge/{projectId}/{fileName}`（文件名清洗）。

## 3. 组件和接口

### 3.1 核心组件

- `ProjectInspector`：标题栏（返回/标题/设置/关闭），成员区，`SegmentedControl`（`schedules` | `knowledge`），编辑器模式（`summary` | `schedule`）。
- `ProjectMembersSection`、`ProjectSchedulesPanel`、`ProjectScheduleEditor`、`ProjectKnowledgePanel`。
- `ProjectScheduleService`（Rust）。

### 3.2 数据结构

- 不新增本地表；项目 Routine 使用既有 `routines`，在 `trigger_config` 中保存 `{"projectId","seatId","hubSynced":bool}`。如需索引，新增迁移为 `trigger_config->>'projectId'` 建部分索引。

### 3.3 接口契约

本地代理（桌面端调用，需企业会话）：

| 方法 | 路径 |
| --- | --- |
| GET | `/api/enterprise/projects/{id}/seats`（扩展返回在线状态、头像） |
| GET / POST | `/api/enterprise/projects/{id}/knowledge` |
| GET / DELETE | `/api/enterprise/projects/{id}/knowledge/{item_id}`（GET 为内容，`?mode=`） |
| POST | `/api/enterprise/projects/{id}/deliveries/{delivery_id}/knowledge` |
| GET / POST | `/api/enterprise/projects/{id}/schedules` |
| PATCH / DELETE | `/api/enterprise/projects/{id}/schedules/{routine_id}` |
| POST | `/api/enterprise/projects/{id}/schedules/{routine_id}/toggle`、`/test-run` |
| GET | `/api/enterprise/projects/{id}/schedules/{routine_id}`（本人：本地详情 + 执行记录；他人：Hub 摘要） |

工具契约（`tool_contracts.json`，Tier 3）：

- `ProjectSpaceListKnowledge { projectId?: string, query?: string, limit?: integer(1..50) }`
- `ProjectSpaceReadKnowledge { projectId?: string, itemId: string, saveToWorkspace?: boolean }`

## 4. 数据与状态模型

### 4.1 数据关系

项目 Routine ↔ Hub `project_schedules` 通过 `routine_ref = routines.id` 一一对应。

### 4.2 状态流转

本地 `enabled` 与 Hub `enabled/disabled` 同步；Hub 置 `paused` 时本地不改 `enabled`，只在执行前检查授权。

## 5. 错误处理

### 5.1 错误类型

透传 Hub Spec 015 §5.1 错误码；本地新增 `project_seat_not_found`、`project_channel_not_linked`。

### 5.2 错误响应格式

沿用本仓库企业代理统一错误结构。

### 5.3 处理策略

企业断连：知识库与定时任务列表显示断连提示，不回退个人空间（Fail-Closed）。

## 6. 正确性属性

### 6.1 属性 1：只为本人主机器人创建定时任务

创建接口忽略任何客户端传入的 `botId`，始终使用本实例席位的主机器人。

### 6.2 属性 2：未授权不执行

项目 Routine 执行前必须确认席位 `AUTHORIZED` 且企业连接正常。

### 6.3 属性 3：工具契约单一真源

两个新工具只在 `tool_contracts.json` 定义，不在别处手写 Schema，且不改变顶层 `tools` 前缀。

## 7. 测试策略

### 7.1 单元测试

- 工具参数解析、文件名清洗、`trigger_config` 读写。

### 7.2 集成测试

- `botseat-server` PG17：项目 Routine 创建/登记失败回滚/授权跳过/运行上报（Hub 用本地 mock HTTP）。
- 工具 Parity 与跨轮前缀稳定性回归。
- 桌面端 Vitest：胶囊打开侧边栏、成员区、定时任务列表（本人可编辑/他人只读）、知识库上传/删除权限、未配置存储空状态、交付卡片存入知识库、`spec005-4-tool-catalog` 目录完整。

### 7.3 端到端测试

见 Hub Spec 015 `design.md` §7.3。

### 7.4 验证映射

| 需求 | 设计 | 验证 |
| --- | --- | --- |
| 需求 1 | §2.3.1 | Vitest |
| 需求 2 | §3.1 | Vitest |
| 需求 3 | §2.3.2 | PG17 + Vitest + 端到端 |
| 需求 4 | §2.3.3 | Vitest + 端到端 |
| 需求 5 | §3.3 工具契约 | Parity/前缀回归 + 端到端 |
| 需求 6 | §7 | 全部 |

## 8. 风险与待确认项

### 8.1 风险

- 群 Routine 当前的执行与投递路径需确认能指定执行机器人为主机器人且输出进入本地项目群并被桥接出站。
- 协议 crate 变更需推送 `feat/project-space-protocol` 后 Hub 才能升级 `rev`（需用户授权）。

### 8.2 待确认项

- 无（权限与范围已由用户确认）。
