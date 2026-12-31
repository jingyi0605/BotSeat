# 需求文档 - 项目空间侧边栏（实例侧）

状态：Draft

## 简介

项目群对话样式已与常规群聊统一，但点击顶部胶囊还不能像常规群聊那样打开右侧侧边栏。本 Spec 在员工实例（`botseat-server`、`botseat-worker`、`botseat-core`）与桌面端（`apps/desktop`）实现项目侧边栏：群成员、绑定主机器人的定时任务、项目知识库，以及主机器人读取项目知识库的工具。

Hub 侧能力（项目存储、对象存储驱动、知识库与定时任务登记接口）见 Hub 仓库 Spec 015「项目空间侧边栏：成员、定时任务与项目知识库」。本仓库只通过 `botseat-hub-protocol` 与 HTTP/JSON 契约对接 Hub，不引用 Hub 任何源码。

## 术语表

- **System**：员工实例（`botseat-server` + `botseat-worker`）与桌面端
- **项目侧边栏**：项目群右侧检查器，与常规群聊 `BotInspector` 同构。
- **项目定时任务**：本地 `routines` 记录，`channel_id` 为本地项目群频道、执行机器人为本实例主机器人，并向 Hub 登记摘要。
- **项目知识库**：Hub 管理、存放在项目指定存储中的共享文件。

## 范围说明

### In Scope

- `botseat-hub-protocol` 新增知识库、定时任务 DTO、路径常量与 `project.knowledge_changed` / `project.schedule_changed` 事件。
- 本地代理接口：成员视图、知识库（列表/上传/下载/文本读取/删除/交付物存入）、定时任务（列表/创建/编辑/启停/试运行/删除/运行记录）。
- 项目定时任务在本地 Routine 引擎中执行，结果经项目群桥接发到 Hub，并上报运行状态。
- 新增 Tier 3 工具 `ProjectSpaceListKnowledge`、`ProjectSpaceReadKnowledge`（机器人只读）。
- 桌面端：点击胶囊打开项目侧边栏；成员区；“定时任务 / 知识库”两个页签；交付卡片“存入知识库”。

### Out of Scope

- Hub 侧接口与存储驱动（Hub Spec 015）。
- 机器人写入知识库、知识库全文/向量检索。
- 为其他成员的机器人创建或修改定时任务。

## 需求

### 需求 1：点击胶囊打开项目侧边栏

**用户故事：** 作为项目成员，我希望点击项目群顶部胶囊打开和常规群聊一样的右侧侧边栏，以便查看项目成员、定时任务与知识库。

#### 验收标准

1. WHEN 用户点击项目群顶部胶囊 THEN System SHALL 打开右侧侧边栏，打开/关闭动画、停靠/浮动、宽度与常规群聊一致，胶囊在侧边栏打开时隐藏（与 `chat-bot-pill` 行为一致）。
2. WHEN 侧边栏打开 THEN System SHALL 顶部显示项目头像、项目名与“项目群”标识，标题栏右侧提供“管理项目与授权”（设置图标）与关闭按钮。
3. WHEN 切换到其他会话或项目 THEN System SHALL 侧边栏内容切换到新目标或关闭，行为与常规群聊一致。
4. WHEN 项目群顶部 THEN System SHALL 不再显示单独的右侧操作胶囊（刷新与管理入口移入侧边栏标题栏）。

### 需求 2：群成员区

**用户故事：** 作为项目成员，我希望在侧边栏看到项目内所有主机器人与人，以便知道可以 `@` 谁。

#### 验收标准

1. WHEN 侧边栏打开 THEN System SHALL 以与 `GroupMembersSection` 一致的样式列出席位主机器人（头像、名称、`@` 句柄、所有者、授权状态、在线状态）与非访客人类参与者（姓名、项目角色）。
2. WHEN 点击本人的主机器人 THEN System SHALL 跳转到该机器人的私聊；点击他人机器人或人员 THEN System SHALL 在输入框插入对应 `@` 提及。
3. WHEN 本人席位未授权 THEN System SHALL 在成员区显示“待授权”并提供“去授权”入口。

### 需求 3：项目定时任务

**用户故事：** 作为项目成员，我希望为自己的主机器人创建项目定时任务，并看到所有成员机器人的定时任务。

#### 验收标准

