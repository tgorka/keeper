/**
 * The person's pins, kept searches, their commands and seen notices, as this window holds them
 * (epic-journey-places, JP/AD-2; MW/AD-3): how Rust's document reads here, and what a change makes of it.
 * When it is read and sent is `keep.ts`'s.
 */
import type {
  Pin,
  PlacesChange,
  PlacesDoc,
  PlacesPort,
} from "@/components/graph-journey/places/contract";
import type { SearchQuestion } from "@/components/graph-journey/search-question";
import { journeyPlacesChange, journeyPlacesGet, journeyPlacesWatch } from "@/lib/ipc/client";
import type { JourneyPlacesVm } from "@/lib/ipc/gen/JourneyPlacesVm";
import { admitsCommand, commandOf, freeCommand } from "./command-name";
import { keep } from "./keep";
import { PIN_SLOTS } from "./pin-slots";

const isText = (value: unknown): value is string => typeof value === "string";
const isTexts = (value: unknown) => Array.isArray(value) && value.every(isText);
const isRecord = (value: unknown): value is Record<string, unknown> =>
  typeof value === "object" && value !== null && !Array.isArray(value);

/** Whether a value is one of a type's words; the record names every one of them, or it does not compile. */
const wordOf = <Word extends string>(words: Record<Word, true>) => {
  const known = new Set(Object.keys(words));
  return (value: unknown) => isText(value) && known.has(value);
};
const isHow = wordOf<SearchQuestion["how"]>({
  best: true,
  words: true,
  meaning: true,
  cypher: true,
});
const isKind = wordOf<NonNullable<SearchQuestion["kind"]>>({ Collection: true, Resource: true });
const isPriority = wordOf<SearchQuestion["priorities"][number]>({
  low: true,
  normal: true,
  high: true,
});

/**
 * What each field of a question must be. Rust carries a question without reading it, so this window
 * is where one kept by another version, or by a page that went wrong, is found out.
 */
const QUESTION: Record<keyof SearchQuestion, (value: unknown) => boolean> = {
  text: isText,
  how: isHow,
  sentence: (value) => value === null || isText(value),
  drives: (value) => value === null || isTexts(value),
  under: (value) =>
    value === null ||
    (isRecord(value) &&
      isText(value.id) &&
      isText(value.title) &&
      (value.drives === undefined || isTexts(value.drives))),
  kind: (value) => value === null || isKind(value),
  priorities: (value) => Array.isArray(value) && value.every(isPriority),
  tags: isTexts,
  excludedTags: (value) => value === undefined || isTexts(value),
  properties: isTexts,
  literal: (value) => value === undefined || typeof value === "boolean",
};

export function isQuestion(value: unknown): value is SearchQuestion {
  return isRecord(value) && Object.entries(QUESTION).every(([field, holds]) => holds(value[field]));
}

/** `vm` as the map's document; a search whose question cannot be asked is left out of it. */
function placesDoc(vm: JourneyPlacesVm): PlacesDoc {
  if (!Array.isArray(vm?.pins) || !Array.isArray(vm.searches) || !isRecord(vm.seen)) {
    throw new Error("what keeper keeps of the map does not read");
  }
  const seen: PlacesDoc["seen"] = {};
  for (const [notice, atMs] of Object.entries(vm.seen)) {
    if (atMs !== undefined) seen[notice] = atMs;
  }
  const commands: Record<string, string> = {};
  for (const [key, name] of Object.entries(vm.commands ?? {})) {
    if (name !== undefined) commands[key] = name;
  }
  return {
    pins: Array.from({ length: PIN_SLOTS }, (_, slot) => vm.pins[slot] ?? null),
    ...(vm.more === undefined || vm.more.length === 0 ? {} : { more: vm.more }),
    ...(Object.keys(commands).length === 0 ? {} : { commands }),
    searches: vm.searches.flatMap(({ question, ...search }) =>
      isQuestion(question) ? [{ ...search, question }] : [],
    ),
    seen,
  };
}

const samePlace = (one: Pin | null, other: Pin): boolean =>
  one !== null &&
  one.kind === other.kind &&
  (one.kind === "node" || other.kind === "node"
    ? one.kind === "node" && other.kind === "node" && one.link === other.link
    : one.id === other.id);

/** What a saved thing is known by, as Rust writes it. */
export const savedKey = (pin: Pin): string =>
  `${pin.kind}:${pin.kind === "node" ? pin.link : pin.id}`;

/** A file's title without the ending of its name. */
const withoutEnding = (title: string): string =>
  /^(.*\S.*)\.(?!\d+$)[a-z\d]{1,5}$/is.exec(title)?.[1] ?? title;

