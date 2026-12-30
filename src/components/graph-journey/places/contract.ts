/**
 * Places: what a feature of keeper is on the river map (epic-journey-places, JP/AD-1).
 *
 * A feature has no menu. It lives on a stone: its folder's where it has one (Recordings on
 * `recordings`, Settings on `settings`), else a stone of its own (Messages, Notifications, Sync…).
 * A feature is *data*: it publishes a {@link PlaceVm} and the map draws it. Nothing here holds a
 * component, a store or a shell command, so the journey chunk bundles no feature's code and a new
 * feature adds a feed (`src/lib/places/feeds.tsx`), never an edit to the map. A face that no data can
 * say names what *loads* its component ({@link PlaceFace.draw}, D-122): the stone asks for it once the
 * person stands there, and the map still knows none of it.
 *
 * What a person pins keeps its flag on the bank wherever they walk. A pin is a shortcut: it opens
 * nothing by itself, and taking it down leaves what it leads to alone.
 */
import type { ComponentType } from "react";
import type { FieldMark } from "@/lib/field-marks";
import type { DeleteRequest } from "../journey-action-dialog";
import type { SearchQuestion } from "../search-question";

// ── What keeper keeps for the person on this device ──────────────────────────────────────────

/** A slot keeps its place when another empties. */
export { PIN_SLOTS } from "@/lib/places/pin-slots";

export type Pin =
  /** A feature, by {@link PlaceVm.id}. */
  | { kind: "place"; id: string }
  /** A folder or a file, by its `keeper://d/…/node/…` link; `title` as it was when pinned. */
  | { kind: "node"; link: string; title: string; folder: boolean }
  /** A saved search, by its id. */
  | { kind: "search"; id: string };

export interface SavedSearch {
  id: string;
  name: string;
  question: SearchQuestion;
  savedAtMs: number;
  /**
   * The links it held when it was last looked at: what is not among them is new. `null` until it was
   * looked at once, and never moved by an answer that failed or was cut short.
   */
  known: string[] | null;
}

/** Kept in one device-private setting; every window of keeper on this device reads the same. */
export interface PlacesDoc {
  /** By slot: what has a flag. */
  pins: (Pin | null)[];
  /** What is pinned without a flag, in the order it was pinned; never what has one. */
  more?: Pin[];
  searches: SavedSearch[];
  /** The slash command of everything saved, without its slash, by `savedKey` (MW/AD-3). */
  commands?: Record<string, string>;
  /** Notices acknowledged, by id, and when. Acknowledging never resolves the cause. */
  seen: Record<string, number>;
}

/** One change, so two windows changing different things never overwrite each other. */
export type PlacesChange =
  /** With a flag in `slot`; what had it stays pinned without one. */
  | { kind: "pin"; slot: number; pin: Pin }
  /** Its flag comes down and it is pinned no more. */
  | { kind: "unpin"; slot: number }
  /** Its flag comes down and it stays pinned. */
  | { kind: "lower"; slot: number }
  /** Without a flag; nothing moves where it is pinned already. */
  | { kind: "pinMore"; pin: Pin }
  | { kind: "unpinMore"; pin: Pin }
  /** The command of the saved thing `of`; an empty `name` makes one of its title again. */
  | { kind: "command"; of: string; name: string }
  /** Adds it, or replaces the one of its id. */
  | { kind: "keepSearch"; search: SavedSearch }
  /** Forgets it, and takes its flag down. */
  | { kind: "forgetSearch"; id: string }
  | { kind: "see"; notices: string[]; atMs: number };

/** What was visited (MW/AD-5): a feature's stone, a folder or a file, or what was asked. */
export type Visited =
  | { kind: "place"; id: string }
  | { kind: "node"; link: string; folder: boolean }
  | { kind: "search"; question: SearchQuestion };

export interface HistoryVisit {
  what: Visited;
  /** As it was called then. */
  title: string;
  atMs: number;
}

