# 需求文档 - 网盘插件宿主 API、权限控制与对话文件选择器

状态：Draft（第 2 版）

## 简介

当前 BotSeat 对话框的回形针按钮仅支持触发本地 `<input type="file">` 上传，用户存储在 NAS（WebDAV、飞牛 fnOS、群晖 Synology、SMB、NFS）或云盘（OneDrive、Google Drive）中的资料必须先手工下载到本机再重新上传；且附件上传到对话后，当前 Worker 仅把附件名称、MIME 与 SHA-256 摘要拼入提示词，尚未打通机器人读取普通聊天附件真实内容的完整链路。

与此同时，现有插件系统虽已有 `webdav-nas` 插件和 `storage` 分类，但存在三个结构性短板：
1. **缺少标准化网盘宿主 API**：不同网盘/NAS 插件没有统一的目录浏览、搜索、缩略图、祖先归属解析、在线文档导出与流式读写契约，前端无法提供统一的文件选择器。
2. **缺少标准化的多选文件浏览器模态框**：用户无法在对话框中直接选择已连接的网盘并浏览、多选文件附加到对话。
3. **机器人文件访问缺少默认拒绝的细粒度权限控制**：现有 `webdav-nas` 一旦连接就会对当前用户的全部机器人暴露工具，缺乏「默认拒绝」基线，也无法在插件中按单个机器人分别控制允许访问、操作权限与目录范围。

本 Spec 旨在一次性规划并**全面交付**「标准化网盘宿主 API + 机器人默认拒绝双层权限治理与插件内独立授权 + 对话框多源上传/多选文件浏览器/聊天附件内容消费 + 7 种内置网盘/NAS 连接器」。

## 术语表

- **System**：BotSeat 全栈系统（`botseat-core`、`botseat-plugins`、`botseat-db`、`botseat-server`、`botseat-worker`、`botseat-host-bridge` 与 `apps/desktop` 桌面/托管 Web 端）。
- **网盘连接（Storage Connection）**：用户在插件中心安装并完成配置/授权的 `plugin_connections` 实例，其对应插件声明了 `storage` 能力；同一网盘插件支持创建多个账号/实例连接。
- **网盘宿主 API（Storage Host API）**：BotSeat 宿主与内置连接器或第三方 HTTP/Stdio MCP 插件之间约定的标准化存储浏览、搜索、缩略图、祖先解析与流式读写契约。
- **共享卷 / 驱动器（Storage Root）**：网盘连接下的顶层命名空间，例如 SMB 共享目录、群晖共享文件夹、飞牛存储空间、OneDrive 驱动器或 Google Drive 的「我的云端硬盘 / 共享云端硬盘」。
- **授权目录范围（Storage Scope）**：结构化范围对象 `{ rootId, folderId?, path?, label? }`，将共享卷/驱动器与其下允许访问的目录严格绑定，避免多卷交叉串权。
- **机器人文件访问授权（Storage Bot Grant）**：存储在 PG17 `plugin_storage_bot_grants` 表中的 `(connection_id, bot_id)` 独立权限记录；无记录等价于**完全拒绝（Default Deny）**。
- **主人手动附加（Owner Manual Attach）**：登录用户本人在对话框中通过文件浏览器模态框挑选网盘文件并附加到某条待发消息的行为。

## 范围说明

### In Scope

- 标准化网盘插件 Manifest 能力声明（`ConnectorStorageDef`）、完整第三方 MCP 宿主 JSON-RPC 协议、宿主工具隔离与统一数据模型（对应 `design.md` §3.2–§3.3、`tasks.md` 阶段 1）。
- 机器人文件访问「默认拒绝」双层门禁（发现层隐藏 + 全入口执行层强制鉴权）、PG17 独立表 `plugin_storage_bot_grants`（使用结构化 `allowed_scopes JSONB`）、`StorageExecutionService` 统一收口与写删审批卡片完整闭环（对应 `design.md` §2.3.2–2.3.4、`tasks.md` 阶段 2、5）。
- 对话框回形针多源菜单、服务端流式导入 `AssetStore`、纯附件无正文消息支持，以及机器人读取已附加聊天文件真实内容的受控工具 `ReadChannelAttachment`（对应 `design.md` §2.3.1、§3.3.3、§3.3.7、`tasks.md` 阶段 4、5）。
- 可复用液态玻璃多选文件浏览器模态框 `RemoteFilePickerModal`（`mode="files"` 与 `mode="folders"` 双模式）以及插件详情页 `ConnectionPanel` 内嵌的 `StorageAccessBlock` 权限配置界面（对应 `design.md` §2.3.1、§2.3.3、`tasks.md` 阶段 5）。
- OAuth 2.1 统一凭据结构与按 `connection_id` 串行自动刷新机制（对应 `design.md` §3.3.8、`tasks.md` 阶段 6）。
- **全面交付 7 种内置网盘/NAS 连接器**：`webdav-nas`（升级 + 飞牛/群晖 WebDAV 快捷引导）、`google-drive`、`onedrive`、`synology-nas`、`fnos-nas`、`smb-nas`、`nfs-nas`（对应 `design.md` §3.4、`tasks.md` 阶段 3、6）。

