/**
 * The places only the map can make (epic-journey-places, E06-REQ-20, E06-REQ-30; JP/AD-1): the
 * searches the person kept, everything they pinned, and what the map itself adds to Settings. Pure:
 * each is a `PlaceVm` as a feature's feed publishes it, and what a press does is the caller's.
 */
import { LIGHT_LABEL, type Light } from "../ambience.ts";
import type { RecentSearch } from "../recent-searches";
import type { SearchQuestion } from "../search-question";
import type { PlaceFace, PlaceReading, PlacesDoc, PlaceVm, SavedSearch } from "./contract";
import { type KeptAnswers, keptReading, UNREAD } from "./kept-search";

export const plural = (n: number, one: string, more: string) =>
  `${n.toLocaleString("en")} ${n === 1 ? one : more}`;

// ── Searches ─────────────────────────────────────────────────────────────────────────────────

export const SEARCHES_PLACE = "searches";

export interface SearchesPlaceInput {
  searches: readonly SavedSearch[];
  answers: KeptAnswers;
  commands?: PlacesDoc["commands"];
  /** What was asked of the bar lately; one that is kept is listed once, with the kept. */
  recent: readonly RecentSearch[];
  keep(question: SearchQuestion): unknown;
  forget(id: string): unknown;
  /** Stand a recent question's answer up. A kept one is a `{ to: "search" }` target. */
  open(question: SearchQuestion): void;
}

/** `face` comes with the stone ({@link searchesFace} of `own-faces.ts`), as that of the pins does. */
export function searchesPlace(
  { searches, answers }: Pick<SearchesPlaceInput, "searches" | "answers">,
  face: PlaceFace | null,
): PlaceVm {
  return {
    id: SEARCHES_PLACE,
    title: "Searches",
    icon: "search",
    cloth: "jade",
    folders: [],
    reading: searchesReading(searches, answers),
    face: face ?? { ...ALONE.face, lead: null },
    ties: [],
  };
}

function searchesReading(searches: readonly SavedSearch[], answers: KeptAnswers): PlaceReading {
  const fresh = searches.filter(
    ({ id }) => keptReading(answers[id] ?? UNREAD).tone === "fresh",
  ).length;
  if (fresh > 0) {
    // Of how many searches, not how many hits: one file can be new in several.
    const text = `New in ${plural(fresh, "search", "searches")}`;
    return { tone: "fresh", text, icon: "bookmark", onlyFresh: true };
  }
  const text = searches.length === 0 ? "None kept" : `${searches.length} kept`;
  return { tone: "quiet", text, icon: "bookmark" };
}

/** How long the question a first press asks stands. */
const ASKED_MS = 20_000;

/**
 * `forget` for the rows of Searches, which have nowhere to ask: where a search is pinned, the
 * first press says that the pin goes too, and the second does it. Kept by the caller, as it
 * remembers what was asked.
 */
export function askingFirst(
  pinned: (id: string) => boolean,
  forget: (id: string) => unknown,
): (id: string) => unknown {
  let asked: { id: string; atMs: number } | null = null;
  return (id) => {
    const again = asked !== null && asked.id === id && Date.now() - asked.atMs < ASKED_MS;
    asked = null;
    if (again || !pinned(id)) return forget(id);
    asked = { id, atMs: Date.now() };
    return "It is pinned, and its pin goes with it. Press Forget again to forget it.";
  };
}

// ── Pins ─────────────────────────────────────────────────────────────────────────────────────

export const PINS_PLACE = "pins";

/** The act a row has only while its pin has a flag. */
export const LOWER = "lower";

/** `face` comes with the stone (`pins-stone.ts`): elsewhere it is enough how many pins there are. */
export function pinsPlace(
  { pins, more = [] }: Pick<PlacesDoc, "pins" | "more">,
  face: PlaceFace | null,
): PlaceVm {
  const all = pins.filter((pin) => pin !== null).length + more.length;
  return {
    ...ALONE,
    id: PINS_PLACE,
    title: "Pins",
    icon: "pin",
    reading: {
      tone: "quiet",
      text: all === 0 ? "No pins" : plural(all, "pin", "pins"),
      icon: "pin",
    },
    face: face ?? { ...ALONE.face, lead: null },
  };
}

// ── Settings ─────────────────────────────────────────────────────────────────────────────────

export const SETTINGS_PLACE = "settings";

export interface MapSettings {
  light: Light;
  /** The lights there are, in the order they follow each other. */
  lights: readonly Light[];
  setLight(light: Light): void;
  motion: boolean;
  toggleMotion(): void;
  /** {@link pinsPlace}, or `null` where nothing can be pinned (the web). */
  pins: PlaceVm | null;
}

/** Settings where keeper's own cannot be shown: the map's choices are all there is. */
export const ALONE: PlaceVm = {
  id: SETTINGS_PLACE,
  title: "Settings",
  icon: "gear",
  cloth: "green",
  folders: [],
  reading: { tone: "quiet", text: "This device", icon: "gear" },
  face: { lead: "Your choices apply here.", acts: [], rows: [], empty: "", links: [] },
  ties: [],
};

/**
 * Settings with what is the map's own: its light and its motion, which act at once, and the pins
 * that have a flag, before keeper's sections. What needs the person stays first. The flag says the light and
 * changes it, unless the feed has a warning to say.
 */
export function withMapSettings(
  settings: PlaceVm | null,
  own: MapSettings,
  /** It comes with the stone ({@link settingsFace} of `own-faces.ts`). */
  face: PlaceFace | null,
): PlaceVm {
  const { light, lights, setLight } = own;
  const base = settings ?? ALONE;
  const { reading } = base;
  const next = lights[(lights.indexOf(light) + 1) % lights.length];
  return {
    ...base,
    reading:
      reading.tone === "warn"
        ? reading
        : {
            tone: "quiet",
            text: LIGHT_LABEL[light],
            icon: light === "dusk" ? "moon" : "sun",
            act: {
              id: "light",
              label: `Change the light to ${LIGHT_LABEL[next]}`,
              run: () => {
                setLight(next);
                return null;
              },
            },
          },
    face: face ?? base.face,
  };
}
