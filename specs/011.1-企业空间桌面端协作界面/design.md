# 设计文档 - 企业空间桌面端协作界面

状态：IN_PROGRESS

## 1. 概述

### 1.1 目标

- 在企业空间为员工提供完整的跨员工协作、模板、企业技能和交接状态界面；个人空间零入口零请求。
- 界面严格按 BotSeat Server 当前真实接口形状实现（含响应字段为 `snake_case` 的记录），不沿用原版 `OutcomeGo` 的旧 Hub 字段。
- 只补两个必要的服务端小接口，不改表、不改策略。

### 1.2 覆盖需求

- `requirements.md` 需求 1～10，对账条目 `FP-079`、`FP-080`、`FP-081`。

### 1.3 技术约束

- 前端：React 19 + Vite + Tailwind 4、Radix Dialog，沿用设置模态框样式类（`bs-settings-modal`、`bs-settings-rail`、`bs-settings-body`），不新增依赖。
- 后端：Axum；新增接口位于 `crates/botseat-server/src/enterprise/`，数据只读自既有表 `78 bot_handovers`、`07 bots`。
- 认证：沿用桌面端会话 Bearer；企业空间由 Hub 签名上下文换取影子会话，桌面端不接触 Hub。
- 双仓：不引入任何 Hub 私有代码；原版界面仅作交互参考，字段全部以本仓服务端为准。

## 2. 架构

### 2.1 入口与门禁

```
WorkspaceShell（isEnterprise）
  └─ 账号菜单项“企业协作”（仅 isEnterprise 渲染，带待处理徽标）
        └─ EnterpriseCenterModal（Radix Dialog，沿用 settings 玻璃样式）
              ├─ 左侧导航：委派 / 同事目录 / 企业频道 / 自动接单 / 模板中心 / 提交审核 / 企业技能 / 交接状态
              └─ 右侧面板（按需挂载，未选中的面板不发请求）
```

- 判定：复用 `WorkspaceShell` 中已有的 `isEnterprise`（会话 `spaceKind` 或 `snapshot.spaceContext.spaceType`）。非企业时菜单项与模态框都不渲染（组件级再判一次，防误挂载）。
- 暂停：`enterprisePaused` 时所有写按钮 `disabled`，顶部显示暂停条；读请求仍可发（失败则显示重试）。
- 徽标：`useEnterpriseBadge(api, enabled, refreshSeq)` 拉取 `direction=inbound` 且 `status = pending_acceptance` 的数量；`refreshSeq` 来自 `workspace` store 对 `enterprise.*` 事件与重连的计数（与 `goalEventSeq` 同模式）。
- 演示模式：演示适配器没有 `requestJson`，面板显示“演示模式不提供企业协作”，不抛错。

### 2.2 模块职责

| 模块 | 路径 | 职责 |
| --- | --- | --- |
| 通用请求 | `lib/api-client.ts` | `HttpWorkspaceApi.requestJson` / `requestRaw`（复用鉴权头、401 回调、错误码解析），`WorkspaceApi` 增加可选方法 |
| 企业客户端 | `features/enterprise/client.ts` | 全部 `/api/enterprise/*` 方法、请求体构造、响应规范化（兼容 `snake_case` 与 `camelCase`、`items/members/entries` 等别名） |
| 类型 | `features/enterprise/types.ts` | 规范化后的视图类型（`DelegationView`、`RuleView`、`CatalogItem`、`HandoverView` 等） |
| 错误 | `features/enterprise/shared.tsx`（`errorText`） | 把 `BotSeatApiError.code` 映射为词条（门禁、隐私违规、乐观锁过期、重授权、SHA 不一致等） |
| 词条 | `i18n/enterprise.ts` | `ENT_ZH_CN` / `ENT_EN_US` 与 `entTranslate`，对称性有测试 |
| 外壳 | `EnterpriseCenterModal.tsx` | 模态框、导航、门禁、暂停条 |
| 面板 | `DelegationsPanel.tsx`、`DelegationCard.tsx`、`NewDelegationDialog.tsx`、`DirectoryPanel.tsx`、`ChannelsPanel.tsx`、`AutoAcceptPanel.tsx`、`TemplateCenterPanel.tsx`、`SubmissionPanel.tsx`、`SkillsPanel.tsx`、`HandoverPanel.tsx` | 各业务面板 |
| 共享 | `shared.tsx` | `useLoad`（加载/错误/重试）、`ErrorBar`、状态徽章 |
| 徽标 | `useEnterpriseBadge.ts` | 侧栏待处理计数 |

### 2.3 隐私与边界

