import { useCallback, useEffect, useMemo, useState } from "react";
import { invoke, isTauri } from "@tauri-apps/api/core";
import { listen, type UnlistenFn } from "@tauri-apps/api/event";
import {
  DndContext,
  DragOverlay,
  pointerWithin,
  rectIntersection,
  PointerSensor,
  KeyboardSensor,
  useSensor,
  useSensors,
  type CollisionDetection,
  type DragEndEvent,
  type DragStartEvent,
} from "@dnd-kit/core";
import {
  sortableKeyboardCoordinates,
} from "@dnd-kit/sortable";
import { resolveLocale, t } from "@/i18n";
import { AboutModal } from "./AboutModal";
import { useWidgetActions } from "@/hooks/useWidgetActions";
import { useFocusWindowSize } from "@/hooks/useFocusWindowSize";
import { useTodoWindowDrag } from "@/hooks/useTodoWindowDrag";
import { useSettingsStore } from "@/stores/settingsStore";
import { useTodoStore } from "@/stores/todoStore";
import type { TodoColorId, TodoItem } from "@/types/todo";
import { generateExportContent, saveTxt } from "@/lib/exportTodos";
import { db } from "@/lib/db";
import { currentListId, LIST_DIALOG_EVENT, LISTS_EVENT, type TodoListInfo } from "@/lib/lists";
import { ClockSection } from "./ClockSection";
import { ConfirmDialog } from "./ConfirmDialog";
import { DatePicker } from "./DatePicker";
import { FooterBar } from "./FooterBar";
import { HeaderBar } from "./HeaderBar";
import { RecurrencePicker } from "./RecurrencePicker";
import { SettingsModal } from "./SettingsModal";
import { TodoContextMenu } from "./TodoContextMenu";
import { TodoList } from "./TodoList";
import { WeekCalendar } from "./WeekCalendar";
import { FocusDragHandle } from "./FocusDragHandle";
import { ListDialog, type ListAction } from "./ListDialog";

/** 获取指定时间戳当天的开始时间（00:00:00） */
function startOfDay(ts: number): number {
  const d = new Date(ts);
  d.setHours(0, 0, 0, 0);
  return d.getTime();
}

/** 获取指定时间戳当天的结束时间（23:59:59.999） */
function endOfDay(ts: number): number {
  return startOfDay(ts) + 86_399_999;
}

