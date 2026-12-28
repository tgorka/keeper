/**
 * What a person typed on agents' panels and did not send (A2UI/AD-18, D-125; Stories 1.4 and 1.6).
 *
 * **One request at a time.** A panel has at most one request about typed text under way, a read
 * (`a2ui.typed_get`) or a save (`a2ui.typed_keep`). What comes meanwhile is a wish, not a queue:
 * `look`, `click`, `keep`. When the request is over {@link createTypedText}'s `next` carries out what
 * is still wished, on the text as it is then. So two answers never have to be put in order.
 *
 * **Three layers, by pointer.** `base` is what Rust said; `typed` is what the person changed since, in
 * the turn the panel has; `aside` is on the screen alone, for it was sent or is secret. The draft on
 * the screen is made of them, and so is what is saved, without `aside`.
 *
 * **A panel begins anew** where it may be another person's, another document or locked: what is shown
 * goes, the request under way is forgotten, and the text is read before anything is shown. `typed`
 * stays, unseen, until Rust says whose the panel is: the same turn brings it back, another one ends it.
 * That is decided in `begin`, for one panel, and in `anew` and `doubt`, for all of them: a turn belongs
 * to one panel and says nothing of who it is, so what one panel hears counts for every other.
 *
 * Of a forgotten answer nothing is shown. It may still say that keeper is locked, or a turn nobody has
 * seen, and then everything is read once more. A forgotten save may still reach the disk, so until it is
 * over nothing else is written, and then the text is written again.
 */
import {
  A2UI_LOCKED_REASON,
  A2UI_TYPED_OWNER_CHANGED_REASON,
  A2UI_TYPED_OWNER_UNKNOWN_REASON,
  A2UI_UNKNOWN_SURFACE_REASON,
  isA2uiCallError,
} from "@/lib/ipc/a2ui-call-error";
import {
  covers,
  type DraftShape,
  draftBindings,
  draftContainerKindsOf,
  isEmptyLeaf,
  isSecretLeaf,
  type Leaves,
  leavesOf,
  overlaps,
  sameLeaves,
  secretDraftPathsOf,
  sentLeaves,
  treeOf,
  typedLeaves,
} from "@/lib/stores/a2ui/typed-draft";
import { sameJson } from "@/lib/stores/a2ui-pointer";
import type { A2uiTransport } from "@/lib/stores/a2ui-transport";

/** Debounce interval after the last key before `a2ui.typed_keep` (A2UI/AD-18). */
export const A2UI_TYPED_DEBOUNCE_MS = 2_000;

type Components = readonly Record<string, unknown>[];

function refusedAs(error: unknown, code: string, reason?: string): boolean {
  return (
    isA2uiCallError(error) &&
    error.code === code &&
    (reason === undefined || error.reason === reason)
  );
}

/** Nobody is known: keeper is locked, or its store does not answer. */
const isShut = (error: unknown) => refusedAs(error, "UNAVAILABLE");
export const isLocked = (error: unknown) => refusedAs(error, "UNAVAILABLE", A2UI_LOCKED_REASON);
const isOwnerUnknown = (error: unknown) =>
  refusedAs(error, "UNAVAILABLE", A2UI_TYPED_OWNER_UNKNOWN_REASON);
/** The turn is another person's or another document's by now. */
export const isTurnOver = (error: unknown) =>
  refusedAs(error, "CONFLICT", A2UI_TYPED_OWNER_CHANGED_REASON);
export const isNoSurface = (error: unknown) =>
  refusedAs(error, "NOT_FOUND", A2UI_UNKNOWN_SURFACE_REASON);

export interface TypedTextOptions {
  call: A2uiTransport["call"];
  /** Never with a word of what was typed. */
  report: (source: string, error: Error) => void;
  /** There is text that Rust does not have yet, or a sent one that it has to let go. */
  onBegan?: () => void;
  /** Text that Rust did not confirm is gone from here. */
  onLost?: () => void;
}

/** A click whose event may hold typed text. */
export interface TypedClick {
  sourceComponentId: string;
  event: string;
  context: unknown;
  /** The text is still this person's: send it with `turn`, and call `over` with what came of it. */
  send: (turn: number, over: (error?: unknown) => void) => void;
  /** It is not sent. With an `error` where the text could not be read. */
  drop: (error?: unknown) => void;
}

