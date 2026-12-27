/**
 * In-memory drill-in state for the Settings stone on the River map (all-in-river Epic 2, Story 2.1).
 *
 * Holds only category/row ids and numeric scroll offsets (never titles, values, or secrets;
 * never written to localStorage — D-118 / INV-1 clean).
 */
import { useStore } from "zustand";
import { createStore } from "zustand/vanilla";
import type { SettingsCategoryId, SettingsSectionId } from "@/lib/settings-categories";
import type { SettingsStoneCategory } from "@/lib/settings-surface";

export interface SettingsStoneState {
  /** Currently drilled-in category on the Settings stone, or `null` for the top-level list. */
  category: SettingsStoneCategory | null;
  /** Row id (`category:<id>`) to focus when returning to the category list. */
  returnRow: string | null;
  /** Row list (`.journey-face-scroller`) scroll offset to restore when returning from a category. */
  returnTop: number;
  /** Outer `.place-stone-body` scroll offset to restore when returning from a category. */
  returnBodyTop: number;
  /** Monotonic counter bumped on each return to the category list so restoration runs once. */
  returnSeq: number;
  /** Section to scroll into view and focus inside `SettingsStoneBody`, or `null`. */
  focusSection: SettingsSectionId | null;
  /** Optional element id inside `focusSection` to focus; `null` targets the section heading or first control. */
  focusId: string | null;
  /** Monotonic counter bumped on each focus request so landing runs once and survives StrictMode. */
  focusSeq: number;
  /** Drill into `category`, saving the row id and scroll offsets to restore on return. */
  openCategory: (
    category: SettingsStoneCategory,
    returnRow: string,
    returnTop: number,
    returnBodyTop?: number,
  ) => void;
  /** Drill into `category` and target `section` (with optional `focusId`) once mounted. */
  openSection: (
    category: SettingsCategoryId,
    section: SettingsSectionId,
    focusId?: string | null,
  ) => void;
  /** Clear pending focus only when `seq` matches the active focus request. */
  clearFocus: (seq: number) => void;
  /** Return to the top-level category list and signal exact scroll/focus restoration. */
  backToCategories: () => void;
  /** Clear all drill-in state. */
  reset: () => void;
}

const INITIAL = {
  category: null as SettingsStoneCategory | null,
  returnRow: null as string | null,
  returnTop: 0,
  returnBodyTop: 0,
  returnSeq: 0,
  focusSection: null as SettingsSectionId | null,
  focusId: null as string | null,
  focusSeq: 0,
};

export const settingsStoneStore = createStore<SettingsStoneState>()((set) => ({
  ...INITIAL,
  openCategory: (category, returnRow, returnTop, returnBodyTop = 0) =>
    set((state) => ({
      category,
      returnRow,
      returnTop,
      returnBodyTop,
      focusSection: null,
      focusId: null,
      focusSeq: state.focusSeq + 1,
    })),
  openSection: (category, section, focusId = null) =>
    set((state) => ({
      category,
      returnRow: `category:${category}`,
      returnTop: 0,
      returnBodyTop: 0,
      focusSection: section,
      focusId: focusId ?? null,
      focusSeq: state.focusSeq + 1,
    })),
  clearFocus: (seq) =>
    set((state) => (state.focusSeq === seq ? { focusSection: null, focusId: null } : state)),
  backToCategories: () =>
    set((state) => ({
      category: null,
      focusSection: null,
      focusId: null,
      focusSeq: state.focusSeq + 1,
      returnSeq: state.returnRow !== null ? state.returnSeq + 1 : state.returnSeq,
    })),
  reset: () => set(INITIAL),
}));

export function useSettingsStone<T>(selector: (state: SettingsStoneState) => T): T {
  return useStore(settingsStoneStore, selector);
}
