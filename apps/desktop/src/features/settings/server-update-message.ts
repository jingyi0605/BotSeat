import type { Locale } from "../../lib/theme";

const VERSION = String.raw`(\d+\.\d+\.\d+(?:-[0-9A-Za-z.-]+)?)`;

interface MessageRule {
  pattern: RegExp;
  zh: (match: RegExpExecArray) => string;
}

const SERVER_MESSAGE_RULES: readonly MessageRule[] = [
  {
    pattern: /^Updates this connected server$/,
    zh: () => "用于更新当前连接的服务器",
  },
  {
    pattern: /^Run botseat start on the server to enable updates from the app\.$/,
    zh: () => "请在服务器上运行 botseat start，以启用从应用内更新。",
  },
  {
    pattern: /^Waiting for the server updater to reconnect…$/,
    zh: () => "正在等待服务器更新器重新连接…",
  },
  {
    pattern: /^Update requested\. Waiting for the server updater…$/,
    zh: () => "已请求更新，正在等待服务器更新器…",
  },
  {
    pattern: /^Choose a newer server release\.$/,
    zh: () => "请选择更新的服务器版本。",
  },
  {
    pattern: /^Choose a newer stable server release\.$/,
    zh: () => "请选择更新的稳定版服务器版本。",
  },
  {
    pattern: /^A server update is already in progress\.$/,
    zh: () => "服务器更新已在进行中。",
  },
  {
    pattern: /^Only targetVersion is accepted\.$/,
    zh: () => "仅接受 targetVersion。",
  },
  {
    pattern: /^Sign in to update this server\.$/,
    zh: () => "请登录后再更新此服务器。",
  },
  {
    pattern: /^Starting the server updater…$/,
    zh: () => "正在启动服务器更新器…",
  },
  {
    pattern: /^The server updater stopped\. Retry the update\.$/,
    zh: () => "服务器更新器已停止，请重试更新。",
  },
  {
    pattern: /^The server requested an invalid update version\.$/,
    zh: () => "服务器请求了无效的更新版本。",
  },
  {
    pattern: /^Update accepted; it will continue if this window closes$/,
    zh: () => "已接受更新；关闭此窗口后更新仍会继续",
  },
  {
    pattern: /^Checking the latest BotSeat release$/,
    zh: () => "正在检查最新的 BotSeat 版本",
  },
  {
    pattern: new RegExp(String.raw`^Downloading and verifying BotSeat ${VERSION} command-line tools$`),
    zh: (m) => `正在下载并校验 BotSeat ${m[1]} 命令行工具`,
  },
  {
    pattern: new RegExp(String.raw`^Downloading and verifying BotSeat ${VERSION}$`),
    zh: (m) => `正在下载并校验 BotSeat ${m[1]}`,
  },
  {
    pattern: new RegExp(String.raw`^Pulling BotSeat ${VERSION} container images$`),
    zh: (m) => `正在拉取 BotSeat ${m[1]} 容器镜像`,
  },
  {
    pattern: new RegExp(String.raw`^Backing up the BotSeat database before ${VERSION}$`),
    zh: (m) => `正在备份更新前的 BotSeat 数据库（${m[1]}）`,
  },
  {
    pattern: /^Restarting the server, worker, and computer$/,
    zh: () => "正在重启服务器、worker 和电脑",
  },
  {
    pattern: new RegExp(String.raw`^BotSeat ${VERSION} passed its readiness checks$`),
    zh: (m) => `BotSeat ${m[1]} 已通过就绪检查`,
  },
  {
    pattern: new RegExp(String.raw`^Installing BotSeat ${VERSION} command-line tools$`),
    zh: (m) => `正在安装 BotSeat ${m[1]} 命令行工具`,
  },
  {
    pattern: new RegExp(String.raw`^BotSeat ${VERSION} and its command-line tools are up to date$`),
    zh: (m) => `BotSeat ${m[1]} 及其命令行工具均为最新版本`,
  },
  {
    pattern: new RegExp(String.raw`^BotSeat ${VERSION} is already installed$`),
    zh: (m) => `BotSeat ${m[1]} 已安装`,
  },
  {
    pattern: new RegExp(String.raw`^BotSeat and its command-line tools are now running ${VERSION}\.$`),
    zh: (m) => `BotSeat 及其命令行工具现在运行 ${m[1]}。`,
  },
  {
    pattern: new RegExp(String.raw`^BotSeat is now running ${VERSION}\.$`),
    zh: (m) => `BotSeat 现在运行 ${m[1]}。`,
  },
  {
    pattern: new RegExp(String.raw`^Updating BotSeat ${VERSION} → ${VERSION}…$`),
    zh: (m) => `正在更新 BotSeat ${m[1]} → ${m[2]}…`,
  },
  {
    pattern: /^The update failed; restoring the previous BotSeat configuration$/,
    zh: () => "更新失败；正在恢复之前的 BotSeat 配置",
  },
  {
    pattern: new RegExp(
      String.raw`^Refusing prerelease ${VERSION} on the stable channel\. Use --allow-prerelease to opt in\.$`,
    ),
    zh: (m) => `稳定通道不接受预发布版本 ${m[1]}。如需使用，请添加 --allow-prerelease。`,
  },
  {
    pattern: new RegExp(
      String.raw`^Refusing to downgrade BotSeat ${VERSION} to ${VERSION}\. Use --allow-downgrade only for an intentional recovery\.$`,
    ),
    zh: (m) => `拒绝将 BotSeat 从 ${m[1]} 降级到 ${m[2]}。仅在有意恢复时才使用 --allow-downgrade。`,
  },
  {
    pattern:
      /^Update failed and the previous Compose configuration was restored; the running services were never stopped: ([\s\S]+)$/,
    zh: (m) => `更新失败，已恢复之前的 Compose 配置；正在运行的服务从未被停止：${m[1]}`,
  },
  {
    pattern:
      /^Update failed and the previous Compose configuration was restored and restarted: ([\s\S]+)$/,
    zh: (m) => `更新失败，已恢复之前的 Compose 配置并重启服务：${m[1]}`,
  },
  {
    pattern:
      /^Update failed and the previous Compose configuration was restored, but it could not be restarted: ([\s\S]+)$/,
    zh: (m) => `更新失败，已恢复之前的 Compose 配置，但无法重启服务：${m[1]}`,
  },
];

