/**
 * What each feature of keeper says on the river map now (epic-journey-places, JP/AD-1): one
 * {@link PlaceVm} per feed, by id. A feed (`feeds.tsx`) publishes while the map is on screen and
 * takes its place away when the feature is not on this device.
 */
import { createStore } from "zustand/vanilla";
import type {
  Live,
  PlaceAct,
  PlaceFace,
  PlaceVm,
} from "@/components/graph-journey/places/contract";

/** The order the map offers them in, and the order of its first flags. */
export const PLACE_ORDER = [
  "recordings",
  "calendar",
  "inbox",
  "messages",
  "drafts",
  "changes",
  "companion",
  "conversation",
  "agent-surfaces",
  "pinned-companion",
  "people",
  "settings",
  "notifications",
  "sync",
  "jobs",
  "workflows",
  "devices",
  "tokens",
  "logs",
  "activity",
  "windows",
  "media",
  "versions",
] as const;

const rank = (id: string): number => {
  const at = (PLACE_ORDER as readonly string[]).indexOf(id);
  return at < 0 ? PLACE_ORDER.length : at;
};

export const publishedStore = createStore<{ places: readonly PlaceVm[] }>(() => ({ places: [] }));

/** Say what place `id` is now; `null` takes it off the map. */
export function publishPlace(id: string, vm: PlaceVm | null): void {
  publishedStore.setState((state) => {
    const { places } = state;
    const existingIndex = places.findIndex((place) => place.id === id);
    if (vm === null) {
      return existingIndex < 0 ? state : { places: places.filter((place) => place.id !== id) };
    }
    if (existingIndex >= 0 && Object.is(places[existingIndex], vm)) {
      return state;
    }
    const others = existingIndex < 0 ? places : places.filter((place) => place.id !== id);
    return {
      places: [...others, vm].sort((a, b) => rank(a.id) - rank(b.id) || (a.id < b.id ? -1 : 1)),
    };
  });
}

export const publishedPlaces: Live<readonly PlaceVm[]> = {
  get: () => publishedStore.getState().places,
  subscribe: (changed) => publishedStore.subscribe(changed),
};

/**
 * What a module can make new on its node: said by its fill of `node/create/v1`, and put on the stone
 * by its view, beside the rows (graph-modules E03 S3).
 */
export interface NodeCreate {
  act: PlaceAct;
  /** Why nothing can be made now: read on the stone, not only where the act is pointed at. */
  why: string | null;
  /** What it asks before it makes one; that has the stone to itself. `null` while nothing is asked. */
  asks:
    | (Pick<PlaceFace, "lead" | "fields" | "choices" | "acts" | "cancel"> & {
        /** Closes the question where it answered itself, which is nobody's Cancel. */
        close?: () => void;
      })
    | null;
  /** Drives this module's nodes offer for bar command completion (`module::action::<drive>`). */
  drives?: readonly string[];
  /** Open the prepared form for a bar command, optionally pre-selecting `drive`. */
  open?(drive?: string | null): string | null;
}

/** By module. */
export const createsStore = createStore<Readonly<Record<string, NodeCreate | null>>>(() => ({}));

/** Say what `module` can make new now; `null`: nothing. */
export function giveCreate(module: string, create: NodeCreate | null): void {
  createsStore.setState({ [module]: create });
}

/** The places on screen now, as the map says ({@link PlacesPort.showing}). */
export const showingStore = createStore<{ ids: readonly string[] }>(() => ({ ids: [] }));

/** Whether a map has drawn in this window: what may wait for that waits for this. */
export const drawnStore = createStore<{ drawn: boolean }>(() => ({ drawn: false }));

/** What the map says it shows, and what others show beside it: the list of places, the line at the right of a bar. */
let onMap: readonly string[] = [];
const beside = new Set<{ readonly ids: readonly string[] }>();

function sayShown(): void {
  const ids =
    beside.size === 0 ? onMap : [...new Set([onMap, ...[...beside].map((one) => one.ids)].flat())];
  showingStore.setState((held) =>
    held.ids.length === ids.length && held.ids.every((id, at) => id === ids[at]) ? held : { ids },
  );
}

export function showPlaces(ids: readonly string[]): void {
  // The map says what it shows once it has drawn, though it be nothing.
  if (!drawnStore.getState().drawn) drawnStore.setState({ drawn: true });
  onMap = ids;
  sayShown();
}

/** What the line at the right of a bar shows itself as: what it speaks of is asked for wherever the person is. */
export const THE_LINE = "the-line";

/** Somebody sees how `ids` are though the map shows no flag or stone of theirs, until the answer is called. */
export function showAlso(ids: readonly string[]): () => void {
  const one = { ids };
  beside.add(one);
  sayShown();
  return () => {
    beside.delete(one);
    sayShown();
  };
}
