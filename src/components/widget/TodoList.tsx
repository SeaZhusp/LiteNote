import { useMemo, useState } from "react";
import {
  SortableContext,
  verticalListSortingStrategy,
} from "@dnd-kit/sortable";
import type { Locale } from "@/i18n";
import { t } from "@/i18n";
import { useSettingsStore } from "@/stores/settingsStore";
import { bucketCompletedByWeek, sortTodos, bucketCompletedByTime, effectiveCompletedTime } from "@/lib/todoSort";
import { FOCUS_MAX_LIST_HEIGHT } from "@/lib/focusWindowSize";
import type { TodoItem } from "@/types/todo";
import { TodoRow, TodoTextEditor } from "./TodoRow";

const emptyCenter =
  "flex min-h-0 flex-1 flex-col items-center justify-center px-4 py-6 text-center text-sm";
const emptyStyle = { color: "var(--ln-theme-text-secondary)" } as React.CSSProperties;

interface TodoListProps {
  locale: Locale;
  todos: TodoItem[];
  draft?: {
    text: string;
    readOnly: boolean;
    onChange: (text: string) => void;
    onEnd: () => void;
  };
  selectedId: string | null;
  editingId: string | null;
  emptyHint: string;
  /** 专注模式：仅未完成、只读列表 */
  focusMode?: boolean;
  autoSortByPriority: boolean;
  /** 视图筛选：进行中 / 已完成（由 WidgetShell 的 Segment 控制） */
  todoView?: "active" | "completed";
  /** 周日历选中日期（null 表示不筛选）；已完成视图按 completedTime 落在当天叠加过滤 */
  selectedDate?: number | null;
  onSelect: (id: string) => void;
  onContextMenu: (e: React.MouseEvent, id: string) => void;
  onChangeText: (id: string, text: string) => void;
  onEndEdit: () => void;
  onToggleCompleted: (id: string) => void;
  /** hover 删除图标点击后请求删除（需二次确认） */
  onRequestDelete: (id: string) => void;
  /** 当前打开「备注与进度」气泡的待办 id（null 表示无） */
  openNoteForId?: string | null;
  /** 传入待办 id 打开气泡，传入 null 关闭 */
  onOpenNote?: (id: string | null) => void;
}