### Out of Scope

- 不实现网盘在线编辑、在线协同、回收站管理或外链分享管理。
- 不实现自动双向网盘同步引擎。
- 不单列 Google Photos 专用内置连接器（截图中的 Google 相册仅作为多源菜单交互参考；第三方插件实现 `providerKind: "photos"` 宿主契约后可直接接入）。
- 不在本 Spec 中实现 Flutter 移动端（Spec 014）UI，但所有服务端 REST 接口保持平台无关以便移动端直接复用。
- 不在 BotSeat 仓库内包含任何私有 Hub 管理后台代码。

## 需求

### 需求 1：标准化网盘插件宿主 API 与第三方 MCP 协议

**用户故事：** 作为 BotSeat 平台维护者与插件开发者，我希望有一套与具体网盘/NAS 协议解耦的标准化插件宿主 API 与明确的 MCP JSON-RPC 契约，以便内置连接器和第三方 MCP 插件都能用同一套规范接入 OneDrive、Google Drive、飞牛、群晖、WebDAV、SMB、NFS 等存储服务。

> 追踪：`design.md` §2.1–2.2、§3.2.1–3.2.2、§3.3.1–3.3.2 | `tasks.md` 1.1、1.2、1.3

#### 验收标准

1. WHEN 插件在 `plugin.json` 的 `connections[].storage` 中声明 `ConnectorStorageDef` 时 THEN System SHALL 校验必需宿主工具（`listEntriesTool`、`fetchFileTool`）与可选工具（`listRootsTool`、`searchTool`、`thumbnailTool`、`resolveAncestorsTool`、`uploadFileTool`、`mkdirTool`、`moveTool`、`deleteTool`）名称非空且不与其他宿主角色冲突，并限定单个连接器最多声明 1 个 `storage` 能力对象。
2. WHEN 任意内置连接器或第三方 HTTP/Stdio MCP 插件声明 `storage` 能力时 THEN System SHALL 将其返回的目录、共享卷与文件统一映射为标准结构（`StorageRoot`、`StorageEntry`、`StorageListResult`），以不透明唯一 `id` 为操作句柄并附带可选展示 `path`、`sizeBytes`、`mimeType`、`modifiedAt`、`hasThumbnail`、`selectable`、`exportFormats`。
3. WHEN 宿主与外部 MCP 插件通过 `fetchFileTool` / `uploadFileTool` 传输文件内容时 THEN System SHALL 遵循明确的 JSON-RPC 入参/出参/错误契约：下载支持内置 Rust 异步字节流、外部插件返回的短期下载 URL（经 `url_guard` 防 SSRF 校验后由服务端流式拉取）以及小文件（≤ 4 MiB 原始字节）Base64 回退；上传支持受控临时下载令牌 URL 或小文件（≤ 4 MiB）Base64 载体。
4. WHEN 连接器解析路径型网盘相对路径（WebDAV/SMB/NFS/群晖/飞牛）时 THEN System SHALL 使用专用函数 `normalize_storage_relative_path`，仅拒绝路径穿越（`..`）、空字节与控制字符，不得误拦截用户的 `.env`、`node_modules`、`credentials.json` 或含冒号的正常文件名。

### 需求 2：机器人文件访问能力与「默认拒绝」双层门禁

**用户故事：** 作为注重隐私与数据安全的用户，我希望机器人能够通过插件主动帮我查阅或处理网盘中的文件，但前提是系统必须默认拒绝所有机器人访问，且无论走哪条执行路径都严格执行我为每个机器人设定的操作权限与目录范围。

