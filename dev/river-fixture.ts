/**
 * A drive for the river map without Rust (journey E02 S2, S3): `tgdrive › Notes › Journal › 2026`,
 * the shape of Flows A–E in EXPERIENCE.md, and the five journey operations the graph module serves
 * over it, answered as `keeper-graph` answers them:
 *
 * - `graph.river` ({@link riverFrame}): the path from the root, the parent, one page of child
 *   collections by priority (Journey) or the children and unfolded banks within the budget
 *   (Chart), each stone's rows by its display mode, the hidden counts, the `contains` edges between
 *   drawn stones, and — with `selected` — the selected row kept in the current stone, up to three
 *   source stones for its incoming `okf:links_to` links and those links between drawn rows
 *   (`river.rs` `sources()`);
 * - `graph.view_node` ({@link viewNode}): the inspector's model — properties with their lock and
 *   reason, the source `$locator`, incoming links with their collections, a collection's view;
 * - `graph.find` ({@link findNodes}): a search over titles, descriptions and text properties with
 *   filters, or a collection's members in order, one page grouped by collection (`find.rs`);
 * - `graph.edit` ({@link editNode}): a person's edit kept in this device's queue — shown beside the
 *   accepted value as `pending`, never merged — until {@link acceptRiverEdits}; or, from a door
 *   that writes only proposals, `graph.propose`'s answer (`{ok, …}` without `kept`).
 *
 * The browser rig (`dev/mock-shell.ts`) and the journey's tests reach it through
 * `dev/river-transport.ts`; the J2.2 tests read {@link riverFrame} directly. It is a fixture: the
 * contract is `keeper-graph`'s `river.rs`, `find.rs` and `module.rs`.
 */

import {
  MAX_FILTERS,
  normaliseTag,
  parsePropertyFilter,
} from "@/components/graph-journey/find-rules";
import { characters, MAX_TEXT } from "@/components/graph-journey/find-words";
import type {
  GraphEditInput,
  GraphEditVm,
  GraphExportInput,
  GraphExportOutput,
  GraphFindGroupVm,
  GraphFindInput,
  GraphFindOutput,
  GraphInspectorPropertyVm,
  GraphLocatorVm,
  GraphLock,
  GraphNodeTextVm,
  GraphNodeTimesVm,
  GraphRiverBankVm,
  GraphRiverEdgeVm,
  GraphRiverInput,
  GraphRiverLinkVm,
  GraphRiverNodeVm,
  GraphRiverOutput,
  GraphRiverPriority,
  GraphRiverStoneVm,
  GraphRulesInput,
  GraphRulesOutput,
  GraphSetRulesInput,
  GraphStandsFor,
  GraphStoneMode,
  GraphStoneViewVm,
  GraphValueKind,
  GraphViewNodeOutput,
  GraphWriter,
  ViewNode,
} from "@/lib/core/gen/operations";
import { programScheme } from "@/lib/sources/program";
import { openingOf } from "@/lib/sources/resolvers";
import { KELLY_SESSION } from "./media-block-fixture";

export const RIVER_DOMAIN = { domain: "tgdrive", server: "https://hq.example" };
/**
 * Two drives beside it, each wrapped in a folder of its own name as the OKF import makes them: a
 * group's, with folders of `tgdrive`'s names, and an organisation's, holding the settings.
 */
export const TEAM_DOMAIN = { domain: "neuradrive", server: "https://hq.example" };
export const HOME_DOMAIN = { domain: "makidrive", server: "https://hq.example" };
/** Every drive of the fixture, as `app.domains` lists them. */
export const RIVER_DRIVES = [RIVER_DOMAIN, TEAM_DOMAIN, HOME_DOMAIN];
/** Two drives of modules with topics in their wikis ({@link topicRiver}). */
export const ALPHA_DOMAIN = { domain: "alpha", server: "https://hq.example" };
export const BETA_DOMAIN = { domain: "beta", server: "https://hq.example" };
export const TOPIC_DRIVES = [ALPHA_DOMAIN, BETA_DOMAIN];

/** The relation a document's link is (`okf-profile.json`). */
export const LINKS_TO = "okf:links_to";

interface FixtureView {
  mode?: GraphStoneMode;
  rows?: number;
  sort?: string;
}

interface FixtureNode {
  id: string;
  title: string;
  collection: boolean;
  /** `keeper:priority`, lower first. */
  priority?: number;
  /** `keeper:module`. */
  module?: string;
  /** `keeper:tag`: the collection is a topic. */
  topic?: string;
  date?: string;
  /** Explicit last-updated timestamp in ms (D-126), when set by a test. */
  updatedMs?: number;
  view?: FixtureView;
  members: string[];
  tags: string[];
  description?: string;
  /** Its overview: the content its `okf:summary` names. */
  overview?: string;
  /** Its texts are a model's: out of date, or not known to be with `null`. */
  model?: { stale?: boolean | null; conversation?: boolean };
  /** The indexed file may have an extension even when its graph title does not. */
  extension?: string;
  /** It stands for no file: the graph alone has it. */
  alone?: boolean;
  /** The row of a folder above it is not on this device, so its place in the drive is not known. */
  strayed?: boolean;
  /** Every other property, as the node's `properties` hold it. */
  properties: Record<string, unknown>;
}

interface FixtureLink {
  id: string;
  from: string;
  to: string;
  /** Another relation than a document's link: only `graph.view_node` answers it. */
  relation?: string;
}

/** One node's edits waiting in this device's queue. */
interface Pending {
  set: Map<string, unknown>;
  remove: Set<string>;
  tagsAdd: Set<string>;
  tagsRemove: Set<string>;
}

/** A topic or a web page waiting in this device's queue, by the id it was given. */
interface Made {
  title: string;
  parent: string;
  extra: Partial<Omit<FixtureNode, "id" | "title" | "members">>;
}

let NODES = new Map<string, FixtureNode>();
let PARENT = new Map<string, string>();
let LINKS: FixtureLink[] = [];
let PENDING = new Map<string, Pending>();
let MADE = new Map<string, Made>();
/** The nodes an edit waiting there archives. */
let GONE = new Set<string>();
/** The rules somebody wrote, by their place. */
let RULES = new Map<string, string>();
/** The `AGENTS.md` that lies in a place's folder, by the place. */
let AGENTS = new Map<string, string>();
/** How many private things a place holds, by the place. */
let PRIVATE = new Map<string, number>();
/** When this fixture began, and what was made or changed on it since, by the node. */
let BEGAN = Date.now();
let SINCE = new Map<string, GraphNodeTimesVm>();
let revision = 0;
let requests = 0;

function add(
  id: string,
  title: string,
  parent: string | null,
  extra: Partial<Omit<FixtureNode, "id" | "title" | "members">> = {},
): string {
  NODES.set(id, { id, title, collection: true, members: [], tags: [], properties: {}, ...extra });
  if (parent !== null) {
    PARENT.set(id, parent);
    NODES.get(parent)?.members.push(id);
  }
  return id;
}

function file(
  parent: string,
  id: string,
  title: string,
  date?: string,
  extra: Partial<Omit<FixtureNode, "id" | "title" | "members" | "collection" | "date">> = {},
): string {
  return add(id, title, parent, { collection: false, date, ...extra });
}

/** Put node `id` into the folder `parent` instead of the one it is in. */
function move(id: string, parent: string): void {
  const from = NODES.get(PARENT.get(id) ?? "");
  if (from !== undefined) from.members = from.members.filter((member) => member !== id);
  PARENT.set(id, parent);
  NODES.get(parent)?.members.push(id);
}

/** Grow the fixture for one test; the next {@link resetRiverFixture} forgets it. */
export const growRiver = {
  folder: add,
  file,
  move,
  rename(id: string, title: string): void {
    const node = NODES.get(id);
    if (node !== undefined) NODES.set(id, { ...node, title });
  },
  /** Take `id` out, with all that is under it. */
  remove(id: string): void {
    const holder = NODES.get(PARENT.get(id) ?? "");
    if (holder !== undefined) holder.members = holder.members.filter((one) => one !== id);
    for (const member of NODES.get(id)?.members ?? []) growRiver.remove(member);
    NODES.delete(id);
    PARENT.delete(id);
  },
  link: (from: string, to: string) => LINKS.push({ id: `l-${from}-${to}`, from, to }),
  /** Have `from` say that it configures `to`. */
  configure: (from: string, to: string) =>
    LINKS.push({ id: `c-${from}-${to}`, from, to, relation: CONFIGURES }),
  /** Tie `from` to `of`, or to the main file that one is a variant of (D-90). */
  variant(from: string, of: string): void {
    const to = mainOf(of) ?? of;
    LINKS.push({ id: `v-${from}-${to}`, from, to, relation: VARIANT_OF });
  },
  /** What node `id` says of itself, and how its stone is seen. */
  say: (
    id: string,
    texts: Partial<Pick<FixtureNode, "description" | "overview" | "model" | "view">>,
  ) => Object.assign(NODES.get(id) ?? {}, texts),
};

/** A node as the drive's files stand for it (`river-inbox-fixture.ts`). */
export const riverNode = (id: string) => NODES.get(id);
export const riverHolder = (id: string) => PARENT.get(id);

const HIGH = 20;
const LOW = 80;

export const RIVER_IDS = {
  root: "n-root",
  notes: "n-notes",
  agents: "n-agents",
  sessions: "n-sessions",
  journal: "n-journal",
  y2026: "n-2026",
  y2023: "n-2023",
  work: "n-work",
  events: "n-events",
  harborWalk: "f-2026-0",
  winterLight: "f-2026-1",
  dawnSurvey: "f-dawn",
  pierSchedule: "f-pier",
  harborDay: "f-harbor-day",
} as const;

export const TEAM_IDS = {
  root: "t-root",
  folder: "t-folder",
  wiki: "t-wiki",
  sessions: "t-sessions",
  agents: "t-agents",
  settings: "t-settings",
  workflows: "t-workflows",
  standup: "tf-standup",
} as const;

export const HOME_IDS = {
  root: "h-root",
  folder: "h-folder",
  settings: "h-settings",
  card: "hf-card",
  icon: "hf-icon",
} as const;

/** Each drive's graph root. */
const ROOTS: Record<string, string> = {
  [RIVER_DOMAIN.domain]: RIVER_IDS.root,
  [TEAM_DOMAIN.domain]: TEAM_IDS.root,
  [HOME_DOMAIN.domain]: HOME_IDS.root,
  [ALPHA_DOMAIN.domain]: "a-root",
  [BETA_DOMAIN.domain]: "b-root",
};
const rootOf = (target: { domain: string }) => ROOTS[target.domain] ?? RIVER_IDS.root;

/** The drive node `id` is in. */
function driveOf(id: string): string {
  let at = id;
  for (let up = PARENT.get(at); up !== undefined; up = PARENT.get(at)) at = up;
  return Object.keys(ROOTS).find((domain) => ROOTS[domain] === at) ?? RIVER_DOMAIN.domain;
}

