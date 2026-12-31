/**
 * The webview's mirror of A2UI surfaces (A2UI/AD-12, INV-4, INV-5).
 *
 * Rust's `keeper-a2ui` owns every surface: its definition, its `/state`, its revisions and its action
 * log. The mirror only applies the batches Rust streams, and only at `/state`. It merges nothing, and
 * a click becomes exactly one `a2ui.action_emit` call. What a person types lives under `/draft`, which
 * no batch touches: `a2ui/typed.ts` holds it, saves it and says whose it is, and the mirror tells it of
 * every batch before anybody draws the panel with it.
 *
 * A batch is applied whole or refused whole (I1): one refusal records one error, changes nothing and
 * notifies no listener. The checks here are a second line behind `keeper-a2ui` (A2UI/AD-6), and
 * the catalog's are the renderer's (`src/components/a2ui/surface-session.ts`).
 *
 * This module imports no `@a2ui/*`: only `src/components/a2ui/**` may (A2UI/AD-13).
 */

import { useStore } from "zustand";
import { createStore, type StoreApi } from "zustand/vanilla";
import { reportFrontendError } from "@/lib/crash-report";
import type { A2uiBatchVm } from "@/lib/ipc/gen/A2uiBatchVm";
import type { A2uiMessage } from "@/lib/ipc/gen/A2uiMessage";
import type { A2uiPanelOrigin } from "@/lib/ipc/gen/A2uiPanelOrigin";
import type { A2uiSaveAsk } from "@/lib/ipc/gen/A2uiSaveAsk";
import { createTypedText, isLocked, isTurnOver } from "@/lib/stores/a2ui/typed";
import {
  formatPointer,
  getAt,
  hasForbiddenSegment,
  isRecord,
  jsonClone,
  PointerWriteError,
  parsePointer,
  sameJson,
  setAt,
} from "@/lib/stores/a2ui-pointer";
import {
  A2UI_KNOWN_CATALOG_IDS,
  type A2uiStateGetOutput,
  type A2uiTransport,
} from "@/lib/stores/a2ui-transport";
import A2UI_LIMITS from "../../../syncular/limits.json";

export {
  draftContainerKindsOf,
  isNumericDraftRoot,
  mixedDraftContainersOf,
  prepareSurfaceDraft,
} from "@/lib/stores/a2ui/draft-shape";
export { A2UI_TYPED_DEBOUNCE_MS } from "@/lib/stores/a2ui/typed";
export {
  draftToTyped,
  isSecretA2uiComponent,
  secretDraftPathsOf,
  typedToDraft,
} from "@/lib/stores/a2ui/typed-draft";

/** The surface id grammar every layer enforces (A2UI/AD-6). */
export const A2UI_SURFACE_ID_PATTERN = /^[a-z][a-z0-9_]{2,55}$/;

/** How many recorded errors the mirror keeps, newest last. */
const ERRORS_KEPT = 100;

const OPS = ["createSurface", "updateComponents", "updateDataModel", "deleteSurface"] as const;
type Op = (typeof OPS)[number];

/** Why the mirror refused a batch or could not do something. */
export type A2uiMirrorErrorCode =
  | "INVALID_SURFACE_ID"
  | "BATCH_REFUSED"
  | "DISALLOWED_MESSAGE"
  | "SURFACE_MISMATCH"
  | "UNKNOWN_SURFACE"
  | "SEND_DATA_MODEL_REFUSED"
  | "CATALOG_UNKNOWN"
  | "A11Y_LABEL_REFUSED"
  | "LIMIT_EXCEEDED"
  | "OUTSIDE_STATE"
  | "FORBIDDEN_SEGMENT"
  | "RESYNC_FAILED"
  | "ACTION_FAILED"
  | "RENDER_FAILED"
  | "CATALOG_REFUSED";

/** One surface as the mirror holds it. */
export interface A2uiSurfaceEntry {
  surfaceId: string;
  /** The title the last batch that carried one named; `null` until then (3.1b's chrome). */
  title: string | null;
  /** The last revision applied. */
  revision: number;
  catalogId: string;
  /**
   * Whether this renderer draws the surface: `catalogId` is one of this keeper's (`keeper:a2ui/v1`,
   * `keeper:graph/v1`) and its batch did not say `newerCatalog` (a digest Rust does not know). When
   * not, keeper needs an update.
   */
  catalogKnown: boolean;
  /**
   * The declared slot the surface asks for (RJ/AD-7), as its last definition batch said; `null`
   * for none: such a surface opens in the Panel Strip.
   */
  slot: string | null;
  /**
   * No agent can hear of a click on it: the person restored it from a saved state, or it came from
   * another device (D-125). Its buttons rest, and no action is sent. As the last definition batch said.
   */
  unheard: boolean;
  /**
   * Who drew it, as it was told (A2UI/AD-19), as its last definition batch said; `null`: not known.
   * For a person to read: nothing is decided by it.
   */
  origin: A2uiPanelOrigin | null;
  /**
   * What stands there came from a saved state, beside or in the panel's own place: `origin` is then
   * what that saved state says, and T3 told nothing of it.
   */
  fromSaved: boolean;
  /**
   * Standing ask by this panel's agent that the person save it (Story 3.1, A2UI/AD-17, AD-20).
   * In memory alone on this device, cleared by saving, `Not now`, restore, or dismissal.
   */
  saveAsk: A2uiSaveAsk | null;
  /** How many definitions (`updateComponents`) have been applied. */
  definitionRev: number;
  components: readonly Record<string, unknown>[];
  /** The value at `/state`. */
  state: unknown;
  /** The action awaiting its answer; buttons stay disabled while it is set (I5). */
  pendingActionId: string | null;
  /** A revision went missing and `a2ui.state_get` has not answered yet. */
  resyncing: boolean;
}

