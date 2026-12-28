/**
 * Which proposed change is open on the Changes stone of the map (all-in-river story 4.5), and what was decided there last. Ids
 * and keeper's own sentence alone, in memory, and it goes with the stone.
 */
import { useStore } from "zustand";
import { createStore } from "zustand/vanilla";
import { drillOf } from "@/lib/places/drill";

export const CHANGES_PLACE_ID = "changes";

/** By the change's id: a newer revision of it opens in its place. */
export const changesDrill = drillOf<string>(CHANGES_PLACE_ID);

export interface LastDecidedOf {
  key: string;
  /** Status the change still held when the pending answer came back (`"open"` or `"expired"`). */
  whileStatus?: "open" | "expired";
}

/** `Approved: Archive “Old plan”`, or what came of an answer to a change that is not open any more, until the stone is left. */
export const lastDecidedStore = createStore<{ says: string | null; of?: LastDecidedOf }>(() => ({
  says: null,
}));
/** Say it; `of`: an unconfirmed answer whose word ends once its change no longer waits or times out. */
export const sayDecided = (says: string | null, of?: LastDecidedOf): void =>
  lastDecidedStore.setState({ says, of });
export const useLastDecided = (): string | null => useStore(lastDecidedStore, ({ says }) => says);
