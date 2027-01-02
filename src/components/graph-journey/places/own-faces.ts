/**
 * What stands on the stones of Searches and Settings beside what the map says of them (`own.ts`). Pure.
 * It comes with the feature's stone (`FEATURE_STONE`): a flag and Options need their readings alone.
 */
import { LIGHT_LABEL } from "../ambience.ts";
import { namedFilters } from "../named-filters";
import type { SearchQuestion } from "../search-question";
import type { PlaceAct, PlaceFace, PlaceLink, PlaceRow, PlaceVm } from "./contract";
import { keptOf, keptReading, UNREAD } from "./kept-search";
import { nameOf, oneDriveOf, searchId } from "./kept-search-stone";
import {
  ALONE,
  LOWER,
  type MapSettings,
  PINS_PLACE,
  plural,
  type SearchesPlaceInput,
  withMapSettings,
} from "./own";
import { pinKey } from "./pins";

/**
 * An act over whatever a press is given to do: it may take its time, may throw, and a sentence it
 * answers is why it was not done. So `PlacesPort.change` can stand here as it is.
 */
const does = (press: () => unknown): PlaceAct["run"] => {
  return async () => {
    const answer = await press();
    return typeof answer === "string" ? answer : null;
  };
};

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

/** How `question` is narrowed: its one drive as the row's mark, the rest in words. */
export function narrowing(question: SearchQuestion): { drive: PlaceRow["drive"]; words: string[] } {
  const drive = oneDriveOf(question);
  return {
    drive,
    words: namedFilters(drive === null ? question : { ...question, drives: null }, []).map(
      ({ label }) => label,
    ),
  };
}

const said = (...parts: string[]) => parts.join(" · ");

/** The searches the person kept, then what they asked lately. */
export function searchesFace(input: SearchesPlaceInput): PlaceFace {
  const { searches, answers, commands, recent, keep, forget, open } = input;
  const kept = searches.map(({ id, name, question }): PlaceRow => {
    const { tone, text } = keptReading(answers[id] ?? UNREAD);
    const { drive, words } = narrowing(question);
    const asks = nameOf(question);
    const command = commands?.[pinKey({ kind: "search", id })];
    return {
      id: `kept:${id}`,
      title: name,
      // Called something else, it says what it asks.
      detail: said(
        text,
        ...(command ? [`/${command}`] : []),
        ...(asks === name ? [] : [asks]),
        ...words,
      ),
      drive,
      icon: "bookmark",
      tone,
      fresh: tone === "fresh",
      target: { to: "search", id },
      acts: [{ id: "forget", label: "Forget", run: does(() => forget(id)) }],
    };
  });
  const asked = recent
    .filter(({ question }) => keptOf(searches, question) === null)
    .map(({ question, found }): PlaceRow => {
      const { drive, words } = narrowing(question);
      return {
        id: `recent:${searchId(question)}`,
        title: nameOf(question),
        detail: said("Recent", plural(found, "result", "results"), ...words),
        icon: "clock",
        drive,
        target: { to: "elsewhere", run: () => open(question) },
        acts: [{ id: "keep", label: "Keep", run: does(() => keep(question)) }],
      };
    });
  return {
    lead:
      kept.length === 0 && asked.length > 0
        ? "Keep one, and it says when something new answers it."
        : null,
    acts: [],
    rows: [...kept, ...asked],
    empty: "Nothing was asked yet. What the search bar finds is listed here, and can be kept.",
    links: [],
  };
}

/** The light and the motion, the pins that have a flag and keeper's own sections; a warning is first. */
export function settingsFace(settings: PlaceVm | null, own: MapSettings): PlaceFace {
  const { light, lights, setLight, motion, toggleMotion, pins } = own;
  const { face } = settings ?? ALONE;
  // Drilled into a Settings category: show that category's own face without the top-level
  // map light/motion choices or pinned flag rows.
  if (face.crumb !== undefined) {
    return face;
  }
  const warns = face.rows.filter(({ tone }) => tone === "warn");
  const shows: PlaceLink[] =
    pins === null
      ? []
      : [
          {
            id: PINS_PLACE,
            verb: "Shows",
            title: pins.title,
            detail: pins.reading.text,
            icon: pins.icon,
            target: { to: "place", id: PINS_PLACE },
          },
        ];
  return {
    ...face,
    choices: [
      {
        id: "light",
        label: "Light",
        value: light,
        options: lights.map((id) => ({ id, label: LIGHT_LABEL[id] })),
        choose: (id) => {
          const chosen = lights.find((one) => one === id);
          if (chosen !== undefined) setLight(chosen);
        },
      },
      {
        id: "motion",
        label: "Motion",
        value: motion ? "on" : "off",
        options: [
          { id: "on", label: "On" },
          { id: "off", label: "Off" },
        ],
        choose: (id) => {
          if ((id === "on") !== motion) toggleMotion();
        },
      },
      ...(face.choices ?? []),
    ],
    rows: [
      ...warns,
      // The others are on the pins' own stone. A press selects here, as on every row of Settings.
      ...(pins?.face.rows ?? []).flatMap(({ opens: _, ...row }) =>
        row.acts?.some(({ id }) => id === LOWER) ? [row] : [],
      ),
      ...face.rows.filter((row) => !warns.includes(row)),
    ],
    links: [...shows, ...face.links],
  };
}

/** Settings with the map's choices and pins applied on both its own stone and any folder `within`. */
export function withSettings(settings: PlaceVm, own: MapSettings): PlaceVm {
  const vm = withMapSettings(settings, own, settingsFace(settings, own));
  const { within } = vm;
  return within === undefined
    ? vm
    : {
        ...vm,
        within: (domains) => {
          const said = within(domains);
          return said && { ...said, face: settingsFace({ ...settings, face: said.face }, own) };
        },
      };
}