/** The Flow A–E drive, from scratch: every edit and acceptance forgotten. */
export function resetRiverFixture(): void {
  NODES = new Map();
  PARENT = new Map();
  LINKS = [];
  PENDING = new Map();
  MADE = new Map();
  GONE = new Set();
  RULES = new Map();
  AGENTS = new Map();
  PRIVATE = new Map();
  BEGAN = Date.now();
  SINCE = new Map();
  revision = 0;
  requests = 0;

  add(RIVER_IDS.root, "tgdrive", null);
  // The root: twelve collections, four of them low; three root files.
  add(RIVER_IDS.notes, "Notes", RIVER_IDS.root, {
    priority: 10,
    properties: { "okf:directory": "10-notes" },
  });
  add(RIVER_IDS.sessions, "Session records", RIVER_IDS.root, { priority: 15 });
  add("n-inbox", "Inbox", RIVER_IDS.root, { priority: HIGH });
  add(RIVER_IDS.agents, "Agents", RIVER_IDS.root, { priority: 30 });
  add("n-own-media", "Own media", RIVER_IDS.root);
  add("n-tasks", "Tasks", RIVER_IDS.root);
  add("n-consumed", "Consumed media", RIVER_IDS.root);
  add("n-output", "Professional output", RIVER_IDS.root);
  for (let i = 0; i < 4; i += 1)
    add(`n-root-old-${i}`, `Archive ${i}`, RIVER_IDS.root, { priority: LOW });
  file(RIVER_IDS.root, "f-readme", "README", "2026-12-01");
  file(RIVER_IDS.root, "f-todo", "Todo", "2026-12-10");
  file(RIVER_IDS.root, "f-keys", "Keys", "2026-11-02");
  file(RIVER_IDS.sessions, RIVER_IDS.dawnSurvey, "Dawn survey", "2026-12-17");
  file(RIVER_IDS.sessions, "f-harbor-review", "Harbor review");
  file("n-own-media", "f-harbor-photos", "Harbor photos");

  // Notes: eleven collections, four low.
  add(RIVER_IDS.journal, "Journal", RIVER_IDS.notes, {
    priority: HIGH,
    properties: { "okf:directory": "10-notes/journal" },
  });
  add(RIVER_IDS.work, "Work", RIVER_IDS.notes, { priority: 25 });
  add("n-study", "Study", RIVER_IDS.notes);
  add(RIVER_IDS.events, "Events", RIVER_IDS.notes);
  add("n-recipes", "Recipes", RIVER_IDS.notes);
  add("n-travel", "Travel", RIVER_IDS.notes);
  add("n-notes-inbox", "Inbox", RIVER_IDS.notes);
  for (let i = 0; i < 4; i += 1)
    add(`n-notes-old-${i}`, `Old ${i}`, RIVER_IDS.notes, { priority: LOW });
  // Default names mode with more folders than preview rows. No preview is a leaf.
  const notes = [
    ["Reading list", "md"],
    ["Coastal atlas", "pdf"],
    ["Research index", "html"],
    ["Trail markers", "jpg"],
    ["Meeting notes", "md"],
    ["Voice memo", "m4a"],
    ["Field guide", "pdf"],
    ["Letters home", "md"],
    ["Ferry routes", "html"],
    ["Fog on the lake", "jpg"],
    ["Notebook index", "md"],
    ["Site visit", "pdf"],
  ];
  notes.forEach(([title, extension], i) => {
    file(RIVER_IDS.notes, `f-notes-${i}`, title, `2026-11-${28 - i}`, {
      extension,
      tags: i === 0 ? ["work"] : [],
      properties: i === 0 ? { "okf:status": "Draft" } : {},
    });
  });
  file(RIVER_IDS.work, RIVER_IDS.pierSchedule, "Pier schedule", "2026-12-04", {
    priority: HIGH,
  });
  file(RIVER_IDS.work, "f-survey", "Survey brief", "2026-11-28");
  file("n-travel", "f-harbor-repairs", "Harbor repairs");
  file("n-travel", "f-harbor-meeting", "Harbor meeting");
  file("n-study", "f-tidal", "Tidal cycles", "2026-10-02");
  file("n-study", "f-plan", "Survey plan", "2026-09-12");
  file(RIVER_IDS.events, RIVER_IDS.harborDay, "Harbor day", "2026-08-01");
  file(RIVER_IDS.events, "f-winter-talks", "Winter talks", "2026-12-02");

  // Journal: five years.
  for (const year of ["2026", "2025", "2024", "2023", "2022"]) {
    add(`n-${year}`, year, RIVER_IDS.journal, {
      priority: year === "2026" ? HIGH : undefined,
      view: { sort: "date", ...(year === "2026" ? { mode: "records", rows: 4 } : {}) },
      properties: { "okf:directory": `10-notes/journal/${year}` },
    });
  }
  file("n-2025", "f-walking", "Walking notes", "2025-12-20");
  file("n-2025", "f-west", "West shore", "2025-11-03");
  file("n-2022", "f-harbor-log", "Harbor log", "2022-05-14");

  // 2026: thirty-two entries, newest first; Harbor walk is the one Flows A–D inspect.
  const ENTRIES: [string, string][] = [
    ["Harbor walk", "2026-12-18"],
    ["Winter light", "2026-12-16"],
    ["Pilot station", "2026-12-13"],
    ["Jetty repairs", "2026-12-11"],
  ];
  ENTRIES.forEach(([title, date], i) => {
    file(RIVER_IDS.y2026, `f-2026-${i}`, title, date);
  });
  for (let i = ENTRIES.length; i < 31; i += 1) {
    const day = String(Math.max(1, 10 - Math.floor(i / 4))).padStart(2, "0");
    const month = String(12 - Math.floor(i / 8)).padStart(2, "0");
    file(RIVER_IDS.y2026, `f-2026-${i}`, `Entry ${i + 1}`, `2026-${month}-${day}`);
  }
  file(RIVER_IDS.y2026, "f-2026-31", "Harbor lights", "2026-09-09");
  const walk = NODES.get(RIVER_IDS.harborWalk);
  if (walk !== undefined) {
    walk.priority = HIGH;
    walk.tags = ["harbor"];
    walk.description = "Fog over the pier; the pilot boat out at dawn.";
    walk.properties = {
      "okf:status": "Draft",
      "okf:weather": "Fog",
      $locator: {
        kind: "internal",
        locator: "10-notes/journal/2026/harbor-walk.md",
        format: "markdown",
        management: "drive",
      },
    };
  }

  // 2023: ninety-seven entries, for the virtualised Entries list.
  file(RIVER_IDS.y2023, "f-2023-0", "Night crossing", "2023-12-28");
  file(RIVER_IDS.y2023, "f-2023-1", "Low water", "2023-12-20");
  for (let i = 2; i < 97; i += 1) {
    const month = String(12 - Math.floor(i / 9)).padStart(2, "0");
    const day = String(28 - (i % 9) * 3).padStart(2, "0");
    file(RIVER_IDS.y2023, `f-2023-${i}`, `Entry ${i + 1}`, `2023-${month}-${day}`);
  }

  // Agents: children for Chart's unfold.
  add("n-workflows", "Workflows", RIVER_IDS.agents);
  add("n-nixi", "Nixi", RIVER_IDS.agents);
  add("n-templates", "Templates", RIVER_IDS.agents);

  // The group's drive: three folders of names tgdrive has too, one of them with a subfolder of one.
  add(TEAM_IDS.root, "neuradrive", null);
  add(TEAM_IDS.folder, "neuradrive", TEAM_IDS.root);
  add(TEAM_IDS.sessions, "Session records", TEAM_IDS.folder, { priority: HIGH });
  add(TEAM_IDS.wiki, "Company wiki", TEAM_IDS.folder);
  add(TEAM_IDS.agents, "agents", TEAM_IDS.folder);
  add(TEAM_IDS.settings, "settings", TEAM_IDS.folder);
  add(TEAM_IDS.workflows, "Workflows", TEAM_IDS.agents);
  file(TEAM_IDS.folder, "tf-readme", "Working in neuradrive");
  file(TEAM_IDS.sessions, TEAM_IDS.standup, "Standup", "2026-12-18");
  file(TEAM_IDS.wiki, "tf-handbook", "Handbook", "2026-11-30");
  file(TEAM_IDS.settings, "tf-card", "card.toml");
  // The organisation's: its folder carries a remark, and it holds the drives' pictures.
  add(HOME_IDS.root, "makidrive", null);
  add(HOME_IDS.folder, "makidrive (dysk)", HOME_IDS.root);
  add(HOME_IDS.settings, "settings", HOME_IDS.folder);
  file(HOME_IDS.settings, HOME_IDS.card, "makidrive-card.toml");
  file(HOME_IDS.settings, HOME_IDS.icon, "tgdrive-icon.svg", undefined, { extension: "svg" });

  // Three documents link to Harbor walk (Flow B).
  LINKS = [
    { id: "l-dawn", from: RIVER_IDS.dawnSurvey, to: RIVER_IDS.harborWalk },
    { id: "l-pier", from: RIVER_IDS.pierSchedule, to: RIVER_IDS.harborWalk },
    { id: "l-harbor-day", from: RIVER_IDS.harborDay, to: RIVER_IDS.harborWalk },
  ];
}

export const MODULE_IDS = {
  wiki: "m-wiki",
  teamWiki: "mt-wiki",
  media: "m-media",
  teamMedia: "mt-media",
  recordings: "m-recordings",
  calls: "mt-calls",
} as const;

/**
 * The drives shaped by modules instead (`?river=modules`): a module has the title each drive gives
 * it, so only its `keeper:module` says that two are one, and only the numbers say their order.
 * Without `numbered` (`?river=unnumbered`) nothing has one, and each drive stands in its own order.
 */
export function shapeRiver(numbered = true): void {
  resetRiverFixture();
  NODES = new Map();
  PARENT = new Map();
  LINKS = [];
  const module = (id: string, title: string, parent: string, name: string, priority: number) =>
    add(id, title, parent, { module: name, priority });

  const mine = add(RIVER_IDS.root, "tgdrive", null);
  // As a drive may hold them: in no order of their numbers.
  add("m-loose", "a loose folder", mine);
  module("m-temp", "temp", mine, "temp", 99);
  module("m-settings", "settings", mine, "settings", 80);
  add("m-settings-recordings", "How recordings are kept", "m-settings");
  module("m-versions", "Old versions", "m-settings", "versions", 50);
  module(MODULE_IDS.media, "media", mine, "media", 40);
  module(MODULE_IDS.wiki, "wiki", mine, "wiki", 30);
  module("m-tasks", "tasks", mine, "tasks", 20);
  module("m-calendar", "calendar", mine, "calendar", 10);
  module("m-inbox", "inbox", mine, "inbox", 0);
  add("m-journal", "journal", MODULE_IDS.wiki);
  file("m-journal", "mf-storm", "The storm", "2026-12-15", { extension: "md" });
  file("m-journal", "mf-jetty", "Repairs of the jetty", "2026-12-09", { extension: "md" });
  file("m-journal", "mf-calm", "A calm week", "2026-12-02", { extension: "md" });
  add("m-study", "study", MODULE_IDS.wiki);
  file("m-study", "mf-tides", "Tides", "2026-11-20", { extension: "md" });
  file(MODULE_IDS.wiki, "mf-harbor", "Harbor notes", "2026-12-18");
  module(MODULE_IDS.recordings, "recordings", MODULE_IDS.media, "recordings", 10);
  file(MODULE_IDS.recordings, "mf-walk", "Harbor walk", "2026-12-17");
  LINKS.push({
    id: "l-configures",
    from: "m-settings-recordings",
    to: MODULE_IDS.recordings,
    relation: "keeper:configures",
  });
  for (const to of [MODULE_IDS.media, MODULE_IDS.recordings]) {
    LINKS.push({ id: `l-versions-${to}`, from: "m-versions", to, relation: "keeper:configures" });
  }

  add(TEAM_IDS.root, "neuradrive", null);
  const team = add(TEAM_IDS.folder, "neuradrive", TEAM_IDS.root);
  module(MODULE_IDS.teamMedia, "Brand and sound", team, "media", 40);
  module(MODULE_IDS.teamWiki, "Handbook", team, "wiki", 30);
  module("mt-inbox", "Handed in", team, "inbox", 0);
  add("mt-journal", "journal", MODULE_IDS.teamWiki);
  add("mt-product", "product", MODULE_IDS.teamWiki);
  // Numbered by hand: before every page and folder that is not.
  file(MODULE_IDS.teamWiki, "mtf-start", "Start here", "2026-11-30", { priority: 5 });
  module(MODULE_IDS.calls, "Calls", MODULE_IDS.teamMedia, "recordings", 10);
  file(MODULE_IDS.calls, "mtf-review", "Weekly review", "2026-12-16");

  add(HOME_IDS.root, "makidrive", null);
  add(HOME_IDS.folder, "makidrive (dysk)", HOME_IDS.root);
  module(HOME_IDS.settings, "settings", HOME_IDS.folder, "settings", 80);
  if (!numbered) for (const node of NODES.values()) node.priority = undefined;
  sayRiver();
}

