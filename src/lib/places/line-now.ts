/** What the line at the right of a bar says now: for the bar of a room and for Options, which read nothing themselves. */
import { createStore } from "zustand/vanilla";
import type { Need } from "./needs-the-person";

export interface LineNow {
  need: Need | null;
  folded: boolean;
  lead(): void;
  stop(): void;
}

const nothing = () => {};

/** Said by the line of the map's bar, the one that reads; the line of a room's bar and Options say the same. */
export const lineStore = createStore<LineNow>()(() => ({
  need: null,
  folded: false,
  lead: nothing,
  stop: nothing,
}));