export interface TypedText {
  /** A batch drew the panel; called before the page shows it. `turn` as the batch said, or not. */
  drawn(
    surfaceId: string,
    entry: { components: Components; catalogKnown: boolean },
    said: { turn: number | undefined; defined: boolean; opening: boolean },
  ): void;
  /** A batch came that waits for the panel's state: only whose the panel is counts of it. */
  waits(surfaceId: string, turn: number | undefined): void;
  /** That wait is over, however it ended. `entry` where the panel was defined anew by it. */
  waited(surfaceId: string, entry?: { components: Components; catalogKnown: boolean }): void;
  gone(surfaceId: string): void;
  /** It may be another person: every panel begins anew, but for `surfaceId`. */
  anew(surfaceId?: string): void;
  /** The last turn known of the panel. */
  turnOf(surfaceId: string): number | undefined;
  remember(surfaceId: string, value: unknown, generation?: number): void;
  /** The draft on the screen, `undefined` where it is empty. */
  draft(surfaceId: string): unknown;
  /** How often the draft was changed from here: what the page typed over an older one is not typed. */
  generation(surfaceId: string): number;
  onDraft(surfaceId: string, listener: (draft: unknown) => void): () => void;
  /** `"free"`: none of the text is in it. `"refused"`: whose the text is, is not known. */
  click(surfaceId: string, click: TypedClick): "free" | "waits" | "refused";
  pending(surfaceId: string): boolean;
  /** Saves now, of one panel or of all; whether Rust has everything, and nothing was lost meanwhile. */
  flush(surfaceId?: string): Promise<boolean>;
  /** Whether the last refusal was that this device does not know who is signed in. */
  ownerUnknown(): boolean;
  dispose(): void;
}

interface Request {
  save: boolean;
  /** Asked for by the click that waits, and by nothing else. */
  forClick: boolean;
  /** {@link Panel.tells} and `doubts` as they were when it was sent. */
  tells: number;
  doubts: number;
}

interface Waiting extends TypedClick {
  turn: number;
  components: Components;
  /** What it sends and nobody changed since. */
  leaves: Leaves;
  sent: boolean;
}

interface Panel {
  readonly id: string;
  /** The turn `typed` belongs to: the last one a batch or an answer named. */
  turn: number | undefined;
  /** The turns it had before: an answer that names one is only late. */
  readonly past: Set<number>;
  /**
   * `hidden`: whose it is, is not known. `told`: a batch named the turn. `read`: Rust answered the text
   * of that turn, and only then a text is saved or sent.
   */
  stage: "hidden" | "told" | "read";
  /** How many batches named a turn. */
  tells: number;

  components: Components;
  /** Whether a field stands under `/draft`. */
  bound: boolean;
  shape: DraftShape;
  /** The secret fields of the present definition, and of every one the panel had. */
  secret: ReadonlySet<string>;
  readonly secrets: Set<string>;

  base: Leaves;
  /** `undefined`: it has to go from the disk and is not shown. `edit` counts what the person did. */
  readonly typed: Map<string, { value: unknown; edit: number }>;
  readonly aside: Leaves;
  /** Typed while nobody was known: it is nobody's, and never saved. */
  stray: Leaves;
  /** What was stray and went: a page that does not count generations may hand it over once more. */
  echo: Leaves;
  edits: number;
  /** `typed` up to this edit is from before the panel was hidden, and not shown until it is read. */
  hiddenAt: number;

  under: Request | null;
  /** Forgotten saves of this turn that are not over. */
  loose: Set<Request>;
  /** A save may have reached the disk or not: only a confirmed one ends that. */
  unsure: boolean;
  look: boolean;
  keep: boolean;
  click: Waiting | null;
  timer: ReturnType<typeof setTimeout> | null;
  /** The edit the last attempt gave up at. */
  tried: number;
  /** Text went, and the read that follows is not over: who flushes now is told of it. */
  lost: boolean;
}

