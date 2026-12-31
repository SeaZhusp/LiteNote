import { useCallback, useEffect, useLayoutEffect, useRef, useState } from "react";
import { createPortal } from "react-dom";
import { invoke } from "@tauri-apps/api/core";
import { useWindowBlur } from "@/hooks/useWindowBlur";
import { listen } from "@tauri-apps/api/event";
import { open as openDialog } from "@tauri-apps/plugin-dialog";
import type { Locale, LocaleMode } from "@/i18n";
import type { MessageKey } from "@/i18n/messages";
import { t } from "@/i18n";
import { DEFAULT_SETTINGS, flushTodoWrites, type ThemeId } from "@/lib/db";
import { isMac, isWindows, keyEventToShortcut, shortcutsMatch, type ShortcutKey } from "@/lib/shortcuts";
import { TODO_COLOR_IMPORTANCE_ORDER, TODO_COLOR_LABEL, completedCheckColor, todoColorToken, type TodoPriorityRingWidth } from "@/lib/todoImportanceColors";
import { useSettingsStore } from "@/stores/settingsStore";
import type { TodoColorId } from "@/types/todo";
import { webdavGetConfig, webdavSetConfig, webdavTest, webdavSyncNow, webdavRestore, webdavStatus } from "@/lib/webdav";
import { TodoCompletionMark, useProgressBackground } from "./TodoRow";

interface SettingsModalProps {
  open: boolean;
  locale: Locale;
  localeMode: LocaleMode;
  onSetLocaleMode: (m: LocaleMode) => void;
  panelOpacity: number;
  onPanelOpacityChange: (v: number) => void;
  clockCollapsed: boolean;
  onSetClockCollapsed: (v: boolean) => void;
  weekCalendarCollapsed: boolean;
  onSetWeekCalendarCollapsed: (v: boolean) => void;
  autoSortByPriority: boolean;
  onSetAutoSortByPriority: (v: boolean) => void;
  autoStart: boolean;
  onSetAutoStart: (v: boolean) => void;
  theme: ThemeId;
  onSetTheme: (t: ThemeId) => void;
  reminderMode: "popup" | "system";
  onSetReminderMode: (m: "popup" | "system") => void;
  remindAdvanceMin: number;
  onSetRemindAdvanceMin: (v: number) => void;
  backgroundImage: string | null;
  backgroundImageDataUrl: string | null;
  onSetBackgroundImage: (v: string | null) => void;
  onClose: () => void;
}

/* ──────────── Switch 滑动开关 ──────────── */
function Switch({ checked, onChange, label }: { checked: boolean; onChange: (v: boolean) => void; label: string }) {
  return (
    <label className="flex items-center justify-between cursor-pointer">
      <span style={{ color: "var(--ln-settings-text)" }} className="text-sm">{label}</span>
      <button
        type="button"
        role="switch"
        aria-checked={checked}
        onClick={() => onChange(!checked)}
        className="relative inline-flex h-6 w-10 shrink-0 items-center rounded-full transition-colors focus-visible:outline-2 focus-visible:outline-sky-400"
        style={{ background: checked ? "#0ea5e9" : "var(--ln-theme-text-muted)" }}
      >
        <span
          className="inline-block h-4 w-4 transform rounded-full bg-white shadow transition-transform"
          style={{ transform: checked ? "translateX(20px)" : "translateX(4px)" }}
        />
      </button>
    </label>
  );
}