/** Everything saved, by its key, with what it is called. */
function savedThings(doc: PlacesDoc): [string, string][] {
  const pinned = [...doc.pins, ...(doc.more ?? [])].flatMap((pin): [string, string][] => {
    if (pin === null || pin.kind === "search") return [];
    if (pin.kind === "place") return [[savedKey(pin), pin.id]];
    return [[savedKey(pin), pin.folder ? pin.title : withoutEnding(pin.title)]];
  });
  const searches = doc.searches.map(({ id, name }): [string, string] => [
    savedKey({ kind: "search", id }),
    name,
  ]);
  return [...pinned, ...searches];
}

/** `doc` with a command for everything saved and for nothing else, as Rust settles it. */
function settled(doc: PlacesDoc): PlacesDoc {
  const saved = savedThings(doc);
  const commands: Record<string, string> = {};
  const taken = new Set<string>();
  for (const [key] of saved) {
    const name = doc.commands?.[key];
    if (name === undefined || !admitsCommand(name) || taken.has(name)) continue;
    commands[key] = name;
    taken.add(name);
  }
  for (const [key, title] of saved) {
    if (commands[key] !== undefined) continue;
    const name = freeCommand(commandOf(title), (one) => taken.has(one));
    commands[key] = name;
    taken.add(name);
  }
  return { ...doc, commands };
}

const without = (more: readonly Pin[] | undefined, pin: Pin): Pin[] =>
  (more ?? []).filter((one) => !samePlace(one, pin));

/**
 * `doc` after `change`, as `keeper_settings::journey_places` makes it. Without its bounds, and without
 * the commands keeper has itself: a change Rust refuses, or makes otherwise, shows for the moment its
 * answer takes.
 */
export function applied(doc: PlacesDoc, change: PlacesChange): PlacesDoc {
  return settled(made(doc, change));
}

function made(doc: PlacesDoc, change: PlacesChange): PlacesDoc {
  switch (change.kind) {
    case "pin": {
      const { slot: to, pin: put } = change;
      const there = doc.pins[to] ?? null;
      // A place is pinned once: put up elsewhere, it leaves where it was. What had the slot loses its
      // flag, not its pin.
      const gives = there === null || samePlace(there, put) ? [] : [there];
      return {
        ...doc,
        pins: doc.pins.map((pin, slot) => {
          if (slot === to) return put;
          return samePlace(pin, put) ? null : pin;
        }),
        more: [...without(doc.more, put), ...gives],
      };
    }
    case "unpin":
      return { ...doc, pins: doc.pins.map((pin, slot) => (slot === change.slot ? null : pin)) };
    case "lower": {
      const down = doc.pins[change.slot] ?? null;
      return {
        ...doc,
        pins: doc.pins.map((pin, slot) => (slot === change.slot ? null : pin)),
        more: [...(doc.more ?? []), ...(down === null ? [] : [down])],
      };
    }
    case "pinMore": {
      const { pin } = change;
      const asNow = (one: Pin | null) => (samePlace(one, pin) ? pin : one);
      const known = [...doc.pins, ...(doc.more ?? [])].some((one) => samePlace(one, pin));
      return {
        ...doc,
        pins: doc.pins.map(asNow),
        more: known ? (doc.more ?? []).map((one) => asNow(one) ?? one) : [...(doc.more ?? []), pin],
      };
    }
    case "unpinMore":
      return { ...doc, more: without(doc.more, change.pin) };
    case "command": {
      const { [change.of]: _, ...others } = doc.commands ?? {};
      const name = change.name.trim().replace(/^\//, "").toLowerCase();
      return { ...doc, commands: name === "" ? others : { ...others, [change.of]: name } };
    }
    case "keepSearch": {
      const { search } = change;
      const kept = doc.searches.some(({ id }) => id === search.id);
      return {
        ...doc,
        searches: kept
          ? doc.searches.map((one) => (one.id === search.id ? search : one))
          : [...doc.searches, search],
      };
    }
    case "forgetSearch": {
      const gone: Pin = { kind: "search", id: change.id };
      return {
        ...doc,
        pins: doc.pins.map((pin) => (samePlace(pin, gone) ? null : pin)),
        more: without(doc.more, gone),
        searches: doc.searches.filter(({ id }) => id !== change.id),
      };
    }
    case "see":
      return {
        ...doc,
        seen: { ...doc.seen, ...Object.fromEntries(change.notices.map((id) => [id, change.atMs])) },
      };
  }
}

/** One window's hold of what is kept; keeper has one, a test makes its own. */
export const keepPlaces = (): Pick<PlacesPort, "doc" | "change"> =>
  keep({
    scope: "journey.places",
    get: () => journeyPlacesGet(),
    send: (change: PlacesChange) => journeyPlacesChange(change),
    watch: (changed) => journeyPlacesWatch(changed),
    read: placesDoc,
    applied,
  });

/** What this window shows of them, and how it changes them. */
export const keptPlaces = keepPlaces();
