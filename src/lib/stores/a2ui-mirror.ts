/**
 * The webview's mirror of A2UI surfaces (A2UI/AD-12, INV-4, INV-5).
 *
 * Rust's `keeper-a2ui` owns every surface: its definition, its `/state`, its revisions and its action
 * log. The mirror only applies the batches Rust streams, and only at `/state`. It persists nothing,
 * merges nothing, and a click becomes exactly one `a2ui.action_emit` call. What a person types lives
 * under `/draft`, in this webview's memory alone: a batch never touches it, and a restart loses it.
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
import {
  formatPointer,
  getAt,
  hasForbiddenSegment,
  PointerWriteError,
  parsePointer,
  setAt,
} from "@/lib/stores/a2ui-pointer";
import {
  A2UI_KNOWN_CATALOG_IDS,
  type A2uiStateGetOutput,
  type A2uiTransport,
} from "@/lib/stores/a2ui-transport";
import A2UI_LIMITS from "../../../syncular/limits.json";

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
  /** How many definitions (`updateComponents`) have been applied. */
  definitionRev: number;
  components: readonly Record<string, unknown>[];
  /** The value at `/state`. */
  state: unknown;
  /** The action awaiting its answer; buttons stay disabled while it is set (I5). */
  pendingActionId: string | null;
  /** The last action the agent's side took: what the fields said then is with it. */
  takenActionId?: string;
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
  /** Emits a click; `false` when the surface is gone or an action is still pending. */
  emitAction(surfaceId: string, request: A2uiActionRequest): boolean;
  rememberDraft(surfaceId: string, value: unknown): void;
  draft(surfaceId: string): unknown;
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

function isRecord(value: unknown): value is Record<string, unknown> {
  return typeof value === "object" && value !== null && !Array.isArray(value);
}