> 追踪：`design.md` §2.3.2、§3.2.3、§3.3.4–3.3.6、§4.1、§6.1–6.3 | `tasks.md` 1.1、2.1、2.2、2.3、2.4、2.5

#### 验收标准

1. WHEN 用户新建、安装或升级任意网盘连接（含既有 `webdav-nas` 与第三方 `storage` MCP 插件）且未配置机器人授权时 THEN System SHALL 对全部机器人默认拒绝：该连接的任何存储工具（含历史 `webdav_*` 工具名）均不得出现在任意机器人的 `visible_plugin_tools`、`catalog_search` 或 `catalog_load` 结果中。
2. WHEN 任意调用方尝试通过以下全部路径调用未授权或越权的网盘工具时——包括 Worker 的全部 5 条执行路径（Bot 对话、子代理、Routine、Outcome 工作项、Native Turn）以及服务端双 HTTP 入口（`POST /api/plugin-connections/{id}/invoke` 与企业 `POST /api/plugins/{plugin_key}/invoke`）——THEN System SHALL 经由统一的 `StorageExecutionService` 强制拒绝并返回 `403 storage_access_denied`（具体原因码置于 `error.details.reasonCode`，如 `bot_not_granted`、`missing_bot_context`、`permission_denied`、`scope_not_allowed`、`ownership_mismatch`、`readonly_context_forbidden`）。
3. WHEN 请求经由 HTTP `/invoke` 或内部工具调用传入 `botId`/`runId` 时 THEN System SHALL 校验权威上下文（有 `runId` 时通过 `get_authoritative_run_context` 核验 `botId`、来源与只读子代理属性；无有效 `botId` 的 Routine/Outcome/匿名调用一律拒绝网盘工具，但不影响非存储类工具）。
4. WHEN 用户向指定机器人授予某网盘连接的权限后 THEN System SHALL 仅向该机器人暴露其授权与连接能力交集所允许的标准化工具（`list` -> `storage_list`/`storage_search`；`read` -> 额外 `storage_read`；`write` -> 额外 `storage_write`/`storage_mkdir`；`delete` -> 额外 `storage_move`/`storage_delete`；覆盖写入 `overwrite=true` 需 `delete` 权限），且多账号发现与直接执行共用同一已授权连接集合。
5. WHEN 授权记录配置了非空 `allowed_scopes` 时 THEN System SHALL 按 `(rootId, folderId/path)` 绑定关系校验目标（以及 `move` 的源与目标）：路径型存储按 `/` 段边界前缀匹配（禁止 `/doc` 误匹配 `/docs`），ID 型存储仅在 `capabilities.scopedDirectoryGrant == true` 时启用目录级授权并通过可信祖先解析校验，无法验证归属时坚持 fail-closed 拒绝；未配置目录限制（`allowed_scopes == []`）时不得产生额外祖先遍历开销。
6. WHEN 子代理执行任务时 THEN System SHALL 继承其 `parent_bot_id` 的网盘授权；若子代理属于只读研究上下文（`research_readonly`），System SHALL 在发现层与执行层双重降级为最多 `list` + `read`，禁止任何写删操作，同时保留现有零工具子代理与 Outcome 规划阶段的既有工具限制。
7. WHEN 主人在对话框通过文件浏览器手动附加网盘文件给某个未获该网盘授权的机器人时 THEN System SHALL 允许该次手动附加成功且机器人可读取本次被附加的聊天资产，但该操作不得修改 `plugin_storage_bot_grants`，该机器人仍无法主动访问网盘中的其他文件。

### 需求 3：插件内按连接 × 按机器人独立权限配置

**用户故事：** 作为用户，我希望在每个网盘插件的连接配置面板中单独勾选允许哪些机器人访问该网盘，并为每个机器人分别设置权限档位、原子权限、写删审批开关以及允许访问的共享卷/目录范围，以便清晰隔离家庭 NAS 与工作云盘的访问边界。

> 追踪：`design.md` §2.3.3、§3.3.5、§4.1 | `tasks.md` 2.1、2.4、5.3、5.4

#### 验收标准

