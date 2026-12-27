# 需求文档 - 设置页从 OutcomeGo 导入并替换服务器数据

状态：IN_REVIEW

## 简介

已登录 BotSeat 桌面端的个人空间用户，希望在“设置 → 服务器”页面直接把本机或 SSH 远端的 OutcomeGo 实例数据导入到当前连接的服务器，而不必重新部署一台空服务器。交互与能力复用初始化流程中的 OutcomeGo 迁移向导（Spec 020）。

设计与任务见 [design.md](design.md)、[tasks.md](tasks.md)。

## 术语表

- **System**：BotSeat 桌面端 + BotSeat Server + BotSeat CLI
- **当前服务器**：设置页“当前服务器”卡片所连接的个人空间 BotSeat Server
- **替换导入**：清空当前服务器全部业务数据后导入 OutcomeGo Portable Archive
- **替换票据**：服务器所有者通过已登录会话申请的一次性上传票据（`Purpose::Replace`）

## 范围说明

### In Scope

- 设置页新增入口与弹窗，复用 OutcomeGo 迁移向导（本机发现 / SSH 扫描 / 进度 / 结果摘要）
- 服务端新增所有者鉴权的替换票据接口，导入接口支持替换语义
- CLI `migrate push` 支持外部传入票据，并放开局域网 HTTP 目标
- 导入后旧会话失效与重新登录引导

### Out of Scope

- 与现有数据合并（ID 重映射、多账号合并）
- 企业空间、托管 Web 端入口
- 替换前的自动备份与撤销

## 需求

### 需求 1：设置页导入入口

**用户故事：** 作为个人服务器所有者，我希望在“设置 → 服务器”看到“从 OutcomeGo 导入数据”，以便直接把旧数据导入当前服务器。

#### 验收标准

1. WHEN 桌面端连接个人空间服务器 THEN System SHALL 在“当前服务器”分组显示“从 OutcomeGo 导入数据”行与“导入”按钮。
2. WHEN 处于企业空间或托管 Web 端 THEN System SHALL 不显示该入口。
3. WHEN 点击“导入” THEN System SHALL 打开弹窗，复用 OutcomeGo 迁移向导，目标服务器固定为当前服务器地址，支持本机自动发现与 SSH 扫描。

### 需求 2：替换确认与所有者授权

**用户故事：** 作为服务器所有者，我希望在清除数据前得到明确提示并手动确认，以免误操作。

#### 验收标准

1. WHEN 向导处于替换模式 THEN System SHALL 显示危险提示，说明将清除账号、机器人、对话、模型、文件和工作区并需重新登录。
2. WHEN 未输入确认词（中文“替换” / 英文 `REPLACE`）THEN System SHALL 禁用“清除并导入”按钮。
3. WHEN 开始导入 THEN System SHALL 先以当前会话调用 `POST /api/system/outcomego-import/prepare` 获取一次性替换票据；非所有者或企业空间 SHALL 被拒绝且不启动迁移。

### 需求 3：服务端替换导入

**用户故事：** 作为服务器所有者，我希望导入完成后服务器数据与 OutcomeGo 完全一致，失败时保持原样。

#### 验收标准

1. WHEN 使用替换票据上传归档 THEN System SHALL 在同一事务内清空全部业务表并导入归档，返回与初始化导入相同的迁移摘要。
2. WHEN 导入成功 THEN System SHALL 用归档内容替换资产分片、工作区与 agent-data 目录，保留资产根目录中的认证密钥、更新状态等非分片内容，并在提交后删除旧文件。
3. WHEN 归档校验或导入失败 THEN System SHALL 回滚数据库与文件，当前服务器数据保持不变。
4. WHEN 导入成功 THEN System SHALL 使旧会话失效、断开实时连接，停止旧连接器并清空其自启动配置与状态；OutcomeGo 原账号可登录。
5. WHEN 使用普通初始化票据访问已初始化服务器 THEN System SHALL 仍返回 `owner_already_exists`。
6. WHEN 申请替换票据前 THEN System SHALL 停止当前服务器上所有运行中的机器人；WHEN 清空数据时仍有任务持有行锁超过 30 秒 THEN System SHALL 回滚并返回 `server_busy`，提示停止机器人后重试。

### 需求 4：CLI 推送与局域网目标

**用户故事：** 作为局域网部署用户，我希望可以导入到 `http://10.x.x.x` 之类的局域网服务器。

#### 验收标准

1. WHEN `migrate push` 输入包含 `uploadTicket` THEN System SHALL 跳过 `/api/auth/setup/prepare`，直接使用该票据上传，并在输出中脱敏票据。
2. WHEN 目标为 HTTPS、回环 HTTP 或私有 / 链路本地 / CGNAT / IPv6 ULA 网段 HTTP THEN System SHALL 接受；公网 HTTP SHALL 拒绝。

### 需求 5：完成后重新登录

**用户故事：** 作为用户，我希望导入完成后看到结果摘要，再用原账号登录。

#### 验收标准

1. WHEN 替换导入进行中或刚完成 THEN System SHALL 暂缓因 401 自动登出，保证结果卡片可见。
2. WHEN 点击“使用原账号登录” THEN System SHALL 结束当前会话并回到当前服务器登录页。
3. WHEN 迁移进行中 THEN System SHALL 不允许关闭弹窗。

## 非功能需求

### 非功能需求 1：可靠性

1. WHEN 数据目录是挂载卷 THEN System SHALL 通过目录内重命名暂存旧文件，不依赖跨文件系统移动。
2. WHEN 提交前任意步骤失败 THEN System SHALL 将暂存的旧文件移回原位。

### 非功能需求 2：可维护性

1. WHEN 替换导入复用初始化导入 THEN System SHALL 共用 `finish_import`、`PortableArchive::import_in_transaction` 与 `RestoredFiles`，不复制导入逻辑。

## 成功定义

- 设置页可从本机或 SSH 的 OutcomeGo 导入到已初始化的当前服务器，完成后用 OutcomeGo 账号登录成功
- PG17 集成测试与真实 CLI + Docker 源端到端测试通过
