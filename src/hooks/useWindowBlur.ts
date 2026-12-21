import { useEffect, useEffectEvent } from "react";
import { isTauri } from "@tauri-apps/api/core";
import { TauriEvent } from "@tauri-apps/api/event";
import { getCurrentWindow } from "@tauri-apps/api/window";

/** 仅监听当前原生窗口，避免其他清单窗口的失焦事件干扰当前操作。 */
export function useWindowBlur(onBlur: () => void, enabled = true) {
  const handleBlur = useEffectEvent(onBlur);

  useEffect(() => {
    if (!enabled || !isTauri()) return;
    let active = true;
    const unlisten = getCurrentWindow()
      .listen(TauriEvent.WINDOW_BLUR, () => {
        if (active) handleBlur();
      })
      .catch((error) => console.error("[LiteNote] 监听窗口失焦失败:", error));
    return () => {
      active = false;
      void unlisten.then((dispose) => dispose?.());
    };
  }, [enabled]);
}
