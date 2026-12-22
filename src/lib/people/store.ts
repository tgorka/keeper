/**
 * What the People place shows now (D-52): the drive and the person chosen. A mirror of what the graph
 * and the messenger answered, never a source.
 *
 * Not built yet: the people's story (Companion E05 S6) fills it here.
 */
import { createStore } from "zustand/vanilla";
import type { Person } from "./contract";

export interface PeopleState {
  /** The drive whose people are listed; `null` until one is chosen. */
  domain: string | null;
  chosen: Person | null;
}

export const peopleStore = createStore<PeopleState>()(() => ({ domain: null, chosen: null }));