export function WidgetShell() {
  const alwaysOnTop = useSettingsStore((s) => s.alwaysOnTop);
  const setAlwaysOnTop = useSettingsStore((s) => s.setAlwaysOnTop);
  const locked = useSettingsStore((s) => s.locked);
  const setLocked = useSettingsStore((s) => s.setLocked);
  const backgroundImage = useSettingsStore((s) => s.backgroundImage);
  const backgroundImageDataUrl = useSettingsStore((s) => s.backgroundImageDataUrl);
  const setBackgroundImage = useSettingsStore((s) => s.setBackgroundImage);
  const panelOpacity = useSettingsStore((s) => s.panelOpacity);
  const setPanelOpacity = useSettingsStore((s) => s.setPanelOpacity);
  const localeMode = useSettingsStore((s) => s.localeMode);
  const setLocaleMode = useSettingsStore((s) => s.setLocaleMode);
  const clockCollapsed = useSettingsStore((s) => s.clockCollapsed);
  const setClockCollapsed = useSettingsStore((s) => s.setClockCollapsed);
  const weekCalendarCollapsed = useSettingsStore((s) => s.weekCalendarCollapsed);
  const setWeekCalendarCollapsed = useSettingsStore((s) => s.setWeekCalendarCollapsed);
  const autoSortByPriority = useSettingsStore((s) => s.autoSortByPriority);
  const setAutoSortByPriority = useSettingsStore((s) => s.setAutoSortByPriority);
  const autoStart = useSettingsStore((s) => s.autoStart);
  const setAutoStart = useSettingsStore((s) => s.setAutoStart);
  const theme = useSettingsStore((s) => s.theme);
  const setTheme = useSettingsStore((s) => s.setTheme);
  const reminderMode = useSettingsStore((s) => s.reminderMode);
  const setReminderMode = useSettingsStore((s) => s.setReminderMode);
  const remindAdvanceMin = useSettingsStore((s) => s.remindAdvanceMin);
  const setRemindAdvanceMin = useSettingsStore((s) => s.setRemindAdvanceMin);
  const focusMode = useSettingsStore((s) => s.focusMode);
  const settingsInitialized = useSettingsStore((s) => s.initialized);
  const lastSettingsError = useSettingsStore((s) => s.lastError);
  const clearSettingsError = useSettingsStore((s) => s.clearError);
  const lastTodoError = useTodoStore((s) => s.lastError);
  const clearTodoError = useTodoStore((s) => s.clearError);
  const lastTodoSuccess = useTodoStore((s) => s.lastSuccess);
  const clearTodoSuccess = useTodoStore((s) => s.clearSuccess);
  const setTodoSuccess = useTodoStore((s) => s.setSuccess);
  const [lists, setLists] = useState<TodoListInfo[]>([]);
  const [listAction, setListAction] = useState<ListAction | null>(null);
  const [moveTodoId, setMoveTodoId] = useState<string | null>(null);
  const [pendingDeleteListId, setPendingDeleteListId] = useState<string | null>(null);
  const [transferListId, setTransferListId] = useState<string | null>(null);

  // 周日历选中日期（null 表示不筛选）
  const [selectedDate, setSelectedDate] = useState<number | null>(null);
  // 待办视图筛选：进行中 / 已完成
  const [todoView, setTodoView] = useState<"active" | "completed">("active");
  const [showSettings, setShowSettings] = useState(false);
  const [showAbout, setShowAbout] = useState(false);

  const onReceiveTodo = useCallback(({ completed, dueDate }: Pick<TodoItem, "completed" | "dueDate">) => {
    setTodoView(completed ? "completed" : "active");
    setSelectedDate((date) => date !== null && (dueDate < date || dueDate > endOfDay(date)) ? null : date);
  }, []);
  const { isDropTarget, start: startWindowDrag, drop: dropOnWindow, cancel: cancelWindowDrag } =
    useTodoWindowDrag(onReceiveTodo);

  // 直接获取 setTodoDueDate（拖拽到日历日期时需用）
  const setTodoProgress = useTodoStore((s) => s.setTodoProgress);
  const setTodoDueDate = useTodoStore((s) => s.setTodoDueDate);

  const lastError = lastSettingsError || lastTodoError;

  // 错误展示（自动清除）
  useEffect(() => {
    if (lastSettingsError) {
      const id = window.setTimeout(() => clearSettingsError(), 4000);
      return () => window.clearTimeout(id);
    }
  }, [lastSettingsError, clearSettingsError]);

  useEffect(() => {
    if (lastTodoError) {
      const id = window.setTimeout(() => clearTodoError(), 4000);
      return () => window.clearTimeout(id);
    }
  }, [lastTodoError, clearTodoError]);

  useEffect(() => {
    if (lastTodoSuccess) {
      const id = window.setTimeout(() => clearTodoSuccess(), 2500);
      return () => window.clearTimeout(id);
    }
  }, [lastTodoSuccess, clearTodoSuccess]);

  const locale = useMemo(() => resolveLocale(localeMode), [localeMode]);
  const listId = currentListId();
  const currentList = lists.find((list) => list.id === listId) ?? { id: listId, name: "" };
  const listTitle = currentList.name || t(locale, "appName");
  const destinations = lists.filter((list) => list.id !== listId);

  useEffect(() => {
    if (!isTauri()) return;
    let disposed = false;
    const cleanups: UnlistenFn[] = [];
    const report = (error: unknown) => console.error("[LiteNote] 清单窗口初始化失败:", error);
    const reload = async () => {
      const result = await db.select<TodoListInfo[]>(
        "SELECT id,name FROM lists WHERE deleted=0 ORDER BY id != 'default', rowid",
      );
      if (!disposed) setLists(result);
    };
    const takeDialogRequest = async () => {
      if (disposed) return;
      const request = await invoke<"create" | "delete" | null>("take_list_dialog_request");
      if (request) setListAction(request === "delete" ? "delete-any" : "create");
    };
    const subscribe = async (event: string, handler: () => Promise<void>) => {
      const unlisten = await listen(event, () => void handler().catch(report));
      if (disposed) unlisten();
      else cleanups.push(unlisten);
    };
    void Promise.all([
      subscribe(LISTS_EVENT, reload).then(reload),
      subscribe(LIST_DIALOG_EVENT, takeDialogRequest).then(takeDialogRequest),
    ]).catch(report);
    return () => { disposed = true; cleanups.forEach((unlisten) => unlisten()); };
  }, []);

  const noop = useCallback(() => {}, []);
  const noopContextMenu = useCallback((_e: React.MouseEvent, _id: string) => {}, []);
  const noopChangeText = useCallback((_id: string, _text: string) => {}, []);

  // 背景基础层：始终绘制主题渐变（保证任何情况下样式不塌）
  const bgLayerStyle: React.CSSProperties = useMemo(
    () => ({
      opacity: panelOpacity,
      background: "var(--ln-theme-bg)",
      backdropFilter: "var(--ln-theme-backdrop)",
      WebkitBackdropFilter: "var(--ln-theme-backdrop)",
    }),
    [panelOpacity],
  );

  // 自定义背景图片覆盖层：以 DataURL 渲染（不依赖资源协议/不受路径字符影响）
  const bgImageStyle: React.CSSProperties | null = backgroundImageDataUrl
    ? {
        backgroundImage: `url("${backgroundImageDataUrl}")`,
        backgroundSize: "cover",
        backgroundPosition: "center",
        backgroundRepeat: "no-repeat",
      }
    : null;

  const {
    todos,
    draftTodo,
    completedCount,
    menuTodo,
    selectedId,
    editingId,
    menu,
    confirmClear,
    confirmDeleteId,
    dueDatePickerFor,
    recurrencePicker,
    copyToPickerFor,
    openNoteForId,
    setOpenNoteForId,
    setMenu,
    setConfirmClear,
    setConfirmDeleteId,
    startTodoDraft,
    updateTodoDraft,
    commitTodoDraft,
    handleSelect,
    handleContextMenu,
    handleEndEdit,
    handleClearCompleted,
    handleDeleteOne,
    handleDueDateConfirm,
    handleDueDateCancel,
    handleRecurrenceConfirm,
    handleRecurrenceCancel,
    handleCopyToConfirm,
    handleCopyToCancel,
    updateTodoText,
    toggleCompleted,
    reorderTodos,
    menuActions,
  } = useWidgetActions(locale);

  const focusActiveTodos = useMemo(
    () => todos.filter((t) => !t.completed),
    [todos],
  );

  useFocusWindowSize(focusMode, focusActiveTodos.length, settingsInitialized);

  // 进入专注模式时关闭编辑态与右键菜单
  useEffect(() => {
    if (!focusMode) return;
    setMenu(null);
    handleEndEdit();
    commitTodoDraft();
  }, [focusMode, setMenu, handleEndEdit, commitTodoDraft]);

  // 当前拖拽中的待办 id（用于 DragOverlay）
  const [activeDragId, setActiveDragId] = useState<string | null>(null);
  const activeDragTodo = useMemo(
    () => (activeDragId ? todos.find((t) => t.id === activeDragId) ?? null : null),
    [activeDragId, todos],
  );

  // 根据周日历选中日期过滤待办
  const filteredTodos = useMemo(() => {
    if (selectedDate === null) return todos;
    return todos.filter((t) => {
      if (t.dueDate <= 0) return false;
      return t.dueDate >= selectedDate && t.dueDate <= endOfDay(selectedDate);
    });
  }, [todos, selectedDate]);

  useEffect(() => {
    document.documentElement.lang = locale === "zh-CN" ? "zh-CN" : "en";
    if (settingsInitialized && isTauri()) {
      void invoke("update_tray_locale", { chinese: locale === "zh-CN" }).catch(console.error);
    }
  }, [locale, settingsInitialized]);

  // Rust 刷新各清单，发起恢复的窗口负责显示成功提示。
  useEffect(() => {
    const handler = () => {
      setTodoSuccess(t(locale, "syncStatusOk"));
    };
    window.addEventListener("litenote-webdav-restored", handler);
    return () => window.removeEventListener("litenote-webdav-restored", handler);
  }, [setTodoSuccess, locale]);

  const handleHide = useCallback(async () => {
    try {
      // 通过 Rust 命令隐藏：先保存窗口状态再隐藏
      await invoke("hide_widget_window");
    } catch (e) {
      if (isTauri()) useTodoStore.setState({ lastError: String(e) });
    }
  }, []);

  const handleSelectList = useCallback((id: string) => {
    void invoke("show_todo_list", { listId: id }).catch((e) => {
      if (isTauri()) useTodoStore.setState({ lastError: String(e) });
    });
  }, []);

  const handleConfirmDeleteEmpty = useCallback(async () => {
    if (!pendingDeleteListId) return;
    try {
      await invoke("delete_todo_list", { sourceId: pendingDeleteListId, targetId: null });
    } catch (e) {
      if (isTauri()) useTodoStore.setState({ lastError: String(e) });
    }
    setPendingDeleteListId(null);
  }, [pendingDeleteListId]);

  // 添加待办时，若当前选中了日期则自动附上截止时间（当天 23:59:59）
  const handleAddWithDate = useCallback(() => {
    setTodoView("active");
    startTodoDraft(selectedDate !== null ? endOfDay(selectedDate) : undefined);
  }, [startTodoDraft, selectedDate]);

  // 导出待办
  const handleExport = useCallback(() => {
    const content = generateExportContent(todos, locale);
    void saveTxt(content).then(() => {
      setTodoSuccess(t(locale, "toastExportSuccess"));
    });
  }, [todos, locale, setTodoSuccess]);

  // 拖拽传感器
  const sensors = useSensors(
    useSensor(PointerSensor, {
      activationConstraint: { distance: 5 },
    }),
    useSensor(KeyboardSensor, {
      coordinateGetter: sortableKeyboardCoordinates,
    }),
  );

  const detectDragTarget = useCallback<CollisionDetection>((args) => {
    if (args.active.data.current?.completed) return [];
    const detect = args.pointerCoordinates ? pointerWithin : rectIntersection;
    if (!autoSortByPriority && args.pointerCoordinates) return detect(args);

    const priorityGroup = args.active.data.current?.priorityGroup;
    const droppableContainers = args.droppableContainers.filter(({ data }) => {
      const target = data.current;
      if (target?.type === "day") return !!args.pointerCoordinates;
      return target?.type === "todo" && (!autoSortByPriority || target.priorityGroup === priorityGroup);
    });
    return detect({ ...args, droppableContainers });
  }, [autoSortByPriority]);

  // 拖拽开始：记录被拖的待办
  const handleDragStart = useCallback((event: DragStartEvent) => {
    startWindowDrag(event.activatorEvent);
    setActiveDragId(String(event.active.id));
  }, [startWindowDrag]);

  const handleDragCancel = useCallback(() => {
    cancelWindowDrag();
    setActiveDragId(null);
  }, [cancelWindowDrag]);

  // 跨窗口移动优先，本窗口内仍可排序或设置截止日期。
  const handleDragEnd = useCallback(
    async (event: DragEndEvent) => {
      const { active, over } = event;
      setActiveDragId(null);

      const activeId = String(active.id);
      const todo = todos.find((t) => t.id === activeId);
      try {
        if (!(await dropOnWindow(todo))) return;
      } catch (error) {
        useTodoStore.setState({ lastError: String(error) });
        return;
      }
      if (!over || !todo || todo.completed) return;

      const overData = over.data.current as { type?: string; date?: number } | undefined;

      if (overData?.type === "day" && overData.date) {
        // 循环待办不允许拖到日历修改日期
        if (!todo.isRecurring) {
          setTodoDueDate(activeId, endOfDay(overData.date));
          setSelectedDate(overData.date);
        }
      } else if (overData?.type === "todo") {
        reorderTodos(activeId, String(over.id), autoSortByPriority);
      }
    },
    [dropOnWindow, setTodoDueDate, reorderTodos, todos, autoSortByPriority],
  );

  return (
    <>
      {isDropTarget ? (
        <div aria-hidden className="pointer-events-none absolute inset-0 z-[190] ring-2 ring-inset ring-sky-400" />
      ) : null}
      {/* Toast 提示（底部居中，错误优先） */}
      {(lastError || lastTodoSuccess) ? (
        <div
          className={`absolute bottom-16 left-1/2 z-[200] -translate-x-1/2 rounded-full bg-black/50 px-4 py-1.5 text-xs backdrop-blur-md shadow-lg ${
            lastError ? "text-red-300" : "text-emerald-300"
          }`}
        >
          {lastError ?? lastTodoSuccess}
        </div>
      ) : null}

      {focusMode ? (
        <div className="relative flex h-full min-h-0 w-full flex-col overflow-hidden">
          {/* 透明背景层 */}
          <div
            className="pointer-events-none absolute inset-0 z-0"
            style={bgLayerStyle}
          >
            {bgImageStyle ? <div className="absolute inset-0" style={bgImageStyle} /> : null}
          </div>
          {/* 内容层 - 文字永远清晰可见 */}
          <div className="relative z-10 flex h-full min-h-0 w-full flex-col">
            <FocusDragHandle title={listTitle} />
            <TodoList
              focusMode
              autoSortByPriority={autoSortByPriority}
              locale={locale}
              todos={focusActiveTodos}
              selectedId={null}
              editingId={null}
              emptyHint={`${t(locale, "focusEmptyHint")}\n${t(locale, "focusModeHint")}`}
              onSelect={noop}
              onContextMenu={noopContextMenu}
              onChangeText={noopChangeText}
              onEndEdit={noop}
              onToggleCompleted={toggleCompleted}
              onRequestDelete={noop}
            />
          </div>
        </div>
      ) : (
      <div className="relative flex h-full min-h-0 w-full flex-col overflow-hidden">
        {/* 透明背景层 */}
        <div
          className="pointer-events-none absolute inset-0 z-0"
          style={bgLayerStyle}
        >
          {bgImageStyle ? <div className="absolute inset-0" style={bgImageStyle} /> : null}
        </div>
        {/* 内容层 - 文字永远清晰可见 */}
        <div className="relative z-10 flex h-full min-h-0 w-full flex-col">
        <HeaderBar
          locale={locale}
          title={listTitle}
          lists={lists}
          currentListId={listId}
          alwaysOnTop={alwaysOnTop}
          locked={locked}
          onToggleAlwaysOnTop={() => setAlwaysOnTop(!alwaysOnTop)}
          onToggleLock={() => setLocked(!locked)}
          onOpenAbout={() => setShowAbout(true)}
          onOpenSettings={() => setShowSettings(true)}
          onSelectList={handleSelectList}
          onDeleteEmptyList={setPendingDeleteListId}
          onDeleteListWithTodos={(id) => {
            setTransferListId(id);
            setListAction("delete-transfer");
          }}
          onHide={handleHide}
        />

        <DndContext
          sensors={sensors}
          collisionDetection={detectDragTarget}
          onDragStart={handleDragStart}
          onDragEnd={handleDragEnd}
          onDragCancel={handleDragCancel}
        >
          {!clockCollapsed ? <ClockSection locale={locale} /> : null}

          {!weekCalendarCollapsed ? (
            <WeekCalendar
              locale={locale}
              todos={todos}
              selectedDate={selectedDate}
              onSelectDate={setSelectedDate}
            />
          ) : null}

          <div className="flex px-2 py-1 select-none">
            <div
              className="flex w-full items-center gap-0.5 p-0.5"
              style={{
                background: "rgba(255,255,255,0.05)",
                borderRadius: "5px",
              }}
            >
              {(["active", "completed"] as const).map((view) => {
                const active = todoView === view;
                return (
                  <button
                    key={view}
                    type="button"
                    onClick={() => setTodoView(view)}
                    className="flex-1 px-1.5 py-0 text-[9px] transition-colors"
                    style={{
                      color: active
                        ? "var(--ln-theme-text)"
                        : "var(--ln-theme-text-secondary)",
                      fontWeight: active ? 700 : 400,
                      background: "transparent",
                      borderRadius: "4px",
                    }}
                  >
                    {t(locale, view === "active" ? "viewActive" : "viewCompleted")}
                  </button>
                );
              })}
            </div>
          </div>

          <TodoList
            locale={locale}
            todos={filteredTodos}
            autoSortByPriority={autoSortByPriority}
            draft={draftTodo ? {
              text: draftTodo.text,
              readOnly: draftTodo.saving,
              onChange: updateTodoDraft,
              onEnd: commitTodoDraft,
            } : undefined}
            todoView={todoView}
            selectedId={selectedId}
            editingId={editingId}
            emptyHint={
              selectedDate !== null
                ? locale === "zh-CN"
                  ? "该日期暂无待办"
                  : "No tasks for this day"
                : t(locale, "emptyHint")
            }
            onSelect={handleSelect}
            onContextMenu={handleContextMenu}
            onChangeText={updateTodoText}
            onEndEdit={handleEndEdit}
            onToggleCompleted={toggleCompleted}
            onRequestDelete={(id) => setConfirmDeleteId(id)}
            openNoteForId={openNoteForId}
            onOpenNote={setOpenNoteForId}
          />

          {/* 拖拽预览：显示待办内容 */}
          <DragOverlay dropAnimation={null}>
            {activeDragTodo ? (
              <div className="rounded-lg bg-white/15 backdrop-blur-md px-3 py-2 text-sm text-white shadow-lg ring-1 ring-white/20 max-w-[200px] truncate">
                {activeDragTodo.text || (locale === "zh-CN" ? "（空）" : "(empty)")}
              </div>
            ) : null}
          </DragOverlay>
        </DndContext>

        <FooterBar
          locale={locale}
          clearCompletedDisabled={completedCount === 0}
          onAdd={handleAddWithDate}
          onExport={handleExport}
          onClearClick={() => setConfirmClear(true)}
          opacity={panelOpacity}
        />

        {/* 设置模态框 */}
        <SettingsModal
          open={showSettings}
          locale={locale}
          localeMode={localeMode}
          onSetLocaleMode={setLocaleMode}
          panelOpacity={panelOpacity}
          onPanelOpacityChange={setPanelOpacity}
          clockCollapsed={clockCollapsed}
          onSetClockCollapsed={setClockCollapsed}
          weekCalendarCollapsed={weekCalendarCollapsed}
          onSetWeekCalendarCollapsed={setWeekCalendarCollapsed}
          autoSortByPriority={autoSortByPriority}
          onSetAutoSortByPriority={setAutoSortByPriority}
          autoStart={autoStart}
          onSetAutoStart={setAutoStart}
          theme={theme}
          onSetTheme={setTheme}
          backgroundImage={backgroundImage}
          backgroundImageDataUrl={backgroundImageDataUrl}
          onSetBackgroundImage={setBackgroundImage}
          reminderMode={reminderMode}
          onSetReminderMode={setReminderMode}
          remindAdvanceMin={remindAdvanceMin}
          onSetRemindAdvanceMin={setRemindAdvanceMin}
          onClose={() => setShowSettings(false)}
        />

        {/* 关于模态框 */}
        <AboutModal
          open={showAbout}
          locale={locale}
          onClose={() => setShowAbout(false)}
        />
        </div>
        </div>
      )}

      {!focusMode && menu && menuTodo ? (
        <TodoContextMenu
          locale={locale}
          x={menu.x}
          y={menu.y}
          progress={menuTodo.progress}
          onProgressChange={(value) => setTodoProgress(menuTodo.id, value)}
          completed={menuTodo.completed}
          pinned={menuTodo.pinned}
          dueDate={menuTodo.dueDate}
          isRecurring={menuTodo.isRecurring}
          onClose={() => setMenu(null)}
          onPin={menuActions.onPin}
          onToggleDone={menuActions.onToggleDone}
          onPickColor={(c: TodoColorId) => menuActions.onPickColor(c)}
          onPickDueDate={menuActions.onPickDueDate}
          onOpenCustomDueDate={menuActions.onOpenCustomDueDate}
          onClearDueDate={menuActions.onClearDueDate}
          onSetRecurrence={menuActions.onSetRecurrence}
          onClearRecurrence={menuActions.onClearRecurrence}
          onCopyTo={menuActions.onCopyTo}
          onMoveToList={destinations.length ? () => {
            setMoveTodoId(menuTodo.id);
            setListAction("move");
          } : undefined}
          onOpenNote={menuActions.onOpenNote}
        />
      ) : null}

      {!focusMode ? (
      <>
      {listAction ? (
        <ListDialog
          key={`${listAction}-${transferListId ?? moveTodoId ?? listId}`}
          action={listAction}
          locale={locale}
          list={currentList}
          lists={lists}
          todoId={moveTodoId}
          initialSourceId={transferListId ?? undefined}
          onClose={() => {
            setListAction(null);
            setTransferListId(null);
          }}
        />
      ) : null}
      <DatePicker
        locale={locale}
        open={dueDatePickerFor !== null}
        title={t(locale, "duePickerTitle")}
        showTime
        onConfirm={handleDueDateConfirm}
        onCancel={handleDueDateCancel}
      />

      <DatePicker
        locale={locale}
        open={copyToPickerFor !== null}
        title={t(locale, "copyToTitle")}
        showTime={false}
        onConfirm={handleCopyToConfirm}
        onCancel={handleCopyToCancel}
      />

      <RecurrencePicker
        locale={locale}
        open={recurrencePicker !== null}
        recurrenceType={recurrencePicker?.type ?? "none"}
        onConfirm={handleRecurrenceConfirm}
        onCancel={handleRecurrenceCancel}
      />

      <ConfirmDialog
        open={confirmClear}
        title={t(locale, "clearCompleted")}
        message={t(locale, "clearCompletedConfirm")}
        confirmLabel={t(locale, "confirm")}
        cancelLabel={t(locale, "cancel")}
        onCancel={() => setConfirmClear(false)}
        onConfirm={handleClearCompleted}
      />

      <ConfirmDialog
        open={confirmDeleteId !== null}
        title={t(locale, "menuDelete")}
        message={t(locale, "deleteOneConfirm")}
        confirmLabel={t(locale, "confirm")}
        cancelLabel={t(locale, "cancel")}
        onCancel={() => setConfirmDeleteId(null)}
        onConfirm={handleDeleteOne}
      />

      <ConfirmDialog
        open={pendingDeleteListId !== null}
        title={t(locale, "deleteList")}
        message={t(locale, "deleteEmptyList")}
        confirmLabel={t(locale, "deleteList")}
        cancelLabel={t(locale, "cancel")}
        onCancel={() => setPendingDeleteListId(null)}
        onConfirm={() => void handleConfirmDeleteEmpty()}
      />
      </>
      ) : null}
    </>
  );
}
