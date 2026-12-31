/**
 * Desktop-only wiring of Tauri's native top-level window focus onto `use-in-front.ts`.
 *
 * Kept outside `use-in-front.ts` and imported only from the desktop entrypoint (`src/main.tsx`) so
 * the browser extension bundle (`vite.web-extension.config.ts`, `check:web-extension`) carries no
 * Tauri API imports or `__TAURI_INTERNALS__` references.
 */
import { getCurrentWindow } from "@tauri-apps/api/window";
import { attachNativeWindowFocus } from "@/hooks/use-in-front";

/**
 * Attach Tauri's `onFocusChanged` + `isFocused` on the desktop `main` window only.
 * Detached `journey-*` windows lack `core:window` capabilities and stay on DOM focus/blur.
 */
export function installNativeWindowFocus(): void {
  if (typeof window === "undefined" || !("__TAURI_INTERNALS__" in window)) return;
  try {
    const current = getCurrentWindow();
    if (current.label !== "main") return;
    attachNativeWindowFocus({
      onChange: (cb) => current.onFocusChanged(({ payload }) => cb(payload)),
      isFocused: () => current.isFocused(),
    });
  } catch {
    // Non-Tauri or restricted window context: DOM focus/blur fallback remains active.
  }
}
