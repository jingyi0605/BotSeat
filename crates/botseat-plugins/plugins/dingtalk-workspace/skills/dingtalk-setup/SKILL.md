---
name: dingtalk-setup
description: 负责在目标 Bot Computer 上部署指定版本的 DingTalk Workspace CLI、引导个人 OAuth 授权、核验登录状态、迁移认证包、退出登录以及排查异常。
---

# 钉钉工作区环境准备与故障排查

本 Skill 用于维护当前 Bot Computer 中的 `dws` 命令行工具及钉钉个人登录态；涉及待办、消息、钉盘与文档等日常业务时，请切换至同级的 [dingtalk-workspace](../dingtalk-workspace/SKILL.md)。

需要注意：授权状态保存在当前 Bot Computer 本地。同机上启用了该 Skill 的其他 Bot 可以共用这份登录态；若切换到另一台 Computer，则需重新授权或借助认证包迁移。本插件仅包含技能脚本，不会在 BotSeat 中创建独立的「账号」记录。

## 准备与登录流程

### 1. 部署固定版本 CLI

在当前 Bot Computer 运行安装脚本：

```bash
bash <this-skill>/scripts/ensure-dws.sh --install
```

安装完成后，后续全部操作都应经由包装脚本触发，避免依赖系统 `PATH`：

```bash
bash <this-skill>/scripts/dws.sh --version
```

- 固定基线版本为 `v1.0.68`，默认落盘于 `$HOME/.local/share/botseat/dws/v1.0.68/`。安装脚本仅向标准输出打印可执行文件绝对路径，不修改全局 `dws` 或用户的 shell 初始化文件。
- 当 Bot Computer 的 `HOME` 目录只读时，脚本会自动回退至持久化的 `/workspace`，同时由包装脚本接管 DWS 配置与凭据目录。如需自定义安装位置，可通过 `BOTSEAT_DWS_CLI_DIR` 传入绝对路径，并保证整套命令处于同一环境变量上下文中。
- 插件市场里的 “Install DWS” 与 “Upgrade DWS” 均直接在选定的 Bot Computer 上运行；执行升级时会调用 DWS 官方更新器，并跳过上游内置 Skills 同步，确保只保留本插件维护的工作流说明。

### 2. 查询本地连接与登录态

优先运行插件封装的只读状态入口：

```bash
bash <this-skill>/scripts/dws-status.sh
```

- 该入口直接读取本机信息，不会主动刷新令牌、迁移 Keychain 或访问业务接口；插件市场界面展示的版本号与连接状态同样来源于此（检查时还会只读执行 `dws upgrade --check --format json` 探测最新稳定版，只有 `needs_upgrade` 返回 `true` 才开放升级操作），不可用服务端缓存替代。
- 若需验证刷新令牌本身是否仍然有效，再执行完整检查：

```bash
bash <this-skill>/scripts/dws.sh auth status --format json
```

### 3. 完成个人 OAuth 设备流登录

若当前机器尚未登录，发起无浏览器设备授权：

```bash
bash <this-skill>/scripts/dws.sh auth login --device --no-browser
```

- 将命令返回的官方 verification URL 与短期用户码提供给用户，由用户在个人终端打开链接并完成扫码确认；严禁外传内部 device code、Access Token 或 Refresh Token。
- 保持命令行进程运行，直到授权成功、用户主动取消或会话超时。若本机存在交互式桌面浏览器，也可省去 `--device` 走临时监听 `127.0.0.1` 的 loopback 登录，但远端容器一律使用设备流。仅国际版或 `.io` 租户账号需要附加 `--intl`。
- 企业管理员须先在钉钉开发者后台启用 CLI 访问权限；如果组织尚未开通，应原样告知报错与管理员开通入口，不得试图通过个人扫码规避企业管控。个人登录无需索要企业 AppSecret，也不要默认附加 `--recommend` 扩大授权范围。

### 4. 只读冒烟验证

授权结束后，先用两条只读命令确认身份无误，再按需进入 `dws todo`、`dws chat`、`dws drive` 或 `dws doc` 的业务只读查询：

