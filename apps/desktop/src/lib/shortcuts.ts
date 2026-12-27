export type ShortcutPlatform = "macos" | "windows" | "linux";

export interface KeyboardShortcutsView {
  bindings: Record<string, string>;
  screenbotShortcut: string;
  recording: boolean;
}

export interface ShortcutValidationResult {
  ok: boolean;
  normalized?: string;
  code?: "INVALID_INPUT" | "SHORTCUT_CONFLICT";
  message?: string;
}

export const DEFAULT_IN_APP_SHORTCUTS: Record<string, string> = {
  globalSearch: "CmdOrCtrl+K",
  toggleSidebar: "CmdOrCtrl+\\",
  toggleInspector: "CmdOrCtrl+Shift+I",
  quickCapture: "CmdOrCtrl+Shift+G",
  newChat: "CmdOrCtrl+N",
  openSettings: "CmdOrCtrl+,",
  stopActiveBranch: "CmdOrCtrl+Shift+.",
  dictation: "CmdOrCtrl+Shift+D",
  prevBot: "CmdOrCtrl+[",
  nextBot: "CmdOrCtrl+]",
};

export function detectShortcutPlatform(): ShortcutPlatform {
  if (typeof navigator === "undefined") return "linux";
  // Entry pages initially mark the document as macOS, before the host reports its capabilities.
  const platform = navigator.platform ?? "";
  if (/^Win/i.test(platform)) return "windows";
  if (/^Mac/i.test(platform)) return "macos";
  const ua = navigator.userAgent ?? "";
  if (/Windows/i.test(ua)) return "windows";
  if (/Mac/i.test(ua)) return "macos";
  return "linux";
}

function normalizePrimaryKey(raw: string): string {
  const lower = raw.toLowerCase();
  if (lower === "esc" || lower === "escape") return "Escape";
  if (lower === "space" || lower === " ") return "Space";
  if (lower === "tab") return "Tab";
  if (lower === "enter" || lower === "return") return "Enter";
  if (lower === "comma") return ",";
  if (lower === "period") return ".";
  if (lower === "backslash") return "\\";
  return raw.toUpperCase();
}

function isFunctionKey(key: string): boolean {
  if (!/^F\d{1,2}$/.test(key)) return false;
  const n = Number(key.slice(1));
  return n >= 1 && n <= 24;
}

interface Parsed {
  cmd: boolean;
  ctrl: boolean;
  alt: boolean;
  shift: boolean;
  meta: boolean;
  key: string;
}

function parseBinding(raw: string, platform: ShortcutPlatform): Parsed | string {
  const trimmed = raw.trim();
  if (!trimmed) return "Shortcut binding cannot be empty";
  if (trimmed.toLowerCase() === "doublecommand") {
    return { cmd: true, ctrl: false, alt: false, shift: false, meta: false, key: "DOUBLE_COMMAND" };
  }

  let cmd = false;
  let ctrl = false;
  let alt = false;
  let shift = false;
  let meta = false;
  let key: string | null = null;

  for (const part of trimmed
    .split("+")
    .map((p) => p.trim())
    .filter(Boolean)) {
    const low = part.toLowerCase();
    if (low === "cmdorctrl" || low === "commandorcontrol") {
      if (platform === "macos") cmd = true;
      else ctrl = true;
    } else if (low === "cmd" || low === "command") {
      cmd = true;
    } else if (low === "ctrl" || low === "control") {
      ctrl = true;
    } else if (low === "alt" || low === "option") {
      alt = true;
    } else if (low === "shift") {
      shift = true;
    } else if (low === "super" || low === "win" || low === "meta") {
      meta = true;
    } else {
      if (key) return "Shortcut must contain exactly one primary key";
      key = normalizePrimaryKey(part);
    }
  }

  if (!key) return "Shortcut must specify a primary key";
  if (!(cmd || ctrl || alt || meta) && !isFunctionKey(key)) {
    return "Shortcut must include a modifier key (Cmd/Ctrl/Alt)";
  }
  return { cmd, ctrl, alt, shift, meta, key };
}

