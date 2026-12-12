import { useCallback, useEffect, useLayoutEffect, useRef, useState, type CSSProperties, type RefObject } from "react";
import { createPortal } from "react-dom";
import { invoke } from "@tauri-apps/api/core";
import { useWindowBlur } from "@/hooks/useWindowBlur";
import { t, type Locale } from "@/i18n";
import { db, flushTodoWrites } from "@/lib/db";
import { DEFAULT_LIST_ID, type TodoListInfo } from "@/lib/lists";

interface ListPopoverProps {
  locale: Locale;
  anchorRef: RefObject<HTMLElement | null>;
  lists: TodoListInfo[];
  currentId: string;
  onClose: () => void;
  onSelect: (id: string) => void;
  onDeleteEmpty: (id: string) => void;
  onDeleteWithTodos: (id: string) => void;
}

export function ListPopover({
  locale,
  anchorRef,
  lists,
  currentId,
  onClose,
  onSelect,
  onDeleteEmpty,
  onDeleteWithTodos,
}: ListPopoverProps) {
  const popRef = useRef<HTMLDivElement>(null);
  const cancelRenameRef = useRef(false);
  const cancelCreateRef = useRef(false);
  const renamePendingRef = useRef(false);
  const createPendingRef = useRef(false);
  const [style, setStyle] = useState<CSSProperties>({});
  const [renamingId, setRenamingId] = useState<string | null>(null);
  const [renameDraft, setRenameDraft] = useState("");
  const [creating, setCreating] = useState(false);
  const [createName, setCreateName] = useState("");
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState("");

  useWindowBlur(() => {
    // 非空名称由输入框失焦时提交，提交失败时保留草稿和错误提示。
    if ((creating && createName.trim()) || (renamingId && renameDraft.trim())) return;
    onClose();
  });

  const mk = (key: Parameters<typeof t>[1]) => t(locale, key);
  const displayName = (list: TodoListInfo) => list.name || mk("appName");

  const updatePosition = useCallback(() => {
    const anchor = anchorRef.current;
    if (!anchor) return;
    const rect = anchor.getBoundingClientRect();
    const edge = 8;
    const gap = 4;
    const width = Math.min(Math.max(232, rect.width), window.innerWidth - edge * 2);
    const below = window.innerHeight - rect.bottom - gap - edge;
    const above = rect.top - gap - edge;
    const opensAbove = below < 180 && above > below;
    setStyle({
      position: "fixed",
      left: Math.max(edge, Math.min(rect.left, window.innerWidth - width - edge)),
      ...(opensAbove ? { bottom: window.innerHeight - rect.top + gap } : { top: rect.bottom + gap }),
      width,
      maxHeight: Math.max(0, Math.min(360, opensAbove ? above : below)),
      zIndex: 180,
    });
  }, [anchorRef]);

  useLayoutEffect(() => {
    updatePosition();
    const onOutside = (event: MouseEvent) => {
      const target = event.target as Node;
      if (anchorRef.current?.contains(target) || popRef.current?.contains(target)) return;
      onClose();
    };
    const timer = window.setTimeout(() => document.addEventListener("mousedown", onOutside), 0);
    const onScroll = (event: Event) => {
      if (event.target instanceof Node && popRef.current?.contains(event.target)) return;
      updatePosition();
    };
    window.addEventListener("resize", updatePosition);
    window.addEventListener("scroll", onScroll, true);
    return () => {
      window.clearTimeout(timer);
      document.removeEventListener("mousedown", onOutside);
      window.removeEventListener("resize", updatePosition);
      window.removeEventListener("scroll", onScroll, true);
    };
  }, [anchorRef, onClose, updatePosition]);

  useEffect(() => {
    const onKeyDown = (event: KeyboardEvent) => {
      if (event.key !== "Escape") return;
      if (renamingId) {
        cancelRenameRef.current = true;
        setRenamingId(null);
        return;
      }
      if (creating) {
        cancelCreateRef.current = true;
        setCreating(false);
        return;
      }
      onClose();
    };
    document.addEventListener("keydown", onKeyDown);
    return () => document.removeEventListener("keydown", onKeyDown);
  }, [creating, onClose, renamingId]);

  const startRename = (list: TodoListInfo) => {
    setError("");
    cancelRenameRef.current = false;
    setRenamingId(list.id);
    setRenameDraft(displayName(list));
    setCreating(false);
  };

  const commitRename = async () => {
    if (!renamingId || cancelRenameRef.current || renamePendingRef.current) return;
    const name = renameDraft.trim();
    if (!name) {
      setError(mk("listName"));
      return;
    }
    renamePendingRef.current = true;
    setBusy(true);
    setError("");
    try {
      await invoke("rename_todo_list", { name, targetId: renamingId });
      setRenamingId(null);
      if (!document.hasFocus()) onClose();
    } catch (e) {
      setError(String(e));
    } finally {
      renamePendingRef.current = false;
      setBusy(false);
    }
  };

  const createList = async () => {
    if (cancelCreateRef.current || createPendingRef.current) return;
    const name = createName.trim();
    if (!name) {
      setError(mk("listName"));
      return;
    }
    createPendingRef.current = true;
    setBusy(true);
    setError("");
    try {
      await invoke("create_todo_list", { name });
      setCreating(false);
      setCreateName("");
      onClose();
    } catch (e) {
      setError(String(e));
    } finally {
      createPendingRef.current = false;
      setBusy(false);
    }
  };

  const removeList = async (list: TodoListInfo) => {
    setBusy(true);
    setError("");
    try {
      await flushTodoWrites();
      const rows = await db.select<Array<{ hasTodos: number }>>(
        "SELECT EXISTS(SELECT 1 FROM todos WHERE list_id=$1) AS hasTodos",
        [list.id],
      );
      if (rows[0]?.hasTodos) {
        onDeleteWithTodos(list.id);
      } else {
        onDeleteEmpty(list.id);
      }
      onClose();
    } catch (e) {
      setError(String(e));
    } finally {
      setBusy(false);
    }
  };

  return createPortal(
    <div
      ref={popRef}
      role="menu"
      style={style}
      className="flex flex-col overflow-hidden rounded-xl border border-neutral-200 bg-white/95 p-1.5 shadow-2xl backdrop-blur"
    >
      <div className="min-h-0 overflow-y-auto overscroll-y-contain">
        {lists.map((list) => {
          const renaming = renamingId === list.id;
          const current = list.id === currentId;
          return (
            <div
              key={list.id}
              className="group flex items-center gap-1 rounded-lg px-1 py-0.5 hover:bg-neutral-100"
            >
              {renaming ? (
                <input
                  autoFocus
                  value={renameDraft}
                  disabled={busy}
                  aria-label={mk("listName")}
                  className="min-w-0 flex-1 rounded border border-sky-300 px-1.5 py-1 text-xs text-neutral-900 outline-none"
                  onChange={(event) => setRenameDraft(event.target.value)}
                  onKeyDown={(event) => {
                    if (event.key === "Enter") {
                      event.preventDefault();
                      void commitRename();
                    } else if (event.key === "Escape") {
                      event.stopPropagation();
                      cancelRenameRef.current = true;
                      setRenamingId(null);
                    }
                  }}
                  onBlur={() => {
                    if (!cancelRenameRef.current) void commitRename();
                    else setRenamingId(null);
                  }}
                />
              ) : (
                <button
                  type="button"
                  role="menuitemradio"
                  aria-checked={current}
                  disabled={busy}
                  onClick={() => onSelect(list.id)}
                  className="flex min-w-0 flex-1 items-center gap-1.5 rounded px-1.5 py-1.5 text-left text-xs text-neutral-800"
                >
                  <span className="min-w-0 flex-1 truncate">{displayName(list)}</span>
                  {current ? (
                    <svg className="h-3 w-3 shrink-0 text-sky-600" viewBox="0 0 16 16" fill="none" aria-hidden>
                      <path d="m3 8 3.2 3.2L13 4.5" stroke="currentColor" strokeWidth="1.8" strokeLinecap="round" strokeLinejoin="round" />
                    </svg>
                  ) : null}
                </button>
              )}

              {!renaming ? (
                <div className="flex shrink-0 gap-0.5 opacity-0 transition-opacity group-hover:opacity-100 focus-within:opacity-100">
                  <button
                    type="button"
                    aria-label={mk("renameList")}
                    disabled={busy}
                    onClick={() => startRename(list)}
                    className="flex h-6 w-6 items-center justify-center rounded text-neutral-500 hover:bg-neutral-200 hover:text-neutral-800"
                  >
                    <svg className="h-3.5 w-3.5" viewBox="0 0 16 16" fill="none" aria-hidden>
                      <path d="M11.2 2.4 13.6 4.8 5.6 12.8l-3 .6.6-3 8-8Z" stroke="currentColor" strokeWidth="1.3" strokeLinejoin="round" />
                      <path d="m10 3.6 2.4 2.4" stroke="currentColor" strokeWidth="1.3" />
                    </svg>
                  </button>
                  {list.id !== DEFAULT_LIST_ID ? (
                    <button
                      type="button"
                      aria-label={mk("deleteList")}
                      disabled={busy}
                      onClick={() => void removeList(list)}
                      className="flex h-6 w-6 items-center justify-center rounded text-neutral-500 hover:bg-red-50 hover:text-red-600"
                    >
                      <svg className="h-3.5 w-3.5" viewBox="0 0 16 16" fill="none" aria-hidden>
                        <path d="M3.5 4.5h9M6.5 4.5V3h3v1.5M5 4.5l.6 8h4.8l.6-8" stroke="currentColor" strokeWidth="1.3" strokeLinecap="round" strokeLinejoin="round" />
                      </svg>
                    </button>
                  ) : null}
                </div>
              ) : null}
            </div>
          );
        })}
      </div>

      <div className="mt-1 shrink-0 border-t border-neutral-200 pt-1">
        {creating ? (
          <div className="flex items-center gap-1 px-1">
            <input
              autoFocus
              value={createName}
              disabled={busy}
              aria-label={mk("listName")}
              placeholder={mk("listName")}
              className="min-w-0 flex-1 rounded border border-sky-300 px-1.5 py-1 text-xs text-neutral-900 outline-none"
              onChange={(event) => setCreateName(event.target.value)}
              onKeyDown={(event) => {
                if (event.key === "Enter") {
                  event.preventDefault();
                  void createList();
                } else if (event.key === "Escape") {
                  event.stopPropagation();
                  cancelCreateRef.current = true;
                  setCreating(false);
                }
              }}
              onBlur={() => {
                if (!cancelCreateRef.current && createName.trim()) void createList();
                else setCreating(false);
              }}
            />
          </div>
        ) : (
          <button
            type="button"
            role="menuitem"
            disabled={busy}
            onClick={() => {
              setError("");
              cancelCreateRef.current = false;
              setCreating(true);
              setRenamingId(null);
            }}
            className="flex w-full items-center gap-1.5 rounded px-2 py-1.5 text-left text-xs text-neutral-600 hover:bg-neutral-100 hover:text-neutral-900"
          >
            <svg className="h-3.5 w-3.5" viewBox="0 0 16 16" fill="none" aria-hidden>
              <path d="M8 3.5v9M3.5 8h9" stroke="currentColor" strokeWidth="1.5" strokeLinecap="round" />
            </svg>
            {mk("newList")}
          </button>
        )}
      </div>

      {error ? <p className="shrink-0 px-2 pt-1 text-[11px] text-red-600">{error}</p> : null}
    </div>,
    document.body,
  );
}
