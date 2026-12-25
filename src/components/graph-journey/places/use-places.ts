/**
 * The places on this map (epic-journey-places): what is kept on the device and what each feature
 * says, joined to where pins and folders really are among the drives. The view draws what this
 * answers and sends back what the person does.
 */
import {
  type RefObject,
  useCallback,
  useEffect,
  useMemo,
  useRef,
  useState,
  useSyncExternalStore,
} from "react";
import type { CoreClient } from "@/lib/core";
import type { GraphRiverNodeVm } from "@/lib/core/gen/operations";
import { nodeLink } from "@/lib/links/keeper-link";
import { type Atlas, driveKey, sameFolder } from "../atlas";
import { FEATURE_STONE } from "../pressed";
import type { RiverTick } from "../use-river";
import type {
  Live,
  Pin,
  PlaceFace,
  PlacesChange,
  PlacesDoc,
  PlacesPort,
  PlaceVm,
} from "./contract";
import { NO_DOC, PIN_SLOTS } from "./contract";
import type { Flag } from "./flags";
import { type Links, type Located, useLinks } from "./links";
import { PINS_PLACE } from "./own";
import { flagsOf, type Here, type PinSources, samePin } from "./pins";
import type { PinActs } from "./pins-stone";
import type { FlagTie } from "./ties";

const NOTHING: Live<never[]> = { get: () => EMPTY, subscribe: () => () => {} };
const EMPTY: never[] = [];
const NO_KEPT: Live<PlacesDoc | null> = { get: () => null, subscribe: () => () => {} };

function useLive<T>(live: Live<T>): T {
  return useSyncExternalStore(live.subscribe, live.get);
}

/** The slots by where they stand, for the menu that moves a flag. */
export const SLOT_NAMES = [
  "Left, above",
  "Right, above",
  "Left, below",
  "Right, below",
  "Near bank",
] as const;

export interface PlacesAsk {
  port: PlacesPort | undefined;
  client: Pick<CoreClient, "call">;
  atlas: Atlas | null;
  tick: RiverTick;
  /** The drives the person took off the map, by `driveKey`. */
  hidden: readonly string[];
  here: Here;
  /** What the map itself adds to what the features published; `pins` stand on their stone, once it came. */
  own(feeds: readonly PlaceVm[], doc: PlacesDoc, pins: PlaceFace | null): readonly PlaceVm[];
  /** What a press on a pin there does. */
  pinActs: RefObject<PinActs | null>;
  searchReading: PinSources["searchReading"];
}

export interface Held {
  pin: Pin;
  /** `null`: it has no flag. */
  slot: number | null;
}

export interface Places {
  /** `null` where nothing can be kept (the web): no flag stands and nothing can be pinned. */
  doc: PlacesDoc | null;
  byId: ReadonlyMap<string, PlaceVm>;
  flags: readonly (Flag | null)[];
  links: Links;
  /**
   * The pin as it is kept, and the slot of its flag; `null` where it is not pinned. `links` are all the
   * links of what it is about: a stone of several drives may have been pinned by any of them.
   */
  held(pin: Pin, links?: readonly string[]): Held | null;
  /** The feature that lives in the folder in the river. */
  inFolder: PlaceVm | null;
  /**
   * The one stone all of a feature's folders are, when they are one on this map: folders of several
   * drives that are the same at every step from the root. `null` when they are not, or none is here, and
   * when that stone says something else than the feature does: what is new may be a drive's that has no
   * such folder.
   */
  folderOf(place: PlaceVm): Promise<Located | null>;
  change(change: PlacesChange): Promise<string | null>;
}

/** Whether folders of different drives are one stone: one may join by the name another of them has. */
function areOne([first, ...rest]: readonly GraphRiverNodeVm[]): boolean {
  const stone = [first];
  for (let left = rest; left.length > 0; ) {
    const next = left.filter((node) => stone.some((held) => sameFolder(node, held)));
    if (next.length === 0) return false;
    stone.push(...next);
    left = left.filter((node) => !next.includes(node));
  }
  return true;
}

/** `place` as it stands on a stone of the drives `domains`; `null` where it knows nothing of them. */
function placeIn(place: PlaceVm, domains: readonly string[]): PlaceVm | null {
  if (place.within === undefined) return place;
  const said = place.within(domains);
  return said && { ...place, ...said };
}

/** What to say when keeper would not keep a change. */
function refusal(error: unknown): string {
  const message =
    typeof error === "object" && error !== null && "message" in error ? error.message : null;
  return typeof message === "string" && message.trim() !== ""
    ? message
    : "keeper could not keep this just now.";
}