/** Where the person was on this device's map, the newest first. While it is `off` it is empty. */
export interface HistoryDoc {
  off: boolean;
  visits: HistoryVisit[];
}

export type HistoryChange =
  | { kind: "visit"; visit: HistoryVisit }
  /** Takes the visits of that moment out. */
  | { kind: "remove"; atMs: number }
  | { kind: "empty" }
  /** Turned off, it is emptied and nothing is written. */
  | { kind: "turn"; off: boolean };

// ── What a feature publishes ─────────────────────────────────────────────────────────────────

/**
 * How a reading stands: `quiet` nothing to say, `live` something runs now, `fresh` something is new,
 * `warn` something needs the person. Never by colour alone: the words say it too.
 */
export type PlaceTone = "quiet" | "live" | "fresh" | "warn";

/** The flag's cloth. */
export type PlaceCloth = "red" | "blue" | "green" | "amber" | "jade" | "plum";

/** The map's own icons for places, by name: `places/icons.tsx` draws them. */
export type PlaceIcon =
  | "agent"
  | "arrow"
  | "bell"
  | "bookmark"
  | "check"
  | "clock"
  | "computer"
  | "conflict"
  | "disk"
  | "download"
  | "drive"
  | "file"
  | "flag"
  | "flag-down"
  | "folder"
  | "gear"
  | "job"
  | "mail"
  | "memory"
  | "mic"
  | "moon"
  | "motion"
  | "pause"
  | "pencil"
  | "person"
  | "pin"
  | "play"
  | "plus"
  | "pulse"
  | "search"
  | "speaker"
  | "stop"
  | "sun"
  | "sync"
  | "unpin"
  | "upload"
  | "warning"
  | "window";

/** A thing that its module opens itself, over the map (`node/open/v1`, D-77). */
export interface Opened {
  /** Whose fill opens it. */
  module: string;
  /** What that module knows it by: the map only hands it back. */
  id: string;
  title: string;
  /** The node opened, where the map opened one: what stands for something outside keeper (D-83). */
  at?: readonly { server: string; domain: string; node: string }[];
}

/** Where a row, a link or a tie leads. */
export type PlaceTarget =
  /** A folder or a file on the map: the map travels there, and Back returns. */
  | { to: "node"; link: string }
  /**
   * The file itself, as its own press opens it: over the map, in its own window, or in the browser. `sure` is asked
   * first: `false`, and it stays shut, which whoever gave the target has said.
   */
  | { to: "file"; link: string; sure?(): Promise<boolean> }
  /** `own`: its own stone, though it lives in a folder. `first` is said to it before that. */
  | { to: "place"; id: string; own?: boolean; first?(): void }
  | { to: "search"; id: string }
  /** Keeper's own viewer over the map, which stays as it is under it. */
  | { to: "open"; what: Opened }
  /** The map's own question before it deletes a file (D-95): the one act there is for it. */
  | { to: "delete"; request: DeleteRequest }
  /** Off this stone to the map under it, as Escape leads. */
  | { to: "under" }
  /** Somewhere the map does not draw: a chat, a settings section, another window. `row`: the one it was pressed on. */
  | { to: "elsewhere"; run(row?: string | null): void };

/** Something a stone can do. */
export interface PlaceAct {
  id: string;
  label: string;
  icon?: PlaceIcon;
  /** The stone's main action: one at most. */
  main?: boolean;
  /** Why it cannot be done now, as one sentence; the control is drawn disabled with it. */
  off?: string | null;
  /** Optional map target this act navigates to (e.g. a saved conversation's node on the map). */
  target?: PlaceTarget;
  /** Do it. A sentence is a refusal to show; nothing is success. */
  run(): Promise<string | null | undefined> | string | null | undefined;
}

/** Recorded time that stops while paused: `baseMs` before the current run, which began at `sinceMs`. */
export interface PlaceClock {
  baseMs: number;
  /** `null` while paused. */
  sinceMs: number | null;
}

