import { invoke } from "@tauri-apps/api/core";
import Database from "@tauri-apps/plugin-sql";
import type { TodoItem } from "@/types/todo";
import type { LocaleMode } from "@/i18n";
import { currentListId, DEFAULT_LIST_ID } from "@/lib/lists";
import { parsePriorityColors, type TodoPriorityColors, type TodoPriorityRingWidth } from "@/lib/todoImportanceColors";

const DB_NAME = "sqlite:litenote.db";

// Rust preloads a single connection pool before creating any widget.
export const db = Database.get(DB_NAME);

let pendingTodoWrite: Promise<unknown> = Promise.resolve();

function writeTodo(operation: () => ReturnType<typeof db.execute>): Promise<void> {
  const write = pendingTodoWrite.then(operation);
  pendingTodoWrite = write.catch(() => {});
  return write.then(({ rowsAffected }) => {
    if (rowsAffected > 0) {
      void invoke("webdav_queue_sync").catch(console.error);
    }
  });
}

export function flushTodoWrites(): Promise<unknown> {
  return pendingTodoWrite;
}

// ──────────────── 设置项默认值（单一真实来源） ────────────────

export type ThemeId = "glass" | "dark" | "light";

/** 所有设置项的默认值，作为唯一真实来源 */
export const DEFAULT_SETTINGS = {
  clockCollapsed: true,
  weekCalendarCollapsed: true,
  autoSortByPriority: false,
  groupCompletedByWeek: true,
  panelOpacity: 0.88,
  localeMode: "system" as LocaleMode,
  alwaysOnTop: false,
  autoStart: true,
  theme: "glass" as ThemeId,
  todoPriorityRingWidth: 1 as TodoPriorityRingWidth,
  progressAppearance: { color: "#0ea5e9", followPriority: false, opacity: 16 },
  todoPriorityColors: {} as TodoPriorityColors,
  reminderMode: "popup" as "popup" | "system",
  /** 提醒提前量（分钟），默认 15 分钟 */
  remindAdvanceMin: 15,
  focusMode: false,
  fullWindowWidth: 360,
  fullWindowHeight: 620,
  shortcutToggleWindow: "CmdOrCtrl+Shift+L",
  shortcutFocusMode: "CmdOrCtrl+Shift+F",
  shortcutPin: "CmdOrCtrl+Shift+P",
  /** 锁定窗口：禁止通过顶栏/拖拽手柄移动整个悬浮窗口 */
  locked: false,
  /** 自定义背景图片（DataURL），为 null 时使用主题渐变 */
  backgroundImage: null,
  // WebDAV 同步（密码不在此处，由 Rust 端加密存储）
  webdavEnabled: false,
  webdavUrl: "",
  webdavUser: "",
  webdavRemotePath: "/LiteNote/litenote.json",
};

/** 设置项的运行时类型（非字面量） */
export interface AppSettings {
  readonly clockCollapsed: boolean;
  readonly weekCalendarCollapsed: boolean;
  readonly autoSortByPriority: boolean;
  readonly groupCompletedByWeek: boolean;
  readonly panelOpacity: number;
  readonly localeMode: LocaleMode;
  readonly alwaysOnTop: boolean;
  readonly autoStart: boolean;
  readonly theme: ThemeId;
  readonly todoPriorityRingWidth: TodoPriorityRingWidth;
  readonly progressAppearance: typeof DEFAULT_SETTINGS.progressAppearance;
  readonly todoPriorityColors: TodoPriorityColors;
  readonly reminderMode: "popup" | "system";
  readonly remindAdvanceMin: number;
  readonly focusMode: boolean;
  readonly fullWindowWidth: number;
  readonly fullWindowHeight: number;
  readonly shortcutToggleWindow: string;
  readonly shortcutFocusMode: string;
  readonly shortcutPin: string;
  readonly locked: boolean;
  readonly backgroundImage: string | null;
  readonly webdavEnabled: boolean;
  readonly webdavUrl: string;
  readonly webdavUser: string;
  readonly webdavRemotePath: string;
}