/**
 * What keeper does, in the drives of {@link shapeRiver} (`?river=modules`; graph-modules E05): of a person's
 * own drive every module of it, of a team's those a team has, and in the home drive sync alone.
 */
export function doingsRiver(): void {
  const module = (id: string, title: string, parent: string, name: string, priority: number) =>
    add(id, title, parent, { module: name, priority });
  const own = { sync: 10, devices: 20, tokens: 30, jobs: 40, notifications: 50, logs: 60 };
  // Somebody made a folder of logs in the team's: it is a folder like any other (D-94).
  const team = { sync: 10, jobs: 40, notifications: 50, logs: 60 };
  for (const [prefix, parent, modules] of [
    ["m", RIVER_IDS.root, own],
    ["mt", TEAM_IDS.folder, team],
    ["mh", HOME_IDS.folder, { sync: 10 }],
  ] as const) {
    const activity = `${prefix}-activity`;
    module(activity, "activity", parent, "activity", 70);
    for (const [name, priority] of Object.entries(modules)) {
      module(`${prefix}-${name}`, name, activity, name, priority);
    }
  }
}

/** What stones and opened stones say of themselves: a person's texts, a model's, and one of each state. */
function sayRiver(): void {
  const { say } = growRiver;
  say("m-inbox", { description: "What came in and waits for its place." });
  say("m-calendar", { description: "The days ahead." });
  say("m-tasks", {
    description:
      "Everything that waits for somebody: what I do myself, what I handed to an agent, and what others promised to send back before the end of the month.",
    model: {},
  });
  say(MODULE_IDS.wiki, { description: "What I know and want to find again." });
  say(MODULE_IDS.teamWiki, { description: "How the team works." });
  say(MODULE_IDS.recordings, {
    description: "Talks on the walk, about the pier and its repairs.",
    model: { conversation: true },
  });
  say("m-journal", {
    description: "A page for every day by the sea, with the weather and the boats.",
    overview:
      "The journal has a page for most days since the spring. Each begins with the weather and the tide, then tells what was seen from the pier, who called and what was decided.\n\nRead the pages of the winter for the repairs of the jetty: they name the people, the dates and what each part cost. The pages of the summer are mostly walks.\n\nPhotos and recordings of a day stand in media and are linked from its page. What became a plan was moved to tasks.",
    model: {},
  });
  say("mt-journal", {
    description: "The team's log, one page a week.",
    overview: "What the team did each week, and what it decided.",
    model: { stale: true },
  });
  say("m-study", {
    description: "Courses and languages.",
    overview: "Notes of two courses, on tides and on knots.",
    model: { stale: true },
  });
  say("mt-product", { description: "What is built and for whom.", model: { stale: true } });
}

/**
 * Two drives with the topic `events` and its subtopic `events/hackathons` in their wikis
 * (`?river=topics`), under other titles in each. What carries the tags lies in the modules, and one
 * page in a folder of none; `Posters` is a folder a topic only tags.
 */
export function topicRiver(): void {
  resetRiverFixture();
  NODES = new Map();
  PARENT = new Map();
  LINKS = [];
  const module = (id: string, title: string, parent: string, name: string, priority: number) =>
    add(id, title, parent, { module: name, priority });
  const tags = ["events/hackathons"];

  const profile = () => ({ properties: { "okf:profile_version": 3 } });
  const alpha = add("a-root", "alpha", null, profile());
  module("a-tasks", "tasks", alpha, "tasks", 20);
  module("a-wiki", "wiki", alpha, "wiki", 30);
  module("a-media", "media", alpha, "media", 40);
  module("a-recordings", "recordings", "a-media", "recordings", 45);
  module("a-files", "files", alpha, "files", 60);
  add("a-loose", "a loose folder", alpha);
  add("a-events", "Events", "a-wiki", { topic: "events", priority: 10 });
  add("a-hackathons", "Hackathons", "a-events", { topic: "events/hackathons" });
  add("a-guides", "guides", "a-wiki");
  file("a-guides", "af-page", "How to run a hackathon", "2026-12-18", { tags, extension: "md" });
  file("a-tasks", "af-task", "Book the hall", "2026-12-20", { tags, priority: 10 });
  file("a-recordings", "af-talk", "Opening talk", "2026-12-17", { tags, extension: "m4a" });
  file("a-files", "af-plan", "Floor plan", "2026-12-12", { tags, extension: "pdf" });
  file("a-loose", "af-loose", "Names for the teams", "2026-12-11", { tags, extension: "md" });
  file("a-files", "af-season", "The season", "2026-12-01", { tags: ["events"], extension: "pdf" });
  add("a-posters", "Posters", "a-files", { tags: ["events"] });
  file("a-posters", "af-poster", "Spring poster", "2026-12-02", { extension: "png" });

  const beta = add("b-root", "beta", null, profile());
  module("b-tasks", "to do", beta, "tasks", 20);
  module("b-wiki", "handbook", beta, "wiki", 30);
  module("b-media", "media", beta, "media", 40);
  module("b-calls", "calls", "b-media", "recordings", 45);
  module("b-files", "files", beta, "files", 60);
  add("b-events", "Meetups", "b-wiki", { topic: "events" });
  add("b-hackathons", "Hack days", "b-events", { topic: "events/hackathons" });
  file("b-wiki", "bf-page", "After the event", "2026-12-19", { tags, extension: "md" });
  file("b-calls", "bf-call", "Call with the sponsors", "2026-12-16", { tags, extension: "m4a" });
  file("b-files", "bf-budget", "Budget", "2026-12-14", { tags, extension: "xlsx" });
  add("b-posters", "Posters", "b-files", { tags: ["events"] });
  file("b-posters", "bf-poster", "Autumn poster", "2026-12-03", { extension: "png" });
}

/**
 * {@link topicRiver} with more topics to make and to move between (`?river=topics`; D-71): `study`
 * with `study/languages`, and `work`, in `alpha`; `work` alone in `beta`, whose profile is version
 * `beta` (`?profile=2`). Their pages lie in no topic's folder but one.
 */
export function studyRiver({ beta = 3 }: { beta?: number } = {}): void {
  topicRiver();
  get("b-root").properties["okf:profile_version"] = beta;
  add("a-study", "Study", "a-wiki", { topic: "study", priority: 20 });
  add("a-languages", "Languages", "a-study", { topic: "study/languages" });
  add("a-work", "Work", "a-wiki", { topic: "work", priority: 30 });
  add("b-work", "Work", "b-wiki", { topic: "work" });
  file("a-guides", "af-words", "Words to learn", "2026-12-21", {
    tags: ["study", "ideas"],
    extension: "md",
  });
  file("a-guides", "af-verbs", "Verbs", "2026-12-15", {
    tags: ["study/languages/polish"],
    extension: "md",
  });
  file("a-guides", "af-both", "Course book", "2026-12-13", {
    tags: ["study/courses", "study/languages"],
    extension: "pdf",
  });
  file("a-study", "af-inside", "Timetable", "2026-12-10", { extension: "md" });
  file("b-files", "bf-shift", "Shifts", "2026-12-09", { tags: ["work"], extension: "md" });
}

/** A `$locator` that names something outside keeper, as a person's `add` writes it. */
export const outsideKeeper = (kind: string, locator: string) => ({
  $locator: { kind, management: "external", locator, selector: null, version: null, format: null },
});

/** What the fixture has outside keeper. */
export interface OutsideNode {
  id: string;
  kind: string;
  title: string;
  address: string;
  /** Who wrote the address; the person themselves where nothing is said. */
  by?: GraphWriter;
  /** The source wants a sign-in of its own. */
  signIn?: true;
}

/** Of each kind outside keeper an address, and one of a kind that no keeper knows (graph-modules E07). */
export const OUTSIDE: readonly OutsideNode[] = [
  { id: "s-page", kind: "https", title: "Tide tables", address: "https://example.org/a?b=c#d" },
  { id: "s-git", kind: "git", title: "Pier plans", address: "https://git.example/pier/plans.git" },
  {
    id: "s-ssh",
    kind: "ssh_fs",
    title: "Harbor logs",
    address: "sftp://harbor.example/srv/logs",
    by: "person",
  },
  { id: "s-local", kind: "local_fs", title: "Scans", address: "/srv/scans" },
  {
    id: "s-s3",
    kind: "s3",
    title: "Tide archive",
    address: "s3://tides/2026/",
    signIn: true,
  },
  {
    id: "s-sql",
    kind: "relational",
    title: "Berths",
    address: "postgresql://db.example/berths",
    by: "agent",
  },
  {
    id: "s-app",
    kind: "program",
    title: "Pilot's notes",
    address: "obsidian://open?vault=pilot&file=Low%20water",
  },
  { id: "s-pigeon", kind: "carrier_pigeon", title: "Loft", address: "loft/7" },
];
export const OUTSIDE_FOLDER = "s-outside";

/** What else `?river=sources` has in its folder: a node of all that a node stands for in a drive (D-109). */
export const INSIDE = {
  charts: "s-charts",
  soundings: "s-soundings",
  chart: "s-chart",
  settings: "s-settings",
  rule: "s-rule",
  tokens: "s-tokens",
  plans: "s-plans",
  idea: "s-idea",
  watch: "s-watch",
  stray: "s-stray",
} as const;

/**
 * `tgdrive` with a folder `Outside` that holds a node of each kind of {@link OUTSIDE} and one of each kind
 * of {@link INSIDE} (`?river=sources`).
 */
