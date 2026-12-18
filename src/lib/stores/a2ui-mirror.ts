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
  hasForbiddenSegment,
  PointerWriteError,
  parsePointer,
  setAt,
} from "@/lib/stores/a2ui-pointer";
import {
  A2UI_CATALOG_ID,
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
  /** Whether this renderer draws `catalogId`; when not, keeper needs an update. */
  catalogKnown: boolean;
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
  /** Subscribes to the transport once; a second call returns the same stop. */
  start(): () => void;
  /** Applies one batch; what the transport's subscription calls. */
  receive(batch: A2uiBatchVm): void;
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
      stack.push(...item);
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
  const store = createStore<A2uiMirrorState>(() => ({ surfaces: {}, errors: [] }));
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
        const catalogKnown = body.catalogId === A2UI_CATALOG_ID;
        catalogUnknown = catalogUnknown || !catalogKnown;
        entry = {
          surfaceId: batch.surfaceId,
          title: entry?.title ?? null,
          revision: entry?.revision ?? 0,
          catalogId: body.catalogId,
          catalogKnown,
          definitionRev: entry?.definitionRev ?? 0,
          components: entry?.components ?? [],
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
          components: jsonClone(components) as Record<string, unknown>[],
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
      } else {
        entry = null;
      }
      applied.push(jsonClone(message) as A2uiMessage);
    }
    if (entry !== null && typeof batch.title === "string") {
      entry = { ...entry, title: batch.title };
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
      if (error instanceof Refusal) {
        recordError(batch.surfaceId, error.code, error.message);
        return;
      }
      throw error;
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
      recordError(
        batch.surfaceId,
        "CATALOG_UNKNOWN",
        `The surface is drawn from ${result.entry.catalogId}; this keeper draws ${A2UI_CATALOG_ID}.`,
      );
    }
    if (result.applied.length > 0) {
      notify(batch.surfaceId, result.applied, { revision, receivedAt });
    }
  };

  /**
   * The resync's failure: the entry stops waiting, and the batches it buffered still apply what
   * `a2ui.state_get` would not have answered — a definition, a deletion — so a surface deleted
   * meanwhile does not stay on screen. The next batch finds the gap again and retries.
   */
  const resyncFailed = (surfaceId: string, message: string) => {
    const buffered = buffers.get(surfaceId) ?? [];
    buffers.delete(surfaceId);
    const entry = store.getState().surfaces[surfaceId];
    if (entry !== undefined) {
      setEntry(surfaceId, { ...entry, resyncing: false });
    }
    recordError(surfaceId, "RESYNC_FAILED", message);
    const receivedAt = now();
    for (const batch of buffered) {
      commit(batch, receivedAt, true);
    }
  };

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
    const buffered = buffers.get(surfaceId) ?? [];
    buffers.delete(surfaceId);
    const receivedAt = now();
    const state = jsonClone(answer.value);
    setEntry(surfaceId, { ...entry, state, revision: answer.revision, resyncing: false });
    notify(
      surfaceId,
      [{ version: "1.0", updateDataModel: { surfaceId, path: "/state", value: state } }],
      { revision: answer.revision, receivedAt },
    );
    for (const batch of buffered) {
      if (batch.revision <= answer.revision) {
        commit(batch, receivedAt, true);
      } else {
        receive(batch);
      }
    }
  };

  const resync = (surfaceId: string) => {
    transport
      .call("a2ui.state_get", { surface_id: surfaceId })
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
    if (entry.resyncing) {
      const buffer = buffers.get(surfaceId);
      if (buffer === undefined) {
        buffers.set(surfaceId, [batch]);
      } else {
        buffer.push(batch);
      }
      return;
    }
    if (batch.revision > entry.revision + 1) {
      buffers.set(surfaceId, [batch]);
      setEntry(surfaceId, { ...entry, resyncing: true });
      resync(surfaceId);
      return;
    }
    commit(batch, receivedAt);
  };

  return {
    store,
    start() {
      if (stop === null && !disposed) {
        stop = transport.subscribe(receive);
      }
      return () => {
        stop?.();
        stop = null;
      };
    },
    receive,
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
      const actionId = newActionId();
      setEntry(surfaceId, { ...entry, pendingActionId: actionId });
      const cloned = jsonClone(request.context);
      const release = () => {
        const latest = store.getState().surfaces[surfaceId];
        if (latest !== undefined && latest.pendingActionId === actionId) {
          setEntry(surfaceId, { ...latest, pendingActionId: null });
        }
      };
      transport
        .call("a2ui.action_emit", {
          surface_id: surfaceId,
          action_id: actionId,
          source_component_id: request.sourceComponentId,
          event: request.event,
          context: isRecord(cloned) ? cloned : {},
        })
        .then(release, (error: unknown) => {
          release();
          const message = error instanceof Error ? error.message : String(error);
          recordError(surfaceId, "ACTION_FAILED", `a2ui.action_emit failed: ${message}`);
        });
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
