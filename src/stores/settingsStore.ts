import { invoke } from "@tauri-apps/api/core";
import { create } from "zustand";
import type { LocaleMode } from "@/i18n";
import {
  loadSettings,
  saveSetting,
  DEFAULT_SETTINGS,
  type ThemeId,
} from "@/lib/db";
import { isWindowShortcut, type ShortcutKey } from "@/lib/shortcuts";
import type { TodoPriorityAppearancePatch, TodoPriorityColors, TodoPriorityRingWidth } from "@/lib/todoImportanceColors";

// ──────────────── 类型定义 ────────────────

export interface SettingsState {
  clockCollapsed: boolean;
  weekCalendarCollapsed: boolean;
  autoSortByPriority: boolean;
  groupCompletedByWeek: boolean;
  panelOpacity: number;
  localeMode: LocaleMode;
  alwaysOnTop: boolean;
  autoStart: boolean;
  theme: ThemeId;
  todoPriorityRingWidth: TodoPriorityRingWidth;
  progressAppearance: typeof DEFAULT_SETTINGS.progressAppearance;
  todoPriorityColors: TodoPriorityColors;
  reminderMode: "popup" | "system";
  remindAdvanceMin: number;
  focusMode: boolean;
  fullWindowWidth: number;
  fullWindowHeight: number;
  shortcutToggleWindow: string;
  shortcutFocusMode: string;
  shortcutPin: string;
  locked: boolean;
  backgroundImage: string | null;
  /** 背景图片的 DataURL（仅内存渲染用，不持久化） */
  backgroundImageDataUrl: string | null;
  initialized: boolean;
  /** 最近一次 DB 写入错误信息，供 UI 展示 */
  lastError: string | null;
}

export interface SettingsActions {
  init: () => Promise<void>;
  setPanelOpacity: (v: number) => void;
  setLocaleMode: (m: LocaleMode) => void;
  setClockCollapsed: (v: boolean) => void;
  setWeekCalendarCollapsed: (v: boolean) => void;
  setAutoSortByPriority: (v: boolean) => void;
  setGroupCompletedByWeek: (v: boolean) => void;
  setAlwaysOnTop: (v: boolean) => void;
  setAutoStart: (v: boolean) => void;
  setTheme: (t: ThemeId) => void;
  setProgressAppearance: (value: SettingsState["progressAppearance"]) => void;
  setTodoPriorityAppearance: (patch: TodoPriorityAppearancePatch) => void;
  setReminderMode: (m: "popup" | "system") => void;
  setRemindAdvanceMin: (v: number) => void;
  setFocusMode: (v: boolean) => void;
  setShortcut: (key: ShortcutKey, value: string) => void;
  setLocked: (v: boolean) => void;
  setBackgroundImage: (v: string | null) => void;
  /** 供外部同步调用：用 DB 最新值覆盖 store */
  reloadFromDb: () => Promise<void>;
  clearError: () => void;
}

// ──────────────── 异步 DB 写（带错误反馈） ────────────────

function dbWrite(
  promise: Promise<unknown>,
  label: string,
  onError: (msg: string) => void,
  onSuccess?: () => void,
): void {
  promise
    .then(() => {
      console.log(`[LiteNote] ${label} ✅`);
      onSuccess?.();
    })
    .catch((e) => {
      const msg = e instanceof Error ? e.message : String(e);
      console.error(`[LiteNote] ${label} ❌`, e);
      onError(`${label} 失败: ${msg}`);
    });
}

// ──────────────── Store ────────────────

// 串行保存，保证快速拨动开关时最后一次选择最终写入数据库。
let progressWrite = Promise.resolve();
let prioritySortWrite = Promise.resolve();
let priorityAppearanceWrite: Promise<unknown> = Promise.resolve();