```bash
bash <this-skill>/scripts/dws.sh auth status --format json
bash <this-skill>/scripts/dws.sh contact user get-self --format json
```

## 跨机迁移与退出登录

### 一次性认证包迁移（Linux 默认支持）

如需将已生效的登录态转移至另一台 Linux Computer：

1. 在已登录的源 Computer 生成导出包：

   ```bash
   bash <this-skill>/scripts/dws-auth-export.sh /workspace/uploads/dws-auth.tar.gz
   ```

2. 仅通过受控文件传输通道递送该文件（若文件位于用户本机，请用 `CopyToBox` 传入目标 Bot Computer 的 `/workspace/uploads/`）。禁止把文件内容贴进对话、读取预览或转成文本发送。
3. 在目标 Computer 导入并自动核验：

   ```bash
   bash <this-skill>/scripts/dws-auth-import.sh /workspace/uploads/dws-auth.tar.gz
   ```

   仅当目标机器已经存在登录凭据，且用户明确同意替换时，才追加 `--force`。导入完毕且核验出 `authenticated: true` 后，导入脚本会自动删除目标端的一次性压缩包；源机导出件及中转副本需由用户自行按安全要求清理。

提示：DWS 的 portable auth bundle 依赖支持文件存储的凭据后端，因此默认面向 Linux 环境。在 macOS Keychain 模式或 Windows 后端下，DWS 可能拒绝导入导出；此时应如实反馈原始错误，切勿自行停用 Keychain 或重置现有登录。

### 注销本地登录

执行注销脚本以退出当前 Computer 的登录态：

```bash
bash <this-skill>/scripts/dws-logout.sh
```

不传参数时会退出本机全部组织账号；若用户指定了特定组织或账号，请将相同的 `--profile` 参数透传给脚本。`auth reset` 会连带清除更多本地凭据，只有在用户明确要求彻底清空全部登录信息时才可执行。

## 安全与凭据纪律

- **严禁泄露敏感信息**：Access Token、Refresh Token、AppSecret 以及本机 DWS 配置文件不得出现在聊天回复、代码仓库或常规日志中；授权流程里的 verification URL 与短期用户码仅供当前用户即时使用，不要写入持久化文档。
- **认证包视同密钥**：导出文件内含加密凭据材料，禁止查看内容、编码为 base64 输出、当作普通附件分发、纳入 Git 或写入插件 manifest，只能经由明确的 Computer 文件传输导入目标机。
- **以命令返回为准**：判断登录是否生效的唯一标准是 `dws auth status` 的真实输出；命令报错时不得宣称已连接成功。
- **多端令牌失效**：profile 与令牌由 DWS 自行托管在当前 Bot Computer，若其他设备触发远程刷新导致本地 Refresh Token 失效，请按 DWS 报错提示重新走登录流程。

## 常见异常速查

- **提示缺少固定 CLI**：重新执行 `ensure-dws.sh --install`，并确保后续调用走 `dws.sh` 包装脚本。
- **安装脚本拒绝覆盖已有二进制**：说明目标路径存在非预期版本，应保留原文件并核查安装目录，避免静默覆盖。
- **`auth status --readonly` 返回非空 `reason`**：表示本地状态可能待修复，改用同一 profile 跑标准 `auth status` 进一步核实，不要把只读不确定结果误判为已登出。
- **未登录或令牌报错（`AUTH_TOKEN_EXPIRED`、`USER_TOKEN_ILLEGAL` 等）**：重新运行 `dws auth login` 刷新授权。
- **`dws auth import` 提示已有登录态**：先向用户确认是否覆盖，获准后再附带 `--force` 调用 `dws-auth-import.sh`。
- **跨平台拒绝 portable 迁移**：原样转述 DWS 报错，说明 Linux 文件凭据后端为默认迁移路径，macOS/Windows 受限于 DWS 自身机制。
- **子命令报 `unknown command`**：查看该叶子命令的 `--help` 或 schema 定义，切忌凭空猜测相近命令名。
- **业务接口权限不足**：保留服务端原始报错，向用户说明缺失对应的钉钉组织、应用或文档授权。