- 目录响应由服务端清洗；界面再次只读取 `userId / displayName / memberType / delegatable / title`，**忽略**其它字段，从不渲染 `bot*` 字段。
- 委派/交付/转派的输入控件只对应白名单字段：交付只有 `summaryText`、`authorizedEvidenceRefs[{evidenceId,title,summary,sourceType,contentHash?}]`、`uncoveredGaps[]`、`pendingVerificationItems[]`、`progressMilestone`、`needsVerification`、`evidenceRestricted`；“来源类型”下拉不提供被禁止的类型（`bot_dm`、`private_chat`、`memory_fact`、`credential`、`raw_file`、`local_file` 等）。前端不做额外安全判定，服务端 `400 outbound_privacy_violation` 原样展示。
- 模板提交内容预览一律由服务端 `export-preview` 给出；前端不自行“脱敏”。
- 不提供任何模型选择、预算、凭据输入。

## 3. 面板设计

### 3.1 委派面板（需求 2）

- 视图：分段控件“收到的 / 发出的”，按状态分组：待我处理、进行中、待验收、已结束。
- 卡片：标题、对方、状态徽章、风险等级、创建/更新时间；展开显示说明、范围上限、`originChain`（原始发起人、跳数、已处理人，来自 `origin_scope_ceiling`）、最近进度/交付/验收反馈（来自 `payload`）。
- 操作矩阵（`direction`/`status` → 动作）：

| 方向 | 状态 | 动作 | 接口 |
| --- | --- | --- | --- |
| 收到 | `pending_acceptance` | 接受 / 收窄接受 / 拒绝 | `POST .../{id}/decision`（`accept` / `narrow_accept` / `reject`） |
| 收到 | `accepted`、`in_progress`、`rework_requested` | 汇报进度 | `POST .../{id}/progress`（必须 `summaryText`） |
| 收到 | 同上 | 提交交付 | `POST .../{id}/deliver` |
| 收到 | 同上 | 转派 | `POST .../{id}/forward` |
| 发出 | `pending_acceptance` | 撤销 | `POST .../{id}/decision`（`cancel`） |
| 发出 | `delivered` | 验收通过 / 打回 | `POST .../{id}/acceptance`（带 `expectedAcceptanceLockVersion`） |
| 任意 | `paused_policy`、`revoked_aborted`、终态 | 只读 | — |

- 乐观锁：验收请求携带卡片当前 `acceptance_lock_version`；`409` 时提示并 `reload()`。
- 新建委派：`NewDelegationDialog`（目录选人 → 标题/说明/风险等级/范围上限 → 提交）。`idempotencyKey` 在对话框打开时生成一次，重复点击不会重复创建。
- 执行机器人下拉只来自 `snapshot.bots`（本人机器人）。

### 3.2 目录与频道（需求 3）

- 目录：防抖搜索；条目显示头像字母、名称、成员类型徽章；访客“委派”按钮禁用并带说明；“委派给 TA”打开 `NewDelegationDialog`。
- 频道：`GET channels`（服务端会写入本地绑定）；选中频道调用 `sync`（`GET .../messages`）取增量并追加；发送调用 `POST .../messages`，`clientRequestId` 由前端生成；权限来自 `permissions`（`canPost === false` 或 `revoked` 时禁用发送）。同步游标由服务端 `after_sequence` 维护，前端只在会话内保留已加载消息。

### 3.3 自动接单（需求 4）

- 列表 + 表单（名称、允许发送人多选自目录或手输用户 ID、允许项目逗号分隔、执行机器人、启用、过期时间）；`maxRiskLevel` 固定 `low` 展示为只读徽章。
- 启用/停用以 `PUT` 整体更新实现（服务端要求完整请求体）；删除二次确认。

### 3.4 模板中心（需求 5）

- 目录：`GET templates/catalog`；类型筛选（角色 `bot_role` / 工作流 `outcome_workflow`）与搜索；详情 `GET catalog/{id}`。
- 预检：`POST templates/{id}/preflight`（新增，见 §4.1），返回 `{ allowed, passed, reason, policyVersion }`；预检不产生任何本地实体。
- 实例化：
  - 角色：选择版本、可改名、知识挂载（文件 ID + 相对路径）→ 预检 → `import-bot`；成功展示机器人名、私聊入口、来源记录。
  - 工作流：重授权表单（确认勾选、项目 ID、执行环境 ID、角色槽映射键值、授权插件）→ 预检 → `instantiate-outcome`；缺项禁用提交。
- 来源记录：`GET templates/provenance`；状态非 `active` 的条目提供“重新授权”（`POST .../reauthorize`，需勾选确认）。
- 权限：`GET templates/permissions` 控制“提交审核”入口可见性（缺省视为可用，由服务端最终判定）。

### 3.5 提交审核与知识文件（需求 6）

