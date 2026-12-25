/**
 * Which page Keeperbook has open over its shelf. The shell reads it too: over an open page the
 * phone's edge swipe is off, since a pen that begins at the edge writes (KB/AD-8). Holds a place, no
 * content: the page itself is its session's.
 */
import { useStore } from "zustand";
import { createStore } from "zustand/vanilla";

/** Where a page lies, as every door that opens one knows it. */
export interface PagePlace {
  readonly server: string;
  readonly domain: string;
  /** Its entry; a page made offline has an id of its own until the server answers. */
  readonly entryId: string;
  /** What to call it until it is read. */
  readonly title: string;
}

export interface KeeperbookState {
  readonly page: PagePlace | null;
  openPage(page: PagePlace): void;
  /** Back to the shelf. */
  closePage(): void;
}

export const keeperbookStore = createStore<KeeperbookState>()((set) => ({
  page: null,
  openPage: (page) => set({ page }),
  closePage: () => set({ page: null }),
}));

export function useKeeperbook<T>(selector: (state: KeeperbookState) => T): T {
  return useStore(keeperbookStore, selector);
}
