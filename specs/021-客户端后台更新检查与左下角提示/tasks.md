# 任务清单 - 客户端后台更新检查与左下角提示（人话版）

状态：IN_REVIEW

关联文档：[requirements.md](requirements.md)、[design.md](design.md)

## 状态说明

- `TODO` / `IN_PROGRESS` / `BLOCKED` / `IN_REVIEW` / `DONE` / `CANCELLED`
- 只有 `状态：DONE` 的任务才能勾选成 `[x]`；每做完一个任务立即更新这里。

---

## 阶段 1：桌面端

- [x] 1.1 原生层后台检查与共享快照
  - 状态：DONE
  - 这一步到底做什么：把检查逻辑抽成 `check_and_record`，记录最近一次成功结果；启动 15 秒后与每 6 小时在后台检查；下载/安装期间不检查；切换通道时清快照并重查。
  - 做完你能看到什么：不打开设置也会自动检查，`desktop_update_status` 带回 `lastCheck`。
  - 先依赖什么：无
  - 开始前先看：`requirements.md` 需求 1；`design.md` §2.3.1、§3.3.1、§6.2
  - 主要改哪里：`apps/desktop/src-tauri/src/updater.rs`、`apps/desktop/src-tauri/src/lib.rs`
  - 这一步先不做什么：不改通道判定、下载与安装实现。
  - 怎么算完成：1. 后台调度运行；2. 失败检查不覆盖快照；3. 单测通过。
  - 怎么验证：`cargo test --lib updater::`（8 项通过）、`cargo clippy --all-targets -- -D warnings`、`cargo fmt --check`
  - 对应需求：需求 1 / 验收 1.1–1.5
  - 对应设计：§2.3.1、§3.1、§3.3.1、§6.2

- [x] 1.2 原生快照模型对齐 OutcomeGo
  - 状态：DONE
  - 这一步到底做什么：新增 `DesktopUpdateSnapshot`、`apply_update_event`、`friendly_failure_message`；所有更新转换折叠进快照并只在变化时整体推送 `desktop-update:changed`；`desktop_update_status` 返回 `snapshot`；GitHub 404 视为已是最新；旧通道结果不写入；下载开始/无更新/失败、安装前后维护快照；`desktop_update_release_notes` 支持按版本读取 GitHub 发布说明。
  - 做完你能看到什么：任一入口触发的检查、下载、安装都会同步到徽标、菜单、对话框与设置页。
  - 先依赖什么：1.1
  - 开始前先看：`requirements.md` 需求 1、需求 2；`design.md` §2.3.1、§3.2.1、§3.3.1、§4.2
  - 主要改哪里：`apps/desktop/src-tauri/src/updater.rs`、`apps/desktop/src/lib/host-bridge.ts`
  - 这一步先不做什么：不改下载、校验、安装实现。
  - 怎么算完成：状态流转与 OutcomeGo `DesktopUpdateSnapshot` 一致，单测覆盖。
  - 怎么验证：`cargo test --lib updater::`（10 项通过）、`cargo clippy --all-targets -- -D warnings`、`cargo fmt --check`
  - 对应需求：需求 1 / 验收 1.5、1.6；需求 2；非功能需求 1.2、3.1
  - 对应设计：§2.3.1、§3.2.1、§3.3.1、§4.2、§5.2

- [x] 1.3 左下角徽标、账户菜单卡片与重启对话框
  - 状态：DONE
  - 这一步到底做什么：用 `useAccountMenuUpdate`、`DesktopUpdateBadge`、`DesktopUpdateCard`、`DesktopUpdateDialog` 替换旧标签实现，文案、颜色、图标与交互（打开菜单即检查、下载完成关闭菜单并弹出重启对话框）对齐 OutcomeGo。
  - 做完你能看到什么：左下角蓝色“更新”徽标；菜单卡片“有可用更新 / 下载更新”；下载完成弹出“更新已就绪”。
  - 先依赖什么：1.2
  - 开始前先看：`requirements.md` 需求 2；`design.md` §2.3.2
  - 主要改哪里：`apps/desktop/src/features/updates/*`、`apps/desktop/src/app/WorkspaceShell.tsx`、`apps/desktop/src/styles/components.css`、`apps/desktop/src/i18n/*.ts`
  - 这一步先不做什么：不提供“查看详情”入口（OutcomeGo 卡片没有）。
  - 怎么算完成：组件测试覆盖各状态文案、下载、对话框安装、打开菜单检查、错误隐藏。
  - 怎么验证：`npx vitest run src/test/client-update-badge.test.tsx`（8 项通过）；`tsc --noEmit` 通过
  - 对应需求：需求 2 / 验收 2.1–2.7
  - 对应设计：§2.3.2、§3.1、§6.1