- 向导三步：①选择类型与来源（空白/从我的机器人填充）→ ②编辑内容（结构化字段 + 高级 JSON）→ ③预检（`export-preview`）与提交（`submissions`）。
- 门禁：提交按钮仅当 `clean === true` 且 `previewedHash === hash(当前内容)`；任何编辑立即使预览失效。阻断项以列表呈现（路径、规则、说明），`unauthorized_plugin` 单独标注为“白名单违规”。
- “我的提交”：`GET submissions/mine`，状态徽章与摘要；空态。
- 知识文件：文件选择 → `POST knowledge-files`（multipart）→ 展示返回编号与 SHA；下载 `GET .../download`，读取 `x-botseat-content-sha256` 与本地重算 SHA 比对后才保存（桌面端走现有保存桥，网页走 `<a download>`）。

### 3.6 企业技能（需求 7）

- `GET skills/catalog` 返回 `{ catalog, installed }`；`installed` 为 `snake_case` 资产记录。
- 安装：`POST skills/{assetId}/install` body `{ botId? }`；卸载 `DELETE`；同步策略 `POST sync-policy`。
- 已安装项展示版本、`bot_id`（映射为机器人名）、`policy_status`；暂停项提示“被 Hub 策略暂停”。

### 3.7 交接状态（需求 8）

- `GET /api/enterprise/handover/incoming`（新增，见 §4.2）。
- 阶段文案：`staged` → “待激活（机器人暂不可用）”；`activated` → “已生效，归你独占”（有私聊入口）；`cancelled` / `rolled_back` → “已取消/已回滚”；其它状态原样显示并带说明。
- 最小交接清单：输入 `outcomeRef` → `POST collab/handover-manifests/{ref}/resume` → 展示 `manifest.summaryText`、证据、缺口、待核验、未结委派编号。

## 4. 服务端补缺

### 4.1 模板预检 `POST /api/enterprise/templates/{id}/preflight`

- 请求：`{ version, kind: "bot_role" | "outcome_workflow", projectId?, executionEnvironmentId?, authorizedPlugins? }`。
- 行为：仅企业空间（个人空间 `403 enterprise_templates_disabled`）；依次调用 Hub `instantiation-check` 与（工作流时）`preflight-check`；**不创建任何本地实体、不写事件**。
- 响应：`{ allowed: bool, passed: bool, reason: string|null, policyVersion: string|null }`；Hub 返回 `allowed=false` 或 `passed=false` 时仍为 `200`，由界面展示原因（与实例化接口的 `403/409` 区分，便于“先预检”）。
- 理由：现有 `import-bot` / `instantiate-outcome` 内部才执行预检，界面无法“先检查再确认”。

### 4.2 接收方交接状态 `GET /api/enterprise/handover/incoming`

- 仅企业空间；返回 `target_owner_user_id = 当前用户` 且 `enterprise_id = 当前企业` 的 `bot_handovers` 记录，按 `updated_at` 倒序，最多 50 条。
- 字段：`handoverId`、`botId`、`botName`（取目标机器人名，机器人不存在时为空）、`status`、`triggerType`、`sourceOwnerUserId`、`sourceEpoch`、`targetEpoch`、`botLifecycle`（`provisioning`/`handover_pending`/`active` 等）、`createdAt`、`updatedAt`。
- 不返回 `bundle_sha256`、前任私聊、记忆、凭据。无新增表、无迁移。
- 仓储：`Spec011HandoverRepo::list_incoming_for_user`。

## 5. 规范化策略

服务端对记录类对象（委派、规则、绑定、资产）直接序列化 Rust 结构体（`snake_case`），对请求体用 `camelCase`。`client.ts` 的规范化函数同时接受两种写法并输出统一的 `camelCase` 视图；Hub 透传类响应（目录、目录项、模板目录、提交、权限）按字段别名容错并忽略未知字段。接口逐项映射与样例见 [docs/api.md](docs/api.md)。

## 6. 验证映射

| 验证目标 | 手段 |
| --- | --- |
| 新增两个接口（门禁、字段、隔离、无副作用） | `tests/blackbox/spec011_1_enterprise_desktop_e2e.rs`，`bash scripts/test-db.sh -p botseat-daemon --test spec011_1_enterprise_desktop_e2e` |
| 既有企业黑盒不回退 | `bash scripts/test-db.sh -p botseat-daemon --test spec011_enterprise_e2e` |
| 客户端规范化、门禁、各面板交互 | `apps/desktop/src/test/enterprise-*.test.tsx`（vitest） |
| 词条对称 | `enterprise-i18n.test.ts` |
| 个人空间零入口零请求 | 组件测试断言 `fetch` 未被调用 |
| 真实往返 | [docs/acceptance-checklist.md](docs/acceptance-checklist.md)，结果写入 `docs/acceptance-result.md` |