/* ──────────── CustomSelect 自定义下拉 ──────────── */
function CustomSelect<T extends string>({
  value,
  onChange,
  options,
  label,
}: {
  value: T;
  onChange: (v: T) => void;
  options: readonly { value: T; label: string }[];
  label: string;
}) {
  const [open, setOpen] = useState(false);
  const btnRef = useRef<HTMLButtonElement>(null);
  const listRef = useRef<HTMLDivElement>(null);

  useWindowBlur(() => setOpen(false), open);

  // 点击外部关闭
  useEffect(() => {
    if (!open) return;
    const handler = (e: MouseEvent) => {
      if (btnRef.current?.contains(e.target as Node)) return;
      if (listRef.current?.contains(e.target as Node)) return;
      setOpen(false);
    };
    // 延迟绑定，避免打开时的 click 事件立刻触发关闭
    const id = setTimeout(() => document.addEventListener("click", handler), 0);
    return () => {
      clearTimeout(id);
      document.removeEventListener("click", handler);
    };
  }, [open]);

  // ESC 关闭
  useEffect(() => {
    if (!open) return;
    const handler = (e: KeyboardEvent) => {
      if (e.key === "Escape") setOpen(false);
    };
    document.addEventListener("keydown", handler);
    return () => document.removeEventListener("keydown", handler);
  }, [open]);

  const curLabel = options.find((o) => o.value === value)?.label ?? "";

  useLayoutEffect(() => {
    const button = btnRef.current;
    const list = listRef.current;
    if (!open || !button || !list) return;

    const position = () => {
      const rect = button.getBoundingClientRect();
      const gap = 2;
      const inset = 4;
      const spaceBelow = window.innerHeight - rect.bottom - gap - inset;
      const spaceAbove = rect.top - gap - inset;
      list.style.left = `${rect.left}px`;
      list.style.width = `${rect.width}px`;
      const openAbove = list.scrollHeight > spaceBelow && spaceAbove > spaceBelow;
      list.style.top = openAbove ? "auto" : `${rect.bottom + gap}px`;
      list.style.bottom = openAbove ? `${window.innerHeight - rect.top + gap}px` : "auto";
      list.style.maxHeight = `${Math.max(0, openAbove ? spaceAbove : spaceBelow)}px`;
    };
    const closeOnScroll = (event: Event) => {
      if (event.target !== list) setOpen(false);
    };
    position();
    window.addEventListener("resize", position);
    window.addEventListener("scroll", closeOnScroll, true);
    return () => {
      window.removeEventListener("resize", position);
      window.removeEventListener("scroll", closeOnScroll, true);
    };
  }, [open]);

  return (
    <div className="flex items-center justify-between gap-2">
      <span style={{ color: "var(--ln-settings-text)" }} className="text-xs shrink-0">
        {label}
      </span>
      <div className="shrink-0 w-[108px]">
        <button
          ref={btnRef}
          type="button"
          aria-label={label}
          aria-expanded={open}
          onClick={() => setOpen((v) => !v)}
          className="w-full flex items-center justify-between gap-1 px-2 py-1 rounded-md text-xs leading-tight"
          style={{
            background: "var(--ln-theme-surface)",
            color: "var(--ln-settings-text)",
            border: `1px solid var(--ln-theme-border)`,
          }}
        >
          <span className="truncate">{curLabel}</span>
          <svg className="h-2.5 w-2.5 shrink-0 opacity-70" viewBox="0 0 12 12" fill="none">
            <path d="M3 5l3 3 3-3" stroke="currentColor" strokeWidth="1.5" strokeLinecap="round" strokeLinejoin="round" />
          </svg>
        </button>

        {open &&
          createPortal(
            <div
              ref={listRef}
              className="ln-settings-colors fixed z-[60] overflow-y-auto overscroll-contain rounded-md shadow-xl"
            >
              <div
                style={{
                  background: "var(--ln-theme-bg)",
                  backdropFilter: "var(--ln-theme-backdrop)",
                  border: `1px solid var(--ln-theme-border)`,
                  borderRadius: "inherit",
                }}
              >
                {options.map((opt) => (
                  <button
                    key={opt.value}
                    type="button"
                    onClick={() => {
                      onChange(opt.value);
                      setOpen(false);
                    }}
                    className="w-full text-left px-2 py-1 text-xs leading-tight transition-colors"
                    style={{
                      color: "var(--ln-settings-text)",
                      background:
                        opt.value === value
                          ? "var(--ln-theme-surface-active)"
                          : "transparent",
                    }}
                    onMouseEnter={(e) => {
                      if (opt.value !== value)
                        (e.target as HTMLElement).style.background = "var(--ln-theme-surface-hover)";
                    }}
                    onMouseLeave={(e) => {
                      if (opt.value !== value)
                        (e.target as HTMLElement).style.background = "transparent";
                    }}
                  >
                    {opt.label}
                  </button>
                ))}
              </div>
            </div>,
            document.body,
          )}
      </div>
    </div>
  );
}

/* ──────────── NumberInput 数字输入（带单位） ──────────── */
function NumberInput({
  label,
  value,
  onChange,
  unit,
  hint,
  min = 1,
  max = 1440,
}: {
  label: string;
  value: number;
  onChange: (v: number) => void;
  unit?: string;
  hint?: string;
  min?: number;
  max?: number;
}) {
  const [draft, setDraft] = useState<string>(String(value));

  // 当外部值变化（如加载设置）时同步草稿
  useEffect(() => {
    setDraft(String(value));
  }, [value]);

  const commit = () => {
    const parsed = Math.floor(Number(draft));
    if (!Number.isFinite(parsed)) {
      setDraft(String(value));
      return;
    }
    const clamped = Math.min(max, Math.max(min, parsed));
    setDraft(String(clamped));
    if (clamped !== value) onChange(clamped);
  };

  return (
    <div className="flex flex-col gap-1">
      <div className="flex items-center justify-between gap-2">
        <span style={{ color: "var(--ln-settings-text)" }} className="text-sm">{label}</span>
        <div className="flex items-center gap-1.5">
          <input
            type="number"
            min={min}
            max={max}
            value={draft}
            onChange={(e) => setDraft(e.target.value)}
            onBlur={commit}
            onKeyDown={(e) => {
              if (e.key === "Enter") (e.target as HTMLInputElement).blur();
            }}
            className="w-20 rounded-md border border-[var(--ln-theme-border)] bg-[var(--ln-theme-surface)] px-2 py-1 text-center text-sm outline-none focus-visible:outline-2 focus-visible:outline-sky-400"
            style={{ color: "var(--ln-settings-text)" }}
          />
          {unit ? <span className="text-xs text-[var(--ln-settings-text-muted)]">{unit}</span> : null}
        </div>
      </div>
      {hint ? (
        <span className="text-xs text-[var(--ln-settings-text-muted)]">{hint}</span>
      ) : null}
    </div>
  );
}

type SettingsTab = "general" | "shortcuts" | "sync";

