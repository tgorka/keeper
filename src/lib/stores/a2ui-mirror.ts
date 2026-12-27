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
  A2UI_LOCKED_REASON,
  A2UI_TYPED_OWNER_CHANGED_REASON,
  A2UI_UNKNOWN_SURFACE_REASON,
  type A2uiStateGetOutput,
  type A2uiTransport,
  isA2uiCallError,
} from "@/lib/stores/a2ui-transport";
import A2UI_LIMITS from "../../../syncular/limits.json";

/** The surface id grammar every layer enforces (A2UI/AD-6). */
export const A2UI_SURFACE_ID_PATTERN = /^[a-z][a-z0-9_]{2,55}$/;

/** Debounce interval after the last key before sending `a2ui.typed_keep` (A2UI/AD-18). */
export const A2UI_TYPED_DEBOUNCE_MS = 2_000;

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

export type A2uiDraftHydratedListener = (draft: unknown) => void;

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
  /** Called when `a2ui.typed_get` hydrates `/draft` for `surfaceId` without overwriting newer typing. */
  onDraftHydrated(surfaceId: string, listener: A2uiDraftHydratedListener): () => void;
  /** Emits a click; `false` when the surface is gone or an action is still pending. */
  emitAction(surfaceId: string, request: A2uiActionRequest): boolean;
  rememberDraft(surfaceId: string, value: unknown): void;
  draft(surfaceId: string): unknown;
  /**
   * Cancels pending debounce timers and immediately sends & awaits durable `a2ui.typed_keep`
   * confirmation for `surfaceId` (or every live surface with pending typing when omitted).
   */
  flushTyped(surfaceId?: string): Promise<void>;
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

const SECRET_TYPES: ReadonlySet<string> = new Set(["password", "secret", "obscured"]);

/**
 * Canonical secret-field predicate matching Rust's `validate::is_secret_component`:
 * - explicit `secret: true`, OR
 * - `inputType`, `type`, or `variant` equal (case-insensitively) to `"password"`, `"secret"`, or
 *   `"obscured"`, OR
 * - component name containing `"password"` or `"secret"` (case-insensitively).
 */
export function isSecretA2uiComponent(component: Record<string, unknown>): boolean {
  if (component.secret === true) {
    return true;
  }
  for (const key of ["inputType", "type", "variant"] as const) {
    const value = component[key];
    if (typeof value === "string" && SECRET_TYPES.has(value.toLowerCase())) {
      return true;
    }
  }
  const name = component.component;
  if (typeof name === "string") {
    const lower = name.toLowerCase();
    if (lower.includes("password") || lower.includes("secret")) {
      return true;
    }
  }
  return false;
}

function canonicalDraftPointer(pointer: unknown): string | null {
  if (typeof pointer !== "string" || !pointer.startsWith("/draft/")) {
    return null;
  }
  const segments = parsePointer(pointer);
  if (segments === null || segments.length < 2 || segments[0] !== "draft") {
    return null;
  }
  if (hasForbiddenSegment(segments)) {
    return null;
  }
  return formatPointer(segments);
}

/** Every canonical `/draft/...` pointer bound by a secret-marked component in `components`. */
export function secretDraftPathsOf(
  components: readonly Record<string, unknown>[],
): ReadonlySet<string> {
  const paths = new Set<string>();
  for (const component of components) {
    if (!isSecretA2uiComponent(component)) {
      continue;
    }
    for (const value of Object.values(component)) {
      if (!isRecord(value)) {
        continue;
      }
      const pointer = canonicalDraftPointer(value["@path"]);
      if (pointer !== null) {
        paths.add(pointer);
      }
    }
  }
  return paths;
}

function containsDraftPath(value: unknown): boolean {
  const stack: unknown[] = [value];
  while (stack.length > 0) {
    const item = stack.pop();
    if (Array.isArray(item)) {
      for (let i = 0; i < item.length; i += 1) {
        stack.push(item[i]);
      }
    } else if (isRecord(item)) {
      if (canonicalDraftPointer(item["@path"]) !== null) {
        return true;
      }
      for (const child of Object.values(item)) {
        stack.push(child);
      }
    }
  }
  return false;
}

/** Whether any component in `components` binds a path under `/draft/`. */
function hasDraftBinding(components: readonly Record<string, unknown>[]): boolean {
  return components.some((component) => containsDraftPath(component));
}

