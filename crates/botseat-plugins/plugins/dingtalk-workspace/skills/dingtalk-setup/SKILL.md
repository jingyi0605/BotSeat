---
name: dingtalk-setup
description: 负责在 BotSeat Worker 本机部署指定版本的 DingTalk Workspace CLI、引导个人 OAuth 授权、核验登录状态、退出登录以及排查异常，无需依赖 Bot Computer。
---

# 钉钉工作区环境准备与故障排查

本 Skill 用于维护 BotSeat Worker 本机中的 `dws` 命令行工具及钉钉个人登录态；涉及待办、消息、钉盘与文档等日常业务时，请切换至同级的 [dingtalk-workspace](../dingtalk-workspace/SKILL.md)。

需要注意：DWS 安装包与授权登录态均直接托管在当前 BotSeat Worker 本机持久化目录中，**不依赖 Bot Computer 容器或 Shell 工具**。同一 Worker 实例上启用了该插件的其他 Bot 可以共用这份登录态；卸载插件不会连带清除 DWS 程序或其本地凭据。

## 准备与登录流程

### 1. 在插件设置页安装与授权

推荐直接在「设置 → 插件 → 钉钉工作区」面板完成全部初始化操作：

1. 点击「安装 DWS」：Worker 会在本机下载并校验固定版本 `v1.0.68` 的官方 DWS 二进制（Alpine/musl 容器会自动按需准备精简 glibc 运行时）；
2. 点击「授权钉钉」：Worker 在本机启动无浏览器设备码授权流程（`dws auth login --device --no-browser`），在界面展示官方验证链接与短期用户码，供用户在浏览器中完成扫码确认；
3. 状态变为「已连接」后，即可查看当前登录账号与企业名称，并可按需点击「升级 DWS」更新到最新稳定版。

- 严禁外传内部 device code、Access Token 或 Refresh Token。
- 企业管理员须先在钉钉开发者后台启用 CLI 访问权限；如果组织尚未开通，应原样告知报错与管理员开通入口，不得试图通过个人扫码规避企业管控。个人登录无需索要企业 AppSecret，也不要默认附加 `--recommend` 扩大授权范围。

### 2. 通过内置工具查询状态与只读冒烟验证

授权结束后，可通过插件工具 `CallTool(namespace="dingtalk-workspace", tool="dws", arguments={"args": [...]})` 直接在 Worker 本机核验身份：

- 只读查询状态：`{"args": ["auth", "status", "--readonly", "--format", "json"]}`
- 完整检查令牌有效性：`{"args": ["auth", "status", "--format", "json"]}`
- 查询当前用户信息：`{"args": ["contact", "user", "get-self", "--format", "json"]}`

### 3. 注销本地登录

如需退出当前 Worker 本机的钉钉登录态，调用：

- `{"args": ["auth", "logout", "--yes"]}`

不传 `--profile` 时会退出本机全部组织账号；若用户指定了特定组织或账号，请显式传入相同的 `--profile`。仅在用户明确要求彻底清空全部本地凭据时才可执行 `auth reset`。

## 安全与凭据纪律

- **严禁泄露敏感信息**：Access Token、Refresh Token、AppSecret 以及本机 DWS 配置文件不得出现在聊天回复、代码仓库或常规日志中；授权流程里的 verification URL 与短期用户码仅供当前用户即时使用，不要写入持久化文档。
- **以命令返回为准**：判断登录是否生效的唯一标准是 `dws auth status` 的真实输出；命令报错时不得宣称已连接成功。
- **多端令牌失效**：profile 与令牌由 DWS 自行托管在 Worker 本机，若其他设备触发远程刷新导致本地 Refresh Token 失效，请按报错提示在「设置 → 插件 → 钉钉工作区」重新完成授权。

## 常见异常速查

- **提示未安装 DWS**：引导用户在「设置 → 插件 → 钉钉工作区」点击「安装 DWS」。
- **`auth status --readonly` 返回非空 `reason`**：表示本地状态可能待修复，改用同一 profile 跑标准 `auth status` 进一步核实，不要把只读不确定结果误判为已登出。
- **未登录或令牌报错（`AUTH_TOKEN_EXPIRED`、`USER_TOKEN_ILLEGAL` 等）**：引导用户在「设置 → 插件 → 钉钉工作区」重新点击「重新授权」刷新登录态。
- **子命令报 `unknown command`**：查看该叶子命令的 `--help` 或 `dws schema --cli-path "<路径>" --compact --format json`，切忌凭空猜测相近命令名。
- **业务接口权限不足**：保留服务端原始报错，向用户说明缺失对应的钉钉组织、应用或文档授权。
