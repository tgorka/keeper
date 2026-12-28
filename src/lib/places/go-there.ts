/**
 * To one of all places from anywhere in keeper: the list, the search, the palette and the line at the
 * right of a bar go this one way. The stone comes first where the map has one, else the view. What the
 * person is in, a room or an open file, is asked before anything moves (`landOnRiverNow`, `goToView`).
 */
import { goToView } from "@/lib/go-to-view";
import { riverGroundStore } from "@/lib/room/river-state";
import { fullOnceStore, isRoomView } from "@/lib/room/rooms";
import { showCompanion } from "@/lib/stores/companion-inside";
import { COMPANION_VIEW, type PrimaryView } from "@/lib/stores/primary-view";
import { type ListedPlace, STONE_OF } from "./all-places";
import { publishedStore } from "./published";
import { landOnRiverNow } from "./requested-place";

/** `full`: its view in full screen this once, though it has a stone. `false`: it is not here, which was said. */
export function goThere(
  { place, view }: Pick<ListedPlace, "place" | "view">,
  full = false,
): boolean {
  if (place !== null && !(full && view !== null) && landOnRiverNow(place)) return true;
  if (view === null) return false;
  if (view === COMPANION_VIEW) {
    showCompanion();
    return true;
  }
  // Asked for once the way is free, and only of a room: without the River a view has the whole window anyway.
  const over = full && isRoomView(view) && riverGroundStore.getState().mounted;
  return goToView(view as PrimaryView, over ? () => fullOnceStore.setState({ view }) : undefined);
}

/** To the thing the menu calls `view`, as its row in the list leads. */
export function openThing(view: PrimaryView): boolean {
  const stone = STONE_OF[view];
  const stands = publishedStore.getState().places.some(({ id }) => id === stone);
  return goThere({ place: stands ? stone : null, view });
}
