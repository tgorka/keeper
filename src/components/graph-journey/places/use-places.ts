/**
 * The places on this map (epic-journey-places): what is kept on the device and what each feature
 * says, joined to where pins and folders really are among the drives. The view draws what this
 * answers and sends back what the person does.
 */
import { useCallback, useEffect, useMemo, useState, useSyncExternalStore } from "react";
import type { CoreClient } from "@/lib/core";
import type { GraphRiverNodeVm } from "@/lib/core/gen/operations";
import { nodeLink } from "@/lib/links/keeper-link";
import { type Atlas, driveKey, sameFolder } from "../atlas";
import type { RiverTick } from "../use-river";
import type { Live, Pin, PlacesChange, PlacesDoc, PlacesPort, PlaceVm } from "./contract";
import { NO_DOC, PIN_SLOTS } from "./contract";
import type { Flag } from "./flags";
import { type Links, type Located, useLinks } from "./links";
import { flagsOf, type Here, type PinSources, samePin } from "./pins";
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
  /** What the map itself adds to what the features published; `flags` are the ones it has so far. */
  own(
    feeds: readonly PlaceVm[],
    doc: PlacesDoc,
    flags: readonly (Flag | null)[],
  ): readonly PlaceVm[];
  searchReading: PinSources["searchReading"];
}

export interface Places {
  /** `null` where nothing can be kept (the web): no flag stands and nothing can be pinned. */
  doc: PlacesDoc | null;
  byId: ReadonlyMap<string, PlaceVm>;
  flags: readonly (Flag | null)[];
  links: Links;
  /**
   * The slot of a pin, or -1. `links` are all the links of what it is about: a stone of several
   * drives may have been pinned by any of them.
   */
  slotOf(pin: Pin, links?: readonly string[]): number;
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
  const { port, client, atlas, tick, hidden, here, own, searchReading } = ask;
  const doc = useLive(port?.doc ?? NO_KEPT);
  const feeds = useLive<readonly PlaceVm[]>(port?.feeds ?? NOTHING);

  const wanted = useMemo(
    () => [
      ...(doc?.pins ?? []).flatMap((pin) => (pin?.kind === "node" ? [pin.link] : [])),
      ...feeds.flatMap((place) => place.folders),
    ],
    [doc, feeds],
  );
  const links = useLinks(client, atlas, wanted, tick);

  const { byId, flags } = useMemo(() => {
    const kept = doc ?? NO_DOC;
    const flagsWith = (places: readonly PlaceVm[]) => {
      const byId = new Map(places.map((place) => [place.id, place]));
      return {
        byId,
        flags: flagsOf(kept.pins, {
          places: byId,
          link: links.get,
          searches: kept.searches,
          searchReading,
          here,
        }),
      };
    };
    // Settings lists the flags, and has one itself: the flags are made first with what it says there.
    const first = flagsWith(own(feeds, kept, []));
    return { byId: flagsWith(own(feeds, kept, first.flags)).byId, flags: first.flags };
  }, [doc, feeds, links, here, own, searchReading]);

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

  const slotOf = useCallback(
    (pin: Pin, links: readonly string[] = []) =>
      (doc?.pins ?? []).findIndex(
        (held) =>
          held !== null &&
          (samePin(held, pin) || (held.kind === "node" && links.includes(held.link))),
      ),
    [doc],
  );

  return { doc, byId, flags, links, slotOf, inFolder, folderOf, change };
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

/** Which of the five questions a pin control asks. */
export interface Pinning {
  pin: Pin;
  title: string;
  /** Every link of a stone of several drives. */
  links?: readonly string[];
}

/** Pinning from the stone: into the first free slot, or asking which flag gives its place. */
export function usePinning(places: Places, say: (sentence: string) => void) {
  const [replacing, setReplacing] = useState<Pinning | null>(null);
  const { doc, slotOf, change } = places;
  const said = useCallback(
    async (one: PlacesChange) => {
      const refused = await change(one);
      if (refused !== null) say(refused);
    },
    [change, say],
  );
  // What is asked about is gone from the question once it is pinned, in whichever window.
  useEffect(() => {
    if (replacing !== null && slotOf(replacing.pin, replacing.links) >= 0) setReplacing(null);
  }, [replacing, slotOf]);
  return {
    replacing,
    cancel: useCallback(() => setReplacing(null), []),
    toggle: (what: Pinning) => {
      const slot = slotOf(what.pin, what.links);
      if (slot >= 0) {
        void said({ kind: "unpin", slot });
        return;
      }
      const free = Array.from({ length: PIN_SLOTS }, (_, at) => doc?.pins[at] ?? null).indexOf(
        null,
      );
      if (free < 0) setReplacing(what);
      else void said({ kind: "pin", slot: free, pin: what.pin });
    },
    replace: (slot: number) => {
      if (replacing === null) return;
      void said({ kind: "pin", slot, pin: replacing.pin });
      setReplacing(null);
    },
    takeDown: (slot: number) => void said({ kind: "unpin", slot }),
    move: async (from: number, to: number) => {
      const [moved, other] = [doc?.pins[from] ?? null, doc?.pins[to] ?? null];
      if (moved === null) return;
      await said({ kind: "pin", slot: to, pin: moved });
      // It left where it was by going there.
      if (other !== null) await said({ kind: "pin", slot: from, pin: other });
    },
  };
}