/** The one line beside a flag, true at a glance. */
export interface PlaceReading {
  tone: PlaceTone;
  text: string;
  icon?: PlaceIcon;
  /** Drawn in place of `text`, which stays its spoken name. */
  clock?: PlaceClock;
  /** What can be done from the flag without going there: safe and undoable only. */
  act?: PlaceAct;
  /** Opens the stone on its fresh rows alone. */
  onlyFresh?: boolean;
  /** What a press anywhere on the flag does instead of leading to its stone; its menu still leads there. */
  press?(): void;
  /** What is so now is not known: `yet` while nobody answered, `now` where nobody can. A sum of it is not quiet. */
  unknown?: "yet" | "now";
}

/** Typed graph node identity carried by a feature row, bank link, or face for Ask (story 3.4). */
export interface PlaceNodeRef {
  server: string;
  domain: string;
  nodeId: string;
  title: string;
}

export interface PlaceRow {
  id: string;
  title: string;
  detail?: string | null;
  icon?: PlaceIcon;
  tone?: PlaceTone;
  /** The drive it is in, by domain and server: the map draws its mark. */
  drive?: { domain: string; server?: string | null } | null;
  /** The drive's name is in sight too, beside the title: the row's acts are that drive's alone. */
  namesDrive?: boolean;
  atMs?: number | null;
  /** New since the person last looked. */
  fresh?: boolean;
  /** It belongs to the row above it that is not inset: a file under its drive; `2`: to the one that is inset once. */
  inset?: boolean | 2;
  /** The id of a feature that is part of this one: the strip on its folder has this row too. */
  part?: string;
  target?: PlaceTarget;
  /** Optional typed graph node reference when this row stands for a drive node (e.g. a person note). */
  nodeRef?: PlaceNodeRef;
  /** One press anywhere on it opens it; else a press selects it. */
  opens?: boolean;
  acts?: PlaceAct[];
  /** The acts are always in sight, beside the words; else they come over them under the pointer. */
  actsStay?: boolean;
}

/** One choice of a few, on the stone (which drive keeps the audio). */
export interface PlaceChoice {
  id: string;
  label: string;
  value: string | null;
  options: {
    id: string;
    label: string;
    drive?: { domain: string; server?: string | null } | null;
    /** Why it cannot be chosen now. */
    off?: string | null;
  }[];
  /** It says which of the `rows` are listed and nothing else: where they do not stand, neither does it. */
  narrows?: boolean;
  choose(id: string): void;
}

/** A short text the person may give (what a recording is called). Never required. */
export interface PlaceField {
  id: string;
  label: string;
  value: string;
  placeholder?: string;
  change(value: string): void;
  /** Who answers for what is typed here when keeper quits. Without it keeper does not say that all is kept. */
  typed?: FieldMark;
}

/** What changes a setting. Each answers as an act does: a sentence refuses, and the old value stands. */
export type PlaceControl =
  | {
      kind: "choice";
      value: string | null;
      options: { id: string; label: string }[];
      choose(id: string): Promise<string | null>;
    }
  | {
      kind: "number";
      value: number;
      /** What it counts: `minutes`. */
      unit: string;
      min: number;
      max: number;
      put(value: number): Promise<string | null>;
    }
  | { kind: "switch"; on: boolean; turn(on: boolean): Promise<string | null> };

/** A setting of the feature on its stone: what it is now, and where that comes from. */
export interface PlaceSetting {
  id: string;
  label: string;
  /** What it is now, in words. */
  value: string;
  /** The drive it is for, where each has its own: the map draws its mark. */
  drive?: { domain: string; server?: string | null } | null;
  /** `null`: it is only said here. */
  control: PlaceControl | null;
  /** Whose value it is, in words: `all your devices`, `this device`, `keeper's own`, or the file that decides it. */
  layer: string;
  /** Why it cannot be changed here, as one sentence; its control is drawn disabled with it. */
  off?: string | null;
}

