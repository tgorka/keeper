import { createStore, type StoreApi } from "zustand/vanilla";
import { setPenOnly } from "@/lib/pen-only";
import { isPhone } from "@/lib/stores/platform";
import type { PenPreset, ToolId, ToolState } from "../tools";
import {
  changePen,
  changePreferences,
  MARKER_PRESET,
  onPreferences,
  type PagePreferences,
  type PreferenceChange,
  preferencesOf,
  readPreferences,
} from "./preferences";

export interface PageToolsState {
  readonly tool: ToolId;
  /** The tool before the present one, for a picker that is cancelled and for the end of a board. */
  readonly before: ToolId;
  readonly fingerDraws: boolean;
  readonly preferences: PagePreferences;
  choose(tool: ToolId): void;
  /** One of the three pens, and Pen itself. */
  choosePen(slot: number): void;
  /** Changes the pen in use; the slot keeps it. */
  editPen(change: Partial<PenPreset>): void;
  prefer(change: PreferenceChange): void;
  /** A finger draws, or does nothing at all: one switches the other off. */
  setFingerDraws(on: boolean): void;
  setPenOnly(on: boolean): void;
  /**
   * The preferences are `account`'s from now on, and each is taken over as it is set elsewhere, until the returned function is
   * called.
   */
  follow(account: string): () => void;
}

export type PageTools = StoreApi<PageToolsState>;

/**
 * The tools of one open page. A page always opens with the pen in hand. On a phone the finger is that
 * pen, until a real one is seen (the page switches it off then) or "Pen only" was left on.
 */
export function createPageTools(whose: string): PageTools {
  let account = whose;
  const kept = readPreferences(account);
  /** A phone's finger is its pen, until a real one came or the person switched it off. */
  let fingerIsPen = isPhone();
  return createStore<PageToolsState>((set, get) => {
    const choose = (tool: ToolId) => {
      const { tool: present } = get();
      if (tool !== present) set({ tool, before: present });
    };
    /** Takes over what is set by now, here or elsewhere. */
    const take = (preferences: PagePreferences) => {
      const { preferences: had, fingerDraws } = get();
      if (preferences === had) return;
      const { penOnly } = preferences;
      if (penOnly === had.penOnly) {
        set({ preferences });
        return;
      }
      set({ preferences, fingerDraws: !penOnly && (fingerDraws || fingerIsPen) });
      // The rail has no "Move page" any more, and a finger moves the page again.
      const { tool, before } = get();
      if (!penOnly && tool === "hand") choose(before === "hand" ? "pen" : before);
    };
    const prefer = (change: PreferenceChange) => take(changePreferences(change, account));
    return {
      tool: "pen",
      before: "pen",
      fingerDraws: fingerIsPen && !kept.penOnly,
      preferences: kept,
      choose,
      choosePen: (slot) => {
        choose("pen");
        if (get().preferences.pen !== slot) prefer({ pen: slot });
      },
      editPen: (change) => {
        // The one the person sees in use here, whichever another window has chosen meanwhile.
        take(changePen(get().preferences.pen, change, account));
      },
      prefer,
      setFingerDraws: (fingerDraws) => {
        fingerIsPen = isPhone() && fingerDraws;
        set({ fingerDraws });
        if (fingerDraws && get().preferences.penOnly) get().setPenOnly(false);
      },
      setPenOnly: (penOnly) => {
        setPenOnly(penOnly, account);
        take(preferencesOf(account));
      },
      follow: (now) => {
        account = now;
        const look = () => take(preferencesOf(account));
        take(readPreferences(account));
        return onPreferences(look);
      },
    };
  });
}

/** What the surface needs to know of the tools. */
export function toolStateOf(state: PageToolsState): ToolState {
  const { pens, pen, eraser, shapeHold, penOnly, follow } = state.preferences;
  return {
    tool: state.tool,
    pen: pens[pen],
    marker: MARKER_PRESET,
    eraser: { mode: eraser, width: 20 },
    fingerDraws: state.fingerDraws,
    penOnly,
    shapeHold,
    follow,
  };
}
