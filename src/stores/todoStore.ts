import { listen } from "@tauri-apps/api/event";
import { isTauri } from "@tauri-apps/api/core";
import { currentListId } from "@/lib/lists";
import { create } from "zustand";
import type { TodoItem, RecurrenceType } from "@/types/todo";
import {
  loadTodos,
  insertTodo,
  updateTodo,
  updateTodoOrders,
  removeTodo,
  clearCompletedTodos as dbClearCompleted,
} from "@/lib/db";
import { computeNextDueDate } from "@/lib/recurrence";
import { compareManualOrder, prioritySortGroup } from "@/lib/todoSort";

// ──────────────── 类型定义 ────────────────

export interface TodoStoreState {
  todos: TodoItem[];
  draftTodo: { text: string; dueDate: number; saving: boolean } | null;
  /** 最近一次 DB 写入错误信息 */
  lastError: string | null;
  /** 最近一次操作成功提示 */
  lastSuccess: string | null;
}

export interface TodoStoreActions {
  init: () => Promise<void>;
  reloadFromDb: () => Promise<void>;
  startTodoDraft: (dueDate?: number) => void;
  updateTodoDraft: (text: string) => void;
  commitTodoDraft: () => void;
  /** 实时更新文本（仅内存，不写 DB） */
  updateTodoText: (id: string, text: string) => void;
  /** 提交编辑（blur / Enter 时调用）：写 DB */
  commitTodoEdit: (id: string) => void;
  deleteTodo: (id: string) => void;
  clearCompletedTodos: () => void;
  togglePinned: (id: string) => void;
  toggleCompleted: (id: string) => void;
  setTodoColor: (id: string, colorId: TodoItem["colorId"]) => void;
  setTodoDueDate: (id: string, dueDate: number) => void;
  /** 设置备注文本（空串表示无） */
  setTodoNote: (id: string, note: string) => void;
  /** 设置完成进度 0-100（0 表示不启用进度） */
  setTodoProgress: (id: string, progress: number) => void;
  setTodoRecurrence: (
    id: string,
    isRecurring: boolean,
    type: RecurrenceType,
    config: string,
  ) => void;
  /** 直接更新一条 todo（用于自动推进循环时间等场景） */
  updateTodoDirect: (id: string, dueDate: number) => void;
  /** 拖拽排序：自动排序开启时，仅调整相同置顶状态、相同优先级的待办 */
  reorderTodos: (fromId: string, toId: string, byPriority?: boolean) => void;
  /** 复制待办到指定截止日期（生成新条目，原始不变） */
  duplicateTodo: (id: string, dueDate: number) => void;
  clearError: () => void;
  /** 设置操作成功提示 */
  setSuccess: (msg: string) => void;
  clearSuccess: () => void;
}

function nextOrder(todos: TodoItem[]): number {
  if (todos.length === 0) return 1;
  return Math.max(...todos.map((x) => x.sortOrder)) + 1;
}

// ──────────────── 异步 DB 写（带错误反馈） ────────────────

function dbWrite(
  promise: Promise<unknown>,
  label: string,
  onError: (msg: string) => void,
): void {
  promise
    .then(() => console.log(`[LiteNote] ${label} ✅`))
    .catch((e) => {
      const msg = e instanceof Error ? e.message : String(e);
      console.error(`[LiteNote] ${label} ❌`, e);
      onError(`${label} 失败: ${msg}`);
    });
}

// ──────────────── Store ────────────────

let reloadSequence = 0;