1. WHEN 用户在插件中心打开任意声明了 `storage` 能力的已安装插件详情页时 THEN System SHALL 在每个网盘连接卡片内展示独立的「机器人文件访问权限」配置区（`StorageAccessBlock`），并醒目提示「默认拒绝：未授权机器人无法访问此网盘；您在对话框中手动附加的文件不受此限制」。
2. WHEN 用户配置权限时 THEN System SHALL 列出当前用户拥有的全部活跃机器人，支持为每个机器人选择快捷档位（无权限 / 只读 / 读写 / 完全控制）或展开精细勾选（`list`、`read`、`write`、`delete`，勾选 `read` 自动包含 `list`），并可单独开关「写删操作需主人审批」（默认开启）。
3. WHEN 目标网盘连接声明 `capabilities.scopedDirectoryGrant == true` 时 THEN System SHALL 允许为单个机器人配置 `allowedScopes`（支持点击打开 `RemoteFilePickerModal(mode="folders")` 跨共享卷点选目录，或手动增删路径前缀）；若连接不支持目录归属校验则禁用目录级白名单并给出明确说明。
4. WHEN 用户保存权限配置（`PUT /api/plugin-connections/{id}/storage/bot-access` 全量替换或 `PATCH .../bot-access/{botId}` 单机器人更新）时 THEN System SHALL 在事务内校验每个 `botId` 归属于当前用户且状态为 `active`，将空权限机器人行删除，并即时对后续工具发现与调用生效。
5. WHEN 某机器人或网盘连接被删除时 THEN System SHALL 通过 PG17 外键 `ON DELETE CASCADE` 自动清理关联授权记录；WHEN 用户修改某网盘连接的存储目标地址或切换授权账号主体时 THEN System SHALL 显式清空该连接的既有 `plugin_storage_bot_grants`，防止旧授权跨网盘继承。

### 需求 4：对话框多源附件入口、服务端流式导入与真实附件内容消费

**用户故事：** 作为用户，我希望在对话框点击附件按钮时既能上传本地文件，也能选择已连接的任意网盘/NAS 批量导入文件并发送，而且机器人能够真正读懂我附加的文档与图片内容，而不仅仅是看到文件名。

> 追踪：`design.md` §2.3.1、§3.3.3、§3.3.7、§4.2、§5 | `tasks.md` 4.1、4.2、4.3、4.4、5.1

#### 验收标准

1. WHEN 用户点击对话框回形针按钮时 THEN System SHALL 弹出液态玻璃菜单：首项固定为「上传本地文件」，下方动态展示当前用户全部 `ready` 状态的网盘连接（来自扩展后的 `GET /api/plugins/composer`，展示插件图标、名称与多账号标签 `accountLabel`），底部提供「管理/添加网盘插件…」快捷入口直达插件中心 `category:storage` 视图并在关闭插件中心后自动刷新网盘列表。
2. WHEN 用户在文件浏览器确认附加多个远端文件时 THEN System SHALL 调用 `POST /api/plugin-connections/{id}/storage/import`（入参每项携带 `clientItemId`、`rootId`、`itemId`、`name`、`exportMimeType`），服务端按受控并发（默认 3）流式写入 `AssetStore`，并独立执行聊天业务上限（单批 ≤ 20、普通文件 ≤ 25 MiB、视频 ≤ 200 MiB；已知大小前置拦截，未知大小或在线导出边流边计数超限即中止删临时文件），逐项返回 `{ clientItemId, rootId, itemId, ok, asset, error }`，保留本次选中的显示文件名不受内容去重历史旧名影响。
3. WHEN 远端文件导入完成进入待发送附件栏时 THEN System SHALL 通过重构为可区分联合类型（`local` vs `preuploaded`）的 `DurableSendScheduler` 直接携带 `uploadedAssetSha256` 发送，不向本地 Staging 写入伪造 `stagingId`、不重复调用 `POST /api/v0/assets`，并保留混合附件（本地+网盘）、离线重试、重启恢复、取消清理、附件预览与 `bot_dm` 资料空间自动索引能力。
4. WHEN 用户仅附加有效附件（本地或网盘）而不输入正文文本直接发送时 THEN System SHALL 允许发送并保留空正文落库（服务端校验 `metadata.attachments` 非空且每个 `sha256` 真实存在于 `assets` 表，拒绝空数组或伪造 SHA-256；同时兼容旧客户端文件名占位）。
5. WHEN 用户向机器人发送带附件的消息（不论来自本地上传还是网盘手动附加）时 THEN System SHALL 提供受控内部工具 `ReadChannelAttachment`（经 `/api/internal/tools/call` 执行，严格校验 `assetSha256` 属于当前 `channel_id` 消息附件或该 `bot_id` 的 `library_entries`），支持读取 UTF-8 文本/代码/CSV/Markdown、提取常见文档文本（PDF/DOCX/XLSX）与图片视觉预览，使机器人能基于文件真实内容作答（不支持的二进制格式返回清晰元信息说明）。