export function usePlaces(ask: PlacesAsk): Places {
  const { port, client, atlas, tick, hidden, here, own, searchReading, pinActs } = ask;
  const doc = useLive(port?.doc ?? NO_KEPT);
  const feeds = useLive<readonly PlaceVm[]>(port?.feeds ?? NOTHING);

  // What has no flag is said on the stone of the pins alone: nobody waits for it elsewhere.
  const onPins = here.place === PINS_PLACE;
  const wanted = useMemo(
    () => [
      ...[...(doc?.pins ?? []), ...((onPins && doc?.more) || [])].flatMap((pin) =>
        pin?.kind === "node" ? [pin.link] : [],
      ),
      ...feeds.flatMap((place) => place.folders),
    ],
    [doc, feeds, onPins],
  );
  const links = useLinks(client, atlas, wanted, tick);

  const stone = useLive(FEATURE_STONE);
  const { byId, flags } = useMemo(() => {
    const kept = doc ?? NO_DOC;
    const placesWith = (pins: PlaceFace | null) =>
      new Map(own(feeds, kept, pins).map((place) => [place.id, place]));
    // Pins and Settings list the pins, and may be pinned themselves: what they say on a flag comes first.
    const places = placesWith(null);
    const sources: PinSources = {
      places,
      link: links.get,
      searches: kept.searches,
      searchReading,
      here,
    };
    return {
      byId: stone === null ? places : placesWith(stone.pinsFace(kept, sources, pinActs)),
      flags: flagsOf(kept.pins, sources),
    };
  }, [doc, feeds, links, here, own, searchReading, pinActs, stone]);

  const inFolder = useMemo(() => {
    if (atlas === null || here.place !== null || here.search !== null) return null;
    const stands = (link: string) => here.links.includes(link);
    const place = [...byId.values()].find(({ folders }) => folders.some(stands));
    if (place === undefined) return null;
    const its = place.folders.filter(stands);
    const drives = atlas.drives.filter(
      (drive) =>
        !hidden.includes(driveKey(drive)) &&
        its.some((link) => link.startsWith(nodeLink(drive.domain, ""))),
    );
    return placeIn(
      place,
      drives.map(({ domain }) => domain),
    );
  }, [byId, here, atlas, hidden]);

  const change = useCallback(
    async (one: PlacesChange) => {
      if (port === undefined) return "Nothing can be pinned here.";
      try {
        await port.change(one);
        return null;
      } catch (error) {
        return refusal(error);
      }
    },
    [port],
  );

  const folderOf = useCallback(
    async (place: PlaceVm) => {
      const found = (await Promise.all(place.folders.map(links.read))).filter(
        (state): state is Located => typeof state !== "string",
      );
      const paths = found.map(({ hit }) => [...hit.path.slice(1), hit.node]);
      const [first] = paths;
      if (first === undefined || paths.some((path) => path.length !== first.length)) return null;
      if (!first.every((_, at) => areOne(paths.map((path) => path[at])))) return null;
      // A drive that is off the map says nothing there, so what the flag says of it is not there either.
      const seen = found.filter(({ drive }) => !hidden.includes(driveKey(drive)));
      const there = placeIn(
        place,
        seen.map(({ drive }) => drive.domain),
      );
      return there?.reading.text === place.reading.text ? found[0] : null;
    },
    [links, hidden],
  );

  const held = useCallback(
    (pin: Pin, links: readonly string[] = []): Held | null => {
      const its = (one: Pin | null): one is Pin =>
        one !== null && (samePin(one, pin) || (one.kind === "node" && links.includes(one.link)));
      const { pins = [], more = [] } = doc ?? {};
      const slot = pins.findIndex(its);
      const kept = slot < 0 ? more.find(its) : pins[slot];
      return kept == null ? null : { pin: kept, slot: slot < 0 ? null : slot };
    },
    [doc],
  );

  return { doc, byId, flags, links, held, inFolder, folderOf, change };
}

