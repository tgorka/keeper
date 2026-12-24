/**
 * Live full-screen mirror for keeper's desktop main window (epic-open-and-read, C1-REQ-09).
 *
 * Pure UI mirror of Rust's `window_fullscreen_get` / `window_fullscreen_set`.
 */
import { useStore } from "zustand";
import { createStore } from "zustand/vanilla";

export interface FullscreenState {
  fullscreen: boolean;
  setFullscreen: (fullscreen: boolean) => void;
}

export const fullscreenStore = createStore<FullscreenState>()((set) => ({
  fullscreen: false,
  setFullscreen: (fullscreen) => set({ fullscreen }),
}));

/** Subscribe to whether keeper's main window is currently full screen. */
export function useFullscreen(): boolean {
  return useStore(fullscreenStore, (s) => s.fullscreen);
}