### 需求 5：标准多选文件浏览器模态框组件

**用户故事：** 作为用户，我希望在对话框选择某个网盘后弹出一个体验统一、支持多选的文件浏览器模态框，以便快速浏览目录、搜索并跨目录批量挑选文件附加到对话，同时该组件也可在权限设置中复用以点选允许目录。

> 追踪：`design.md` §2.3.1、§3.1、§3.2.2、§4.2、§5.3 | `tasks.md` 5.2、5.4

#### 验收标准

1. WHEN 用户从对话框附件菜单选择任一网盘连接时 THEN System SHALL 打开标准液态玻璃模态框 `RemoteFilePickerModal(mode="files")`，核心支持共享卷/驱动器切换（`multiRoot`）、面包屑导航、返回上级、刷新、目录分页加载与本地/服务端搜索（按 `capabilities.search` 自动切换）。
2. WHEN 用户在模态框内选择文件时 THEN System SHALL 支持复选框多选、双击进入文件夹与跨目录/跨共享卷累计保留已选集合（以 `(connectionId, rootId, itemId)` 唯一标识），并在模态框底部实时展示「已选 N 个文件 · 已知总大小 · 剩余可选名额」与可展开的已选清单（支持逐项移除）；按连接器能力渐进提供 `Shift+Click` 区间选、排序、网格视图与缩略图代理预览。
3. WHEN 条目超过剩余名额或已知大小超过 25 MiB（普通）/ 200 MiB（视频）或 `selectable == false` 时 THEN System SHALL 在列表行内禁用勾选并给出清晰原因；对带 `exportFormats` 的在线文档自动选中默认导出格式并允许下拉切换。
4. WHEN 用户点击「附加 N 个文件」发起导入时 THEN System SHALL 展示导入中状态与可取消按钮，收到批量结果后将成功项直接写入待发附件栏；若存在部分失败项，保留模态框仅列出失败项原因并支持一键重试失败项。
5. WHEN 连接断开、网络超时或上游返回 `storage_auth_expired`（HTTP `424`）时 THEN System SHALL 在模态框内展示明确错误与「重试」或「前往重新授权」按钮，且绝不触发 BotSeat 全局登出。
6. WHEN `RemoteFilePickerModal` 以 `mode="folders"` 打开时 THEN System SHALL 仅允许选择共享卷与文件夹，并输出规范化的 `StorageScope[]`（`{ rootId, folderId?, path?, label }`）供 `StorageAccessBlock` 保存。

### 需求 6：写删审批卡片交互与执行恢复闭环

**用户故事：** 作为已授予某机器人网盘写/删权限的用户，我希望在开启「写删需主人审批」时，能在对话中看到清晰的审批卡片，点击批准或拒绝后立即给出反馈并恢复或中止对应操作，且勾选「不再审批」仅影响该机器人的当前网盘连接。

> 追踪：`design.md` §2.3.4、§3.3.6、§6.3 | `tasks.md` 2.3、5.3、5.4

#### 验收标准

1. WHEN 已获 `write`/`delete` 授权且 `requireWriteApproval == true` 的机器人调用写/删存储工具时 THEN System SHALL 复用 `approval_requests`（写入绑定的 `botId`、`connectionId`、`toolName`、`argsHash`、`callId` 与人类可读操作摘要）在主人与该机器人的 `bot_dm` 频道生成 `plugin-tool-write` 审批卡片并挂起该调用，底层连接器写/删执行次数恒为 0。
2. WHEN 主人在对话中看到 `plugin-tool-write` 卡片时 THEN System SHALL 在前端 `ChatCards.tsx` 清晰渲染目标网盘、操作类型、目标路径/文件名与高风险标记，提供「仅批准本次」「批准且不再审批此机器人对该网盘的写删」「拒绝」三个操作按钮，分别调用 `/api/approvals/{id}/approve` 与 `/api/approvals/{id}/deny`。
3. WHEN 主人点击批准时 THEN System SHALL 先复核该 `(connection_id, bot_id)` 授权未被撤销且仍覆盖目标路径，再原子消费审批记录并执行/恢复对应存储操作；若勾选「不再审批」，仅更新该 `(connection_id, bot_id)` 的 `require_write_approval = false`，绝不写入全局 `ToolPermissionMode::Allow`。
4. WHEN 主人将该 `(connection_id, bot_id)` 的 `require_write_approval` 显式设为 `false` 时 THEN System SHALL 允许该机器人在授权范围内直接执行写/删操作，不得被旧的全局默认 `Ask` 门禁再次拦截。

