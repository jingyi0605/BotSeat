# 需求文档 - 企业空间桌面端协作界面

状态：IN_PROGRESS

## 简介

[Spec 011](../011-企业空间接入与原Hub兼容/requirements.md) 的服务端已具备跨员工委派、企业频道、自动接单、模板与企业技能、离职交接，但桌面端 `apps/desktop/src/lib/api-client.ts` 从不调用 `/api/enterprise/*`，企业员工在界面上看不到任何协作能力。本 Spec 补齐桌面端的企业协作界面，并用两个真实员工账号在测试 Hub 上完成委派往返、模板实例化和技能安装的验收。

目标用户：已通过地址页“连接到企业”登录企业空间的员工。个人空间用户看不到、也访问不到本 Spec 的任何入口。

## 术语表

- **System**：BotSeat 桌面端（`apps/desktop`）及其调用的 BotSeat Server `/api/enterprise/*` 公开路由。
- **企业空间**：`SpaceContext.spaceType = "enterprise"`（或会话 `spaceKind = "enterprise"`）的工作区。
- **委派（Delegation）**：一位员工把 Outcome 子任务交给另一位员工，状态机见 Spec 011 设计 §4.2.1。
- **发送方 / 接收方**：委派的 `sender_user_id` / `recipient_user_id`；转派时当前接收方成为新委派的发送方。
- **出站白名单**：服务端 `OutboundCollabSanitizer` 与 `TemplateSanitizer` 允许离开本机的字段集合；违规返回 `400 outbound_privacy_violation` 或阻断项。
- **接收人（交接）**：离职交接中拿到机器人的目标所有者。

## 范围说明

### In Scope

- 企业空间专属入口“企业协作”（账号菜单），含待处理徽标；
- 委派：发起、接收、接受/收窄接受/拒绝、撤销、进度、交付、验收/打回、转派、来源链展示；
- 同事目录、企业频道（同步与发消息）、自动接单规则；
- 模板中心：浏览、预检、实例化为机器人/工作流 Outcome、来源与重授权；
- 模板提交：导出预览、白名单门禁、提交、我的提交、知识文件上传/下载；
- 企业技能：浏览、安装（工作区或指定机器人）、卸载、同步策略；
- 接收人的交接状态与最小交接清单续接；
- 服务端补两个小接口：模板预检、接收方交接状态；
- 中英文词条、自动化测试、真实 Hub 双账号验收。

### Out of Scope

- 企业插件中心界面（`FP-082`，沿用 Spec 010.1/011，不改 `PluginsView`）；
- 企业模型治理与 Token 用量（`FP-078`，已完成）；
- Hub 管理后台、模板审核后台、离职交接的发起与审批（由 Hub 负责）；
- 新增数据库表、改企业策略、改 Hub 协议；
- 移动端（Flutter）企业协作界面。

## 需求

### 需求 1：空间门禁与入口

**用户故事：** 作为企业员工，我希望在企业空间里有一个“企业协作”入口，而个人空间里完全看不到它，以免混淆两个空间。

#### 验收标准

1. WHEN 当前空间不是企业空间 THEN System SHALL 不渲染入口、不挂载面板、不发起任何 `/api/enterprise/*` 请求。
2. WHEN 当前空间是企业空间 THEN System SHALL 在账号菜单显示“企业协作”，并在存在待处理入站委派时显示数量徽标。
3. WHEN 企业连接暂停（`enterprisePaused`） THEN System SHALL 禁用所有写操作并显示暂停提示，且不自动改走个人服务器。
4. WHEN 服务端返回 `403 enterprise_collab_disabled` / `enterprise_templates_disabled` / `enterprise_skills_disabled` THEN System SHALL 显示“当前空间不支持”的说明而非通用错误。
5. WHEN 接口返回 Hub 不可达（`5xx`/`network_unreachable`） THEN System SHALL 显示可重试的错误条，且保留已加载的数据。

### 需求 2：跨员工委派

**用户故事：** 作为员工，我希望向同事发出委派、接收并处理同事的委派、交付并验收，完整走完一次往返。

#### 验收标准

