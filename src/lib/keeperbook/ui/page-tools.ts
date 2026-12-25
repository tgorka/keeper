import { createStore, type StoreApi } from "zustand/vanilla";
import type { PenPreset, ToolId, ToolState } from "../tools";
import {
  MARKER_PRESET,
  type PagePreferences,
  readPreferences,
  writePreferences,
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
  prefer(change: Partial<PagePreferences>): void;
  /** A finger draws, or does nothing at all: one switches the other off. */
  setFingerDraws(on: boolean): void;
  setPenOnly(on: boolean): void;
}

export type PageTools = StoreApi<PageToolsState>;

/** The tools of one open page. A page always opens with the pen in hand. */
export function createPageTools(account: string): PageTools {
  return createStore<PageToolsState>((set, get) => {
    const prefer = (change: Partial<PagePreferences>) => {
      const preferences = { ...get().preferences, ...change };
      set({ preferences });
      writePreferences(account, preferences);
    };
    const choose = (tool: ToolId) => {
      const { tool: present } = get();
      if (tool !== present) set({ tool, before: present });
    };
    return {
      tool: "pen",
      before: "pen",
      fingerDraws: false,
      preferences: readPreferences(account),
      choose,
      choosePen: (slot) => {
        choose("pen");
        if (get().preferences.pen !== slot) prefer({ pen: slot });
      },
      editPen: (change) => {
        const { pens, pen } = get().preferences;
        const next = pens.map((one, i) => (i === pen ? { ...one, ...change } : one));
        prefer({ pens: [next[0], next[1], next[2]] });
      },
      prefer,
      setFingerDraws: (fingerDraws) => {
        set({ fingerDraws });
        if (fingerDraws && get().preferences.penOnly) get().setPenOnly(false);
      },
      setPenOnly: (penOnly) => {
        if (penOnly) set({ fingerDraws: false });
        prefer({ penOnly });
        // The rail has no "Move page" any more, and a finger moves the page again.
        const { tool, before } = get();
        if (!penOnly && tool === "hand") choose(before === "hand" ? "pen" : before);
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