function canonical(parsed: Parsed, platform: ShortcutPlatform): string {
  if (parsed.key === "DOUBLE_COMMAND") return "DoubleCommand";
  const parts: string[] = [];
  if (platform === "macos") {
    if (parsed.cmd) parts.push("Cmd");
    if (parsed.ctrl) parts.push("Ctrl");
    if (parsed.alt) parts.push("Alt");
    if (parsed.shift) parts.push("Shift");
    if (parsed.meta) parts.push("Super");
  } else {
    if (parsed.ctrl) parts.push("Ctrl");
    if (parsed.alt) parts.push("Alt");
    if (parsed.shift) parts.push("Shift");
    if (parsed.cmd || parsed.meta) parts.push("Super");
  }
  parts.push(parsed.key);
  return parts.join("+");
}

/**
 * Mirrors Rust `shortcuts::validate_shortcut_binding` so both Hosted Web fallback
 * and instant Desktop UI feedback enforce identical OS reserved key, Windows AltGr,
 * ScreenBot conflict, and sibling binding rules.
 */
export function validateShortcutClient(
  action: string,
  rawBinding: string,
  existing: Record<string, string>,
  screenbotShortcut: string,
  platform: ShortcutPlatform = detectShortcutPlatform(),
): ShortcutValidationResult {
  const parsed = parseBinding(rawBinding, platform);
  if (typeof parsed === "string") {
    return { ok: false, code: "INVALID_INPUT", message: parsed };
  }
  if (parsed.key === "DOUBLE_COMMAND") {
    if (action === "screenbot") {
      return { ok: true, normalized: "DoubleCommand" };
    }
    return {
      ok: false,
      code: "INVALID_INPUT",
      message: "DoubleCommand is reserved exclusively for ScreenBot",
    };
  }

  if (platform === "macos") {
    const macReserved = new Set(["A", "C", "V", "X", "Z", "Q", "W", "H", "M", "Tab", "Space"]);
    if (parsed.cmd && !parsed.ctrl && !parsed.alt && !parsed.shift && macReserved.has(parsed.key)) {
      return {
        ok: false,
        code: "INVALID_INPUT",
        message: `macOS system shortcut Cmd+${parsed.key} cannot be overridden`,
      };
    }
    if (
      parsed.cmd &&
      parsed.shift &&
      !parsed.ctrl &&
      !parsed.alt &&
      (parsed.key === "3" || parsed.key === "4" || parsed.key === "5")
    ) {
      return {
        ok: false,
        code: "INVALID_INPUT",
        message: `macOS screenshot shortcut Cmd+Shift+${parsed.key} is reserved`,
      };
    }
  } else {
    const editReserved = new Set(["A", "C", "V", "X", "Z"]);
    if (parsed.ctrl && !parsed.alt && !parsed.shift && editReserved.has(parsed.key)) {
      return {
        ok: false,
        code: "INVALID_INPUT",
        message: `System editing shortcut Ctrl+${parsed.key} cannot be overridden`,
      };
    }
    if (parsed.alt && !parsed.ctrl && (parsed.key === "F4" || parsed.key === "Tab")) {
      return {
        ok: false,
        code: "INVALID_INPUT",
        message: `System window shortcut Alt+${parsed.key} is reserved`,
      };
    }
    if (parsed.meta) {
      return {
        ok: false,
        code: "INVALID_INPUT",
        message: "OS Super/Win modifier combinations are reserved",
      };
    }
    // Windows AltGr conflict: Ctrl+Alt(+Shift)+<printable> collides with international layouts
    if (platform === "windows" && parsed.ctrl && parsed.alt && parsed.key.length === 1) {
      return {
        ok: false,
        code: "INVALID_INPUT",
        message: "Ctrl+Alt+<key> conflicts with Windows AltGr international input",
      };
    }
  }

  const normalized = canonical(parsed, platform);

  if (action !== "screenbot") {
    const sbParsed = parseBinding(screenbotShortcut, platform);
    if (
      typeof sbParsed !== "string" &&
      canonical(sbParsed, platform).toLowerCase() === normalized.toLowerCase()
    ) {
      return {
        ok: false,
        code: "SHORTCUT_CONFLICT",
        message: `Shortcut ${normalized} conflicts with ScreenBot trigger`,
      };
    }
  }

  for (const [otherAction, otherRaw] of Object.entries(existing)) {
    if (otherAction === action) continue;
    const otherParsed = parseBinding(otherRaw, platform);
    if (
      typeof otherParsed !== "string" &&
      canonical(otherParsed, platform).toLowerCase() === normalized.toLowerCase()
    ) {
      return {
        ok: false,
        code: "SHORTCUT_CONFLICT",
        message: `Shortcut ${normalized} is already assigned to '${otherAction}'`,
      };
    }
  }

  return { ok: true, normalized };
}