1. WHEN 员工选择可委派的同事并填写一段工作说明（标题自动生成，风险等级和转派上限可选） THEN System SHALL 调用 `POST /api/enterprise/collab/delegations` 并在“我发出的”列表出现 `pending_acceptance` 条目。
2. WHEN 目录条目为访客 THEN System SHALL 禁用“委派”并说明原因（`delegatable = false`）。
3. WHEN 接收方查看 `pending_acceptance` 入站委派 THEN System SHALL 提供“接受 / 收窄后接受 / 拒绝”，收窄需填项目与允许资源，拒绝可附原因，接受可选择执行机器人（仅限本人机器人）。
4. WHEN 发送方查看自己 `pending_acceptance` 的委派 THEN System SHALL 提供“撤销”（`decision = cancel`）。
5. WHEN 接收方处于 `accepted` / `in_progress` / `rework_requested` THEN System SHALL 提供“汇报进度”和“提交交付”（各填写一段内容，交付时可选额外核验）与“转派”。
6. WHEN 员工提交的进度/交付/转派说明被服务端判定违规（`400 outbound_privacy_violation`） THEN System SHALL 原样展示违规字段与原因，且不改变本地委派状态。
7. WHEN 发送方查看 `delivered` 委派 THEN System SHALL 展示交付摘要、证据与缺口，并提供“验收通过 / 打回返工”；请求 SHALL 携带 `expectedAcceptanceLockVersion`；返回 `409 delegation_late_receipt_rejected` 时 SHALL 提示“版本已过期”并自动刷新。
8. WHEN 转派 THEN System SHALL 仅允许在原始范围内收窄（项目锁定、资源子集、深度不超限），并展示 `originChain`（原始发起人、跳数、已处理人）；环路、超深、越界由服务端拒绝并如实展示原因。
9. WHEN 委派处于 `paused_policy` / `revoked_aborted` / 终态 THEN System SHALL 只读展示状态与原因，不显示写操作。
10. WHEN 收到 `enterprise.delegation.*` 事件或重连 THEN System SHALL 刷新委派列表与徽标。

### 需求 3：同事目录与企业频道

**用户故事：** 作为员工，我希望搜索同事并在企业频道里交流，同时不暴露任何同事的机器人。

#### 验收标准

1. WHEN 员工搜索目录 THEN System SHALL 调用 `GET /api/enterprise/collab/directory?q=` 并展示姓名、成员类型、可委派状态；SHALL NOT 展示或提供任何远端 `botId`、机器人链接或“直接控制机器人”入口。
2. WHEN 员工打开企业频道 THEN System SHALL 列出 Hub 频道、成员角色与权限，进入后按 `afterSequence` 增量同步并展示消息。
3. WHEN 员工发送频道消息 THEN System SHALL 调用频道消息接口，成功后追加到列表；内容为空时禁用发送；`outbound_privacy_violation` 如实展示。
4. WHEN 频道权限为只读或已撤销 THEN System SHALL 禁用发送并说明原因。

### 需求 4：自动接单规则

**用户故事：** 作为员工，我希望为可信同事的低风险委派配置自动接单，减少打扰。

#### 验收标准

1. WHEN 员工新建/编辑规则（名称、允许发送人、允许项目、执行机器人、启用、过期时间） THEN System SHALL 调用规则接口，风险上限固定显示为“低”，不提供其他选项。
2. WHEN Hub 策略禁止自动接单（`403 enterprise_auto_accept_disabled`） THEN System SHALL 展示策略说明并保留表单内容。
3. WHEN 员工启用/停用或删除规则 THEN System SHALL 调用对应接口并刷新；列表展示命中次数与最近命中时间。

### 需求 5：模板中心（浏览、预检、实例化）

**用户故事：** 作为员工，我希望浏览企业分发的角色模板与工作流模板，先预检再实例化。

#### 验收标准

1. WHEN 员工打开模板中心 THEN System SHALL 展示 Hub 模板目录（名称、类型、版本、摘要），可按类型筛选与搜索，并展示本人的创建/提交权限。
2. WHEN 员工选择角色模板“创建机器人” THEN System SHALL 先预检（Hub 实例化检查），通过后调用 `import-bot` 创建**属于本人**的独立机器人，并展示来源记录；未通过时展示 Hub 给出的原因。
3. WHEN 员工选择工作流模板 THEN System SHALL 要求显式重授权（勾选确认、项目、执行环境、角色槽映射、授权插件），预检通过后调用 `instantiate-outcome`；任一项缺失时禁用提交；`409 template_reauth_required` 如实展示。
4. WHEN 员工查看来源记录 THEN System SHALL 列出已实例化实体的模板、版本、策略状态，并对因策略暂停的实体提供“重新授权”。
5. WHEN 创建机器人时选择知识文件 THEN System SHALL 以相对挂载路径传入，路径含 `..`/绝对路径时前端先行拦截并提示。