export function TodoList({
  locale,
  todos,
  draft,
  selectedId,
  editingId,
  emptyHint,
  focusMode = false,
  autoSortByPriority,
  todoView = "active",
  selectedDate = null,
  onSelect,
  onContextMenu,
  onChangeText,
  onEndEdit,
  onToggleCompleted,
  onRequestDelete,
  openNoteForId = null,
  onOpenNote,
}: TodoListProps) {
  const weekly = useSettingsStore((s) => s.groupCompletedByWeek);
  const { activeSorted, hasCompleted, activeIds, completedBuckets } = useMemo(() => {
    const active = todos.filter((x) => !x.completed);
    let done = todos.filter((x) => x.completed);
    // 叠加周日历选中日期：已完成视图按完成时间落在当天过滤
    if (selectedDate !== null) {
      const start = new Date(selectedDate);
      start.setHours(0, 0, 0, 0);
      const dayStart = start.getTime();
      const nextDay = start.setDate(start.getDate() + 1);
      done = done.filter((x) => {
        const time = effectiveCompletedTime(x);
        return time >= dayStart && time < nextDay;
      });
    }
    const activeSorted = sortTodos(active, autoSortByPriority);
    return {
      activeSorted,
      hasCompleted: done.length > 0,
      activeIds: activeSorted.map((x) => x.id),
      completedBuckets: weekly ? bucketCompletedByWeek(done, autoSortByPriority) : bucketCompletedByTime(done, autoSortByPriority),
    };
  }, [todos, selectedDate, autoSortByPriority, weekly]);

  // 已完成视图：分组折叠态（默认全部展开）
  const [collapsedBuckets, setCollapsedBuckets] = useState<
    Record<string, boolean>
  >({});

  const renderRows = (list: TodoItem[]) =>
    list.map((todo) => (
      <TodoRow
        key={todo.id}
        todo={todo}
        locale={locale}
        focusMode={focusMode}
        selected={todo.id === selectedId}
        editing={todo.id === editingId}
        onSelect={() => onSelect(todo.id)}
        onContextMenu={(e) => onContextMenu(e, todo.id)}
        onChangeText={(text) => onChangeText(todo.id, text)}
        onEndEdit={onEndEdit}
        onToggleCompleted={() => onToggleCompleted(todo.id)}
        onRequestDelete={() => onRequestDelete(todo.id)}
        openNoteForId={openNoteForId}
        onOpenNote={onOpenNote}
      />
    ));

  if (focusMode) {
    if (activeSorted.length === 0) {
      return (
        <div
          className={`${emptyCenter} min-h-0 flex-1 whitespace-pre-line`}
          style={emptyStyle}
        >
          {emptyHint}
        </div>
      );
    }

    return (
      <div className="flex min-h-0 flex-1 flex-col overflow-hidden">
        <div
          className="min-h-0 flex-1 overflow-y-auto"
          style={{ maxHeight: FOCUS_MAX_LIST_HEIGHT }}
        >
          {renderRows(activeSorted)}
        </div>
      </div>
    );
  }

  if (todos.length === 0 && !draft) {
    return (
      <div className={emptyCenter} style={emptyStyle}>
        {emptyHint}
      </div>
    );
  }

  // 已完成视图：按完成时间互斥分桶渲染
  if (todoView === "completed") {
    const bucketTitles: Record<string, string> = {
      today: t(locale, "completedToday"),
      "3days": t(locale, "completed3Days"),
      "7days": t(locale, "completed7Days"),
      "30days": t(locale, "completed30Days"),
      older: t(locale, "completedOlder"),
    };
    const visibleBuckets = completedBuckets.filter((b) => b.items.length > 0);

    if (visibleBuckets.length === 0) {
      return (
        <div className={emptyCenter} style={emptyStyle}>
          {selectedDate !== null
            ? locale === "zh-CN"
              ? "该日期暂无已完成待办"
              : "No completed tasks for this day"
            : t(locale, "emptyNoCompleted")}
        </div>
      );
    }

    return (
      <div className="flex min-h-0 flex-1 flex-col overflow-hidden">
        <div className="min-h-0 flex-1 overflow-y-auto">
          {visibleBuckets.map((bucket) => {
            const collapsed = collapsedBuckets[bucket.id] ?? false;
            return (
              <div key={bucket.id} data-tauri-no-drag>
                <button
                  type="button"
                  className="flex w-full items-center justify-between gap-2 px-3 py-2 text-left text-sm hover:bg-[var(--ln-theme-surface-hover)]"
                  style={{ color: "var(--ln-theme-text)" }}
                  onClick={() =>
                    setCollapsedBuckets((prev) => ({
                      ...prev,
                      [bucket.id]: !collapsed,
                    }))
                  }
                >
                  <span>
                    {"title" in bucket ? bucket.title : bucketTitles[bucket.id]} ({bucket.items.length})
                  </span>
                  <span
                    className="text-xs"
                    style={{ color: "var(--ln-theme-text-secondary)" }}
                    aria-hidden
                  >
                    {collapsed ? "▶" : "▼"}
                  </span>
                </button>
                {!collapsed ? (
                  <SortableContext
                    items={bucket.items.map((x) => x.id)}
                    strategy={verticalListSortingStrategy}
                  >
                    {renderRows(bucket.items)}
                  </SortableContext>
                ) : null}
              </div>
            );
          })}
        </div>
      </div>
    );
  }

  return (
    <div className="flex min-h-0 flex-1 flex-col overflow-hidden">
      <div className="min-h-0 flex-1 overflow-y-auto">
        {activeSorted.length > 0 ? (
          <SortableContext
            items={activeIds}
            strategy={verticalListSortingStrategy}
          >
            {renderRows(activeSorted)}
          </SortableContext>
        ) : !draft && (
          <div className={emptyCenter} style={emptyStyle}>
            {hasCompleted
              ? t(locale, "emptyNoActive")
              : emptyHint}
          </div>
        )}
        {draft && (
          <div
            data-tauri-no-drag
            className="flex min-h-12 items-center py-1 ps-10 pe-2 sm:ps-11 sm:pe-3"
            style={{
              borderBottom: "1px solid var(--ln-theme-border-light)",
              background: "var(--ln-theme-surface-active)",
            }}
          >
            <TodoTextEditor {...draft} label={t(locale, "footerAddTooltip")} />
          </div>
        )}
      </div>
    </div>
  );
}
