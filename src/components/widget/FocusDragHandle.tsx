import { useSettingsStore } from "@/stores/settingsStore";

/** 专注模式顶部拖拽条：窗口高度贴内容时仍保留可拖区域 */
export function FocusDragHandle({ title }: { title: string }) {
  const locked = useSettingsStore((s) => s.locked);
  return (
    <div
      className={`flex h-4 shrink-0 items-center justify-center ${locked ? "cursor-default" : "cursor-grab active:cursor-grabbing"}`}
      data-tauri-drag-region={locked ? undefined : true}
    >
      <span className="truncate px-2 text-[10px]" style={{ color: "var(--ln-theme-text-muted)" }}
        data-tauri-drag-region={locked ? undefined : true}>
        {title}
      </span>
    </div>
  );
}