/**
 * Localize known server/CLI English update status strings when running in Chinese,
 * keeping unknown messages verbatim so diagnostic details are never hidden.
 */
export function localizeServerUpdateMessage(
  message: string | null | undefined,
  locale: Locale,
): string | null {
  const trimmed = message?.trim();
  if (!trimmed) return null;
  if (!locale.toLowerCase().startsWith("zh")) return trimmed;
  for (const rule of SERVER_MESSAGE_RULES) {
    const match = rule.pattern.exec(trimmed);
    if (match) return rule.zh(match);
  }
  return trimmed;
}

export interface ServerUpdateMilestone {
  step: number | null;
  title: string;
  rollingBack: boolean;
}

const CLI_DOWNLOAD_PATTERN = new RegExp(
  String.raw`^Downloading and verifying BotSeat ${VERSION} command-line tools$`,
);

/** Map a server update phase + message to OutcomeGo-aligned 5-step progress milestones. */
export function resolveServerUpdateMilestone(
  phase: string | null | undefined,
  message: string | null | undefined,
  locale: Locale,
): ServerUpdateMilestone {
  const zh = locale.toLowerCase().startsWith("zh");
  const pick = (en: string, cn: string) => (zh ? cn : en);

  if (phase === "rolling-back") {
    return {
      step: null,
      title: pick("Restoring the previous version", "正在恢复之前的版本"),
      rollingBack: true,
    };
  }
  if (phase === "updating-cli" && message && CLI_DOWNLOAD_PATTERN.test(message.trim())) {
    return {
      step: 0,
      title: pick("Preparing command-line tools", "正在准备命令行工具"),
      rollingBack: false,
    };
  }
  switch (phase) {
    case "queued":
    case "pending":
    case "checking":
      return { step: 0, title: pick("Preparing update", "正在准备更新"), rollingBack: false };
    case "downloading":
      return { step: 1, title: pick("Verifying the release", "正在校验发布包"), rollingBack: false };
    case "pulling":
      return { step: 1, title: pick("Downloading update", "正在下载更新"), rollingBack: false };
    case "backing-up":
      return { step: 2, title: pick("Protecting your data", "正在保护你的数据"), rollingBack: false };
    case "restarting":
      return { step: 3, title: pick("Restarting services", "正在重启服务"), rollingBack: false };
    case "verifying":
      return { step: 4, title: pick("Checking server health", "正在检查服务器健康状态"), rollingBack: false };
    case "updating-cli":
      return { step: 4, title: pick("Finishing up", "正在收尾"), rollingBack: false };
    case "complete":
      return { step: 5, title: pick("Update complete", "更新完成"), rollingBack: false };
    default:
      return { step: null, title: pick("Update in progress", "更新进行中"), rollingBack: false };
  }
}

export function formatBusyBotsNotice(botNames: string[], locale: Locale): string {
  const zh = locale.toLowerCase().startsWith("zh");
  const names = botNames.filter((n) => n.trim().length > 0);
  if (zh) {
    const joined = names.length > 0 ? names.join("、") : "智能体";
    return `${joined} 仍在工作。所有智能体完成后即可更新。`;
  }
  const joined = names.length > 0 ? names.join(", ") : "An agent";
  const verb = names.length > 1 ? "are" : "is";
  return `${joined} ${verb} still working. Update will be available when every agent is done.`;
}
