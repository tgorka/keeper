/**
 * Mirror of `ui.open_files_in_window` (epic-open-and-read, C1-REQ-12).
 *
 * Pure zustand store with zero shell/IPC imports so the River chunk and the Web UI extension
 * bundle stay free of shell commands (`check:web-extension`). Desktop bindings hydrate it from
 * `uiOpenFilesInWindowGet` and Settings updates it live on toggle.
 */
import { useStore } from "zustand";
import { createStore } from "zustand/vanilla";

export interface OpenFilesPrefState {
  /** `true` when opening a file from the map or search defaults to a separate OS window. */
  openInWindow: boolean;
  hydrated: boolean;
  setOpenInWindow: (openInWindow: boolean) => void;
}

export const openFilesPrefStore = createStore<OpenFilesPrefState>()((set) => ({
  openInWindow: false,
  hydrated: false,
  setOpenInWindow: (openInWindow) => set({ openInWindow, hydrated: true }),
}));

/** Subscribe to whether opening a file defaults to a separate window. */
export function useOpenFilesInWindow(): boolean {
  return useStore(openFilesPrefStore, (s) => s.openInWindow);
}

/** Test-only: restore the default (open files inside keeper). */
export function resetOpenFilesPrefForTest(): void {
  openFilesPrefStore.setState({ openInWindow: false, hydrated: false });
}