export interface A2uiMirrorError {
  surfaceId: string | null;
  code: A2uiMirrorErrorCode;
  message: string;
}

export interface A2uiMirrorState {
  surfaces: Readonly<Record<string, A2uiSurfaceEntry>>;
  errors: readonly A2uiMirrorError[];
  /**
   * Whether the subscription {@link A2uiMirror.start} opened has delivered its opening: one full
   * batch per surface live then. Entries present when it turns `true` were already there; anything
   * after is a live change (the opener in `a2ui-app.ts` reads this boundary).
   */
  opened: boolean;
  /**
   * Whether the subscription {@link A2uiMirror.start} opened failed to start (the transport called
   * its `onFailed`): no opening will come, so a panel waiting for one says so instead of "Reading…".
   */
  subscribeFailed: boolean;
}

/** When a batch was received, handed to listeners so a paint can be timed (REQ-23). */
export interface A2uiListenMeta {
  revision: number;
  receivedAt: number;
}

export type A2uiListener = (messages: readonly A2uiMessage[], meta: A2uiListenMeta) => void;

/** One painted revision: `ms` from receipt to paint, `paintedAtMs` wall time (REQ-23). */
export interface A2uiPaintRecord {
  surfaceId: string;
  revision: number;
  ms: number;
  paintedAtMs: number;
}

export interface A2uiActionRequest {
  event: string;
  sourceComponentId: string;
  context: unknown;
}

export interface A2uiMirrorOptions {
  /** Where a recorded error is reported; `reportFrontendError` (`keeper.log`) by default. */
  report?: (source: string, error: Error) => void;
  /** Where a paint record goes; nowhere by default ({@link logA2uiPaint} writes the log line). */
  onPaint?: (record: A2uiPaintRecord) => void;
  /** A monotonic clock in milliseconds; `performance.now` by default. */
  now?: () => number;
  /** There is typed text that Rust does not have yet, or a sent one that it has to let go. */
  onTypedBegan?: () => void;
  /** Typed text that Rust did not confirm is gone from here: its panel went, or another person came. */
  onTypedLost?: () => void;
}

export interface A2uiMirror {
  readonly store: StoreApi<A2uiMirrorState>;
  /**
   * Subscribes to the transport once; a second call returns the same stop. The state's `opened`
   * turns `true` when the transport says its opening batches are in, and back on the stop.
   */
  start(): () => void;
  /** Applies one batch; what the transport's subscription calls. */
  receive(batch: A2uiBatchVm): void;
  /**
   * Drops a surface the store says it does not hold (Dismiss answered `a2ui_unknown_surface`): an
   * entry left behind when its `deleteSurface` batch was lost, as after a lagging stream reopened.
   */
  forget(surfaceId: string): void;
  /** The messages that draw the surface as it stands; `[]` when unknown or not drawable. */
  replay(surfaceId: string): A2uiMessage[];
  listen(surfaceId: string, listener: A2uiListener): () => void;
  /** Called when `/draft` on the screen became another one, and not by the person's hand. */
  onDraftHydrated(surfaceId: string, listener: (draft: unknown) => void): () => void;
  /**
   * Emits a click; `false` when the surface is gone, an action is still pending, no agent would hear of
   * it, or it holds typed text and it is not known yet whose that is.
   */
  emitAction(surfaceId: string, request: A2uiActionRequest): boolean;
  /** `/draft` as the page has it now, typed over the draft of that {@link draftGeneration}. */
  rememberDraft(surfaceId: string, value: unknown, sourceDraftGen?: number): void;
  /** How often {@link onDraftHydrated} was called for `surfaceId`. */
  draftGeneration(surfaceId: string): number;
  draft(surfaceId: string): unknown;
  /**
   * Whether the last answer was a refusal because this device does not know who is signed in. That may last
   * for as long as its secret store does not answer, and so is no reason to hold a person up.
   */
  typedOwnerUnknown(): boolean;
  /** Whether there is typed text of `surfaceId` that Rust has not confirmed. */
  hasPendingTyped(surfaceId: string): boolean;
  /** It may be another person: every panel hides its draft until Rust says whose it is. */
  invalidateAccount(): void;
  /**
   * Saves typed text at once, of `surfaceId` or of every surface. Whether Rust confirmed all of it and
   * none was lost meanwhile; what it did not take stays on the screen.
   */
  flushTyped(surfaceId?: string): Promise<boolean>;
  /** The panels with typing that is not durably confirmed, as {@link flushTyped} would find them now. It writes nothing. */
  typedNotKept(): readonly string[];
  recordError(surfaceId: string | null, code: A2uiMirrorErrorCode, message: string): void;
  reportPaint(painted: { surfaceId: string; revision: number; receivedAt: number }): void;
  dispose(): void;
}

class Refusal {
  constructor(
    readonly code: A2uiMirrorErrorCode,
    readonly message: string,
  ) {}
}

const utf8 = new TextEncoder();

/** The first string (key or value) longer than the bound in UTF-8 bytes, or `null`. */
function overlongString(value: unknown, maxBytes: number): string | null {
  const stack: unknown[] = [value];
  while (stack.length > 0) {
    const item = stack.pop();
    if (typeof item === "string") {
      // A string is at most three UTF-8 bytes per UTF-16 unit; skip the encoding when it cannot exceed.
      if (item.length * 3 > maxBytes && utf8.encode(item).byteLength > maxBytes) {
        return item;
      }
    } else if (Array.isArray(item)) {
      // One push per item: spreading a large array into `push` overflows the engine's argument
      // limit (JSC caps it near 65,536) with a RangeError.
      for (let index = 0; index < item.length; index += 1) {
        stack.push(item[index]);
      }
    } else if (isRecord(item)) {
      for (const [key, child] of Object.entries(item)) {
        stack.push(key, child);
      }
    }
  }
  return null;
}

