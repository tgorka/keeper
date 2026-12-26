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
  /** Takes back the innermost thing the page has open; `false` when there is none. */
  readonly within: (() => boolean) | null;
  /** It was opened from a tablet's river map, which stands under it: the way back leads there, and to no shelf. */
  readonly overMap: boolean;
  openPage(page: PagePlace): void;
  openOverMap(page: PagePlace): void;
  /** Back to the shelf. */
  closePage(): void;
  setWithin(within: (() => boolean) | null): void;
  /** One step back: inside the page first, then to the shelf. `false` when no page is open. */
  back(): boolean;
}

export const keeperbookStore = createStore<KeeperbookState>()((set, get) => ({
  page: null,
  within: null,
  overMap: false,
  openPage: (page) => set({ page, overMap: false }),
  openOverMap: (page) => set({ page, overMap: true }),
  closePage: () => set({ page: null }),
  setWithin: (within) => set({ within }),
  back: () => {
    const { page, within } = get();
    if (page === null) return false;
    if (within?.() !== true) set({ page: null });
    return true;
  },
}));

export function useKeeperbook<T>(selector: (state: KeeperbookState) => T): T {
  return useStore(keeperbookStore, selector);
}

/** Whether a page lies over a tablet's river map. */
export const pageOverMap = ({ page, overMap }: KeeperbookState) => page !== null && overMap;