function SettingsTabs({
  tab,
  onTabChange,
  generalLabel,
  shortcutsLabel,
  syncLabel,
}: {
  tab: SettingsTab;
  onTabChange: (t: SettingsTab) => void;
  generalLabel: string;
  shortcutsLabel: string;
  syncLabel: string;
}) {
  const btn = (active: boolean) =>
    `flex min-w-0 items-center justify-center rounded px-1 text-[10px] leading-none transition-colors ${
      active ? "font-medium" : "hover:opacity-90"
    }`;

  return (
    <div
      className="mb-2 grid h-7 shrink-0 grid-cols-3 gap-0.5 rounded-md p-0.5"
      style={{ background: "var(--ln-theme-surface)" }}
      role="tablist"
    >
      <button
        type="button"
        role="tab"
        aria-selected={tab === "general"}
        className={btn(tab === "general")}
        style={{
          color: tab === "general" ? "var(--ln-settings-text)" : "var(--ln-settings-text-secondary)",
          background: tab === "general" ? "var(--ln-theme-surface-active)" : "transparent",
        }}
        onClick={() => onTabChange("general")}
      >
        {generalLabel}
      </button>
      <button
        type="button"
        role="tab"
        aria-selected={tab === "shortcuts"}
        className={btn(tab === "shortcuts")}
        style={{
          color: tab === "shortcuts" ? "var(--ln-settings-text)" : "var(--ln-settings-text-secondary)",
          background: tab === "shortcuts" ? "var(--ln-theme-surface-active)" : "transparent",
        }}
        onClick={() => onTabChange("shortcuts")}
      >
        {shortcutsLabel}
      </button>
      <button
        type="button"
        role="tab"
        aria-selected={tab === "sync"}
        className={btn(tab === "sync")}
        style={{
          color: tab === "sync" ? "var(--ln-settings-text)" : "var(--ln-settings-text-secondary)",
          background: tab === "sync" ? "var(--ln-theme-surface-active)" : "transparent",
        }}
        onClick={() => onTabChange("sync")}
      >
        {syncLabel}
      </button>
    </div>
  );
}

/* ──────────── 快捷键编辑 ──────────── */

/** 将 Tauri 快捷键格式转换为显示格式 */
function formatShortcutForDisplay(shortcut: string): string {
  return shortcut
    .split("+")
    .map((part) => {
      switch (part) {
        case "CmdOrCtrl":
        case "CommandOrControl":
          return isMac() ? "⌘" : "Ctrl";
        case "Control":
          return "Ctrl";
        case "Alt":
          return isMac() ? "⌥" : "Alt";
        case "Shift":
          return isMac() ? "⇧" : "Shift";
        case "Super":
        case "Meta":
        case "Win":
          return isMac() ? "⌘" : "Win";
        default:
          return part;
      }
    })
    .join(isMac() ? "" : " + ");
}

function EditableShortcutRow({
  label,
  shortcutKey,
  notSetText,
  pressKeysText,
  conflictText,
  clearLabel,
}: {
  label: string;
  shortcutKey: ShortcutKey;
  notSetText: string;
  pressKeysText: string;
  conflictText: string;
  clearLabel: string;
}) {
  const value = useSettingsStore((s) => s[shortcutKey]);
  const setShortcut = useSettingsStore((s) => s.setShortcut);
  const [capturing, setCapturing] = useState(false);
  const [error, setError] = useState(false);

  useEffect(() => {
    if (!capturing) return;

    const handler = (e: KeyboardEvent) => {
      e.preventDefault();
      e.stopPropagation();
      if (e.repeat || e.isComposing) return;

      if (e.key === "Escape") {
        setCapturing(false);
        return;
      }

      if (e.key === "Backspace" || e.key === "Delete") {
        setShortcut(shortcutKey, "");
        setCapturing(false);
        return;
      }

      const shortcut = keyEventToShortcut(e);
      if (shortcut) {
        // 检查与其他快捷键冲突
        const state = useSettingsStore.getState();
        const conflict = (
          ["shortcutToggleWindow", "shortcutFocusMode", "shortcutPin"] as ShortcutKey[]
        ).some((k) => k !== shortcutKey && shortcutsMatch(state[k], shortcut));
        if (conflict) {
          setError(true);
          window.setTimeout(() => setError(false), 1500);
          return;
        }
        setShortcut(shortcutKey, shortcut);
        setCapturing(false);
      }
    };

    document.addEventListener("keydown", handler, true);
    return () => document.removeEventListener("keydown", handler, true);
  }, [capturing, shortcutKey, setShortcut]);

  return (
    <div className="flex items-center justify-between gap-2">
      <span
        className="text-sm whitespace-nowrap overflow-hidden text-ellipsis"
        style={{ color: "var(--ln-settings-text)" }}
        title={label}
      >
        {label}
      </span>
      <div className="flex items-center gap-1 shrink-0">
        {value && !capturing && (
          <button
            type="button"
            onClick={() => setShortcut(shortcutKey, "")}
            className="shrink-0 flex h-5 w-5 items-center justify-center rounded text-xs transition hover:bg-white/10"
            style={{ color: "var(--ln-settings-text-muted)" }}
            title={clearLabel}
          >
            ×
          </button>
        )}
        <button
          type="button"
          onClick={() => { setCapturing(true); setError(false); }}
          className="shrink-0 rounded px-2 py-0.5 text-xs font-mono transition min-w-[72px] text-center"
          style={{
            color: error
              ? "#f87171"
              : capturing
                ? "var(--ln-settings-text-muted)"
                : value
                  ? "var(--ln-settings-text-secondary)"
                  : "var(--ln-settings-text-muted)",
            background: "var(--ln-theme-surface)",
            border: `1px solid ${error ? "#f87171" : capturing ? "#0ea5e9" : "var(--ln-theme-border)"}`,
          }}
        >
          {error
            ? conflictText
            : capturing
              ? pressKeysText
              : value
                ? formatShortcutForDisplay(value)
                : notSetText}
        </button>
      </div>
    </div>
  );
}

/* ──────────── WebDAV 同步设置 ──────────── */

/// 同步方式选项（预留扩展，目前仅坚果云）
const SYNC_METHODS: Array<{ value: string; labelKey: "syncPresetJianguoyun" }> = [
  { value: "jianguoyun", labelKey: "syncPresetJianguoyun" },
];

function formatSyncTime(ts: number, neverText: string): string {
  if (!ts) return neverText;
  const d = new Date(ts);
  const pad = (n: number) => String(n).padStart(2, "0");
  return `${d.getFullYear()}-${pad(d.getMonth() + 1)}-${pad(d.getDate())} ${pad(d.getHours())}:${pad(d.getMinutes())}`;
}