export function sourceRiver(): void {
  resetRiverFixture();
  add(OUTSIDE_FOLDER, "Outside", RIVER_IDS.root, { priority: 1 });
  for (const { id, kind, title, address, signIn } of OUTSIDE) {
    const { $locator } = outsideKeeper(kind, address);
    // As Rust shows it: that there is a sign-in, and never which.
    const named = signIn === undefined ? $locator : { ...$locator, credential_ref: true };
    file(OUTSIDE_FOLDER, id, title, undefined, { properties: { $locator: named } });
  }
  file(OUTSIDE_FOLDER, "s-note", "How to read them", "2026-12-20", { extension: "md" });
  const directory = (path: string) => ({ properties: { "okf:directory": path } });
  add(INSIDE.charts, "Charts", OUTSIDE_FOLDER, directory("charts"));
  add(INSIDE.soundings, "Soundings", INSIDE.charts, directory("charts/2026/soundings"));
  file(INSIDE.soundings, INSIDE.chart, "Chart of the pier", "2026-12-19", { extension: "pdf" });
  add(INSIDE.settings, "Settings", OUTSIDE_FOLDER, {
    module: "settings",
    ...directory("settings"),
  });
  file(INSIDE.settings, INSIDE.rule, "Tide alarms", "2026-12-18", { extension: "toml" });
  add(INSIDE.tokens, "Tokens", OUTSIDE_FOLDER, { module: "tokens", ...directory("tokens") });
  add(INSIDE.plans, "Plans", OUTSIDE_FOLDER);
  file(OUTSIDE_FOLDER, INSIDE.idea, "A second light", undefined, { alone: true });
  file(OUTSIDE_FOLDER, INSIDE.watch, "Night watch", undefined, { alone: true });
  growRiver.configure(INSIDE.watch, INSIDE.charts);
  growRiver.configure(INSIDE.watch, INSIDE.tokens);
  file(OUTSIDE_FOLDER, INSIDE.stray, "Lost chart", undefined, { extension: "pdf", strayed: true });
}

resetRiverFixture();

/** The kind of `node`'s `$locator`, where it stands for something outside keeper. */
function sourceOf(node: FixtureNode): string | undefined {
  const kind = (node.properties.$locator as { kind?: string } | undefined)?.kind;
  return kind === "internal" ? undefined : kind;
}

/** The folder of the drive a collection stands for, as `okf:directory` names it here: by its path. */
const directoryOf = (node: FixtureNode): string | undefined =>
  node.properties["okf:directory"] as string | undefined;

/** The nodes `id` configures. */
const configuredBy = (id: string): FixtureNode[] =>
  LINKS.filter(({ from, relation }) => relation === CONFIGURES && from === id)
    .flatMap(({ to }) => NODES.get(to) ?? [])
    .sort((a, b) => byText(a.title, b.title) || byText(a.id, b.id));

/** What `node` stands for in its drive (`river.rs` `stands_for`, D-109). */
function standsFor(node: FixtureNode): GraphStandsFor | undefined {
  if (sourceOf(node) !== undefined) return undefined;
  if (configuredBy(node.id).length > 0) return "setting";
  if (node.collection ? directoryOf(node) === undefined : node.alone) return "graph";
  if (node.module === "settings" || holder(node.id)?.module === "settings") return "setting";
  return node.collection ? "folder" : "file";
}

/** Where the file or folder of `node` is in its drive; absent where that is not known here. */
function placeOf(node: FixtureNode): { path?: string } {
  if (node.strayed) return {};
  const named = directoryOf(node);
  // As a drive names it, by its entry: then its titles are its path here.
  if (named !== undefined && !named.startsWith("files:")) return { path: named };
  const above = holder(node.id);
  if (above === undefined) return { path: "" };
  const { path } = placeOf(above);
  if (path === undefined) return {};
  const name =
    node.collection || node.extension === undefined
      ? node.title
      : `${node.title}.${node.extension}`;
  return { path: path === "" ? name : `${path}/${name}` };
}

/** `keeper:priority` read in bands (D-54): high ≤ 33, low ≥ 67, absent normal. */
function band(node: FixtureNode): GraphRiverPriority {
  const value = node.priority;
  if (value === undefined) return "normal";
  if (value <= 33) return "high";
  if (value >= 67) return "low";
  return "normal";
}

const RANK: Record<GraphRiverPriority, number> = { high: 2, normal: 1, low: 0 };

/** The `keeper:priority` a band writes (D-54). */
const WRITES: Record<GraphRiverPriority, number> = { high: 20, normal: 50, low: 80 };

/** Explicit or accepted-edit last-updated timestamp for `node` (D-126). */
const updatedOf = (node: FixtureNode): number | undefined =>
  SINCE.get(node.id)?.changed_ms ?? node.updatedMs;

function nodeVm(node: FixtureNode): GraphRiverNodeVm {
  const updated = updatedOf(node);
  return {
    id: node.id,
    title: node.title,
    kind: node.collection ? "Collection" : "Resource",
    link: `keeper://d/${driveOf(node.id)}/node/${node.id}`,
    priority: band(node),
    priority_number: node.priority ?? null,
    importance: null,
    module: node.module ?? null,
    tag: node.topic ?? null,
    date: node.date ?? null,
    ...(sourceOf(node) === undefined ? {} : { source: sourceOf(node) }),
    ...(standsFor(node) === undefined ? {} : { stands_for: standsFor(node) }),
    ...(updated === undefined ? {} : { updated_ms: updated }),
  };
}

/** `text`, one of `node`'s, as `level.rs` says it. */
function said(node: FixtureNode, text: string | undefined): GraphNodeTextVm | undefined {
  if (text === undefined || text.trim() === "") return undefined;
  const { model } = node;
  return {
    text,
    generated: model !== undefined,
    ...(model?.stale === null ? {} : { stale: model?.stale ?? false }),
    conversation: model?.conversation ?? false,
  };
}

function get(id: string): FixtureNode {
  const node = NODES.get(id);
  if (node === undefined) {
    throw {
      code: "NOT_FOUND",
      reason: "unknown_node",
      message: "This node is not in this drive.",
      retryable: false,
    };
  }
  return node;
}

/** `graph.view_node`'s and `graph.find`'s unknown node: worded as a domain out of reach. */
function unknownDomain(): never {
  throw {
    code: "NOT_FOUND",
    reason: "unknown_domain",
    message: "unknown_domain",
    retryable: false,
  };
}

function invalid(member: string, message: string): never {
  throw { code: "INVALID_ARGUMENT", reason: member, message, retryable: false };
}

type Compare = (a: FixtureNode, b: FixtureNode) => number;

/** By code point, as SQLite compares texts. */
const byText = (a: string, b: string): number => (a < b ? -1 : a > b ? 1 : 0);

/** Lower first, and what has no priority after what has one. */
const byNumber: Compare = (a, b) => (a.priority ?? 100) - (b.priority ?? 100);

/** Priority, then `compare`, then title, then id: `river.rs`' order. */
function ordered(nodes: FixtureNode[], compare: Compare) {
  return [...nodes].sort(
    (a, b) => byNumber(a, b) || compare(a, b) || byText(a.title, b.title) || byText(a.id, b.id),
  );
}

/** How `sort` compares two of `nodes`, which stand in the drive's order. */
function comparing(sort: string, nodes: readonly FixtureNode[]): Compare {
  const at = new Map(nodes.map((node, index) => [node.id, index]));
  if (sort === "updated") {
    return (a, b) => {
      const [x, y] = [updatedOf(a), updatedOf(b)];
      if (x === undefined || y === undefined) return x === y ? 0 : x === undefined ? 1 : -1;
      return x < y ? 1 : x > y ? -1 : 0;
    };
  }
  if (sort === "order") return (a, b) => (at.get(a.id) ?? 0) - (at.get(b.id) ?? 0);
  if (sort === "title") return () => 0;
  // Newest first, undated last.
  if (sort === "date") return (a, b) => byText(b.date ?? "", a.date ?? "");
  return (a, b) => {
    const [x, y] = [propertiesOf(a)[sort], propertiesOf(b)[sort]];
    if (x === undefined || y === undefined) return x === y ? 0 : x === undefined ? 1 : -1;
    return byText(String(x), String(y));
  };
}

/** Whether `node` carries `tag` or one below it (`river.rs` `lies_under`). */
const carries = (node: FixtureNode, tag: string) =>
  node.tags.some((one) => one === tag || one.startsWith(`${tag}/`));

/** What `node` contains, and what carries the tag of a topic (`river.rs` `held`). */
function heldBy(node: FixtureNode): FixtureNode[] {
  const { id, topic } = node;
  const own = node.members.map(get);
  if (topic === undefined) return own;
  const [domain, above] = [driveOf(id), PARENT.get(id)];
  const may = (one: FixtureNode) =>
    one.id !== id && one.id !== above && !own.includes(one) && driveOf(one.id) === domain;
  const tagged = [...NODES.values()].filter((one) => may(one) && carries(one, topic));
  // What only carries the tag has no place in the drive's own order: it comes after, by title.
  return [...own, ...tagged.sort((a, b) => byText(a.title, b.title) || byText(a.id, b.id))];
}

const VARIANT_OF = "keeper:variant_of";
const CONFIGURES = "keeper:configures";
/** The main file `id` is a variant of, while there is one. */
const mainOf = (id: string): string | undefined =>
  LINKS.find(({ from, to, relation }) => relation === VARIANT_OF && from === id && NODES.has(to))
    ?.to;
const variantsOf = (id: string): FixtureNode[] =>
  LINKS.filter(({ to, relation }) => relation === VARIANT_OF && to === id)
    .flatMap(({ from }) => NODES.get(from) ?? [])
    .sort((a, b) => byText(a.title, b.title));
/** `variants` of a row, absent without any. */
const varied = (id: string): { variants?: number } =>
  variantsOf(id).length === 0 ? {} : { variants: variantsOf(id).length };
/** The rows of `node`'s list: a variant stands under its main file there (`river.rs` `is_a_row`). */
function rowsIn(node: FixtureNode): FixtureNode[] {
  const held = heldBy(node);
  return held.filter((one) => {
    const main = mainOf(one.id);
    return main === undefined || !held.some(({ id }) => id === main);
  });
}

/** The module `node` lies in: the nearest collection above it that is one. */
function moduleOf(node: FixtureNode): GraphRiverNodeVm | null {
  const above = pathTo(node).slice(0, -1);
  const at = above.reverse().find((one) => one.module !== undefined);
  return at === undefined ? null : nodeVm(at);
}

/** The sort of `node`'s members where nobody chose (D-126). */
function unchosen(_node: FixtureNode): string {
  return "updated";
}

/** A collection's members in its own order: priority, then its view's sort. */
function membersOf(node: FixtureNode, asked?: string | null): FixtureNode[] {
  const members = rowsIn(node);
  return ordered(members, comparing(asked ?? node.view?.sort ?? unchosen(node), members));
}

/** The edges of any relation ending on `id`, sources ordered as `river.rs` reads them. */
function edgesTo(id: string): FixtureLink[] {
  const sources = new Map(LINKS.map((link) => [link.id, get(link.from)]));
  return LINKS.filter((link) => link.to === id).sort((a, b) => {
    const [x, y] = [sources.get(a.id), sources.get(b.id)];
    if (x === undefined || y === undefined) return 0;
    return byNumber(x, y) || byText(x.title, y.title);
  });
}

/** The documents' links among them. */
const linksTo = (id: string) => edgesTo(id).filter(({ relation }) => relation === undefined);

/** The collection holding `id`, if any. */
function holder(id: string): FixtureNode | undefined {
  const parent = PARENT.get(id);
  return parent === undefined ? undefined : NODES.get(parent);
}

function pathTo(node: FixtureNode): FixtureNode[] {
  const path: FixtureNode[] = [];
  for (let at: string | undefined = node.id; at !== undefined; at = PARENT.get(at)) {
    path.unshift(get(at));
  }
  return path;
}

