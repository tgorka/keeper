/**
 * What a person typed on agents' panels and did not send (A2UI/AD-18, D-125; Stories 1.4 and 1.6).
 *
 * **One request at a time.** A panel has at most one request about typed text under way, a read
 * (`a2ui.typed_get`) or a save (`a2ui.typed_keep`). What comes meanwhile is a wish (`look`, `click`,
 * `keep`), and `next` carries it out on the text as it is then. No two answers have to be put in order.
 *
 * **Three layers, by pointer.** `base` is what Rust said; `typed` is what the person changed since, in
 * the turn the panel has; `aside` is on the screen alone, for it was sent or is secret. The draft on
 * the screen is made of them, and so is what is saved, without `aside`.
 *
 * **A panel begins anew** where it may be another person's, another document or locked: what is shown
 * goes, the request under way is forgotten, and the text is read before anything is shown. `typed`
 * stays, unseen, until Rust says whose the panel is: the same turn brings it back, another one ends it.
 * `begin` does that for one panel, `anew` and `doubt` for all of them: a turn belongs to one panel and
 * says nothing of who it is, so what one panel hears counts for every other.
 *
 * Of a forgotten answer nothing is shown. It may still say that keeper is locked, or name a turn nobody
 * has seen, and then everything is read once more. A forgotten save may still reach the disk, so until
 * it is over nothing else is written, and then the text is written again.
 */
import {
  A2UI_LOCKED_REASON,
  A2UI_TYPED_OWNER_CHANGED_REASON,
  A2UI_TYPED_OWNER_UNKNOWN_REASON,
  A2UI_UNKNOWN_SURFACE_REASON,
  isA2uiCallError,
} from "@/lib/ipc/a2ui-call-error";
import {
  type Components,
  type DraftShape,
  draftBindings,
  draftContainerKindsOf,
} from "@/lib/stores/a2ui/draft-shape";
import {
  covers,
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
import type { A2uiCalls, A2uiTransport } from "@/lib/stores/a2ui-transport";

/** Debounce interval after the last key before `a2ui.typed_keep` (A2UI/AD-18). */
export const A2UI_TYPED_DEBOUNCE_MS = 2_000;
/** So long a click waits for the requests before it. An older one would come as a surprise, and is let go. */
export const A2UI_CLICK_WAIT_MS = 10_000;

type Entry = { components: Components; catalogKnown: boolean };
type DraftListener = (draft: unknown) => void;

function refusal(code: string, reason?: string) {
  return (error: unknown): boolean =>
    isA2uiCallError(error) &&
    error.code === code &&
    (reason === undefined || error.reason === reason);
}
/** Nobody is known: keeper is locked, or its store does not answer. */
const isShut = refusal("UNAVAILABLE");
export const isLocked = refusal("UNAVAILABLE", A2UI_LOCKED_REASON);
const isOwnerUnknown = refusal("UNAVAILABLE", A2UI_TYPED_OWNER_UNKNOWN_REASON);
/** The turn is another person's or another document's by now. */
export const isTurnOver = refusal("CONFLICT", A2UI_TYPED_OWNER_CHANGED_REASON);
const isNoSurface = refusal("NOT_FOUND", A2UI_UNKNOWN_SURFACE_REASON);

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
  /** It is not sent. With an `error` where the text could not be read, or not in time. */
  drop: (error?: unknown) => void;
}

interface Waiting extends TypedClick {
  turn: number;
  components: Components;
  /** What it sends and nobody changed since. */
  leaves: Leaves;
  sent: boolean;
  timer?: ReturnType<typeof setTimeout>;
}

interface Request {
  save: boolean;
  turn: number | undefined;
  /** `tells` of the panel and `doubts` as they were when it was sent. */
  tells: number;
  doubts: number;
}

