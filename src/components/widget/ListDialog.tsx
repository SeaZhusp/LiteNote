import { useEffect, useState, type FormEvent } from "react";
import { invoke } from "@tauri-apps/api/core";
import { t, type Locale } from "@/i18n";
import { db, flushTodoWrites } from "@/lib/db";
import { DEFAULT_LIST_ID, type TodoListInfo } from "@/lib/lists";

export type ListAction = "manage" | "create" | "rename" | "delete" | "delete-any" | "move";

interface ListDialogProps {
  action: ListAction;
  locale: Locale;
  list: TodoListInfo;
  lists: TodoListInfo[];
  todoId: string | null;
  onAction: (action: ListAction) => void;
  onClose: () => void;
}

const dialogTitles = {
  manage: "manageLists",
  create: "newList",
  rename: "renameList",
  delete: "deleteList",
  "delete-any": "deleteList",
  move: "moveToList",
} as const;

export function ListDialog({ action, locale, list, lists, todoId, onAction, onClose }: ListDialogProps) {
  const [name, setName] = useState(action === "rename" ? list.name || t(locale, "appName") : "");
  const [sourceId, setSourceId] = useState(action === "delete" ? list.id : "");
  const [targetId, setTargetId] = useState("");
  const [listContents, setListContents] = useState<{ id: string; hasTodos: boolean } | null>(null);
  const [reloadCount, setReloadCount] = useState(0);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState("");
  const deleting = action === "delete" || action === "delete-any";
  const deletableLists = lists.filter((item) => item.id !== DEFAULT_LIST_ID);
  const selectedSource = deleting ? deletableLists.find((item) => item.id === sourceId) : undefined;
  const selectedSourceId = selectedSource?.id;
  const hasTodos = listContents?.id === selectedSourceId ? listContents?.hasTodos : undefined;
  const needsTarget = action === "move" || (deleting && hasTodos === true);
  const destinations = lists.filter((item) => item.id !== (deleting ? sourceId : list.id));
  const needsName = action === "create" || action === "rename";
  const canSubmit = !busy
    && (!deleting || (selectedSourceId !== undefined && hasTodos !== undefined))
    && (!needsTarget || destinations.some((item) => item.id === targetId))
    && (!needsName || !!name.trim());
  const title = t(locale, dialogTitles[action]);

  useEffect(() => {
    if (!selectedSourceId) return;
    let disposed = false;
    void flushTodoWrites().then(() => db.select<Array<{ hasTodos: number }>>(
      "SELECT EXISTS(SELECT 1 FROM todos WHERE list_id=$1) AS hasTodos",
      [selectedSourceId],
    )).then(([row]) => {
      if (!disposed) setListContents({ id: selectedSourceId, hasTodos: !!row.hasTodos });
    }).catch((e) => {
      if (!disposed) setError(String(e));
    });
    return () => { disposed = true; };
  }, [selectedSourceId, reloadCount]);

  async function submit(event: FormEvent<HTMLFormElement>) {
    event.preventDefault();
    if (!canSubmit || action === "manage") return;
    setBusy(true);
    setError("");
    try {
      await flushTodoWrites();
      switch (action) {
        case "create":
          await invoke("create_todo_list", { name: name.trim() });
          break;
        case "rename":
          await invoke("rename_todo_list", { name: name.trim() });
          break;
        case "delete":
        case "delete-any":
          await invoke("delete_todo_list", { sourceId, targetId: needsTarget ? targetId : null });
          break;
        case "move":
          await invoke("move_todo", { todoId, targetId });
          break;
      }
      onClose();
    } catch (e) {
      setError(String(e));
      if (deleting) {
        setListContents(null);
        setReloadCount((count) => count + 1);
      }
    } finally {
      setBusy(false);
    }
  }

  const field = "mt-1 w-full rounded border border-neutral-300 bg-white px-2 py-1.5 text-sm text-neutral-900";
  const secondaryButton = "rounded bg-neutral-200 px-3 py-1.5 text-sm text-neutral-800 hover:bg-neutral-300";

  return (
    <div className="fixed inset-0 z-[170] flex items-center justify-center bg-black/40" onClick={busy ? undefined : onClose}>
      <form
        role="dialog"
        aria-modal="true"
        aria-label={title}
        className="mx-4 max-h-[calc(100%-16px)] w-full max-w-xs overflow-y-auto rounded-xl bg-white p-4 text-neutral-900 shadow-xl"
        onClick={(event) => event.stopPropagation()}
        onKeyDown={(event) => { if (event.key === "Escape" && !busy) onClose(); }}
        onSubmit={submit}
      >
        <h2 className="mb-3 text-sm font-semibold">{title}</h2>
        {action === "manage" ? (
          <div className="flex flex-wrap gap-2">
            <button type="button" autoFocus className={secondaryButton} onClick={() => onAction("create")}>{t(locale, "newList")}</button>
            <button type="button" className={secondaryButton} onClick={() => onAction("rename")}>{t(locale, "renameList")}</button>
            {deletableLists.length > 0 ? (
              <button type="button" className={secondaryButton} onClick={() => onAction(list.id === DEFAULT_LIST_ID ? "delete-any" : "delete")}>{t(locale, "deleteList")}</button>
            ) : null}
          </div>
        ) : null}
        {needsName ? (
          <label className="block text-xs text-neutral-600">
            {t(locale, "listName")}
            <input className={field} autoFocus required value={name} onChange={(event) => setName(event.target.value)} />
          </label>
        ) : null}
        {deleting ? (
          <label className="mb-3 block text-xs text-neutral-600">
            {t(locale, "listToDelete")}
            <select className={field} autoFocus disabled={busy} required value={sourceId} onChange={(event) => {
              setSourceId(event.target.value);
              setTargetId("");
              setListContents(null);
              setError("");
            }}>
              <option value="" disabled>{t(locale, "selectList")}</option>
              {deletableLists.map((item) => (
                <option key={item.id} value={item.id}>{item.name || t(locale, "appName")}</option>
              ))}
            </select>
          </label>
        ) : null}
        {deleting && hasTodos !== undefined ? (
          <p className="mb-2 text-sm text-neutral-700">{t(locale, hasTodos ? "deleteListWithTodos" : "deleteEmptyList")}</p>
        ) : null}
        {needsTarget ? (
          <label className="block text-xs text-neutral-600">
            {t(locale, "destinationList")}
            <select className={field} autoFocus={!deleting} disabled={busy} required value={targetId} onChange={(event) => setTargetId(event.target.value)}>
              <option value="" disabled>{t(locale, "selectList")}</option>
              {destinations.map((destination) => (
                <option key={destination.id} value={destination.id}>{destination.name || t(locale, "appName")}</option>
              ))}
            </select>
          </label>
        ) : null}
        {error ? <p className="mt-2 text-sm text-red-700" role="alert">{error}</p> : null}
        <div className="mt-4 flex justify-end gap-2">
          <button type="button" className={secondaryButton} disabled={busy} onClick={onClose}>
            {t(locale, "cancel")}
          </button>
          {action !== "manage" ? (
            <button
              type="submit"
              className="rounded bg-sky-700 px-3 py-1.5 text-sm text-white hover:bg-sky-800 disabled:opacity-50"
              disabled={!canSubmit}
            >
              {t(locale, deleting ? "deleteList" : "confirm")}
            </button>
          ) : null}
        </div>
      </form>
    </div>
  );
}