/** Count a change, as a replica commit would: the next frame reads a new revision. */
export function bumpRiverRevision(): void {
  revision += 1;
}

/** The replica's revision, as every answer reads it. */
export function riverRevision(): string {
  return String(revision);
}

/** A stone's view as `river.rs`' `view_of` reads it: stored, else the layout's default. */
function viewOf(node: FixtureNode, layout: "journey" | "chart" = "journey"): GraphStoneViewVm {
  return {
    mode: node.view?.mode ?? (layout === "chart" ? "title" : "names"),
    rows: node.view?.rows ?? 2,
    sort: node.view?.sort ?? unchosen(node),
    sort_chosen: node.view?.sort !== undefined,
    stored: node.view !== undefined,
  };
}

const collectionsOf = (node: FixtureNode, asked?: string | null) =>
  membersOf(node, asked).filter((member) => member.collection);

/** One frame of the fixture drive, as `graph.river` answers it. */
export function riverFrame(input: GraphRiverInput): GraphRiverOutput {
  const layout = input.layout ?? "journey";
  const minPriority = input.min_priority ?? "normal";
  const threshold = RANK[minPriority];
  const budget = input.budget ?? 9;
  const page = input.page ?? 0;
  const root = rootOf(input.target);
  const domain = driveOf(root);
  for (const named of [input.selected, input.focus]) {
    if (named != null && NODES.has(named) && driveOf(named) !== domain) unknownDomain();
  }
  let selected = input.selected == null ? null : get(input.selected);
  let focus = get(input.focus ?? root);
  if (!focus.collection) {
    // A leaf is framed in its collection, selected (INV-13).
    selected ??= focus;
    focus = get(PARENT.get(focus.id) ?? root);
  }
  const path = pathTo(focus);
  const parentId = PARENT.get(focus.id);
  const parent = parentId === undefined || budget < 2 ? undefined : get(parentId);

  // The selected node's link sources by collection (`river.rs` `sources()`): only for a selected
  // node the frame draws — the current stone or one of its members.
  const sourceCollections: [FixtureNode, FixtureNode[]][] = [];
  if (selected !== null && (selected.id === focus.id || heldBy(focus).includes(selected))) {
    for (const link of linksTo(selected.id)) {
      const source = get(link.from);
      const at = holder(source.id);
      if (at === undefined) continue;
      const known = sourceCollections.find(([collection]) => collection.id === at.id);
      if (known === undefined) sourceCollections.push([at, [source]]);
      else if (!known[1].includes(source)) known[1].push(source);
    }
  }
  const parentSlot = parent === undefined ? 0 : 1;
  const reserved = Math.min(
    sourceCollections.filter(([c]) => c.id !== focus.id && c.id !== parent?.id).length,
    3,
    Math.max(budget - 1 - parentSlot, 0),
  );
  let room = budget - 1 - parentSlot - reserved;

  const shown = (node: FixtureNode) => RANK[band(node)] >= threshold;
  const stones: GraphRiverStoneVm[] = [];
  const banks: GraphRiverBankVm[] = [];
  const edges: GraphRiverEdgeVm[] = [];
  const unfold = new Set(layout === "chart" ? (input.unfold ?? []) : []);
  const rowNodes = new Map<string, FixtureNode[]>();

  const stoneOf = (node: FixtureNode, role: GraphRiverStoneVm["role"], bank: string | null) => {
    // As `river.rs`' `view_of`: the layout's default, the stored view, then the frame's override.
    const stored = viewOf(node, layout);
    const mode: GraphStoneMode = input.mode ?? stored.mode;
    const rows = input.rows_per_stone ?? stored.rows;
    const members = membersOf(node, input.sort);
    const collections = members.filter((member) => member.collection);
    const files = members.filter((member) => !member.collection);
    const listed = mode === "records" ? files : mode === "names" ? members : ([] as FixtureNode[]);
    rowNodes.set(node.id, listed.filter(shown).slice(0, rows));
    const below = members.filter((member) => !shown(member)).length;
    const stone: GraphRiverStoneVm = {
      node: nodeVm(node),
      role,
      bank,
      tagged: bank !== null && PARENT.get(node.id) !== bank,
      sentence: said(node, node.description),
      // A module is told by its members, whatever is stored on it.
      overview:
        role === "current" && node.module === undefined ? said(node, node.overview) : undefined,
      view: {
        ...stored,
        mode,
        rows,
        ...(input.sort == null ? {} : { sort: input.sort, sort_chosen: true }),
      },
      collections: collections.length,
      entries: files.length,
      rows: [],
      hidden_nodes: listed.length - Math.min(listed.length, rows),
      below_priority: below,
      hidden_edges: 0,
      unfolded: unfold.has(node.id),
    };
    stones.push(stone);
    return stone;
  };
  // What a topic only tags, no edge joins to it.
  const contains = (from: string, to: string) => {
    if (PARENT.get(to) !== from) return;
    edges.push({
      id: `e-${from}-${to}`,
      relation: "contains",
      from,
      to,
      from_stone: from,
      to_stone: to,
    });
  };

  stoneOf(focus, "current", null);
  if (parent !== undefined) {
    stoneOf(parent, "parent", null);
    contains(parent.id, focus.id);
  }

  const bankFor = (owner: FixtureNode, drawn: FixtureNode[], first: number): GraphRiverBankVm => {
    const all = collectionsOf(owner, input.sort);
    const below = all.filter((member) => !shown(member)).length;
    const drawnBelow = drawn.filter((member) => !shown(member)).length;
    return {
      owner: owner.id,
      stones: drawn.map((member) => member.id),
      total: all.length,
      first,
      hidden_nodes: all.length - drawn.length,
      below_priority: below - drawnBelow,
      hidden_edges: 0,
    };
  };

  if (layout === "journey") {
    const size = Math.min(input.page_size ?? 4, Math.max(room, 0));
    const reachable = collectionsOf(focus, input.sort).filter(shown);
    const drawn = reachable.slice(page * size, page * size + size);
    for (const child of drawn) {
      stoneOf(child, "child", focus.id);
      contains(focus.id, child.id);
    }
    banks.push(bankFor(focus, drawn, page * size));
  } else {
    // The children bank and each unfolded child's bank, filled round-robin within the room.
    const owners = [focus, ...collectionsOf(focus, input.sort).filter((c) => unfold.has(c.id))];
    const queues = owners.map((owner) => collectionsOf(owner, input.sort).filter(shown));
    const drawn: FixtureNode[][] = owners.map(() => []);
    let progressed = true;
    while (room > 0 && progressed) {
      progressed = false;
      for (let i = 0; i < queues.length && room > 0; i += 1) {
        // An unfolded owner's bank fills once its owner is drawn.
        if (i > 0 && !drawn[0].includes(owners[i])) continue;
        const next = queues[i].shift();
        if (next === undefined) continue;
        drawn[i].push(next);
        room -= 1;
        progressed = true;
      }
    }
    owners.forEach((owner, i) => {
      if (i > 0 && !drawn[0].includes(owner)) return;
      for (const child of drawn[i]) {
        stoneOf(child, "child", owner.id);
        contains(owner.id, child.id);
      }
      banks.push(bankFor(owner, drawn[i], 0));
    });
  }

  // The selected leaf stays a row of the current stone (INV-13).
  const current = stones[0];
  const currentRows = rowNodes.get(focus.id) ?? [];
  if (
    selected !== null &&
    !selected.collection &&
    heldBy(focus).includes(selected) &&
    !currentRows.includes(selected)
  ) {
    currentRows.splice(Math.max(current.view.rows - 1, 0));
    currentRows.push(selected);
    rowNodes.set(focus.id, currentRows);
  }

  // Source stones: a source in a drawn stone is a row of it; else its collection takes a source
  // stone while `reserved` lasts; else it is counted hidden.
  const maxRows = Math.min(input.rows_per_stone ?? 8, 8);
  let hiddenSources = 0;
  let drawnSources = 0;
  for (const [collection, sources] of sourceCollections) {
    const drawnStone = rowNodes.get(collection.id);
    if (drawnStone !== undefined) {
      for (const source of sources) {
        if (drawnStone.length >= maxRows) break;
        if (!drawnStone.includes(source)) drawnStone.push(source);
      }
    } else if (drawnSources < reserved) {
      drawnSources += 1;
      stoneOf(collection, "source", null);
      rowNodes.set(collection.id, sources.slice(0, maxRows));
    } else {
      hiddenSources += 1;
    }
  }

  // Which stone each drawn node is, or is a row of.
  const ownerOf = new Map<string, string>();
  for (const stone of stones) {
    for (const row of rowNodes.get(stone.node.id) ?? []) {
      if (!ownerOf.has(row.id)) ownerOf.set(row.id, stone.node.id);
    }
  }
  for (const stone of stones) ownerOf.set(stone.node.id, stone.node.id);
  for (const link of LINKS) {
    if (link.relation !== undefined) continue;
    const [from, to] = [ownerOf.get(link.from), ownerOf.get(link.to)];
    if (from === undefined || to === undefined) continue;
    edges.push({
      id: link.id,
      relation: LINKS_TO,
      from: link.from,
      to: link.to,
      from_stone: from,
      to_stone: to,
    });
  }
  for (const stone of stones) {
    const rows = rowNodes.get(stone.node.id) ?? [];
    stone.rows = rows.map((row) => ({
      node: nodeVm(row),
      module: moduleOf(row),
      incoming: linksTo(row.id).length,
      ...varied(row.id),
      selected: row.id === selected?.id,
    }));
  }

  return {
    ok: true,
    domain,
    revision: String(revision),
    layout,
    budget,
    page,
    min_priority: minPriority,
    path: path.map(nodeVm),
    focus: focus.id,
    parent: parent?.id ?? null,
    selected: selected === null ? null : nodeVm(selected),
    stones,
    banks,
    edges,
    hidden_nodes: banks.reduce((sum, bank) => sum + bank.hidden_nodes, 0) + hiddenSources,
    hidden_edges: 0,
    below_priority: banks.reduce((sum, bank) => sum + bank.below_priority, 0),
  };
}

/** The year's record that is the page of a recording. */
export const RECORDING_PAGE = "f-2026-8";

/**
 * The leaves the viewer opens (journey E02 S4): each 2026 record a drive file of one format — the
 * Markdown, HTML (with a script and an iframe the inert allowlist drops), PDF and TOML of the
 * matrix. Every other leaf has a Markdown body; a collection has no file.
 */
const LEAF_FORMATS: Record<string, { format: string; text: string | null }> = {
  "f-2026-0": {
    format: "markdown",
    text: "# Harbor walk\n\nAt first light, we followed the old seawall to the north pier.\n",
  },
  "f-2026-1": {
    format: "html",
    text: '<h1>Winter light</h1><p>The low sun.</p><script>fetch("https://x.example/")</script><iframe src="https://x.example/"></iframe>',
  },
  "f-2026-2": { format: "pdf", text: null },
  "f-2026-3": { format: "toml", text: '[jetty]\nrepairs = "11 Dec"\n' },
  // A recording's page: the session of `media-block-fixture.ts`.
  [RECORDING_PAGE]: {
    format: "markdown",
    text: `# Kelly sync\n\nWhat we agreed on.\n\n\`\`\`keeper-media\nsession = "${KELLY_SESSION}"\ntitle = "Kelly sync"\n\n# A comment is the person's, and keeper keeps it.\n[[marker]]\nname = "The price we agreed"\nat = "00:00:15"\n\`\`\`\n\nFollow-ups: send the quote.\n`,
  },
};

