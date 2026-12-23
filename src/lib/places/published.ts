/**
 * What each feature of keeper says on the river map now (epic-journey-places, JP/AD-1): one
 * {@link PlaceVm} per feed, by id. A feed (`feeds.tsx`) publishes while the map is on screen and
 * takes its place away when the feature is not on this device.
 */
import { createStore } from "zustand/vanilla";
import type { Live, PlaceVm } from "@/components/graph-journey/places/contract";

/** The order the map offers them in, and the order of its first flags. */
export const PLACE_ORDER = [
  "recordings",
  "calendar",
  "messages",
  "companion",
  "people",
  "settings",
  "notifications",
  "sync",
  "activity",
  "windows",
] as const;

const rank = (id: string): number => {
  const at = (PLACE_ORDER as readonly string[]).indexOf(id);
  return at < 0 ? PLACE_ORDER.length : at;
};

export const publishedStore = createStore<{ places: readonly PlaceVm[] }>(() => ({ places: [] }));

/** Say what place `id` is now; `null` takes it off the map. */
export function publishPlace(id: string, vm: PlaceVm | null): void {
  publishedStore.setState(({ places }) => {
    const others = places.filter((place) => place.id !== id);
    if (vm === null) return others.length === places.length ? { places } : { places: others };
    return {
      places: [...others, vm].sort((a, b) => rank(a.id) - rank(b.id) || (a.id < b.id ? -1 : 1)),
    };
  });
}

export const publishedPlaces: Live<readonly PlaceVm[]> = {
  get: () => publishedStore.getState().places,
  subscribe: (changed) => publishedStore.subscribe(changed),
};

/** The places on screen now, as the map says ({@link PlacesPort.showing}). */
export const showingStore = createStore<{ ids: readonly string[] }>(() => ({ ids: [] }));

/** Whether a map has drawn in this window: what may wait for that waits for this. */
export const drawnStore = createStore<{ drawn: boolean }>(() => ({ drawn: false }));

export function showPlaces(ids: readonly string[]): void {
  // The map says what it shows once it has drawn, though it be nothing.
  if (!drawnStore.getState().drawn) drawnStore.setState({ drawn: true });
  showingStore.setState((held) =>
    held.ids.length === ids.length && held.ids.every((id, at) => id === ids[at]) ? held : { ids },
  );
}
