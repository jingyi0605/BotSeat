# 设计文档 - 插件连接配置与桌面端可用性

状态：Draft

## 1. 概述

### 1.1 目标

- 在插件详情面板内提供完整的连接面板，复用 Spec 010 已有的服务端接口，不新增数据表；
- 表单由清单驱动，新增插件无需新增前端代码；
- 扫码、OAuth、通知测试作为专用交互流程内嵌于同一面板；
- 状态实时、错误可读、操作串行。

### 1.2 覆盖需求

- `requirements.md` 需求 1 ～ 8、非功能需求 1 ～ 3

### 1.3 技术约束

- 后端：沿用 `crates/botseat-server/src/plugins/*` 既有路由；仅在“清单字段不足以渲染”时做最小补充（见 §3.3）。
- 前端：`apps/desktop`，React + 既有 `components/ui`；放入 `features/plugins/`，`PluginsView.tsx` 仅负责挂载。
- 数据存储：无新增表；连接与密钥沿用 `plugin_connections`（密钥服务端加密，前端只见 `configured` 布尔）。
- 认证授权：沿用现有会话；连接按 `ownerUserId` 过滤（`connection_visible_to`）。
- 外部依赖：各插件的真实上游服务（验收阶段使用真实账号）。
- 企业空间：不改变 Spec 011 行为，仅对 `enterpriseLocked` 插件隐藏编辑操作。

## 2. 架构

### 2.1 系统结构

```
PluginsView（模态框）
 └─ PluginDetailPanel（已有，侧滑）
     └─ ConnectionPanel（新）
         ├─ useConnections(pluginKey)        # 读取清单 + 连接 + 状态轮询
         ├─ ConnectionCard × N（按账号）
         │   ├─ SetupForm                     # 清单驱动表单（需求 1）
         │   ├─ LifecycleBar                  # 连接/测试/断开/重连（需求 2）
         │   ├─ DeviceLinkBlock               # 二维码/DSH 配对（需求 3）
         │   ├─ AuthBlock                     # OAuth/手工授权（需求 4）
         │   └─ NotificationBlock             # 订阅开关 + 测试通知（需求 5）
         └─ AddAccountButton                  # 多账号（需求 6）
```

数据流：详情面板打开 → `GET /api/plugin-management` 取安装清单与连接列表 → `GET /api/plugin-connections/{id}/configuration` 取各连接已存值与密钥 `configured` → 用户操作调用对应接口 → 刷新。

### 2.2 模块职责

| 模块 | 职责 | 输入 | 输出 |
| --- | --- | --- | --- |
| `features/plugins/useConnections.ts` | 加载清单与连接、批量状态轮询、同一连接操作串行化 | `pluginKey`、`api` | 连接列表、状态、`run(connectionId, action)` |
| `features/plugins/SetupForm.tsx` | 按配置项渲染表单、校验、构造 `values` / `secrets` | 清单字段、已存配置 | `ConfigureConnectionRequest` |
| `features/plugins/DeviceLinkBlock.tsx` | 二维码展示、轮询、过期刷新、取消、DSH 配对 | 连接、`deviceLink` 状态 | 配对结果事件 |
| `features/plugins/AuthBlock.tsx` | OAuth 授权链接、等待、手工授权码输入、取消 | 连接、宿主桥 | 授权结果事件 |
| `features/plugins/NotificationBlock.tsx` | 订阅开关、测试通知 | 连接 | 订阅与测试结果 |
| `lib/api-client.ts`（扩展） | 封装 `/api/plugin-connections/*` 与 `/api/plugin-management` | 请求参数 | 规范化后的类型 |
| `lib/demo-adapter.ts`（扩展） | 演示模式的内存连接实现，保证组件测试可运行 | 同上 | 同上 |

### 2.3 关键流程

#### 2.3.1 安装后配置（需求 1、7）

1. 点击“安装”→ `POST /api/plugins/install`，服务端自动建默认连接（状态 `disconnected`）。
2. 前端刷新后若插件有必填配置项或鉴权，自动打开详情并滚动到连接面板；否则显示“已就绪”。
3. 用户填写 → `PUT /api/plugin-connections/{id}/configuration`（`values` + `secrets`）→ `POST …/connect` → 轮询到 `ready`。

#### 2.3.2 扫码配对（需求 3）

1. 连接 `needs_auth` 且 `deviceLink.sessionId` 存在：展示 `qrCodeDataUrl`。
2. 每 2 秒 `POST …/device-link/poll`；返回新二维码则替换；返回成功则刷新为 `ready`。
3. 取消 → `POST …/device-link/cancel`。

#### 2.3.3 OAuth（需求 4）

1. `POST …/authenticate` 得到 `authorizationUrl`；桌面端经宿主桥打开系统浏览器，网页版 `window.open`。
2. 显示“等待授权”，沿用批量状态轮询；桌面端同时订阅 `subscribePluginOAuthResult`（已存在）。
3. 回调无法回传时展示手工输入框 → `POST …/authenticate/manual`。
4. 取消 → `POST …/authenticate/cancel`。