/** The drive entry id of leaf `id`: the fixture's locator. */
export const leafEntryId = (id: string) => `e-${id}`;

/**
 * A leaf's locator as `graph.view_node` answers it (journey E02 S4): its drive entry and its format
 * (`LEAF_FORMATS`, else its `$locator`'s, else Markdown). A folder of the drive says its place alone; `null`
 * for a collection that is none and has no `$locator`, and for what is in the graph alone.
 */
function locatorOf(
  node: FixtureNode,
  stored: Record<string, string> | undefined,
): GraphLocatorVm | null {
  if (node.alone) return null;
  if (node.collection) {
    const folder = {
      kind: "internal",
      management: null,
      locator: null,
      entry_id: null,
      format: null,
      ...placeOf(node),
    };
    return stored === undefined
      ? directoryOf(node) === undefined
        ? null
        : folder
      : {
          kind: stored.kind ?? null,
          locator: stored.locator ?? null,
          format: stored.format ?? null,
          management: stored.management ?? null,
          entry_id: null,
        };
  }
  if (sourceOf(node) !== undefined) {
    return {
      kind: stored?.kind ?? null,
      management: stored?.management ?? null,
      locator: stored?.locator ?? null,
      entry_id: null,
      format: null,
      written_by: OUTSIDE.find(({ id }) => id === node.id)?.by ?? "me",
      ...(stored?.credential_ref === undefined ? {} : { needs_sign_in: true }),
    };
  }
  const entry = leafEntryId(node.id);
  return {
    kind: stored?.kind ?? "internal",
    management: stored?.management ?? "drive",
    locator: stored?.locator ?? `files:${driveOf(node.id)}/${entry}`,
    entry_id: entry,
    ...placeOf(node),
    format: LEAF_FORMATS[node.id]?.format ?? stored?.format ?? "markdown",
  };
}

// ── graph.view_node ──────────────────────────────────────────────────────────────────────────

/** A node's properties as its row holds them: `keeper:` names and `okf:extra` folded back in. */
function propertiesOf(node: FixtureNode): Record<string, unknown> {
  const out: Record<string, unknown> = {};
  if (node.priority !== undefined) out["keeper:priority"] = node.priority;
  if (node.module !== undefined) out["keeper:module"] = node.module;
  if (node.topic !== undefined) out["keeper:tag"] = node.topic;
  const extra: Record<string, unknown> = {};
  if (node.date !== undefined) extra.date = node.date;
  if (node.view !== undefined) extra.keeper = { view: { ...node.view } };
  if (Object.keys(extra).length > 0) out["okf:extra"] = extra;
  return { ...out, ...node.properties };
}

/** The other way: a property map written back onto `node`. */
function writeProperties(node: FixtureNode, properties: Record<string, unknown>): void {
  const {
    "keeper:priority": priority,
    "keeper:module": module,
    "keeper:tag": topic,
    "okf:extra": extra,
    ...rest
  } = properties;
  node.priority = typeof priority === "number" ? priority : undefined;
  node.module = typeof module === "string" ? module : undefined;
  node.topic = typeof topic === "string" ? topic : undefined;
  const object =
    typeof extra === "object" && extra !== null ? (extra as Record<string, unknown>) : {};
  node.date = typeof object.date === "string" ? object.date : undefined;
  const keeper = object.keeper as { view?: FixtureView } | undefined;
  node.view = keeper?.view === undefined ? undefined : { ...keeper.view };
  node.properties = rest;
}

function kindOf(value: unknown): GraphValueKind {
  if (typeof value === "string") return "text";
  if (typeof value === "number") return "number";
  if (typeof value === "boolean") return "boolean";
  return "structured";
}

/** `river.rs`' `lock` and `ui.rs`' `kept_key` / `property_vm`, for the keys this drive holds. */
function inspectorProperty(
  key: string,
  value: unknown,
  pending: string | null,
): GraphInspectorPropertyVm {
  const kind = kindOf(value);
  const lock: GraphLock =
    key === "$locator" || key === "okf:directory"
      ? "source"
      : key.startsWith("$")
        ? "server"
        : "none";
  const kept =
    key === "$locator"
      ? (value as { kind?: string }).kind === "internal"
        ? "Names the file this node stands for."
        : "Names what this node stands for outside keeper."
      : key === "okf:directory"
        ? "Names the folder this collection stands for."
        : key.startsWith("$")
          ? "Kept by keeper."
          : null;
  const structured = kind === "structured";
  return {
    key,
    value,
    display: kind === "text" ? String(value) : JSON.stringify(value),
    kind,
    lock,
    reason: kept ?? (structured ? "A structured value: it can be removed here, not edited." : null),
    editable: kept === null && !structured,
    pending,
  };
}

const HOUR = 3_600_000;
const daysAgo = (days: number) => BEGAN - days * 24 * HOUR;
const HANDS: readonly GraphWriter[] = ["me", "person", "agent", "tool"];

/**
 * When `node` was made and last changed, as `times.rs` reads it: what waits here moves nothing. Whose
 * a file's or folder's own change was is not on a device, only whose a change of its node was.
 */
function timesOf(node: FixtureNode): GraphNodeTimesVm {
  const said = node.properties["keeper:created_at"];
  const moment = typeof said === "string" ? Date.parse(said) : Number.NaN;
  // The date the document says wins, and nobody is said to have made it then.
  const word = Number.isNaN(moment) ? {} : { created_ms: moment, created_by: undefined };
  // Jetty repairs: the row of its file is not on this device.
  if (node.id === "f-2026-3") return word;
  const graphAlone = node.collection && !("okf:directory" in node.properties);
  // Every other node: some days of its own.
  const own = [...node.id].reduce((sum, letter) => sum + letter.charCodeAt(0), 0);
  const today = Math.max(BEGAN - 2 * HOUR, new Date(BEGAN).setHours(0, 0, 0, 0));
  const known: Record<string, GraphNodeTimesVm> = {
    [RIVER_IDS.harborWalk]: { created_ms: daysAgo(12), changed_ms: today, changed_by: "me" },
    [RIVER_IDS.winterLight]: { created_ms: daysAgo(30), changed_by: "agent" },
    // Pilot station.
    "f-2026-2": { created_ms: daysAgo(100), changed_by: "tool" },
    [RIVER_IDS.y2026]: { created_ms: daysAgo(400), created_by: "me", changed_by: "person" },
  };
  return {
    created_ms: daysAgo(40 + (own % 400)),
    changed_ms: daysAgo(1 + (own % 30)),
    ...(graphAlone ? { created_by: HANDS[own % 4], changed_by: HANDS[(own + 1) % 4] } : {}),
    ...known[node.id],
    ...SINCE.get(node.id),
    ...word,
  };
}

/** The inspector's model of `input.node`, as `graph.view_node` answers it. */
export function viewNode(input: ViewNode): GraphViewNodeOutput {
  const node = NODES.get(input.node);
  if (node === undefined || driveOf(node.id) !== input.target.domain) unknownDomain();
  const accepted = propertiesOf(node);
  const waiting = PENDING.get(node.id);
  const properties = Object.entries(accepted).map(([key, value]) =>
    inspectorProperty(
      key,
      value,
      waiting?.remove.has(key) ? "removing" : waiting?.set.has(key) ? "setting" : null,
    ),
  );
  // A property the queue sets that the row does not hold yet: shown with its pending value.
  for (const [key, value] of waiting?.set ?? []) {
    if (!(key in accepted)) properties.push(inspectorProperty(key, value, "setting"));
  }
  const tags = [...node.tags];
  for (const tag of waiting?.tagsAdd ?? []) if (!tags.includes(tag)) tags.push(tag);
  const locator = accepted.$locator as Record<string, string> | undefined;
  const incoming: GraphRiverLinkVm[] = edgesTo(node.id).map((link) => {
    const source = get(link.from);
    const at = holder(source.id);
    return {
      edge_id: link.id,
      relation: link.relation ?? LINKS_TO,
      source: nodeVm(source),
      collection: at === undefined ? null : nodeVm(at),
    };
  });
  const parent = holder(node.id);
  return {
    ok: true,
    domain: input.target.domain,
    revision: String(revision),
    node: nodeVm(node),
    description: node.description ?? null,
    sentence: said(node, node.description),
    lifecycle: "active",
    node_revision: `r${revision}`,
    times: timesOf(node),
    parent: parent === undefined ? null : nodeVm(parent),
    parent_lock:
      ("$locator" in accepted && sourceOf(node) === undefined) || "okf:directory" in accepted
        ? "Set by the drive's path."
        : null,
    tags,
    ...(waiting !== undefined && waiting.tagsRemove.size > 0
      ? { tags_removing: tags.filter((tag) => waiting.tagsRemove.has(tag)) }
      : {}),
    properties,
    locator: locatorOf(node, locator),
    incoming,
    incoming_total: incoming.length,
    ...(variantsOf(node.id).length === 0 ? {} : { variants: variantsOf(node.id).map(nodeVm) }),
    ...(mainOf(node.id) === undefined ? {} : { variant_of: nodeVm(get(mainOf(node.id) ?? "")) }),
    ...(configuredBy(node.id).length === 0
      ? {}
      : { configures: configuredBy(node.id).map(nodeVm) }),
    can_vary: locatorOf(node, locator)?.entry_id != null,
    view: node.collection ? viewOf(node) : null,
    editable: true,
    read_only_reason: null,
    queue_sentence: null,
  };
}

// ── graph.find ───────────────────────────────────────────────────────────────────────────────

/** Every node under `node`, each once. */
function descendants(node: FixtureNode): FixtureNode[] {
  const out = new Set<FixtureNode>();
  const take = (at: FixtureNode) => {
    for (const member of heldBy(at)) {
      if (out.has(member) || member === node) continue;
      out.add(member);
      take(member);
    }
  };
  take(node);
  return [...out];
}

/** Whether `node` holds `text` in its title, description or a text property (ASCII folded). */
function matches(node: FixtureNode, text: string): boolean {
  const needle = text.toLowerCase();
  const haystack = [
    node.title,
    node.description ?? "",
    ...Object.values(node.properties).filter((v): v is string => typeof v === "string"),
  ];
  return haystack.some((value) => value.toLowerCase().includes(needle));
}