/** Whether a component overrides its accessible name (C2): legacy bare key or `@accessibility`. */
function overridesLabel(component: Record<string, unknown>): boolean {
  return ["accessibility", "@accessibility"].some((key) => {
    const a11y = component[key];
    return isRecord(a11y) && Object.getOwnPropertyDescriptor(a11y, "label") !== undefined;
  });
}

/** A thrown value's message. */
function messageOf(error: unknown): string {
  return error instanceof Error ? error.message : String(error);
}

/** Why an unexpected throw refused a batch, for the log. */
function unexpected(error: unknown): string {
  return `applying it failed unexpectedly: ${messageOf(error)}`;
}

/** Why the mirror marks a surface's catalog unknown, for its `CATALOG_UNKNOWN` record. */
function unknownCatalog(catalogId: string): string {
  return A2UI_KNOWN_CATALOG_IDS.includes(catalogId)
    ? `The surface is drawn from a newer ${catalogId} than this keeper's.`
    : `The surface is drawn from ${catalogId}; this keeper draws ${A2UI_KNOWN_CATALOG_IDS.join(" and ")}.`;
}

/** Whether a batch carries what `a2ui.state_get` cannot answer: a definition. */
function definesSurface(batch: A2uiBatchVm): boolean {
  return (batch.messages as unknown[]).some(
    (message) => isRecord(message) && ("createSurface" in message || "updateComponents" in message),
  );
}

function createsSurface(batch: A2uiBatchVm): boolean {
  return (batch.messages as unknown[]).some(
    (message) => isRecord(message) && "createSurface" in message,
  );
}

/** Whose the panel is, as the batch says it: `undefined` where nobody is known (`a2ui/typed.ts`). */
function turnOf(batch: A2uiBatchVm): number | undefined {
  const { turn } = batch;
  return typeof turn === "number" && Number.isSafeInteger(turn) && turn > 0 ? turn : undefined;
}

/** Validate `batch.saveAsk` when present; returns `null` when absent. */
function saveAskOf(batch: A2uiBatchVm): A2uiSaveAsk | null {
  const raw: unknown = batch.saveAsk;
  if (raw === undefined) return null;
  if (
    !isRecord(raw) ||
    typeof raw.seq !== "number" ||
    !Number.isSafeInteger(raw.seq) ||
    raw.seq < 1 ||
    (raw.name !== undefined && typeof raw.name !== "string")
  ) {
    throw new Refusal("BATCH_REFUSED", "saveAsk is malformed.");
  }
  if (raw.name !== undefined && overlongString(raw.name, A2UI_LIMITS.a2uiStringMaxBytes) !== null) {
    throw new Refusal("LIMIT_EXCEEDED", "saveAsk.name exceeds string byte limit.");
  }
  return raw.name === undefined ? { seq: raw.seq } : { seq: raw.seq, name: raw.name };
}

/** The index of the batch's last `deleteSurface` message, or `-1`. */
function lastDeletion(batch: A2uiBatchVm): number {
  const messages = batch.messages as unknown[];
  for (let index = messages.length - 1; index >= 0; index -= 1) {
    const message = messages[index];
    if (isRecord(message) && "deleteSurface" in message) {
      return index;
    }
  }
  return -1;
}

/** The one op of a message, checked against the batch's surface. */
function opOf(message: unknown, surfaceId: string): { op: Op; body: Record<string, unknown> } {
  if (!isRecord(message)) {
    throw new Refusal("BATCH_REFUSED", "A message is not an object.");
  }
  const keys = Object.keys(message).filter((key) => key !== "version");
  const op = keys[0];
  if (keys.length !== 1 || op === undefined || !(OPS as readonly string[]).includes(op)) {
    throw new Refusal(
      "DISALLOWED_MESSAGE",
      `A message must carry exactly one of ${OPS.join(", ")}.`,
    );
  }
  if (message.version !== "1.0") {
    throw new Refusal("BATCH_REFUSED", "A message must name A2UI version 1.0.");
  }
  const body = message[op];
  if (!isRecord(body)) {
    throw new Refusal("BATCH_REFUSED", `${op} is not an object.`);
  }
  if (body.surfaceId !== surfaceId) {
    throw new Refusal("SURFACE_MISMATCH", `${op} names another surface than its batch.`);
  }
  return { op: op as Op, body };
}

/** The `/state` segments a data-model path writes, or a refusal. */
function statePath(path: unknown): string[] {
  if (typeof path !== "string") {
    throw new Refusal(
      "OUTSIDE_STATE",
      "updateDataModel names no path; the webview writes only /state.",
    );
  }
  const segments = parsePointer(path);
  if (segments === null) {
    throw new Refusal("OUTSIDE_STATE", "updateDataModel's path is not a JSON pointer.");
  }
  if (hasForbiddenSegment(segments)) {
    throw new Refusal("FORBIDDEN_SEGMENT", "updateDataModel's path has a forbidden segment.");
  }
  if (segments[0] !== "state") {
    throw new Refusal("OUTSIDE_STATE", "updateDataModel may write only /state.");
  }
  return segments.slice(1);
}

/** 26 Crockford base-32 characters: 48 bits of `Date.now()`, then 80 random bits. */
export function newActionId(): string {
  const alphabet = "0123456789ABCDEFGHJKMNPQRSTVWXYZ";
  let time = Date.now();
  let head = "";
  for (let i = 0; i < 10; i += 1) {
    head = alphabet[time % 32] + head;
    time = Math.floor(time / 32);
  }
  const random = new Uint8Array(16);
  crypto.getRandomValues(random);
  let tail = "";
  for (const byte of random) {
    tail += alphabet[byte % 32];
  }
  return head + tail;
}