function SyncSettings({ locale }: { locale: Locale }) {
  const mk = (key: MessageKey) => t(locale, key);
  const [enabled, setEnabled] = useState(false);
  const [url, setUrl] = useState("");
  const [user, setUser] = useState("");
  const [pass, setPass] = useState("");
  const [remotePath, setRemotePath] = useState("/LiteNote/litenote.json");
  const [lastSync, setLastSync] = useState(0);
  const [lastError, setLastError] = useState("");
  const [busy, setBusy] = useState<"" | "test" | "sync">("");
  const [status, setStatus] = useState<string>("");

  const load = useCallback(async () => {
    try {
      const cfg = await webdavGetConfig();
      setEnabled(cfg.enabled);
      setUrl(cfg.url);
      setUser(cfg.user);
      setRemotePath(cfg.remotePath || "/LiteNote/litenote.json");
      setLastSync(cfg.lastSync);
      setLastError(cfg.lastError);
    } catch (e) {
      setStatus(String(e));
    }
  }, []);

  useEffect(() => {
    void load();
    let mounted = true;
    const stop = listen<{ source?: string }>("litenote-settings-updated", ({ payload }) => {
      if (payload.source !== "webdav") return;
      void webdavStatus().then((sync) => {
        if (mounted) {
          setLastSync(sync.lastSync);
          setLastError(sync.lastError);
        }
      }).catch(console.error);
    });
    return () => {
      mounted = false;
      void stop.then((unlisten) => unlisten()).catch(console.error);
    };
  }, [load]);

  const save = useCallback(async () => {
    const cfg: Parameters<typeof webdavSetConfig>[0] = { enabled };
    if (url) cfg.url = url;
    if (user) cfg.user = user;
    if (remotePath) cfg.remotePath = remotePath;
    // 仅当用户输入了密码才更新（留空表示保留已保存密码）
    if (pass) cfg.pass = pass;
    await webdavSetConfig(cfg);
    setPass("");
    await load();
  }, [enabled, url, user, remotePath, pass, load]);

  const onToggle = async (v: boolean) => {
    setEnabled(v);
    // 仅写入非空的字段，避免打开开关时清空已保存的服务器/账号配置
    const cfg: Parameters<typeof webdavSetConfig>[0] = { enabled: v };
    if (url) cfg.url = url;
    if (user) cfg.user = user;
    if (remotePath) cfg.remotePath = remotePath;
    if (pass) cfg.pass = pass;
    await webdavSetConfig(cfg);
    setPass("");
    load();
  };

  const onTest = async () => {
    setBusy("test");
    setStatus(mk("syncTesting"));
    try {
      // 先保存当前配置（含可能的新密码，留空则保留已保存密码）
      await save();
      const msg = await webdavTest({
        url,
        user,
        pass,
        remotePath,
      });
      setStatus(msg);
    } catch (e) {
      setStatus(mk("syncStatusError").replace("{msg}", String(e)));
    } finally {
      setBusy("");
    }
  };

  const onSync = async () => {
    setBusy("sync");
    setStatus(mk("syncSyncing"));
    try {
      await save();
      await flushTodoWrites();
      await webdavSyncNow();
      setStatus(mk("syncStatusOk"));
      await load();
    } catch (e) {
      setStatus(mk("syncStatusError").replace("{msg}", String(e)));
    } finally {
      setBusy("");
    }
  };

  const onRestore = async (legacy = false) => {
    if (!window.confirm(mk(legacy ? "syncRestoreLegacyConfirm" : "syncRestoreConfirm"))) return;
    setBusy("sync");
    setStatus(mk("syncSyncing"));
    try {
      // 先保存当前配置，再带上当前输入框值恢复
      await save();
      const msg = await webdavRestore({
        url,
        user,
        pass,
        remotePath,
      }, legacy);
      setStatus(msg);
      // 通知主界面刷新待办
      window.dispatchEvent(new CustomEvent("litenote-webdav-restored"));
    } catch (e) {
      setStatus(mk("syncStatusError").replace("{msg}", String(e)));
    } finally {
      setBusy("");
    }
  };

  const fieldWrap: React.CSSProperties = {
    display: "flex",
    flexDirection: "row",
    alignItems: "center",
    justifyContent: "space-between",
    gap: 12,
  };
  const labelStyle: React.CSSProperties = {
    fontSize: 13,
    color: "var(--ln-settings-text-secondary)",
    whiteSpace: "nowrap",
    flexShrink: 0,
  };
  const inputStyle: React.CSSProperties = {
    width: "100%",
    maxWidth: 260,
    padding: "6px 8px",
    borderRadius: 6,
    fontSize: 13,
    color: "var(--ln-settings-text)",
    background: "var(--ln-theme-surface)",
    border: "1px solid var(--ln-theme-border)",
  };

  return (
    <div className="space-y-4">
      <Switch checked={enabled} onChange={onToggle} label={mk("syncEnable")} />

      <div className={`space-y-3 ${enabled ? "" : "opacity-50 pointer-events-none"}`}>
        {/* 同步方式：下拉，目前仅坚果云，预留扩展。默认已带入预设地址，无需手动切换 */}
        <div style={fieldWrap}>
          <span style={labelStyle}>{mk("syncMethod")}</span>
          <div style={{ minWidth: 200, maxWidth: 260 }}>
            <CustomSelect
              label=""
              value="jianguoyun"
              onChange={(v) => {
                // 预留：未来接入其他同步方式时，在此根据 v 填入对应预设地址
                void v;
              }}
              options={SYNC_METHODS.map((m) => ({ value: m.value, label: mk(m.labelKey) }))}
            />
          </div>
        </div>

        {/* 同步频率（只读展示） */}
        <div style={fieldWrap}>
          <span style={labelStyle}>{mk("syncFreq")}</span>
          <span
            className="text-xs"
            style={{ color: "var(--ln-settings-text-secondary)", textAlign: "right" }}
          >
            {mk("syncFreqHint")}
          </span>
        </div>

        <div style={fieldWrap}>
          <span style={labelStyle}>{mk("syncServer")}</span>
          <input
            style={inputStyle}
            placeholder={mk("syncServerPlaceholder")}
            value={url}
            onChange={(e) => setUrl(e.target.value)}
          />
        </div>

        <div style={fieldWrap}>
          <span style={labelStyle}>{mk("syncUser")}</span>
          <input
            style={inputStyle}
            value={user}
            onChange={(e) => setUser(e.target.value)}
          />
        </div>

        <div style={fieldWrap}>
          <span style={labelStyle}>{mk("syncPass")}</span>
          <input
            style={inputStyle}
            type="password"
            autoComplete="new-password"
            value={pass}
            onChange={(e) => setPass(e.target.value)}
          />
        </div>

        <div style={fieldWrap}>
          <span style={labelStyle}>{mk("syncRemotePath")}</span>
          <input
            style={inputStyle}
            value={remotePath}
            onChange={(e) => setRemotePath(e.target.value)}
          />
          <span className="text-[10px] [overflow-wrap:anywhere]" style={{ color: "var(--ln-settings-text-muted)" }}>
            {t(locale, "syncRemotePathHint", { path: (remotePath.trim() || "/LiteNote/litenote.json").replace(/\.json$/, "") + ".sync/" })}
          </span>
        </div>

        <div className="flex gap-2">
          <button
            type="button"
            onClick={onTest}
            disabled={busy !== "" || !url || !user}
            className="flex-1 rounded-md py-1.5 text-xs font-medium transition disabled:opacity-40"
            style={{ background: "var(--ln-theme-surface)", color: "var(--ln-settings-text)" }}
          >
            {mk("syncTest")}
          </button>
          <button
            type="button"
            onClick={onSync}
            disabled={busy !== "" || !enabled}
            className="flex-1 rounded-md py-1.5 text-xs font-medium transition disabled:opacity-40"
            style={{ background: "#0ea5e9", color: "white" }}
          >
            {mk("syncNow")}
          </button>
        </div>

        <button
          type="button"
          onClick={() => void onRestore()}
          disabled={busy !== "" || !enabled}
          className="w-full rounded-md py-1.5 text-xs font-medium transition disabled:opacity-40"
          style={{ background: "var(--ln-theme-surface)", color: "#f87171", border: "1px solid var(--ln-theme-border)" }}
        >
          {mk("syncRestore")}
        </button>
        <button
          type="button"
          onClick={() => void onRestore(true)}
          disabled={busy !== "" || !enabled}
          className="w-full rounded-md py-1 text-xs underline disabled:opacity-40"
          style={{ color: "var(--ln-settings-text-secondary)" }}
        >
          {mk("syncRestoreLegacy")}
        </button>
      </div>

      <div className="pt-1 text-xs space-y-1" style={{ color: "var(--ln-settings-text-muted)" }}>
        <div>{mk("syncLast")}{formatSyncTime(lastSync, mk("syncNever"))}</div>
        {!status && lastError && <div role="status">{mk("syncStatusError").replace("{msg}", lastError)}</div>}
        {status && <div style={{ color: "var(--ln-settings-text)" }}>{status}</div>}
      </div>
    </div>
  );
}

