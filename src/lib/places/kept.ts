/**
 * The person's flags, kept searches and seen notices, as this window holds them (epic-journey-places,
 * JP/AD-2). Rust keeps the document and every window of keeper shows the same one, so this mirrors it:
 * it reads once when somebody first looks, again when Rust says it changed, and sends one change at a
 * time instead of the whole.
 *
 * A change shows at once and is taken back when Rust refuses it. Every call goes in its turn, never
 * two at a time, so an answer can never be older than the one before it.
 */
import type {
  Pin,
  PlacesChange,
  PlacesDoc,
  PlacesPort,
} from "@/components/graph-journey/places/contract";
import type { SearchQuestion } from "@/components/graph-journey/search-question";
import { logFailure } from "@/lib/failure";
import { journeyPlacesChange, journeyPlacesGet, journeyPlacesWatch } from "@/lib/ipc/client";
import type { JourneyPlacesVm } from "@/lib/ipc/gen/JourneyPlacesVm";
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
  properties: isTexts,
  literal: (value) => value === undefined || typeof value === "boolean",
};

function isQuestion(value: unknown): value is SearchQuestion {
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
  return {
    pins: Array.from({ length: PIN_SLOTS }, (_, slot) => vm.pins[slot] ?? null),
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

/**
 * `doc` after `change`, as `keeper_settings::journey_places` makes it. Without its bounds: a change
 * Rust refuses shows for the moment its answer takes.
 */
export function applied(doc: PlacesDoc, change: PlacesChange): PlacesDoc {
  switch (change.kind) {
    case "pin":
      // A place has one flag: put up elsewhere, it leaves where it was.
      return {
        ...doc,
        pins: doc.pins.map((pin, slot) => {
          if (slot === change.slot) return change.pin;
          return samePlace(pin, change.pin) ? null : pin;
        }),
      };
    case "unpin":
      return { ...doc, pins: doc.pins.map((pin, slot) => (slot === change.slot ? null : pin)) };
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
export function keepPlaces(): Pick<PlacesPort, "doc" | "change"> {
  const heard = new Set<() => void>();
  /** What Rust last answered. */
  let kept: PlacesDoc | null = null;
  /** Changes on their way to it, in order. */
  let sent: readonly PlacesChange[] = [];
  /** What the window shows: `kept` with what was `sent`. */
  let shown: PlacesDoc | null = null;
  let turn: Promise<unknown> = Promise.resolve();
  let watching = false;
  /** A read stands in the queue and has not begun. */
  let queued = false;
  /** The last read failed. */
  let missed = false;

  const inTurn = <T>(work: () => Promise<T>): Promise<T> => {
    const mine = turn.then(work, work);
    turn = mine;
    return mine;
  };

  const show = () => {
    const next = kept === null ? null : sent.reduce(applied, kept);
    // The same words are the same value: an echo of this window's own change draws nothing again.
    if (next === shown || JSON.stringify(next) === JSON.stringify(shown)) return;
    shown = next;
    for (const changed of [...heard]) changed();
  };

  const read = () => {
    // One read that has not begun answers for every change said before it does.
    if (queued) return;
    queued = true;
    inTurn(() => {
      queued = false;
      return journeyPlacesGet();
    })
      .then((vm) => {
        kept = placesDoc(vm);
        missed = false;
        show();
      })
      .catch((error: unknown) => {
        // The last good document stays; the next change, or the next to look, reads again.
        missed = true;
        logFailure("journey.places")(error);
      });
  };

  return {
    doc: {
      get: () => shown,
      subscribe(changed) {
        heard.add(changed);
        if (!watching) {
          watching = true;
          // First the ear, then the read: nothing said between them is missed.
          journeyPlacesWatch(read).catch(logFailure("journey.places.watch")).then(read);
        } else if (missed) {
          read();
        }
        return () => heard.delete(changed);
      },
    },
    async change(change) {
      sent = [...sent, change];
      show();
      try {
        const vm = await inTurn(() => journeyPlacesChange(change));
        kept = placesDoc(vm);
      } finally {
        sent = sent.filter((one) => one !== change);
        show();
      }
    },
  };
}

/** What this window shows of them, and how it changes them. */
export const keptPlaces = keepPlaces();