export const useTodoStore = create<TodoStoreState & TodoStoreActions>()(
  (set, get) => ({
    todos: [],
    draftTodo: null,
    lastError: null,
    lastSuccess: null,

    clearError: () => set({ lastError: null }),
    clearSuccess: () => set({ lastSuccess: null }),
    setSuccess: (msg) => set({ lastSuccess: msg }),

    init: () => get().reloadFromDb(),

    reloadFromDb: async () => {
      const sequence = ++reloadSequence;
      const todos = await loadTodos();
      if (sequence === reloadSequence) set({ todos });
    },

    // ── Todo 操作（乐观更新：同步改 state，异步写 DB） ──

    startTodoDraft: (dueDate = 0) => {
      if (!get().draftTodo) {
        set({ draftTodo: { text: "", dueDate, saving: false } });
      }
    },

    updateTodoDraft: (text) => {
      const draftTodo = get().draftTodo;
      if (draftTodo && !draftTodo.saving) {
        set({ draftTodo: { ...draftTodo, text } });
      }
    },

    commitTodoDraft: () => {
      const { draftTodo, todos } = get();
      if (!draftTodo || draftTodo.saving) return;
      if (!draftTodo.text.trim()) {
        set({ draftTodo: null });
        return;
      }

      const now = Date.now();
      const item: TodoItem = {
        id: crypto.randomUUID(),
        text: draftTodo.text,
        colorId: "none",
        pinned: false,
        completed: false,
        completedTime: 0,
        sortOrder: nextOrder(todos),
        createTime: now,
        updateTime: now,
        dueDate: draftTodo.dueDate,
        reminded: false,
        isRecurring: false,
        recurrenceType: "none",
        recurrenceConfig: "",
        note: "",
        progress: 0,
      };
      set({ draftTodo: { ...draftTodo, saving: true } });
      dbWrite(
        insertTodo(item).then(() => {
          set((s) => ({
            draftTodo: null,
            todos: s.todos.some((todo) => todo.id === item.id) ? s.todos : [...s.todos, item],
          }));
          void get().reloadFromDb().catch(console.error);
        }),
        "addTodo",
        (msg) => set({ draftTodo, lastError: msg }),
      );
    },

    updateTodoText: (id, text) => {
      set((s) => ({
        todos: s.todos.map((x) =>
          x.id === id ? { ...x, text } : x,
        ),
      }));
    },

    commitTodoEdit: (id) => {
      const item = get().todos.find((x) => x.id === id);
      if (!item) return;

      // 保留编辑时的显示顺序，数据库写入时会刷新同步用的时间戳
      set((s) => ({
        todos: s.todos.map((x) => (x.id === id ? item : x)),
      }));
      dbWrite(
        updateTodo(item),
        "updateTodo",
        (msg) => set({ lastError: msg }),
      );
    },

    deleteTodo: (id) => {
      set((s) => ({ todos: s.todos.filter((x) => x.id !== id) }));
      dbWrite(
        removeTodo(id),
        "deleteTodo",
        (msg) => set({ lastError: msg }),
      );
    },

    clearCompletedTodos: () => {
      set((s) => ({ todos: s.todos.filter((x) => !x.completed) }));
      dbWrite(
        dbClearCompleted(),
        "clearCompletedTodos",
        (msg) => set({ lastError: msg }),
      );
    },

    togglePinned: (id) => {
      const now = Date.now();
      let updated!: TodoItem;
      set((s) => ({
        todos: s.todos.map((x) =>
          x.id === id
            ? ((updated = { ...x, pinned: !x.pinned, updateTime: now }), updated)
            : x,
        ),
      }));
      if (updated) {
        dbWrite(
          updateTodo(updated),
          "togglePinned",
          (msg) => set({ lastError: msg }),
        );
      }
    },

    toggleCompleted: (id) => {
      const target = get().todos.find((x) => x.id === id);
      if (!target) return;

      // 循环待办：本体推进到下一轮，并在「已完成」下新增一条本轮完成记录
      if (target.isRecurring && !target.completed) {
        const now = Date.now();
        const nextDue = computeNextDueDate(
          target.dueDate,
          target.recurrenceType,
          target.recurrenceConfig,
        );

        const recordId = crypto.randomUUID();
        const record: TodoItem = {
          ...target,
          id: recordId,
          completed: true,
          completedTime: now,
          dueDate: target.dueDate, // 记录本轮截止时间
          isRecurring: false, // 完成记录不再循环
          recurrenceType: "none",
          recurrenceConfig: "",
          pinned: false,
          reminded: true,
          sortOrder: nextOrder(get().todos),
          createTime: target.createTime,
          updateTime: now,
        };

        const advanced: TodoItem = {
          ...target,
          // 本体保持未完成、继续循环，仅滚动到下一轮
          dueDate: nextDue,
          reminded: false,
          updateTime: now,
        };

        set((s) => ({ todos: [...s.todos, record] }));
        set((s) => ({
          todos: s.todos.map((x) => (x.id === id ? advanced : x)),
        }));

        dbWrite(
          insertTodo(record),
          "completeRecurring(record)",
          (msg) => set({ lastError: msg }),
        );
        dbWrite(
          updateTodo(advanced),
          "completeRecurring(advance)",
          (msg) => set({ lastError: msg }),
        );
        return;
      }

      // 非循环待办 / 取消已完成：沿用原有逻辑
      const now = Date.now();
      let updated!: TodoItem;
      set((s) => ({
        todos: s.todos.map((x) => {
          if (x.id !== id) return x;
          const nextCompleted = !x.completed;
          return ((updated = {
            ...x,
            completed: nextCompleted,
            // 完成时记录完成时间；取消完成时清零
            completedTime: nextCompleted ? now : 0,
            pinned: nextCompleted ? false : x.pinned,
            updateTime: now,
          }),
          updated);
        }),
      }));
      if (updated) {
        dbWrite(
          updateTodo(updated),
          "toggleCompleted",
          (msg) => set({ lastError: msg }),
        );
      }
    },

    setTodoColor: (id, colorId) => {
      let updated!: TodoItem;
      set((s) => ({
        todos: s.todos.map((x) =>
          x.id === id
            ? // 仅改颜色，不刷新 updateTime，避免触发按更新时间回退的重排
              ((updated = { ...x, colorId }), updated)
            : x,
        ),
      }));
      if (updated) {
        dbWrite(
          updateTodo(updated),
          "setTodoColor",
          (msg) => set({ lastError: msg }),
        );
      }
    },

    setTodoDueDate: (id, dueDate) => {
      let updated!: TodoItem;
      set((s) => ({
        todos: s.todos.map((x) =>
          x.id === id
            ? ((updated = {
                ...x,
                dueDate,
                // 仅改截止时间，不刷新 updateTime，避免触发按更新时间回退的重排
                // 重新设置截止时间后，进入新一轮提醒窗口，清空 reminded
                reminded: false,
              }), updated)
            : x,
        ),
      }));
      if (updated) {
        dbWrite(
          updateTodo(updated),
          "setTodoDueDate",
          (msg) => set({ lastError: msg }),
        );
      }
    },

    setTodoRecurrence: (id, isRecurring, type, config) => {
      let updated!: TodoItem;
      set((s) => ({
        todos: s.todos.map((x) =>
          x.id === id
            ? ((updated = {
                ...x,
                isRecurring,
                recurrenceType: type,
                recurrenceConfig: config,
                // 设为循环时重置 reminded，确保新轮次能提醒
                reminded: isRecurring ? false : x.reminded,
                // 仅改循环规则，不刷新 updateTime，避免触发按更新时间回退的重排
              }),
              updated)
            : x,
        ),
      }));
      if (updated) {
        dbWrite(
          updateTodo(updated),
          "setTodoRecurrence",
          (msg) => set({ lastError: msg }),
        );
      }
    },

    setTodoNote: (id, note) => {
      let updated!: TodoItem;
      set((s) => ({
        todos: s.todos.map((x) =>
          x.id === id
            ? // 备注仅改内容，不刷新 updateTime，避免触发按更新时间回退的重排
              ((updated = { ...x, note }), updated)
            : x,
        ),
      }));
      if (updated) {
        dbWrite(
          updateTodo(updated),
          "setTodoNote",
          (msg) => set({ lastError: msg }),
        );
      }
    },

    setTodoProgress: (id, progress) => {
      const clamped = Math.max(0, Math.min(100, Math.round(progress)));
      let updated!: TodoItem;
      set((s) => ({
        todos: s.todos.map((x) =>
          x.id === id
            ? // 进度仅改数值，不刷新 updateTime，避免触发按更新时间回退的重排
              ((updated = { ...x, progress: clamped }), updated)
            : x,
        ),
      }));
      if (updated) {
        dbWrite(
          updateTodo(updated),
          "setTodoProgress",
          (msg) => set({ lastError: msg }),
        );
      }
    },

    updateTodoDirect: (id, dueDate) => {
      const now = Date.now();
      let updated!: TodoItem;
      set((s) => ({
        todos: s.todos.map((x) =>
          x.id === id
            ? ((updated = {
                ...x,
                dueDate,
                reminded: false,
                updateTime: now,
              }),
              updated)
            : x,
        ),
      }));
      if (updated) {
        dbWrite(
          updateTodo(updated),
          "updateTodoDirect",
          (msg) => set({ lastError: msg }),
        );
      }
    },

    reorderTodos: (fromId, toId, byPriority = false) => {
      const { todos } = get();
      if (fromId === toId) return;
      const active = todos.filter((x) => !x.completed);
      const source = active.find((item) => item.id === fromId);
      if (!source) return;
      const group = prioritySortGroup(source);
      const isInGroup = (item: TodoItem) => prioritySortGroup(item) === group;
      if (byPriority) active.sort(compareManualOrder);
      const sortable = byPriority ? active.filter(isInGroup) : active;
      const fromIndex = sortable.findIndex((item) => item.id === fromId);
      const toIndex = sortable.findIndex((item) => item.id === toId);
      if (toIndex < 0) return;

      const [moved] = sortable.splice(fromIndex, 1);
      sortable.splice(toIndex, 0, moved);

      // 组内调整沿用组员在手动顺序里的位置，保留其他待办的相对顺序。
      let groupIndex = 0;
      const reordered = byPriority
        ? active.map((item) => isInGroup(item) ? sortable[groupIndex++] : item)
        : sortable;
      // 已有排序值重复时重新编号，确保组内调整重启后仍可恢复。
      const keepExistingOrders = byPriority && new Set(active.map((item) => item.sortOrder)).size === active.length;
      const now = Date.now();
      const updated = reordered.map((item, index) => {
        const sortOrder = keepExistingOrders ? active[index].sortOrder : index + 1;
        if (item.sortOrder === sortOrder) return item;
        return { ...item, sortOrder, updateTime: Math.max(now, item.updateTime + 1) };
      });

      set({ todos: [...updated, ...todos.filter((item) => item.completed)] });
      dbWrite(updateTodoOrders(updated, now), "reorderTodos", (msg) => {
        set({ lastError: msg });
        void get().reloadFromDb().catch((error) => {
          console.error("[LiteNote] 重新加载待办失败:", error);
        });
      });
    },

    duplicateTodo: (id, dueDate) => {
      const original = get().todos.find((x) => x.id === id);
      if (!original) return;

      const now = Date.now();
      const newId = crypto.randomUUID();
      const copy: TodoItem = {
        id: newId,
        text: original.text,
        colorId: original.colorId,
        pinned: false,
        completed: false,
        completedTime: 0,
        sortOrder: original.sortOrder + 0.5,
        createTime: now,
        updateTime: now,
        dueDate,
        reminded: false,
        isRecurring: false,
        recurrenceType: "none",
        recurrenceConfig: "",
        note: original.note,
        progress: original.progress,
      };

      // 插入到原条目后方，重排 sortOrder
      const todos = [...get().todos];
      const idx = todos.findIndex((x) => x.id === id);
      if (idx === -1) return;
      todos.splice(idx + 1, 0, copy);

      const active = todos.filter((x) => !x.completed);
      const completed = todos.filter((x) => x.completed);
      const reordered = [
        ...active.map((t, i) => ({ ...t, sortOrder: i + 1 })),
        ...completed,
      ];
      set({ todos: reordered });

      const dbCopy = reordered.find((x) => x.id === newId);
      if (dbCopy) {
        dbWrite(
          insertTodo(dbCopy),
          "duplicateTodo",
          (msg) => set({ lastError: msg }),
        );
      }
    },
  }),
);

// ──────────────── 跨窗口待办同步 ────────────────

const TODOS_EVENT = "litenote-todos-updated";

export function initTodosSync(): () => void {
  if (!isTauri()) return () => {};
  let disposed = false;
  let unlisten: (() => void) | undefined;
  listen<{ listIds?: string[] | null }>(TODOS_EVENT, (event) => {
    const listIds = event.payload.listIds;
    if (!disposed && (!listIds || listIds.includes(currentListId()))) {
      void useTodoStore.getState().reloadFromDb().catch(console.error);
    }
  }).then((stop) => {
    if (disposed) stop();
    else unlisten = stop;
  }).catch(console.error);
  return () => { disposed = true; unlisten?.(); };
}