/** Collect every `/draft/...` pointer referenced inside the action of `sourceComponentId`. */
function actionDraftPaths(
  components: readonly Record<string, unknown>[],
  sourceComponentId: string,
): string[] {
  const component = components.find((item) => item.id === sourceComponentId);
  if (component === undefined || !isRecord(component.action)) {
    return [];
  }
  const found = new Set<string>();
  const stack: unknown[] = [component.action];
  while (stack.length > 0) {
    const item = stack.pop();
    if (Array.isArray(item)) {
      for (let i = 0; i < item.length; i += 1) {
        stack.push(item[i]);
      }
    } else if (isRecord(item)) {
      const pointer = canonicalDraftPointer(item["@path"]);
      if (pointer !== null) {
        found.add(pointer);
      }
      for (const child of Object.values(item)) {
        stack.push(child);
      }
    }
  }
  return [...found];
}

function isSecretPointer(
  segments: readonly string[],
  secretSegments: readonly (readonly string[])[],
): boolean {
  return secretSegments.some(
    (secret) =>
      segments.length >= secret.length && secret.every((token, index) => segments[index] === token),
  );
}

/**
 * Flatten a `/draft` subtree into a canonical `/draft/...` pointer map for `a2ui.typed_keep`,
 * stripping secret-marked paths and omitting cleared/empty fields (`""`, `null`, `undefined`,
 * empty arrays, empty objects) so clearing all fields produces `{}`.
 */
export function draftToTyped(
  draft: unknown,
  secretPaths: ReadonlySet<string>,
  sentValues?: ReadonlyMap<string, string>,
): Record<string, unknown> {
  if (!isRecord(draft)) {
    return {};
  }
  const secretSegments: string[][] = [];
  for (const path of secretPaths) {
    const parsed = parsePointer(path);
    if (parsed !== null && parsed.length >= 2 && parsed[0] === "draft") {
      secretSegments.push(parsed);
    }
  }
  const out: Record<string, unknown> = {};
  const walk = (node: Record<string, unknown>, prefix: readonly string[]) => {
    for (const [key, value] of Object.entries(node)) {
      if (value === undefined || value === null || value === "") {
        continue;
      }
      const next = [...prefix, key];
      if (hasForbiddenSegment(next) || isSecretPointer(next, secretSegments)) {
        continue;
      }
      if (isRecord(value)) {
        walk(value, next);
        continue;
      }
      if (Array.isArray(value) && value.length === 0) {
        continue;
      }
      if (typeof value === "number" && !Number.isFinite(value)) {
        continue;
      }
      const pointer = formatPointer(next);
      const cloned = jsonClone(value);
      if (sentValues !== undefined && sentValues.get(pointer) === JSON.stringify(cloned)) {
        continue;
      }
      out[pointer] = cloned;
    }
  };
  walk(draft, ["draft"]);
  return out;
}

function stripNestedSecret(
  node: unknown,
  rest: readonly string[],
): { value: unknown; emptied: boolean } {
  if (rest.length === 0) {
    return { value: undefined, emptied: true };
  }
  if (!isRecord(node)) {
    return { value: node, emptied: false };
  }
  const [head, ...tail] = rest as [string, ...string[]];
  if (Object.getOwnPropertyDescriptor(node, head) === undefined) {
    return { value: node, emptied: false };
  }
  const copy: Record<string, unknown> = { ...node };
  if (tail.length === 0) {
    delete copy[head];
    return { value: copy, emptied: Object.keys(copy).length === 0 };
  }
  const nested = stripNestedSecret(copy[head], tail);
  if (nested.emptied) {
    delete copy[head];
    return { value: copy, emptied: Object.keys(copy).length === 0 };
  }
  copy[head] = nested.value;
  return { value: copy, emptied: false };
}

/**
 * Reconstruct a `/draft` subtree from Rust's `/draft/...` pointer map (`a2ui.typed_get`),
 * stripping any secret-marked paths (exact, descendant, or nested under an ancestor pointer).
 */
