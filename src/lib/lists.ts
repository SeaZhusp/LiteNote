import { isTauri } from "@tauri-apps/api/core";
import { getCurrentWindow } from "@tauri-apps/api/window";

export const DEFAULT_LIST_ID = "default";
export const LISTS_EVENT = "litenote-lists-updated";
export const LIST_DIALOG_EVENT = "litenote-list-dialog-requested";

export interface TodoListInfo {
  id: string;
  name: string;
}

export function canDragBetweenWindows(): boolean {
  return isTauri() && /Windows/i.test(navigator.userAgent);
}

export function currentListId(): string {
  return isTauri() ? listIdForWindow(getCurrentWindow().label) : DEFAULT_LIST_ID;
}

export function listIdForWindow(label: string): string {
  return label.startsWith("widget-") ? label.slice("widget-".length) : DEFAULT_LIST_ID;
}