/**
 * The paint log line, for a caller that opts in by passing it as `onPaint` (a timing harness, the
 * dev probe). Not on by default and not behind a build flag: `no-user-agent-gating.test.ts` keeps
 * build-time feature gating out of `src/`.
 */
export function logA2uiPaint(record: A2uiPaintRecord): void {
  console.info(
    `a2ui.paint surface=${record.surfaceId} revision=${record.revision} ms=${record.ms.toFixed(1)} paintedAtMs=${record.paintedAtMs}`,
  );
}

function defaultReport(source: string, error: Error): void {
  reportFrontendError(source, error, null);
}

export function createA2uiMirror(
  transport: A2uiTransport,
  options: A2uiMirrorOptions = {},
): A2uiMirror {
  const report = options.report ?? defaultReport;
  const onPaint = options.onPaint ?? (() => undefined);
  const now = options.now ?? (() => performance.now());
  const store = createStore<A2uiMirrorState>(() => ({
    surfaces: {},
    errors: [],
    opened: false,
    subscribeFailed: false,
  }));
  const typed = createTypedText({
    call: (operation, input) => transport.call(operation, input),
    report,
    onBegan: options.onTypedBegan,
    onLost: options.onTypedLost,
  });
  const listeners = new Map<string, Set<A2uiListener>>();
  const buffers = new Map<string, A2uiBatchVm[]>();
  /** The `a2ui.state_get` under way, by surface; the answer of another one is too late. */
  const resyncs = new Map<string, object>();
  let stop: (() => void) | null = null;
  let disposed = false;

  const recordError = (surfaceId: string | null, code: A2uiMirrorErrorCode, message: string) => {
    store.setState((state) => ({
      errors: [...state.errors, { surfaceId, code, message }].slice(-ERRORS_KEPT),
    }));
    report(`a2ui.${code.toLowerCase()}`, new Error(`${code}: ${message}`));
  };

  const setEntry = (surfaceId: string, entry: A2uiSurfaceEntry | null) => {
    store.setState((state) => {
      const surfaces = { ...state.surfaces };
      if (entry === null) {
        delete surfaces[surfaceId];
      } else {
        surfaces[surfaceId] = entry;
      }
      return { surfaces };
    });
  };

  const pendingOf = (surfaceId: string) =>
    store.getState().surfaces[surfaceId]?.pendingActionId ?? null;

  const syncAsk = (surfaceId: string, entry: A2uiSurfaceEntry, ask: A2uiSaveAsk | null) => {
    const next = entry.unheard ? null : ask;
    if (!sameJson(entry.saveAsk, next)) setEntry(surfaceId, { ...entry, saveAsk: next });
  };

  const notify = (surfaceId: string, messages: readonly A2uiMessage[], meta: A2uiListenMeta) => {
    for (const listener of [...(listeners.get(surfaceId) ?? [])]) {
      try {
        listener(messages, meta);
      } catch (error) {
        report("a2ui.listener_failed", error instanceof Error ? error : new Error(String(error)));
      }
    }
  };

  /**
   * Checks and applies a batch's messages to a copy of the entry; a refusal throws and nothing is
   * kept. `definitionsOnly` keeps only what `a2ui.state_get` cannot answer, for a batch the
   * resync's state already covers.
   */
  const applyMessages = (
    batch: A2uiBatchVm,
    current: A2uiSurfaceEntry | null,
    definitionsOnly: boolean,
  ): { entry: A2uiSurfaceEntry | null; applied: A2uiMessage[]; catalogUnknown: boolean } => {
    const validAsk = saveAskOf(batch);
    if (overlongString([batch.title, batch.messages], A2UI_LIMITS.a2uiStringMaxBytes) !== null) {
      throw new Refusal(
        "LIMIT_EXCEEDED",
        `A string is longer than ${A2UI_LIMITS.a2uiStringMaxBytes} UTF-8 bytes.`,
      );
    }
    let entry = current;
    let catalogUnknown = false;
    const applied: A2uiMessage[] = [];
    for (const message of batch.messages as unknown[]) {
      const { op, body } = opOf(message, batch.surfaceId);
      if (definitionsOnly && op === "updateDataModel") {
        continue;
      }
      if (op === "createSurface") {
        if (body.sendDataModel === true) {
          throw new Refusal(
            "SEND_DATA_MODEL_REFUSED",
            "createSurface asks for the data model on every action; actions send bound context only.",
          );
        }
        if (typeof body.catalogId !== "string") {
          throw new Refusal("BATCH_REFUSED", "createSurface names no catalog.");
        }
        // Rust decides whether this keeper draws the surface (INV-4): its catalog id, and its
        // digest, which only Rust reads and which reaches the webview as `newerCatalog`.
        const catalogKnown =
          A2UI_KNOWN_CATALOG_IDS.includes(body.catalogId) && batch.newerCatalog !== true;
        catalogUnknown = catalogUnknown || !catalogKnown;
        entry = {
          surfaceId: batch.surfaceId,
          title: entry?.title ?? null,
          revision: entry?.revision ?? 0,
          catalogId: body.catalogId,
          catalogKnown,
          slot: entry?.slot ?? null,
          unheard: entry?.unheard ?? false,
          origin: entry?.origin ?? null,
          fromSaved: entry?.fromSaved ?? false,
          saveAsk: entry?.saveAsk ?? null,
          definitionRev: entry?.definitionRev ?? 0,
          // Nothing of a surface this keeper cannot draw is kept to draw.
          components: catalogKnown ? (entry?.components ?? []) : [],
          state: entry?.state ?? {},
          pendingActionId: entry?.pendingActionId ?? null,
          resyncing: entry?.resyncing ?? false,
        };
      } else if (entry === null) {
        throw new Refusal("UNKNOWN_SURFACE", `${op} names a surface this webview does not hold.`);
      } else if (op === "updateComponents") {
        const components = body.components;
        if (!Array.isArray(components) || !components.every(isRecord)) {
          throw new Refusal("BATCH_REFUSED", "updateComponents' components are not objects.");
        }
        if (components.some(overridesLabel)) {
          throw new Refusal(
            "A11Y_LABEL_REFUSED",
            "A component overrides its accessibility label; its visible text is its name.",
          );
        }
        if (components.length > A2UI_LIMITS.a2uiMaxComponents) {
          throw new Refusal(
            "LIMIT_EXCEEDED",
            `A surface holds at most ${A2UI_LIMITS.a2uiMaxComponents} components.`,
          );
        }
        entry = {
          ...entry,
          // A surface this keeper cannot draw keeps none, whatever a batch carries.
          components: entry.catalogKnown
            ? (jsonClone(components) as Record<string, unknown>[])
            : [],
          definitionRev: entry.definitionRev + 1,
        };
      } else if (op === "updateDataModel") {
        const segments = statePath(body.path);
        const value = jsonClone(body.value) ?? null;
        if (segments.length === 0 && !isRecord(value)) {
          throw new Refusal("OUTSIDE_STATE", "/state is replaced only by an object.");
        }
        let state: unknown;
        try {
          state = segments.length === 0 ? value : setAt(entry.state, segments, value);
        } catch (error) {
          if (error instanceof PointerWriteError) {
            throw new Refusal(
              "OUTSIDE_STATE",
              `updateDataModel cannot write there: ${error.message}`,
            );
          }
          throw error;
        }
        entry = { ...entry, state };
        const parent = segments.slice(0, -1);
        const parentValue = segments.length > 0 ? getAt(state, parent) : undefined;
        if (value === null && Array.isArray(parentValue)) {
          // The store splices a deleted array item out; `@a2ui/web_core`'s `DataModel` would
          // leave an `undefined` hole at that index instead. The renderer gets the whole array, so
          // both hold the same list.
          applied.push({
            version: "1.0",
            updateDataModel: {
              surfaceId: batch.surfaceId,
              path: formatPointer(["state", ...parent]),
              value: jsonClone(parentValue),
            },
          } as A2uiMessage);
          continue;
        }
      } else {
        entry = null;
      }
      applied.push(jsonClone(message) as A2uiMessage);
    }
    if (entry !== null && typeof batch.title === "string") {
      entry = { ...entry, title: batch.title };
    }
    // A batch that carries a definition says the surface's slot, whether anybody hears of it, who
    // drew it, and any standing save ask, by their absence too; one that carries only `/state` keeps
    // what the surface had.
    if (entry !== null && definesSurface(batch)) {
      const slot = typeof batch.slot === "string" && batch.slot !== "" ? batch.slot : null;
      const unheard = batch.unheard === true;
      entry = {
        ...entry,
        slot,
        unheard,
        origin: batch.origin ?? null,
        fromSaved: batch.fromSaved === true,
        saveAsk: unheard ? null : validAsk,
      };
    }
    return { entry, applied, catalogUnknown };
  };

  /** Whether an opening's full snapshot is another document than the entry held at its revision. */
  const replaces = (batch: A2uiBatchVm, entry: A2uiSurfaceEntry): boolean => {
    let next: A2uiSurfaceEntry | null;
    try {
      next = applyMessages(batch, null, false).entry;
    } catch {
      // It is refused where it is committed. The former panel's text goes all the same.
      return true;
    }
    const drawn = ({
      title,
      catalogId,
      catalogKnown,
      slot,
      unheard,
      origin,
      fromSaved,
      components,
      state,
    }: A2uiSurfaceEntry) => [
      next?.title === null ? null : title,
      catalogId,
      catalogKnown,
      slot,
      unheard,
      origin,
      fromSaved,
      components,
      state,
    ];
    return next === null || !sameJson(drawn(next), drawn(entry));
  };

  /** Takes a surface away, with what waited for it and what was typed on it. */
  const drop = (surfaceId: string) => {
    typed.gone(surfaceId);
    buffers.delete(surfaceId);
    resyncs.delete(surfaceId);
    setEntry(surfaceId, null);
  };

  /** Drops a surface Rust does not hold any more, though no batch said so. */
  const detach = (surfaceId: string) => {
    const revision = store.getState().surfaces[surfaceId]?.revision;
    drop(surfaceId);
    if (revision !== undefined) {
      notify(surfaceId, [{ version: "1.0", deleteSurface: { surfaceId } }], {
        revision,
        receivedAt: now(),
      });
    }
  };

  /** Applies a batch whose revision follows the entry's (or creates one); refusals are recorded. */
  const commit = (batch: A2uiBatchVm, receivedAt: number, opening = false) => {
    const current = store.getState().surfaces[batch.surfaceId] ?? null;
    let result: ReturnType<typeof applyMessages>;
    try {
      result = applyMessages(batch, current, false);
    } catch (error) {
      // Anything else that throws refuses this batch too: it never escapes into the channel.
      if (error instanceof Refusal) {
        recordError(batch.surfaceId, error.code, error.message);
      } else {
        recordError(batch.surfaceId, "BATCH_REFUSED", unexpected(error));
      }
      return;
    }
    const { revision } = batch;
    if (result.entry === null) {
      drop(batch.surfaceId);
    } else {
      const said = { turn: turnOf(batch), defined: definesSurface(batch), opening };
      typed.drawn(batch.surfaceId, result.entry, said);
      // Another person ends a click that waited, so what the entry says of one is read after that.
      const pendingActionId = pendingOf(batch.surfaceId);
      setEntry(batch.surfaceId, { ...result.entry, revision, pendingActionId });
    }
    if (result.catalogUnknown && result.entry !== null && !result.entry.catalogKnown) {
      recordError(batch.surfaceId, "CATALOG_UNKNOWN", unknownCatalog(result.entry.catalogId));
    }
    if (result.applied.length > 0) {
      notify(batch.surfaceId, result.applied, { revision, receivedAt });
    }
  };

  /**
   * The resync's failure: the entry stops waiting. A buffered deletion still applies, so a surface
   * deleted meanwhile does not stay on screen, and every batch after it goes through
   * {@link receive} as the new surface's. Without one, nothing buffered is applied — a definition
   * drawn over a `/state` from before the gap would pair the two wrongly — and the definitions stay
   * buffered for the next gap's `a2ui.state_get`, whose answer covers every `/state` batch received
   * before it was asked.
   */
  const resyncFailed = (surfaceId: string, message: string) => {
    const buffered = buffers.get(surfaceId) ?? [];
    buffers.delete(surfaceId);
    const entry = store.getState().surfaces[surfaceId];
    if (entry !== undefined) {
      setEntry(surfaceId, { ...entry, resyncing: false });
    }
    recordError(surfaceId, "RESYNC_FAILED", message);
    let deleted = -1;
    for (let index = buffered.length - 1; index >= 0 && deleted < 0; index -= 1) {
      const batch = buffered[index];
      if (batch !== undefined && lastDeletion(batch) >= 0) {
        deleted = index;
      }
    }
    if (deleted < 0) {
      const lastEmpty = buffered.reduce(
        (found, batch, index) => (batch.messages.length === 0 ? index : found),
        -1,
      );
      const kept = buffered.filter((batch, index) => definesSurface(batch) || index === lastEmpty);
      if (kept.length > 0 && entry !== undefined) {
        buffers.set(surfaceId, kept);
      }
      typed.waited(surfaceId);
      return;
    }
    const deletion = buffered[deleted] as A2uiBatchVm;
    commit({ ...deletion, messages: deletion.messages.slice(lastDeletion(deletion)) }, now());
    for (const batch of buffered.slice(deleted + 1)) {
      receive(batch);
    }
  };

  /**
   * The resync's answer: `/state` at revision R. The buffered batches it covers bring only their
   * definitions, applied before the answer's state so a new definition is never drawn over the old
   * state; a deletion among them means the answer is the re-created surface's. The rest go through
   * {@link receive}. Nothing changes until all of it has been computed.
   */
  const resynced = (surfaceId: string, answer: A2uiStateGetOutput) => {
    const entry = store.getState().surfaces[surfaceId];
    if (entry === undefined) {
      buffers.delete(surfaceId);
      return;
    }
    if (
      !isRecord(answer) ||
      answer.surface_id !== surfaceId ||
      typeof answer.revision !== "number" ||
      !Number.isInteger(answer.revision) ||
      answer.revision < entry.revision ||
      !isRecord(answer.value) ||
      overlongString(answer.value, A2UI_LIMITS.a2uiStringMaxBytes) !== null
    ) {
      resyncFailed(surfaceId, "a2ui.state_get answered a state this webview refuses.");
      return;
    }
    const covered = answer.revision;
    const buffered = buffers.get(surfaceId) ?? [];
    const refusals: Refusal[] = [];
    let next: A2uiSurfaceEntry | null = entry;
    let defined = false;
    let catalogUnknown = false;
    for (const batch of buffered.filter((candidate) => candidate.revision <= covered)) {
      try {
        if (batch.messages.length === 0) {
          const validAsk = saveAskOf(batch);
          if (next !== null) {
            next = { ...next, saveAsk: next.unheard ? null : validAsk };
          }
          continue;
        }
        const result = applyMessages(batch, next, true);
        next = result.entry;
        defined = defined || result.applied.length > 0;
        catalogUnknown = catalogUnknown || result.catalogUnknown;
      } catch (error) {
        if (!(error instanceof Refusal)) {
          throw error;
        }
        refusals.push(error);
      }
    }
    buffers.delete(surfaceId);
    for (const refusal of refusals) {
      recordError(surfaceId, refusal.code, refusal.message);
    }
    const receivedAt = now();
    const meta = { revision: covered, receivedAt };
    if (next === null) {
      drop(surfaceId);
      notify(surfaceId, [{ version: "1.0", deleteSurface: { surfaceId } }], meta);
    } else {
      const state = jsonClone(answer.value);
      next = { ...next, state, revision: covered, resyncing: false };
      typed.waited(surfaceId, defined ? next : undefined);
      setEntry(surfaceId, { ...next, pendingActionId: pendingOf(surfaceId) });
      if (catalogUnknown && !next.catalogKnown) {
        recordError(surfaceId, "CATALOG_UNKNOWN", unknownCatalog(next.catalogId));
      }
      const stateMessage: A2uiMessage = {
        version: "1.0",
        updateDataModel: { surfaceId, path: "/state", value: state },
      };
      notify(
        surfaceId,
        defined
          ? [
              { version: "1.0", createSurface: { surfaceId, catalogId: next.catalogId } },
              // A surface this keeper cannot draw hands its renderer no components.
              ...(next.catalogKnown
                ? [
                    {
                      version: "1.0",
                      updateComponents: {
                        surfaceId,
                        components: jsonClone(next.components) as Record<string, unknown>[],
                      },
                    } as A2uiMessage,
                  ]
                : []),
              stateMessage,
            ]
          : [stateMessage],
        meta,
      );
    }
    for (const batch of buffered.filter((candidate) => candidate.revision > covered)) {
      receive(batch);
    }
  };

  const resync = (surfaceId: string) => {
    const mine = {};
    resyncs.set(surfaceId, mine);
    const isMine = () => !disposed && resyncs.get(surfaceId) === mine;
    let call: Promise<A2uiStateGetOutput>;
    try {
      call = transport.call("a2ui.state_get", { surface_id: surfaceId });
    } catch (error) {
      // A call that throws before it starts must not leave the entry waiting forever.
      resyncFailed(surfaceId, `a2ui.state_get failed: ${messageOf(error)}`);
      return;
    }
    call
      .then(
        (answer) => {
          if (isMine()) {
            resynced(surfaceId, answer);
          }
        },
        (error: unknown) => {
          if (isMine()) {
            const message = error instanceof Error ? error.message : String(error);
            resyncFailed(surfaceId, `a2ui.state_get failed: ${message}`);
          }
        },
      )
      .catch((error: unknown) => {
        // Applying the answer threw: never leave the entry waiting with nowhere to buffer.
        if (isMine()) {
          const message = error instanceof Error ? error.message : String(error);
          resyncFailed(surfaceId, `applying a2ui.state_get's answer failed: ${message}`);
        }
      });
  };

  const receive = (batch: A2uiBatchVm, opening = false) => {
    if (disposed) {
      return;
    }
    try {
      receiveChecked(batch, opening);
    } catch (error) {
      // Whatever throws refuses this batch for this surface: it never escapes into the channel's
      // callback, which would stop every later batch.
      const surfaceId: unknown = isRecord(batch) ? batch.surfaceId : undefined;
      recordError(
        typeof surfaceId === "string" && A2UI_SURFACE_ID_PATTERN.test(surfaceId) ? surfaceId : null,
        "BATCH_REFUSED",
        unexpected(error),
      );
    }
  };

  const receiveChecked = (batch: A2uiBatchVm, opening: boolean) => {
    const receivedAt = now();
    const surfaceId: unknown = batch.surfaceId;
    if (typeof surfaceId !== "string" || !A2UI_SURFACE_ID_PATTERN.test(surfaceId)) {
      recordError(
        null,
        "INVALID_SURFACE_ID",
        "A batch names a surface outside the surface grammar.",
      );
      return;
    }
    if (
      typeof batch.revision !== "number" ||
      !Number.isInteger(batch.revision) ||
      batch.revision < 1 ||
      !Array.isArray(batch.messages)
    ) {
      recordError(
        surfaceId,
        "BATCH_REFUSED",
        "A batch needs a positive integer revision and messages.",
      );
      return;
    }
    let validAsk: A2uiSaveAsk | null;
    try {
      for (const message of batch.messages as unknown[]) {
        opOf(message, surfaceId);
      }
      validAsk = saveAskOf(batch);
    } catch (error) {
      if (error instanceof Refusal) {
        recordError(surfaceId, error.code, error.message);
        return;
      }
      throw error;
    }
    const entry = store.getState().surfaces[surfaceId];
    if (entry === undefined) {
      if (!createsSurface(batch)) {
        recordError(
          surfaceId,
          "UNKNOWN_SURFACE",
          "A batch names a surface this webview does not hold.",
        );
        return;
      }
      commit(batch, receivedAt, opening);
      return;
    }
    if (batch.messages.length === 0 && batch.revision <= entry.revision) {
      if (batch.revision === entry.revision) {
        if (entry.resyncing) {
          buffers.set(surfaceId, [...(buffers.get(surfaceId) ?? []), batch]);
        } else {
          syncAsk(surfaceId, entry, validAsk);
        }
      }
      return;
    }
    const turn = turnOf(batch);
    if (batch.revision <= entry.revision) {
      if (!opening) {
        return;
      }
      // The stream opened again. A panel that was deleted and drawn anew meanwhile may stand at the
      // revision held here, or below it.
      const held = typed.turnOf(surfaceId);
      const same = batch.revision === entry.revision;
      const isOther = held !== undefined && held !== turn;
      if (createsSurface(batch) && (same ? isOther && replaces(batch, entry) : true)) {
        detach(surfaceId);
        commit(batch, receivedAt, true);
        if (isOther) {
          typed.anew(surfaceId);
        }
      } else if (same) {
        typed.drawn(surfaceId, entry, { turn, defined: false, opening });
        const latest = definesSurface(batch) ? store.getState().surfaces[surfaceId] : undefined;
        if (latest !== undefined) syncAsk(surfaceId, latest, validAsk);
      }
      return;
    }
    if (entry.resyncing || batch.revision > entry.revision + 1 || batch.messages.length === 0) {
      // Whose the panel is counts at once, whatever becomes of the state; an empty saveAsk batch
      // carries no turn, so it must not tell `typed` that the turn is unknown.
      if (batch.messages.length > 0) {
        typed.waits(surfaceId, turn);
      }
      // Behind any definitions a failed resync kept for this one.
      buffers.set(surfaceId, [...(buffers.get(surfaceId) ?? []), batch]);
      if (!entry.resyncing) {
        setEntry(surfaceId, {
          ...entry,
          pendingActionId: pendingOf(surfaceId),
          resyncing: true,
        });
        resync(surfaceId);
      }
      return;
    }
    commit(batch, receivedAt, opening);
  };

  return {
    store,
    start() {
      if (stop === null && !disposed) {
        // A transport may start asynchronously and deliver late; a batch after the stop is ignored
        // here as well as there.
        let live = true;
        let opened = false;
        /** The surfaces of the opening under way; one that broke off counts for nothing. */
        let opening: { id: number | undefined; seen: Set<string> } | null = null;
        const unsubscribe = transport.subscribe(
          (batch, meta) => {
            if (!live) {
              return;
            }
            const inOpening = meta?.opening ?? !opened;
            if (inOpening && isRecord(batch) && typeof batch.surfaceId === "string") {
              if (opening === null || opening.id !== meta?.openingId) {
                opening = { id: meta?.openingId, seen: new Set() };
              }
              opening.seen.add(batch.surfaceId);
            }
            receive(batch, inOpening);
          },
          () => {
            if (live && !disposed) {
              opened = true;
              store.setState({ opened: true, subscribeFailed: false });
            }
          },
          () => {
            if (live && !disposed) {
              opened = true;
              store.setState({ subscribeFailed: true });
            }
          },
          (openingId) => {
            if (!live || disposed) {
              return;
            }
            // What is held here and was not in the opening is gone, and its deletion was missed.
            const seen = opening !== null && opening.id === openingId ? opening.seen : new Set();
            opening = null;
            opened = true;
            for (const surfaceId of Object.keys(store.getState().surfaces)) {
              if (!seen.has(surfaceId)) {
                detach(surfaceId);
              }
            }
          },
        );
        stop = () => {
          live = false;
          unsubscribe();
          if (!disposed) {
            store.setState({ opened: false });
          }
        };
      }
      return () => {
        stop?.();
        stop = null;
      };
    },
    receive: (batch) => receive(batch),
    forget(surfaceId) {
      if (!disposed && store.getState().surfaces[surfaceId] !== undefined) {
        detach(surfaceId);
      }
    },
    replay(surfaceId) {
      const entry = store.getState().surfaces[surfaceId];
      if (entry === undefined || !entry.catalogKnown) {
        return [];
      }
      return [
        { version: "1.0", createSurface: { surfaceId, catalogId: entry.catalogId } },
        {
          version: "1.0",
          updateComponents: {
            surfaceId,
            components: jsonClone(entry.components) as Record<string, unknown>[],
          },
        },
        {
          version: "1.0",
          updateDataModel: { surfaceId, path: "/state", value: jsonClone(entry.state) ?? {} },
        },
      ];
    },
    listen(surfaceId, listener) {
      let set = listeners.get(surfaceId);
      if (set === undefined) {
        set = new Set();
        listeners.set(surfaceId, set);
      }
      set.add(listener);
      return () => {
        const current = listeners.get(surfaceId);
        current?.delete(listener);
        if (current?.size === 0) {
          listeners.delete(surfaceId);
        }
      };
    },
    onDraftHydrated: typed.onDraft,
    emitAction(surfaceId, request) {
      const entry = store.getState().surfaces[surfaceId];
      if (disposed || entry === undefined || entry.pendingActionId !== null || entry.unheard) {
        return false;
      }
      // Cloned before the lock: a context JSON cannot carry refuses the click and locks nothing.
      let cloned: unknown;
      try {
        cloned = jsonClone(request.context);
      } catch (error) {
        recordError(
          surfaceId,
          "ACTION_FAILED",
          `The action's context is not JSON: ${messageOf(error)}`,
        );
        return false;
      }
      const context = isRecord(cloned) ? cloned : {};
      const actionId = newActionId();
      const release = () => {
        const latest = store.getState().surfaces[surfaceId];
        if (!disposed && latest !== undefined && latest.pendingActionId === actionId) {
          setEntry(surfaceId, { ...latest, pendingActionId: null });
        }
      };
      const failed = (error: unknown) => {
        release();
        // Another person or a lock is no failure: the panel says so by what it shows.
        if (!disposed && !isTurnOver(error) && !isLocked(error)) {
          recordError(surfaceId, "ACTION_FAILED", `a2ui.action_emit failed: ${messageOf(error)}`);
        }
      };
      const send = (turn?: number): Promise<unknown> =>
        transport.call("a2ui.action_emit", {
          surface_id: surfaceId,
          action_id: actionId,
          source_component_id: request.sourceComponentId,
          event: request.event,
          context,
          ...(turn === undefined ? {} : { turn }),
        });
      setEntry(surfaceId, { ...entry, pendingActionId: actionId });
      const text = typed.click(surfaceId, {
        sourceComponentId: request.sourceComponentId,
        event: request.event,
        context,
        send(turn, over) {
          const refused = (error: unknown) => {
            failed(error);
            over(error);
          };
          try {
            send(turn).then(() => {
              release();
              over();
            }, refused);
          } catch (error) {
            refused(error);
          }
        },
        drop(error) {
          release();
          if (
            !disposed &&
            error !== undefined &&
            !isLocked(error) &&
            store.getState().surfaces[surfaceId] !== undefined
          ) {
            recordError(surfaceId, "ACTION_FAILED", "a2ui.action_emit was not sent");
          }
        },
      });
      if (text !== "free") {
        if (text === "refused") {
          release();
        }
        return text === "waits";
      }
      try {
        send().then(release, failed);
      } catch (error) {
        failed(error);
        return false;
      }
      return true;
    },
    rememberDraft: typed.remember,
    draftGeneration: typed.generation,
    draft: typed.draft,
    typedOwnerUnknown: typed.ownerUnknown,
    hasPendingTyped: typed.pending,
    invalidateAccount: () => typed.anew(),
    flushTyped: typed.flush,
    typedNotKept: typed.notKept,
    recordError,
    reportPaint({ surfaceId, revision, receivedAt }) {
      onPaint({ surfaceId, revision, ms: now() - receivedAt, paintedAtMs: Date.now() });
    },
    dispose() {
      disposed = true;
      stop?.();
      stop = null;
      typed.dispose();
      listeners.clear();
      buffers.clear();
    },
  };
}

/** One surface's entry, re-rendering when it changes; `null` when the mirror holds none. */
export function useA2uiSurfaceEntry(
  mirror: A2uiMirror,
  surfaceId: string,
): A2uiSurfaceEntry | null {
  return useStore(mirror.store, (state) => state.surfaces[surfaceId] ?? null);
}