#### 2.3.4 通知测试（需求 5）

1. 读取 `GET …/notifications` 显示订阅状态，开关调用 `PUT …/notifications`。
2. “发送测试通知”调用 `POST …/notifications/test`，展示送达结果。

## 3. 组件和接口

### 3.1 核心组件

覆盖需求：1 ～ 7

- `ConnectionPanel`：详情面板内容器，处理 `enterpriseLocked` 只读态；
- `SetupForm`：字段类型由 `secret`/`format`/`default` 推断，不为单个插件写分支；
- 专用块只在对应能力存在时渲染：有 `deviceLink` 定义 → `DeviceLinkBlock`；鉴权 OAuth → `AuthBlock`；声明 `notifications` → `NotificationBlock`。

### 3.2 数据结构

覆盖需求：1、2、6

#### 3.2.1 前端 `PluginConnection`

| 字段 | 类型 | 必填 | 说明 | 约束 |
| --- | --- | --- | --- | --- |
| `id` | `string` | 是 | 连接 ID | UUID |
| `pluginKey` | `string` | 是 | 所属插件 | 与清单 `key` 一致 |
| `accountLabel` | `string` | 是 | 账号标签 | 多账号时区分 |
| `status` | `PluginConnectionState` | 是 | 连接状态 | 五态之一，未知值按 `disconnected` |
| `lastError` | `string \| null` | 否 | 最近错误 | 仅展示，不含密钥 |
| `values` | `Record<string, unknown>` | 是 | 已存非密钥配置 | 来自 `configuration` |
| `secretsConfigured` | `Record<string, boolean>` | 是 | 密钥是否已配置 | 来自 `configuration.secrets[*].configured` |
| `deviceLink` | `{ sessionId; qrCodeDataUrl?; expiresAt? } \| null` | 否 | 配对会话 | 来自 `device_link_state` |

#### 3.2.2 `ConfigureConnectionRequest`（沿用服务端）

`{ values: {name: value}, secrets: {name: {mode: "keep"|"replace"|"clear", value?}}, accountLabel? }`

### 3.3 接口

覆盖需求：1 ～ 6

全部为 Spec 010 既有路由（`/api/v0` 前缀由客户端别名处理）：

| 用途 | 方法与路径 |
| --- | --- |
| 清单与连接列表 | `GET /api/plugin-management`（`installations[].manifest`、`connections[]`） |
| 读/写配置 | `GET`/`PUT /api/plugin-connections/{id}/configuration`、`POST …/configure` |
| 生命周期 | `POST …/connect`、`…/disconnect`、`…/restart`、`…/test` |
| 批量状态 | `GET /api/plugin-connections/status?id=…`（≤ 50） |
| 多账号 | `POST …/accounts`、`DELETE …/account` |
| 扫码 | `POST …/device-link/poll`、`…/device-link/cancel`、`POST …/dsh-pair` |
| OAuth | `POST …/authenticate`、`…/authenticate/manual`、`…/authenticate/cancel` |
| 通知 | `GET`/`PUT …/notifications`、`POST …/notifications/test` |

**服务端最小补充（仅在任务 1.1 核对后确有缺口时做）：**

- `GET /api/plugin-management` 返回的 `connections[]` 需含 `deviceLinkState` 与 `lastError`（模型已有字段，核对序列化是否输出）；
- 若 `GET …/notifications` 对未订阅连接返回 404，改为返回默认关闭态。

### 3.4 错误与状态展示规则

覆盖需求：2

| 状态 | 卡片/行显示 | 下一步按钮 |
| --- | --- | --- |
| `ready` | 已连接（绿） | 测试 / 断开 |
| `needs_auth` | 待授权（黄） | 授权 / 扫码 / 配置 |
| `error` | 连接异常（红）+ `lastError` | 重试 / 重新配置 |
| `revoked` | 授权已失效（红） | 重新授权 |
| `disconnected` | 未连接（灰） | 配置并连接 |

## 4. 验证策略

| 层级 | 方式 |
| --- | --- |
| 组件 | `vitest`：表单生成与密钥语义、状态机、轮询合并、二次确认、只读态 |
| 接口契约 | 演示适配器与真实 `HttpWorkspaceApi` 的类型对拍；服务端在临时 PG17 容器跑插件相关测试（`bash scripts/test-db.sh`） |
| 真实环境 | 按 `docs/acceptance-checklist.md` 用真实账号走通 3 个插件并让机器人调用其工具，结果写入 `docs/acceptance-result.md` |
| 视觉 | 亮/暗色与窄屏截图核对 |

## 5. 风险

- 部分上游（微信 iLink、钉钉 Stream）依赖外网与真实账号，验收可能受外部条件限制，未验证项必须如实标注；
- 清单中个别配置项缺少 `label`，退回字段名展示，必要时补清单文案（改 `catalog.rs`，不改前端）；
- 企业空间只读态仅隐藏操作，不改变服务端策略。
