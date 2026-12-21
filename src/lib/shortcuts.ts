export type ShortcutKey = "shortcutToggleWindow" | "shortcutFocusMode" | "shortcutPin";

declare global {
  interface NavigatorUAData {
    platform?: string;
  }

  interface Navigator {
    userAgentData?: NavigatorUAData;
  }
}

function platformIncludes(name: string): boolean {
  const platform = navigator.userAgentData?.platform || navigator.userAgent;
  return platform.toLowerCase().includes(name);
}

export const isMac = () => platformIncludes("mac");
export const isWindows = () => platformIncludes("windows");

export function isWindowShortcut(key: ShortcutKey): boolean {
  return isWindows() && key !== "shortcutToggleWindow";
}

export function keyEventToShortcut(event: KeyboardEvent): string | null {
  const { key, ctrlKey, metaKey, altKey, shiftKey } = event;
  if (["Control", "Alt", "Shift", "Meta"].includes(key)) return null;
  if (!ctrlKey && !metaKey && !altKey && !shiftKey) return null;

  const parts: string[] = [];
  if (isMac()) {
    if (metaKey) parts.push("CmdOrCtrl");
    if (ctrlKey) parts.push("Control");
  } else {
    if (ctrlKey) parts.push("CmdOrCtrl");
    if (metaKey) parts.push("Super");
  }
  if (altKey) parts.push("Alt");
  if (shiftKey) parts.push("Shift");

  if (key === " ") parts.push("Space");
  else if (key === "+") parts.push(event.code);
  else parts.push(key.length === 1 ? key.toUpperCase() : key);
  return parts.join("+");
}

const WINDOWS_MODIFIER_ALIASES: Record<string, string> = {
  cmdorctrl: "ctrl",
  cmdorcontrol: "ctrl",
  commandorctrl: "ctrl",
  commandorcontrol: "ctrl",
  control: "ctrl",
  cmd: "super",
  command: "super",
  meta: "super",
  win: "super",
  option: "alt",
};

function normalizeWindowsShortcut(shortcut: string): string {
  const parts = shortcut.toLowerCase().split("+").map((part) => part.trim());
  const key = parts.pop()?.replace(/^key([a-z])$|^digit([0-9])$/, "$1$2");
  const modifiers = new Set(parts.map((part) => WINDOWS_MODIFIER_ALIASES[part] ?? part));
  return [...modifiers].sort().concat(key ?? "").join("+");
}

export function shortcutsMatch(saved: string, captured: string): boolean {
  if (!saved) return false;
  if (!isWindows()) return saved === captured;
  return normalizeWindowsShortcut(saved) === normalizeWindowsShortcut(captured);
}