export const useSettingsStore = create<SettingsState & SettingsActions>()(
  (set) => ({
    ...DEFAULT_SETTINGS,
    backgroundImageDataUrl: null,
    initialized: false,
    lastError: null,

    clearError: () => set({ lastError: null }),

    init: async () => {
      const settings = await loadSettings();
      set({ ...settings, initialized: true });
      hydrateBackgroundDataUrl(settings.backgroundImage);

      // 启动时同步 autostart 插件状态与保存的设置
      if (settings.autoStart) {
        import("@tauri-apps/plugin-autostart")
          .then(({ enable }) => {
            enable().catch((e) =>
              console.error("[LiteNote] autostart init enable failed:", e),
            );
          })
          .catch((e) =>
            console.error("[LiteNote] autostart import failed:", e),
          );
      }
    },

    reloadFromDb: async () => {
      try {
        const settings = await loadSettings();
        set({ ...settings });
        hydrateBackgroundDataUrl(settings.backgroundImage);
      } catch (e) {
        const msg = e instanceof Error ? e.message : String(e);
        set({ lastError: `加载设置失败: ${msg}` });
      }
    },

    setPanelOpacity: (v) => {
      const val = Math.min(1, Math.max(0.15, v));
      set({ panelOpacity: val });
      dbWrite(
        saveSetting("panelOpacity", val),
        "saveSetting(panelOpacity)",
        (msg) => set({ lastError: msg }),
        emitSettingsChanged,
      );
    },

    setLocaleMode: (m) => {
      set({ localeMode: m });
      dbWrite(
        saveSetting("localeMode", m),
        "saveSetting(localeMode)",
        (msg) => set({ lastError: msg }),
        emitSettingsChanged,
      );
    },

    setClockCollapsed: (v) => {
      set({ clockCollapsed: v });
      dbWrite(
        saveSetting("clockCollapsed", v),
        "saveSetting(clockCollapsed)",
        (msg) => set({ lastError: msg }),
        emitSettingsChanged,
      );
    },

    setWeekCalendarCollapsed: (v) => {
      set({ weekCalendarCollapsed: v });
      dbWrite(
        saveSetting("weekCalendarCollapsed", v),
        "saveSetting(weekCalendarCollapsed)",
        (msg) => set({ lastError: msg }),
        emitSettingsChanged,
      );
    },

    setGroupCompletedByWeek: (v) => {
      set({ groupCompletedByWeek: v });
      dbWrite(
        saveSetting("groupCompletedByWeek", v),
        "saveSetting(groupCompletedByWeek)",
        (msg) => {
          set({ lastError: msg });
          void useSettingsStore.getState().reloadFromDb();
        },
        emitSettingsChanged,
      );
    },

    setAutoSortByPriority: (v) => {
      set({ autoSortByPriority: v });
      const write = prioritySortWrite.catch(() => {}).then(() =>
        saveSetting("autoSortByPriority", v),
      );
      prioritySortWrite = write;
      dbWrite(
        write,
        "saveSetting(autoSortByPriority)",
        (msg) => {
          set({ lastError: msg });
          if (prioritySortWrite === write) {
            void loadSettings().then(({ autoSortByPriority }) => {
              if (prioritySortWrite === write) set({ autoSortByPriority });
            }).catch(() => {});
          }
        },
        emitSettingsChanged,
      );
    },

    setAlwaysOnTop: (v) => {
      set({ alwaysOnTop: v });
      invoke("set_always_on_top", { enabled: v }).catch((e) => {
        const msg = e instanceof Error ? e.message : String(e);
        set({ lastError: `设置置顶失败: ${msg}` });
        void useSettingsStore.getState().reloadFromDb();
      });
    },

    setAutoStart: (v) => {
      set({ autoStart: v });
      // 同步调用 autostart 插件启用/禁用
      import("@tauri-apps/plugin-autostart").then(({ enable, disable }) => {
        if (v) {
          enable().catch((e) => console.error("[LiteNote] autostart enable failed:", e));
        } else {
          disable().catch((e) => console.error("[LiteNote] autostart disable failed:", e));
        }
      }).catch((e) => console.error("[LiteNote] autostart import failed:", e));

      dbWrite(
        saveSetting("autoStart", v),
        "saveSetting(autoStart)",
        (msg) => set({ lastError: msg }),
        emitSettingsChanged,
      );
    },

    setTheme: (t) => {
      set({ theme: t });
      dbWrite(
        saveSetting("theme", t),
        "saveSetting(theme)",
        (msg) => set({ lastError: msg }),
        emitSettingsChanged,
      );
    },

    setProgressAppearance: (value) => {
      set({ progressAppearance: value });
      const write = progressWrite.then(() => saveSetting("progressAppearance", value));
      progressWrite = write.catch(() => {});
      dbWrite(write, "saveSetting(progressAppearance)", (msg) => {
        set({ lastError: msg });
      }, () => {
        if (useSettingsStore.getState().progressAppearance === value) emitSettingsChanged();
      });
    },

    setTodoPriorityAppearance: (patch) => {
      const write = priorityAppearanceWrite.then(() => invoke("set_todo_priority_appearance", { patch }));
      priorityAppearanceWrite = write.catch(() => {});
      dbWrite(write, "set_todo_priority_appearance", (msg) => {
        set({ lastError: msg });
        void useSettingsStore.getState().reloadFromDb();
      });
    },

    setReminderMode: (m) => {
      set({ reminderMode: m });
      dbWrite(
        saveSetting("reminderMode", m),
        "saveSetting(reminderMode)",
        (msg) => set({ lastError: msg }),
        emitSettingsChanged,
      );
    },

    setRemindAdvanceMin: (v) => {
      const val = Math.min(1440, Math.max(1, Math.floor(v || 0)));
      set({ remindAdvanceMin: val });
      dbWrite(
        saveSetting("remindAdvanceMin", val),
        "saveSetting(remindAdvanceMin)",
        (msg) => set({ lastError: msg }),
        emitSettingsChanged,
      );
    },

    setFocusMode: (v) => {
      set({ focusMode: v });
      invoke("set_focus_mode", { enabled: v }).catch((e) => {
        const msg = e instanceof Error ? e.message : String(e);
        set({ lastError: `切换模式失败: ${msg}` });
        void useSettingsStore.getState().reloadFromDb();
      });
    },

    setShortcut: (key, value) => {
      set({ [key]: value } as Partial<SettingsState>);
      dbWrite(
        saveSetting(key, value),
        `saveSetting(${key})`,
        (msg) => {
          set({ lastError: msg });
          void useSettingsStore.getState().reloadFromDb();
        },
        () => {
          emitSettingsChanged();
          if (isWindowShortcut(key)) return;
          invoke("update_shortcuts").catch((e) => {
            const msg = e instanceof Error ? e.message : String(e);
            set({ lastError: `快捷键注册失败: ${msg}` });
            void useSettingsStore.getState().reloadFromDb();
          });
        },
      );
    },

          setLocked: (v) => {
          set({ locked: v });
          dbWrite(
          saveSetting("locked", v),
          "saveSetting(locked)",
          (msg) => set({ lastError: msg }),
          emitSettingsChanged,
          );
          },

          setBackgroundImage: (v) => {
          set({ backgroundImage: v });
          dbWrite(
          saveSetting("backgroundImage", v),
          "saveSetting(backgroundImage)",
          (msg) => set({ lastError: msg }),
          emitSettingsChanged,
          );
          hydrateBackgroundDataUrl(v);
          },
          }),
);