export function formatKeyboardEventToBinding(
  event: KeyboardEvent,
  platform: ShortcutPlatform = detectShortcutPlatform(),
): string | null {
  const ignored = new Set(["Control", "Shift", "Alt", "Meta"]);
  if (ignored.has(event.key)) return null;

  const parts: string[] = [];
  if (platform === "macos") {
    if (event.metaKey) parts.push("Cmd");
    if (event.ctrlKey) parts.push("Ctrl");
    if (event.altKey) parts.push("Alt");
    if (event.shiftKey) parts.push("Shift");
  } else {
    if (event.ctrlKey) parts.push("Ctrl");
    if (event.altKey) parts.push("Alt");
    if (event.shiftKey) parts.push("Shift");
    if (event.metaKey) parts.push("Super");
  }

  const key = event.key === " " ? "Space" : normalizePrimaryKey(event.key);
  parts.push(key);
  return parts.join("+");
}

/**
 * Matches a live DOM KeyboardEvent against a persisted binding string
 * (such as `CmdOrCtrl+K` or `Cmd+Shift+I`), honoring the active platform.
 */
export function matchesShortcutBinding(
  event: KeyboardEvent,
  rawBinding: string | undefined,
  platform: ShortcutPlatform = detectShortcutPlatform(),
): boolean {
  if (!rawBinding) return false;
  const parsed = parseBinding(rawBinding, platform);
  if (typeof parsed === "string" || parsed.key === "DOUBLE_COMMAND") return false;

  const eventKey = event.key === " " ? "Space" : normalizePrimaryKey(event.key);
  if (eventKey.toLowerCase() !== parsed.key.toLowerCase()) return false;

  if (platform === "macos") {
    return (
      event.metaKey === parsed.cmd &&
      event.ctrlKey === parsed.ctrl &&
      event.altKey === parsed.alt &&
      event.shiftKey === parsed.shift
    );
  }
  return (
    event.ctrlKey === parsed.ctrl &&
    event.altKey === parsed.alt &&
    event.shiftKey === parsed.shift &&
    event.metaKey === (parsed.meta || parsed.cmd)
  );
}

export function formatBindingForDisplay(
  rawBinding: string | undefined,
  platform: ShortcutPlatform = detectShortcutPlatform(),
): string {
  if (!rawBinding) return "";
  if (platform === "macos") {
    return rawBinding
      .replace(/CmdOrCtrl\+/gi, "⌘")
      .replace(/Cmd\+/gi, "⌘")
      .replace(/Shift\+/gi, "⇧")
      .replace(/Alt\+/gi, "⌥")
      .replace(/Ctrl\+/gi, "⌃");
  }
  return rawBinding.replace(/CmdOrCtrl\+/gi, "Ctrl+");
}
