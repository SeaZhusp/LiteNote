import type { MessageKey } from "@/i18n/messages";
import { TODO_COLOR_IDS, type TodoColorId } from "@/types/todo";

/** 重要程度由低到高 */
export const TODO_COLOR_IMPORTANCE_ORDER: readonly TodoColorId[] = TODO_COLOR_IDS;

export const TODO_COLOR_LABEL: Record<TodoColorId, MessageKey> = {
  none: "colorPriorityNone",
  attention: "colorPriorityAttention",
  important: "colorPriorityImportant",
  urgent: "colorPriorityUrgent",
};

export type TodoPriorityColors = Partial<Record<TodoColorId, string>>;
export type TodoPriorityRingWidth = 1 | 2 | 3;
export type TodoPriorityAppearancePatch = {
  ringWidth?: TodoPriorityRingWidth;
  colors?: Partial<Record<TodoColorId, string | null>>;
};

export function parsePriorityColors(value: unknown): TodoPriorityColors {
  if (!value || typeof value !== "object") return {};

  const colors: TodoPriorityColors = {};
  for (const id of TODO_COLOR_IDS) {
    const record = (value as Record<string, { color?: unknown } | null>)[id];
    const color = record?.color;
    if (typeof color === "string" && /^#[\da-f]{6}$/i.test(color)) colors[id] = color;
  }
  return colors;
}

export const todoColorToken = (id: TodoColorId) => `--ln-todo-p-${id}`;
export const todoDefaultColor = (id: TodoColorId) => `var(${todoColorToken(id)})`;

export function completedCheckColor(color: string): string {
  const linear = [1, 3, 5].map((offset) => {
    const channel = Number.parseInt(color.slice(offset, offset + 2), 16) / 255;
    return channel <= 0.04045 ? channel / 12.92 : ((channel + 0.055) / 1.055) ** 2.4;
  });
  const luminance = 0.2126 * linear[0] + 0.7152 * linear[1] + 0.0722 * linear[2];
  return luminance > Math.sqrt(0.05 * 1.05) - 0.05 ? "#000" : "#fff";
}