/**
 * 根据落盘的背景图路径，异步读取为 DataURL 并写入内存供渲染。
 * DB 只存路径；图片字节留在磁盘，避免大图写进设置字段。
 */
function hydrateBackgroundDataUrl(path: string | null): void {
  if (!path) {
    useSettingsStore.setState({ backgroundImageDataUrl: null });
    return;
  }
  // 兼容早期直接存 DataURL 的数据
  if (path.startsWith("data:")) {
    useSettingsStore.setState({ backgroundImageDataUrl: path });
    return;
  }
  invoke<string>("read_background_image", { path })
    .then((dataUrl) => useSettingsStore.setState({ backgroundImageDataUrl: dataUrl }))
    .catch((e) => {
      console.error("[LiteNote] 读取背景图片失败:", e);
      useSettingsStore.setState({ backgroundImageDataUrl: null });
    });
}

// ──────────────── 跨窗口设置同步 ────────────────

const SETTINGS_EVENT = "litenote-settings-updated";

type SettingsUpdatedPayload = { ts: number; source?: string };

function emitSettingsChanged(): void {
  Promise.all([
    import("@tauri-apps/api/event"),
    import("@tauri-apps/api/window"),
  ])
    .then(([{ emit }, { getCurrentWindow }]) => {
      let source: string | undefined;
      try {
        source = getCurrentWindow().label;
      } catch {
        source = undefined;
      }
      const payload: SettingsUpdatedPayload = { ts: Date.now(), source };
      void emit(SETTINGS_EVENT, payload);
    })
    .catch(() => {});
}

async function shouldReloadFromSettingsEvent(
  payload: SettingsUpdatedPayload,
): Promise<boolean> {
  if (!payload.source || payload.source === "rust") return true;
  try {
    const { getCurrentWindow } = await import("@tauri-apps/api/window");
    return getCurrentWindow().label !== payload.source;
  } catch {
    return true;
  }
}

let _syncInitDone = false;

export function initSettingsSync(): () => void {
  if (_syncInitDone) return () => {};
  _syncInitDone = true;

  let unlisten: (() => void) | null = null;

  import("@tauri-apps/api/event")
    .then(({ listen }) => {
      listen<SettingsUpdatedPayload>(SETTINGS_EVENT, (event) => {
        void shouldReloadFromSettingsEvent(event.payload).then((reload) => {
          if (reload) {
            void useSettingsStore.getState().reloadFromDb();
          }
        });
      })
        .then((fn) => {
          unlisten = fn;
        })
        .catch(() => {});
    })
    .catch(() => {});

  return () => {
    if (unlisten) {
      unlisten();
      unlisten = null;
    }
    _syncInitDone = false;
  };
}