// ──────────────── Todo CRUD ────────────────

export async function loadTodos(): Promise<TodoItem[]> {
  await flushTodoWrites();
  const rows = await db.select<
    Array<{
      id: string;
      text: string;
      color_id: string;
      pinned: number;
      completed: number;
      completed_time: number;
      sort_order: number;
      create_time: number;
      update_time: number;
      due_date: number;
      reminded: number;
      is_recurring: number;
      recurrence_type: string;
      recurrence_config: string;
      note: string;
      progress: number;
    }>
  >(
    "SELECT * FROM todos WHERE list_id=$1 ORDER BY sort_order ASC, update_time DESC, id ASC",
    [currentListId()],
  );
  return rows.map((r) => ({
    id: r.id,
    text: r.text,
    colorId: r.color_id as TodoItem["colorId"],
    pinned: !!r.pinned,
    completed: !!r.completed,
    completedTime: r.completed_time ?? 0,
    sortOrder: r.sort_order,
    createTime: r.create_time,
    updateTime: r.update_time,
    dueDate: r.due_date ?? 0,
    reminded: !!(r.reminded ?? 0),
    isRecurring: !!(r.is_recurring ?? 0),
    recurrenceType: (r.recurrence_type ?? "none") as TodoItem["recurrenceType"],
    recurrenceConfig: r.recurrence_config ?? "",
    note: r.note ?? "",
    progress: r.progress ?? 0,
  }));
}

export function insertTodo(item: TodoItem): Promise<void> {
  const listId = currentListId();
  return writeTodo(async () => {
    const result = await db.execute(
      `INSERT INTO todos (id,text,color_id,pinned,completed,completed_time,sort_order,
         create_time,update_time,due_date,reminded,is_recurring,recurrence_type,recurrence_config,note,progress,list_id)
       SELECT $1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,$12,$13,$14,$15,$16,$17
       WHERE EXISTS (SELECT 1 FROM lists WHERE id=$17 AND deleted=0)`,
      [
        item.id,
        item.text,
        item.colorId,
        item.pinned ? 1 : 0,
        item.completed ? 1 : 0,
        item.completedTime,
        item.sortOrder,
        item.createTime,
        item.updateTime,
        item.dueDate,
        item.reminded ? 1 : 0,
        item.isRecurring ? 1 : 0,
        item.recurrenceType,
        item.recurrenceConfig,
        item.note,
        item.progress,
        listId,
      ],
    );
    if (result.rowsAffected === 0) throw new Error("List is no longer available");
    return result;
  });
}

export function updateTodo(item: TodoItem): Promise<void> {
  const listId = currentListId();
  return writeTodo(() => db.execute(
    `UPDATE todos SET text=$2,color_id=$3,pinned=$4,completed=$5,completed_time=$6,
       sort_order=$7,update_time=MAX($8,update_time+1),due_date=$9,reminded=$10,
       is_recurring=$11,recurrence_type=$12,recurrence_config=$13,note=$14,progress=$15
     WHERE id=$1 AND list_id=$16`,
    [
      item.id,
      item.text,
      item.colorId,
      item.pinned ? 1 : 0,
      item.completed ? 1 : 0,
      item.completedTime,
      item.sortOrder,
      Math.max(item.updateTime, Date.now()),
      item.dueDate,
      item.reminded ? 1 : 0,
      item.isRecurring ? 1 : 0,
      item.recurrenceType,
      item.recurrenceConfig,
      item.note,
      item.progress,
      listId,
    ],
  ));
}

