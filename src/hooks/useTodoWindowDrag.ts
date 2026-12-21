import { useCallback, useEffect, useRef, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { emitTo } from "@tauri-apps/api/event";
import { getCurrentWindow } from "@tauri-apps/api/window";
import { flushTodoWrites } from "@/lib/db";
import { canDragBetweenWindows, listIdForWindow } from "@/lib/lists";
import type { TodoItem } from "@/types/todo";

const HOVER_EVENT = "litenote-todo-window-hover";
const DROP_EVENT = "litenote-todo-window-dropped";

type DropPoint = { x: number; y: number };
type DroppedTodo = Pick<TodoItem, "completed" | "dueDate">;

function clientPixels(event: PointerEvent): DropPoint {
  return {
    x: Math.round(event.clientX * window.devicePixelRatio),
    y: Math.round(event.clientY * window.devicePixelRatio),
  };
}

function windowAtPoint(point: DropPoint): Promise<string | null> {
  return invoke("todo_window_at_point", point);
}

export function useTodoWindowDrag(onReceive: (todo: DroppedTodo) => void) {
  const [isDropTarget, setIsDropTarget] = useState(false);
  const finishRef = useRef<(() => DropPoint | undefined) | null>(null);
  const finish = useCallback(() => {
    const stop = finishRef.current;
    finishRef.current = null;
    return stop?.();
  }, []);

  useEffect(() => {
    if (!canDragBetweenWindows()) return;
    const widget = getCurrentWindow();
    const hover = widget.listen<boolean>(HOVER_EVENT, ({ payload }) => setIsDropTarget(payload));
    const drop = widget.listen<DroppedTodo>(DROP_EVENT, ({ payload }) => onReceive(payload));
    return () => {
      finish();
      void hover.then((unlisten) => unlisten()).catch(console.error);
      void drop.then((unlisten) => unlisten()).catch(console.error);
    };
  }, [finish, onReceive]);

  const start = useCallback((event: Event) => {
    finish();
    if (!canDragBetweenWindows() || !(event instanceof PointerEvent) || event.pointerType !== "mouse") return;
    const widgetLabel = getCurrentWindow().label;
    const capture = document.documentElement;
    const pointerId = event.pointerId;
    capture.setPointerCapture(pointerId);
    const listeners = new AbortController();
    const options = { capture: true, signal: listeners.signal };
    let hovered: string | null = null;
    let releasedAt: DropPoint | undefined;
    let pendingPoint: DropPoint | undefined;
    let lookingUp = false;

    const showTarget = (target: string | null) => {
      if (target === hovered) return;
      if (hovered) void emitTo(hovered, HOVER_EVENT, false).catch(console.error);
      hovered = target;
      if (target) void emitTo(target, HOVER_EVENT, true).catch(console.error);
    };

    document.addEventListener("pointermove", (move) => {
      if (move.pointerId === pointerId) pendingPoint = clientPixels(move);
    }, options);

    const hoverTimer = window.setInterval(() => {
      if (!pendingPoint || lookingUp) return;
      const point = pendingPoint;
      pendingPoint = undefined;
      lookingUp = true;
      void windowAtPoint(point).then((target) => {
        if (!listeners.signal.aborted) showTarget(target === widgetLabel ? null : target);
      }).catch(console.error).finally(() => { lookingUp = false; });
    }, 40);

    // Record the release before dnd-kit handles pointerup in the bubbling phase.
    document.addEventListener("pointerup", (up) => {
      if (up.pointerId === pointerId) releasedAt = clientPixels(up);
    }, options);

    finishRef.current = () => {
      window.clearInterval(hoverTimer);
      listeners.abort();
      if (capture.hasPointerCapture(pointerId)) capture.releasePointerCapture(pointerId);
      showTarget(null);
      return releasedAt;
    };
  }, [finish]);

  const drop = useCallback(async (todo: TodoItem | undefined): Promise<boolean> => {
    const point = finish();
    if (!point) return true;
    if (!todo) return false;

    const target = await windowAtPoint(point);
    if (!target) return false;
    if (target === getCurrentWindow().label) return true;

    await flushTodoWrites();
    await invoke("move_todo", { todoId: todo.id, targetId: listIdForWindow(target) });
    void emitTo<DroppedTodo>(target, DROP_EVENT, {
      completed: todo.completed,
      dueDate: todo.dueDate,
    }).catch(console.error);
    return false;
  }, [finish]);

  return { isDropTarget, start, drop, cancel: finish };
}
