import { useState, type FormEvent } from "react";
import { invoke } from "@tauri-apps/api/core";
import { t, type Locale } from "@/i18n";
import { flushTodoWrites } from "@/lib/db";
import { DEFAULT_LIST_ID, type TodoListInfo } from "@/lib/lists";

export type ListAction = "manage" | "create" | "rename" | "delete" | "move";

interface ListDialogProps {
  action: ListAction;
  locale: Locale;
  list: TodoListInfo;
  destinations: TodoListInfo[];
  todoCount: number;
  todoId: string | null;
  onAction: (action: ListAction) => void;
  onClose: () => void;
}

const dialogTitles = {
  manage: "manageLists",
  create: "newList",
  rename: "renameList",
  delete: "deleteList",
  move: "moveToList",
} as const;

export function ListDialog({ action, locale, list, destinations, todoCount, todoId, onAction, onClose }: ListDialogProps) {
  const [name, setName] = useState(action === "rename" ? list.name || t(locale, "appName") : "");
  const [targetId, setTargetId] = useState("");
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState("");
  const needsTarget = action === "move" || (action === "delete" && todoCount > 0);
  const needsName = action === "create" || action === "rename";
  const title = t(locale, dialogTitles[action]);

  async function submit(event: FormEvent<HTMLFormElement>) {
    event.preventDefault();
    if (busy) return;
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
          await invoke("delete_todo_list", { targetId: needsTarget ? targetId : null });
          break;
        case "move":
          await invoke("move_todo", { todoId, targetId });
          break;
        case "manage":
          return;
      }
      onClose();
    } catch (e) {
      setError(String(e));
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
            {list.id !== DEFAULT_LIST_ID ? (
              <button type="button" className={secondaryButton} onClick={() => onAction("delete")}>{t(locale, "deleteList")}</button>
            ) : null}
          </div>
        ) : null}
        {needsName ? (
          <label className="block text-xs text-neutral-600">
            {t(locale, "listName")}
            <input className={field} autoFocus required value={name} onChange={(event) => setName(event.target.value)} />
          </label>
        ) : null}
        {action === "delete" ? (
          <p className="mb-2 text-sm text-neutral-700">{t(locale, needsTarget ? "deleteListWithTodos" : "deleteEmptyList")}</p>
        ) : null}
        {needsTarget ? (
          <label className="block text-xs text-neutral-600">
            {t(locale, "destinationList")}
            <select className={field} autoFocus required value={targetId} onChange={(event) => setTargetId(event.target.value)}>
              <option value="" disabled>{t(locale, "selectList")}</option>
              {destinations.map((destination) => (
                <option key={destination.id} value={destination.id}>{destination.name || t(locale, "appName")}</option>
              ))}
            </select>
          </label>
        ) : null}
        {error ? <p className="mt-2 text-sm text-red-700" role="alert">{error}</p> : null}
        <div className="mt-4 flex justify-end gap-2">
          <button type="button" autoFocus={action === "delete" && !needsTarget} className={secondaryButton} disabled={busy} onClick={onClose}>
            {t(locale, "cancel")}
          </button>
          {action !== "manage" ? (
            <button
              type="submit"
              className="rounded bg-sky-700 px-3 py-1.5 text-sm text-white hover:bg-sky-800 disabled:opacity-50"
              disabled={busy || (needsTarget && !destinations.some((item) => item.id === targetId)) || (needsName && !name.trim())}
            >
              {t(locale, "confirm")}
            </button>
          ) : null}
        </div>
      </form>
    </div>
  );
}
