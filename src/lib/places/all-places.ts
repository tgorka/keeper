/**
 * Everything keeper has on this device, by name and each thing once (all-in-river E04-REQ-01): the views
 * of the menu in the menu's order, then the places of the map that are no view. What is here is the
 * menu's own rule (`presentViews`, `companionAt`): whoever calls hands its answer in, and nothing is
 * decided a second time.
 *
 * A thing that is both, a view and a stone on the map, is one row under the name the menu has for it. It
 * leads to its stone, where most of it can be done; its view, in full screen, is the row's second act.
 */
import type { PlaceIcon, PlaceTone, PlaceVm } from "@/components/graph-journey/places/contract";
import type { RegistryViewVm } from "@/lib/ipc/gen/RegistryViewVm";
import { COMPANION_VIEW, RIVER_VIEW } from "@/lib/stores/primary-view";
import { companionAt } from "@/lib/stores/shell-registry";

/** The stone of a view that has one, by {@link PlaceVm.id}. A view that is not here is a room alone. */
export const STONE_OF: Readonly<Record<string, string>> = {
  inbox: "messages",
  approval: "drafts",
  recordings: "recordings",
  sync: "sync",
  settings: "settings",
  [COMPANION_VIEW]: "companion",
};

/** What a row has to say, and whether it needs the person. */
export interface Said {
  tone: PlaceTone;
  text: string;
}

export interface ListedPlace {
  /** `view:sync`, `place:people`: a view and a place may have one id and be two things. */
  key: string;
  title: string;
  /** A view's icon as the shell registry names it, or the map's own. */
  icon: { view: string } | { place: PlaceIcon };
  said: Said | null;
  /** Its stone on the map; `null` where it has none now. */
  place: string | null;
  /** What that stone is called, where it is not `title`: who looks for `Messages` means Chats. */
  stone?: string;
  /** Its view; `null` for what lives on the map alone. */
  view: string | null;
}

export interface AllPlaces {
  /** What the menu draws: `presentViews` of this device, in its order. */
  views: readonly Pick<RegistryViewVm, "id" | "title" | "icon">[];
  /** Whether the menu has the companion's entry. */
  companion: boolean;
  /** What stands on the map; none without one. */
  places: readonly PlaceVm[];
  /** What the menu says of a view, by its id: it comes before the stone's own words. */
  marks?: Readonly<Record<string, Said | null>>;
}

const COMPANION = { id: COMPANION_VIEW as string, title: "Companion", icon: null };

export function allPlaces({ views, companion, places, marks = {} }: AllPlaces): ListedPlace[] {
  const menu: { id: string; title: string; icon: string | null }[] = [...views];
  if (companion) menu.splice(companionAt(views), 0, COMPANION);
  const stones = new Map(places.map((place) => [place.id, place]));
  // `River` is the menu's alone: every list of these stands in the River, and its own way there is `Back to river`.
  const things = menu.filter(({ id }) => id !== RIVER_VIEW);
  const rows = things.map(({ id, title, icon }): ListedPlace => {
    const stone = stones.get(STONE_OF[id] ?? "");
    if (stone !== undefined) stones.delete(stone.id);
    return {
      key: `view:${id}`,
      title,
      icon: icon === null ? { place: "agent" } : { view: icon },
      said: marks[id] ?? saidOf(stone),
      place: stone?.id ?? null,
      ...(stone === undefined || stone.title === title ? {} : { stone: stone.title }),
      view: id,
    };
  });
  // A stone whose view is hidden stands by itself: its feed has decided that it is here.
  const others = [...stones.values()].map(
    (place): ListedPlace => ({
      key: `place:${place.id}`,
      title: place.title,
      icon: { place: place.icon },
      said: saidOf(place),
      place: place.id,
      view: null,
    }),
  );
  return [...rows, ...others];
}

const saidOf = (place: PlaceVm | undefined): Said | null =>
  place === undefined || place.reading.text === ""
    ? null
    : { tone: place.reading.tone, text: place.reading.text };

/** How many of `rows` need the person. */
export const needing = (rows: readonly ListedPlace[]): number =>
  rows.filter(({ said }) => said?.tone === "warn").length;

/** What a row is called and says, as one name: as the menu names its own. */
export const nameOf = ({ title, said }: ListedPlace): string =>
  said === null ? title : `${title}, ${said.text}`;