### 需求 7：7 种主流内置网盘/NAS 连接器全面交付与 OAuth 续期

**用户故事：** 作为个人或企业用户，我希望 BotSeat 开箱即用全面支持 WebDAV、Google Drive、OneDrive、群晖 Synology、飞牛 fnOS、SMB 与 NFS 七种常见网盘/NAS，并保证云盘令牌过期时自动透明续期。

> 追踪：`design.md` §2.2、§3.3.8、§3.4、§8.1 | `tasks.md` 3.1、3.2、6.1、6.2、6.3、6.4、6.5

#### 验收标准

1. WHEN 用户使用 OAuth 2.1 类云盘连接（`google-drive`、`onedrive`）时 THEN System SHALL 统一加密凭据格式、持久化 `tokenEndpoint`/`clientId`/`expiresAt`（兼容旧手工授权与授权码交换凭据），并在 `botseat-server` 内按 `connection_id` 串行自动刷新临近过期或遇上游 `401` 的令牌；普通网络/5xx/429 错误不得错误标为 `needs_auth`，仅终态错误（如 `invalid_grant`）置为 `needs_auth` 并向前端返回 HTTP `424`（`storage_auth_expired`）。
2. WHEN 用户配置内置 `webdav-nas` 时 THEN System SHALL 执行真实根目录 `PROPFIND` 探测、`WEBDAV_ROOT_PATH` 逻辑根生效、命名空间感知 XML 解析、流式读写、目录创建、移动与删除，并提供飞牛 fnOS 与群晖 Synology 的 WebDAV 快捷配置引导。
3. WHEN 用户配置内置 `google-drive` 与 `onedrive` 时 THEN System SHALL 分别通过 Google Drive v3 API 与 Microsoft Graph v1.0 API 完整实现 `StorageProvider`（支持 OAuth 2.1 PKCE 与用户自有 Client ID、多根/驱动器、游标分页、搜索、缩略图、流式读写、祖先归属解析，及 Google 在线文档 `exportFormats` 导出）。
4. WHEN 用户配置内置 `synology-nas` 与 `fnos-nas` 时 THEN System SHALL 分别提供群晖 DSM FileStation WebAPI 原生连接器（共享文件夹多根、搜索、缩略图、流式读写、可选 OTP）与飞牛 fnOS 专用连接器（简化配置、共享目录枚举与流式读写），并通过自托管内网校验放行局域网地址。
5. WHEN 用户配置内置 `smb-nas` 与 `nfs-nas` 时 THEN System SHALL 分别提供符合 `deny.toml` 许可要求的 SMB2/3 客户端连接器（共享枚举、目录浏览、流式读写）与 NFS 连接器（纯用户态 NFSv3 客户端 + `botseat-host-bridge` 受控本机已挂载目录浏览双通道），明确标注运行前提与企业空间策略边界。

### 需求 8：企业空间边界、存量升级与向后兼容

**用户故事：** 作为企业管理员与既有 BotSeat 用户，我希望新增网盘能力严格遵守企业插件治理策略、双仓隔离与离职交接边界，同时存量连接平滑升级且非存储插件与本地上传零回归。

> 追踪：`design.md` §1.3、§2.3.2、§4.1、§6.4 | `tasks.md` 2.2、2.3、3.1、3.2、5.1、6.1–6.5、7.1

#### 验收标准

