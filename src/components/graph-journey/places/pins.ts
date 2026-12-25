/**
 * What each pin's flag says (epic-journey-places, E06-REQ-01…04), pure: a feature by what its feed
 * published, a folder or a file by where its link leads now, a kept search by its last answer.
 */
import { itemsLine } from "../layout";
import type { Pin, PlaceReading, PlaceVm, SavedSearch } from "./contract";
import { PIN_SLOTS } from "./contract";
import type { Flag } from "./flags";
import type { LinkState } from "./links";

/** Where the person stands, as pins are written. */
export interface Here {
  /** The feature whose own stone stands in the river. */
  place: string | null;
  /** The kept search whose answer does. */
  search: string | null;
  /** The links of the stone in the river (a merged one has several), and of the selected row. */
  links: readonly string[];
}

export interface PinSources {
  places: ReadonlyMap<string, PlaceVm>;
  link(link: string): LinkState | undefined;
  searches: readonly SavedSearch[];
  /** What a kept search says now. */
  searchReading(search: SavedSearch): PlaceReading;
  here: Here;
}

const NOT_HERE: PlaceReading = { tone: "quiet", text: "Not here now" };

export const samePin = (a: Pin, b: Pin): boolean =>
  a.kind === "node"
    ? b.kind === "node" && a.link === b.link
    : b.kind === a.kind && "id" in b && a.id === b.id;

export const pinKey = (pin: Pin): string =>
  `${pin.kind}:${pin.kind === "node" ? pin.link : pin.id}`;

function nodeFlag(pin: Extract<Pin, { kind: "node" }>, slot: number, sources: PinSources): Flag {
  const state = sources.link(pin.link);
  const flag: Flag = {
    slot,
    key: pinKey(pin),
    title: pin.title,
    icon: pin.folder ? "folder" : "file",
    cloth: "plum",
    reading: { tone: "quiet", text: pin.folder ? "Folder" : "File" },
    here: sources.here.links.includes(pin.link),
    away: null,
  };
  if (state === undefined) return flag;
  if (typeof state === "string") {
    const away = {
      gone: `${pin.title} is gone.`,
      away: `The drive of ${pin.title} is not on this device.`,
      failed: `keeper could not find ${pin.title} just now.`,
    }[state];
    return { ...flag, reading: NOT_HERE, away };
  }
  const { hit, stone } = state;
  const text = stone !== null ? itemsLine(stone) : (hit.collection?.title ?? state.drive.domain);
  return { ...flag, title: hit.node.title, node: hit.node, reading: { tone: "quiet", text } };
}

/** The flag of `pin`; `null` when it is of something this window cannot show. */
export function flagOf(pin: Pin, slot: number, sources: PinSources): Flag | null {
  if (pin.kind === "node") return nodeFlag(pin, slot, sources);
  if (pin.kind === "search") {
    const search = sources.searches.find(({ id }) => id === pin.id);
    if (search === undefined) return null;
    return {
      slot,
      key: pinKey(pin),
      title: search.name,
      icon: "bookmark",
      cloth: "jade",
      reading: sources.searchReading(search),
      here: sources.here.search === pin.id,
      away: null,
    };
  }
  const place = sources.places.get(pin.id);
  if (place === undefined) return null;
  return {
    slot,
    key: pinKey(pin),
    title: place.title,
    icon: place.icon,
    cloth: place.cloth,
    reading: place.reading,
    here:
      sources.here.place === place.id ||
      (sources.here.place === null &&
        sources.here.search === null &&
        place.folders.some((link) => sources.here.links.includes(link))),
    away: null,
  };
}

export function flagsOf(pins: readonly (Pin | null)[], sources: PinSources): (Flag | null)[] {
  return Array.from({ length: PIN_SLOTS }, (_, slot) => {
    const pin = pins[slot] ?? null;
    return pin === null ? null : flagOf(pin, slot, sources);
  });
}
