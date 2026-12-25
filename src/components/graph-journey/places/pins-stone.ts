/**
 * What stands on the stone of the pins (MW/AD-3): every pin, what it says now, and what can be done with
 * it. Pure. It comes with the feature's stone (`FEATURE_STONE`): the map itself needs only how many there are.
 */
import type { RefObject } from "react";
import type { Pin, PlaceAct, PlaceFace, PlaceRow, PlacesDoc, PlaceTarget } from "./contract";
import { oneDriveOf } from "./kept-search";
import type { LinkState } from "./links";
import { LOWER } from "./own";
import { flagOf, type PinSources, pinKey } from "./pins";

/** What a press on a row does; each refusal is said above the map. */
export interface PinActs {
  giveFlag(what: { pin: Pin; title: string }): unknown;
  /** Its flag comes down and it stays pinned. */
  lower(slot: number): unknown;
  unpin(pin: Pin): unknown;
}

/** Where each slot is, as the person looks at the river. */
const SLOT_NAME: readonly string[] = [
  "left bank, above",
  "right bank, above",
  "left bank, below",
  "right bank, below",
  "near bank, middle",
];

/** What a pin that leads nowhere now says in place of its reading. */
const ASTRAY = {
  gone: "Gone from its drive",
  away: "Its drive is not on this device",
  failed: "keeper could not find it just now",
};

/** What this window calls a pin of something it does not show. */
const calledHere = (pin: Pin): string => {
  if (pin.kind === "node") return pin.title;
  // A feature's id is its name, in small letters.
  return pin.kind === "search" ? "A kept search" : pin.id.charAt(0).toUpperCase() + pin.id.slice(1);
};

/** What a press on a pin opens: the thing itself, so a file and not the folder that holds it. */
export function pinTarget(pin: Pin): PlaceTarget {
  if (pin.kind !== "node") return { to: pin.kind, id: pin.id };
  return { to: pin.folder ? "node" : "file", link: pin.link };
}

/** The drive a pin is in: of a folder, a file, and a search of one drive. */
function driveOf(pin: Pin, state: LinkState | undefined, sources: PinSources): PlaceRow["drive"] {
  if (typeof state === "object") return state.drive;
  const search = pin.kind === "search" && sources.searches.find(({ id }) => id === pin.id);
  return search ? oneDriveOf(search.question) : null;
}

/** Every pin: those with a flag by their slots, then the others in the order they were pinned. */
export function pinsFace(
  { pins, more = [] }: Pick<PlacesDoc, "pins" | "more">,
  sources: PinSources,
  acts: RefObject<PinActs | null>,
): PlaceFace {
  const rowOf = (pin: Pin, slot: number | null): PlaceRow => {
    const state = pin.kind === "node" ? sources.link(pin.link) : undefined;
    // No slot is -1: no flag of it is drawn. `null`: it is of something this window cannot show.
    const flag = flagOf(pin, slot ?? -1, sources);
    const title = flag?.title ?? calledHere(pin);
    const reading =
      typeof state === "string" ? ASTRAY[state] : (flag?.reading.text ?? "Not in this window");
    // What could not be found just now may be there at the next press.
    const opens = flag !== null && state !== "gone" && state !== "away";
    /** A refusal is said above the map, so nothing is left for the stone to say. */
    const act = (
      id: string,
      label: string,
      icon: PlaceAct["icon"],
      does: (on: PinActs) => unknown,
    ): PlaceAct => ({
      id,
      label,
      icon,
      run: async () => {
        if (acts.current !== null) await does(acts.current);
        return null;
      },
    });
    const can: PlaceAct[] = [];
    if (opens && pin.kind === "node" && !pin.folder) {
      const target = { to: "node", link: pin.link } as const;
      can.push({ id: "show", label: "Show on the map", target, run: () => null });
    }
    if (slot !== null) {
      can.push(act(LOWER, "Take the flag down", "flag-down", (on) => on.lower(slot)));
    } else if (opens) {
      can.push(act("flag", "Give it a flag", "flag", (on) => on.giveFlag({ pin, title })));
    }
    can.push(act("unpin", "Unpin", "unpin", (on) => on.unpin(pin)));
    return {
      id: `pin:${pinKey(pin)}`,
      title,
      detail: slot === null ? reading : `${reading} · Flag: ${SLOT_NAME[slot]}`,
      icon: flag?.icon ?? "pin",
      tone: flag?.reading.tone,
      drive: driveOf(pin, state, sources),
      opens: true,
      acts: can,
      ...(opens ? { target: pinTarget(pin) } : {}),
    };
  };
  const rows = [
    ...pins.flatMap((pin, slot) => (pin === null ? [] : [rowOf(pin, slot)])),
    ...more.map((pin) => rowOf(pin, null)),
  ];
  return {
    lead: rows.length === 0 ? null : "One press opens a pin. Five of them can have a flag.",
    acts: [],
    rows,
    empty:
      "Nothing is pinned yet. Pin a stone with the control at its head or P, a file from its menu.",
    links: [],
  };
}