const PRIORITY_COLOR_PRESETS = [
  "#94a3b8", "#38bdf8", "#2dd4bf", "#4ade80", "#facc15", "#fb923c", "#f87171", "#c084fc",
  "#475569", "#0369a1", "#0f766e", "#15803d", "#a16207", "#c2410c", "#b91c1c", "#7e22ce",
];

function PriorityColorInput({ id, label, color, theme }: {
  id: TodoColorId;
  label: string;
  color?: string;
  theme: ThemeId;
}) {
  const ref = useRef<HTMLInputElement>(null);
  const saveAppearance = useSettingsStore((s) => s.setTodoPriorityAppearance);

  useEffect(() => {
    const input = ref.current;
    if (!input) return;

    const savedColor = color ?? getComputedStyle(input).getPropertyValue(todoColorToken(id)).trim();
    input.value = savedColor;
    // The native change event commits the picker selection after its live input events.
    const commit = () => {
      const selected = input.value;
      input.value = savedColor;
      if (selected !== savedColor) saveAppearance({ colors: { [id]: selected } });
    };
    input.addEventListener("change", commit);
    return () => input.removeEventListener("change", commit);
  }, [id, color, theme, saveAppearance]);

  return (
    <label className="flex items-center justify-between gap-1 text-xs text-[var(--ln-settings-text)]">
      {label}
      <input
        ref={ref}
        type="color"
        className="h-7 w-10 shrink-0 cursor-pointer rounded border border-[var(--ln-theme-border)] bg-[var(--ln-theme-surface)] p-0.5"
      />
    </label>
  );
}