/** One page of `graph.find` over the fixture drive. */
export function findNodes(input: GraphFindInput): GraphFindOutput {
  // `find.rs` `parse`, through the rules the search panel checks too (`find-rules.ts`).
  const text = input.text == null ? null : input.text.trim();
  if (text !== null && (text.length < 1 || characters(text) > MAX_TEXT)) {
    invalid("/text", `1 to ${MAX_TEXT} characters`);
  }
  for (const [pointer, list] of [
    ["/tags", input.tags],
    ["/excluded_tags", input.excluded_tags],
    ["/priorities", input.priorities],
    ["/incoming", input.incoming],
    ["/outgoing", input.outgoing],
    ["/properties", input.properties],
  ] as const) {
    if ((list?.length ?? 0) > MAX_FILTERS) invalid(pointer, `at most ${MAX_FILTERS}`);
  }
  const tags = (input.tags ?? []).map((tag) => normaliseTag(tag) ?? invalid("/tags", "not a tag"));
  const excludedTags = (input.excluded_tags ?? []).map(
    (tag) => normaliseTag(tag) ?? invalid("/excluded_tags", "not a tag"),
  );
  const properties = (input.properties ?? []).map((pair) => {
    const parsed = parsePropertyFilter(pair);
    return parsed.ok ? parsed : invalid("/properties", "key=value");
  });
  let scope: FixtureNode | null = null;
  if (input.collection != null) {
    const node = NODES.get(input.collection);
    if (node === undefined || !node.collection) unknownDomain();
    if (driveOf(node.id) !== input.target.domain) unknownDomain();
    scope = node;
  }
  const hasFilters =
    input.kind != null ||
    tags.length > 0 ||
    excludedTags.length > 0 ||
    (input.priorities?.length ?? 0) > 0 ||
    (input.incoming?.length ?? 0) > 0 ||
    (input.outgoing?.length ?? 0) > 0 ||
    properties.length > 0;
  if (text === null && scope === null && !hasFilters) {
    invalid("/text", "Search for words, or list a collection.");
  }
  const direct = scope !== null && (input.direct ?? text === null);
  const limit = Math.min(Math.max(input.limit ?? 100, 1), 100);
  const offset = input.after == null ? 0 : Number(input.after);
  if (!Number.isInteger(offset) || offset < 0) invalid("/after", "Not a page of this search.");

  const pool = direct
    ? scope === null
      ? []
      : text === null && !hasFilters
        ? rowsIn(scope)
        : heldBy(scope)
    : scope !== null
      ? descendants(scope)
      : [...NODES.values()].filter(
          (node) => node.id !== rootOf(input.target) && driveOf(node.id) === input.target.domain,
        );
  const hits = pool.filter((node) => {
    if (text !== null && !matches(node, text)) return false;
    if (input.kind != null && nodeVm(node).kind !== input.kind) return false;
    if (tags.some((tag) => !carries(node, tag))) return false;
    if (excludedTags.some((tag) => carries(node, tag))) return false;
    if ((input.priorities ?? []).length > 0 && !input.priorities?.includes(band(node))) {
      return false;
    }
    for (const relation of input.incoming ?? []) {
      if (relation !== LINKS_TO || linksTo(node.id).length === 0) return false;
    }
    for (const relation of input.outgoing ?? []) {
      if (relation !== LINKS_TO || !LINKS.some((link) => link.from === node.id)) return false;
    }
    for (const { key, value } of properties) {
      const held = new Map(Object.entries(propertiesOf(node))).get(key);
      if (held === undefined || String(held) !== value) return false;
    }
    return true;
  });
  const unasked =
    scope !== null && direct && text === null ? (scope.view?.sort ?? unchosen(scope)) : "updated";
  const sorted = ordered(hits, comparing(input.sort ?? unasked, pool));
  /** A topic's list says more of each. */
  const listed = direct && scope?.topic !== undefined;
  const page = sorted.slice(offset, offset + limit);
  const groups: GraphFindGroupVm[] = [];
  for (const hit of page) {
    const at = direct ? (scope ?? undefined) : holder(hit.id);
    let group = groups.find((g) => (g.collection?.id ?? null) === (at?.id ?? null));
    if (group === undefined) {
      group = {
        collection: at === undefined ? null : nodeVm(at),
        path: at === undefined ? [] : pathTo(at).map(nodeVm),
        hits: [],
      };
      groups.push(group);
    }
    const format = LEAF_FORMATS[hit.id]?.format;
    group.hits.push({
      node: nodeVm(hit),
      module: listed ? moduleOf(hit) : null,
      tagged: listed && PARENT.get(hit.id) !== scope?.id,
      incoming: linksTo(hit.id).length,
      ...varied(hit.id),
      file_extension: hit.collection
        ? null
        : (hit.extension ?? (format === "markdown" ? "md" : (format ?? null))),
    });
  }
  return {
    ok: true,
    domain: input.target.domain,
    revision: String(revision),
    groups,
    count: sorted.length,
    next: offset + limit < sorted.length ? String(offset + limit) : null,
  };
}

// ── graph.edit ───────────────────────────────────────────────────────────────────────────────

/** Which door a `graph.edit` came through: the person's own, or one that only proposes. */
export type RiverDoor = "local" | "web";

/** What the server makes of a proposal from a proposing door (`module.rs` `outcome()`). */
export type RiverProposal =
  | "proposed"
  | "accepted"
  | "pending_visibility"
  | "rejected"
  | "conflict"
  | "unread"
  /** A send that failed (`Pending { cause }`). */
  | "unsent"
  /** A terminal refusal worded `pending` (`TechnicalRefusal`: its `state` and `code`). */
  | "refused"
  /** The domain fenced as the answer came. */
  | "fenced";

function pendingOf(id: string): Pending {
  let waiting = PENDING.get(id);
  if (waiting === undefined) {
    waiting = { set: new Map(), remove: new Set(), tagsAdd: new Set(), tagsRemove: new Set() };
    PENDING.set(id, waiting);
  }
  return waiting;
}

/** The node `edit` names, if it names one. */
function editedNode(edit: GraphEditVm): string | null {
  return "node_id" in edit ? edit.node_id : edit.kind === "add_topic" ? edit.parent : null;
}

/** The topics of the drive `node` is in, those waiting too: the tag of each, with its title. */
function topicsBeside(node: FixtureNode): Map<string, string> {
  const domain = driveOf(node.id);
  const made = [...MADE.values()].filter(({ parent }) => driveOf(parent) === domain);
  return new Map([
    ...[...NODES.values()]
      .filter((one) => driveOf(one.id) === domain && !GONE.has(one.id))
      .map((one) => [one.topic ?? "", one.title] as const),
    ...made.map(({ extra, title }) => [extra.topic ?? "", title] as const),
  ]);
}

/**
 * Why no node may have `address`: the rules of `source_edits.rs`, as far as these drives need them; `programs`
 * says that the drive takes the address of a place in a program.
 */