export function createTypedText(options: TypedTextOptions): TypedText {
  const panels = new Map<string, Panel>();
  const generations = new Map<string, number>();
  const listeners = new Map<string, Set<(draft: unknown) => void>>();
  /** Failed saves and lost texts, by panel and together: whoever flushes compares. */
  const troubles = new Map<string | undefined, number>();
  /** How often it was doubted who is there: a read sent before the last doubt settles nothing. */
  let doubts = 0;
  let ownerUnknown = false;
  let disposed = false;
  /** Those who wait until something is over. */
  let waiting: (() => void)[] = [];

  const isHere = (panel: Panel) => !disposed && panels.get(panel.id) === panel;

  const wake = () => {
    const woken = waiting;
    waiting = [];
    for (const go of woken) {
      go();
    }
  };

  const trouble = (panel: Panel) => {
    for (const key of [panel.id, undefined]) {
      troubles.set(key, (troubles.get(key) ?? 0) + 1);
    }
  };

  const ask = <K extends "a2ui.typed_get" | "a2ui.typed_keep">(
    operation: K,
    input: Parameters<typeof options.call<K>>[1],
  ): ReturnType<typeof options.call<K>> => {
    try {
      return options.call(operation, input);
    } catch (error) {
      return Promise.reject(error);
    }
  };

  // ---- the text ----

  /** `base` with what was typed since `after` over it. */
  const over = (panel: Panel, after: number): Leaves => {
    const leaves: Leaves = new Map();
    const typed = [...panel.typed];
    for (const [pointer, value] of panel.base) {
      const changed = typed.some(([at, { value: now }]) =>
        isEmptyLeaf(now) ? covers(at, pointer) : overlaps(at, pointer),
      );
      if (!changed) {
        leaves.set(pointer, value);
      }
    }
    for (const [pointer, { value, edit }] of typed) {
      if (value !== undefined && edit > after) {
        leaves.set(pointer, value);
      }
    }
    return leaves;
  };

  const screen = (panel: Panel): Leaves =>
    panel.stage === "hidden"
      ? new Map(panel.stray)
      : new Map([...over(panel, panel.hiddenAt), ...panel.aside]);

  const filled = (leaves: Leaves): Leaves =>
    new Map([...leaves].filter(([, value]) => !isEmptyLeaf(value)));

  /** Without the fields that are secret, or ever were. */
  const open = (panel: Panel, leaves: Leaves): Leaves =>
    new Map([...leaves].filter(([pointer]) => !isSecretLeaf(pointer, panel.secrets)));

  /** What the disk has to hold. */
  const wanted = (panel: Panel): Leaves => filled(over(panel, -1));

  /** Whether there is text of the panel's own turn that Rust did not confirm. */
  const held = (panel: Panel): boolean =>
    panel.unsure ||
    (panel.stage === "read" ? !sameLeaves(wanted(panel), panel.base) : panel.typed.size > 0);

  const unsaved = (panel: Panel): boolean => held(panel) || filled(panel.stray).size > 0;

  const draftOf = (panel: Panel) => treeOf(screen(panel), panel.shape);

  /** The draft on the screen is another one, and not by the person's hand. */
  const redraw = (panel: Panel) => {
    generations.set(panel.id, (generations.get(panel.id) ?? 0) + 1);
    for (const listener of [...(listeners.get(panel.id) ?? [])]) {
      try {
        listener(draftOf(panel) ?? (panel.shape.get("/draft") === "array" ? [] : {}));
      } catch {
        // What it threw may quote the text (A2UI/AD-18).
        options.report("a2ui.listener_failed", new Error("a2ui: draft hydration listener failed"));
      }
    }
  };

  const stopTimer = (panel: Panel) => {
    if (panel.timer !== null) {
      clearTimeout(panel.timer);
      panel.timer = null;
    }
  };

  const saveLater = (panel: Panel) => {
    options.onBegan?.();
    stopTimer(panel);
    panel.timer = setTimeout(() => {
      panel.timer = null;
      panel.keep = true;
      next(panel);
    }, A2UI_TYPED_DEBOUNCE_MS);
  };

  const lose = (panel: Panel) => {
    panel.lost = true;
    trouble(panel);
    options.onLost?.();
  };

  // ---- whose it is ----

  /** What was typed while nobody was known belongs to nobody who comes. */
  const endStray = (panel: Panel) => {
    if (panel.stray.size === 0) {
      return;
    }
    if (filled(panel.stray).size > 0) {
      lose(panel);
    }
    panel.echo = panel.stray;
    panel.stray = new Map();
    redraw(panel);
  };

  /** Nothing of the panel's text stays on the screen. */
  const hide = (panel: Panel) => {
    endStray(panel);
    if (panel.stage === "hidden") {
      return;
    }
    const shown = screen(panel).size > 0;
    if (!held(panel)) {
      panel.typed.clear();
    }
    panel.base = new Map();
    panel.aside.clear();
    panel.hiddenAt = panel.edits;
    panel.stage = "hidden";
    stopTimer(panel);
    if (shown) {
      redraw(panel);
    }
  };

  /** The answer of what is under way is not waited for any more. */
  const forget = (panel: Panel) => {
    if (panel.under?.save) {
      panel.loose.add(panel.under);
    }
    panel.under = null;
  };

  const begin = (panel: Panel) => {
    hide(panel);
    forget(panel);
    panel.look = panel.bound || held(panel);
    next(panel);
  };

  /** News from outside: it may be another person. Every panel begins anew. */
  const anew = (but?: Panel) => {
    doubts += 1;
    for (const panel of [...panels.values()]) {
      if (panel !== but) {
        begin(panel);
      }
    }
  };

  /**
   * An answer says that it is another person, or that keeper is locked. What is shown begins anew. A read
   * under way was sent before this, so it is repeated once it is over (`doubts`); and what lies hidden
   * waits for news, so that no lock is asked about without end.
   */
  const doubt = (but?: Panel) => {
    doubts += 1;
    for (const panel of [...panels.values()]) {
      if (panel === but) {
        continue;
      }
      if (panel.under?.save === false || panel.stage === "hidden") {
        hide(panel);
      } else {
        begin(panel);
      }
    }
  };

  /** Another person's panel, or another document: nothing from before is good for it. */
  const change = (panel: Panel, turn: number | undefined) => {
    if (held(panel)) {
      lose(panel);
    }
    hide(panel);
    panel.typed.clear();
    panel.unsure = false;
    panel.loose = new Set();
    if (panel.turn !== undefined) {
      panel.past.add(panel.turn);
    }
    panel.turn = turn;
    const { click } = panel;
    panel.click = null;
    if (click?.sent === false) {
      click.drop();
    }
  };

  // ---- one request at a time ----

  function next(panel: Panel): void {
    if (panel.under !== null || !isHere(panel)) {
      return;
    }
    const forClick = panel.click?.sent === false && panel.stage === "read";
    if (panel.look || forClick) {
      read(panel, !panel.look);
      return;
    }
    panel.lost = false;
    if (panel.keep && !unsaved(panel)) {
      panel.keep = false;
    }
    if (!panel.keep) {
      return;
    }
    if (panel.stage === "read") {
      if (panel.loose.size === 0) {
        save(panel);
      }
    } else if (held(panel)) {
      read(panel, false);
    } else {
      giveUp(panel);
    }
  }

  const giveUp = (panel: Panel) => {
    panel.keep = false;
    panel.tried = panel.edits;
  };

  const send = (panel: Panel, save: boolean, forClick = false): Request => {
    const request = { save, forClick, tells: panel.tells, doubts };
    panel.under = request;
    return request;
  };

  function read(panel: Panel, forClick: boolean): void {
    panel.look = false;
    const request = send(panel, false, forClick);
    ask("a2ui.typed_get", { surface_id: panel.id }).then(
      (answer) => {
        if (!isHere(panel)) {
          return;
        }
        if (panel.under === request) {
          panel.under = null;
          answered(panel, request, answer);
          next(panel);
        } else if (answer.turn !== panel.turn && !panel.past.has(answer.turn)) {
          doubt();
        }
        wake();
      },
      (error: unknown) => {
        if (!isHere(panel)) {
          return;
        }
        if (panel.under === request) {
          panel.under = null;
          unread(panel, request, error);
          next(panel);
        } else if (isShut(error)) {
          doubt();
        }
        wake();
      },
    );
  }

  const answered = (
    panel: Panel,
    request: Request,
    { typed, turn }: { typed: unknown; turn: number },
  ) => {
    panel.look = request.doubts !== doubts;
    if (panel.turn !== undefined && panel.turn !== turn) {
      change(panel, turn);
      doubt(panel);
    }
    panel.turn = turn;
    if (panel.look) {
      return;
    }
    endStray(panel);
    const before = screen(panel);
    panel.base = typedLeaves(typed, panel.secrets);
    panel.stage = "read";
    panel.hiddenAt = -1;
    panel.echo = new Map();
    if (!panel.bound && !unsaved(panel)) {
      // Read for whose it is, and not for a text: there is no field to show it in.
      panel.base = new Map();
      panel.typed.clear();
      panel.stage = "told";
    }
    if (!sameLeaves(before, screen(panel))) {
      redraw(panel);
    }
    if (unsaved(panel) && panel.timer === null && !panel.keep) {
      saveLater(panel);
    }
    const { click } = panel;
    if (click?.sent === false) {
      if (sameJson(click.components, panel.components)) {
        click.sent = true;
        click.send(turn, (error) => clicked(panel, click, error));
      } else {
        panel.click = null;
        click.drop();
      }
    }
  };

  const unread = (panel: Panel, request: Request, error: unknown) => {
    const shut = isShut(error);
    ownerUnknown = isOwnerUnknown(error);
    // The click that asked, or any where it is no lock: under one it waits until the person is back.
    const { click } = panel;
    const dropped = click?.sent === false && (request.forClick || !shut);
    if (dropped) {
      panel.click = null;
      click.drop(error);
    }
    if (shut) {
      hide(panel);
      doubt(panel);
    }
    // A batch named a turn since, or somebody doubted: the question is still open.
    panel.look = shut ? request.tells !== panel.tells : request.doubts !== doubts;
    if (!panel.look) {
      giveUp(panel);
    }
    if (!dropped && !isLocked(error) && !ownerUnknown && !isNoSurface(error)) {
      options.report("a2ui.typed_get_failed", new Error("a2ui.typed_get failed"));
    }
  };

  function save(panel: Panel): void {
    const { edits, unsure, turn } = panel;
    const text = wanted(panel);
    const request = send(panel, true);
    panel.keep = false;
    panel.unsure = true;
    stopTimer(panel);
    const isOver = (error: unknown, failed: boolean) => {
      if (!isHere(panel)) {
        return;
      }
      if (panel.under !== request) {
        const again = panel.loose.delete(request);
        if (failed && (isShut(error) || (isTurnOver(error) && turn === panel.turn))) {
          doubt();
        }
        if (again && panel.stage === "read" && panel.timer === null && !panel.keep) {
          saveLater(panel);
        }
      } else {
        panel.under = null;
        if (failed) {
          notSaved(panel, error, edits, unsure);
        } else {
          ownerUnknown = false;
          // A field may have become secret since it was sent.
          panel.base = open(panel, text);
          panel.unsure = false;
          for (const [pointer, { edit }] of panel.typed) {
            if (edit <= edits) {
              panel.typed.delete(pointer);
            }
          }
          panel.keep = unsaved(panel);
        }
      }
      next(panel);
      wake();
    };
    ask("a2ui.typed_keep", {
      surface_id: panel.id,
      typed: Object.fromEntries(text),
      turn: turn as number,
    }).then(
      () => isOver(null, false),
      (error: unknown) => isOver(error, true),
    );
  }

  const notSaved = (panel: Panel, error: unknown, edits: number, unsure: boolean) => {
    trouble(panel);
    ownerUnknown = isOwnerUnknown(error);
    if (panel.edits === edits) {
      giveUp(panel);
    }
    if (isLocked(error) || ownerUnknown) {
      // Refused before anything was written. The text stays where the person sees it.
      panel.unsure = unsure;
    } else if (isTurnOver(error)) {
      change(panel, undefined);
      doubt(panel);
      panel.look = panel.bound;
    } else if (isNoSurface(error)) {
      lose(panel);
      panel.typed.clear();
      panel.base = new Map();
      panel.unsure = false;
    } else {
      options.report("a2ui.typed_keep_failed", new Error("a2ui.typed_keep failed"));
    }
  };

  /** What came of a click that was sent. */
  const clicked = (panel: Panel, click: Waiting, error: unknown) => {
    if (!isHere(panel) || click.turn !== panel.turn) {
      return;
    }
    if (panel.click === click) {
      panel.click = null;
    }
    if (isTurnOver(error)) {
      change(panel, undefined);
      doubt(panel);
      panel.look = panel.bound;
    } else if (isShut(error)) {
      doubt();
    } else if (error === undefined && click.leaves.size > 0) {
      panel.edits += 1;
      for (const [pointer, value] of click.leaves) {
        panel.typed.set(pointer, { value: undefined, edit: panel.edits });
        if (panel.stage === "read") {
          panel.aside.set(pointer, value);
        }
      }
      if (unsaved(panel)) {
        options.onBegan?.();
        panel.keep = panel.stage === "read";
      }
    }
    next(panel);
    wake();
  };

  // ---- what the mirror tells ----

  const define = (
    panel: Panel,
    { components, catalogKnown }: { components: Components; catalogKnown: boolean },
  ) => {
    const secret = secretDraftPathsOf(components);
    // A field that became secret, or is none any more, begins empty.
    const turned = new Set([
      ...[...secret].filter((path) => !panel.secret.has(path)),
      ...[...panel.secret].filter((path) => !secret.has(path)),
    ]);
    if (turned.size > 0) {
      const layers = [panel.base, panel.typed, panel.aside, panel.stray, panel.echo];
      for (const layer of [...layers, panel.click?.leaves ?? new Map()]) {
        for (const pointer of [...layer.keys()]) {
          if (isSecretLeaf(pointer, turned)) {
            layer.delete(pointer);
          }
        }
      }
    }
    for (const path of secret) {
      panel.secrets.add(path);
    }
    panel.secret = secret;
    panel.components = components;
    panel.bound = catalogKnown && draftBindings(components).length > 0;
    panel.shape = draftContainerKindsOf(components);
  };

  /** What a batch says of whose the panel is. `hides`: without a turn nothing stays on the screen. */
  const tell = (panel: Panel, turn: number | undefined, hides: boolean) => {
    if (turn === undefined) {
      if (hides && panel.turn !== undefined) {
        hide(panel);
      }
      forget(panel);
      return;
    }
    panel.tells += 1;
    if (panel.turn !== undefined && panel.turn !== turn) {
      change(panel, turn);
      anew(panel);
    }
    panel.turn = turn;
    if (panel.stage === "hidden") {
      endStray(panel);
      forget(panel);
      panel.stage = "told";
    }
  };

  const opened = (surfaceId: string): Panel => {
    const panel: Panel = {
      id: surfaceId,
      turn: undefined,
      past: new Set(),
      stage: "hidden",
      tells: 0,
      components: [],
      bound: false,
      shape: new Map(),
      secret: new Set(),
      secrets: new Set(),
      base: new Map(),
      typed: new Map(),
      aside: new Map(),
      stray: new Map(),
      echo: new Map(),
      edits: 0,
      hiddenAt: 0,
      under: null,
      loose: new Set(),
      unsure: false,
      look: false,
      keep: false,
      click: null,
      timer: null,
      tried: -1,
      lost: false,
    };
    panels.set(surfaceId, panel);
    return panel;
  };

  /** Whether a flush has something to do for the panel, or to wait for. */
  const isOpen = (panel: Panel) => unsaved(panel) && panel.tried !== panel.edits;

  return {
    drawn(surfaceId, entry, { turn, defined, opening }) {
      const former = panels.get(surfaceId);
      const panel = former ?? opened(surfaceId);
      if (defined || former === undefined) {
        define(panel, entry);
      }
      const knew = panel.turn !== undefined;
      tell(panel, turn, opening);
      if (turn === undefined) {
        // A panel without a field asks too: it may be the only one that hears of a lock.
        panel.look = panel.bound || knew;
      } else if (panel.stage === "read") {
        panel.look ||= panel.bound && (defined || opening);
      } else {
        panel.look ||= panel.under === null && (panel.bound || held(panel));
      }
      if (!panel.bound && panel.under?.save === false) {
        forget(panel);
      }
      next(panel);
    },
    waits(surfaceId, turn) {
      const panel = panels.get(surfaceId);
      if (panel !== undefined) {
        tell(panel, turn, true);
        next(panel);
      }
    },
    waited(surfaceId, entry) {
      const panel = panels.get(surfaceId);
      if (panel === undefined) {
        return;
      }
      if (entry !== undefined) {
        define(panel, entry);
      }
      const known = panel.stage === "hidden" && panel.turn !== undefined;
      panel.look ||=
        panel.stage === "read"
          ? panel.bound && entry !== undefined
          : panel.under === null && (panel.bound || held(panel) || known);
      next(panel);
    },
    gone(surfaceId) {
      const panel = panels.get(surfaceId);
      if (panel === undefined) {
        return;
      }
      if (unsaved(panel)) {
        lose(panel);
      }
      stopTimer(panel);
      panels.delete(surfaceId);
      wake();
    },
    anew(surfaceId) {
      anew(surfaceId === undefined ? undefined : panels.get(surfaceId));
    },
    turnOf: (surfaceId) => panels.get(surfaceId)?.turn,
    remember(surfaceId, value, generation) {
      const panel = panels.get(surfaceId);
      if (panel === undefined || (generation ?? Infinity) < (generations.get(surfaceId) ?? 0)) {
        return;
      }
      const before = screen(panel);
      const after = leavesOf(value);
      const edited = [...after].filter(
        ([pointer, now]) =>
          !(before.has(pointer) && Object.is(before.get(pointer), now)) &&
          !(generation === undefined && panel.echo.has(pointer) && panel.echo.get(pointer) === now),
      );
      const removed = [...filled(before).keys()].filter((pointer) => !after.has(pointer));
      if (edited.length + removed.length > 0) {
        panel.edits += 1;
      }
      const changes: [string, unknown][] = [
        ...edited.map(([pointer, now]): [string, unknown] => [pointer, now ?? null]),
        ...removed.map((pointer): [string, unknown] => [pointer, undefined]),
      ];
      for (const [pointer, now] of changes) {
        if (panel.stage === "hidden") {
          panel.stray.set(pointer, now);
          continue;
        }
        panel.aside.delete(pointer);
        if (!isSecretLeaf(pointer, panel.secrets)) {
          panel.typed.set(pointer, { value: now, edit: panel.edits });
        } else if (now !== undefined) {
          panel.aside.set(pointer, now);
        }
        for (const sent of [...(panel.click?.leaves.keys() ?? [])]) {
          if (overlaps(sent, pointer)) {
            panel.click?.leaves.delete(sent);
          }
        }
      }
      if (unsaved(panel)) {
        saveLater(panel);
      } else {
        stopTimer(panel);
      }
    },
    draft(surfaceId) {
      const panel = panels.get(surfaceId);
      return panel === undefined ? undefined : draftOf(panel);
    },
    generation: (surfaceId) => generations.get(surfaceId) ?? 0,
    onDraft(surfaceId, listener) {
      const set = listeners.get(surfaceId) ?? new Set();
      listeners.set(surfaceId, set.add(listener));
      return () => {
        set.delete(listener);
        if (set.size === 0 && listeners.get(surfaceId) === set) {
          listeners.delete(surfaceId);
        }
      };
    },
    click(surfaceId, click) {
      const panel = panels.get(surfaceId);
      if (panel === undefined) {
        return "free";
      }
      const shown = open(panel, filled(screen(panel)));
      const sent = sentLeaves(panel.components, click, shown);
      if (sent === null) {
        return "free";
      }
      if (panel.stage !== "read" || panel.turn === undefined) {
        return "refused";
      }
      panel.click = {
        ...click,
        turn: panel.turn,
        components: panel.components,
        leaves: new Map([...shown].filter(([pointer]) => sent.has(pointer))),
        sent: false,
      };
      next(panel);
      return "waits";
    },
    pending(surfaceId) {
      const panel = panels.get(surfaceId);
      return panel !== undefined && (panel.lost || unsaved(panel));
    },
    async flush(surfaceId) {
      const those = () =>
        [...panels.values()].filter(({ id }) => surfaceId === undefined || id === surfaceId);
      const before = troubles.get(surfaceId);
      const losing = those().filter((panel) => panel.lost);
      for (const panel of those()) {
        panel.tried = -1;
      }
      while (!disposed) {
        for (const panel of those().filter(isOpen)) {
          panel.keep = true;
          next(panel);
        }
        if (!those().some(isOpen) && !losing.some((panel) => panel.lost && isHere(panel))) {
          break;
        }
        await new Promise<void>((go) => {
          waiting.push(go);
        });
      }
      return losing.length === 0 && troubles.get(surfaceId) === before && !those().some(unsaved);
    },
    ownerUnknown: () => ownerUnknown,
    dispose() {
      disposed = true;
      for (const panel of panels.values()) {
        stopTimer(panel);
      }
      panels.clear();
      listeners.clear();
      wake();
    },
  };
}