1. WHEN 用户处于企业空间时 THEN System SHALL 对全部 `/storage/*`、`/storage/bot-access` 及双 `/invoke` 路由执行 `EnterprisePluginPolicyHook` 与权威所有者校验（企业连接所有者由服务端强制写入 `auth.user_id`，禁止客户端篡改），并在插件列表响应中返回真实 `enterpriseLocked` 布尔状态供前端渲染只读态。
2. WHEN 企业员工离职并将企业机器人交接给新所有者时 THEN System SHALL 在鉴权期同时校验 `connection.ownerUserId == grant.owner_user_id == bot.owner_user_id`，确保新所有者无法继承前任网盘连接或授权。
3. WHEN 存量已安装的 `webdav-nas` 连接升级到本版本时 THEN System SHALL 保留原配置与加密凭据免重配、自动合并内置 `storage` 能力定义，并默认对全部机器人立即启用「默认拒绝」。
4. WHEN 用户未安装任何网盘插件时 THEN System SHALL 保持对话框本地文件上传功能与现有非存储类插件的发现、调用、审批与连接配置 100% 向后兼容。

## 非功能需求

### 非功能需求 1：性能与内存边界

1. WHEN 在局域网 WebDAV/NAS 或正常云盘网络下浏览单目录（≤ 200 条目）时 THEN System SHALL 在正常网络条件下目标 1.5 秒内完成首屏返回与渲染（在真实环境验收记录耗时，不作为阻塞弱网环境的硬崩溃阈值）。
2. WHEN 通过内置 Rust `StorageProvider` 或外部预签名 URL 流式导入 25 MiB 普通文件或 200 MiB 视频文件时 THEN System SHALL 按上游分块直接流式哈希写盘（不整包读入内存），单批并发导入固定受控（默认并发 3）；小文件 Base64 回退路径严格限定原始字节 ≤ 4 MiB（Base64 约 5.3 MiB），确保进程内存占用有界。

### 非功能需求 2：可靠性与错误隔离

1. WHEN 批量导入中单个文件超时、权限不足或超限时 THEN System SHALL 保留同批已成功导入的资产 SHA-256，并在模态框中允许仅重试失败项。
2. WHEN 并发请求同时遇到过期 OAuth 令牌时 THEN System SHALL 按 `connection_id` 串行化刷新，同批并发仅向上游发起 1 次刷新请求，防止 `refresh_token` 轮换竞态。
3. WHEN 上游网盘返回鉴权失效或网络故障时 THEN System SHALL 绝不干扰 BotSeat 自身会话登录态，也不得破坏其他已就绪网盘或本地上传功能。

### 非功能需求 3：可维护性与脱敏观测

1. WHEN 新增一种云盘或 NAS 连接器时 THEN System SHALL 仅需实现统一的 `StorageProvider` trait 并注册 `PluginManifest`，无需修改对话框代码、文件浏览器模态框代码或核心权限评估器。
2. WHEN 记录网盘浏览、导入或机器人鉴权审计日志时 THEN System SHALL 输出结构化字段（`connection_id`、`bot_id`、`operation`、`decision`、`reason_code`、`duration_ms`），且禁止将密码、Bearer Token 或任何预签名下载 URL 写入日志、错误详情或模型上下文。

## 成功定义

- 全部 7 种内置连接器（`webdav-nas`、`google-drive`、`onedrive`、`synology-nas`、`fnos-nas`、`smb-nas`、`nfs-nas`）均完成实现、协议测试及真实/可用环境验收记录（外部云盘账号或特定局域网设备缺失的项须在验收报告中如实标记 `PENDING` 与具体环境前提，严禁伪造通过）。
- 真实环境端到端业务闭环验收通过：① 对话框回形针选网盘 -> 多选文件浏览器跨目录多选 -> 流式导入并纯附件/图文发送 -> 机器人通过 `ReadChannelAttachment` 准确复述文件中随机测试正文；② 未授权机器人不可见且全入口调用返回 `403 storage_access_denied`；③ 插件详情页逐机器人授予只读/读写/跨卷目录白名单后按边界正常执行，越权目录与未授权操作被可靠拦截；④ 写删审批卡片可批准恢复执行、可拒绝中止，且不扩大全局权限。
- 全量工程验证通过：`cargo fmt --check`、`cargo clippy --workspace --all-targets -- -D warnings`、`cargo deny check`、`cargo test -p botseat-core -p botseat-plugins`、`bash scripts/test-db.sh -p botseat-db -p botseat-server -p botseat-worker --all-targets`、`cd apps/desktop && pnpm typecheck && pnpm build && pnpm test`，并完成最多 2 轮独立 Agent 复核闭环。