/** A neighbour: drawn as a stone on the right bank, its edge named by `verb`. */
export interface PlaceLink {
  id: string;
  verb: string;
  /** The arrow ends on this stone, not on the neighbour. */
  inward?: boolean;
  title: string;
  detail?: string | null;
  icon: PlaceIcon;
  drive?: { domain: string; server?: string | null } | null;
  target: PlaceTarget;
  /** Optional typed graph node reference when this neighbour stands for a drive node. */
  nodeRef?: PlaceNodeRef;
}

/** Which conversation stood on a drawn face. */
export interface ThreadAt {
  environmentId: string | null;
  threadId: string;
}

/** What a drawn face is given by the stone it is drawn on. */
export interface DrawnFaceProps {
  /** The place's own title, which may change while the person stands there. */
  title: string;
  links: readonly PlaceLink[];
  /** A quiet note about what could not be checked, shown even when there are no links. */
  note?: string | null;
  /** Draws a link's icon as the map does. Given, for a face that imports it splits the map's first load. */
  Glyph: ComponentType<{ icon: PlaceIcon; className?: string }>;
  onTarget(target: PlaceTarget): void;
  /** What stood there when the person left it, as a step back or the end of an answer brings them again. */
  kept: ThreadAt | null;
  /** What stands there now, `null` for one that is no conversation yet: kept with the visit, in memory alone. */
  onKept(at: ThreadAt | null): void;
}

/** What a lazy stone body is given by the ordinary `Stone` it stands inside. */
export interface PlaceBodyProps {
  /** Identifies what the body renders (for example, a Settings category id). */
  bodyKey?: string;
  /**
   * Go where a row of the stone would: over the map, or from this stone to another. `row` is what was pressed, by its
   * `data-place-row`: it has the focus again on the way back.
   */
  onTarget(target: PlaceTarget, row: string): void;
}

/** Restores a row's focus and scroll offset when returning from a stone sub-view (`crumb`). */
export interface PlaceReturn {
  readonly row: string;
  readonly top: number;
  /** Outer `.place-stone-body` scroll offset to restore alongside the row list's `top`. */
  readonly bodyTop?: number;
  /** Monotonic counter so each return applies once. */
  readonly seq: number;
}

/** What the stone says and does when the person stands on it. */
export interface PlaceFace {
  /**
   * Loads what is drawn in place of all below but `links` (D-122), on a wider rock where there is room for
   * one. Such a stone has no pin, the map's own conversation gives way to it, and it is in no kept history.
   */
  draw?(): Promise<ComponentType<DrawnFaceProps>>;
  /** Optional typed graph node reference when this face stands for one specific drive node (e.g. a chosen person). */
  nodeRef?: PlaceNodeRef;
  /**
   * Loads an inline body inside the ordinary `Stone` (keeping constant stone width, Pin, Ask beside,
   * and visit history — unlike `draw`, which omits them for wide full-stone surfaces such as D-122
   * conversations and D-125 Agent surfaces).
   */
  body?(): Promise<ComponentType<PlaceBodyProps>>;
  /** Identifies what `body` renders without replacing the loader reference. */
  bodyKey?: string;
  /** Sub-view title shown as `<Place> › <crumb>` in the stone's header while drilled in. */
  crumb?: string;
  /** One sentence under the title, or nothing. */
  lead?: string | null;
  /**
   * Read out as it comes, for what changes in the lead and must be heard. `null` while there is nothing to
   * hear yet: a region is heard only when it stood before its words came.
   */
  heard?: string | null;
  fields?: PlaceField[];
  choices?: PlaceChoice[];
  /** Settings, each changed at once where it stands. */
  settings?: PlaceSetting[];
  acts: PlaceAct[];
  /** While something is asked in place: Escape takes the question back before it leaves the stone. */
  cancel?: () => void;
  /** Label for the `cancel` button (defaults to `"Done"` when `done` is true, else `"Cancel"`). */
  cancelLabel?: string;
  /** Nothing is taken back by `cancel`: what was changed counts already, and its button says `Done`. */
  done?: boolean;
  /** Restores a row's focus and scroll position after returning from a `crumb` sub-view. */
  returnTo?: PlaceReturn | null;
  /** Why something asked for from elsewhere was not done, for as long as it holds. Another `at` is said anew. */
  refused?: { readonly text: string; readonly at: number } | null;
  /**
   * Called when the ordinary `Stone` unmounts (leaving this place for another stone, folder, or
   * flag — never while a room opens over the River and keeps this stone mounted underneath).
   */
  onLeave?(): void;
  /** How loud it is now, 0 to 1, beside the running clock; absent when nobody can say. */
  level?: number | null;
  rows: PlaceRow[];
  /** How many there are, where `rows` may be only the newest of them. */
  total?: number;
  /** What stands where the rows would when there are none. */
  empty: string;
  links: PlaceLink[];
  /** A quiet sentence at the foot: how old a reading is, what is not known. */
  note?: string | null;
}