function ProgressAppearanceSettings({ locale }: { locale: Locale }) {
  const value = useSettingsStore((s) => s.progressAppearance);
  const save = useSettingsStore((s) => s.setProgressAppearance);
  const defaults = DEFAULT_SETTINGS.progressAppearance;
  const background = useProgressBackground(60, "important");
  return (
    <section className="mb-4 space-y-2 border-b border-[var(--ln-theme-border-light)] pb-3 text-xs text-[var(--ln-settings-text)]">
      <div className="flex items-center justify-between gap-2">
        <h3 className="text-sm">{t(locale, "progressAppearance")}</h3>
        <button
          type="button"
          className="rounded border border-[var(--ln-theme-border)] bg-[var(--ln-theme-surface)] px-2 py-1 hover:bg-[var(--ln-theme-surface-hover)] disabled:opacity-50"
          disabled={!value.followPriority && value.color === defaults.color && value.opacity === defaults.opacity}
          onClick={() => save(defaults)}
        >
          {t(locale, "resetPriorityAppearance")}
        </button>
      </div>
      <Switch label={t(locale, "followPriority")} checked={value.followPriority}
        onChange={(followPriority) => save({ ...value, followPriority })} />
      {!value.followPriority && (
        <label className="flex items-center justify-between">
          {t(locale, "progressColor")}
          <input type="color" value={value.color}
            className="h-7 w-10 cursor-pointer rounded border border-[var(--ln-theme-border)] p-0.5"
            onChange={(e) => save({ ...value, color: e.currentTarget.value })} />
        </label>
      )}
      <label className="flex items-center gap-2">
        {t(locale, "progressOpacity")}
        <input type="range" min={0} max={100} value={value.opacity}
          className="h-5 min-w-0 flex-1 cursor-pointer appearance-none bg-transparent"
          onChange={(e) => save({ ...value, opacity: e.currentTarget.valueAsNumber })} />
        <span className="w-9 text-right tabular-nums">{value.opacity}%</span>
      </label>
      <div className="rounded px-2 py-1.5" style={{ background }}>
        {value.followPriority && <>{t(locale, TODO_COLOR_LABEL.important)} · </>}60%
      </div>
    </section>
  );
}

function PriorityAppearanceSettings({ locale, theme }: { locale: Locale; theme: ThemeId }) {
  const ringWidth = useSettingsStore((s) => s.todoPriorityRingWidth);
  const colors = useSettingsStore((s) => s.todoPriorityColors);
  const saveAppearance = useSettingsStore((s) => s.setTodoPriorityAppearance);
  const defaultWidth = DEFAULT_SETTINGS.todoPriorityRingWidth;
  const [selectedPriority, setSelectedPriority] = useState<TodoColorId>("attention");
  const selectedColor = colors[selectedPriority];

  return (
    <section className="mb-4 space-y-1.5 border-b border-[var(--ln-theme-border-light)] pb-3 text-xs">
      <div className="flex items-center justify-between gap-2">
        <h3 className="text-sm text-[var(--ln-settings-text)]">{t(locale, "priorityAppearance")}</h3>
        <button
          type="button"
          className="rounded border border-[var(--ln-theme-border)] bg-[var(--ln-theme-surface)] px-2 py-1 text-xs text-[var(--ln-settings-text)] hover:bg-[var(--ln-theme-surface-hover)] disabled:opacity-50"
          disabled={ringWidth === defaultWidth && Object.keys(colors).length === 0}
          onClick={() => saveAppearance({
            ringWidth: defaultWidth,
            colors: Object.fromEntries(TODO_COLOR_IMPORTANCE_ORDER.map((id) => [id, null])),
          })}
        >
          {t(locale, "resetPriorityAppearance")}
        </button>
      </div>
      <div className="grid grid-cols-4 gap-1" role="group" aria-label={t(locale, "menuColor")}>
        {TODO_COLOR_IMPORTANCE_ORDER.map((id) => (
          <button
            key={id}
            type="button"
            aria-pressed={id === selectedPriority}
            onClick={() => setSelectedPriority(id)}
            className="flex min-w-0 flex-col items-center gap-0.5 rounded border border-[var(--ln-theme-border)] px-0.5 py-1 text-xs wrap-anywhere text-[var(--ln-settings-text)] hover:bg-[var(--ln-theme-surface-hover)] aria-pressed:bg-[var(--ln-theme-surface-active)]"
          >
            <TodoCompletionMark colorId={id} />
            {t(locale, TODO_COLOR_LABEL[id])}
          </button>
        ))}
      </div>
      <p className="text-xs text-[var(--ln-settings-text-secondary)]">{t(locale, "priorityPresetColors")}</p>
      <div className="grid grid-cols-8 gap-1" role="group" aria-label={t(locale, "priorityPresetColors")}>
        {PRIORITY_COLOR_PRESETS.map((preset) => {
          const selected = selectedColor === preset;
          return (
            <button
              key={preset}
              type="button"
              aria-label={preset}
              title={preset}
              aria-pressed={selected}
              className="h-6 rounded border border-[var(--ln-theme-border)] text-xs font-semibold hover:outline-1 hover:outline-[var(--ln-theme-text)]"
              style={{ backgroundColor: preset, color: completedCheckColor(preset) }}
              onClick={() => saveAppearance({ colors: { [selectedPriority]: preset } })}
            >
              {selected ? "✓" : null}
            </button>
          );
        })}
      </div>
      <PriorityColorInput
        id={selectedPriority}
        label={t(locale, "priorityCustomColor")}
        color={selectedColor}
        theme={theme}
      />
      <CustomSelect
        label={t(locale, "priorityRingWidth")}
        value={String(ringWidth)}
        onChange={(width) => saveAppearance({ ringWidth: Number(width) as TodoPriorityRingWidth })}
        options={[1, 2, 3].map((width) => ({ value: String(width), label: `${width} px` }))}
      />
    </section>
  );
}