### 需求 6：模板提交、白名单门禁与知识文件

**用户故事：** 作为员工，我希望把自己的角色/工作流整理成模板提交审核，系统先帮我剔除隐私并拦截不合规内容。

#### 验收标准

1. WHEN 员工选择类型并编辑模板内容 THEN System SHALL 调用 `export-preview`，展示被自动剥离的字段、阻断项（路径、规则、原因）与规范化摘要 `digest`。
2. WHEN 预览存在阻断项（含 `unauthorized_plugin` 白名单违规、密钥、本地路径、私网地址、敏感词、工作流环） THEN System SHALL 禁用“提交审核”并逐条列出；仅当 `clean = true` 且预览对应当前内容时才可提交。
3. WHEN 内容在预览后被修改 THEN System SHALL 使旧预览失效并要求重新预览。
4. WHEN 提交成功 THEN System SHALL 展示提交编号与摘要，并可在“我的提交”看到其状态；列表为空时展示空态。
5. WHEN 员工上传知识文件 THEN System SHALL 以 multipart 上传并展示 Hub 返回的文件编号与本地 SHA-256；下载时 SHALL 校验响应 `x-botseat-content-sha256`，不一致（`409 knowledge_file_sha256_mismatch`）时拒绝保存。
6. WHEN 预览内容可由本人机器人生成 THEN System SHALL 提供“从我的机器人填充”，只带名称、标题、说明、指令，不带模型、凭据、私聊或记忆。

### 需求 7：企业技能

**用户故事：** 作为员工，我希望安装 Hub 分发的企业技能，并在不需要时卸载。

#### 验收标准

1. WHEN 员工打开企业技能 THEN System SHALL 展示 Hub 技能目录与本人已安装清单，已安装项显示版本、安装位置（工作区/机器人）与策略状态。
2. WHEN 员工安装技能 THEN System SHALL 允许选择“工作区”或本人某个机器人，调用 `install` 并展示结果；`403 enterprise_skill_not_authorized`、`409 enterprise_skill_sha256_mismatch` 如实展示。
3. WHEN 员工卸载技能 THEN System SHALL 二次确认后调用 `DELETE .../install` 并刷新。
4. WHEN 员工点击“同步策略” THEN System SHALL 调用 `sync-policy` 并展示被暂停/恢复的数量。

### 需求 8：接收人的交接状态

**用户故事：** 作为接手同事机器人的员工，我希望知道交接走到了哪一步、机器人什么时候可以用。

#### 验收标准

1. WHEN 员工打开“交接状态” THEN System SHALL 调用新接口列出以本人为目标所有者的交接：机器人名、来源员工、阶段（待激活 `staged` / 已生效 `activated` / 已取消 `cancelled` / 已回滚 `rolled_back`）、纪元与时间。
2. WHEN 交接处于待激活 THEN System SHALL 明确说明“机器人尚不可用，等待 Hub 确认”，且不提供使用入口；生效后 SHALL 说明“已归你独占”并提供打开该机器人私聊的入口。
3. WHEN 员工持有前任留下的最小交接清单引用 THEN System SHALL 允许输入 `outcomeRef` 续接（`resume`）并展示清单摘要、证据、缺口与待核验项。
4. WHEN 没有任何交接 THEN System SHALL 展示空态，不显示错误。
5. 接口 SHALL 仅返回目标所有者为当前用户的记录，且不含前任私聊、记忆、凭据。

### 需求 9：隐私与双仓边界

**用户故事：** 作为企业与产品维护者，我希望界面不成为泄露通道，并保持 BotSeat 与 Hub 的仓库边界。

#### 验收标准

1. System SHALL 只调用 BotSeat Server 的 `/api/enterprise/*`（及已有 `/api/v0/*`）路由，不得出现 Hub 地址、Hub 私有路径或签名逻辑。
2. System SHALL NOT 在界面或请求中携带模型、预算、凭据、私聊、记忆、本地路径；前端不复制脱敏规则，只展示服务端 `export-preview` 的阻断项与 `outbound_privacy_violation` 的拒绝原因，最终拦截以服务端脱敏器为准；“从我的机器人填充”仅复制名称、标题、说明、指令。
3. 仓库提交 SHALL NOT 包含 Hub 私有源码、类型包或混合打包内容。
4. 企业空间界面 SHALL NOT 出现任何模型设置入口（`FP-078` 不回退）。

### 需求 10：真实验收