/** A JSON copy of a plain value, so nothing the webview keeps aliases the sender's object. */
function jsonClone(value: unknown): unknown {
  if (value === undefined) {
    return undefined;
  }
  return JSON.parse(JSON.stringify(value));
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
  const drafts = new Map<string, unknown>();
  const listeners = new Map<string, Set<A2uiListener>>();
  const buffers = new Map<string, A2uiBatchVm[]>();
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
    // A batch that carries a definition says the surface's slot, by its absence too; one that
    // carries only `/state` keeps the slot the surface had.
    if (entry !== null && definesSurface(batch)) {
      const slot = typeof batch.slot === "string" && batch.slot !== "" ? batch.slot : null;
      entry = { ...entry, slot };
    }
    return { entry, applied, catalogUnknown };
  };

  /** Applies a batch whose revision follows the entry's (or creates one); refusals are recorded. */
  const commit = (batch: A2uiBatchVm, receivedAt: number, definitionsOnly = false) => {
    const current = store.getState().surfaces[batch.surfaceId] ?? null;
    let result: ReturnType<typeof applyMessages>;
    try {
      result = applyMessages(batch, current, definitionsOnly);
    } catch (error) {
      // Anything else that throws refuses this batch too: it never escapes into the channel.
      if (error instanceof Refusal) {
        recordError(batch.surfaceId, error.code, error.message);
      } else {
        recordError(batch.surfaceId, "BATCH_REFUSED", unexpected(error));
      }
      return;
    }
    const revision = definitionsOnly ? (current?.revision ?? batch.revision) : batch.revision;
    if (result.entry === null) {
      drafts.delete(batch.surfaceId);
      buffers.delete(batch.surfaceId);
      setEntry(batch.surfaceId, null);
    } else {
      setEntry(batch.surfaceId, { ...result.entry, revision });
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
      const kept = buffered.filter(definesSurface);
      if (kept.length > 0 && entry !== undefined) {
        buffers.set(surfaceId, kept);
      }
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
      drafts.delete(surfaceId);
      setEntry(surfaceId, null);
      notify(surfaceId, [{ version: "1.0", deleteSurface: { surfaceId } }], meta);
    } else {
      const state = jsonClone(answer.value);
      next = { ...next, state, revision: covered, resyncing: false };
      setEntry(surfaceId, next);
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
          if (!disposed) {
            resynced(surfaceId, answer);
          }
        },
        (error: unknown) => {
          if (!disposed) {
            const message = error instanceof Error ? error.message : String(error);
            resyncFailed(surfaceId, `a2ui.state_get failed: ${message}`);
          }
        },
      )
      .catch((error: unknown) => {
        // Applying the answer threw: never leave the entry waiting with nowhere to buffer.
        if (!disposed) {
          const message = error instanceof Error ? error.message : String(error);
          resyncFailed(surfaceId, `applying a2ui.state_get's answer failed: ${message}`);
        }
      });
  };

  const receive = (batch: A2uiBatchVm) => {
    if (disposed) {
      return;
    }
    try {
      receiveChecked(batch);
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

  const receiveChecked = (batch: A2uiBatchVm) => {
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
    try {
      for (const message of batch.messages as unknown[]) {
        opOf(message, surfaceId);
      }
    } catch (error) {
      if (error instanceof Refusal) {
        recordError(surfaceId, error.code, error.message);
        return;
      }
      throw error;
    }
    const entry = store.getState().surfaces[surfaceId];
    if (entry === undefined) {
      const creates = (batch.messages as unknown[]).some(
        (message) => isRecord(message) && "createSurface" in message,
      );
      if (!creates) {
        recordError(
          surfaceId,
          "UNKNOWN_SURFACE",
          "A batch names a surface this webview does not hold.",
        );
        return;
      }
      commit(batch, receivedAt);
      return;
    }
    if (batch.revision <= entry.revision) {
      return;
    }
    if (entry.resyncing || batch.revision > entry.revision + 1) {
      // Behind any definitions a failed resync kept for this one.
      buffers.set(surfaceId, [...(buffers.get(surfaceId) ?? []), batch]);
      if (!entry.resyncing) {
        setEntry(surfaceId, { ...entry, resyncing: true });
        resync(surfaceId);
      }
      return;
    }
    commit(batch, receivedAt);
  };

  return {
    store,
    start() {
      if (stop === null && !disposed) {
        // A transport may start asynchronously and deliver late; a batch after the stop is ignored
        // here as well as there.
        let live = true;
        const unsubscribe = transport.subscribe(
          (batch) => {
            if (live) {
              receive(batch);
            }
          },
          () => {
            if (live && !disposed) {
              store.setState({ opened: true, subscribeFailed: false });
            }
          },
          () => {
            if (live && !disposed) {
              store.setState({ subscribeFailed: true });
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
    receive,
    forget(surfaceId) {
      const entry = store.getState().surfaces[surfaceId];
      if (disposed || entry === undefined) {
        return;
      }
      drafts.delete(surfaceId);
      buffers.delete(surfaceId);
      setEntry(surfaceId, null);
      notify(surfaceId, [{ version: "1.0", deleteSurface: { surfaceId } }], {
        revision: entry.revision,
        receivedAt: now(),
      });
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
    emitAction(surfaceId, request) {
      const entry = store.getState().surfaces[surfaceId];
      if (disposed || entry === undefined || entry.pendingActionId !== null) {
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
      const actionId = newActionId();
      setEntry(surfaceId, { ...entry, pendingActionId: actionId });
      const release = (more: Partial<A2uiSurfaceEntry> = {}) => {
        const latest = store.getState().surfaces[surfaceId];
        if (!disposed && latest !== undefined && latest.pendingActionId === actionId) {
          setEntry(surfaceId, { ...latest, ...more, pendingActionId: null });
        }
      };
      const failed = (error: unknown) => {
        release();
        if (!disposed) {
          const message = error instanceof Error ? error.message : String(error);
          recordError(surfaceId, "ACTION_FAILED", `a2ui.action_emit failed: ${message}`);
        }
      };
      let call: Promise<unknown>;
      try {
        call = transport.call("a2ui.action_emit", {
          surface_id: surfaceId,
          action_id: actionId,
          source_component_id: request.sourceComponentId,
          event: request.event,
          context: isRecord(cloned) ? cloned : {},
        });
      } catch (error) {
        failed(error);
        return false;
      }
      call.then(() => release({ takenActionId: actionId }), failed);
      return true;
    },
    rememberDraft(surfaceId, value) {
      if (store.getState().surfaces[surfaceId] !== undefined) {
        drafts.set(surfaceId, jsonClone(value));
      }
    },
    draft(surfaceId) {
      return jsonClone(drafts.get(surfaceId));
    },
    recordError,
    reportPaint({ surfaceId, revision, receivedAt }) {
      onPaint({ surfaceId, revision, ms: now() - receivedAt, paintedAtMs: Date.now() });
    },
    dispose() {
      disposed = true;
      stop?.();
      stop = null;
      listeners.clear();
      drafts.clear();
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