- [x] 1.4 设置页更新与版本不一致提示对齐 OutcomeGo
  - 状态：DONE
  - 这一步到底做什么：重写 `UpdatesSection`（不兼容提示、通道胶囊、桌面应用行、更新内容对话框、已连接服务器状态机、确认按钮、进度面板、60 秒轮询）；`VersionMismatchBanner` 的“更新桌面端”改为 重启对话框 / 检查→下载，文案对齐。保留 CLI 同步提示与企业只读。
  - 做完你能看到什么：设置 → 更新的文案、按钮与 OutcomeGo 一致。
  - 先依赖什么：1.2
  - 开始前先看：`requirements.md` 需求 5；`design.md` §2.3.3
  - 主要改哪里：`apps/desktop/src/features/settings/UpdatesSection.tsx`、`ReleaseNotesDialog.tsx`、`settingsButtons.ts`、`apps/desktop/src/app/VersionMismatchBanner.tsx`、`apps/desktop/src/i18n/desktop-gaps.ts`
  - 这一步先不做什么：不把版本不一致提示改为 sonner 通知（BotSeat 无此依赖，保留右下角浮层卡片）。
  - 怎么算完成：设置页测试覆盖客户端与服务器各状态。
  - 怎么验证：`phase-5`（39 项）、`spec012-1-desktop-gaps`（14 项）、`enterprise-shell`（9 项）、`auth-and-events`（28 项）、`phase-6`（8 项）通过；`features-2-3` 中 `BotActivityLog.tsx` 中文硬编码失败在 `main` 上同样存在，与本 Spec 无关
  - 对应需求：需求 5 / 验收 5.1–5.9
  - 对应设计：§2.3.3、§3.1

## 阶段 2：移动端（Android）

- [x] 2.1 共享更新服务与真实版本
  - 状态：DONE
  - 这一步到底做什么：新增 `MobileAppUpdateService`，由 `AppController.appUpdates` 持有；启动与回到前台时按 12 小时间隔检查（任务 2.2 对齐 OutcomeGo 后的节奏）；原生桥新增 `getAppVersion`，修正写死的 `appVersion`；更新面板改为读取共享服务。
  - 做完你能看到什么：Android 端后台自动检查，面板与标签状态一致；已是最新版本时不再误报更新。
  - 先依赖什么：无
  - 开始前先看：`requirements.md` 需求 3、需求 4；`design.md` §2.3.4、§3.3.2
  - 主要改哪里：`apps/mobile/lib/features/updates/app_update_service.dart`、`apps/mobile/lib/features/settings/updates_sheet.dart`、`apps/mobile/lib/state/app_state.dart`、`apps/mobile/lib/state/models.dart`、`apps/mobile/lib/main.dart`、`apps/mobile/android/app/src/main/kotlin/com/botseat/android/AppUpdateBridge.kt`
  - 这一步先不做什么：不做 iOS 更新检测。
  - 怎么算完成：1. 调度与失败保留逻辑有测试；2. 版本归一化正确。
  - 怎么验证：`flutter test test/features/app_update_badge_test.dart`（13 项通过）；`flutter analyze lib test` 无问题
  - 对应需求：需求 3 / 验收 3.1、3.4、3.6；需求 4 / 验收 4.1–4.3
  - 对应设计：§2.3.4、§3.3.2、§4.1

