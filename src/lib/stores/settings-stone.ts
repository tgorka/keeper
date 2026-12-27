/**
 * In-memory drill-in state for the Settings stone on the River map (all-in-river Epic 2, Story 2.1).
 *
 * Holds only category/row ids and numeric scroll offsets (never titles, values, or secrets;
 * never written to localStorage — D-118 / INV-1 clean).
 */
import { useStore } from "zustand";
import { createStore } from "zustand/vanilla";
import type { SettingsCategoryId } from "@/lib/settings-categories";

export interface SettingsStoneState {
  /** Currently drilled-in category on the Settings stone, or `null` for the top-level list. */
  category: SettingsCategoryId | null;
  /** Row id (`category:<id>`) to focus when returning to the category list. */
  returnRow: string | null;
  /** Row list (`.journey-face-scroller`) scroll offset to restore when returning from a category. */
  returnTop: number;
  /** Outer `.place-stone-body` scroll offset to restore when returning from a category. */
  returnBodyTop: number;
  /** Monotonic counter bumped on each return to the category list so restoration runs once. */
  returnSeq: number;
  /** Drill into `category`, saving the row id and scroll offsets to restore on return. */
  openCategory: (
    category: SettingsCategoryId,
    returnRow: string,
    returnTop: number,
    returnBodyTop?: number,
  ) => void;
  /** Return to the top-level category list and signal exact scroll/focus restoration. */
  backToCategories: () => void;
  /** Clear all drill-in state. */
  reset: () => void;
}

const INITIAL = {
  category: null as SettingsCategoryId | null,
  returnRow: null as string | null,
  returnTop: 0,
  returnBodyTop: 0,
  returnSeq: 0,
};

export const settingsStoneStore = createStore<SettingsStoneState>()((set) => ({
  ...INITIAL,
  openCategory: (category, returnRow, returnTop, returnBodyTop = 0) =>
    set({ category, returnRow, returnTop, returnBodyTop }),
  backToCategories: () =>
    set((state) => ({
      category: null,
      returnSeq: state.returnRow !== null ? state.returnSeq + 1 : state.returnSeq,
    })),
  reset: () => set(INITIAL),
}));

export function useSettingsStone<T>(selector: (state: SettingsStoneState) => T): T {
  return useStore(settingsStoneStore, selector);
}
