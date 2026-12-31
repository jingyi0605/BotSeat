/**
 * Spec 005.4 — Bilingual display text for built-in (platform) tools shown on the
 * Settings "Tools & Permissions" page, grouped by purpose.
 *
 * Display-only: never sent to the model. Keep in sync with
 * `crates/botseat-core/assets/tool_contracts.json` (enforced by `spec005-4-tool-catalog.test.ts`).
 */

export interface BuiltinToolText {
  title: string;
  summary: string;
}

export interface BuiltinToolEntry {
  /** Exact contract name from `crates/botseat-core/assets/tool_contracts.json`. */
  name: string;
  en: BuiltinToolText;
  zh: BuiltinToolText;
}

export interface BuiltinToolGroup {
  id: string;
  en: string;
  zh: string;
  /** Only meaningful inside an enterprise space. */
  enterpriseOnly?: boolean;
  tools: BuiltinToolEntry[];
}

/** Platform plumbing that is not presented as a user-facing switch (still blockable by ID). */
export const HIDDEN_BUILTIN_TOOLS: ReadonlyArray<string> = [
  "CallTool",
  "FindTools",
  "SendToUser",
  "AwaitShell",
];

type Row = [name: string, enTitle: string, enSummary: string, zhTitle: string, zhSummary: string];

function group(
  id: string,
  en: string,
  zh: string,
  rows: Row[],
  enterpriseOnly = false,
): BuiltinToolGroup {
  return {
    id,
    en,
    zh,
    ...(enterpriseOnly ? { enterpriseOnly } : {}),
    tools: rows.map(([name, enTitle, enSummary, zhTitle, zhSummary]) => ({
      name,
      en: { title: enTitle, summary: enSummary },
      zh: { title: zhTitle, summary: zhSummary },
    })),
  };
}