**用户故事：** 作为交付负责人，我希望用真实测试 Hub 和两个员工账号验证，而不是只看单元测试。

#### 验收标准

1. 在真实测试 Hub 上，员工 A 与员工 B 完成一次完整委派往返：A 发出 → B 接受 → B 汇报进度 → B 交付 → A 验收（含一次打回返工更佳）。
2. 员工实例化一个 Hub 模板（角色模板创建机器人，或工作流模板重授权实例化）并验证来源记录。
3. 员工安装一个企业技能并验证机器人可见该技能，再卸载。
4. 未取得真实 Hub 环境的项 SHALL 标 `BLOCKED` 并写明原因，不得以 Mock 结果冒充真实通过。
5. 每个 Spec 任务完成后由独立 Agent 复核，最多 2 轮。

## 非功能需求

### NFR 1：词条与可访问性
中英文词条键 100% 对称；所有按钮有可读标签；状态不只靠颜色表达；键盘可操作。

### NFR 2：不引入新依赖与新门禁
不新增 npm/crate 依赖；不新增安全门禁，仅使用 Spec 011 已有边界。

### NFR 3：质量门禁
`cargo fmt --check`、`cargo clippy --workspace --all-targets -- -D warnings`、前端 `tsc` 与 `vitest`、PG17 测试（`scripts/test-db.sh`）全部通过。

## 成功定义

- 个人空间零入口、零请求；企业空间可完成需求 2～8 的全部操作；
- 两个真实员工账号在测试 Hub 上完成委派往返、模板实例化与技能安装并留有记录；
- 未验证项在 `docs/acceptance-result.md` 如实列出。

## 对话委派补充（2026 年 12 月 31 日）

- C1 员工在本人企业主机器人私聊中通过自然语言查询同事、查询收发件、准备委派，遇到同名或意图不清时先澄清。桌面端保留原列表及表单作为备用入口。
- C2 对话中支持发出、撤回、接受、缩小范围接受、拒绝、转派、进度、交付、验收和返工。员工确认准确的接收人、动作、内容和范围后才能执行。仅在原企业和原主机器人授权有效时允许，禁止把私聊原文作为隐式附加内容。
- C3 收件及状态变化通知本人主机器人私聊，审批后共用原委派记录和权限检查，不重复提交。真实联调与组件回归分开记录。
- C4 在企业主机器人私聊中输入 `#` 直接选择企业同事，支持姓名、全拼和首字母。选择器使用不透明背景，搜索框固定在结果列表上方，列表展示部门和职务，仅在同名且岗位信息相同时用短账号标识区分。选择器与同事目录在姓名后以圆点展示该员工负责的机器人实例状态（在线、工作中、离线），不影响委派资格。每次只选一名接收人，发起或转派仍需本人确认。
- C5 在同事上方按更新时间展示本人收到和发出的未结束委派，支持搜索标题和对方姓名。选中后查看当前状态并按权限接受、回复进展、交付、验收、请求返工或继续私聊。选择本身不提交内容。新建委派、汇报进展、交付各只需填写一段内容。
- C6 对话委派卡片分区显示状态、标题、往来同事、正文、权限和操作。选人列表和已选同事以带头像的标签区分姓名与岗位，支持移除。目录不可用时仍可阅读委派。
- C7 企业主机器人私聊中，选择同事后在输入光标处显示带头像的行内标签，输入框顶部不再另占一行。选择委派并在对话中处理时，以标题和状态显示委派引用。删除标签不影响两侧内容。
- C8 企业主机器人私聊中，用户气泡从发送中到历史记录均在原文位置展示同事头像标签和委派标题、状态。气泡标签只读，普通井号文本不匹配同事。
- C9 对话中的委派卡片采用紧凑布局，保留完整正文、接收人、已有范围和确认操作。
- C10 待确认草案支持直接编辑将要发出的文本，新委派还可修改标题。员工可恢复原文，确认前不提交。确认卡仅在同名同岗需区分时附加账号尾号，未知人员仍保留短标识。
- C11 确认卡不显示有效期提示、放弃草稿或编辑按钮。标题或正文与原草案不同时才显示恢复按钮。
- C12 新委派不显示风险等级、添加资源或最大转派层数选项。已存在的资源标签仅供核对。新发出的员工委派不限制转派次数，仍禁止转回已处理人或扩大范围。已发出的委派保留原有约束。

对应[设计](design.md#对话委派)和[任务](tasks.md#对话委派) C1–C12。
