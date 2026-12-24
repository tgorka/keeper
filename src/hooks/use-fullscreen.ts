/**
 * Main-window full-screen state and keyboard control (epic-open-and-read, C1-REQ-09).
 *
 * Keeps `fullscreenStore` in sync with the OS window on desktops and binds `F11` (all desktops)
 * and `Ctrl+Cmd+F` (macOS standard) to leave or toggle full screen without colliding with `Escape`
 * in dialogs, search, or the file workspace.
 */
import { useEffect } from "react";
import { logFailure } from "@/lib/failure";
import { windowFullscreenGet, windowFullscreenSet } from "@/lib/ipc/client";
import { fullscreenStore } from "@/lib/stores/fullscreen";

const logFullscreen = logFailure("window.fullscreen");

/** Explicitly leave full screen on the desktop main window. */
export async function exitFullscreen(): Promise<void> {
  try {
    const next = await windowFullscreenSet(false);
    fullscreenStore.getState().setFullscreen(next);
  } catch (raw: unknown) {
    logFullscreen(raw);
  }
}

/** Toggle full screen on the desktop main window. */
export async function toggleFullscreen(): Promise<void> {
  const target = !fullscreenStore.getState().fullscreen;
  try {
    const next = await windowFullscreenSet(target);
    fullscreenStore.getState().setFullscreen(next);
  } catch (raw: unknown) {
    logFullscreen(raw);
  }
}

/** Whether `event` is a full-screen shortcut (`F11`, or `Ctrl+Cmd+F` on macOS). */
export function isFullscreenShortcut(event: KeyboardEvent): boolean {
  if (event.isComposing || event.defaultPrevented) return false;
  if (event.key === "F11" && !event.ctrlKey && !event.metaKey && !event.altKey && !event.shiftKey) {
    return true;
  }
  return (
    event.ctrlKey &&
    event.metaKey &&
    !event.altKey &&
    !event.shiftKey &&
    event.key.toLowerCase() === "f"
  );
}

/** Sync full-screen state and bind the full-screen toggle shortcut while on desktop. */
export function useFullscreenControl(enabled: boolean): void {
  useEffect(() => {
    if (!enabled) {
      fullscreenStore.getState().setFullscreen(false);
      return;
    }
    let live = true;
    const sync = () => {
      void windowFullscreenGet()
        .then((value) => {
          if (live) fullscreenStore.getState().setFullscreen(value);
        })
        .catch(logFullscreen);
    };
    sync();

    const onKeyDown = (event: KeyboardEvent) => {
      if (!isFullscreenShortcut(event)) return;
      event.preventDefault();
      void toggleFullscreen();
    };

    window.addEventListener("resize", sync);
    window.addEventListener("focus", sync);
    window.addEventListener("keydown", onKeyDown);
    return () => {
      live = false;
      window.removeEventListener("resize", sync);
      window.removeEventListener("focus", sync);
      window.removeEventListener("keydown", onKeyDown);
    };
  }, [enabled]);
}