/** An inline item shown on a folder stone when its {@link PlaceTie} strip is opened. */
export interface PlaceTieItem {
  id: string;
  title: string;
  detail: string;
  actLabel: string;
  /** Do the action for this item; returns a refusal sentence on failure, or `null` on success. */
  run(): Promise<string | null>;
}

/** Something true between a place and a node of the map now: it draws an edge from its flag. */
export interface PlaceTie {
  /** The node's link: the stone or the row the edge ends on. */
  link: string;
  verb: string;
  inward?: boolean;
  /** Optional kind for map-native rendering (e.g. `"texts"` rendered by triple on desktop folder stones). */
  kind?: "texts";
  /** Said on the stone itself while a person stands there, and pressed for `run`. */
  says?: string;
  /** Go there: what the menu of that stone offers. */
  run?(): void;
  /** Optional inline list opened directly on the folder stone when `says` is pressed. */
  items?: readonly PlaceTieItem[];
}

export interface PlaceVm {
  id: string;
  title: string;
  icon: PlaceIcon;
  cloth: PlaceCloth;
  /** The folders it lives in, by link: its flag leads there. Empty: a stone of its own. */
  folders: string[];
  reading: PlaceReading;
  face: PlaceFace;
  ties: PlaceTie[];
  /**
   * What it says of some drives alone, by their domains: on the stone of those drives' folders nothing
   * else stands (graph-modules E05-REQ-07). `null`: it knows nothing of them. Absent: it is not a
   * drive's to say, or each row says whose it is.
   */
  within?(domains: readonly string[]): PlaceSaid | null;
  /** Whether the feature has more on its own stone than belongs to the folder's drives. */
  more?: boolean;
}

/** What a place says somewhere. */
export type PlaceSaid = Pick<PlaceVm, "reading" | "face"> & {
  /** Whether the feature has more on its own stone than belongs to these drives. */
  more?: boolean;
};

// ── What keeper's shell gives the map ────────────────────────────────────────────────────────

/** A value and who hears when it changes (`useSyncExternalStore`'s shape). */
export interface Live<T> {
  get(): T;
  subscribe(changed: () => void): () => void;
}

export interface PlacesPort {
  /** What is kept, or `null` until it was read (or where it cannot be). */
  doc: Live<PlacesDoc | null>;
  /** Change what is kept. Rejects when keeper refused it; the doc then stays as it was. */
  change(change: PlacesChange): Promise<void>;
  /** Where the person was, kept beside it. Absent where nothing is kept. */
  history?: {
    doc: Live<HistoryDoc | null>;
    change(change: HistoryChange): Promise<void>;
  };
  /** Every feature this window can show, in the order the map offers them. */
  feeds: Live<readonly PlaceVm[]>;
  /**
   * The places a person can see now, by a flag or by standing there: a feed that measures something
   * does so only while its own is among them.
   */
  showing?(ids: readonly string[]): void;
}

export const NO_DOC: PlacesDoc = { pins: [null, null, null, null, null], searches: [], seen: {} };