function refusedAddress(address: string, programs: boolean): string | null {
  if (programScheme(address) !== null) {
    if (!programs) return "This drive takes web addresses alone.";
    if (openingOf("program", address).how === "program") return null;
  }
  if (/\s/.test(address)) {
    return "keeper cannot keep this address as it is written. A space, and any sign an address may not have, is written encoded: a space is %20.";
  }
  if (!/^https:\/\//i.test(address)) {
    return "Only a web address that begins with https:// can be added.";
  }
  if (/^https:\/\/[^/?#]*@/i.test(address)) {
    return "This address holds a sign-in before its @. Take it out: whoever has this drive could read it.";
  }
  const secret = /[?#&](access_token|token|password|secret)=/i.exec(address)?.[1];
  return secret === undefined
    ? null
    : `This address holds a sign-in in “${secret}”. Take it out: whoever has this drive could read it.`;
}

/** The node `place` holds that has `address`, one waiting there too. */
function standingAt(place: FixtureNode, address: string): string | undefined {
  const named = (properties: Record<string, unknown> | undefined) =>
    (properties?.$locator as { locator?: string } | undefined)?.locator === address;
  const waits = [...MADE].find(([, one]) => one.parent === place.id && named(one.extra.properties));
  return (
    waits?.[0] ??
    place.members.find((id) => !GONE.has(id) && named(NODES.get(id)?.properties ?? undefined))
  );
}

/** `graph.propose`'s document (`module.rs` `applied()`), with the outcome the server gave. */
function proposedAs(proposal: RiverProposal, request: string) {
  const outcomes: Record<RiverProposal, Record<string, unknown>> = {
    proposed: { outcome: "proposed", detail: {}, code: null },
    accepted: { outcome: "accepted", detail: {}, code: null },
    pending_visibility: { outcome: "pending_visibility", commit_seq: 7, code: null },
    rejected: { outcome: "rejected", reason: "invalid_change", detail: {}, code: "rejected" },
    conflict: { outcome: "conflict", detail: {}, code: "revision_conflict" },
    unread: { ok: false, error: "pending", detail: "keeper could not read the server's answer." },
    unsent: { outcome: "pending", cause: "graph_unavailable", code: null },
    refused: {
      outcome: "pending",
      state: 'TechnicalRefusal { code: "change_limit" }',
      code: "change_limit",
    },
    fenced: { outcome: "pending", cause: "refused", code: null },
  };
  return {
    ok: true,
    request_id: request,
    descriptor: "graph.change",
    outcome: outcomes[proposal],
    fenced: proposal === "fenced" ? true : null,
  };
}

// ── graph.export ─────────────────────────────────────────────────────────────────────────────

/** How many answers of an export say how far it is before the one that ends it. */
const EXPORT_STEPS = 2;

/** Let `place` hold `count` private pages and files. */
export const holdPrivate = (place: string, count: number) => void PRIVATE.set(place, count);

/**
 * `graph.export`, by the rules of `export.rs`: a folder called `full` is not empty, one called `stops`
 * fails half way, and any other gets its bundle after a while. What is private goes along only when asked for.
 */
export function exportPlace(input: GraphExportInput): GraphExportOutput {
  const { collection, folder, run } = input;
  const at = NODES.get(collection);
  const held = PRIVATE.get(collection) ?? 0;
  const none = {
    ok: false,
    folder,
    pages: 0,
    assets: 0,
    of: 0,
    private: 0,
    private_left: 0,
    ties_left: 0,
  };
  if (folder.endsWith("/full")) {
    return {
      ...none,
      sentence: "The folder is not empty: it holds “notes.txt”. Choose an empty one.",
      left_out: [],
    };
  }
  const step = Number(run ?? 0);
  if (input.look) {
    if (step === 0) {
      return { ...none, run: "1", sentence: "Looking at what is there…", left_out: [] };
    }
    const sentence =
      held === 0
        ? "Nothing here is private."
        : `${held} of the pages and files here ${held === 1 ? "is" : "are"} private.`;
    return { ...none, looked: true, sentence, private_left: held, left_out: [] };
  }
  const of = input.private ? 12 + held : 12;
  if (step < EXPORT_STEPS) {
    const pages = step * 4;
    const sentence = step === 0 ? "Looking at what is there…" : `${pages} of ${of} written`;
    return { ...none, run: String(step + 1), sentence, pages, of, left_out: [] };
  }
  const left_out = [
    { name: "photos/harbor.jpg", why: "Its file could not be had: the server is not reached." },
    { name: "Old tide table", why: "Its file was deleted from the drive." },
  ];
  if (folder.endsWith("/stops")) {
    return {
      ...none,
      sentence:
        "The export stopped: “photos/pier.jpg” could not be written (no space left on device). 8 pages and 0 files stand in the folder, whole, without the listing that makes a bundle of them. Empty the folder before you export into it again.",
      pages: 8,
      of,
      left_out,
    };
  }
  const ones = input.private
    ? ` ${held} of them ${held === 1 ? "is" : "are"} private.`
    : ` ${held} private ${held === 1 ? "one was" : "ones were"} left out.`;
  return {
    ...none,
    ok: true,
    sentence: `${of - 2} pages and 2 files are in the bundle.${held === 0 ? "" : ones} 3 relations to something outside it were not written.${at === undefined ? " (unknown place)" : ""}`,
    pages: of - 2,
    assets: 2,
    of,
    private: input.private ? held : 0,
    private_left: input.private ? 0 : held,
    ties_left: 3,
    left_out,
  };
}

// ── graph.rules, graph.set_rules ─────────────────────────────────────────────────────────────

/** The most characters of a place's rules (`MAX_RULES_CHARS`). */
export const MOST_RULES = 8000;

/** Lay an `AGENTS.md` that says `text` into the folder of `place`. */
export const layAgents = (place: string, text: string) => void AGENTS.set(place, text);

/** `graph.rules`: what `node`'s say, and the file whose text may be copied. */
export function rulesOf({ node, copy }: GraphRulesInput): GraphRulesOutput {
  const at = NODES.get(node);
  const [text, file] = [RULES.get(node), AGENTS.get(node)];
  return {
    ok: true,
    others: [],
    most: MOST_RULES,
    ...(text === undefined
      ? {}
      : { written: { id: `g-${node}`, title: `Rules of ${at?.title}`, text, waiting: false } }),
    ...(file === undefined
      ? {}
      : {
          file: {
            entry_id: `e-${node}-agents`,
            name: "AGENTS.md",
            ...(copy === true ? { text: file } : {}),
          },
        }),
    ...(at?.collection === true
      ? {}
      : { why: "Rules are written on a place: a folder, a topic or a module." }),
  };
}

/** `graph.set_rules`, by the rules of `rules.rs`: kept at once, or proposed by a door that proposes. */
export function setRules(
  { node, rules, before }: GraphSetRulesInput,
  door: RiverDoor = "local",
  proposal: RiverProposal = "proposed",
): unknown {
  const refused = (sentence: string) => ({ ok: false, kept: false, sentence, request_id: null });
  const long = [...rules].length;
  if (long > MOST_RULES) {
    return refused(
      `These rules have ${long} characters, and ${MOST_RULES} is the most a place can have. Nothing was saved.`,
    );
  }
  const stands = RULES.get(node) ?? "";
  if (before != null && before !== stands) {
    return refused(
      "These rules were changed elsewhere since you opened them, so yours are not saved. Copy what you typed, and open the rules again.",
    );
  }
  requests += 1;
  const request = `req-${requests}`;
  if (door === "web") return proposedAs(proposal, request);
  if (rules.trim() === "") RULES.delete(node);
  else RULES.set(node, rules);
  return { ok: true, kept: true, request_id: request, sentence: "Saved.", created_node: null };
}

/**
 * `graph.edit`: from the person's door, kept in this device's queue (`{ok, kept, sentence}`) and
 * shown as pending until {@link acceptRiverEdits}; from a proposing door, `graph.propose`'s answer
 * (`{ok, request_id, outcome}`, no `kept`) and nothing queued. A refused edit is `ok: false` with
 * the sentence the graph module words.
 */
export function editNode(
  input: GraphEditInput,
  door: RiverDoor = "local",
  proposal: RiverProposal = "proposed",
  /** The drive takes the address of a place in a program (D-93). */
  programs = false,
): unknown {
  const { edit } = input;
  const refused = (sentence: string) => ({ ok: false, kept: false, sentence, request_id: null });
  const takenBack = {
    ok: true,
    kept: false,
    request_id: null,
    sentence: "Taken back before it was sent.",
    created_node: null,
  };
  const id = editedNode(edit);
  if (edit.kind === "archive_node" && id !== null && MADE.delete(id)) return takenBack;
  const node = id === null ? undefined : NODES.get(id);
  if (node === undefined) return refused("This node is not in this drive.");
  const accepted = propertiesOf(node);
  let change: (waiting: Pending) => void;
  let created: string | null = null;
  switch (edit.kind) {
    case "connect": {
      const page = edit.target.kind === "new" ? edit.target : null;
      const address = page?.address?.trim();
      if (page === null || address === undefined) {
        return refused("This fixture does not plan that edit.");
      }
      const why = refusedAddress(address, programs);
      if (why !== null) return refused(why);
      const stands = standingAt(node, address);
      if (stands !== undefined) {
        const sentence = "This address stands here already.";
        // `graph.propose` answers so too: there is nothing to propose.
        const answer = { ok: true, kept: false, sentence, created_node: stands };
        return door === "web" ? answer : { ...answer, request_id: null };
      }
      created = `n-made-${requests + 1}`;
      const made = [
        created,
        {
          title: page.title.trim(),
          parent: node.id,
          extra: {
            collection: false,
            properties: outsideKeeper(
              programScheme(address) === null ? "https" : "program",
              address,
            ),
          },
        },
      ] as const;
      change = () => void MADE.set(...made);
      break;
    }
    // The rules of `topic_edits.rs`, as far as these drives need them.
    case "add_topic": {
      const above = node.topic;
      if (above === undefined && node.module !== "wiki") {
        return refused("A topic is made in the wiki or in another topic.");
      }
      const tag = normaliseTag(edit.tag ?? [above, edit.title].filter(Boolean).join("/"));
      if (tag === null) return refused("Not a tag: it needs a letter or a digit.");
      if (tag.split("/").length > 2) {
        return refused(
          "A topic has at most two levels. A third one is a plain tag: write it on the page itself.",
        );
      }
      const has = topicsBeside(node).get(tag);
      if (has !== undefined) return refused(`“${has}” has the tag “${tag}” already.`);
      created = `n-made-${requests + 1}`;
      const made = [
        created,
        {
          title: edit.title.trim(),
          parent: node.id,
          extra: {
            topic: tag,
            priority: edit.priority ?? undefined,
            description: edit.description?.trim(),
          },
        },
      ] as const;
      change = () => void MADE.set(...made);
      break;
    }
    case "move_topic": {
      const waiting = PENDING.get(node.id);
      const tags = [
        ...node.tags.filter((tag) => !waiting?.tagsRemove.has(tag)),
        ...(waiting?.tagsAdd ?? []),
      ];
      if (!tags.includes(edit.from)) return refused(`It has no tag “${edit.from}”.`);
      if (tags.includes(edit.to)) return refused(`It has the tag “${edit.to}” already.`);
      const under = (topic: string) => edit.to === topic || edit.to.startsWith(`${topic}/`);
      if (![...topicsBeside(node).keys()].some((topic) => topic !== "" && under(topic))) {
        return refused(`No topic of this drive has the tag “${edit.to}”.`);
      }
      change = (w) => {
        if (!w.tagsAdd.delete(edit.from)) w.tagsRemove.add(edit.from);
        if (!w.tagsRemove.delete(edit.to)) w.tagsAdd.add(edit.to);
      };
      if (waiting?.tagsAdd.has(edit.from) && waiting.tagsRemove.has(edit.to)) {
        change(waiting);
        return takenBack;
      }
      break;
    }
    case "archive_node":
      change = () => void GONE.add(node.id);
      break;
    case "set_priority":
      if (node.priority !== undefined && band(node) === edit.priority) {
        return refused("It already has that priority.");
      }
      change = (w) => {
        w.remove.delete("keeper:priority");
        w.set.set("keeper:priority", WRITES[edit.priority]);
      };
      break;
    case "set_property": {
      if (edit.key.startsWith("$") || edit.key === "okf:directory") {
        return refused("Names the file this node stands for.");
      }
      const value =
        edit.value.kind === "number"
          ? Number(edit.value.value)
          : edit.value.kind === "boolean"
            ? edit.value.value
            : edit.value.value;
      if (typeof value === "number" && Number.isNaN(value)) return refused("Not a number.");
      change = (w) => {
        w.remove.delete(edit.key);
        w.set.set(edit.key, value);
      };
      break;
    }
    case "remove_property":
      if (!(edit.key in accepted)) return refused("This node has no such property.");
      change = (w) => {
        w.set.delete(edit.key);
        w.remove.add(edit.key);
      };
      break;
    case "add_tag":
      change = (w) => {
        w.tagsRemove.delete(edit.tag);
        w.tagsAdd.add(edit.tag);
      };
      break;
    case "remove_tag":
      change = (w) => {
        w.tagsAdd.delete(edit.tag);
        w.tagsRemove.add(edit.tag);
      };
      break;
    case "set_view": {
      if (!node.collection) return refused("Only a collection has a view.");
      if (edit.rows != null && (edit.rows < 1 || edit.rows > 8)) {
        return refused("A stone shows 1 to 8 rows.");
      }
      const extra = { ...((accepted["okf:extra"] as Record<string, unknown> | undefined) ?? {}) };
      const keeper = { ...((extra.keeper as Record<string, unknown> | undefined) ?? {}) };
      const view = { ...((keeper.view as FixtureView | undefined) ?? {}) };
      if (edit.mode != null) view.mode = edit.mode;
      if (edit.rows != null) view.rows = edit.rows;
      if (edit.sort != null) view.sort = edit.sort;
      change = (w) => {
        w.set.set("okf:extra", { ...extra, keeper: { ...keeper, view } });
      };
      break;
    }
    default:
      return refused("This fixture does not plan that edit.");
  }
  requests += 1;
  const request = `req-${requests}`;
  if (door === "web") return proposedAs(proposal, request);
  change(pendingOf(node.id));
  return {
    ok: true,
    kept: true,
    request_id: request,
    sentence: "Saved on this device.",
    created_node: created,
  };
}

/**
 * The server accepts every edit waiting in the queue: each is written onto its node's row and the
 * revision moves, as a replica commit would. Answers the nodes it changed.
 */
export function acceptRiverEdits(): string[] {
  const changed: string[] = [];
  for (const [id, waiting] of PENDING) {
    const node = NODES.get(id);
    if (node === undefined) continue;
    const properties = propertiesOf(node);
    for (const key of waiting.remove) delete properties[key];
    for (const [key, value] of waiting.set) properties[key] = value;
    writeProperties(node, properties);
    node.tags = [
      ...node.tags.filter((tag) => !waiting.tagsRemove.has(tag)),
      ...[...waiting.tagsAdd].filter((tag) => !node.tags.includes(tag)),
    ];
    // A tag is a row of its own, and no change of the node.
    if (waiting.set.size > 0 || waiting.remove.size > 0) {
      SINCE.set(id, { ...SINCE.get(id), changed_ms: Date.now(), changed_by: "me" });
    }
    changed.push(id);
  }
  PENDING = new Map();
  for (const [id, { title, parent, extra }] of MADE) {
    const now = Date.now();
    SINCE.set(id, { created_ms: now, created_by: "me", changed_ms: now, changed_by: "me" });
    changed.push(add(id, title, parent, extra));
  }
  MADE = new Map();
  for (const id of GONE) {
    const holds = NODES.get(PARENT.get(id) ?? "");
    if (holds !== undefined) holds.members = holds.members.filter((member) => member !== id);
    NODES.delete(id);
  }
  GONE = new Set();
  if (changed.length > 0) bumpRiverRevision();
  return changed;
}

/** Whether any edit waits in the queue. */
export function riverEditsWaiting(): boolean {
  return PENDING.size > 0;
}

/** The text of the fixture file with entry id `entryId`, as `files_readonly_text` answers it. */
export function riverLeafText(entryId: string): string | null {
  const id = entryId.replace(/^e-/, "");
  const node = NODES.get(id);
  if (node === undefined || node.collection) return null;
  const leaf = LEAF_FORMATS[id];
  if (leaf !== undefined) return leaf.text;
  return `# ${node.title}\n\nA note of ${node.date ?? "this year"}.\n`;
}

/** `graph.view_node` over the fixture drive, under the name the leaf viewer's tests use. */
export const riverViewNode = viewNode;