/** What pins of this map are really related to what stands in the river (E06-REQ-13). */
export function flagTies(
  places: Pick<Places, "doc" | "byId">,
  searchLinks: (id: string) => readonly string[],
  /** The links of the stone in the river, and the rows on it by link. */
  stone: readonly string[],
  rowOf: (link: string) => string | null,
  selected: string | null,
): FlagTie[] {
  const { doc, byId } = places;
  return (doc?.pins ?? []).slice(0, PIN_SLOTS).flatMap((pin, slot): FlagTie[] => {
    if (pin === null || pin.kind === "node") return [];
    const related =
      pin.kind === "place"
        ? (byId.get(pin.id)?.ties ?? [])
        : searchLinks(pin.id).map((link) => ({ link, verb: "Finds", inward: false }));
    // One edge a flag: to the selected row, to the stone itself, else to the first row in sight. A
    // search is about the row a person looks at, not about every file it finds in the folder.
    const rows = related.map((tie) => ({ tie, row: rowOf(tie.link) }));
    const about =
      rows.find(({ row }) => row !== null && row === selected) ??
      rows.find(({ tie }) => stone.includes(tie.link)) ??
      (pin.kind === "place" ? rows.find(({ row }) => row !== null) : undefined);
    if (about === undefined) return [];
    const { tie, row } = about;
    return [
      {
        slot,
        verb: tie.verb,
        inward: tie.inward ?? false,
        row: stone.includes(tie.link) ? null : row,
      },
    ];
  });
}

/** What a pin control is about. */
export interface Pinning {
  pin: Pin;
  title: string;
  /** Every link of a stone of several drives. */
  links?: readonly string[];
}

/**
 * Pinning from anywhere: with a flag while a slot is free, else without one, and {@link pinnedNow} says
 * so until the person goes on. Which flag gives its place is asked only when they want one for it.
 */
export function usePinning(places: Places, say: (sentence: string) => void) {
  const [replacing, setReplacing] = useState<Pinning | null>(null);
  const [pinnedNow, setPinnedNow] = useState<Pinning | null>(null);
  const { doc, held, change } = places;
  /** Moves on with every press and every stone: what an older one was answered says nothing now. */
  const turn = useRef(0);
  /** Whether it was done; a refusal is said. */
  const said = useCallback(
    async (one: PlacesChange) => {
      const refused = await change(one);
      if (refused !== null) say(refused);
      return refused === null;
    },
    [change, say],
  );
  const cancel = useCallback(() => {
    turn.current += 1;
    setReplacing(null);
    setPinnedNow(null);
  }, []);
  // Both are about a pin without a flag: once it has one, or is pinned no more, in whichever window,
  // there is nothing to say or to ask.
  const flagless = (what: Pinning | null) =>
    what !== null && held(what.pin, what.links)?.slot === null ? what : null;
  const [asked, told] = [flagless(replacing), flagless(pinnedNow)];
  useEffect(() => {
    if (replacing !== asked) setReplacing(null);
    if (pinnedNow !== told) setPinnedNow(null);
  }, [replacing, asked, pinnedNow, told]);
  const freeSlot = () =>
    Array.from({ length: PIN_SLOTS }, (_, at) => doc?.pins[at] ?? null).indexOf(null);
  const unpin = async (pin: Pin, links?: readonly string[]) => {
    const had = held(pin, links);
    if (had === null) return;
    await said(
      had.slot === null ? { kind: "unpinMore", pin: had.pin } : { kind: "unpin", slot: had.slot },
    );
  };
  return {
    replacing: asked,
    /** What was just pinned without a flag. */
    pinnedNow: told,
    /** Takes back what is asked and what is said. */
    cancel,
    toggle: async (what: Pinning) => {
      cancel();
      if (held(what.pin, what.links) !== null) {
        await unpin(what.pin, what.links);
        return;
      }
      const mine = turn.current;
      const slot = freeSlot();
      if (slot >= 0) await said({ kind: "pin", slot, pin: what.pin });
      else if ((await said({ kind: "pinMore", pin: what.pin })) && mine === turn.current) {
        setPinnedNow(what);
      }
    },
    giveFlag: async (what: Pinning) => {
      cancel();
      const slot = freeSlot();
      const pin = held(what.pin, what.links)?.pin ?? what.pin;
      if (slot >= 0) await said({ kind: "pin", slot, pin });
      else setReplacing({ ...what, pin });
    },
    replace: (slot: number) => {
      if (asked === null) return;
      void said({ kind: "pin", slot, pin: asked.pin });
      cancel();
    },
    /** The flag comes down and the pin stays. */
    lower: (slot: number) => said({ kind: "lower", slot }),
    unpin,
    move: async (from: number, to: number) => {
      const [moved, other] = [doc?.pins[from] ?? null, doc?.pins[to] ?? null];
      if (moved === null) return;
      await said({ kind: "pin", slot: to, pin: moved });
      // It left where it was by going there.
      if (other !== null) await said({ kind: "pin", slot: from, pin: other });
    },
  };
}
