/**
 * Which draft is open on the Drafts stone of the map (all-in-river E03-REQ-04), and where the person
 * comes back to in its list. Ids and scroll offsets alone, in memory: no word of a draft and no name.
 */
import { useStore } from "zustand";
import { createStore } from "zustand/vanilla";

/** The row of a program's draft. */
export const programRow = (id: string): string => `draft:${id}`;
/** The row of the person's own draft for a room: there is one for each room of an account. */
export const ownRow = (accountId: string, roomId: string): string => `own:${accountId} ${roomId}`;
/** What stands for the name of a room this device does not know yet: never its id. */
export const NO_NAME_YET = "For a room keeper does not know yet";
export const isOwnRow = (row: string): boolean => row.startsWith("own:");

export interface DraftsStoneState {
  /** The row of the draft that is open whole; `null`: the list. */
  open: string | null;
  /** The row to come back to, and how far the list was scrolled. */
  returnRow: string | null;
  returnTop: number;
  returnBodyTop: number;
  /** Grows with every way back that has a row, so that each is gone once. */
  returnSeq: number;
  /** The row whose card holds words the person has not finished: it stays, also when its draft goes. */
  unfinished: string | null;
  /** How often the stone was left. */
  left: number;
  openRow(row: string, top?: number, bodyTop?: number): void;
  back(): void;
  /** The open draft waits no more. `row`: who has the focus now; `null` takes it from nobody. */
  gone(row: string | null): void;
  /** The card of `row` holds unfinished words, or no longer. */
  hold(row: string, unfinished: boolean): void;
  leave(): void;
}

const CLOSED = {
  open: null,
  returnRow: null,
  returnTop: 0,
  returnBodyTop: 0,
  returnSeq: 0,
  unfinished: null,
} satisfies Partial<DraftsStoneState>;

export const draftsStoneStore = createStore<DraftsStoneState>()((set) => ({
  ...CLOSED,
  left: 0,
  openRow: (row, top = 0, bodyTop = 0) =>
    set({ open: row, returnRow: row, returnTop: top, returnBodyTop: bodyTop }),
  back: () =>
    set(({ open, returnSeq }) => (open === null ? {} : { open: null, returnSeq: returnSeq + 1 })),
  gone: (row) =>
    set(({ returnSeq }) => ({
      open: null,
      returnRow: row,
      returnSeq: row === null ? returnSeq : returnSeq + 1,
    })),
  hold: (row, unfinished) =>
    set((state) => {
      if (unfinished) return state.unfinished === row ? state : { unfinished: row };
      return state.unfinished === row ? { unfinished: null } : state;
    }),
  leave: () => set(({ left }) => ({ ...CLOSED, left: left + 1 })),
}));

export const useDraftsStone = <T>(select: (state: DraftsStoneState) => T): T =>
  useStore(draftsStoneStore, select);