export function typedToDraft(
  typed: Record<string, unknown>,
  secretPaths: ReadonlySet<string>,
): Record<string, unknown> | undefined {
  const secretSegments: string[][] = [];
  for (const path of secretPaths) {
    const parsed = parsePointer(path);
    if (parsed !== null && parsed.length >= 2 && parsed[0] === "draft") {
      secretSegments.push(parsed);
    }
  }
  let draft: unknown = {};
  let any = false;
  for (const [pointer, rawValue] of Object.entries(typed)) {
    const segments = parsePointer(pointer);
    if (
      segments === null ||
      segments.length < 2 ||
      segments[0] !== "draft" ||
      hasForbiddenSegment(segments) ||
      isSecretPointer(segments, secretSegments)
    ) {
      continue;
    }
    let value = jsonClone(rawValue);
    let dropped = false;
    for (const secret of secretSegments) {
      if (
        segments.length < secret.length &&
        segments.every((token, index) => secret[index] === token)
      ) {
        const stripped = stripNestedSecret(value, secret.slice(segments.length));
        if (stripped.emptied) {
          dropped = true;
          break;
        }
        value = stripped.value;
      }
    }
    if (dropped || value === undefined || value === null) {
      continue;
    }
    try {
      draft = setAt(draft, segments.slice(1), value);
      any = true;
    } catch {
      // Ignore malformed conflicting paths without logging typed content.
    }
  }
  return any && isRecord(draft) && Object.keys(draft).length > 0 ? draft : undefined;
}

function isLockedError(error: unknown): boolean {
  return (
    isA2uiCallError(error) && error.code === "UNAVAILABLE" && error.reason === A2UI_LOCKED_REASON
  );
}

function isOwnerChangedError(error: unknown): boolean {
  return (
    isA2uiCallError(error) &&
    error.code === "CONFLICT" &&
    error.reason === A2UI_TYPED_OWNER_CHANGED_REASON
  );
}

