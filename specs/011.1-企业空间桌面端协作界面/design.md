# 设计文档 - 企业空间桌面端协作界面

状态：IN_PROGRESS

## 1. 概述

### 1.1 目标

- 在企业空间为员工提供完整的跨员工协作、模板、企业技能和交接状态界面；个人空间零入口零请求。
- 界面严格按 BotSeat Server 当前真实接口形状实现（含响应字段为 `snake_case` 的记录），不兼容已废弃的旧 Hub 字段形态。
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
- 委派、交付、转派的输入控件只对应白名单字段。单框交付仅提交摘要、核验标记和空的证据及缺口列表。保留历史交付中授权证据、缺口和核验信息的只读展示。前端不做额外安全判定，服务端 `400 outbound_privacy_violation` 原样展示。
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
- 新建委派：`NewDelegationDialog`（目录选人 → 填写说明 → 提交）。`idempotencyKey` 在对话框打开时生成一次，重复点击不会重复创建。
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

## 对话委派

- C1 仅企业主机器人本人私聊的前台运行可发现和调用三级工具。目录和收发件查询结果为不可信数据，模型只准备结构化草案。
- C2 草案保存在实例私聊消息，限定发起人、企业、机器人、所有权代次和有效期。客户端按消息标识确认，可按 C10 附上本人编辑的文案。服务端保留旧版放弃接口。服务端检查原始草案、委派版本和操作权限，复用员工接口。新草案替代旧草案，确认后不可重放。
- C3 入站通知不触发机器人执行。以已有委派状态为准，跟踪面板和聊天卡片共用记录。用组件测试、工具隔离与临时 PG17 测试验证，另记真实联调结果。
- C4 员工实例分页读取 Hub 目录，仅返回本人可委派的其他员工。桌面端在选择器打开期间按需加载并在本地匹配拼音，输入片段不发往 Hub。搜索框和滚动结果分区，目录、选择区和确认卡按“部门 / 职务”展示已有字段，缺少字段时不推断员工归属。企业工作进程每 10 秒检查本人的活跃机器人是否持有有效执行租约，仅上报工作标志。Hub 按有效实例绑定、托管实例运行状态及 35 秒有效期返回 `instanceStatus`，与同事设置的可用性分开。目录和选择器仅在打开期间每 15 秒刷新，状态不写入草稿和确认卡。草稿仅保留所选员工，编辑或移除姓名后清除关联。私聊消息的 `delegationRecipientId` 随重试保留。实例以本轮原始用户消息为准校验接收人，拒绝替换 ID，按当前目录复核并生成确认卡。
- C5 选择器并行读取实例的同事目录及双向委派，按本地委派 ID 处理，排除终态、暂停及未知状态。按更新时间倒序展示标题、方向、对方和状态。选中仅移除当前检索片段，私聊草稿和附件不带入共享内容。复用委派卡片，接收方接受后可用同一文本框回复进展或交付，发起方可按原版本验收或请求返工。其他跟进可将对应 ID 放入主机器人私聊草稿，仍需本人发送。新建委派按说明首行生成至多 48 个 Unicode 码点的标题，保留完整说明，不新增资源授权。
- C6 以员工 ID 关联对话动态和当前企业可见目录，按会话一次读取，切换时取消未完成请求；确认草案保留当时的接收人快照。目录不提供照片，使用用户头像组件显示姓名首字和稳定配色。界面保留完整标识提示，未知同事显示短标识。卡片使用主题色、低对比度边框和可换行的范围标签。
- C7 输入框使用已有 ProseMirror 的行内节点显示同事和委派，保留纯文本草稿与发送协议。光标偏移以原文本计算。同事标签只来自明确选人，发送时核对草稿绑定。中英文跟进提示按原始 ID 匹配当前实例委派，普通文本中的 ID 不转换；切换会话清空编辑历史。
- C8 用户气泡与输入框复用同一引用解析器和标签。接收人按消息元数据或发送队列中的用户 ID 解析并核对正文，委派按当前会话中的引用批量获取。只替换 Markdown 普通文本片段，保留原始正文、复制和发送协议。
- C9 卡片头部合并动作、标题和状态，正文不另设面板，权限与操作按宽度换行。确认或放弃后仅在头部显示结果，移除操作栏。
- C10 草案编辑仅在卡片本地进行。本人签名确认时可附带 edits.title 和 edits.text，实例按原动作限制字段，在同一事务锁定有效草案、复核文本与隐私规则并记录确认版本。禁止更改接收人、动作和项目。校验失败不消耗草案，旧版实例拒绝修改时不得自动改发原文。
- C11 待确认时将已有范围和确认操作放在同一可换行区域。对比标题和正文，手动改回或恢复原样后隐藏恢复按钮。保持服务端有效期和授权限制不变。
- C12 发起人工委派的卡片和新建对话框均移除转派层数。实例创建时以 u32::MAX 表示不限次数，沿用 Hub 的饱和计数协议。旧版未发出的草案在首次发送前适配，已发出的链继续按原有上限校验。保留已处理人去重、项目与资源边界，项目机器人授权不变。卡片不展示协议占位值，已有委派的有限上限仍可核对。allowedResources 是范围标签，不直接授予访问权。

对应[需求](requirements.md#对话委派补充2026-年-12-月-31-日)和[任务](tasks.md#对话委派) C1–C12。