1. WHEN 打开“定时任务”页签 THEN System SHALL 列出项目全部定时任务（来自 Hub），每项显示名称、绑定机器人与所有者、调度描述、启用状态、下次运行与最近运行状态；本人的排在前面。
2. WHEN 用户新建定时任务 THEN System SHALL 只允许绑定本人在该项目的主机器人席位，使用与常规群聊相同的定时任务编辑器（名称、提示、cron/间隔、时区），保存后创建本地 Routine 并向 Hub 登记。
3. WHEN 用户编辑、启停、试运行或删除本人的定时任务 THEN System SHALL 更新本地 Routine 并同步 Hub；他人的定时任务只读（可查看详情，不显示编辑操作）。
4. WHEN 定时任务触发且席位已授权、企业未暂停 THEN System SHALL 由主机器人在本地项目群频道执行，产出消息经项目群桥接以 `PRIMARY_BOT` 身份发到 Hub 项目群，并上报 `succeeded/failed`。
5. WHEN 触发时席位未授权或企业连接暂停 THEN System SHALL 跳过执行并上报 `skipped_unauthorized` / `skipped_paused`，不回退到个人空间执行。
6. WHEN 收到 `project.schedule_changed` 事件 THEN System SHALL 刷新侧边栏列表。

### 需求 4：项目知识库

**用户故事：** 作为项目成员，我希望在侧边栏上传与浏览项目资料，并把已验收的交付物存入知识库。

#### 验收标准

1. WHEN 打开“知识库”页签 THEN System SHALL 以与“资料库”一致的紧凑样式列出文件（图标、名称、大小、上传者、时间），支持关键字过滤与“加载更多”。
2. WHEN 项目未配置存储 THEN System SHALL 显示“管理员尚未为该项目配置知识库存储”的空状态，隐藏上传。
3. WHEN 用户点击上传或拖入文件 THEN System SHALL 通过本地代理流式上传到 Hub，显示进度与失败原因（超限、存储不可用）。
4. WHEN 用户点击文件 THEN System SHALL 使用现有附件预览打开（不支持的类型提供下载）。
5. WHEN 用户是上传者或项目管理员 THEN System SHALL 显示删除操作，删除前二次确认。
6. WHEN 交付卡片已验收且用户是发起方所有者 THEN System SHALL 在卡片上显示“存入知识库”，成功后提示并在知识库页签出现该文件。
7. WHEN 收到 `project.knowledge_changed` 事件 THEN System SHALL 刷新知识库页签。

### 需求 5：主机器人读取项目知识库

**用户故事：** 作为项目成员，我希望我的主机器人能检索并阅读项目知识库，以便基于共享资料完成项目工作。

#### 验收标准

1. WHEN 主机器人在项目上下文中调用 `ProjectSpaceListKnowledge` THEN System SHALL 返回该项目知识库文件列表（支持 `query` 与 `limit`），`projectId` 可省略并默认当前项目回合的项目。
2. WHEN 调用 `ProjectSpaceReadKnowledge` 且文件为文本类 THEN System SHALL 返回最多 64 KiB 文本与 `truncated` 标记；为非文本或指定 `saveToWorkspace = true` THEN System SHALL 下载到机器人工作区并返回本地路径。
3. WHEN 本实例在该项目无已授权席位 THEN System SHALL 返回明确错误且不访问 Hub 内容。
4. WHEN 新增工具 THEN System SHALL 归入 Tier 3（`FindTools` + `CallTool`），契约只来自 `ToolContractRegistry::global()`，服务端路由、Parity 测试与跨轮前缀稳定性 PG17 回归测试全部通过，桌面端内置工具目录补齐中英文说明。

### 需求 6：验收

**用户故事：** 作为维护者，我希望实例侧与桌面端改动有自动化测试与真实环境验收。

#### 验收标准

1. WHEN 运行 `cargo fmt --check`、`cargo clippy --workspace --all-targets -- -D warnings` 与相关测试 THEN System SHALL 全部通过。
2. WHEN 运行桌面端 `pnpm run typecheck` 与 Vitest THEN System SHALL 新增用例通过，且不新增失败用例。
3. WHEN 进行真实环境验收 THEN System SHALL 在主目录 `local/preview`（复用 8985/5175）+ 开发 Hub + K3s 实例上完成 Hub Spec 015 §7.3 的端到端流程。
