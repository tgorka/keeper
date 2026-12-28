/**
 * To one of all places from anywhere in keeper: the list, the search, the palette and the line at the
 * right of a bar go this one way. The stone comes first where the map has one, else the view. What the
 * person is in, a room or an open file, is asked before anything moves (`landOnRiverNow`, `goToView`).
 */
import { goToView } from "@/lib/go-to-view";
import { showCompanion } from "@/lib/stores/companion-inside";
import { COMPANION_VIEW, type PrimaryView } from "@/lib/stores/primary-view";
import { type ListedPlace, STONE_OF } from "./all-places";
import { publishedStore } from "./published";
import { landOnRiverNow } from "./requested-place";

/** `room`: its view, though it has a stone. `false`: it is not here, which was said. */
export function goThere(
  { place, view }: Pick<ListedPlace, "place" | "view">,
  room = false,
): boolean {
  if (place !== null && !(room && view !== null) && landOnRiverNow(place)) return true;
  if (view === null) return false;
  if (view === COMPANION_VIEW) {
    showCompanion();
    return true;
  }
  return goToView(view as PrimaryView);
}

/** To the thing the menu calls `view`, as its row in the list leads. */
export function openThing(view: PrimaryView): boolean {
  const stone = STONE_OF[view];
  const stands = publishedStore.getState().places.some(({ id }) => id === stone);
  return goThere({ place: stands ? stone : null, view });
}