const newPanel = (id: string) => ({
  id,
  /** The turn `typed` belongs to: the last one a batch or an answer named. */
  turn: undefined as number | undefined,
  /** The turns that are over, also `turn` where Rust refused it: an answer that names one is only late. */
  past: new Set<number | undefined>(),
  /**
   * `hidden`: whose it is, is not known. `told`: a batch named the turn. `read`: Rust answered the text
   * of that turn, and only then a text is saved or sent.
   */
  stage: "hidden" as "hidden" | "told" | "read",
  /** How many batches named a turn. */
  tells: 0,

  components: [] as Components,
  /** Whether a field stands under `/draft`. */
  bound: false,
  shape: new Map() as DraftShape,
  /** The secret fields of the present definition, and of every one the panel had. */
  secret: new Set() as ReadonlySet<string>,
  secrets: new Set<string>(),

  base: new Map() as Leaves,
  /** `undefined`: it has to go from the disk and is not shown. `edit`: at which edit it came. */
  typed: new Map<string, { value: unknown; edit: number }>(),
  aside: new Map() as Leaves,
  /** Typed while nobody was known: it is nobody's, and never saved. */
  stray: new Map() as Leaves,
  /** What was stray and went: a page that does not count generations may hand it over once more, to the next person. */
  echo: new Map() as Leaves,
  edits: 0,
  /**
   * `typed` up to this edit is from before the panel was hidden, and not shown until it is read: a batch from before a change of
   * person may come after it and name the former turn, and the one who sits here now would see what the other had typed.
   */
  hiddenAt: 0,

  under: null as Request | null,
  /** Forgotten saves of this turn that are not over. */
  loose: new Set<Request>(),
  /** A save may have reached the disk or not: only a confirmed one ends that. */
  unsure: false,
  look: false,
  keep: false,
  click: null as Waiting | null,
  timer: null as ReturnType<typeof setTimeout> | null,
  /** The edit the last attempt gave up at. */
  tried: -1,
  /** Text went, and the read that follows is not over: who flushes now is told of it. */
  lost: false,
});
type Panel = ReturnType<typeof newPanel>;