function isUnknownSurfaceError(error: unknown): boolean {
  return (
    isA2uiCallError(error) &&
    error.code === "NOT_FOUND" &&
    error.reason === A2UI_UNKNOWN_SURFACE_REASON
  );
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
  const draftHydrationListeners = new Map<string, Set<A2uiDraftHydratedListener>>();
  const buffers = new Map<string, A2uiBatchVm[]>();
  interface TypedState {
    version: number;
    turn: number | undefined;
    dirty: boolean;
    persistedNonEmpty: boolean;
    hydratedOnce: boolean;
    ownerStale: boolean;
    timer: ReturnType<typeof setTimeout> | null;
    hydrating: Promise<void> | null;
    writing: Promise<void> | null;
    /** `/draft/...` pointers whose current value was already sent by an action. */
    sentValues: Map<string, string>;
  }
  const typedStates = new Map<string, TypedState>();
  let stop: (() => void) | null = null;
  let disposed = false;

  const getTypedState = (surfaceId: string): TypedState => {
    let state = typedStates.get(surfaceId);
    if (state === undefined) {
      state = {
        version: 0,
        turn: undefined,
        dirty: false,
        persistedNonEmpty: false,
        hydratedOnce: false,
        ownerStale: false,
        timer: null,
        hydrating: null,
        writing: null,
        sentValues: new Map(),
      };
      typedStates.set(surfaceId, state);
    }
    return state;
  };

  const clearTypedState = (surfaceId: string) => {
    const state = typedStates.get(surfaceId);
    if (state?.timer !== null && state?.timer !== undefined) {
      clearTimeout(state.timer);
      state.timer = null;
    }
    typedStates.delete(surfaceId);
  };

  const notifyDraftHydrated = (surfaceId: string, draft: unknown) => {
    for (const listener of [...(draftHydrationListeners.get(surfaceId) ?? [])]) {
      try {
        listener(jsonClone(draft));
      } catch (error) {
        report("a2ui.listener_failed", error instanceof Error ? error : new Error(String(error)));
      }
    }
  };

  const hydrateTyped = (surfaceId: string, replaceExisting: boolean) => {
    const state = getTypedState(surfaceId);
    if (state.timer !== null) {
      clearTimeout(state.timer);
      state.timer = null;
    }
    state.hydratedOnce = true;
    state.ownerStale = false;
    const startVersion = state.version;
    let call: Promise<{ surface_id: string; typed: Record<string, unknown>; turn: number }>;
    try {
      call = transport.call("a2ui.typed_get", { surface_id: surfaceId });
    } catch {
      return;
    }
    const run = call
      .then(
        (answer) => {
          if (disposed || store.getState().surfaces[surfaceId] === undefined) {
            return;
          }
          if (typedStates.get(surfaceId) !== state) {
            return;
          }
          state.turn = answer.turn;
          state.ownerStale = false;
          const entry = store.getState().surfaces[surfaceId];
          if (entry === undefined) {
            return;
          }
          const secretPaths = secretDraftPathsOf(entry.components);
          const hydrated = isRecord(answer.typed)
            ? typedToDraft(answer.typed, secretPaths)
            : undefined;
          state.persistedNonEmpty = hydrated !== undefined;
          // Race guard: never overwrite newer in-memory typing that arrived while typed_get was in flight.
          if (state.version !== startVersion) {
            return;
          }
          state.sentValues.clear();
          if (hydrated !== undefined) {
            drafts.set(surfaceId, hydrated);
            notifyDraftHydrated(surfaceId, hydrated);
          } else if (replaceExisting && drafts.has(surfaceId)) {
            drafts.delete(surfaceId);
            notifyDraftHydrated(surfaceId, {});
          }
        },
        (error: unknown) => {
          if (disposed || isLockedError(error) || isUnknownSurfaceError(error)) {
            // Locked or gone: preserve in-memory `/draft` text intact and log no typed text.
            return;
          }
          report("a2ui.typed_get_failed", new Error("a2ui.typed_get failed"));
        },
      )
      .finally(() => {
        if (state.hydrating === run) {
          state.hydrating = null;
        }
      });
    state.hydrating = run;
  };

  const sendTyped = (surfaceId: string): Promise<void> => {
    const state = typedStates.get(surfaceId);
    if (state === undefined) {
      return Promise.resolve();
    }
    if (state.timer !== null) {
      clearTimeout(state.timer);
      state.timer = null;
    }
    const prev = state.writing ?? Promise.resolve();
    const run = prev
      .catch(() => undefined)
      .then(async () => {
        if (state.hydrating !== null) {
          await state.hydrating.catch(() => undefined);
        }
        if (disposed || state.ownerStale || !state.dirty) {
          return;
        }
        if (typedStates.get(surfaceId) !== state) {
          return;
        }
        const entry = store.getState().surfaces[surfaceId];
        if (entry === undefined) {
          state.dirty = false;
          return;
        }
        const writeVersion = state.version;
        const secretPaths = secretDraftPathsOf(entry.components);
        const typed = draftToTyped(drafts.get(surfaceId), secretPaths, state.sentValues);
        const isNonEmpty = Object.keys(typed).length > 0;
        if (!isNonEmpty && !state.persistedNonEmpty) {
          if (state.version === writeVersion) {
            state.dirty = false;
          }
          return;
        }
        const input =
          state.turn === undefined
            ? { surface_id: surfaceId, typed }
            : { surface_id: surfaceId, typed, turn: state.turn };
        try {
          const answer = await transport.call("a2ui.typed_keep", input);
          if (disposed || typedStates.get(surfaceId) !== state) {
            return;
          }
          state.turn = answer.turn;
          state.persistedNonEmpty = isNonEmpty;
          if (state.version === writeVersion) {
            state.dirty = false;
          }
        } catch (error: unknown) {
          if (disposed || typedStates.get(surfaceId) !== state) {
            return;
          }
          if (isLockedError(error)) {
            // Preserve in-memory `/draft` text intact while locked; keep dirty so unlock/next edit persists it.
            return;
          }
          if (isOwnerChangedError(error)) {
            // Account changed: refuse stale debounce and never write under the new account.
            state.ownerStale = true;
            state.turn = undefined;
            state.dirty = false;
            if (state.timer !== null) {
              clearTimeout(state.timer);
              state.timer = null;
            }
            return;
          }
          if (isUnknownSurfaceError(error)) {
            state.dirty = false;
            return;
          }
          // AD-18: never include typed text or raw error payloads in logs.
          report("a2ui.typed_keep_failed", new Error("a2ui.typed_keep failed"));
        }
      })
      .finally(() => {
        if (state.writing === run) {
          state.writing = null;
        }
      });
    state.writing = run;
    return run;
  };

  const flushTyped = async (surfaceId?: string): Promise<void> => {
    if (disposed) {
      return;
    }
    const targets = surfaceId !== undefined ? [surfaceId] : [...typedStates.keys()];
    const waits: Promise<void>[] = [];
    for (const id of targets) {
      const state = typedStates.get(id);
      if (state === undefined) {
        continue;
      }
      if (state.timer !== null) {
        clearTimeout(state.timer);
        state.timer = null;
      }
      if (state.dirty) {
        waits.push(sendTyped(id));
      } else if (state.writing !== null) {
        waits.push(state.writing);
      }
    }
    await Promise.allSettled(waits);
  };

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
    const hasCreate = (batch.messages as unknown[]).some(
      (message) => isRecord(message) && "createSurface" in message,
    );
    if (result.entry === null) {
      clearTypedState(batch.surfaceId);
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
    if (result.entry?.catalogKnown && hasDraftBinding(result.entry.components)) {
      const existingTyped = typedStates.get(batch.surfaceId);
      if (hasCreate) {
        hydrateTyped(batch.surfaceId, current !== null);
      } else if (existingTyped === undefined || !existingTyped.hydratedOnce) {
        hydrateTyped(batch.surfaceId, false);
      }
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
      clearTypedState(surfaceId);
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
      clearTypedState(surfaceId);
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
    onDraftHydrated(surfaceId, listener) {
      let set = draftHydrationListeners.get(surfaceId);
      if (set === undefined) {
        set = new Set();
        draftHydrationListeners.set(surfaceId, set);
      }
      set.add(listener);
      return () => {
        const current = draftHydrationListeners.get(surfaceId);
        current?.delete(listener);
        if (current?.size === 0) {
          draftHydrationListeners.delete(surfaceId);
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
      const sentDraftPaths = actionDraftPaths(entry.components, request.sourceComponentId);
      const snapshotDraft = drafts.get(surfaceId);
      const sentSnapshot = new Map<string, string>();
      if (sentDraftPaths.length > 0 && isRecord(snapshotDraft)) {
        const fullTyped = draftToTyped(snapshotDraft, secretDraftPathsOf(entry.components));
        for (const path of sentDraftPaths) {
          if (Object.getOwnPropertyDescriptor(fullTyped, path) !== undefined) {
            sentSnapshot.set(path, JSON.stringify(fullTyped[path]));
          }
        }
      }
      setEntry(surfaceId, { ...entry, pendingActionId: actionId });
      const release = () => {
        const latest = store.getState().surfaces[surfaceId];
        if (!disposed && latest !== undefined && latest.pendingActionId === actionId) {
          setEntry(surfaceId, { ...latest, pendingActionId: null });
        }
      };
      const succeeded = () => {
        release();
        if (disposed || sentSnapshot.size === 0) {
          return;
        }
        const latest = store.getState().surfaces[surfaceId];
        if (latest === undefined) {
          return;
        }
        const state = getTypedState(surfaceId);
        for (const [path, serialized] of sentSnapshot) {
          state.sentValues.set(path, serialized);
        }
        if (state.persistedNonEmpty || state.dirty) {
          state.version += 1;
          state.dirty = true;
          void sendTyped(surfaceId);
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
      call.then(succeeded, failed);
      return true;
    },
    rememberDraft(surfaceId, value) {
      const entry = store.getState().surfaces[surfaceId];
      if (disposed || entry === undefined) {
        return;
      }
      const cloned = jsonClone(value);
      drafts.set(surfaceId, cloned);
      const state = getTypedState(surfaceId);
      const secretPaths = secretDraftPathsOf(entry.components);
      // Re-enable persistence for any previously sent field once the person edits it again.
      if (state.sentValues.size > 0) {
        const currentFlat = draftToTyped(cloned, secretPaths);
        for (const [path, sentSerialized] of [...state.sentValues]) {
          const nowVal = currentFlat[path];
          if (nowVal === undefined || JSON.stringify(nowVal) !== sentSerialized) {
            state.sentValues.delete(path);
          }
        }
      }
      const typed = draftToTyped(cloned, secretPaths, state.sentValues);
      const isNonEmpty = Object.keys(typed).length > 0;
      state.version += 1;
      if (state.timer !== null) {
        clearTimeout(state.timer);
        state.timer = null;
      }
      if (!isNonEmpty && !state.persistedNonEmpty) {
        state.dirty = false;
        return;
      }
      state.dirty = true;
      state.timer = setTimeout(() => {
        state.timer = null;
        void sendTyped(surfaceId);
      }, A2UI_TYPED_DEBOUNCE_MS);
    },
    draft(surfaceId) {
      return jsonClone(drafts.get(surfaceId));
    },
    flushTyped,
    recordError,
    reportPaint({ surfaceId, revision, receivedAt }) {
      onPaint({ surfaceId, revision, ms: now() - receivedAt, paintedAtMs: Date.now() });
    },
    dispose() {
      disposed = true;
      stop?.();
      stop = null;
      for (const state of typedStates.values()) {
        if (state.timer !== null) {
          clearTimeout(state.timer);
          state.timer = null;
        }
      }
      typedStates.clear();
      listeners.clear();
      draftHydrationListeners.clear();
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