export function updateTodoOrders(
  items: Pick<TodoItem, "id" | "sortOrder">[],
  updateTime: number,
): Promise<void> {
  const listId = currentListId();
  const orders = items.map(({ id, sortOrder }) => ({ id, sortOrder }));
  return writeTodo(() => db.execute(
    `UPDATE todos
     SET sort_order=json_extract(orders.value, '$.sortOrder'),
         update_time=MAX($2,todos.update_time+1)
     FROM json_each($1) AS orders
     WHERE todos.id=json_extract(orders.value, '$.id') AND todos.list_id=$3 AND todos.completed=0
       AND todos.sort_order<>json_extract(orders.value, '$.sortOrder')`,
    [JSON.stringify(orders), updateTime, listId],
  ));
}

export function removeTodo(id: string): Promise<void> {
  return writeTodo(() => db.execute("DELETE FROM todos WHERE id=$1 AND list_id=$2", [id, currentListId()]));
}

export function clearCompletedTodos(): Promise<void> {
  return writeTodo(() => db.execute("DELETE FROM todos WHERE completed=1 AND list_id=$1", [currentListId()]));
}

// ──────────────── Settings CRUD ────────────────

/**
 * 从 DB 加载设置值，缺失字段自动用默认值填充。
 *
 * 标准模式：
 *   DB 有值 → 用 DB 的值
 *   DB 无此 key → 用默认值（不会返回 undefined）
 */
const WINDOW_SETTINGS = new Set<keyof AppSettings>([
  "alwaysOnTop", "locked", "focusMode", "fullWindowWidth", "fullWindowHeight",
]);

export async function loadSettings(): Promise<AppSettings> {
  const id = currentListId();
  const prefix = `window:${id}:`;
  const rows = await db.select<Array<{ key: string; value: string }>>(
    "SELECT key,value FROM settings WHERE key NOT LIKE 'window:%' OR key LIKE $1",
    [`${prefix}%`],
  );
  const result: Record<string, unknown> = { ...DEFAULT_SETTINGS };
  for (const row of rows) {
    const scoped = row.key.startsWith(prefix);
    const key = scoped ? row.key.slice(prefix.length) : row.key;
    if (!Object.prototype.hasOwnProperty.call(DEFAULT_SETTINGS, key)) continue;
    if (scoped !== (id !== DEFAULT_LIST_ID && WINDOW_SETTINGS.has(key as keyof AppSettings))) continue;
    try {
      result[key] = JSON.parse(row.value);
    } catch {
      result[key] = row.value;
    }
  }
  const appearance = result.progressAppearance;
  if (!appearance || typeof appearance !== "object"
    || !("color" in appearance && typeof appearance.color === "string" && /^#[0-9a-f]{6}$/i.test(appearance.color))
    || !("followPriority" in appearance && typeof appearance.followPriority === "boolean")
    || !("opacity" in appearance && typeof appearance.opacity === "number" && Number.isInteger(appearance.opacity)
      && appearance.opacity >= 0 && appearance.opacity <= 100)) {
    result.progressAppearance = DEFAULT_SETTINGS.progressAppearance;
  }
  const storedWidth = result.todoPriorityRingWidth;
  const width = storedWidth && typeof storedWidth === "object" && "width" in storedWidth
    ? storedWidth.width
    : storedWidth;
  result.todoPriorityRingWidth = width === 2 || width === 3 ? width : DEFAULT_SETTINGS.todoPriorityRingWidth;
  result.todoPriorityColors = parsePriorityColors(result.todoPriorityColors);
  return result as unknown as AppSettings;
}

export async function saveSetting<K extends keyof AppSettings>(
  key: K,
  value: AppSettings[K],
): Promise<void> {
  const id = currentListId();
  const storageKey = id !== DEFAULT_LIST_ID && WINDOW_SETTINGS.has(key) ? `window:${id}:${key}` : key;
  await db.execute(
    `INSERT INTO settings (key,value) VALUES ($1,$2) ON CONFLICT(key) DO UPDATE SET value=excluded.value`,
    [storageKey, typeof value === "string" ? value : JSON.stringify(value)],
  );
}