- [x] 2.2 左下角圆点、提示气泡与更新面板对齐 OutcomeGo Android
  - 状态：DONE
  - 这一步到底做什么：新增 `update_indicator.dart`（`UpdateIndicatorState`/tipLabel）；账户入口右上角圆点 + 可关闭提示气泡；设置行摘要与徽标；更新面板应用行与服务端卡片、2 秒/60 秒轮询、通道切换重置；检查间隔改为 12 小时（启动与回到前台）。
  - 做完你能看到什么：检测到更新后左下角出现圆点与“应用有新版本”等提示，点一下进入更新面板。
  - 先依赖什么：2.1
  - 开始前先看：`requirements.md` 需求 3；`design.md` §2.3.4
  - 主要改哪里：`apps/mobile/lib/features/updates/*`、`apps/mobile/lib/features/directory/directory_screen.dart`、`apps/mobile/lib/features/settings/{settings_screen,updates_sheet,shell_kit}.dart`、`apps/mobile/lib/state/*`、`apps/mobile/lib/live/live_backend_service.dart`
  - 这一步先不做什么：不持久化上次检查时间（无 `shared_preferences` 依赖）；不改通道语义。
  - 怎么算完成：组件测试覆盖圆点、气泡关闭记忆、设置行、面板下载文案。
  - 怎么验证：`flutter analyze lib test` 无问题；`flutter test test/features/app_update_badge_test.dart`（13 项通过）；`flutter test` 全量 559 项通过、1 项原有跳过
  - 对应需求：需求 3 / 验收 3.1–3.6；需求 4 / 验收 4.3
  - 对应设计：§2.3.4、§3.1

## 阶段 3：验收与复核

- [ ] 3.1 桌面端真实环境验收
  - 状态：IN_PROGRESS
  - 这一步到底做什么：以独立标识 `dev.botseat.desktop.updatecheck` 运行工作树桌面端，`BOTSEAT_UPDATE_MANIFEST_URL` 指向本地伪造发布源（`v0.2.0` 稳定版 + macOS 安装包），验证自动检查、徽标、卡片下载、重启对话框与设置页。
  - 做完你能看到什么：启动后无需操作左下角出现“更新”徽标。
  - 先依赖什么：1.1–1.4
  - 开始前先看：`design.md` §7.3
  - 主要改哪里：无（验证）
  - 这一步先不做什么：不点击“重启以更新”（伪造安装包）。
  - 怎么算完成：截图确认标签与卡片下载流程。
  - 怎么验证：已确认启动 15 秒后自动请求发布源（08:53:58 启动，08:54:16 请求 `/latest.json`）。通过辅助功能树逐项确认：账户菜单卡片“有可用更新 / BotSeat 0.2.0 / 下载更新”；点击下载后菜单自动关闭并弹出“更新已就绪”（正文与按钮正确）；“稍后”后卡片为“可以重启 / 你的工作内容都会在这里。/ 重启以更新”；设置 → 更新显示通道、“桌面应用 0.1.0-beta.7”“重启 BotSeat 以完成更新安装”“查看更新内容”“重启以更新”及已连接的服务器；“更新内容”对话框显示“版本 0.2.0”和发布说明。剩余：徽标为 `aria-hidden`，需用户目测确认颜色与位置（截图工具本次不可用）；未点击安装（伪造安装包）。
  - 对应需求：需求 1、需求 2
  - 对应设计：§7.3

- [ ] 3.2 Android 实机验收
  - 状态：BLOCKED
  - 这一步到底做什么：在 Android 设备上安装低于最新发布版本的 APK（beta 通道），验证左下角标签与面板下载流程。
  - 做完你能看到什么：实机左下角出现圆点与更新提示气泡。
  - 先依赖什么：2.1、2.2
  - 开始前先看：`docs/development/20261226-安卓端打包流程与产物目录规范.md`
  - 主要改哪里：无（验证）
  - 这一步先不做什么：无
  - 怎么算完成：实机截图。
  - 怎么验证：卡点：当前没有连接的 Android 设备或模拟器（`adb devices` 为空）。
  - 对应需求：需求 3、需求 4
  - 对应设计：§7.3

- [x] 3.3 独立 Agent 复核
  - 状态：DONE
  - 这一步到底做什么：委派独立 Agent 复核实现与 Spec（最多 2 轮复核与整改）。
  - 做完你能看到什么：复核结论与整改记录写入 `docs/`。
  - 先依赖什么：1.1–2.2
  - 开始前先看：本 Spec 全部文档（OutcomeGo 对齐范围需要重新复核）
  - 主要改哪里：按复核意见整改
  - 这一步先不做什么：不扩范围。
  - 怎么算完成：复核无阻塞问题。
  - 怎么验证：复核报告见 [docs/20261228-独立复核记录.md](docs/20261228-独立复核记录.md)（初版：第 1 轮 3 项 should-fix 已整改，第 2 轮无问题；OutcomeGo 对齐版：第 1 轮 3 项 should-fix + 4 项 nit 已整改，第 2 轮无 must-fix、1 项 should-fix 已整改）
  - 对应需求：全部
  - 对应设计：全部