export function SettingsModal({
  open,
  locale,
  localeMode,
  onSetLocaleMode,
  panelOpacity,
  onPanelOpacityChange,
  clockCollapsed,
  onSetClockCollapsed,
  weekCalendarCollapsed,
  onSetWeekCalendarCollapsed,
  autoSortByPriority,
  onSetAutoSortByPriority,
  autoStart,
  onSetAutoStart,
  theme,
  onSetTheme,
  reminderMode,
  onSetReminderMode,
  remindAdvanceMin,
  onSetRemindAdvanceMin,
  backgroundImage,
  backgroundImageDataUrl,
  onSetBackgroundImage,
  onClose,
}: SettingsModalProps) {
  const mk = (key: MessageKey) => t(locale, key);
  const overlayRef = useRef<HTMLDivElement>(null);
  const [tab, setTab] = useState<SettingsTab>("general");
  const weekly = useSettingsStore((s) => s.groupCompletedByWeek);
  const setWeekly = useSettingsStore((s) => s.setGroupCompletedByWeek);
  // 选择本地图片 → 复制到应用数据目录 → 存路径（避免大图写入设置字段）
  const handleChooseBg = useCallback(async () => {
    try {
      const picked = await openDialog({
        multiple: false,
        filters: [{ name: "Images", extensions: ["png", "jpg", "jpeg", "gif", "webp", "bmp"] }],
      });
      if (typeof picked === "string") {
        const dest = await invoke<string>("save_background_image", { src: picked });
        onSetBackgroundImage(dest);
      }
    } catch (e) {
      console.error("[LiteNote] 选择背景图片失败:", e);
    }
  }, [onSetBackgroundImage]);

  // 预览用 DataURL（由 store 异步从落盘文件读取）
  const bgDisplayUrl = backgroundImageDataUrl;

  // ESC 关闭
  useEffect(() => {
    if (!open) return;
    const handler = (e: KeyboardEvent) => {
      if (e.key === "Escape") onClose();
    };
    document.addEventListener("keydown", handler);
    return () => document.removeEventListener("keydown", handler);
  }, [open, onClose]);

  useEffect(() => {
    if (open) setTab("general");
  }, [open]);

  if (!open) return null;

  return createPortal(
    <div
      ref={overlayRef}
      data-tauri-no-drag
      className="fixed inset-0 z-50 flex items-center justify-center p-2"
      style={{ background: "var(--ln-theme-overlay)" }}
      onClick={(e) => { if (e.target === overlayRef.current) onClose(); }}
    >
      <div
        role="dialog"
        aria-modal="true"
        aria-labelledby="settings-title"
        className="ln-settings-colors flex h-[36rem] max-h-full w-80 max-w-full flex-col overflow-hidden rounded-lg px-4 py-3 shadow-2xl"
        style={{ background: "var(--ln-theme-bg)", backdropFilter: "var(--ln-theme-backdrop)" }}
        onClick={(e) => e.stopPropagation()}
      >
        {/* 标题栏 */}
        <div className="mb-2 flex shrink-0 items-center justify-between">
          <h2 id="settings-title" className="text-base font-semibold" style={{ color: "var(--ln-settings-text)" }}>
            {mk("settings")}
          </h2>
          <button
            type="button"
            onClick={onClose}
            className="flex h-7 w-7 items-center justify-center rounded-full transition hover:bg-white/10"
            style={{ color: "var(--ln-settings-text-secondary)" }}
          >
            <svg className="h-4 w-4" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="2" strokeLinecap="round">
              <path d="M18 6L6 18M6 6l12 12" />
            </svg>
          </button>
        </div>

        <SettingsTabs
          tab={tab}
          onTabChange={setTab}
          generalLabel={mk("settingsTabGeneral")}
          shortcutsLabel={mk("settingsTabShortcuts")}
          syncLabel={mk("syncTab")}
        />

        <div key={tab} className="min-h-0 flex-1 overflow-y-auto overscroll-contain">
        {tab === "sync" ? (
          <SyncSettings locale={locale} />
        ) : tab === "general" ? (
          <>
        <PriorityAppearanceSettings locale={locale} theme={theme} />
        <ProgressAppearanceSettings locale={locale} />

        {/* 外观 */}
        <section className="mb-5">
          <div className="flex items-center gap-3">
            <span style={{ color: "var(--ln-settings-text)", whiteSpace: "nowrap" }} className="text-sm shrink-0">
              {mk("opacityLabel")}
            </span>
            <input
              type="range"
              min={15}
              max={100}
              value={Math.round(panelOpacity * 100)}
              onChange={(e) => onPanelOpacityChange(Number(e.target.value) / 100)}
              className="flex-1 h-5 rounded-full appearance-none cursor-pointer bg-transparent"
              style={{
                WebkitAppearance: "none",
                appearance: "none" as React.CSSProperties["appearance"],
              }}
            />
            <span className="text-xs w-8 text-right shrink-0" style={{ color: "var(--ln-settings-text-secondary)" }}>
              {Math.round(panelOpacity * 100)}%
            </span>
          </div>
          <style>{`
            input[type="range"]::-webkit-slider-runnable-track {
              height: 4px;
              border-radius: 999px;
              background: var(--ln-theme-text-muted);
            }
            input[type="range"]::-webkit-slider-thumb {
              -webkit-appearance: none;
              width: 14px;
              height: 14px;
              border-radius: 50%;
              background: white;
              margin-top: -5px;
              box-shadow: 0 1px 3px rgba(0,0,0,0.3);
              cursor: pointer;
            }
            input[type="range"]::-moz-range-track {
              height: 4px;
              border-radius: 999px;
              background: var(--ln-theme-text-muted);
            }
            input[type="range"]::-moz-range-thumb {
              width: 14px;
              height: 14px;
              border-radius: 50%;
              background: white;
              border: none;
              box-shadow: 0 1px 3px rgba(0,0,0,0.3);
              cursor: pointer;
            }
          `}</style>
        </section>

        {/* 自定义背景图片 */}
        <section className="mb-5">
          <div className="flex items-center justify-between gap-2">
            <span className="text-sm" style={{ color: "var(--ln-settings-text)" }}>
              {mk("backgroundImage")}
            </span>
            <div className="flex items-center gap-1.5">
              {bgDisplayUrl ? (
                <span
                  className="block h-6 w-9 shrink-0 rounded border"
                  style={{
                    borderColor: "var(--ln-theme-border)",
                    backgroundImage: `url(${bgDisplayUrl})`,
                    backgroundSize: "cover",
                    backgroundPosition: "center",
                  }}
                />
              ) : null}
              <button
                type="button"
                onClick={() => void handleChooseBg()}
                className="rounded-md px-2 py-1 text-xs transition hover:opacity-80"
                style={{ color: "var(--ln-settings-text)", background: "var(--ln-theme-surface)", border: `1px solid var(--ln-theme-border)` }}
              >
                {mk("backgroundImageSelect")}
              </button>
              {backgroundImage ? (
                <button
                  type="button"
                  onClick={() => {
                    onSetBackgroundImage(null);
                    void invoke("clear_background_image").catch(() => {});
                  }}
                  className="rounded-md px-2 py-1 text-xs transition hover:opacity-80"
                  style={{ color: "#f87171", background: "var(--ln-theme-surface)", border: `1px solid var(--ln-theme-border)` }}
                  title={mk("clearBackground")}
                >
                  {mk("clearBackground")}
                </button>
              ) : null}
            </div>
          </div>
        </section>

        {/* 功能开关 */}
        <section className="mb-5 space-y-4">
          <Switch
            checked={!clockCollapsed}
            onChange={(v) => onSetClockCollapsed(!v)}
            label={mk("showClockSection")}
          />
          <Switch
            checked={!weekCalendarCollapsed}
            onChange={(v) => onSetWeekCalendarCollapsed(!v)}
            label={mk("showWeekCalendarSection")}
          />
          <div>
            <Switch checked={weekly} onChange={setWeekly} label={mk("groupCompletedByWeek")} />
            <p className="mt-1 text-xs" style={{ color: "var(--ln-settings-text-secondary)" }}>
              {mk(weekly ? "weeklyPriorityHint" : "dailyPriorityHint")}
            </p>
          </div>
          <div>
            <Switch
              checked={autoSortByPriority}
              onChange={onSetAutoSortByPriority}
              label={mk("autoSortByPriority")}
            />
            <p className="mt-1 text-xs" style={{ color: "var(--ln-settings-text-secondary)" }}>
              {mk("autoSortByPriorityHint")}
            </p>
          </div>
          <Switch
            checked={autoStart}
            onChange={onSetAutoStart}
            label={mk("autoStart")}
          />
        </section>

        {/* 分隔线 */}
        <div className="mb-3" style={{ borderTop: `1px solid var(--ln-theme-border-light)` }} />

        {/* 提醒方式 */}
        <section className="mb-3">
          <CustomSelect
            label={mk("reminderModeLabel")}
            value={reminderMode}
            onChange={onSetReminderMode}
            options={[
              { value: "popup" as const, label: mk("reminderModePopup") },
              { value: "system" as const, label: mk("reminderModeSystem") },
            ]}
          />
        </section>

        {/* 提前提醒（分钟，可自定义） */}
        <section className="mb-3">
          <NumberInput
            label={mk("remindAdvanceLabel")}
            value={remindAdvanceMin}
            onChange={onSetRemindAdvanceMin}
            unit={mk("remindAdvanceUnit")}
            min={1}
            max={1440}
          />
        </section>
        <div className="mb-3" style={{ borderTop: `1px solid var(--ln-theme-border-light)` }} />

        {/* 主题 */}
        <section className="mb-3">
          <CustomSelect
            label={mk("themeLabel")}
            value={theme}
            onChange={onSetTheme}
            options={[
              { value: "glass" as const, label: mk("themeGlass") },
              { value: "dark" as const, label: mk("themeDark") },
              { value: "light" as const, label: mk("themeLight") },
            ]}
          />
        </section>

        {/* 语言 */}
        <section>
          <CustomSelect
            label={mk("language")}
            value={localeMode}
            onChange={onSetLocaleMode}
            options={[
              { value: "system" as const, label: mk("langSystem") },
              { value: "zh-CN" as const, label: mk("langZh") },
              { value: "en" as const, label: mk("langEn") },
            ]}
          />
        </section>
          </>
        ) : (
          <section className="space-y-2.5">
            <EditableShortcutRow
              label={mk("shortcutHideWindow")}
              shortcutKey="shortcutToggleWindow"
              notSetText={mk("shortcutNotSet")}
              pressKeysText={mk("shortcutPressKeys")}
              conflictText={mk("shortcutConflict")}
              clearLabel={mk("shortcutClear")}
            />
            <EditableShortcutRow
              label={mk("shortcutFocusMode")}
              shortcutKey="shortcutFocusMode"
              notSetText={mk("shortcutNotSet")}
              pressKeysText={mk("shortcutPressKeys")}
              conflictText={mk("shortcutConflict")}
              clearLabel={mk("shortcutClear")}
            />
            <EditableShortcutRow
              label={mk("shortcutPin")}
              shortcutKey="shortcutPin"
              notSetText={mk("shortcutNotSet")}
              pressKeysText={mk("shortcutPressKeys")}
              conflictText={mk("shortcutConflict")}
              clearLabel={mk("shortcutClear")}
            />
            <p className="text-xs pt-1" style={{ color: "var(--ln-settings-text-muted)" }}>
              {mk(isWindows() ? "shortcutHintWindows" : "shortcutHint")}
            </p>
          </section>
        )}
        </div>
      </div>
    </div>,
    document.body,
  );
}