export const BUILTIN_TOOL_GROUPS: ReadonlyArray<BuiltinToolGroup> = [
  group("files", "Files & commands", "文件与命令", [
    ["Shell", "Run commands", "Run terminal commands in the bot's cloud computer or on your linked computers.", "运行终端命令", "在机器人的云电脑或你已连接的电脑上执行终端命令。"],
    ["ReadFile", "Read files", "Open text files and images in the cloud computer workspace.", "读取文件", "打开云电脑工作区中的文本文件和图片。"],
    ["Read", "Inspect files", "Inspect any file stored in the bot's cloud computer.", "查看文件", "查看机器人云电脑中存储的任意文件。"],
    ["WriteFile", "Write files", "Create or overwrite text files in the cloud computer workspace.", "写入文件", "在云电脑工作区中新建或覆盖文本文件。"],
    ["ListDir", "List folders", "List files and folders in the cloud computer workspace.", "列出文件夹", "列出云电脑工作区中的文件和文件夹。"],
    ["CopyToBox", "Copy to cloud computer", "Copy a file from your computer into the bot's cloud computer.", "复制到云电脑", "把你电脑上的文件复制到机器人的云电脑。"],
    ["CopyFromBox", "Copy from cloud computer", "Copy a file from the bot's cloud computer to your computer.", "从云电脑复制", "把机器人云电脑中的文件复制到你的电脑。"],
    ["DownloadFile", "Download from cloud services", "Download files from your connected cloud services.", "从云服务下载", "从你连接的云服务下载文件。"],
    ["UploadFile", "Upload to cloud services", "Upload files to your connected cloud services.", "上传到云服务", "把文件上传到你连接的云服务。"],
  ]),
  group("web", "Internet", "网络", [
    ["WebSearch", "Web search", "Search the internet for public and up-to-date information.", "联网搜索", "在互联网上搜索公开的最新信息。"],
    ["WebFetch", "Read web pages", "Fetch the content of a web page or image by URL.", "读取网页", "按网址获取网页或图片内容。"],
  ]),
  group("browser", "Browser", "浏览器", [
    ["browser_navigate", "Open web page", "Open a URL in the browser.", "打开网页", "在浏览器中打开网址。"],
    ["browser_navigate_back", "Go back", "Go back to the previous page.", "返回上一页", "返回浏览器的上一页。"],
    ["browser_tabs", "Manage tabs", "List, open, switch or close browser tabs.", "管理标签页", "列出、打开、切换或关闭浏览器标签页。"],
    ["browser_snapshot", "Read page structure", "Read the page structure to find buttons and fields.", "读取页面结构", "读取页面结构，用于查找按钮和输入框。"],
    ["browser_find", "Find on page", "Search the current page for text.", "在页面中查找", "在当前页面中查找文字。"],
    ["browser_take_screenshot", "Page screenshot", "Take a screenshot of the current page.", "网页截图", "截取当前网页的画面。"],
    ["browser_click", "Click", "Click an element on the page.", "点击", "点击页面上的元素。"],
    ["browser_hover", "Hover", "Move the pointer over an element.", "悬停", "把鼠标移到元素上方。"],
    ["browser_drag", "Drag", "Drag one element onto another.", "拖拽", "把一个元素拖到另一个元素上。"],
    ["browser_type", "Type text", "Type text into a field on the page.", "输入文字", "在页面输入框中输入文字。"],
    ["browser_press_key", "Press key", "Press a keyboard key on the page.", "按键", "在页面上按下键盘按键。"],
    ["browser_fill_form", "Fill form", "Fill several form fields at once.", "填写表单", "一次填写多个表单字段。"],
    ["browser_select_option", "Choose option", "Choose options from a dropdown.", "选择选项", "在下拉框中选择选项。"],
    ["browser_file_upload", "Upload file on page", "Choose files for an upload button on the page.", "网页上传文件", "为网页上的上传按钮选择文件。"],
    ["browser_handle_dialog", "Handle pop-up", "Accept or dismiss a browser pop-up dialog.", "处理弹窗", "确认或关闭浏览器弹出的对话框。"],
    ["browser_wait_for", "Wait for page", "Wait until text appears or disappears, or for a set time.", "等待页面", "等待文字出现或消失，或等待一段时间。"],
    ["browser_console_messages", "Read console logs", "Read the page's developer console messages.", "读取控制台日志", "读取网页开发者控制台中的消息。"],
    ["browser_run_code", "Run browser script", "Run a script that performs a whole web task in one step.", "运行浏览器脚本", "运行脚本，一步完成整个网页操作。"],
  ]),
  group("screen", "Screen & computers", "屏幕与电脑", [
    ["Computer", "Control cloud desktop", "Use mouse and keyboard on the cloud computer's desktop.", "操控云电脑桌面", "在云电脑桌面上使用鼠标和键盘。"],
    ["Screenshot", "Cloud desktop screenshot", "Take a screenshot of the cloud computer's desktop.", "云电脑截图", "截取云电脑桌面的画面。"],
    ["HostScreen", "Control your computer screen", "See and operate the screen of your linked personal computer.", "操控你的电脑屏幕", "查看并操作你已连接的个人电脑屏幕。"],
    ["request_box_help", "Ask you to take over", "Hand the cloud desktop to you for steps like sign-in or captchas.", "请你接管操作", "把云电脑桌面交给你完成登录、验证码等步骤。"],
    ["ListMachines", "List your devices", "List your registered computers and phones and whether they are online.", "列出你的设备", "列出你登记的电脑和手机及其在线状态。"],
    ["UpdateComputerNetworkPolicy", "Propose network rules", "Propose rules for which local network addresses the cloud computer may reach.", "建议网络规则", "建议云电脑可以访问哪些局域网地址。"],
  ]),
  group("helpers", "Helpers & collaboration", "帮手与协作", [
    ["Task", "Hand tasks to helpers", "Let the bot hand larger tasks to background helpers. Turning this off stops all delegation.", "把任务交给帮手", "允许机器人把较大的任务交给后台帮手。关闭后机器人不能再委派任务。"],
    ["CheckSubagent", "Check helper progress", "See how a background helper is doing.", "查看帮手进度", "查看后台帮手的进展。"],
    ["MessageSubagent", "Guide a helper", "Send a note to a running helper to change direction.", "指导帮手", "给正在工作的帮手发送提示，调整方向。"],
    ["StopSubagent", "Stop helpers", "Stop one or all running helpers.", "停止帮手", "停止一个或全部正在工作的帮手。"],
    ["WakeParent", "Wake main bot", "End a background run and wake the main bot to act.", "唤醒主机器人", "结束后台运行并唤醒主机器人处理。"],
    ["ReadTranscript", "Read conversation history", "Read the visible history of a helper or another of your bots.", "读取对话记录", "读取帮手或你其他机器人的可见对话记录。"],
    ["SendToAgent", "Message other bots", "Send a message to another of your bots or a group chat.", "给其他机器人发消息", "给你的其他机器人或群聊发送消息。"],
    ["ListAgents", "List your bots", "List all your active bots.", "列出你的机器人", "列出你所有活跃的机器人。"],
    ["ReadAgentActivity", "Read other bots' activity", "Read recent activity summaries of your other bots.", "查看其他机器人动态", "查看你其他机器人的近期动态摘要。"],
    ["CreateAgent", "Create bot", "Create a new bot with its own chat.", "创建机器人", "创建一个带独立对话的新机器人。"],
    ["UpdateAgent", "Edit bot details", "Change a bot's name, title, icon or color.", "修改机器人资料", "修改机器人的名称、头衔、图标或颜色。"],
    ["CreateGroupTask", "Create group task", "Add a task to the group's task board.", "创建群组任务", "在群组任务板上添加任务。"],
    ["ListGroupTasks", "List group tasks", "List tasks on the group's task board.", "列出群组任务", "列出群组任务板上的任务。"],
    ["ClaimGroupTask", "Claim group task", "Take an open task on the group's board.", "认领群组任务", "认领群组任务板上的待办任务。"],
    ["UpdateGroupTask", "Update group task", "Change the status or note of a claimed task.", "更新群组任务", "修改已认领任务的状态或备注。"],
    ["DelegateGroupWork", "Assign group work", "Coordinator assigns subtasks to group members.", "分派群组工作", "由协调者把子任务分派给群组成员。"],
    ["ReportGroupWork", "Report group work", "Report progress or results of an assigned task.", "汇报群组工作", "汇报所分派任务的进展或结果。"],
    ["ReviewGroupStage", "Review group stage", "Coordinator reviews a stage of the group goal.", "评审群组阶段", "由协调者评审群组目标的某个阶段。"],
    ["SetGroupGoal", "Set group goal", "Coordinator sets the group's shared goal and milestones.", "设定群组目标", "由协调者设定群组共同目标与里程碑。"],
    ["UpdateGroupMemory", "Update group notes", "Coordinator updates the group's shared notes.", "更新群组笔记", "由协调者更新群组共享笔记。"],
  ]),
  group("messages", "Messages & chats", "消息与对话", [
    ["ReactToMessage", "React to message", "Add an emoji reaction to your message.", "回应消息", "为你的消息添加表情回应。"],
    ["ReadChannelAttachment", "Read attachments", "Open files and images shared in the chat.", "读取附件", "打开对话中分享的文件和图片。"],
    ["DraftExternalMessage", "Draft email or Slack message", "Show a draft for you to review before it is sent.", "起草邮件或 Slack 消息", "先展示草稿，由你确认后再发送。"],
    ["RequestUserForm", "Ask you to fill a form", "Show a secure form when a web page needs your details.", "请你填写表单", "网页需要你的信息时展示安全表单。"],
    ["RemapUserFormTargets", "Fix form autofill", "Point form autofill at the right fields when it missed.", "修正表单填充", "自动填充没对上时，重新指定表单字段。"],
    ["CreateChannel", "Create group chat", "Create a group chat with one or more of your bots.", "创建群聊", "为你的一个或多个机器人创建群聊。"],
    ["UpdateChannel", "Change group members", "Add or remove bots in a group chat.", "调整群聊成员", "在群聊中添加或移除机器人。"],
    ["DisconnectChannel", "Disconnect channel", "Disconnect one of the bot's channel connections.", "断开渠道", "断开机器人的某个渠道连接。"],
    ["ListSections", "List sidebar sections", "List your sidebar sections.", "列出侧栏分区", "列出你的侧栏分区。"],
  ]),
  group("imessage", "Messages on Mac", "Mac 信息", [
    ["CheckIMessagePermissions", "Check Messages permissions", "Check which macOS permissions Messages access has.", "检查信息权限", "检查访问「信息」所需的 macOS 权限。"],
    ["FindIMessageChats", "Find chats", "Find chats in Messages by name or participant.", "查找会话", "按名称或参与者查找「信息」中的会话。"],
    ["ChatItems", "Read chat", "Read a conversation in Messages.", "读取会话", "读取「信息」中的一个会话。"],
    ["SearchIMessages", "Search messages", "Search all your Messages history.", "搜索信息", "搜索你全部的「信息」记录。"],
    ["IMessageActivity", "Message activity", "Count messages per chat over a period.", "信息活跃度", "统计一段时间内每个会话的消息数量。"],
    ["FetchIMessageAttachment", "Get attachment", "Fetch an attachment from Messages.", "获取附件", "获取「信息」中的附件。"],
    ["SendIMessage", "Send iMessage", "Send a message from your Mac as you.", "发送 iMessage", "以你的身份从 Mac 发送信息。"],
    ["FindContacts", "Find contacts", "Look up people in Contacts on your Mac.", "查找联系人", "在 Mac「通讯录」中查找联系人。"],
  ]),
  group("memory", "Memory, skills & routines", "记忆、技能与例行任务", [
    ["RecallMemory", "Recall memory", "Look up things the bot remembered earlier.", "回忆记忆", "查找机器人之前记住的内容。"],
    ["UpdateMemory", "Update memory", "Remember, change or forget facts about you.", "更新记忆", "记住、修改或忘记关于你的信息。"],
    ["ListMemory", "List memory", "List the facts the bot remembers.", "列出记忆", "列出机器人记住的信息。"],
    ["RetireMemory", "Retire memory", "Retire an outdated memory (recoverable).", "停用记忆", "停用过时的记忆（可恢复）。"],
    ["ReadSkill", "Read skill", "Load the instructions of a skill.", "读取技能", "加载某个技能的说明。"],
    ["UpdateSkill", "Edit skills", "Create, update or remove reusable skills.", "编辑技能", "新建、更新或删除可复用技能。"],
    ["UpdateRoutine", "Manage routines", "Create, edit, pause or delete scheduled and event-triggered routines.", "管理例行任务", "新建、编辑、暂停或删除定时及事件触发的例行任务。"],
    ["UpdateProfile", "Edit bot profile", "Change this bot's name, title, summary or preferences.", "修改机器人资料", "修改本机器人的名称、头衔、简介或偏好。"],
    ["UpdateAvatar", "Change avatar", "View, set or remove the bot's photo avatar.", "更换头像", "查看、设置或移除机器人的照片头像。"],
    ["CreateBotShareJson", "Create bot template", "Create a private template draft from this bot.", "创建机器人模板", "把本机器人做成私有模板草稿。"],
  ]),
  group("goals", "Goals & to-dos", "目标与待办", [
    ["CreateOutcome", "Create goal or note", "Create a goal, note, idea, to-do or one-time reminder.", "创建目标或笔记", "创建目标、笔记、想法、待办或一次性提醒。"],
    ["UpdateOutcome", "Update goal", "Edit, pause or reschedule a goal.", "更新目标", "编辑、暂停或重新安排目标。"],
    ["CloseOutcome", "Close goal", "Close a tracked goal with a final summary.", "关闭目标", "关闭跟踪中的目标并记录总结。"],
    ["QueryOutcomes", "Search goals", "Search goals, notes and to-dos.", "搜索目标", "搜索目标、笔记和待办。"],
    ["TrackOutcome", "Track goal", "Start tracking ongoing work for you.", "跟踪目标", "开始为你跟踪一项进行中的工作。"],
    ["CreateTodo", "Create to-do", "Add a to-do you asked for.", "创建待办", "添加你要求的待办事项。"],
    ["SuggestTodo", "Suggest to-do", "Suggest a to-do for you to accept or decline.", "建议待办", "建议一条待办，由你决定是否接受。"],
    ["TodoWrite", "Bot work checklist", "Keep the bot's own working checklist.", "机器人工作清单", "维护机器人自己的工作清单。"],
  ]),
  group("plugins", "Plugin management", "插件管理", [
    ["SearchPlugins", "Search plugins", "Search the plugin catalog.", "搜索插件", "搜索插件目录。"],
    ["GetPlugin", "Plugin details", "View details of a plugin.", "查看插件详情", "查看某个插件的详细信息。"],
    ["InstallPlugin", "Install plugin", "Install a plugin from the catalog.", "安装插件", "从目录安装插件。"],
    ["UninstallPlugin", "Uninstall plugin", "Remove an installed plugin.", "卸载插件", "移除已安装的插件。"],
    ["AddMcpServer", "Add MCP server", "Add a custom MCP server after you confirm.", "添加 MCP 服务", "经你确认后添加自定义 MCP 服务。"],
    ["UninstallMcpServer", "Remove MCP server", "Remove a custom MCP server.", "移除 MCP 服务", "移除自定义 MCP 服务。"],
    ["AuthenticateMcpServer", "Sign in to MCP server", "Start sign-in or request access for an MCP server.", "登录 MCP 服务", "为 MCP 服务发起登录或申请访问。"],
    ["GetMcpServerStatus", "MCP server status", "Check the connection state of MCP servers.", "MCP 服务状态", "查看 MCP 服务的连接状态。"],
    ["RestartMcpServers", "Restart MCP servers", "Reconnect and restart MCP servers.", "重启 MCP 服务", "重新连接并重启 MCP 服务。"],
    ["SetMcpInstructions", "Set connector instructions", "Save your usage preferences for a connector.", "设置连接器说明", "保存你对某个连接器的使用偏好。"],
    ["RenameMcpAccount", "Rename account", "Rename an account linked to an MCP server.", "重命名账号", "重命名 MCP 服务关联的账号。"],
    ["RemoveMcpAccount", "Remove account", "Sign out and remove an account from an MCP server.", "移除账号", "退出并移除 MCP 服务中的某个账号。"],
  ]),
  group("privacy", "Passwords, location & usage", "密码、位置与用量", [
    ["GetCredentialProviderStatus", "Password manager status", "Check your linked Bitwarden and 1Password vaults.", "密码管理器状态", "检查你连接的 Bitwarden 和 1Password 密码库。"],
    ["ListCredentials", "Search saved logins", "Find saved logins by site or name, without revealing passwords.", "搜索已保存登录", "按网站或名称查找已保存的登录项，不显示密码。"],
    ["RequestCredentialReadApproval", "Request password access", "Ask you to approve reading a saved login.", "申请读取密码", "请你批准读取某个已保存的登录项。"],
    ["ReadCredential", "Use approved login", "Use a login you approved for short-lived autofill.", "使用已授权登录", "使用你批准的登录项进行短时自动填充。"],
    ["RequestCookieOriginApproval", "Request browser cookies", "Ask you to approve importing Chrome cookies for chosen sites.", "申请浏览器 Cookie", "请你批准为指定网站导入 Chrome Cookie。"],
    ["GetUserLocation", "Get your location", "Read the location you most recently shared.", "获取你的位置", "读取你最近共享的位置。"],
    ["GetTokenUsage", "Check token usage", "View the workspace's token usage.", "查看 Token 用量", "查看工作区的 Token 用量。"],
  ]),
  group(
    "enterprise",
    "Enterprise collaboration & templates",
    "企业协作与模板",
    [
      ["SearchEnterpriseTemplates", "Search templates", "Search approved enterprise templates.", "搜索模板", "搜索已审批的企业模板。"],
      ["GetEnterpriseTemplate", "Template details", "View the full details of an enterprise template.", "查看模板详情", "查看企业模板的完整内容。"],
      ["InstallEnterpriseTemplate", "Install template", "Install an approved enterprise template.", "安装模板", "安装已审批的企业模板。"],
      ["InvokeEnterpriseTemplate", "Run template", "Run a task with an approved enterprise template.", "运行模板", "用已审批的企业模板执行任务。"],
      ["InstallEnterpriseSkill", "Install enterprise skill", "Install an approved enterprise skill.", "安装企业技能", "安装已审批的企业技能。"],
      ["ListProjectSeats", "List project seats", "List mutually approved primary bots and resource labels for an enterprise project.", "查看项目席位", "查看企业项目中互相授权的主机器人与资源标签。"],
      ["ReadProjectMessage", "Read project message", "Read an addressed project message using the wake-up message ID and grant version.", "读取项目消息", "按唤醒消息 ID 与授权版本读取发给本主机器人的项目消息。"],
      ["SendProjectMessage", "Send project message", "Post an approved project summary and address a peer in the project room.", "发送项目消息", "在项目群发布经授权的项目摘要并提醒协作方。"],
      ["AssignProjectTask", "Assign project task", "Assign low-risk summary work to a mutually approved primary bot.", "派发项目任务", "向互相授权的主机器人派发低风险摘要类任务。"],
      ["ReportProjectProgress", "Report project progress", "Report a brief progress summary for an incoming project task.", "汇报项目进度", "为已接收的项目任务汇报简短进度摘要。"],
      ["SubmitProjectDeliverable", "Submit project deliverable", "Deliver a summary for an assigned project task.", "提交项目成果", "为已分配的项目任务提交交付摘要。"],
      ["ReviewProjectDeliverable", "Review project deliverable", "Accept or request rework for the latest project delivery when authorized.", "验收项目成果", "在获授权时对最新项目交付执行验收通过或退回返工。"],
      ["ProjectSpaceListSeats", "List project space seats", "List primary-bot seats and mention handles in a project space.", "查看项目空间席位", "查看项目空间中的主机器人席位与 @ 句柄。"],
      ["ProjectSpaceAssignTask", "Assign project space task", "Assign a cross-instance task card to an authorized seat in a project chat.", "派发项目空间任务", "在项目群中向已授权席位派发跨实例任务卡。"],
      ["ProjectSpaceSubmitDeliverable", "Submit project space deliverable", "Submit a structured deliverable card with summary and authorized evidence.", "提交项目空间成果", "提交包含摘要与已授权证据的结构化成果卡。"],
      ["ProjectSpaceReviewDeliverable", "Review project space deliverable", "Accept, request rework on, or reject a submitted project deliverable.", "验收项目空间成果", "对已提交的项目成果卡执行验收通过、要求返工或驳回。"],
      ["ProjectSpaceListKnowledge", "List project knowledge", "List files stored in an enterprise project space knowledge base.", "列出项目知识库", "列出企业项目空间知识库中存储的文件。"],
      ["ProjectSpaceReadKnowledge", "Read project knowledge", "Read text or download files from an enterprise project space knowledge base.", "读取项目知识库", "读取企业项目空间知识库中的文本或下载文件到工作区。"],
    ],
    true,
  ),
];