export function createTypedText(options: TypedTextOptions) {
  const panels = new Map<string, Panel>();
  const generations = new Map<string, number>();
  const listeners = new Map<string, Set<DraftListener>>();
  /** Failed saves and lost texts, by panel and together: whoever flushes compares. */
  const troubles = new Map<string | undefined, number>();
  /** How often it was doubted who is there: a read sent before the last doubt settles nothing. */
  let doubts = 0;
  let ownerUnknown = false;
  let disposed = false;
  /** Those who wait until something is over. */
  let waiting: (() => void)[] = [];

  const isHere = (panel: Panel) => panels.get(panel.id) === panel;

  const wake = () => {
    const woken = waiting;
    waiting = [];
    for (const go of woken) {
      go();
    }
  };

  // ---- the text ----

  const filled = (leaves: Leaves): Leaves =>
    new Map([...leaves].filter(([, value]) => !isEmptyLeaf(value)));

  /** Without the fields that are secret, or ever were. */
  const open = (panel: Panel, leaves: Leaves): Leaves =>
    new Map([...leaves].filter(([pointer]) => !isSecretLeaf(pointer, panel.secrets)));

  /** `base` with what was typed since `after` over it. */
  const typedOver = (panel: Panel, after: number): Leaves => {
    const typed = [...panel.typed];
    const isChanged = (pointer: string) =>
      typed.some(([at, { value }]) =>
        isEmptyLeaf(value) ? covers(at, pointer) : overlaps(at, pointer),
      );
    const leaves = new Map([...panel.base].filter(([pointer]) => !isChanged(pointer)));
    for (const [pointer, { value, edit }] of typed) {
      if (value !== undefined && edit > after) {
        leaves.set(pointer, value);
      }
    }
    return leaves;
  };

  const screen = (panel: Panel): Leaves =>
    panel.stage === "hidden"
      ? panel.stray
      : new Map([...typedOver(panel, panel.hiddenAt), ...panel.aside]);

  /** What the disk has to hold. */
  const wanted = (panel: Panel): Leaves => filled(typedOver(panel, -1));

  /** Whether there is text of the panel's own turn that Rust did not confirm. */
  const held = (panel: Panel): boolean =>
    panel.unsure ||
    (panel.stage === "read" ? !sameLeaves(wanted(panel), panel.base) : panel.typed.size > 0);

  /** Whether what was typed since the panel was hidden is all that there is, and nothing but emptied fields. */
  const isBlank = (panel: Panel): boolean =>
    [...panel.typed.values()].every(
      ({ value, edit }) => edit > panel.hiddenAt && isEmptyLeaf(value),
    );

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
    clearTimeout(panel.timer ?? undefined);
    panel.timer = null;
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

  const trouble = (panel: Panel) => {
    for (const key of [panel.id, undefined]) {
      troubles.set(key, (troubles.get(key) ?? 0) + 1);
    }
  };

  const lose = (panel: Panel) => {
    panel.lost = true;
    trouble(panel);
    options.onLost?.();
  };

  const dropClick = (panel: Panel, error?: unknown): boolean => {
    const { click } = panel;
    if (click?.sent !== false) {
      return false;
    }
    panel.click = null;
    clearTimeout(click.timer);
    click.drop(error);
    return true;
  };

  // ---- whose it is ----

  /** What was typed while nobody was known belongs to nobody who comes. */
  const endStray = (panel: Panel) => {
    if (panel.stray.size > 0) {
      if (filled(panel.stray).size > 0) {
        lose(panel);
      }
      panel.echo = panel.stray;
      panel.stray = new Map();
      redraw(panel);
    }
  };

  /** Nothing of the panel's text stays on the screen. */
  const hide = (panel: Panel) => {
    endStray(panel);
    if (panel.stage === "hidden") {
      return;
    }
    const wasShown = screen(panel).size > 0;
    if (!held(panel)) {
      panel.typed.clear();
    }
    panel.base = new Map();
    panel.aside.clear();
    panel.hiddenAt = panel.edits;
    panel.stage = "hidden";
    stopTimer(panel);
    if (wasShown) {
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
    for (const panel of [...panels.values()].filter((panel) => panel !== but)) {
      begin(panel);
    }
  };

  /**
   * An answer says that it is another person, or that keeper is locked. What is shown begins anew; a read
   * under way is repeated once it is over (`doubts`); what lies hidden waits for news, or a lock would be
   * asked about without end.
   */
  const doubt = (but?: Panel) => {
    doubts += 1;
    for (const panel of [...panels.values()].filter((panel) => panel !== but)) {
      if (panel.under?.save === false || panel.stage === "hidden") {
        hide(panel);
      } else {
        begin(panel);
      }
    }
  };

  /** Another person's panel, or another document: nothing from before is good for it. */
  const change = (panel: Panel, turn = panel.turn) => {
    if (held(panel)) {
      lose(panel);
    }
    hide(panel);
    forget(panel);
    panel.typed.clear();
    panel.unsure = false;
    panel.loose = new Set();
    panel.past.add(panel.turn);
    panel.turn = turn;
    // Another person or document: nobody there pressed on what stands there now.
    dropClick(panel);
  };

  /** Rust refused the turn: whose the panel is now has to be asked. */
  const endTurn = (panel: Panel) => {
    change(panel);
    doubt(panel);
    panel.look = panel.bound;
  };

  const isGood = (panel: Panel, turn?: number) => turn === panel.turn && !panel.past.has(turn);

  const setTurn = (panel: Panel, turn: number) => {
    panel.turn = turn;
    panel.past.delete(turn);
  };

  // ---- one request at a time ----

  function next(panel: Panel): void {
    if (panel.under !== null || !isHere(panel)) {
      return;
    }
    if (panel.look || (panel.click?.sent === false && panel.stage === "read")) {
      read(panel, !panel.look);
      return;
    }
    panel.lost = false;
    panel.keep &&= unsaved(panel);
    if (panel.keep && panel.stage !== "read") {
      if (held(panel)) {
        read(panel, false);
      } else {
        giveUp(panel);
      }
    } else if (panel.keep && panel.loose.size === 0) {
      save(panel);
    }
  }

  const giveUp = (panel: Panel) => {
    panel.keep = false;
    panel.tried = panel.edits;
  };

  /** Sends the panel's one request; `over` hears its end where it was not forgotten meanwhile. */
  const send = <K extends "a2ui.typed_get" | "a2ui.typed_keep">(
    panel: Panel,
    operation: K,
    input: A2uiCalls[K]["input"],
    over: (error: unknown, answer: A2uiCalls[K]["output"] | null, request: Request) => void,
  ) => {
    const save = operation === "a2ui.typed_keep";
    const request: Request = { save, turn: panel.turn, tells: panel.tells, doubts };
    panel.under = request;
    const ended = (error: unknown, answer: A2uiCalls[K]["output"] | null) => {
      if (!isHere(panel)) {
        return;
      }
      if (panel.under === request) {
        panel.under = null;
        over(error, answer, request);
      } else {
        late(panel, request, error, answer?.turn);
      }
      next(panel);
      wake();
    };
    let call: Promise<A2uiCalls[K]["output"]>;
    try {
      call = options.call(operation, input);
    } catch (error) {
      call = Promise.reject(error);
    }
    call.then(
      (answer) => ended(null, answer),
      (error: unknown) => ended(error, null),
    );
  };

  /** A forgotten request is over: what it says of a person counts, and nothing else. */
  const late = (panel: Panel, request: Request, error: unknown, turn: number | undefined) => {
    const isNews = turn !== undefined && turn !== panel.turn && !panel.past.has(turn);
    const wasLoose = panel.loose.delete(request);
    if (isNews || isShut(error) || (isTurnOver(error) && isGood(panel, request.turn))) {
      doubt();
    }
    if (wasLoose && panel.stage === "read" && panel.timer === null && !panel.keep) {
      saveLater(panel);
    }
  };

  function read(panel: Panel, forClick: boolean): void {
    panel.look = false;
    send(panel, "a2ui.typed_get", { surface_id: panel.id }, (error, answer, request) => {
      if (answer !== null) {
        show(panel, answer.typed, answer.turn, request.doubts !== doubts);
        return;
      }
      const shut = isShut(error);
      ownerUnknown = isOwnerUnknown(error);
      // Under a lock only the click that asked is dropped: another one waits until the person is back.
      const isDropped = (forClick || !shut) && dropClick(panel, error);
      if (!isDropped && !isLocked(error) && !ownerUnknown && !isNoSurface(error)) {
        options.report("a2ui.typed_get_failed", new Error("a2ui.typed_get failed"));
      }
      // Where a batch named a turn since, or somebody doubted, the question is still open.
      panel.look = shut ? request.tells !== panel.tells : request.doubts !== doubts;
      if (shut) {
        hide(panel);
        doubt(panel);
      } else if (panel.stage === "told" && !panel.unsure && isBlank(panel)) {
        // Typed and emptied again over a text that cannot be read: there is nothing to keep, or to hold a dismissal up for.
        panel.typed.clear();
      }
      if (!panel.look) {
        giveUp(panel);
      }
    });
  }

  const show = (panel: Panel, typed: unknown, turn: number, isDoubted: boolean) => {
    if (panel.turn !== undefined && panel.turn !== turn) {
      change(panel, turn);
      doubt(panel);
    }
    setTurn(panel, turn);
    panel.look = isDoubted;
    if (isDoubted) {
      return;
    }
    endStray(panel);
    const before = screen(panel);
    panel.base = typedLeaves(typed, panel.secrets);
    panel.stage = "read";
    panel.hiddenAt = -1;
    panel.echo = new Map();
    if (!panel.bound && !held(panel)) {
      // Read for whose it is, and not for a text: there is no field to show it in.
      panel.base = new Map();
      panel.typed.clear();
      panel.stage = "told";
    }
    if (!sameLeaves(before, screen(panel))) {
      redraw(panel);
    }
    if (held(panel) && panel.timer === null && !panel.keep) {
      saveLater(panel);
    }
    const { click } = panel;
    if (click?.sent === false) {
      if (sameJson(click.components, panel.components)) {
        click.sent = true;
        clearTimeout(click.timer);
        click.send(turn, (error) => clicked(panel, click, error));
      } else {
        dropClick(panel, new Error("a2ui: the panel was drawn anew"));
      }
    }
  };

  function save(panel: Panel): void {
    const { edits, unsure, turn } = panel;
    const text = wanted(panel);
    panel.keep = false;
    panel.unsure = true;
    stopTimer(panel);
    const input = { typed: Object.fromEntries(text), turn: turn as number };
    send(panel, "a2ui.typed_keep", { surface_id: panel.id, ...input }, (error, answer) => {
      ownerUnknown = isOwnerUnknown(error);
      if (answer !== null) {
        // A field may have become secret since it was sent.
        panel.base = open(panel, text);
        panel.unsure = false;
        for (const [pointer, { edit }] of panel.typed) {
          if (edit <= edits) {
            panel.typed.delete(pointer);
          }
        }
        // What was changed meanwhile follows at once: a field that was emptied is not left on the disk.
        panel.keep = held(panel);
        return;
      }
      trouble(panel);
      if (panel.edits === edits) {
        giveUp(panel);
      }
      if (isLocked(error) || ownerUnknown) {
        // Refused before anything was written. The text stays where the person sees it.
        panel.unsure = unsure;
      } else if (isTurnOver(error)) {
        endTurn(panel);
      } else if (isNoSurface(error)) {
        lose(panel);
        panel.typed.clear();
        panel.base = new Map();
        panel.unsure = false;
      } else {
        options.report("a2ui.typed_keep_failed", new Error("a2ui.typed_keep failed"));
      }
    });
  }

  /** What came of a click that was sent. */
  const clicked = (panel: Panel, click: Waiting, error: unknown) => {
    if (!isHere(panel) || !isGood(panel, click.turn)) {
      return;
    }
    if (isTurnOver(error)) {
      endTurn(panel);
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
      if (held(panel)) {
        options.onBegan?.();
        panel.keep = panel.stage === "read";
      }
    }
    next(panel);
    wake();
  };

  // ---- what the mirror tells ----

  const define = (panel: Panel, { components, catalogKnown }: Entry) => {
    const former = panel.secret;
    panel.secret = secretDraftPathsOf(components);
    // A field that became secret, or is none any more, begins empty.
    const turned = new Set([...former, ...panel.secret]);
    for (const path of turned) {
      panel.secrets.add(path);
      if (former.has(path) && panel.secret.has(path)) {
        turned.delete(path);
      }
    }
    const { base, typed, aside, stray, echo, click } = panel;
    for (const layer of [base, typed, aside, stray, echo, click?.leaves ?? new Map()]) {
      for (const pointer of [...layer.keys()].filter((at) => isSecretLeaf(at, turned))) {
        layer.delete(pointer);
      }
    }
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
    setTurn(panel, turn);
    if (panel.stage === "hidden") {
      endStray(panel);
      forget(panel);
      panel.stage = "told";
    }
  };

  /** After a batch: a panel that is read already is read again only where it was drawn anew. */
  const lookAfter = (panel: Panel, isDrawnAnew: boolean) => {
    const wasKnown = panel.stage === "hidden" && panel.turn !== undefined;
    panel.look ||=
      panel.stage === "read"
        ? panel.bound && isDrawnAnew
        : panel.under === null && (panel.bound || held(panel) || wasKnown);
    next(panel);
  };

  /** Whether a flush has something to do for the panel, or to wait for. */
  const isOpen = (panel: Panel) => unsaved(panel) && panel.tried !== panel.edits;

  return {
    /** A batch drew the panel; called before the page shows it. `turn` as the batch said, or not. */
    drawn(
      surfaceId: string,
      entry: Entry,
      said: { turn: number | undefined; defined: boolean; opening: boolean },
    ) {
      const former = panels.get(surfaceId);
      const panel = former ?? newPanel(surfaceId);
      panels.set(surfaceId, panel);
      if (said.defined || former === undefined) {
        define(panel, entry);
      }
      tell(panel, said.turn, said.opening);
      if (said.turn === undefined) {
        // A panel without a field asks too: it may be the only one that hears of a lock.
        panel.look = panel.bound || panel.turn !== undefined;
      } else if (!panel.bound && panel.under?.save === false) {
        forget(panel);
      }
      lookAfter(panel, said.defined || said.opening);
    },
    /** A batch came that waits for the panel's state: only whose the panel is counts of it. */
    waits(surfaceId: string, turn: number | undefined) {
      const panel = panels.get(surfaceId);
      if (panel !== undefined) {
        tell(panel, turn, true);
        next(panel);
      }
    },
    /** That wait is over, however it ended. `entry` where the panel was defined anew by it. */
    waited(surfaceId: string, entry?: Entry) {
      const panel = panels.get(surfaceId);
      if (panel !== undefined) {
        if (entry !== undefined) {
          define(panel, entry);
        }
        lookAfter(panel, entry !== undefined);
      }
    },
    gone(surfaceId: string) {
      const panel = panels.get(surfaceId);
      if (panel !== undefined) {
        if (unsaved(panel)) {
          lose(panel);
        }
        stopTimer(panel);
        clearTimeout(panel.click?.timer);
        panels.delete(surfaceId);
        wake();
      }
    },
    /** It may be another person: every panel begins anew, but for `surfaceId`. */
    anew(surfaceId?: string) {
      anew(surfaceId === undefined ? undefined : panels.get(surfaceId));
    },
    /** The last turn known of the panel. */
    turnOf: (surfaceId: string) => panels.get(surfaceId)?.turn,
    /** The page's draft, typed over the one of `generation`: over an older one nothing was typed. */
    remember(surfaceId: string, value: unknown, generation?: number) {
      const panel = panels.get(surfaceId);
      if (panel === undefined || (generation ?? Infinity) < (generations.get(surfaceId) ?? 0)) {
        return;
      }
      const before = screen(panel);
      const after = leavesOf(value);
      const changes: Leaves = new Map();
      for (const [pointer, now] of after) {
        const isEcho = generation === undefined && panel.echo.get(pointer) === now;
        if (!isEcho && !(before.has(pointer) && before.get(pointer) === now)) {
          changes.set(pointer, now ?? null);
        }
      }
      for (const pointer of filled(before).keys()) {
        if (!after.has(pointer)) {
          changes.set(pointer, undefined);
        }
      }
      panel.edits += changes.size > 0 ? 1 : 0;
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
        const sent = panel.click?.leaves ?? new Map();
        for (const at of [...sent.keys()].filter((at) => overlaps(at, pointer))) {
          sent.delete(at);
        }
      }
      if (unsaved(panel)) {
        saveLater(panel);
      } else {
        stopTimer(panel);
      }
    },
    /** The draft on the screen, `undefined` where it is empty. */
    draft(surfaceId: string): unknown {
      const panel = panels.get(surfaceId);
      return panel && draftOf(panel);
    },
    /** How often the draft was changed from here. */
    generation: (surfaceId: string) => generations.get(surfaceId) ?? 0,
    onDraft(surfaceId: string, listener: DraftListener) {
      const set = listeners.get(surfaceId) ?? new Set<DraftListener>();
      listeners.set(surfaceId, set.add(listener));
      return () => {
        set.delete(listener);
      };
    },
    /** `"free"`: none of the text is in it. `"refused"`: whose the text is, is not known. */
    click(surfaceId: string, click: TypedClick): "free" | "waits" | "refused" {
      const panel = panels.get(surfaceId);
      const shown = panel && open(panel, filled(screen(panel)));
      const sent = panel && shown && sentLeaves(panel.components, click, shown);
      if (!panel || !shown || !sent) {
        return "free";
      }
      const { turn, components, stage } = panel;
      if (stage !== "read" || turn === undefined) {
        return "refused";
      }
      const leaves = new Map([...shown].filter(([pointer]) => sent.has(pointer)));
      const waits: Waiting = { ...click, turn, components, leaves, sent: false };
      panel.click = waits;
      waits.timer = setTimeout(() => {
        if (panel.click === waits) {
          dropClick(panel, new Error("a2ui.action_emit waited too long"));
        }
      }, A2UI_CLICK_WAIT_MS);
      next(panel);
      return "waits";
    },
    pending(surfaceId: string): boolean {
      const panel = panels.get(surfaceId);
      return panel !== undefined && (panel.lost || unsaved(panel));
    },
    /** The panels with typing that is not durably confirmed. It writes nothing. */
    notKept: (): readonly string[] => [...panels.values()].filter(unsaved).map(({ id }) => id),
    /** Saves now, one panel or all; whether Rust has everything, and nothing was lost meanwhile. */
    async flush(surfaceId?: string): Promise<boolean> {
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
    /** Whether the last refusal was that this device does not know who is signed in. */
    ownerUnknown: () => ownerUnknown,
    dispose() {
      disposed = true;
      for (const panel of panels.values()) {
        stopTimer(panel);
        clearTimeout(panel.click?.timer);
      }
      panels.clear();
      listeners.clear();
      wake();
    },
  };
}
