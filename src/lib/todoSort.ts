import { TODO_COLOR_IMPORTANCE_ORDER } from "@/lib/todoImportanceColors";
import type { TodoItem } from "@/types/todo";

export function prioritySortGroup(todo: TodoItem): number {
  const priority = Math.max(0, TODO_COLOR_IMPORTANCE_ORDER.indexOf(todo.colorId));
  return priority + (todo.pinned ? TODO_COLOR_IMPORTANCE_ORDER.length : 0);
}

export function compareManualOrder(a: TodoItem, b: TodoItem): number {
  if (a.sortOrder !== b.sortOrder) return a.sortOrder - b.sortOrder;
  // 已完成的按完成时间倒序；未完成的回退到更新时间倒序
  const at = a.completed ? a.completedTime : a.updateTime;
  const bt = b.completed ? b.completedTime : b.updateTime;
  return bt - at;
}

export function sortTodos(list: TodoItem[], byPriority = false): TodoItem[] {
  return [...list].sort((a, b) => {
    const groupOrder = byPriority
      ? prioritySortGroup(b) - prioritySortGroup(a)
      : Number(b.pinned) - Number(a.pinned);
    return groupOrder || compareManualOrder(a, b);
  });
}

export type CompletedBucketId =
  | "today"
  | "3days"
  | "7days"
  | "30days"
  | "older";

export interface CompletedBucket {
  id: CompletedBucketId;
  /** 同一天内可按优先级排序，同级按完成时间倒序。 */
  items: TodoItem[];
}

const DAY = 86_400_000;

/**
 * 按 completedTime 互斥分桶：某条已完成项只会落入“最紧”的桶。
 * 顺序：今天 → 近 3 天 → 近 7 天 → 近 30 天 → 30 天前。
 * completedTime 为空（历史数据）时回退到 updateTime。
 */
export function effectiveCompletedTime(todo: TodoItem): number {
  return todo.completedTime > 0 ? todo.completedTime : todo.updateTime;
}

function compareCompleted(a: TodoItem, b: TodoItem, byPriority: boolean): number {
  const at = effectiveCompletedTime(a);
  const bt = effectiveCompletedTime(b);
  if (byPriority) {
    const day = new Date(bt).setHours(0, 0, 0, 0) - new Date(at).setHours(0, 0, 0, 0);
    if (day) return day;
    const priority = TODO_COLOR_IMPORTANCE_ORDER.indexOf(b.colorId) - TODO_COLOR_IMPORTANCE_ORDER.indexOf(a.colorId);
    if (priority) return priority;
  }
  return bt - at || a.id.localeCompare(b.id);
}

// Use local calendar dates so a DST change cannot move a task into another week.
export function bucketCompletedByWeek(list: TodoItem[], byPriority: boolean) {
  const weeks = new Map<number, TodoItem[]>();
  for (const item of list) {
    const monday = new Date(effectiveCompletedTime(item));
    monday.setDate(monday.getDate() - (monday.getDay() + 6) % 7);
    const start = monday.setHours(0, 0, 0, 0);
    const items = weeks.get(start);
    if (items) items.push(item);
    else weeks.set(start, [item]);
  }
  const year = new Date().getFullYear();
  const label = (date: Date) => {
    const prefix = date.getFullYear() === year ? "" : date.getFullYear() + "/";
    return prefix + (date.getMonth() + 1) + "/" + date.getDate();
  };
  return [...weeks.entries()].sort(([a], [b]) => b - a).map(([start, items]) => {
    const sunday = new Date(start);
    sunday.setDate(sunday.getDate() + 6);
    items.sort((a, b) => {
      const priority = byPriority
        ? TODO_COLOR_IMPORTANCE_ORDER.indexOf(b.colorId) - TODO_COLOR_IMPORTANCE_ORDER.indexOf(a.colorId)
        : 0;
      return priority || effectiveCompletedTime(b) - effectiveCompletedTime(a) || a.id.localeCompare(b.id);
    });
    return { id: "week-" + start, title: label(new Date(start)) + " – " + label(sunday), items };
  });
}

export function bucketCompletedByTime(list: TodoItem[], byPriority = false): CompletedBucket[] {
  const now = Date.now();
  const startOfToday = new Date();
  startOfToday.setHours(0, 0, 0, 0);
  const todayStart = startOfToday.getTime();

  const buckets: Record<CompletedBucketId, TodoItem[]> = {
    today: [],
    "3days": [],
    "7days": [],
    "30days": [],
    older: [],
  };

  for (const todo of list) {
    const ct = effectiveCompletedTime(todo);
    if (ct >= todayStart) {
      buckets.today.push(todo);
    } else if (ct >= now - 3 * DAY) {
      buckets["3days"].push(todo);
    } else if (ct >= now - 7 * DAY) {
      buckets["7days"].push(todo);
    } else if (ct >= now - 30 * DAY) {
      buckets["30days"].push(todo);
    } else {
      buckets.older.push(todo);
    }
  }

  return (
    [
      ["today", buckets.today],
      ["3days", buckets["3days"]],
      ["7days", buckets["7days"]],
      ["30days", buckets["30days"]],
      ["older", buckets.older],
    ] as const
  ).map(([id, items]) => ({
    id,
    items: items.sort((a, b) => compareCompleted(a, b, byPriority)),
  }));
}
