/**
 * The webview's mirror of A2UI surfaces (A2UI/AD-12, AD-18, INV-4, INV-5; Story 1.4).
 *
 * Rust's `keeper-a2ui` owns every surface: its definition, its `/state`, its revisions, its action
 * log, and its local unsent typed text in `a2ui.db` (outside Syncular replication, isolated by the
 * daemon's authoritative signed-in account with a monotonic turn token). The mirror applies the
 * batches Rust streams only at `/state`, and a click becomes exactly one `a2ui.action_emit` call.
 * What a person types lives under `/draft`: hydrated via `a2ui.typed_get` (preserving concurrent
 * local edits and explicit clears while merging untouched siblings, guarded by per-surface
 * hydration generations), persisted locally via `a2ui.typed_keep` 2 seconds after the last key,
 * flushed immediately on dismiss, `window_end`, `pagehide`, and `beforeunload`, retired when
 * emptied or acknowledged as sent in an action's resolved event context, stripped of secret-marked
 * fields before leaving memory, and preserved intact in memory when the store is locked
 * (`UNAVAILABLE` `reason: "locked"`).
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
  A2UI_TYPED_OWNER_UNKNOWN_REASON,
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
  rememberDraft(surfaceId: string, value: unknown, sourceDraftGen?: number): void;
  /** Monotonic generation of the latest programmatic `/draft` hydration or reset for `surfaceId`. */
  draftGeneration(surfaceId: string): number;
  draft(surfaceId: string): unknown;
  /**
   * Whether the last answer was a refusal because this device does not know who is signed in. That may last
   * for as long as its secret store does not answer, and so is no reason to hold a person up.
   */
  typedOwnerUnknown(): boolean;
  /** Whether `surfaceId` has unsent or in-flight typed persistence waiting to be confirmed. */
  hasPendingTyped(surfaceId: string): boolean;
  /**
   * Synchronously quarantine visible drafts across all live surfaces, cancel obsolete in-flight
   * reads, and revalidate every panel under its own authoritative turn on an account transition.
   */
  invalidateAccount(): void;
  /**
   * Cancels pending debounce timers, drains any edits arriving while writes are in flight, and
   * awaits durable `a2ui.typed_keep` confirmation for `surfaceId` (or every live surface with
   * pending typing when omitted). Resolves `true` only when every targeted surface is durably
   * confirmed (or clean); resolves `false` when any write fails (including `"locked"`), keeping
   * in-memory `/draft` text intact.
   */
  flushTyped(surfaceId?: string): Promise<boolean>;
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

function draftPointerSegments(pointer: unknown): string[] | null {
  if (typeof pointer !== "string" || (pointer !== "/draft" && !pointer.startsWith("/draft/"))) {
    return null;
  }
  const segments = parsePointer(pointer);
  if (segments === null || segments.length < 1 || segments[0] !== "draft") {
    return null;
  }
  if (hasForbiddenSegment(segments)) {
    return null;
  }
  return segments;
}

function isContainer(value: unknown): value is Record<string, unknown> | unknown[] {
  return isRecord(value) || Array.isArray(value);
}

/** Upper bound on auto-vivified draft array indices (matches `@a2ui/web_core`'s `MAX_ARRAY_INDEX`). */
const MAX_DRAFT_ARRAY_INDEX = 10_000;

/** Canonical RFC 6901 array index segment (`0` or digits without a leading zero). */
function parseArrayIndex(segment: string): number | null {
  return /^(0|[1-9][0-9]*)$/.test(segment) ? Number(segment) : null;
}

/**
 * Immutable write into a `/draft` container (object or array), auto-vivifying arrays for canonical
 * numeric pointer segments (unless `mixedContainers` designates that parent container as a plain
 * object) and promoting arrays to plain objects whenever a non-index sibling key appears at the
 * same level so mixed numeric and named keys never drop siblings (H5).
 */
function promoteArrayToObject(arr: readonly unknown[]): Record<string, unknown> {
  const promoted: Record<string, unknown> = {};
  for (let i = 0; i < arr.length; i += 1) {
    if (i in arr && arr[i] !== undefined && arr[i] !== null) {
      promoted[String(i)] = arr[i];
    }
  }
  return promoted;
}

export type DraftContainerKind = "object" | "array";

function setDraftAt(
  root: unknown,
  segments: readonly string[],
  value: unknown,
  mixedContainers?: ReadonlySet<string>,
  prefix: readonly string[] = ["draft"],
  containerKinds?: ReadonlyMap<string, DraftContainerKind>,
): unknown {
  if (segments.length === 0) {
    return value;
  }
  const [head, ...rest] = segments as [string, ...string[]];
  const nextPrefix = [...prefix, head];
  const parentPtr = formatPointer(prefix);
  const forceObject =
    mixedContainers?.has(parentPtr) === true || containerKinds?.get(parentPtr) === "object";
  const index = parseArrayIndex(head);
  if (Array.isArray(root)) {
    if (!forceObject && index !== null && index <= MAX_DRAFT_ARRAY_INDEX) {
      const copy = [...root];
      while (copy.length < index) {
        copy.push(null);
      }
      copy[index] = setDraftAt(
        copy[index],
        rest,
        value,
        mixedContainers,
        nextPrefix,
        containerKinds,
      );
      return copy;
    }
    const promoted = promoteArrayToObject(root);
    promoted[head] = setDraftAt(
      promoted[head],
      rest,
      value,
      mixedContainers,
      nextPrefix,
      containerKinds,
    );
    return promoted;
  }
  if (root === undefined || root === null) {
    if (!forceObject && index !== null && index <= MAX_DRAFT_ARRAY_INDEX) {
      const copy: unknown[] = [];
      while (copy.length < index) {
        copy.push(null);
      }
      copy[index] = setDraftAt(undefined, rest, value, mixedContainers, nextPrefix, containerKinds);
      return copy;
    }
    return {
      [head]: setDraftAt(undefined, rest, value, mixedContainers, nextPrefix, containerKinds),
    };
  }
  if (!isRecord(root)) {
    if (containerKinds?.has(parentPtr) || mixedContainers?.has(parentPtr)) {
      if (!forceObject && index !== null && index <= MAX_DRAFT_ARRAY_INDEX) {
        const copy: unknown[] = [];
        while (copy.length < index) {
          copy.push(null);
        }
        copy[index] = setDraftAt(
          undefined,
          rest,
          value,
          mixedContainers,
          nextPrefix,
          containerKinds,
        );
        return copy;
      }
      return {
        [head]: setDraftAt(undefined, rest, value, mixedContainers, nextPrefix, containerKinds),
      };
    }
    throw new PointerWriteError(`'${head}' is under a primitive draft value.`);
  }
  const copy: Record<string, unknown> = { ...root };
  const existing =
    Object.getOwnPropertyDescriptor(copy, head) !== undefined ? copy[head] : undefined;
  copy[head] = setDraftAt(existing, rest, value, mixedContainers, nextPrefix, containerKinds);
  return copy;
}

function ensureObjectContainerAt(
  root: unknown,
  segments: readonly string[],
  mixedContainers: ReadonlySet<string>,
  prefix: readonly string[] = ["draft"],
): unknown {
  if (segments.length === 0) {
    if (Array.isArray(root)) {
      return promoteArrayToObject(root);
    }
    return isRecord(root) ? { ...root } : {};
  }
  const [head, ...rest] = segments as [string, ...string[]];
  const nextPrefix = [...prefix, head];
  const forceObject = mixedContainers.has(formatPointer(prefix));
  const index = parseArrayIndex(head);
  if (Array.isArray(root)) {
    if (!forceObject && index !== null && index <= MAX_DRAFT_ARRAY_INDEX) {
      const copy = [...root];
      while (copy.length < index) {
        copy.push(null);
      }
      copy[index] = ensureObjectContainerAt(copy[index], rest, mixedContainers, nextPrefix);
      return copy;
    }
    const promoted = promoteArrayToObject(root);
    promoted[head] = ensureObjectContainerAt(promoted[head], rest, mixedContainers, nextPrefix);
    return promoted;
  }
  if (root === undefined || root === null) {
    if (!forceObject && index !== null && index <= MAX_DRAFT_ARRAY_INDEX) {
      const copy: unknown[] = [];
      while (copy.length < index) {
        copy.push(null);
      }
      copy[index] = ensureObjectContainerAt(undefined, rest, mixedContainers, nextPrefix);
      return copy;
    }
    return { [head]: ensureObjectContainerAt(undefined, rest, mixedContainers, nextPrefix) };
  }
  if (!isRecord(root)) {
    return { [head]: ensureObjectContainerAt(undefined, rest, mixedContainers, nextPrefix) };
  }
  const copy: Record<string, unknown> = { ...root };
  const existing =
    Object.getOwnPropertyDescriptor(copy, head) !== undefined ? copy[head] : undefined;
  copy[head] = ensureObjectContainerAt(existing, rest, mixedContainers, nextPrefix);
  return copy;
}

/**
 * Every `/draft` container pointer (such as `"/draft"` or `"/draft/form"`) whose component bindings
 * mix canonical array indices (e.g. `"0"`) with non-index keys (e.g. `"b"`). Initializing and
 * hydrating those containers as plain objects prevents `@a2ui/web_core`'s `DataModel` from
 * auto-vivifying an Array on numeric-first edits and raising `A2uiDataError` on named siblings.
 */
export function mixedDraftContainersOf(
  components: readonly Record<string, unknown>[],
): ReadonlySet<string> {
  const seen = new Map<string, { hasIndex: boolean; hasNonIndex: boolean }>();
  const stack: unknown[] = [];
  for (const component of components) {
    stack.push(component);
  }
  while (stack.length > 0) {
    const node = stack.pop();
    if (Array.isArray(node)) {
      for (let i = 0; i < node.length; i += 1) {
        stack.push(node[i]);
      }
    } else if (isRecord(node)) {
      const segments = draftPointerSegments(node["@path"]);
      if (segments !== null && segments.length >= 2) {
        for (let i = 1; i < segments.length; i += 1) {
          const parentPtr = formatPointer(segments.slice(0, i));
          const child = segments[i] as string;
          let info = seen.get(parentPtr);
          if (info === undefined) {
            info = { hasIndex: false, hasNonIndex: false };
            seen.set(parentPtr, info);
          }
          const idx = parseArrayIndex(child);
          if (idx !== null && idx <= MAX_DRAFT_ARRAY_INDEX) {
            info.hasIndex = true;
          } else {
            info.hasNonIndex = true;
          }
        }
      }
      for (const child of Object.values(node)) {
        stack.push(child);
      }
    }
  }
  const mixed = new Set<string>();
  for (const [parentPtr, info] of seen) {
    if (info.hasIndex && info.hasNonIndex) {
      mixed.add(parentPtr);
    }
  }
  return mixed;
}

/**
 * Whether every child binding directly under `/draft` uses a canonical array index (e.g.
 * `/draft/0`, `/draft/1`) with no non-index direct children, so `/draft` itself should stay an
 * Array (`[]`) on empty hydration resets instead of becoming a plain object `{}`.
 */
export function isNumericDraftRoot(components: readonly Record<string, unknown>[]): boolean {
  let hasIndex = false;
  let hasNonIndex = false;
  const stack: unknown[] = [];
  for (const component of components) {
    stack.push(component);
  }
  while (stack.length > 0) {
    const node = stack.pop();
    if (Array.isArray(node)) {
      for (let i = 0; i < node.length; i += 1) {
        stack.push(node[i]);
      }
    } else if (isRecord(node)) {
      const segments = draftPointerSegments(node["@path"]);
      if (segments !== null && segments.length >= 2) {
        const child = segments[1] as string;
        const idx = parseArrayIndex(child);
        if (idx !== null && idx <= MAX_DRAFT_ARRAY_INDEX) {
          hasIndex = true;
        } else {
          hasNonIndex = true;
        }
      }
      for (const child of Object.values(node)) {
        stack.push(child);
      }
    }
  }
  return hasIndex && !hasNonIndex;
}

/**
 * Convert a plain object whose own keys are strictly canonical array indices (e.g. `{}`,
 * `{"0":"old"}`, `{"0":""}`, `{"2":"two"}`) into a matching Array, preserving indices and sparse
 * holes. Returns `null` if any non-index named sibling key is present so real named siblings stay
 * intact as object properties.
 */
function normalizeIndexOnlyObjectToArray(obj: Record<string, unknown>): unknown[] | null {
  const entries = Object.entries(obj);
  let maxIndex = -1;
  const indexed: [number, unknown][] = [];
  for (const [key, value] of entries) {
    const idx = parseArrayIndex(key);
    if (idx === null || idx > MAX_DRAFT_ARRAY_INDEX) {
      return null;
    }
    if (idx > maxIndex) {
      maxIndex = idx;
    }
    indexed.push([idx, value]);
  }
  if (maxIndex < 0) {
    return [];
  }
  const arr = new Array<unknown>(maxIndex + 1);
  for (const [idx, value] of indexed) {
    arr[idx] = value;
  }
  return arr;
}

/**
 * Classify every bound container path under `/draft` (root and nested paths such as `/draft/rows`):
 * - `"object"` whenever any named (non-index) child key is bound there (mixed OR named-only),
 * - `"array"` whenever every child key bound there is a canonical array index (`0`, `1`, …).
 */
export function draftContainerKindsOf(
  components: readonly Record<string, unknown>[],
): ReadonlyMap<string, DraftContainerKind> {
  const seen = new Map<string, { hasIndex: boolean; hasNonIndex: boolean }>();
  const stack: unknown[] = [];
  for (const component of components) {
    stack.push(component);
  }
  while (stack.length > 0) {
    const node = stack.pop();
    if (Array.isArray(node)) {
      for (let i = 0; i < node.length; i += 1) {
        stack.push(node[i]);
      }
    } else if (isRecord(node)) {
      const segments = draftPointerSegments(node["@path"]);
      if (segments !== null && segments.length >= 2) {
        for (let i = 1; i < segments.length; i += 1) {
          const parentPtr = formatPointer(segments.slice(0, i));
          const child = segments[i] as string;
          let info = seen.get(parentPtr);
          if (info === undefined) {
            info = { hasIndex: false, hasNonIndex: false };
            seen.set(parentPtr, info);
          }
          const idx = parseArrayIndex(child);
          if (idx !== null && idx <= MAX_DRAFT_ARRAY_INDEX) {
            info.hasIndex = true;
          } else {
            info.hasNonIndex = true;
          }
        }
      }
      for (const child of Object.values(node)) {
        stack.push(child);
      }
    }
  }
  const kinds = new Map<string, DraftContainerKind>();
  for (const [parentPtr, info] of seen) {
    if (info.hasNonIndex) {
      kinds.set(parentPtr, "object");
    } else if (info.hasIndex) {
      kinds.set(parentPtr, "array");
    }
  }
  return kinds;
}

/**
 * Recursively normalize a `/draft` tree against `containerKinds`:
 * - Promotes arrays to plain objects wherever a bound container requires named keys (mixed or
 *   named-only), preserving existing indexed entries as string keys.
 * - Converts index-only plain objects to arrays wherever a bound container has numeric-only keys,
 *   while preserving any container that still holds named sibling properties untouched.
 */
function normalizeDraftNode(
  node: unknown,
  prefix: readonly string[],
  containerKinds: ReadonlyMap<string, DraftContainerKind>,
): unknown {
  if (node === undefined) {
    return node;
  }
  const ptr = formatPointer(prefix);
  const kind = containerKinds.get(ptr);
  if (node === null) {
    if (kind === "array") {
      return [];
    }
    if (kind === "object") {
      return {};
    }
    return node;
  }
  let current = node;
  if (kind === "object") {
    if (Array.isArray(current)) {
      current = promoteArrayToObject(current);
    } else if (!isRecord(current)) {
      // Incompatible retained scalar where an object container is now bound (R922).
      return {};
    }
  } else if (kind === "array") {
    if (isRecord(current)) {
      const arr = normalizeIndexOnlyObjectToArray(current);
      if (arr !== null) {
        current = arr;
      }
    } else if (!Array.isArray(current)) {
      // Incompatible retained scalar where an array container is now bound (R922).
      return [];
    }
  }
  if (Array.isArray(current)) {
    const out = new Array<unknown>(current.length);
    for (let i = 0; i < current.length; i += 1) {
      if (i in current) {
        out[i] = normalizeDraftNode(current[i], [...prefix, String(i)], containerKinds);
      }
    }
    return out;
  }
  if (isRecord(current)) {
    const out: Record<string, unknown> = {};
    for (const [key, val] of Object.entries(current)) {
      out[key] = normalizeDraftNode(val, [...prefix, key], containerKinds);
    }
    return out;
  }
  return current;
}

/**
 * Normalize `draft` for `@a2ui/web_core`'s `DataModel`, initializing any mixed numeric+named
 * container paths as plain objects (and converting any numeric-only Array there to a plain object)
 * while bidirectionally normalizing all bound container paths (root and nested) according to
 * `containerKinds` (promoting arrays to objects where named keys are bound, and converting
 * index-only objects to arrays where only numeric keys are bound while preserving named siblings).
 */
export function prepareSurfaceDraft(
  draft: unknown,
  mixedContainers: ReadonlySet<string>,
  numericRoot = false,
  containerKinds?: ReadonlyMap<string, DraftContainerKind>,
): unknown {
  const effectiveNumericRoot =
    numericRoot || (containerKinds !== undefined && containerKinds.get("/draft") === "array");
  const normalizeValue = (value: unknown): unknown => {
    if (value === undefined) {
      return undefined;
    }
    let next: unknown = value;
    if (containerKinds !== undefined && containerKinds.size > 0) {
      next = normalizeDraftNode(next, ["draft"], containerKinds);
    }
    if (effectiveNumericRoot && !mixedContainers.has("/draft") && isRecord(next)) {
      const normalized = normalizeIndexOnlyObjectToArray(next);
      if (normalized !== null) {
        return normalized;
      }
    }
    return next;
  };
  if (mixedContainers.size === 0) {
    return normalizeValue(draft);
  }
  const isEmptyObject = isRecord(draft) && Object.keys(draft).length === 0;
  const isEmptyArray = Array.isArray(draft) && draft.length === 0;
  let current: unknown =
    draft === undefined || ((isEmptyObject || isEmptyArray) && !mixedContainers.has("/draft"))
      ? undefined
      : jsonClone(normalizeValue(draft));
  const paths = [...mixedContainers]
    .map((ptr) => parsePointer(ptr))
    .filter((segs): segs is string[] => segs !== null && segs.length >= 1 && segs[0] === "draft")
    .sort((a, b) => a.length - b.length);
  for (const segs of paths) {
    current = ensureObjectContainerAt(current, segs.slice(1), mixedContainers);
  }
  return normalizeValue(current);
}

/** Every canonical `/draft` or `/draft/...` pointer bound by a secret-marked component in `components`. */
export function secretDraftPathsOf(
  components: readonly Record<string, unknown>[],
): ReadonlySet<string> {
  const paths = new Set<string>();
  for (const component of components) {
    if (!isSecretA2uiComponent(component)) {
      continue;
    }
    const stack: unknown[] = Object.values(component);
    while (stack.length > 0) {
      const node = stack.pop();
      if (Array.isArray(node)) {
        for (let i = 0; i < node.length; i += 1) {
          stack.push(node[i]);
        }
      } else if (isRecord(node)) {
        const segments = draftPointerSegments(node["@path"]);
        if (segments !== null) {
          paths.add(formatPointer(segments));
        }
        for (const child of Object.values(node)) {
          stack.push(child);
        }
      }
    }
  }
  return paths;
}

/** Whether RFC 6901 pointer `ancestor` equals or is a strict segment prefix of `candidate`. */
function pointerCovers(ancestor: readonly string[], candidate: readonly string[]): boolean {
  return (
    candidate.length >= ancestor.length &&
    ancestor.every((token, index) => candidate[index] === token)
  );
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
      if (draftPointerSegments(item["@path"]) !== null) {
        return true;
      }
      for (const child of Object.values(item)) {
        stack.push(child);
      }
    }
  }
  return false;
}

/** Whether any component in `components` binds a path at or under `/draft`. */
function hasDraftBinding(components: readonly Record<string, unknown>[]): boolean {
  return components.some((component) => containsDraftPath(component));
}

/** Whether the action's event context definition references any path under `/draft`. */
function actionReferencesDraft(
  components: readonly Record<string, unknown>[],
  sourceComponentId: string,
  eventName: string,
): boolean {
  const component = components.find((item) => item.id === sourceComponentId);
  if (component === undefined || !isRecord(component.action)) {
    return false;
  }
  const event = component.action.event;
  if (!isRecord(event) || event.name !== eventName) {
    return false;
  }
  return containsDraftPath(event.context);
}

/**
 * Collect every `/draft/...` leaf pointer (and its serialized value) from `fullTyped` that was
 * actually bound in `component.action.event.context` (matching `eventName`) and included in the
 * resolved outbound `resolvedContext`. Never traverses `userMessage`, `functionCall`, or `@checks`,
 * and matches exact pointers as well as nested descendant leaves on RFC 6901 pointer segments.
 */
function collectSentDraftSnapshot(
  components: readonly Record<string, unknown>[],
  sourceComponentId: string,
  eventName: string,
  resolvedContext: unknown,
  fullTyped: Record<string, unknown>,
): Map<string, string> {
  const snapshot = new Map<string, string>();
  if (!isRecord(resolvedContext)) {
    return snapshot;
  }
  const component = components.find((item) => item.id === sourceComponentId);
  if (component === undefined || !isRecord(component.action)) {
    return snapshot;
  }
  const event = component.action.event;
  if (!isRecord(event) || event.name !== eventName || !isRecord(event.context)) {
    return snapshot;
  }
  const fullEntries: { pointer: string; segments: string[]; serialized: string }[] = [];
  for (const [pointer, value] of Object.entries(fullTyped)) {
    const segments = parsePointer(pointer);
    if (segments !== null && segments.length >= 2 && segments[0] === "draft") {
      fullEntries.push({ pointer, segments, serialized: JSON.stringify(value) });
    }
  }
  if (fullEntries.length === 0) {
    return snapshot;
  }

  const addMatchedLeaves = (
    boundSegments: readonly string[],
    resolvedValue?: unknown,
    verifyResolved = false,
  ) => {
    for (const item of fullEntries) {
      if (!pointerCovers(boundSegments, item.segments)) {
        continue;
      }
      if (verifyResolved) {
        const rel = item.segments.slice(boundSegments.length);
        const resolvedLeaf = rel.length === 0 ? resolvedValue : getAt(resolvedValue, rel);
        if (resolvedLeaf === undefined || JSON.stringify(resolvedLeaf) !== item.serialized) {
          continue;
        }
      }
      snapshot.set(item.pointer, item.serialized);
    }
  };

  const walk = (spec: unknown, resolved: unknown) => {
    if (resolved === undefined) {
      return;
    }
    if (isRecord(spec)) {
      const directSegments = draftPointerSegments(spec["@path"]);
      if (directSegments !== null) {
        addMatchedLeaves(directSegments, resolved, true);
        return;
      }
      // Never traverse A2UI v1.0 function-call expressions (`{ "@call": "required", ... }`): they
      // transmit only the call's derived result (such as a validation boolean), not the person's
      // raw draft text (H7). Plain context properties named `call` (e.g. `{ call: { "@path": ... } }`)
      // are NOT function calls and must be traversed normally (M9).
      if (typeof spec["@call"] === "string") {
        return;
      }
      if (isRecord(resolved)) {
        for (const [key, childSpec] of Object.entries(spec)) {
          if (Object.getOwnPropertyDescriptor(resolved, key) !== undefined) {
            walk(childSpec, resolved[key]);
          }
        }
      }
      return;
    }
    if (Array.isArray(spec) && Array.isArray(resolved)) {
      for (let i = 0; i < spec.length && i < resolved.length; i += 1) {
        walk(spec[i], resolved[i]);
      }
    }
  };

  walk(event.context, resolvedContext);
  return snapshot;
}

/** Marker for an explicitly cleared leaf inside a raw `/draft` snapshot. */
const EMPTY_DRAFT_LEAF = Symbol("empty_draft_leaf");

/**
 * Flatten a raw `/draft` container (object or array) into leaf `/draft/...` pointers (without
 * stripping secrets), preserving explicit empty leaves (`""`, `null`, `undefined`, `[]`, `{}`) as
 * {@link EMPTY_DRAFT_LEAF} so local edits and explicit local clears during hydration can be
 * distinguished from untouched sibling fields (H5).
 */
function flattenRawDraft(
  draft: unknown,
  mixedContainers?: ReadonlySet<string>,
): Map<string, unknown> {
  const out = new Map<string, unknown>();
  if (!isContainer(draft)) {
    return out;
  }
  const walk = (node: unknown, prefix: readonly string[]) => {
    if (Array.isArray(node)) {
      if (node.length === 0) {
        if (prefix.length >= 2) {
          out.set(formatPointer(prefix), EMPTY_DRAFT_LEAF);
        }
        return;
      }
      for (let i = 0; i < node.length; i += 1) {
        // Sparse array holes (`!(i in node)` / `undefined`) and auto-vivified `null` padding are
        // NOT explicit user clears; skipping them ensures editing row 1 while loading never
        // generates a clear tombstone for untouched row 0 (H5). Removing a previously populated
        // element is still detected by comparing `prevMap` against `nextMap`.
        if (!(i in node)) {
          continue;
        }
        const value = node[i];
        if (value === undefined || value === null) {
          continue;
        }
        const next = [...prefix, String(i)];
        if (value === "") {
          out.set(formatPointer(next), EMPTY_DRAFT_LEAF);
          continue;
        }
        if (isContainer(value)) {
          walk(value, next);
          continue;
        }
        if (typeof value === "number" && !Number.isFinite(value)) {
          continue;
        }
        out.set(formatPointer(next), jsonClone(value));
      }
      return;
    }
    if (isRecord(node)) {
      const entries = Object.entries(node);
      if (entries.length === 0) {
        const ptr = formatPointer(prefix);
        if (prefix.length >= 2 && mixedContainers?.has(ptr) !== true) {
          out.set(ptr, EMPTY_DRAFT_LEAF);
        }
        return;
      }
      for (const [key, value] of entries) {
        const next = [...prefix, key];
        if (hasForbiddenSegment(next)) {
          continue;
        }
        if (value === undefined || value === null || value === "") {
          out.set(formatPointer(next), EMPTY_DRAFT_LEAF);
          continue;
        }
        if (isContainer(value)) {
          walk(value, next);
          continue;
        }
        if (typeof value === "number" && !Number.isFinite(value)) {
          continue;
        }
        out.set(formatPointer(next), jsonClone(value));
      }
    }
  };
  walk(draft, ["draft"]);
  return out;
}

function canonicalTypedString(typed: Record<string, unknown>): string {
  const sorted: Record<string, unknown> = {};
  for (const key of Object.keys(typed).sort()) {
    sorted[key] = typed[key];
  }
  return JSON.stringify(sorted);
}

function parseSecretSegments(secretPaths: ReadonlySet<string>): string[][] {
  const secretSegments: string[][] = [];
  for (const path of secretPaths) {
    const parsed = parsePointer(path);
    if (parsed !== null && parsed.length >= 1 && parsed[0] === "draft") {
      secretSegments.push(parsed);
    }
  }
  return secretSegments;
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

interface SentMarker {
  serialized: string;
  originTurn: number;
  editVersion: number;
}

function sentSerializedOf(entry: string | SentMarker | undefined): string | undefined {
  if (entry === undefined) {
    return undefined;
  }
  return typeof entry === "string" ? entry : entry.serialized;
}

/**
 * Flatten a `/draft` subtree (object or array) into a canonical `/draft/...` leaf pointer map for
 * `a2ui.typed_keep`, stripping secret-marked paths (including root `/draft` and nested array
 * descendants) and omitting cleared/empty fields (`""`, `null`, `undefined`, empty arrays, empty
 * objects) so clearing all fields produces `{}` (H5, H8).
 */
export function draftToTyped(
  draft: unknown,
  secretPaths: ReadonlySet<string>,
  sentValues?: ReadonlyMap<string, string | SentMarker>,
): Record<string, unknown> {
  if (!isContainer(draft)) {
    return {};
  }
  const secretSegments = parseSecretSegments(secretPaths);
  if (secretSegments.some((secret) => secret.length === 1)) {
    return {};
  }
  const out: Record<string, unknown> = {};
  const walk = (node: unknown, prefix: readonly string[]) => {
    if (Array.isArray(node)) {
      for (let i = 0; i < node.length; i += 1) {
        const value = node[i];
        if (value === undefined || value === null || value === "") {
          continue;
        }
        const next = [...prefix, String(i)];
        if (isSecretPointer(next, secretSegments)) {
          continue;
        }
        if (isContainer(value)) {
          walk(value, next);
          continue;
        }
        if (typeof value === "number" && !Number.isFinite(value)) {
          continue;
        }
        const pointer = formatPointer(next);
        const cloned = jsonClone(value);
        if (
          sentValues !== undefined &&
          sentSerializedOf(sentValues.get(pointer)) === JSON.stringify(cloned)
        ) {
          continue;
        }
        out[pointer] = cloned;
      }
      return;
    }
    if (isRecord(node)) {
      for (const [key, value] of Object.entries(node)) {
        if (value === undefined || value === null || value === "") {
          continue;
        }
        const next = [...prefix, key];
        if (hasForbiddenSegment(next) || isSecretPointer(next, secretSegments)) {
          continue;
        }
        if (isContainer(value)) {
          walk(value, next);
          continue;
        }
        if (typeof value === "number" && !Number.isFinite(value)) {
          continue;
        }
        const pointer = formatPointer(next);
        const cloned = jsonClone(value);
        if (
          sentValues !== undefined &&
          sentSerializedOf(sentValues.get(pointer)) === JSON.stringify(cloned)
        ) {
          continue;
        }
        out[pointer] = cloned;
      }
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
  const [head, ...tail] = rest as [string, ...string[]];
  if (Array.isArray(node)) {
    const index = parseArrayIndex(head);
    if (index === null || index >= node.length) {
      return { value: node, emptied: false };
    }
    const copy = [...node];
    if (tail.length === 0) {
      copy[index] = null;
      return {
        value: copy,
        emptied: copy.every((item) => item === null || item === undefined),
      };
    }
    const nested = stripNestedSecret(copy[index], tail);
    if (nested.emptied) {
      copy[index] = null;
      return {
        value: copy,
        emptied: copy.every((item) => item === null || item === undefined),
      };
    }
    copy[index] = nested.value;
    return { value: copy, emptied: false };
  }
  if (!isRecord(node)) {
    return { value: node, emptied: false };
  }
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

/** Strip every path in `paths` from an in-memory `/draft` container (object or array). */
function stripPathsFromDraft(draft: unknown, paths: ReadonlySet<string>): unknown {
  if (!isContainer(draft) || paths.size === 0) {
    return draft;
  }
  const secretSegments = parseSecretSegments(paths);
  if (secretSegments.some((secret) => secret.length === 1)) {
    return undefined;
  }
  let current: unknown = jsonClone(draft);
  for (const secret of secretSegments) {
    const stripped = stripNestedSecret(current, secret.slice(1));
    if (stripped.emptied) {
      return undefined;
    }
    current = stripped.value;
  }
  return current;
}

/**
 * Reconstruct a `/draft` subtree (object or array) from Rust's `/draft/...` pointer map
 * (`a2ui.typed_get`), stripping any secret-marked paths (root `/draft`, exact, descendant, or
 * nested object/array descendant under an ancestor pointer) (H5, H8).
 */
export function typedToDraft(
  typed: Record<string, unknown>,
  secretPaths: ReadonlySet<string>,
  mixedContainers?: ReadonlySet<string>,
  containerKinds?: ReadonlyMap<string, DraftContainerKind>,
): Record<string, unknown> | unknown[] | undefined {
  const secretSegments = parseSecretSegments(secretPaths);
  if (secretSegments.some((secret) => secret.length === 1)) {
    return undefined;
  }
  let draft: unknown;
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
      draft = setDraftAt(
        draft,
        segments.slice(1),
        value,
        mixedContainers,
        ["draft"],
        containerKinds,
      );
      any = true;
    } catch {
      // Ignore malformed conflicting paths without logging typed content.
    }
  }
  if (!any) {
    return undefined;
  }
  if (containerKinds !== undefined && containerKinds.size > 0) {
    draft = normalizeDraftNode(draft, ["draft"], containerKinds);
  }
  if (Array.isArray(draft)) {
    return draft.length > 0 ? draft : undefined;
  }
  return isRecord(draft) && Object.keys(draft).length > 0 ? draft : undefined;
}

function isLockedError(error: unknown): boolean {
  return (
    isA2uiCallError(error) && error.code === "UNAVAILABLE" && error.reason === A2UI_LOCKED_REASON
  );
}

/** This device does not know yet who is signed in. The text waits here, as under a lock. */
function isOwnerUnknownError(error: unknown): boolean {
  return (
    isA2uiCallError(error) &&
    error.code === "UNAVAILABLE" &&
    error.reason === A2UI_TYPED_OWNER_UNKNOWN_REASON
  );
}

function isUnavailableError(error: unknown): boolean {
  return isA2uiCallError(error) && error.code === "UNAVAILABLE";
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
  /** Monotonic per-surface generation bumped on delete, forget, recreate, or owner/document change (H7). */
  const surfaceGens = new Map<string, number>();
  /** Monotonic per-surface lifecycle generation bumped ONLY when detached/deleted/forgotten so obsolete resyncs are ignored. */
  const resyncGens = new Map<string, number>();
  /** Monotonic per-surface programmatic `/draft` reset/hydration generation for distinguishing fresh user input from stale replays. */
  const draftGens = new Map<string, number>();
  const bumpSurfaceGen = (surfaceId: string): number => {
    const next = (surfaceGens.get(surfaceId) ?? 0) + 1;
    surfaceGens.set(surfaceId, next);
    return next;
  };
  const bumpResyncGen = (surfaceId: string): number => {
    const next = (resyncGens.get(surfaceId) ?? 0) + 1;
    resyncGens.set(surfaceId, next);
    return next;
  };
  const bumpDraftGen = (surfaceId: string): number => {
    const next = (draftGens.get(surfaceId) ?? 0) + 1;
    draftGens.set(surfaceId, next);
    return next;
  };
  interface FieldEditVersion {
    version: number;
    originTurn: number;
  }
  interface LocalPointerIntent {
    /** `EMPTY_DRAFT_LEAF` for an explicit clear, or the raw JSON-cloned value for a non-empty edit. */
    value: unknown;
    /** Monotonic `state.version` at which this pointer was last edited or cleared. */
    version: number;
    /**
     * Originating Rust `(owner, document)` turn at the moment of input:
     * - `number`: bound strictly to that exact turn;
     * - `null`: unscoped (typed without an observed turn), never merged onto any turn.
     */
    originTurn: number | null;
  }
  interface PendingRetirement {
    /** Serialized value that was sent in the accepted action. */
    sentSerialized: string;
    /**
     * Serialized value last known persisted on disk before the action retired this pointer,
     * protecting genuinely newer persisted values from another source while still catching
     * older persisted prefixes (e.g. `"sen"` on disk when `"sent"` was submitted before debounce).
     */
    preSendBaseline: string | undefined;
    /** Any local values dispatched via `a2ui.typed_keep` before retirement (covering lost replies). */
    knownLocalValues: Set<string>;
    originTurn: number;
    retiredVersion: number;
  }
  interface QuarantinedTurnState {
    originTurn: number;
    turnSessionId: number;
    localIntents: Map<string, LocalPointerIntent>;
    pendingRetirements: Map<string, PendingRetirement>;
    sentValues: Map<string, SentMarker>;
    lastKnownDiskFlat: Map<string, string>;
    dispatchedValues: Map<string, Set<string>>;
    fieldEditVersions: Map<string, FieldEditVersion>;
    dirty: boolean;
    mayBePersisted: boolean;
  }
  interface HydrationTracker {
    gen: number;
    replaceExisting: boolean;
    fromTurnless: boolean;
    sweepId: number | undefined;
    sweptBatchTurn: number | undefined;
    fromLockSweep: boolean;
    /** Mirror-wide monotonic dispatch order for sibling read staleness checks (R906/R907). */
    dispatchSeq: number;
    /** Set when another sibling observed a turn change while this read was in flight. */
    recheckAfterResolve: boolean;
    /** Per-surface request order stamped AT DISPATCH TIME (R914). */
    requestSeq: number;
    priorTurn: number | undefined;
    priorObservedTurn: number | undefined;
    priorLastObservedTurn: number | undefined;
    hadUnscopedBeforeStart: boolean;
    writeSeqAtStart: number;
    writingAtStart: boolean;
    dispatchedWriteSeqAtStart: number;
    settledWriteSeqAtStart: number;
  }
  interface TypedState {
    version: number;
    hydrationGen: number;
    /** Monotonic id of the active owner/document session, preserved across same-turn lock/unlock. */
    turnSessionId: number;
    /**
     * Monotonic sequence stamped at dispatch time for every outgoing RPC (`typed_get`, `typed_keep`,
     * preflight, `action_emit`) and on receipt for watch turn observations (R914).
     */
    nextObservationSeq: number;
    /** Highest sequence number of a confirmed authoritative observation on this surface (R914). */
    lastConfirmedObservationSeq: number;
    /** Exact `writeVersion` attempted by the most recent failing write on the active session (R901). */
    lastFailedWriteVersion: number | null;
    /** Monotonic counter incremented on every acknowledged same-turn `a2ui.typed_keep`. */
    committedWriteSeq: number;
    /** Monotonic counter incremented right before every `a2ui.typed_keep` dispatch. */
    dispatchedWriteSeq: number;
    /** Monotonic counter incremented whenever an `a2ui.typed_keep` settles (success or error). */
    settledWriteSeq: number;
    /** Turn token of the most recently settled `a2ui.typed_keep` write on this surface. */
    lastSettledWriteTurn: number | undefined;
    /** Highest `state.version` durably acknowledged per `surfaceGen`. */
    ackedVersionByGen: Map<number, number>;
    /** Highest `state.version` durably acknowledged per `turnSessionId`. */
    ackedVersionBySession: Map<number, number>;
    /** Highest dirty `state.version` discarded by an owner/document switch per `surfaceGen`. */
    discardedDirtyVersionByGen: Map<number, number>;
    /** Highest watch batch revision whose `turn` was reconciled for this surface instance. */
    highestTurnBatchRev: number;
    /** Confirmed Rust turn from the latest completed `a2ui.typed_get` / `a2ui.typed_keep`. */
    turn: number | undefined;
    /** Active turn observed from watch batches or completed hydrations (cleared while quarantined). */
    observedBatchTurn: number | undefined;
    /** Last authoritative turn observed for this surface instance, retained across draftless and quarantined states. */
    lastObservedTurn: number | undefined;
    /** True after `a2ui.typed_get` failed while `turn === undefined` until a read succeeds. */
    hydrationFailed: boolean;
    /**
     * Set when an authoritative batch turn change invalidates dirty unconfirmed edits before
     * `maybeHydrate` starts the replacement hydration (and carried across superseding switches),
     * then pinned to `discardingOnHydrationGen`.
     */
    pendingOwnerDiscard: boolean;
    /**
     * Active `hydrationGen` superseding unconfirmed dirty edits from a prior turn; keeps
     * `hasPendingTyped` true and forces waiting flushes to report `false`.
     */
    discardingOnHydrationGen: number | null;
    dirty: boolean;
    /**
     * True once any non-empty `a2ui.typed_keep` has been dispatched (or `a2ui.typed_get` saw
     * persisted data) until an empty `{}` clear succeeds or `a2ui.typed_get` confirms empty, so a
     * lost first reply never skips a follow-up clear (H4).
     */
    mayBePersisted: boolean;
    hydratedOnce: boolean;
    timer: ReturnType<typeof setTimeout> | null;
    hydrating: Promise<void> | null;
    wakeHydrating: (() => void) | null;
    activeHydration: HydrationTracker | null;
    writing: Promise<boolean> | null;
    /** `/draft/...` pointers whose current visible value was already sent by an action, bound to `(originTurn, editVersion)`. */
    sentValues: Map<string, SentMarker>;
    /** Acknowledged action retirements carried across same-turn redraws until confirmed removed. */
    pendingRetirements: Map<string, PendingRetirement>;
    /** Unacknowledged local leaf edits and explicit clears, bound to their originating turn. */
    localIntents: Map<string, LocalPointerIntent>;
    /** Last persisted flat values known on disk for the active turn (pointer -> JSON string). */
    lastKnownDiskFlat: Map<string, string>;
    /** Local values dispatched via `a2ui.typed_keep` on the active turn before confirmation. */
    dispatchedValues: Map<string, Set<string>>;
    /**
     * Per-pointer monotonic scoped edit version retained across successful saves and same-turn
     * quarantine so delayed action acknowledgements never retire a cleared-and-retyped field of
     * identical value, and unscoped locked-period edits never increment or veto a scoped turn.
     */
    fieldEditVersions: Map<string, FieldEditVersion>;
    /**
     * Turn-bound edits and retirements quarantined when an authoritative read or action preflight
     * returns `UNAVAILABLE` (e.g. locked/offline), kept separate from the replayable visible draft
     * and restored ONLY after a subsequent `a2ui.typed_get` confirms `originTurn`.
     */
    quarantined: QuarantinedTurnState | null;
    /**
     * Discarded unscoped draft leaves kept until the next confirmed hydration finishes so stale
     * echoes of pre-lock fields are never re-adopted onto another account.
     */
    staleClearedSnapshot: Map<string, string>;
    /** Secret paths ever declared on this surface instance; sticky across definition updates (H8). */
    everSecretPaths: Set<string>;
  }
  interface DiscardRecord {
    seq: number;
    surfaceId: string;
    state: TypedState;
    surfaceGen: number;
    turnSessionId: number;
    version: number;
    unconditional: boolean;
  }
  const typedStates = new Map<string, TypedState>();
  const openingBatches = new WeakSet<A2uiBatchVm>();
  let globalDiscardSeq = 0;
  let currentSweepId = 0;
  let globalReadSeq = 0;
  let ownerUnknown = false;
  const recentDiscards: DiscardRecord[] = [];
  let stop: (() => void) | null = null;
  let disposed = false;

  const getTypedState = (surfaceId: string): TypedState => {
    let state = typedStates.get(surfaceId);
    if (state === undefined) {
      state = {
        version: 0,
        hydrationGen: 0,
        turnSessionId: 1,
        nextObservationSeq: 0,
        lastConfirmedObservationSeq: 0,
        lastFailedWriteVersion: null,
        committedWriteSeq: 0,
        dispatchedWriteSeq: 0,
        settledWriteSeq: 0,
        lastSettledWriteTurn: undefined,
        ackedVersionByGen: new Map(),
        ackedVersionBySession: new Map(),
        discardedDirtyVersionByGen: new Map(),
        highestTurnBatchRev: 0,
        turn: undefined,
        observedBatchTurn: undefined,
        lastObservedTurn: undefined,
        hydrationFailed: false,
        pendingOwnerDiscard: false,
        discardingOnHydrationGen: null,
        dirty: false,
        mayBePersisted: false,
        hydratedOnce: false,
        timer: null,
        hydrating: null,
        wakeHydrating: null,
        activeHydration: null,
        writing: null,
        sentValues: new Map(),
        pendingRetirements: new Map(),
        localIntents: new Map(),
        lastKnownDiskFlat: new Map(),
        dispatchedValues: new Map(),
        fieldEditVersions: new Map(),
        quarantined: null,
        staleClearedSnapshot: new Map(),
        everSecretPaths: new Set(),
      };
      typedStates.set(surfaceId, state);
    }
    return state;
  };

  const fieldEditVersionAt = (
    versions: ReadonlyMap<string, FieldEditVersion>,
    pointer: string,
    expectedTurn: number,
  ): number => {
    const direct = versions.get(pointer);
    let best = direct !== undefined && direct.originTurn === expectedTurn ? direct.version : 0;
    const targetSegs = parsePointer(pointer);
    if (targetSegs === null) {
      return best;
    }
    for (const [key, entry] of versions) {
      if (entry.originTurn !== expectedTurn || entry.version <= best) {
        continue;
      }
      const keySegs = parsePointer(key);
      if (
        keySegs !== null &&
        (pointerCovers(targetSegs, keySegs) || pointerCovers(keySegs, targetSegs))
      ) {
        best = entry.version;
      }
    }
    return best;
  };

  const pointersOverlap = (a: string, b: string): boolean => {
    if (a === b) {
      return true;
    }
    const aSegs = parsePointer(a);
    const bSegs = parsePointer(b);
    return (
      aSegs !== null &&
      bSegs !== null &&
      (pointerCovers(aSegs, bSegs) || pointerCovers(bSegs, aSegs))
    );
  };

  const hasOverlappingIntent = (
    intents: ReadonlyMap<string, LocalPointerIntent>,
    pointer: string,
    minExclusiveVersion: number,
    options?: { nonEmptyOnly?: boolean; originTurn?: number },
  ): boolean => {
    for (const [intentPtr, intent] of intents) {
      if (intent.version <= minExclusiveVersion) {
        continue;
      }
      if (options?.originTurn !== undefined && intent.originTurn !== options.originTurn) {
        continue;
      }
      if (options?.nonEmptyOnly === true && intent.value === EMPTY_DRAFT_LEAF) {
        continue;
      }
      if (pointersOverlap(pointer, intentPtr)) {
        return true;
      }
    }
    return false;
  };

  const recordAckedVersion = (
    state: TypedState,
    surfaceGen: number,
    turnSessionId: number,
    version: number,
  ) => {
    const prev = state.ackedVersionByGen.get(surfaceGen) ?? 0;
    if (version > prev) {
      state.ackedVersionByGen.set(surfaceGen, version);
      while (state.ackedVersionByGen.size > 16) {
        const oldest = state.ackedVersionByGen.keys().next().value;
        if (oldest === undefined) {
          break;
        }
        state.ackedVersionByGen.delete(oldest);
      }
    }
    const prevSession = state.ackedVersionBySession.get(turnSessionId) ?? 0;
    if (version > prevSession) {
      state.ackedVersionBySession.set(turnSessionId, version);
      while (state.ackedVersionBySession.size > 16) {
        const oldest = state.ackedVersionBySession.keys().next().value;
        if (oldest === undefined) {
          break;
        }
        state.ackedVersionBySession.delete(oldest);
      }
    }
  };

  const recordDiscardedDirtyVersion = (
    surfaceId: string,
    state: TypedState,
    surfaceGen: number,
    turnSessionId: number,
    version: number,
    unconditional = false,
  ) => {
    if (version <= 0 && !unconditional) {
      return;
    }
    const recordedVersion = Math.max(version, 1);
    const prev = state.discardedDirtyVersionByGen.get(surfaceGen) ?? 0;
    if (recordedVersion > prev) {
      state.discardedDirtyVersionByGen.set(surfaceGen, recordedVersion);
      while (state.discardedDirtyVersionByGen.size > 16) {
        const oldest = state.discardedDirtyVersionByGen.keys().next().value;
        if (oldest === undefined) {
          break;
        }
        state.discardedDirtyVersionByGen.delete(oldest);
      }
    }
    globalDiscardSeq += 1;
    recentDiscards.push({
      seq: globalDiscardSeq,
      surfaceId,
      state,
      surfaceGen,
      turnSessionId,
      version: recordedVersion,
      unconditional,
    });
    while (recentDiscards.length > 128) {
      recentDiscards.shift();
    }
    // A write on its way may still confirm it. Then this said too much, and a person is asked for nothing.
    if (hasUnconfirmedDiscardsSince(globalDiscardSeq - 1)) {
      options.onTypedLost?.();
    }
  };

  const hasUnconfirmedDiscardsSince = (
    startSeq: number,
    targetSurfaceId?: string,
    startState?: TypedState,
  ): boolean => {
    for (const rec of recentDiscards) {
      if (rec.seq <= startSeq) {
        continue;
      }
      if (targetSurfaceId !== undefined && rec.surfaceId !== targetSurfaceId) {
        continue;
      }
      if (
        targetSurfaceId !== undefined &&
        startState !== undefined &&
        rec.state !== startState &&
        rec.state !== typedStates.get(targetSurfaceId)
      ) {
        continue;
      }
      if (rec.unconditional) {
        return true;
      }
      const ackedBySession = rec.state.ackedVersionBySession.get(rec.turnSessionId) ?? 0;
      const ackedByGen = rec.state.ackedVersionByGen.get(rec.surfaceGen) ?? 0;
      if (Math.max(ackedBySession, ackedByGen) < rec.version) {
        return true;
      }
    }
    return false;
  };

  const becomesDirty = (state: TypedState) => {
    if (!state.dirty) {
      state.dirty = true;
      options.onTypedBegan?.();
    }
  };

  const emptyDraftFor = (surfaceId: string): Record<string, unknown> | unknown[] => {
    const entry = store.getState().surfaces[surfaceId];
    return entry !== undefined && isNumericDraftRoot(entry.components) ? [] : {};
  };

  const cancelHydration = (state: TypedState) => {
    state.hydrationGen += 1;
    state.activeHydration = null;
    state.hydrating = null;
    const wake = state.wakeHydrating;
    state.wakeHydrating = null;
    wake?.();
  };

  const effectiveSecretPaths = (
    surfaceId: string,
    components: readonly Record<string, unknown>[],
  ): ReadonlySet<string> => {
    const current = secretDraftPathsOf(components);
    const state = typedStates.get(surfaceId);
    if (state === undefined || state.everSecretPaths.size === 0) {
      return current;
    }
    const merged = new Set<string>(state.everSecretPaths);
    for (const path of current) {
      merged.add(path);
    }
    return merged;
  };

  const recordTeardownDiscard = (surfaceId: string, state: TypedState) => {
    const hasUnscopedDirty =
      state.turn === undefined &&
      (state.dirty ||
        [...state.localIntents.values()].some(
          (intent) => intent.originTurn === null && intent.value !== EMPTY_DRAFT_LEAF,
        ));
    const hasQuarantinedDirty =
      state.quarantined !== null &&
      (state.quarantined.dirty ||
        state.quarantined.pendingRetirements.size > 0 ||
        [...state.quarantined.localIntents.values()].some(
          (intent) => intent.value !== EMPTY_DRAFT_LEAF,
        ));
    const hadDirty =
      state.dirty ||
      hasUnscopedDirty ||
      hasQuarantinedDirty ||
      state.pendingRetirements.size > 0 ||
      state.pendingOwnerDiscard ||
      state.discardingOnHydrationGen !== null;
    if (!hadDirty) {
      return;
    }
    const discardSession =
      hasQuarantinedDirty && state.quarantined !== null
        ? state.quarantined.turnSessionId
        : state.turnSessionId;
    const unconditional =
      hasUnscopedDirty || state.pendingOwnerDiscard || state.discardingOnHydrationGen !== null;
    recordDiscardedDirtyVersion(
      surfaceId,
      state,
      surfaceGens.get(surfaceId) ?? 0,
      discardSession,
      state.version,
      unconditional,
    );
  };

  const clearTypedState = (surfaceId: string) => {
    const state = typedStates.get(surfaceId);
    if (state !== undefined) {
      recordTeardownDiscard(surfaceId, state);
      cancelHydration(state);
      state.discardingOnHydrationGen = null;
      state.pendingOwnerDiscard = false;
      state.quarantined = null;
      state.dirty = false;
      state.localIntents.clear();
      state.pendingRetirements.clear();
      if (state.timer !== null) {
        clearTimeout(state.timer);
        state.timer = null;
      }
    }
    typedStates.delete(surfaceId);
    bumpSurfaceGen(surfaceId);
    bumpResyncGen(surfaceId);
  };

  const notifyDraftHydrated = (surfaceId: string, draft: unknown) => {
    bumpDraftGen(surfaceId);
    for (const listener of [...(draftHydrationListeners.get(surfaceId) ?? [])]) {
      try {
        listener(jsonClone(draft));
      } catch {
        // AD-18 / M3: never forward listener exception messages or stacks that may quote draft text.
        report("a2ui.listener_failed", new Error("a2ui: draft hydration listener failed"));
      }
    }
  };

  /** Recursively normalize retained `/draft` containers (root and nested) to match the new definition's bindings. */
  const normalizeSurfaceDraftContainer = (
    surfaceId: string,
    components: readonly Record<string, unknown>[],
  ) => {
    if (!drafts.has(surfaceId)) {
      return;
    }
    const containerKinds = draftContainerKindsOf(components);
    if (containerKinds.size === 0) {
      return;
    }
    const current = drafts.get(surfaceId);
    drafts.set(surfaceId, normalizeDraftNode(current, ["draft"], containerKinds));
  };

  const scrubSecretsFromMap = (
    map: Map<string, unknown>,
    secretSegments: readonly (readonly string[])[],
  ) => {
    if (secretSegments.length === 0) {
      return;
    }
    for (const [ptr, val] of [...map]) {
      const segs = parsePointer(ptr);
      if (segs === null || segs.length < 2 || segs[0] !== "draft") {
        continue;
      }
      if (isSecretPointer(segs, secretSegments)) {
        map.delete(ptr);
        continue;
      }
      if (val === EMPTY_DRAFT_LEAF) {
        continue;
      }
      let nextVal = val;
      let emptied = false;
      for (const secret of secretSegments) {
        if (segs.length < secret.length && pointerCovers(segs, secret)) {
          const stripped = stripNestedSecret(nextVal, secret.slice(segs.length));
          if (stripped.emptied) {
            emptied = true;
            break;
          }
          nextVal = stripped.value;
        }
      }
      if (emptied) {
        map.delete(ptr);
      } else if (nextVal !== val) {
        map.set(ptr, nextVal);
      }
    }
  };

  const scrubSecretsFromLocalIntents = (
    intents: Map<string, LocalPointerIntent>,
    secretSegments: readonly (readonly string[])[],
  ) => {
    if (secretSegments.length === 0) {
      return;
    }
    for (const [ptr, intent] of [...intents]) {
      const segs = parsePointer(ptr);
      if (segs === null || segs.length < 2 || segs[0] !== "draft") {
        continue;
      }
      if (isSecretPointer(segs, secretSegments)) {
        intents.delete(ptr);
        continue;
      }
      if (intent.value === EMPTY_DRAFT_LEAF) {
        continue;
      }
      let nextVal = intent.value;
      let emptied = false;
      for (const secret of secretSegments) {
        if (segs.length < secret.length && pointerCovers(segs, secret)) {
          const stripped = stripNestedSecret(nextVal, secret.slice(segs.length));
          if (stripped.emptied) {
            emptied = true;
            break;
          }
          nextVal = stripped.value;
        }
      }
      if (emptied) {
        intents.delete(ptr);
      } else if (nextVal !== intent.value) {
        intent.value = nextVal;
      }
    }
  };

  const recordLocalIntents = (
    state: TypedState,
    prevDraft: unknown,
    nextDraft: unknown,
    version: number,
    originTurn: number | null,
    mixedContainers: ReadonlySet<string>,
    skipStaleEchoCheck = false,
  ): { edited: Set<string>; cleared: Set<string> } => {
    const edited = new Set<string>();
    const cleared = new Set<string>();
    const prevMap = flattenRawDraft(prevDraft, mixedContainers);
    const nextMap = flattenRawDraft(nextDraft, mixedContainers);
    const removeOverlapping = (targetSegs: readonly string[], removeAncestors: boolean) => {
      for (const existingPtr of [...state.localIntents.keys()]) {
        const existingSegs = parsePointer(existingPtr);
        if (existingSegs === null) {
          continue;
        }
        if (
          pointerCovers(targetSegs, existingSegs) ||
          (removeAncestors && pointerCovers(existingSegs, targetSegs))
        ) {
          state.localIntents.delete(existingPtr);
        }
      }
    };
    for (const [ptr, nextVal] of nextMap) {
      if (nextVal === EMPTY_DRAFT_LEAF) {
        if (!prevMap.has(ptr) || prevMap.get(ptr) !== EMPTY_DRAFT_LEAF) {
          state.staleClearedSnapshot.delete(ptr);
          const segs = parsePointer(ptr);
          if (segs !== null) {
            removeOverlapping(segs, false);
          }
          state.localIntents.set(ptr, {
            value: EMPTY_DRAFT_LEAF,
            version,
            originTurn,
          });
          cleared.add(ptr);
          if (originTurn !== null) {
            state.fieldEditVersions.set(ptr, { version, originTurn });
          }
        }
      } else {
        const prevVal = prevMap.get(ptr);
        const nextSerialized = JSON.stringify(nextVal);
        // Skip unchanged echoes of a discarded unscoped draft while the replacement account's
        // hydration is still completing, unless the input came from a renderer already synced to
        // the current reset generation.
        if (
          !skipStaleEchoCheck &&
          prevVal === undefined &&
          state.staleClearedSnapshot.get(ptr) === nextSerialized
        ) {
          continue;
        }
        if (state.staleClearedSnapshot.has(ptr)) {
          state.staleClearedSnapshot.delete(ptr);
        }
        if (
          prevVal === undefined ||
          prevVal === EMPTY_DRAFT_LEAF ||
          JSON.stringify(prevVal) !== nextSerialized
        ) {
          const segs = parsePointer(ptr);
          if (segs !== null) {
            removeOverlapping(segs, true);
          }
          state.localIntents.set(ptr, {
            value: nextVal,
            version,
            originTurn,
          });
          edited.add(ptr);
          if (originTurn !== null) {
            state.fieldEditVersions.set(ptr, { version, originTurn });
          }
        }
      }
    }
    for (const [ptr, prevVal] of prevMap) {
      if (!nextMap.has(ptr) && prevVal !== EMPTY_DRAFT_LEAF) {
        state.staleClearedSnapshot.delete(ptr);
        const segs = parsePointer(ptr);
        if (segs !== null) {
          removeOverlapping(segs, false);
        }
        state.localIntents.set(ptr, {
          value: EMPTY_DRAFT_LEAF,
          version,
          originTurn,
        });
        cleared.add(ptr);
        if (originTurn !== null) {
          state.fieldEditVersions.set(ptr, { version, originTurn });
        }
      }
    }
    return { edited, cleared };
  };

  const snapshotStaleDraftLeaves = (
    state: TypedState,
    surfaceId: string,
    mixedContainers: ReadonlySet<string>,
  ) => {
    const raw = flattenRawDraft(drafts.get(surfaceId), mixedContainers);
    for (const [ptr, val] of raw) {
      if (val !== EMPTY_DRAFT_LEAF) {
        state.staleClearedSnapshot.set(ptr, JSON.stringify(val));
      }
    }
    for (const [ptr, intent] of state.localIntents) {
      if (intent.value !== EMPTY_DRAFT_LEAF) {
        state.staleClearedSnapshot.set(ptr, JSON.stringify(intent.value));
      }
    }
  };

  /**
   * Quarantine turn-bound local edits/retirements separately from the replayable visible draft
   * when an authoritative read or action preflight returns `UNAVAILABLE` (e.g. locked or offline),
   * clearing the visible draft so remounts and redraws never replay another account's text while
   * allowing the original turn (confirmed or watch-scoped) to restore its latest pending edits if
   * it later unlocks and confirms.
   */
  const quarantineDraft = (surfaceId: string, state: TypedState) => {
    const hadConfirmedTurn = state.turn !== undefined;
    const effectiveTurn = state.turn ?? state.observedBatchTurn;
    const hasDiscardableUnscoped =
      (effectiveTurn === undefined &&
        (state.dirty ||
          [...state.localIntents.values()].some((intent) => intent.value !== EMPTY_DRAFT_LEAF))) ||
      [...state.localIntents.values()].some(
        (intent) =>
          intent.originTurn !== effectiveTurn && (intent.value !== EMPTY_DRAFT_LEAF || state.dirty),
      );
    if (hasDiscardableUnscoped) {
      recordDiscardedDirtyVersion(
        surfaceId,
        state,
        surfaceGens.get(surfaceId) ?? 0,
        state.turnSessionId,
        state.version,
        true,
      );
    }
    if (effectiveTurn !== undefined) {
      const base =
        state.quarantined !== null && state.quarantined.originTurn === effectiveTurn
          ? state.quarantined
          : null;
      const savedIntents = new Map<string, LocalPointerIntent>();
      if (base !== null) {
        for (const [ptr, intent] of base.localIntents) {
          savedIntents.set(ptr, {
            ...intent,
            value: intent.value === EMPTY_DRAFT_LEAF ? EMPTY_DRAFT_LEAF : jsonClone(intent.value),
          });
        }
      }
      const savedRetirements = new Map<string, PendingRetirement>();
      if (base !== null) {
        for (const [ptr, ret] of base.pendingRetirements) {
          savedRetirements.set(ptr, {
            ...ret,
            knownLocalValues: new Set(ret.knownLocalValues),
          });
        }
      }
      const savedSentValues = new Map<string, SentMarker>();
      if (base !== null) {
        for (const [ptr, marker] of base.sentValues) {
          if (marker.originTurn === effectiveTurn) {
            savedSentValues.set(ptr, { ...marker });
          }
        }
      }
      const savedLastKnownDiskFlat = new Map<string, string>(base?.lastKnownDiskFlat);
      const savedDispatched = new Map<string, Set<string>>();
      if (base !== null) {
        for (const [ptr, values] of base.dispatchedValues) {
          savedDispatched.set(ptr, new Set(values));
        }
      }
      const savedFieldEditVersions = new Map<string, FieldEditVersion>();
      if (base !== null) {
        for (const [ptr, entry] of base.fieldEditVersions) {
          if (entry.originTurn === effectiveTurn) {
            savedFieldEditVersions.set(ptr, { ...entry });
          }
        }
      }
      for (const [ptr, entry] of state.fieldEditVersions) {
        if (entry.originTurn !== effectiveTurn) {
          continue;
        }
        const prevVer = savedFieldEditVersions.get(ptr)?.version ?? 0;
        if (entry.version > prevVer) {
          savedFieldEditVersions.set(ptr, { ...entry });
        }
      }
      for (const [ptr, intent] of state.localIntents) {
        if (intent.originTurn !== effectiveTurn) {
          continue;
        }
        const existing = savedIntents.get(ptr);
        if (existing !== undefined && existing.version > intent.version) {
          continue;
        }
        const targetSegs = parsePointer(ptr);
        if (targetSegs !== null) {
          const removeAncestors = intent.value !== EMPTY_DRAFT_LEAF;
          for (const [existingPtr, existingIntent] of [...savedIntents]) {
            if (existingIntent.version > intent.version) {
              continue;
            }
            const existingSegs = parsePointer(existingPtr);
            if (existingSegs === null) {
              continue;
            }
            if (
              pointerCovers(targetSegs, existingSegs) ||
              (removeAncestors && pointerCovers(existingSegs, targetSegs))
            ) {
              savedIntents.delete(existingPtr);
            }
          }
        }
        savedIntents.set(ptr, {
          ...intent,
          value: intent.value === EMPTY_DRAFT_LEAF ? EMPTY_DRAFT_LEAF : jsonClone(intent.value),
        });
        if (intent.value !== EMPTY_DRAFT_LEAF) {
          for (const [retPtr, prevRet] of [...savedRetirements]) {
            if (prevRet.retiredVersion < intent.version && pointersOverlap(ptr, retPtr)) {
              savedRetirements.delete(retPtr);
            }
          }
        }
        for (const [sentPtr, prevMarker] of [...savedSentValues]) {
          if (prevMarker.editVersion < intent.version && pointersOverlap(ptr, sentPtr)) {
            savedSentValues.delete(sentPtr);
          }
        }
      }
      for (const [ptr, ret] of state.pendingRetirements) {
        if (ret.originTurn !== effectiveTurn) {
          continue;
        }
        if (
          hasOverlappingIntent(savedIntents, ptr, ret.retiredVersion, {
            nonEmptyOnly: true,
            originTurn: effectiveTurn,
          })
        ) {
          continue;
        }
        const existingRet = savedRetirements.get(ptr);
        if (existingRet !== undefined && existingRet.retiredVersion > ret.retiredVersion) {
          continue;
        }
        savedRetirements.set(ptr, {
          ...ret,
          knownLocalValues: new Set(ret.knownLocalValues),
        });
      }
      for (const [ptr, marker] of state.sentValues) {
        if (marker.originTurn !== effectiveTurn) {
          continue;
        }
        if (
          fieldEditVersionAt(savedFieldEditVersions, ptr, effectiveTurn) > marker.editVersion ||
          hasOverlappingIntent(savedIntents, ptr, marker.editVersion, {
            originTurn: effectiveTurn,
          })
        ) {
          continue;
        }
        const existingMarker = savedSentValues.get(ptr);
        if (existingMarker === undefined || marker.editVersion >= existingMarker.editVersion) {
          savedSentValues.set(ptr, { ...marker });
        }
      }
      for (const [ptr, marker] of [...savedSentValues]) {
        if (
          fieldEditVersionAt(savedFieldEditVersions, ptr, effectiveTurn) > marker.editVersion ||
          hasOverlappingIntent(savedIntents, ptr, marker.editVersion, {
            originTurn: effectiveTurn,
          })
        ) {
          savedSentValues.delete(ptr);
        }
      }
      for (const [ptr, val] of state.lastKnownDiskFlat) {
        savedLastKnownDiskFlat.set(ptr, val);
      }
      for (const [ptr, values] of state.dispatchedValues) {
        let bucket = savedDispatched.get(ptr);
        if (bucket === undefined) {
          bucket = new Set();
          savedDispatched.set(ptr, bucket);
        }
        for (const v of values) {
          bucket.add(v);
        }
      }
      const currentDirty = hadConfirmedTurn
        ? state.dirty
        : state.dirty &&
          ([...state.localIntents.values()].some((intent) => intent.originTurn === effectiveTurn) ||
            [...state.pendingRetirements.values()].some((ret) => ret.originTurn === effectiveTurn));
      const dirty = base?.dirty === true || currentDirty;
      const mayBePersisted = base?.mayBePersisted === true || state.mayBePersisted;
      if (
        hadConfirmedTurn ||
        base !== null ||
        savedIntents.size > 0 ||
        savedRetirements.size > 0 ||
        savedFieldEditVersions.size > 0 ||
        dirty
      ) {
        state.quarantined = {
          originTurn: effectiveTurn,
          turnSessionId: base?.turnSessionId ?? state.turnSessionId,
          localIntents: savedIntents,
          pendingRetirements: savedRetirements,
          sentValues: savedSentValues,
          lastKnownDiskFlat: savedLastKnownDiskFlat,
          dispatchedValues: savedDispatched,
          fieldEditVersions: savedFieldEditVersions,
          dirty,
          mayBePersisted,
        };
      }
    }
    const hadVisibleOrState =
      hadConfirmedTurn || drafts.has(surfaceId) || state.localIntents.size > 0 || state.dirty;
    if (state.timer !== null) {
      clearTimeout(state.timer);
      state.timer = null;
    }
    state.turn = undefined;
    state.observedBatchTurn = undefined;
    state.hydrationFailed = true;
    state.dirty = false;
    state.mayBePersisted = false;
    state.sentValues.clear();
    state.pendingRetirements.clear();
    state.localIntents.clear();
    state.lastKnownDiskFlat.clear();
    state.dispatchedValues.clear();
    state.fieldEditVersions.clear();
    state.staleClearedSnapshot.clear();
    if (hadVisibleOrState) {
      bumpSurfaceGen(surfaceId);
      drafts.delete(surfaceId);
      notifyDraftHydrated(surfaceId, emptyDraftFor(surfaceId));
    }
  };

  const extractBatchTurn = (batch: A2uiBatchVm): number | undefined =>
    typeof batch.turn === "number" && Number.isSafeInteger(batch.turn) && batch.turn > 0
      ? batch.turn
      : undefined;

  /**
   * Reconcile the authoritative turn carried on a watch batch BEFORE `notify()` replays components.
   * Immediately hides another account's visible draft, cancels timers, and invalidates stale
   * action/flush state whenever the daemon's `(owner, document)` turn changes.
   */
  const reconcileBatchTurn = (
    surfaceId: string,
    entry: A2uiSurfaceEntry | null,
    batchTurn: number | undefined,
    batchRevision: number,
    isWatchOpening = false,
  ): { changed: boolean; swept: boolean } => {
    if (entry === null || batchTurn === undefined) {
      return { changed: false, swept: false };
    }
    const state = getTypedState(surfaceId);
    // Keep older, out-of-order state revisions from rolling ownership backward. A reopened watch's
    // opening batch at an equal revision IS authoritative.
    if (!isWatchOpening && batchRevision < state.highestTurnBatchRev) {
      return { changed: false, swept: false };
    }
    state.highestTurnBatchRev = isWatchOpening
      ? Math.max(batchRevision, entry.revision)
      : Math.max(state.highestTurnBatchRev, batchRevision);
    const obsSeq = ++state.nextObservationSeq;
    state.lastConfirmedObservationSeq = Math.max(state.lastConfirmedObservationSeq, obsSeq);
    const prevLastObserved = state.lastObservedTurn;
    state.lastObservedTurn = batchTurn;

    const mixedContainers = mixedDraftContainersOf(entry.components);
    const hasDraftSurface = entry.catalogKnown && hasDraftBinding(entry.components);

    if (state.turn !== undefined && batchTurn !== state.turn) {
      const hadUnconfirmedDirty =
        state.dirty ||
        state.localIntents.size > 0 ||
        state.pendingRetirements.size > 0 ||
        state.pendingOwnerDiscard ||
        state.discardingOnHydrationGen !== null;
      if (hadUnconfirmedDirty) {
        recordDiscardedDirtyVersion(
          surfaceId,
          state,
          surfaceGens.get(surfaceId) ?? 0,
          state.turnSessionId,
          state.version,
        );
      }
      bumpSurfaceGen(surfaceId);
      state.turnSessionId += 1;
      if (state.timer !== null) {
        clearTimeout(state.timer);
        state.timer = null;
      }
      cancelHydration(state);
      state.discardingOnHydrationGen = null;
      state.turn = undefined;
      state.observedBatchTurn = batchTurn;
      state.hydrationFailed = false;
      state.dirty = false;
      state.mayBePersisted = false;
      state.localIntents.clear();
      state.sentValues.clear();
      state.pendingRetirements.clear();
      state.lastKnownDiskFlat.clear();
      state.dispatchedValues.clear();
      state.fieldEditVersions.clear();
      state.staleClearedSnapshot.clear();
      state.quarantined = null;
      if (drafts.has(surfaceId)) {
        drafts.delete(surfaceId);
        notifyDraftHydrated(surfaceId, emptyDraftFor(surfaceId));
      }
      if (hadUnconfirmedDirty && hasDraftSurface) {
        state.pendingOwnerDiscard = true;
      }
      revalidateSiblings(surfaceId);
      return { changed: true, swept: true };
    }
    if (
      state.turn === undefined &&
      state.observedBatchTurn !== undefined &&
      batchTurn !== state.observedBatchTurn
    ) {
      const priorObserved = state.observedBatchTurn;
      const hadWatchBoundDirty =
        (state.dirty || state.pendingRetirements.size > 0) &&
        ([...state.localIntents.values()].some((intent) => intent.originTurn === priorObserved) ||
          [...state.pendingRetirements.values()].some((ret) => ret.originTurn === priorObserved));
      const hadUnscopedDirty =
        [...state.localIntents.values()].some(
          (intent) =>
            intent.originTurn === null && (intent.value !== EMPTY_DRAFT_LEAF || state.dirty),
        ) ||
        (state.dirty && !hadWatchBoundDirty);
      const discardedQuarantineDirty =
        state.quarantined !== null &&
        state.quarantined.originTurn !== batchTurn &&
        (state.quarantined.dirty ||
          state.quarantined.localIntents.size > 0 ||
          state.quarantined.pendingRetirements.size > 0);
      const hadPendingDiscard =
        state.pendingOwnerDiscard ||
        state.discardingOnHydrationGen !== null ||
        hadWatchBoundDirty ||
        hadUnscopedDirty ||
        discardedQuarantineDirty;
      if (hadWatchBoundDirty || discardedQuarantineDirty || hadUnscopedDirty) {
        const discardSession =
          discardedQuarantineDirty && state.quarantined !== null
            ? state.quarantined.turnSessionId
            : state.turnSessionId;
        recordDiscardedDirtyVersion(
          surfaceId,
          state,
          surfaceGens.get(surfaceId) ?? 0,
          discardSession,
          state.version,
          hadUnscopedDirty,
        );
      }
      bumpSurfaceGen(surfaceId);
      if (state.quarantined === null || state.quarantined.originTurn !== batchTurn) {
        state.turnSessionId += 1;
        state.fieldEditVersions.clear();
      }
      if (state.timer !== null) {
        clearTimeout(state.timer);
        state.timer = null;
      }
      cancelHydration(state);
      state.discardingOnHydrationGen = null;
      state.observedBatchTurn = batchTurn;
      state.hydrationFailed = false;
      state.dirty = false;
      state.mayBePersisted = false;
      state.localIntents.clear();
      state.sentValues.clear();
      state.pendingRetirements.clear();
      state.lastKnownDiskFlat.clear();
      state.dispatchedValues.clear();
      state.staleClearedSnapshot.clear();
      if (state.quarantined !== null && state.quarantined.originTurn !== batchTurn) {
        state.quarantined = null;
      }
      if (drafts.has(surfaceId)) {
        drafts.delete(surfaceId);
        notifyDraftHydrated(surfaceId, emptyDraftFor(surfaceId));
      }
      if (hadPendingDiscard && hasDraftSurface) {
        state.pendingOwnerDiscard = true;
      }
      revalidateSiblings(surfaceId);
      return { changed: true, swept: true };
    }
    if (state.turn === undefined && state.observedBatchTurn === undefined) {
      const matchingQuarantine =
        state.quarantined !== null && state.quarantined.originTurn === batchTurn;
      const turnChangedFromLastObserved =
        prevLastObserved !== undefined && batchTurn !== prevLastObserved;
      const shouldSweepSiblings =
        turnChangedFromLastObserved ||
        (state.quarantined !== null && state.quarantined.originTurn !== batchTurn);
      const discardedQuarantineDirty =
        state.quarantined !== null &&
        state.quarantined.originTurn !== batchTurn &&
        (state.quarantined.dirty ||
          state.quarantined.localIntents.size > 0 ||
          state.quarantined.pendingRetirements.size > 0);
      const hadUnscopedDirty =
        state.dirty ||
        [...state.localIntents.values()].some((intent) => intent.value !== EMPTY_DRAFT_LEAF);
      const hadUnscoped =
        state.hydrationFailed ||
        state.hydrating !== null ||
        drafts.has(surfaceId) ||
        state.localIntents.size > 0 ||
        state.dirty ||
        state.quarantined !== null ||
        turnChangedFromLastObserved;
      if (hadUnscoped) {
        const hadPendingDiscard =
          state.pendingOwnerDiscard ||
          state.discardingOnHydrationGen !== null ||
          discardedQuarantineDirty ||
          hadUnscopedDirty;
        if (discardedQuarantineDirty && state.quarantined !== null) {
          recordDiscardedDirtyVersion(
            surfaceId,
            state,
            surfaceGens.get(surfaceId) ?? 0,
            state.quarantined.turnSessionId,
            state.version,
          );
        }
        if (hadUnscopedDirty) {
          recordDiscardedDirtyVersion(
            surfaceId,
            state,
            surfaceGens.get(surfaceId) ?? 0,
            state.turnSessionId,
            state.version,
            true,
          );
        }
        if (!matchingQuarantine) {
          snapshotStaleDraftLeaves(state, surfaceId, mixedContainers);
          state.quarantined = null;
          state.turnSessionId += 1;
          state.fieldEditVersions.clear();
        }
        bumpSurfaceGen(surfaceId);
        if (state.timer !== null) {
          clearTimeout(state.timer);
          state.timer = null;
        }
        cancelHydration(state);
        state.discardingOnHydrationGen = null;
        state.observedBatchTurn = batchTurn;
        state.hydrationFailed = false;
        state.dirty = false;
        state.mayBePersisted = false;
        state.localIntents.clear();
        state.sentValues.clear();
        state.pendingRetirements.clear();
        state.lastKnownDiskFlat.clear();
        state.dispatchedValues.clear();
        if (drafts.has(surfaceId)) {
          drafts.delete(surfaceId);
          notifyDraftHydrated(surfaceId, emptyDraftFor(surfaceId));
        }
        if (hadPendingDiscard && hasDraftSurface) {
          state.pendingOwnerDiscard = true;
        }
        if (shouldSweepSiblings) {
          revalidateSiblings(surfaceId);
        }
        return { changed: true, swept: shouldSweepSiblings };
      }
      state.observedBatchTurn = batchTurn;
      return { changed: false, swept: false };
    }
    return { changed: false, swept: false };
  };

  const hydrateTyped = (
    surfaceId: string,
    replaceExisting: boolean,
    hydrateOptions?: {
      fromTurnless?: boolean;
      sweepId?: number;
      sweptBatchTurn?: number;
      fromLockSweep?: boolean;
    },
  ) => {
    const state = getTypedState(surfaceId);
    const effectiveReplace = replaceExisting || state.activeHydration?.replaceExisting === true;
    const fromTurnless = hydrateOptions?.fromTurnless === true;
    const sweepId = hydrateOptions?.sweepId;
    const sweptBatchTurn = hydrateOptions?.sweptBatchTurn;
    const fromLockSweep = hydrateOptions?.fromLockSweep === true;
    const priorTurn = state.turn;
    const priorObservedTurn = state.observedBatchTurn;
    const priorLastObservedTurn = state.lastObservedTurn;
    const hadUnscopedBeforeStart =
      state.hydrationFailed ||
      state.staleClearedSnapshot.size > 0 ||
      [...state.localIntents.values()].some((intent) => intent.originTurn === null);
    const carryDiscard = state.pendingOwnerDiscard || state.discardingOnHydrationGen !== null;
    state.pendingOwnerDiscard = false;
    if ((effectiveReplace || priorTurn === undefined) && state.timer !== null) {
      clearTimeout(state.timer);
      state.timer = null;
    }
    state.hydratedOnce = true;
    state.hydrationGen += 1;
    const gen = state.hydrationGen;
    if (carryDiscard) {
      state.discardingOnHydrationGen = gen;
    }
    const writeSeqAtStart = state.committedWriteSeq;
    const requestSeq = ++state.nextObservationSeq;
    const dispatchSeq = ++globalReadSeq;
    const tracker: HydrationTracker = {
      gen,
      replaceExisting: effectiveReplace,
      fromTurnless,
      sweepId,
      sweptBatchTurn,
      fromLockSweep,
      dispatchSeq,
      recheckAfterResolve: false,
      requestSeq,
      priorTurn,
      priorObservedTurn,
      priorLastObservedTurn,
      hadUnscopedBeforeStart,
      writeSeqAtStart,
      writingAtStart: state.writing !== null,
      dispatchedWriteSeqAtStart: state.dispatchedWriteSeq,
      settledWriteSeqAtStart: state.settledWriteSeq,
    };
    state.activeHydration = tracker;
    const prevWake = state.wakeHydrating;
    state.wakeHydrating = null;
    let wakeHydrating!: () => void;
    const cancelled = new Promise<void>((resolve) => {
      wakeHydrating = resolve;
    });
    state.wakeHydrating = wakeHydrating;

    let call: Promise<{ surface_id: string; typed: Record<string, unknown>; turn: number }>;
    try {
      call = transport.call("a2ui.typed_get", { surface_id: surfaceId });
    } catch {
      if (state.activeHydration === tracker) {
        state.activeHydration = null;
      }
      if (state.discardingOnHydrationGen === gen) {
        state.discardingOnHydrationGen = null;
      }
      state.hydrating = null;
      if (state.wakeHydrating === wakeHydrating) {
        state.wakeHydrating = null;
      }
      wakeHydrating();
      prevWake?.();
      return;
    }
    let waitable: Promise<void> | null = null;
    const run = call
      .then(
        (answer) => {
          if (disposed || store.getState().surfaces[surfaceId] === undefined) {
            return;
          }
          if (typedStates.get(surfaceId) !== state || state.hydrationGen !== gen) {
            return;
          }
          if (state.activeHydration === tracker) {
            state.activeHydration = null;
          }
          if (tracker.recheckAfterResolve) {
            // Another sibling observed a turn change while this read was in flight; re-read fresh
            // before painting so a delayed reply from an older owner cannot stick.
            hydrateTyped(surfaceId, true, { sweepId: ++currentSweepId });
            return;
          }
          state.lastConfirmedObservationSeq = Math.max(
            state.lastConfirmedObservationSeq,
            tracker.requestSeq,
          );
          state.lastObservedTurn = answer.turn;
          const sameConfirmedTurn =
            tracker.priorTurn !== undefined && answer.turn === tracker.priorTurn;

          // Incremental definition update (`!replaceExisting`) for the exact same confirmed
          // `(owner, document)` turn: owner did not switch and this turn is already hydrated, so
          // leave current in-memory draft (pending edits, sent fields, in-memory secrets) intact,
          // while still recording positive evidence of persisted disk fields.
          if (sameConfirmedTurn && !tracker.replaceExisting) {
            state.observedBatchTurn = answer.turn;
            const entryNow = store.getState().surfaces[surfaceId];
            if (entryNow !== undefined && isRecord(answer.typed)) {
              const secretPathsNow = effectiveSecretPaths(surfaceId, entryNow.components);
              const mixedNow = mixedDraftContainersOf(entryNow.components);
              const kindsNow = draftContainerKindsOf(entryNow.components);
              const hydratedNow = typedToDraft(answer.typed, secretPathsNow, mixedNow, kindsNow);
              if (
                hydratedNow !== undefined &&
                Object.keys(draftToTyped(hydratedNow, secretPathsNow)).length > 0
              ) {
                state.mayBePersisted = true;
              }
            }
            return;
          }

          // A same-turn `a2ui.typed_keep` settled (committed or lost its reply) after this read
          // started — including while restoring from same-turn quarantine. Discard the stale
          // snapshot and re-read so acknowledged writes, clears, and retirements are never rolled
          // back.
          const matchesSettledWriteTurn =
            sameConfirmedTurn ||
            (state.quarantined !== null && state.quarantined.originTurn === answer.turn) ||
            state.lastSettledWriteTurn === answer.turn;
          if (
            matchesSettledWriteTurn &&
            (state.committedWriteSeq > tracker.writeSeqAtStart ||
              state.settledWriteSeq > tracker.settledWriteSeqAtStart)
          ) {
            hydrateTyped(surfaceId, tracker.replaceExisting, {
              fromTurnless: tracker.fromTurnless,
              sweepId: tracker.sweepId,
              sweptBatchTurn: tracker.sweptBatchTurn,
            });
            return;
          }

          // Discard unscoped (`null`) and other-turn intents FIRST so unscoped locked-period input
          // can never shadow or displace confirmed quarantined edits when `answer.turn` unlocks,
          // recording any discarded unscoped edit into the global discard counter so flush and
          // shutdown never falsely acknowledge lost input.
          let discardedUnmatchedIntent = false;
          let discardedScopedIntent = false;
          let discardedUnscopedVersion = 0;
          for (const [ptr, intent] of [...state.localIntents]) {
            if (intent.originTurn !== answer.turn) {
              if (intent.originTurn !== null) {
                discardedScopedIntent = true;
              } else if (intent.value !== EMPTY_DRAFT_LEAF || state.dirty) {
                discardedUnscopedVersion = Math.max(discardedUnscopedVersion, intent.version);
              }
              state.localIntents.delete(ptr);
              discardedUnmatchedIntent = true;
            }
          }
          if (discardedUnscopedVersion > 0) {
            recordDiscardedDirtyVersion(
              surfaceId,
              state,
              surfaceGens.get(surfaceId) ?? 0,
              state.turnSessionId,
              discardedUnscopedVersion,
              true,
            );
          }

          let restoredFromQuarantine = false;
          let restoredDirty = false;
          let discardedQuarantine = false;
          let discardedQuarantineDirty = false;
          let discardedQuarantineSessionId = state.turnSessionId;
          if (state.quarantined !== null) {
            if (state.quarantined.originTurn === answer.turn) {
              const q = state.quarantined;
              state.quarantined = null;
              restoredFromQuarantine = true;
              restoredDirty = q.dirty;
              state.turnSessionId = q.turnSessionId;
              if (q.dirty) {
                becomesDirty(state);
              }
              for (const [ptr, entry] of q.fieldEditVersions) {
                if (entry.originTurn !== answer.turn) {
                  continue;
                }
                const liveVer = state.fieldEditVersions.get(ptr)?.version ?? 0;
                if (entry.version > liveVer) {
                  state.fieldEditVersions.set(ptr, { ...entry });
                }
              }
              for (const [ptr, intent] of q.localIntents) {
                const qSegs = parsePointer(ptr);
                let shadowedByNewer = false;
                for (const [livePtr, liveIntent] of state.localIntents) {
                  if (liveIntent.version < intent.version) {
                    continue;
                  }
                  if (livePtr === ptr) {
                    shadowedByNewer = true;
                    break;
                  }
                  const liveSegs = parsePointer(livePtr);
                  if (
                    qSegs !== null &&
                    liveSegs !== null &&
                    (pointerCovers(liveSegs, qSegs) ||
                      (liveIntent.value !== EMPTY_DRAFT_LEAF && pointerCovers(qSegs, liveSegs)))
                  ) {
                    shadowedByNewer = true;
                    break;
                  }
                }
                if (!shadowedByNewer) {
                  state.localIntents.set(ptr, intent);
                }
              }
              for (const [ptr, ret] of q.pendingRetirements) {
                if (
                  ret.originTurn !== answer.turn ||
                  hasOverlappingIntent(state.localIntents, ptr, ret.retiredVersion, {
                    nonEmptyOnly: true,
                    originTurn: answer.turn,
                  })
                ) {
                  continue;
                }
                if (!state.pendingRetirements.has(ptr)) {
                  state.pendingRetirements.set(ptr, ret);
                }
              }
              for (const [ptr, marker] of q.sentValues) {
                if (
                  marker.originTurn !== answer.turn ||
                  fieldEditVersionAt(state.fieldEditVersions, ptr, answer.turn) >
                    marker.editVersion ||
                  hasOverlappingIntent(state.localIntents, ptr, marker.editVersion, {
                    originTurn: answer.turn,
                  })
                ) {
                  continue;
                }
                if (!state.sentValues.has(ptr)) {
                  state.sentValues.set(ptr, { ...marker });
                }
              }
              for (const [ptr, val] of q.lastKnownDiskFlat) {
                if (!state.lastKnownDiskFlat.has(ptr)) {
                  state.lastKnownDiskFlat.set(ptr, val);
                }
              }
              for (const [ptr, values] of q.dispatchedValues) {
                if (!state.dispatchedValues.has(ptr)) {
                  state.dispatchedValues.set(ptr, values);
                }
              }
              if (q.mayBePersisted) {
                state.mayBePersisted = true;
              }
            } else {
              discardedQuarantineSessionId = state.quarantined.turnSessionId;
              discardedQuarantineDirty =
                state.quarantined.dirty ||
                state.quarantined.localIntents.size > 0 ||
                state.quarantined.pendingRetirements.size > 0;
              state.quarantined = null;
              discardedQuarantine = true;
            }
          }

          // Remaining local intents are strictly scoped to `answer.turn`.
          const matchingEdited = new Map<string, unknown>();
          const matchingCleared = new Set<string>();
          for (const [ptr, intent] of state.localIntents) {
            if (intent.value === EMPTY_DRAFT_LEAF) {
              matchingCleared.add(ptr);
            } else {
              matchingEdited.set(ptr, intent.value);
            }
          }

          const turnChanged =
            (tracker.priorTurn !== undefined && answer.turn !== tracker.priorTurn) ||
            (tracker.priorObservedTurn !== undefined &&
              answer.turn !== tracker.priorObservedTurn) ||
            (tracker.priorLastObservedTurn !== undefined &&
              answer.turn !== tracker.priorLastObservedTurn) ||
            discardedQuarantine;
          const hadUnscoped =
            !restoredFromQuarantine &&
            (tracker.hadUnscopedBeforeStart ||
              state.staleClearedSnapshot.size > 0 ||
              discardedUnmatchedIntent);
          const unconfirmedHadStaleDraft =
            tracker.priorTurn === undefined &&
            !restoredFromQuarantine &&
            matchingEdited.size === 0 &&
            matchingCleared.size === 0 &&
            drafts.has(surfaceId);
          const ownerOrDocChanged = turnChanged || hadUnscoped || unconfirmedHadStaleDraft;

          if (ownerOrDocChanged) {
            if (turnChanged && (state.dirty || discardedScopedIntent || discardedQuarantineDirty)) {
              recordDiscardedDirtyVersion(
                surfaceId,
                state,
                surfaceGens.get(surfaceId) ?? 0,
                discardedQuarantineDirty ? discardedQuarantineSessionId : state.turnSessionId,
                state.version,
              );
            }
            bumpSurfaceGen(surfaceId);
            if (turnChanged) {
              state.turnSessionId += 1;
              state.fieldEditVersions.clear();
            }
            if (state.timer !== null) {
              clearTimeout(state.timer);
              state.timer = null;
            }
            state.sentValues.clear();
            state.dispatchedValues.clear();
            for (const [ptr, ret] of [...state.pendingRetirements]) {
              if (ret.originTurn !== answer.turn) {
                state.pendingRetirements.delete(ptr);
              }
            }
          }
          state.turn = answer.turn;
          state.observedBatchTurn = answer.turn;
          state.hydrationFailed = false;
          state.staleClearedSnapshot.clear();
          if (turnChanged) {
            if (tracker.sweepId === undefined && tracker.sweptBatchTurn !== answer.turn) {
              revalidateSiblings(surfaceId);
            } else if (tracker.sweepId !== undefined) {
              revalidateStaleSiblingsOnTurnChange(surfaceId, tracker.dispatchSeq);
            }
          }
          const entry = store.getState().surfaces[surfaceId];
          if (entry === undefined) {
            return;
          }
          const hasBindingsNow = entry.catalogKnown && hasDraftBinding(entry.components);
          const secretPaths = effectiveSecretPaths(surfaceId, entry.components);
          const secretSegments = parseSecretSegments(secretPaths);
          const mixedContainers = mixedDraftContainersOf(entry.components);
          const containerKinds = draftContainerKindsOf(entry.components);
          const hydratedDraft = isRecord(answer.typed)
            ? typedToDraft(answer.typed, secretPaths, mixedContainers, containerKinds)
            : undefined;
          const hydratedFlat =
            hydratedDraft !== undefined ? draftToTyped(hydratedDraft, secretPaths) : {};
          state.lastKnownDiskFlat.clear();
          for (const [ptr, val] of Object.entries(hydratedFlat)) {
            state.lastKnownDiskFlat.set(ptr, JSON.stringify(val));
          }
          const readCanConfirmAbsence =
            !tracker.writingAtStart &&
            state.writing === null &&
            state.dispatchedWriteSeq === tracker.dispatchedWriteSeqAtStart &&
            state.settledWriteSeq === tracker.settledWriteSeqAtStart;
          const rawNonSecretNonEmpty =
            isRecord(answer.typed) &&
            Object.keys(answer.typed).some((ptr) => {
              const segs = parsePointer(ptr);
              return (
                segs !== null &&
                segs.length >= 2 &&
                segs[0] === "draft" &&
                !isSecretPointer(segs, secretSegments)
              );
            });
          const hydratedNonEmpty = Object.keys(hydratedFlat).length > 0 || rawNonSecretNonEmpty;
          if (hydratedNonEmpty) {
            state.mayBePersisted = true;
          } else if (ownerOrDocChanged) {
            state.mayBePersisted = false;
          } else if (readCanConfirmAbsence) {
            state.mayBePersisted = restoredFromQuarantine && state.mayBePersisted;
          }

          // H7: always filter matchingEdited against effective secret paths so a delayed hydration
          // or quarantine restore can never reintroduce a field reclassified as secret.
          scrubSecretsFromMap(matchingEdited, secretSegments);

          // Apply unconfirmed same-turn action retirements as pending clears so a failed
          // retirement write is not resurrected by a same-turn redraw — including when disk still
          // holds an older pre-send prefix (`preSendBaseline`) or an unacknowledged local edit.
          let hasMatchingRetirement = false;
          for (const [ptr, ret] of [...state.pendingRetirements]) {
            if (ret.originTurn !== answer.turn) {
              state.pendingRetirements.delete(ptr);
              continue;
            }
            const segs = parsePointer(ptr);
            if (segs !== null && isSecretPointer(segs, secretSegments)) {
              state.pendingRetirements.delete(ptr);
              continue;
            }
            if (matchingEdited.has(ptr)) {
              state.pendingRetirements.delete(ptr);
              continue;
            }
            if (Object.getOwnPropertyDescriptor(hydratedFlat, ptr) === undefined) {
              // Retain pending retirement until earlier writes settle and a subsequent read
              // confirms absence from disk.
              if (readCanConfirmAbsence) {
                state.pendingRetirements.delete(ptr);
              }
              continue;
            }
            const diskSerialized = JSON.stringify(hydratedFlat[ptr]);
            const matchesRetirable =
              diskSerialized === ret.sentSerialized ||
              (ret.preSendBaseline !== undefined && diskSerialized === ret.preSendBaseline) ||
              ret.knownLocalValues.has(diskSerialized);
            if (matchesRetirable) {
              matchingCleared.add(ptr);
              hasMatchingRetirement = true;
            } else {
              // Disk holds a genuinely newer value from another source; protect it.
              state.pendingRetirements.delete(ptr);
            }
          }

          const rebuildFromHydrated =
            tracker.replaceExisting ||
            ownerOrDocChanged ||
            hasMatchingRetirement ||
            restoredFromQuarantine;
          const hasLocalChanges = matchingEdited.size > 0 || matchingCleared.size > 0;
          if (!hasLocalChanges) {
            if (
              ownerOrDocChanged ||
              (readCanConfirmAbsence && state.pendingRetirements.size === 0)
            ) {
              state.sentValues.clear();
            }
            if (
              ownerOrDocChanged ||
              ((tracker.replaceExisting || restoredFromQuarantine) &&
                readCanConfirmAbsence &&
                state.pendingRetirements.size === 0)
            ) {
              state.dirty = false;
            } else if (
              restoredFromQuarantine &&
              (restoredDirty || state.pendingRetirements.size > 0)
            ) {
              becomesDirty(state);
            }
            if (!hasBindingsNow && ownerOrDocChanged) {
              const hadDraft = drafts.has(surfaceId);
              drafts.delete(surfaceId);
              state.hydratedOnce = false;
              if (hadDraft) {
                notifyDraftHydrated(surfaceId, emptyDraftFor(surfaceId));
              }
              return;
            }
            if (hydratedDraft !== undefined) {
              drafts.set(surfaceId, hydratedDraft);
              notifyDraftHydrated(surfaceId, hydratedDraft);
            } else if (rebuildFromHydrated) {
              const hadDraft = drafts.has(surfaceId);
              drafts.delete(surfaceId);
              if (hadDraft || ownerOrDocChanged) {
                notifyDraftHydrated(surfaceId, emptyDraftFor(surfaceId));
              }
            }
            return;
          }

          // Merge untouched hydrated sibling fields with matching same-turn local edits and
          // explicit local clears / pending retirements.
          const editedSegments: string[][] = [];
          for (const ptr of matchingEdited.keys()) {
            const segs = parsePointer(ptr);
            if (segs !== null && segs.length >= 2 && segs[0] === "draft") {
              editedSegments.push(segs);
            }
          }
          const clearedSegments: string[][] = [];
          for (const ptr of matchingCleared) {
            const segs = parsePointer(ptr);
            if (segs !== null && segs.length >= 2 && segs[0] === "draft") {
              clearedSegments.push(segs);
            }
          }

          let merged: unknown = rebuildFromHydrated ? undefined : jsonClone(drafts.get(surfaceId));
          if (!isContainer(merged)) {
            merged = undefined;
          }
          if (merged !== undefined && secretPaths.size > 0) {
            merged = stripPathsFromDraft(merged, secretPaths);
          }

          let addedUntouched = false;
          for (const [ptr, val] of Object.entries(hydratedFlat)) {
            const hSegs = parsePointer(ptr);
            if (hSegs === null || hSegs.length < 2 || hSegs[0] !== "draft") {
              continue;
            }
            const touchedByEdit = editedSegments.some(
              (eSegs) => pointerCovers(eSegs, hSegs) || pointerCovers(hSegs, eSegs),
            );
            const touchedByClear = clearedSegments.some((cSegs) => pointerCovers(cSegs, hSegs));
            if (touchedByEdit || touchedByClear) {
              continue;
            }
            try {
              merged = setDraftAt(
                merged,
                hSegs.slice(1),
                jsonClone(val),
                mixedContainers,
                ["draft"],
                containerKinds,
              );
              addedUntouched = true;
            } catch {
              // Ignore conflicting paths without logging typed content.
            }
          }

          if (rebuildFromHydrated) {
            for (const [ptr, val] of matchingEdited) {
              const eSegs = parsePointer(ptr);
              if (eSegs !== null && eSegs.length >= 2 && eSegs[0] === "draft") {
                try {
                  merged = setDraftAt(
                    merged,
                    eSegs.slice(1),
                    jsonClone(val),
                    mixedContainers,
                    ["draft"],
                    containerKinds,
                  );
                } catch {
                  // Ignore conflicting paths without logging typed content.
                }
              }
            }
          }

          const normalizedMerged =
            merged !== undefined && containerKinds.size > 0
              ? normalizeDraftNode(merged, ["draft"], containerKinds)
              : merged;
          const finalDraft = isContainer(normalizedMerged)
            ? normalizedMerged
            : emptyDraftFor(surfaceId);
          if (addedUntouched || rebuildFromHydrated) {
            drafts.set(surfaceId, finalDraft);
            notifyDraftHydrated(surfaceId, finalDraft);
          }

          const mergedTyped = draftToTyped(finalDraft, secretPaths, state.sentValues);
          if (
            canonicalTypedString(mergedTyped) !== canonicalTypedString(hydratedFlat) ||
            (!readCanConfirmAbsence &&
              (state.dirty || restoredDirty || state.pendingRetirements.size > 0))
          ) {
            becomesDirty(state);
            if (state.timer === null && state.writing === null) {
              state.timer = setTimeout(() => {
                state.timer = null;
                void sendTyped(surfaceId);
              }, A2UI_TYPED_DEBOUNCE_MS);
            }
          } else if (
            ownerOrDocChanged ||
            (restoredFromQuarantine && readCanConfirmAbsence && state.pendingRetirements.size === 0)
          ) {
            state.dirty = false;
          }
        },
        (error: unknown) => {
          if (typedStates.get(surfaceId) !== state || state.hydrationGen !== gen) {
            return;
          }
          if (state.activeHydration === tracker) {
            state.activeHydration = null;
          }
          if (disposed || isUnknownSurfaceError(error)) {
            return;
          }
          ownerUnknown = isOwnerUnknownError(error);
          if (isUnavailableError(error)) {
            // Suppress ONLY when demonstrably newer confirmed evidence arrived AFTER this request
            // was dispatched (R914); never let an earlier save reply hide a later lock rejection.
            if (state.lastConfirmedObservationSeq > tracker.requestSeq) {
              if (state.turn === undefined) {
                hydrateTyped(surfaceId, true, {
                  sweepId: tracker.sweepId,
                  sweptBatchTurn: tracker.sweptBatchTurn,
                  fromLockSweep: tracker.fromLockSweep,
                });
              } else if (
                state.activeHydration === null ||
                state.activeHydration.requestSeq <= state.lastConfirmedObservationSeq
              ) {
                // Ordering is ambiguous (e.g. an automatic debounced save or watch patch confirmed
                // while this read was in flight before a real lock, R1002): keep the draft visible
                // without synchronous blanking, and revalidate with a fresh read whose requestSeq
                // exceeds `lastConfirmedObservationSeq`.
                hydrateTyped(surfaceId, false);
              }
              return;
            }
            quarantineDraft(surfaceId, state);
            if (tracker.sweepId === undefined) {
              revalidateSiblings(surfaceId, true);
            } else {
              revalidateStaleSiblingsOnLock(surfaceId, tracker.sweepId, tracker.fromLockSweep);
            }
            if (!isLockedError(error) && !isOwnerUnknownError(error)) {
              report("a2ui.typed_get_failed", new Error("a2ui.typed_get failed"));
            }
            return;
          }
          report("a2ui.typed_get_failed", new Error("a2ui.typed_get failed"));
          if (tracker.recheckAfterResolve) {
            // Somebody saw a lock or another person while this read was on its way: that question
            // is still open, and a read that failed for another reason does not answer it.
            hydrateTyped(surfaceId, false);
          }
        },
      )
      .finally(() => {
        if (waitable !== null && state.hydrating === waitable) {
          state.hydrating = null;
        }
        if (state.wakeHydrating === wakeHydrating) {
          state.wakeHydrating = null;
        }
        if (state.activeHydration === tracker) {
          state.activeHydration = null;
        }
        if (state.discardingOnHydrationGen === gen) {
          state.discardingOnHydrationGen = null;
        }
      });
    waitable = Promise.race([run, cancelled]);
    state.hydrating = waitable;
    prevWake?.();
  };

  function hasStateForRevalidation(otherId: string, otherState: TypedState): boolean {
    return (
      otherState.turn !== undefined ||
      otherState.dirty ||
      otherState.mayBePersisted ||
      otherState.localIntents.size > 0 ||
      otherState.pendingRetirements.size > 0 ||
      otherState.quarantined !== null ||
      drafts.has(otherId)
    );
  }

  function isPanelRestoredOrVisible(otherId: string, otherState: TypedState): boolean {
    return (
      otherState.turn !== undefined ||
      otherState.observedBatchTurn !== undefined ||
      drafts.has(otherId)
    );
  }

  /**
   * Synchronously quarantine visible drafts across sibling surfaces, cancel obsolete in-flight
   * reads, and revalidate each sibling under its own authoritative turn (without comparing opaque
   * turn tokens across panels). Even temporarily unbound panels with scoped pending state are
   * quarantined and revalidated so their hidden intents survive same-owner revalidation without
   * ever synthesizing an empty clear write.
   */
  function revalidateSiblings(excludeSurfaceId: string | null, fromLockSweep = false): void {
    if (disposed) {
      return;
    }
    const sweepId = ++currentSweepId;
    for (const [otherId, otherEntry] of Object.entries(store.getState().surfaces)) {
      if (otherId === excludeSurfaceId) {
        continue;
      }
      if (!otherEntry.catalogKnown || !hasDraftBinding(otherEntry.components)) {
        const otherState = typedStates.get(otherId);
        if (otherState !== undefined) {
          const hasStateToRevalidate = hasStateForRevalidation(otherId, otherState);
          cancelHydration(otherState);
          if (hasStateToRevalidate) {
            quarantineDraft(otherId, otherState);
            if (otherEntry.catalogKnown) {
              hydrateTyped(otherId, true, { sweepId, fromLockSweep });
            }
            continue;
          }
        }
        if (drafts.has(otherId)) {
          drafts.delete(otherId);
          notifyDraftHydrated(otherId, emptyDraftFor(otherId));
        }
        continue;
      }
      const otherState = getTypedState(otherId);
      cancelHydration(otherState);
      quarantineDraft(otherId, otherState);
      hydrateTyped(otherId, true, { sweepId, fromLockSweep });
    }
  }

  /**
   * Bounded follow-up recheck when a sibling read in a sweep observes a changed turn (R906):
   * quarantine and recheck any sibling that was already restored or holds an older / trigger
   * in-flight read, and mark concurrent newer in-flight reads to recheck on resolution. Stops
   * naturally once turns stabilize (`turnChanged === false`) or panels are already hidden.
   */
  function revalidateStaleSiblingsOnTurnChange(
    excludeSurfaceId: string,
    sourceDispatchSeq: number,
  ): void {
    if (disposed) {
      return;
    }
    let followUpSweepId: number | null = null;
    const nextSweep = () => {
      if (followUpSweepId === null) {
        followUpSweepId = ++currentSweepId;
      }
      return followUpSweepId;
    };
    for (const [otherId, otherEntry] of Object.entries(store.getState().surfaces)) {
      if (otherId === excludeSurfaceId) {
        continue;
      }
      const hasDraft = otherEntry.catalogKnown && hasDraftBinding(otherEntry.components);
      const otherState = hasDraft ? getTypedState(otherId) : typedStates.get(otherId);
      if (otherState === undefined) {
        if (drafts.has(otherId)) {
          drafts.delete(otherId);
          notifyDraftHydrated(otherId, emptyDraftFor(otherId));
        }
        continue;
      }
      if (!hasDraft && !hasStateForRevalidation(otherId, otherState)) {
        if (drafts.has(otherId)) {
          drafts.delete(otherId);
          notifyDraftHydrated(otherId, emptyDraftFor(otherId));
        }
        continue;
      }
      const activeRead = otherState.activeHydration;
      const needsRecheckNow =
        isPanelRestoredOrVisible(otherId, otherState) ||
        (activeRead !== null &&
          (activeRead.dispatchSeq < sourceDispatchSeq || activeRead.sweptBatchTurn !== undefined));
      if (needsRecheckNow) {
        cancelHydration(otherState);
        quarantineDraft(otherId, otherState);
        if (otherEntry.catalogKnown) {
          hydrateTyped(otherId, true, { sweepId: nextSweep() });
        }
      } else if (activeRead !== null) {
        activeRead.recheckAfterResolve = true;
      }
    }
  }

  /**
   * Bounded follow-up recheck when a sibling read in a sweep loses certainty (`UNAVAILABLE` /
   * locked, R907): quarantine and recheck any already-restored sibling or older non-coalesced
   * in-flight read, stopping immediately on already-hidden locked panels.
   */
  function revalidateStaleSiblingsOnLock(
    excludeSurfaceId: string,
    sourceSweepId: number,
    sourceFromLockSweep: boolean,
  ): void {
    if (disposed) {
      return;
    }
    let followUpSweepId: number | null = null;
    const nextSweep = () => {
      if (followUpSweepId === null) {
        followUpSweepId = ++currentSweepId;
      }
      return followUpSweepId;
    };
    for (const [otherId, otherEntry] of Object.entries(store.getState().surfaces)) {
      if (otherId === excludeSurfaceId) {
        continue;
      }
      const hasDraft = otherEntry.catalogKnown && hasDraftBinding(otherEntry.components);
      const otherState = typedStates.get(otherId);
      if (otherState === undefined) {
        if (drafts.has(otherId)) {
          drafts.delete(otherId);
          notifyDraftHydrated(otherId, emptyDraftFor(otherId));
        }
        continue;
      }
      if (!hasDraft && !hasStateForRevalidation(otherId, otherState)) {
        if (drafts.has(otherId)) {
          drafts.delete(otherId);
          notifyDraftHydrated(otherId, emptyDraftFor(otherId));
        }
        continue;
      }
      const activeRead = otherState.activeHydration;
      if (isPanelRestoredOrVisible(otherId, otherState)) {
        cancelHydration(otherState);
        quarantineDraft(otherId, otherState);
        if (otherEntry.catalogKnown) {
          hydrateTyped(otherId, true, { sweepId: nextSweep(), fromLockSweep: true });
        }
      } else if (activeRead !== null) {
        if (
          sourceFromLockSweep &&
          activeRead.fromLockSweep &&
          activeRead.sweepId === sourceSweepId
        ) {
          activeRead.recheckAfterResolve = true;
          continue;
        }
        cancelHydration(otherState);
        quarantineDraft(otherId, otherState);
        if (otherEntry.catalogKnown) {
          hydrateTyped(otherId, true, { sweepId: nextSweep(), fromLockSweep: true });
        }
      }
    }
  }

  /**
   * Invalidate and detach a surface that was absent from a completed watch opening (e.g. after
   * `fell_behind` missed a deletion, repeated empty reconnects, or stop/restart): record any
   * unconfirmed discard (centralized in `clearTypedState`), cancel pending reads and obsolete
   * resyncs, clear all private draft state, and remove the surface entry so a fresh `createSurface`
   * is required before accepting more edits.
   */
  function invalidateOmittedSurface(surfaceId: string): void {
    const entry = store.getState().surfaces[surfaceId];
    const state = typedStates.get(surfaceId);
    if (state !== undefined) {
      clearTypedState(surfaceId);
    } else {
      bumpSurfaceGen(surfaceId);
      bumpResyncGen(surfaceId);
    }
    const hadDraft = drafts.has(surfaceId);
    drafts.delete(surfaceId);
    buffers.delete(surfaceId);
    if (hadDraft || state !== undefined) {
      notifyDraftHydrated(surfaceId, emptyDraftFor(surfaceId));
    }
    if (entry !== undefined) {
      setEntry(surfaceId, null);
      notify(surfaceId, [{ version: "1.0", deleteSurface: { surfaceId } }], {
        revision: entry.revision,
        receivedAt: now(),
      });
    }
  }

  /**
   * Reconcile secret-field reclassifications on definition updates before `notify` replays `/draft`:
   * remember every path that was ever secret on this surface instance (preventing secret -> public
   * downgrade exfiltration) and strip changed secret paths from in-memory `/draft`, `localIntents`,
   * `sentValues`, `pendingRetirements`, and `staleClearedSnapshot` (H7, H8).
   */
  const reconcileDefinitionSecrets = (
    surfaceId: string,
    prevComponents: readonly Record<string, unknown>[] | null,
    nextEntry: A2uiSurfaceEntry | null,
  ) => {
    if (nextEntry === null) {
      return;
    }
    const prevSecrets =
      prevComponents !== null ? secretDraftPathsOf(prevComponents) : new Set<string>();
    const nextSecrets = secretDraftPathsOf(nextEntry.components);
    if (prevSecrets.size === 0 && nextSecrets.size === 0) {
      return;
    }
    const state = getTypedState(surfaceId);
    for (const path of prevSecrets) {
      state.everSecretPaths.add(path);
    }
    for (const path of nextSecrets) {
      state.everSecretPaths.add(path);
    }
    if (prevComponents === null) {
      return;
    }
    const changed = new Set<string>();
    for (const path of prevSecrets) {
      if (!nextSecrets.has(path)) {
        changed.add(path);
      }
    }
    for (const path of nextSecrets) {
      if (!prevSecrets.has(path)) {
        changed.add(path);
      }
    }
    if (changed.size > 0) {
      if (drafts.has(surfaceId)) {
        const stripped = stripPathsFromDraft(drafts.get(surfaceId), changed);
        if (stripped === undefined) {
          drafts.delete(surfaceId);
        } else {
          drafts.set(surfaceId, stripped);
        }
      }
      const changedSegments = parseSecretSegments(changed);
      scrubSecretsFromLocalIntents(state.localIntents, changedSegments);
      for (const ptr of [...state.sentValues.keys()]) {
        const segs = parsePointer(ptr);
        if (segs !== null && isSecretPointer(segs, changedSegments)) {
          state.sentValues.delete(ptr);
        }
      }
      for (const ptr of [...state.pendingRetirements.keys()]) {
        const segs = parsePointer(ptr);
        if (segs !== null && isSecretPointer(segs, changedSegments)) {
          state.pendingRetirements.delete(ptr);
        }
      }
      for (const ptr of [...state.lastKnownDiskFlat.keys()]) {
        const segs = parsePointer(ptr);
        if (segs !== null && isSecretPointer(segs, changedSegments)) {
          state.lastKnownDiskFlat.delete(ptr);
        }
      }
      for (const ptr of [...state.dispatchedValues.keys()]) {
        const segs = parsePointer(ptr);
        if (segs !== null && isSecretPointer(segs, changedSegments)) {
          state.dispatchedValues.delete(ptr);
        }
      }
      for (const ptr of [...state.staleClearedSnapshot.keys()]) {
        const segs = parsePointer(ptr);
        if (segs !== null && isSecretPointer(segs, changedSegments)) {
          state.staleClearedSnapshot.delete(ptr);
        }
      }
      for (const ptr of [...state.fieldEditVersions.keys()]) {
        const segs = parsePointer(ptr);
        if (segs !== null && isSecretPointer(segs, changedSegments)) {
          state.fieldEditVersions.delete(ptr);
        }
      }
      if (state.quarantined !== null) {
        scrubSecretsFromLocalIntents(state.quarantined.localIntents, changedSegments);
        for (const ptr of [...state.quarantined.sentValues.keys()]) {
          const segs = parsePointer(ptr);
          if (segs !== null && isSecretPointer(segs, changedSegments)) {
            state.quarantined.sentValues.delete(ptr);
          }
        }
        for (const ptr of [...state.quarantined.pendingRetirements.keys()]) {
          const segs = parsePointer(ptr);
          if (segs !== null && isSecretPointer(segs, changedSegments)) {
            state.quarantined.pendingRetirements.delete(ptr);
          }
        }
        for (const ptr of [...state.quarantined.lastKnownDiskFlat.keys()]) {
          const segs = parsePointer(ptr);
          if (segs !== null && isSecretPointer(segs, changedSegments)) {
            state.quarantined.lastKnownDiskFlat.delete(ptr);
          }
        }
        for (const ptr of [...state.quarantined.dispatchedValues.keys()]) {
          const segs = parsePointer(ptr);
          if (segs !== null && isSecretPointer(segs, changedSegments)) {
            state.quarantined.dispatchedValues.delete(ptr);
          }
        }
        for (const ptr of [...state.quarantined.fieldEditVersions.keys()]) {
          const segs = parsePointer(ptr);
          if (segs !== null && isSecretPointer(segs, changedSegments)) {
            state.quarantined.fieldEditVersions.delete(ptr);
          }
        }
      }
    }
  };

  /** Shared definition/turn hydration check used by both normal commits and revision-gap resyncs. */
  const maybeHydrate = (
    surfaceId: string,
    entry: A2uiSurfaceEntry | null,
    hasCreate: boolean,
    hadExisting: boolean,
    hasDefinition: boolean,
    turnChangedByBatch = false,
    batchTurn: number | undefined = undefined,
    turnSwept = false,
    isWatchOpening = false,
  ) => {
    if (entry === null) {
      return;
    }
    if (!entry.catalogKnown || !hasDraftBinding(entry.components)) {
      // On a full replacement (`hasCreate`), clear prior draft state while retaining
      // `lastObservedTurn` so future turn transitions on this draftless surface still detect
      // account changes and sweep siblings (R823). On a same-turn full opening (`isWatchOpening`
      // after reconnect / `fell_behind`) or an incremental unbinding (`!hasCreate`), preserve any
      // confirmed turn or quarantined scoped intents so they survive revalidation and remain
      // flushable without synthesizing an empty clear write (R804, R818, R909, R926). If an
      // opening or update arrives without a turn after an observed turn, quarantine/recheck and
      // revalidate siblings so a locked account transition is never missed (R908, R909).
      const existing = typedStates.get(surfaceId);
      const hadObservedTurn =
        existing !== undefined &&
        (existing.turn !== undefined ||
          existing.observedBatchTurn !== undefined ||
          existing.lastObservedTurn !== undefined);
      const lostObservedTurn = batchTurn === undefined && hadObservedTurn;
      if (existing !== undefined) {
        if (hasCreate) {
          const matchesSameTurn =
            entry.catalogKnown &&
            hadExisting &&
            batchTurn !== undefined &&
            (existing.turn === batchTurn ||
              existing.observedBatchTurn === batchTurn ||
              existing.quarantined?.originTurn === batchTurn);
          const uncertainOpening =
            entry.catalogKnown &&
            isWatchOpening &&
            hadExisting &&
            batchTurn === undefined &&
            (existing.turn !== undefined || existing.quarantined !== null);
          if (matchesSameTurn) {
            if (existing.quarantined !== null) {
              if (turnChangedByBatch) {
                hydrateTyped(surfaceId, true, {
                  sweptBatchTurn: turnSwept ? batchTurn : undefined,
                });
              } else if (existing.turn === undefined && existing.hydrating === null) {
                hydrateTyped(surfaceId, true, { fromTurnless: false });
              }
            } else {
              cancelHydration(existing);
              existing.pendingOwnerDiscard = false;
              existing.discardingOnHydrationGen = null;
              if (existing.turn === undefined) {
                existing.hydratedOnce = false;
                if (existing.timer !== null) {
                  clearTimeout(existing.timer);
                  existing.timer = null;
                }
              }
            }
            return;
          }
          if (uncertainOpening) {
            cancelHydration(existing);
            quarantineDraft(surfaceId, existing);
            revalidateSiblings(surfaceId);
            hydrateTyped(surfaceId, true, { fromTurnless: true });
            return;
          }
          const hadDirty =
            existing.dirty ||
            existing.quarantined?.dirty === true ||
            existing.localIntents.size > 0 ||
            existing.pendingRetirements.size > 0;
          if (hadDirty) {
            const discardSession =
              existing.quarantined?.dirty === true
                ? existing.quarantined.turnSessionId
                : existing.turnSessionId;
            recordDiscardedDirtyVersion(
              surfaceId,
              existing,
              surfaceGens.get(surfaceId) ?? 0,
              discardSession,
              existing.version,
              existing.turn === undefined,
            );
          }
          cancelHydration(existing);
          existing.pendingOwnerDiscard = false;
          existing.discardingOnHydrationGen = null;
          existing.hydratedOnce = false;
          existing.turn = undefined;
          existing.observedBatchTurn = batchTurn;
          if (batchTurn !== undefined) {
            existing.lastObservedTurn = batchTurn;
          }
          existing.hydrationFailed = false;
          existing.dirty = false;
          existing.mayBePersisted = false;
          existing.localIntents.clear();
          existing.sentValues.clear();
          existing.pendingRetirements.clear();
          existing.lastKnownDiskFlat.clear();
          existing.dispatchedValues.clear();
          existing.fieldEditVersions.clear();
          existing.quarantined = null;
          existing.staleClearedSnapshot.clear();
          existing.everSecretPaths.clear();
          if (existing.timer !== null) {
            clearTimeout(existing.timer);
            existing.timer = null;
          }
          existing.turnSessionId += 1;
          bumpSurfaceGen(surfaceId);
          if (lostObservedTurn) {
            revalidateSiblings(surfaceId);
          }
        } else if (lostObservedTurn) {
          // Turnless update on a draftless or temporarily unbound panel that previously observed a
          // turn (e.g. locked account switch, R908): drop certainty on this panel and revalidate
          // siblings so another form never stays exposed under a locked owner.
          if (existing.turn !== undefined) {
            cancelHydration(existing);
            quarantineDraft(surfaceId, existing);
            if (entry.catalogKnown) {
              hydrateTyped(surfaceId, true, { fromTurnless: true });
            }
          } else {
            existing.observedBatchTurn = undefined;
            if (
              entry.catalogKnown &&
              existing.quarantined !== null &&
              existing.hydrating === null
            ) {
              hydrateTyped(surfaceId, true, { fromTurnless: true });
            }
          }
          revalidateSiblings(surfaceId);
        } else {
          const hasQuarantinedHiddenState = entry.catalogKnown && existing.quarantined !== null;
          if (hasQuarantinedHiddenState) {
            if (turnChangedByBatch) {
              hydrateTyped(surfaceId, true, {
                sweptBatchTurn: turnSwept ? batchTurn : undefined,
              });
            } else if (existing.turn === undefined && existing.hydrating === null) {
              hydrateTyped(surfaceId, true, { fromTurnless: batchTurn === undefined });
            }
          } else {
            cancelHydration(existing);
            existing.pendingOwnerDiscard = false;
            existing.discardingOnHydrationGen = null;
            if (existing.turn === undefined) {
              // Initial read never confirmed before bindings left: mark unhydrated so returning
              // bindings re-hydrate cleanly (M8).
              existing.hydratedOnce = false;
              if (existing.timer !== null) {
                clearTimeout(existing.timer);
                existing.timer = null;
              }
            }
          }
        }
      }
      if (hasCreate && drafts.has(surfaceId)) {
        drafts.delete(surfaceId);
        notifyDraftHydrated(surfaceId, emptyDraftFor(surfaceId));
      }
      return;
    }
    const existingTyped = typedStates.get(surfaceId);
    const supersedesTurnlessRead =
      batchTurn !== undefined && existingTyped?.activeHydration?.fromTurnless === true;
    if (turnChangedByBatch) {
      hydrateTyped(surfaceId, true, { sweptBatchTurn: turnSwept ? batchTurn : undefined });
    } else if (hasCreate) {
      if (
        isWatchOpening &&
        hadExisting &&
        batchTurn === undefined &&
        existingTyped !== undefined &&
        (existingTyped.turn !== undefined || existingTyped.quarantined !== null)
      ) {
        cancelHydration(existingTyped);
        quarantineDraft(surfaceId, existingTyped);
        revalidateSiblings(surfaceId);
        hydrateTyped(surfaceId, true, { fromTurnless: true });
      } else if (
        isWatchOpening &&
        hadExisting &&
        batchTurn !== undefined &&
        existingTyped !== undefined &&
        existingTyped.turn === batchTurn
      ) {
        hydrateTyped(surfaceId, false, { fromTurnless: false });
      } else {
        hydrateTyped(surfaceId, hadExisting, { fromTurnless: batchTurn === undefined });
      }
    } else if (
      hasDefinition ||
      existingTyped === undefined ||
      !existingTyped.hydratedOnce ||
      (existingTyped.turn === undefined && existingTyped.hydrating === null) ||
      batchTurn === undefined ||
      supersedesTurnlessRead
    ) {
      // Re-validate authoritative owner/turn on incremental definition updates, returning
      // bindings, any turnless `/state` update, or when an authoritative watch turn arrives while
      // a prior turnless hydration read is still in flight.
      const shouldReplace = existingTyped !== undefined && existingTyped.turn === undefined;
      hydrateTyped(surfaceId, shouldReplace, { fromTurnless: batchTurn === undefined });
    }
  };

  const sendTyped = (surfaceId: string): Promise<boolean> => {
    const state = typedStates.get(surfaceId);
    if (state === undefined) {
      return Promise.resolve(true);
    }
    if (state.timer !== null) {
      clearTimeout(state.timer);
      state.timer = null;
    }
    const queuedSurfaceGen = surfaceGens.get(surfaceId) ?? 0;
    const queuedTurnSessionId = state.turnSessionId;
    const callerHadPendingDiscard =
      state.pendingOwnerDiscard ||
      (state.hydrating !== null && state.discardingOnHydrationGen === state.hydrationGen);
    const callerHadDirty =
      state.dirty || callerHadPendingDiscard || state.quarantined?.dirty === true;
    const callerTurn = state.turn;
    let exitedForPriorTurn = false;
    let lastAttemptedVersion = -1;
    const prev = state.writing ?? Promise.resolve(true);
    const run: Promise<boolean> = prev
      .catch(() => false)
      .then(async (prevOk) => {
        // H3: never let a queued follow-up write (such as an action retirement queued before an
        // owner conflict) conceal a predecessor's failure or mutate the new owner's state.
        if (!prevOk && (surfaceGens.get(surfaceId) ?? 0) !== queuedSurfaceGen) {
          exitedForPriorTurn = true;
          state.lastFailedWriteVersion = null;
          return false;
        }
        while (state.hydrating !== null) {
          await state.hydrating.catch(() => {
            report("a2ui.typed_get_failed", new Error("a2ui.typed_get failed"));
          });
        }
        // If the caller requested confirmation of dirty edits that were discarded by an owner or
        // document change while waiting on hydration, report unconfirmed (`false`) instead of
        // treating the newly clean state as saved.
        if (callerHadPendingDiscard) {
          exitedForPriorTurn = true;
          state.lastFailedWriteVersion = null;
          return false;
        }
        if (
          callerHadDirty &&
          (state.turnSessionId !== queuedTurnSessionId ||
            (callerTurn !== undefined && state.turn !== callerTurn))
        ) {
          exitedForPriorTurn = true;
          state.lastFailedWriteVersion = null;
          return false;
        }
        const writeLoop = async (): Promise<boolean> => {
          for (;;) {
            if (disposed) {
              return true;
            }
            if (typedStates.get(surfaceId) !== state) {
              return true;
            }
            if (!state.dirty) {
              if (state.quarantined?.dirty === true) {
                state.lastFailedWriteVersion = state.version;
                return false;
              }
              state.lastFailedWriteVersion = null;
              return true;
            }
            const entry = store.getState().surfaces[surfaceId];
            if (entry === undefined) {
              state.dirty = false;
              return true;
            }
            // C2: never send an unscoped/turnless write when initial hydration never yielded a
            // Rust-issued owner token (e.g. opened while locked). Keep in-memory draft intact and
            // report unconfirmed so nothing is blind-written into a potentially switched account.
            if (state.turn === undefined) {
              state.lastFailedWriteVersion = state.version;
              return false;
            }
            const writeVersion = state.version;
            const sendSurfaceGen = surfaceGens.get(surfaceId) ?? 0;
            const sendTurnSessionId = state.turnSessionId;
            const sendTurn = state.turn;
            const secretPaths = effectiveSecretPaths(surfaceId, entry.components);
            let draftSnapshot = drafts.get(surfaceId);
            if (!drafts.has(surfaceId)) {
              // Defense-in-depth (R804, R818): a missing visible draft must never produce a
              // synthetic empty clear write; rebuild from confirmed scoped intents or refuse.
              const scopedEdited = new Map<string, unknown>();
              const scopedCleared = new Set<string>();
              for (const [ptr, intent] of state.localIntents) {
                if (intent.originTurn !== sendTurn) {
                  continue;
                }
                if (intent.value === EMPTY_DRAFT_LEAF) {
                  scopedCleared.add(ptr);
                } else {
                  scopedEdited.set(ptr, intent.value);
                }
              }
              if (scopedEdited.size > 0) {
                const mixedContainers = mixedDraftContainersOf(entry.components);
                const containerKinds = draftContainerKindsOf(entry.components);
                let rebuilt: unknown;
                for (const [ptr, serialized] of state.lastKnownDiskFlat) {
                  if (scopedEdited.has(ptr) || scopedCleared.has(ptr)) {
                    continue;
                  }
                  const segs = parsePointer(ptr);
                  if (segs !== null && segs.length >= 2 && segs[0] === "draft") {
                    try {
                      rebuilt = setDraftAt(
                        rebuilt,
                        segs.slice(1),
                        JSON.parse(serialized),
                        mixedContainers,
                        ["draft"],
                        containerKinds,
                      );
                    } catch {
                      // Ignore conflicting paths without logging typed content.
                    }
                  }
                }
                for (const [ptr, val] of scopedEdited) {
                  const segs = parsePointer(ptr);
                  if (segs !== null && segs.length >= 2 && segs[0] === "draft") {
                    try {
                      rebuilt = setDraftAt(
                        rebuilt,
                        segs.slice(1),
                        jsonClone(val),
                        mixedContainers,
                        ["draft"],
                        containerKinds,
                      );
                    } catch {
                      // Ignore conflicting paths without logging typed content.
                    }
                  }
                }
                draftSnapshot = rebuilt;
                if (isContainer(rebuilt)) {
                  drafts.set(surfaceId, rebuilt);
                }
              } else {
                const hasIntentionalClear =
                  scopedCleared.size > 0 ||
                  state.pendingRetirements.size > 0 ||
                  state.sentValues.size > 0 ||
                  state.everSecretPaths.size > 0;
                if (!hasIntentionalClear && state.mayBePersisted) {
                  state.lastFailedWriteVersion = writeVersion;
                  return false;
                }
              }
            }
            const typed = draftToTyped(draftSnapshot, secretPaths, state.sentValues);
            const isNonEmpty = Object.keys(typed).length > 0;
            if (!isNonEmpty && !state.mayBePersisted) {
              recordAckedVersion(state, sendSurfaceGen, sendTurnSessionId, writeVersion);
              if (state.version === writeVersion) {
                state.dirty = false;
                for (const [ptr, intent] of [...state.localIntents]) {
                  if (intent.version <= writeVersion) {
                    state.localIntents.delete(ptr);
                  }
                }
                for (const [ptr, ret] of [...state.pendingRetirements]) {
                  if (ret.originTurn === sendTurn && ret.retiredVersion <= writeVersion) {
                    state.pendingRetirements.delete(ptr);
                  }
                }
              }
              state.lastFailedWriteVersion = null;
              return true;
            }
            // H4: mark `mayBePersisted` BEFORE dispatching any non-empty write so a lost reply
            // after a backend commit can never skip a subsequent `{}` clear.
            const mayHaveBeenPersisted = state.mayBePersisted;
            if (isNonEmpty) {
              state.mayBePersisted = true;
              for (const [ptr, val] of Object.entries(typed)) {
                let bucket = state.dispatchedValues.get(ptr);
                if (bucket === undefined) {
                  bucket = new Set();
                  state.dispatchedValues.set(ptr, bucket);
                }
                bucket.add(JSON.stringify(val));
              }
            }
            const pendingRetirementsBeforeWrite = state.pendingRetirements.size;
            lastAttemptedVersion = writeVersion;
            const writeObsSeq = ++state.nextObservationSeq;
            const input = { surface_id: surfaceId, typed, turn: sendTurn };
            try {
              state.dispatchedWriteSeq += 1;
              let answer: { surface_id: string; turn: number; erasure_pending?: boolean };
              try {
                answer = await transport.call("a2ui.typed_keep", input);
                ownerUnknown = false;
              } finally {
                state.settledWriteSeq += 1;
                state.lastSettledWriteTurn = sendTurn;
              }
              // Record the exact version durably acknowledged for `sendSurfaceGen` and
              // `sendTurnSessionId` so concurrent waiters requiring a newer version know it was
              // NOT confirmed if an owner/document switch discarded newer edits (High #4).
              recordAckedVersion(state, sendSurfaceGen, sendTurnSessionId, writeVersion);
              if (disposed || typedStates.get(surfaceId) !== state) {
                return true;
              }
              const sameActiveSession =
                state.turn === sendTurn && state.turnSessionId === sendTurnSessionId;
              if (!sameActiveSession) {
                // If this same session is currently quarantined while the pre-lock write just
                // landed on disk, record the persisted evidence on the quarantined state so unlock
                // reconciliation always re-writes clears, reverts, or retirements over it.
                if (
                  state.turn === undefined &&
                  state.quarantined !== null &&
                  state.quarantined.originTurn === sendTurn &&
                  state.quarantined.turnSessionId === sendTurnSessionId
                ) {
                  if (isNonEmpty) {
                    state.quarantined.mayBePersisted = true;
                  }
                  state.quarantined.dirty = true;
                  state.quarantined.lastKnownDiskFlat.clear();
                  for (const [ptr, val] of Object.entries(typed)) {
                    state.quarantined.lastKnownDiskFlat.set(ptr, JSON.stringify(val));
                  }
                } else {
                  exitedForPriorTurn = true;
                }
                return true;
              }
              // Stamp confirmation using this request's dispatch-time sequence so an older save
              // reply can never mask a newer lock rejection (R914).
              state.lastConfirmedObservationSeq = Math.max(
                state.lastConfirmedObservationSeq,
                writeObsSeq,
              );
              state.lastObservedTurn = answer.turn;
              state.committedWriteSeq += 1;
              state.turn = answer.turn;
              state.observedBatchTurn = answer.turn;
              state.mayBePersisted = isNonEmpty;
              state.lastFailedWriteVersion = null;
              state.lastKnownDiskFlat.clear();
              for (const [ptr, val] of Object.entries(typed)) {
                state.lastKnownDiskFlat.set(ptr, JSON.stringify(val));
              }
              state.dispatchedValues.clear();
              for (const [ptr, intent] of [...state.localIntents]) {
                if (intent.version <= writeVersion) {
                  state.localIntents.delete(ptr);
                }
              }
              for (const [ptr, ret] of [...state.pendingRetirements]) {
                if (
                  ret.originTurn === sendTurn &&
                  ret.retiredVersion <= writeVersion &&
                  Object.getOwnPropertyDescriptor(typed, ptr) === undefined
                ) {
                  state.pendingRetirements.delete(ptr);
                }
              }
              const latestEntry = store.getState().surfaces[surfaceId];
              if (latestEntry === undefined) {
                state.dirty = false;
                return true;
              }
              const latestTyped = draftToTyped(
                drafts.get(surfaceId),
                effectiveSecretPaths(surfaceId, latestEntry.components),
                state.sentValues,
              );
              const latestMatchesWritten =
                canonicalTypedString(latestTyped) === canonicalTypedString(typed);
              if (
                state.version === writeVersion &&
                latestMatchesWritten &&
                state.pendingRetirements.size === 0
              ) {
                state.dirty = false;
                return true;
              }
              // Strict progress guard (R803): if no newer edit arrived and the desired payload
              // already matches what just succeeded, yet pending retirements did not drain, stop
              // and report unconfirmed rather than looping unboundedly.
              if (
                state.version === writeVersion &&
                latestMatchesWritten &&
                state.pendingRetirements.size > 0 &&
                state.pendingRetirements.size >= pendingRetirementsBeforeWrite
              ) {
                state.lastFailedWriteVersion = writeVersion;
                return false;
              }
              // A newer edit, revert, clear, or retirement arrived while `a2ui.typed_keep` was in
              // flight (including across a same-turn lock/unlock cycle). Mark dirty and immediately
              // loop whenever the desired state is empty, diverges from what just landed, or no
              // debounce timer is pending.
              state.dirty = true;
              const latestIsEmpty = Object.keys(latestTyped).length === 0;
              if (latestIsEmpty || !latestMatchesWritten || state.timer === null) {
                if (state.timer !== null) {
                  clearTimeout(state.timer);
                  state.timer = null;
                }
                continue;
              }
              return true;
            } catch (error: unknown) {
              if (disposed || typedStates.get(surfaceId) !== state) {
                return false;
              }
              // H6: if a newer generation/turn already superseded this in-flight write, do NOT
              // clobber the new owner's draft or turn, while still reporting unconfirmed so callers
              // from the old turn know it did not commit (R923).
              const stillSameSession =
                state.turn === sendTurn && state.turnSessionId === sendTurnSessionId;
              if (!stillSameSession) {
                exitedForPriorTurn = true;
                state.lastFailedWriteVersion = null;
                return false;
              }
              state.lastFailedWriteVersion = writeVersion;
              ownerUnknown = isOwnerUnknownError(error);
              if (ownerUnknown) {
                // Refused before anything was written: there is no more on the disk than there was.
                state.mayBePersisted = mayHaveBeenPersisted;
              }
              if (isLockedError(error) || isOwnerUnknownError(error)) {
                // Preserve in-memory `/draft` text intact while locked; keep dirty and report unconfirmed.
                return false;
              }
              if (isOwnerChangedError(error)) {
                // H3: owner (or panel document) changed. Retire the stale draft from view and memory,
                // trigger fresh hydration for the new owner so subsequent edits save cleanly, and
                // report unconfirmed (`false`) so dismissal and `window_end` are not acknowledged.
                recordDiscardedDirtyVersion(
                  surfaceId,
                  state,
                  sendSurfaceGen,
                  sendTurnSessionId,
                  state.version,
                );
                drafts.delete(surfaceId);
                notifyDraftHydrated(surfaceId, emptyDraftFor(surfaceId));
                cancelHydration(state);
                state.turn = undefined;
                state.observedBatchTurn = undefined;
                state.dirty = false;
                state.mayBePersisted = false;
                state.localIntents.clear();
                state.sentValues.clear();
                state.pendingRetirements.clear();
                state.lastKnownDiskFlat.clear();
                state.dispatchedValues.clear();
                state.fieldEditVersions.clear();
                state.quarantined = null;
                state.staleClearedSnapshot.clear();
                if (state.timer !== null) {
                  clearTimeout(state.timer);
                  state.timer = null;
                }
                state.turnSessionId += 1;
                bumpSurfaceGen(surfaceId);
                revalidateSiblings(surfaceId);
                const latestEntry = store.getState().surfaces[surfaceId];
                if (latestEntry?.catalogKnown && hasDraftBinding(latestEntry.components)) {
                  hydrateTyped(surfaceId, true, { sweepId: currentSweepId });
                }
                return false;
              }
              if (isUnknownSurfaceError(error)) {
                // The backend no longer holds this surface (e.g. missed deletion event): the
                // requested version was NOT persisted, so record the discard and report
                // unconfirmed (R923).
                recordDiscardedDirtyVersion(
                  surfaceId,
                  state,
                  sendSurfaceGen,
                  sendTurnSessionId,
                  state.version,
                  isNonEmpty,
                );
                state.dirty = false;
                state.mayBePersisted = false;
                return false;
              }
              // AD-18: never include typed text or raw error payloads in logs.
              report("a2ui.typed_keep_failed", new Error("a2ui.typed_keep failed"));
              return false;
            }
          }
        };
        const curOk = await writeLoop();
        return prevOk && curOk;
      })
      .finally(() => {
        if (state.writing === run) {
          state.writing = null;
        }
        // When an obsolete prior-turn writer exits, OR when a failed write exits while the
        // confirmed current turn now holds a newer dirty version than the failed attempt tried to
        // write (without retrying an unchanged failing version indefinitely, R821), re-arm debounce
        // so the newer edit is never stranded.
        const hasNewerDirtyVersion =
          lastAttemptedVersion >= 0 && state.version > lastAttemptedVersion;
        if (
          (exitedForPriorTurn || hasNewerDirtyVersion) &&
          !disposed &&
          typedStates.get(surfaceId) === state &&
          store.getState().surfaces[surfaceId] !== undefined &&
          state.writing === null &&
          state.timer === null &&
          state.turn !== undefined &&
          (state.dirty || state.pendingRetirements.size > 0)
        ) {
          state.timer = setTimeout(() => {
            state.timer = null;
            void sendTyped(surfaceId);
          }, A2UI_TYPED_DEBOUNCE_MS);
        }
      });
    state.writing = run;
    return run;
  };

  const hasOwnerDiscardPending = (state: TypedState): boolean =>
    state.pendingOwnerDiscard ||
    (state.hydrating !== null && state.discardingOnHydrationGen === state.hydrationGen);

  const hasPendingTyped = (surfaceId: string): boolean => {
    const state = typedStates.get(surfaceId);
    if (state === undefined) {
      return false;
    }
    return (
      state.dirty ||
      state.writing !== null ||
      state.timer !== null ||
      state.quarantined?.dirty === true ||
      hasOwnerDiscardPending(state)
    );
  };

  interface FlushRequirement {
    state: TypedState;
    surfaceGen: number;
    turnSessionId: number;
    requiredVersion: number;
    sawDirty: boolean;
    sawOwnerDiscard: boolean;
  }

  const flushTyped = async (surfaceId?: string): Promise<boolean> => {
    if (disposed) {
      return true;
    }
    const startGlobalDiscardSeq = globalDiscardSeq;
    const startState = surfaceId !== undefined ? typedStates.get(surfaceId) : undefined;
    let allConfirmed = true;
    const failedVersions = new Map<string, number>();
    const requirements = new Map<string, FlushRequirement>();
    const recordRequirement = (id: string, state: TypedState, awaitingOwnerDiscard: boolean) => {
      const currentGen = surfaceGens.get(id) ?? 0;
      const existing = requirements.get(id);
      const isDirtyOrWriting =
        state.dirty || state.writing !== null || state.quarantined?.dirty === true;
      if (existing === undefined) {
        requirements.set(id, {
          state,
          surfaceGen: currentGen,
          turnSessionId: state.turnSessionId,
          requiredVersion: state.version,
          sawDirty: isDirtyOrWriting,
          sawOwnerDiscard: awaitingOwnerDiscard,
        });
      } else {
        if (existing.state === state && existing.turnSessionId === state.turnSessionId) {
          existing.requiredVersion = Math.max(existing.requiredVersion, state.version);
          if (isDirtyOrWriting) {
            existing.sawDirty = true;
          }
        }
        if (awaitingOwnerDiscard) {
          existing.sawOwnerDiscard = true;
        }
      }
    };
    for (;;) {
      const targets = surfaceId !== undefined ? [surfaceId] : [...typedStates.keys()];
      const round: Promise<void>[] = [];
      for (const id of targets) {
        const state = typedStates.get(id);
        if (state === undefined) {
          continue;
        }
        const awaitingOwnerDiscard = hasOwnerDiscardPending(state);
        if (state.writing !== null) {
          recordRequirement(id, state, awaitingOwnerDiscard);
          round.push(
            state.writing.then((ok) => {
              if (!ok) {
                allConfirmed = false;
                // Attribute the failure strictly to the exact `writeVersion` that failed, NEVER to
                // a newer `state.version` observed later (R901).
                if (state.lastFailedWriteVersion !== null) {
                  failedVersions.set(id, state.lastFailedWriteVersion);
                }
              } else {
                failedVersions.delete(id);
              }
            }),
          );
          continue;
        }
        // Skip an already-failed version BEFORE touching any debounce timer so a replacement timer
        // for a newer version can never be cleared and stranded (R901).
        if (failedVersions.get(id) === state.version) {
          continue;
        }
        const hasQuarantinedDirty = state.quarantined?.dirty === true;
        if (state.dirty || awaitingOwnerDiscard || hasQuarantinedDirty) {
          recordRequirement(id, state, awaitingOwnerDiscard);
          if (
            hasQuarantinedDirty &&
            !state.dirty &&
            !awaitingOwnerDiscard &&
            state.hydrating === null
          ) {
            allConfirmed = false;
            failedVersions.set(id, state.version);
            continue;
          }
          if (state.timer !== null) {
            clearTimeout(state.timer);
            state.timer = null;
          }
          const attemptVersion = state.version;
          round.push(
            sendTyped(id).then((ok) => {
              if (!ok) {
                allConfirmed = false;
                failedVersions.set(id, state.lastFailedWriteVersion ?? attemptVersion);
              } else {
                failedVersions.delete(id);
              }
            }),
          );
        } else if (state.timer !== null) {
          clearTimeout(state.timer);
          state.timer = null;
        }
      }
      if (round.length === 0) {
        break;
      }
      await Promise.all(round);
      if (disposed) {
        return allConfirmed;
      }
    }
    for (const [id, req] of requirements) {
      if (req.sawOwnerDiscard) {
        allConfirmed = false;
        continue;
      }
      if (!req.sawDirty) {
        continue;
      }
      if (store.getState().surfaces[id] === undefined) {
        continue;
      }
      const currentState = typedStates.get(id);
      const currentGen = surfaceGens.get(id) ?? 0;
      for (const [discardedGen, discardedVersion] of req.state.discardedDirtyVersionByGen) {
        if (discardedGen >= req.surfaceGen) {
          const ackedForGen = req.state.ackedVersionByGen.get(discardedGen) ?? 0;
          if (ackedForGen < discardedVersion) {
            allConfirmed = false;
            break;
          }
        }
      }
      if (currentState !== req.state || currentGen !== req.surfaceGen) {
        const ackedByGen = req.state.ackedVersionByGen.get(req.surfaceGen) ?? 0;
        const ackedBySession =
          currentState === req.state && req.state.turnSessionId === req.turnSessionId
            ? (req.state.ackedVersionBySession.get(req.turnSessionId) ?? 0)
            : 0;
        if (Math.max(ackedByGen, ackedBySession) < req.requiredVersion) {
          allConfirmed = false;
        }
      } else if (req.state.dirty || req.state.quarantined?.dirty === true) {
        allConfirmed = false;
      }
    }
    if (hasUnconfirmedDiscardsSince(startGlobalDiscardSeq, surfaceId, startState)) {
      allConfirmed = false;
    }
    const finalTargets = surfaceId !== undefined ? [surfaceId] : [...typedStates.keys()];
    for (const id of finalTargets) {
      const state = typedStates.get(id);
      if (state?.dirty || state?.quarantined?.dirty === true) {
        allConfirmed = false;
      }
    }
    return allConfirmed;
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
          origin: entry?.origin ?? null,
          fromSaved: entry?.fromSaved ?? false,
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
    // A batch that carries a definition says the surface's slot and who drew it, by their absence
    // too; one that carries only `/state` keeps what the surface had.
    if (entry !== null && definesSurface(batch)) {
      const slot = typeof batch.slot === "string" && batch.slot !== "" ? batch.slot : null;
      entry = {
        ...entry,
        slot,
        origin: batch.origin ?? null,
        fromSaved: batch.fromSaved === true,
      };
    }
    return { entry, applied, catalogUnknown };
  };

  /**
   * An action, or the read before it, sent at `sentAt` was refused as unavailable (locked). Hide the
   * draft at once where nothing newer was confirmed. Otherwise the order is not known, and one more
   * read decides: a newer read that is on its way may have run before the lock, so its reply alone
   * does not clear the refusal.
   */
  const onActionUnavailable = (
    surfaceId: string,
    state: TypedState,
    { sentAt, sameGen, sameSession }: { sentAt: number; sameGen: boolean; sameSession: boolean },
  ) => {
    if (sameGen && state.lastConfirmedObservationSeq <= sentAt) {
      cancelHydration(state);
      quarantineDraft(surfaceId, state);
      revalidateSiblings(surfaceId, true);
    } else if (
      state.activeHydration !== null &&
      state.activeHydration.requestSeq > state.lastConfirmedObservationSeq
    ) {
      state.activeHydration.recheckAfterResolve = true;
    } else if ((sameGen || sameSession) && state.turn !== undefined) {
      hydrateTyped(surfaceId, false);
    }
  };

  /** Whether an opening's full snapshot is another document than the entry held at its revision. */
  const openingReplaces = (batch: A2uiBatchVm, entry: A2uiSurfaceEntry): boolean => {
    let next: A2uiSurfaceEntry | null;
    try {
      next = applyMessages(batch, null, false).entry;
    } catch {
      // It is refused where it is committed. The former panel's text goes all the same.
      return true;
    }
    const same = (a: unknown, b: unknown): boolean => {
      if (Array.isArray(a) || Array.isArray(b)) {
        return (
          Array.isArray(a) &&
          Array.isArray(b) &&
          a.length === b.length &&
          a.every((item, index) => same(item, b[index]))
        );
      }
      if (isRecord(a) && isRecord(b)) {
        const keys = Object.keys(a);
        return (
          keys.length === Object.keys(b).length &&
          keys.every(
            (key) => Object.getOwnPropertyDescriptor(b, key) !== undefined && same(a[key], b[key]),
          )
        );
      }
      return Object.is(a, b);
    };
    return (
      next === null ||
      (next.title !== null && next.title !== entry.title) ||
      next.catalogId !== entry.catalogId ||
      next.catalogKnown !== entry.catalogKnown ||
      next.slot !== entry.slot ||
      !same(next.components, entry.components) ||
      !same(next.state, entry.state)
    );
  };

  /** Applies a batch whose revision follows the entry's (or creates one); refusals are recorded. */
  const commit = (
    batch: A2uiBatchVm,
    receivedAt: number,
    definitionsOnly = false,
    isWatchOpening = false,
  ) => {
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
    const batchTurn = extractBatchTurn(batch);
    let turnReconciled = { changed: false, swept: false };
    if (result.entry === null) {
      clearTypedState(batch.surfaceId);
      drafts.delete(batch.surfaceId);
      buffers.delete(batch.surfaceId);
      setEntry(batch.surfaceId, null);
    } else {
      if (current === null) {
        bumpSurfaceGen(batch.surfaceId);
      }
      reconcileDefinitionSecrets(batch.surfaceId, current?.components ?? null, result.entry);
      if (definesSurface(batch)) {
        normalizeSurfaceDraftContainer(batch.surfaceId, result.entry.components);
      }
      turnReconciled = reconcileBatchTurn(
        batch.surfaceId,
        result.entry,
        batchTurn,
        batch.revision,
        isWatchOpening,
      );
      setEntry(batch.surfaceId, { ...result.entry, revision });
    }
    if (result.catalogUnknown && result.entry !== null && !result.entry.catalogKnown) {
      recordError(batch.surfaceId, "CATALOG_UNKNOWN", unknownCatalog(result.entry.catalogId));
    }
    if (result.applied.length > 0) {
      notify(batch.surfaceId, result.applied, { revision, receivedAt });
    }
    maybeHydrate(
      batch.surfaceId,
      result.entry,
      hasCreate,
      current !== null,
      definesSurface(batch),
      turnReconciled.changed,
      batchTurn,
      turnReconciled.swept,
      isWatchOpening,
    );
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
      if (entry?.catalogKnown && hasDraftBinding(entry.components)) {
        const state = typedStates.get(surfaceId);
        if (state !== undefined && state.turn === undefined && state.hydrating === null) {
          const hadAuthoritativeTurn = buffered.some(
            (candidate) => extractBatchTurn(candidate) !== undefined,
          );
          hydrateTyped(surfaceId, true, { fromTurnless: !hadAuthoritativeTurn });
        }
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
    let hasCreate = false;
    let hadWatchOpening = false;
    let catalogUnknown = false;
    let latestBatchTurn: number | undefined;
    let latestBatchTurnRev = 0;
    for (const batch of buffered.filter((candidate) => candidate.revision <= covered)) {
      if (openingBatches.has(batch)) {
        hadWatchOpening = true;
      }
      const candidateTurn = extractBatchTurn(batch);
      if (candidateTurn !== undefined && batch.revision >= latestBatchTurnRev) {
        latestBatchTurn = candidateTurn;
        latestBatchTurnRev = batch.revision;
      }
      try {
        const batchHasCreate = (batch.messages as unknown[]).some(
          (message) => isRecord(message) && "createSurface" in message,
        );
        const result = applyMessages(batch, next, true);
        next = result.entry;
        defined = defined || result.applied.length > 0;
        hasCreate = hasCreate || batchHasCreate;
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
      reconcileDefinitionSecrets(surfaceId, entry.components, next);
      if (defined) {
        normalizeSurfaceDraftContainer(surfaceId, next.components);
      }
      const turnReconciled = reconcileBatchTurn(
        surfaceId,
        next,
        latestBatchTurn,
        latestBatchTurnRev,
        false,
      );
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
      maybeHydrate(
        surfaceId,
        next,
        hasCreate,
        true,
        defined,
        turnReconciled.changed,
        latestBatchTurn,
        turnReconciled.swept,
        hadWatchOpening,
      );
    }
    for (const batch of buffered.filter((candidate) => candidate.revision > covered)) {
      receive(batch);
    }
  };

  const resync = (surfaceId: string) => {
    const myResyncGen = resyncGens.get(surfaceId) ?? 0;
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
          if (!disposed && (resyncGens.get(surfaceId) ?? 0) === myResyncGen) {
            resynced(surfaceId, answer);
          }
        },
        (error: unknown) => {
          if (!disposed && (resyncGens.get(surfaceId) ?? 0) === myResyncGen) {
            const message = error instanceof Error ? error.message : String(error);
            resyncFailed(surfaceId, `a2ui.state_get failed: ${message}`);
          }
        },
      )
      .catch((error: unknown) => {
        // Applying the answer threw: never leave the entry waiting with nowhere to buffer.
        if (!disposed && (resyncGens.get(surfaceId) ?? 0) === myResyncGen) {
          const message = error instanceof Error ? error.message : String(error);
          resyncFailed(surfaceId, `applying a2ui.state_get's answer failed: ${message}`);
        }
      });
  };

  const receiveWithOrigin = (batch: A2uiBatchVm, isWatchOpening: boolean) => {
    if (disposed) {
      return;
    }
    try {
      receiveChecked(batch, isWatchOpening);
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

  const receive = (batch: A2uiBatchVm) => receiveWithOrigin(batch, false);

  const receiveChecked = (batch: A2uiBatchVm, isWatchOpening = false) => {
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
      commit(batch, receivedAt, false, isWatchOpening);
      return;
    }
    if (batch.revision < entry.revision) {
      if (isWatchOpening) {
        const hasCreate = (batch.messages as unknown[]).some(
          (message) => isRecord(message) && "createSurface" in message,
        );
        if (hasCreate) {
          // A restarted watch opening with `createSurface` and a lower revision represents a
          // deleted-and-recreated replacement surface (R910): detach the old instance cleanly and
          // commit the authoritative replacement opening.
          const batchTurn = extractBatchTurn(batch);
          const prevState = typedStates.get(surfaceId);
          const prevTurn =
            prevState?.turn ?? prevState?.observedBatchTurn ?? prevState?.lastObservedTurn;
          invalidateOmittedSurface(surfaceId);
          commit(batch, receivedAt, false, true);
          if (prevTurn !== undefined && (batchTurn === undefined || batchTurn !== prevTurn)) {
            revalidateSiblings(surfaceId);
          }
        }
      }
      return;
    }
    if (batch.revision === entry.revision) {
      if (isWatchOpening) {
        const batchTurn = extractBatchTurn(batch);
        const hasCreate = (batch.messages as unknown[]).some(
          (raw) => isRecord(raw) && "createSurface" in raw,
        );
        const prevState = typedStates.get(surfaceId);
        const prevTurn =
          prevState?.turn ?? prevState?.observedBatchTurn ?? prevState?.lastObservedTurn;
        if (
          hasCreate &&
          prevTurn !== undefined &&
          batchTurn !== prevTurn &&
          openingReplaces(batch, entry)
        ) {
          // Equal-revision recreated watch opening for a different owner (R1018): detach the old
          // surface and commit the replacement snapshot so updated components (including new
          // `secret: true` fields) and `/state` apply cleanly.
          invalidateOmittedSurface(surfaceId);
          commit(batch, receivedAt, false, true);
          revalidateSiblings(surfaceId);
          return;
        }
        const turnReconciled = reconcileBatchTurn(
          surfaceId,
          entry,
          batchTurn,
          batch.revision,
          true,
        );
        if (turnReconciled.changed) {
          maybeHydrate(
            surfaceId,
            entry,
            false,
            true,
            false,
            true,
            batchTurn,
            turnReconciled.swept,
            true,
          );
        } else if (entry.catalogKnown && hasDraftBinding(entry.components)) {
          const existingTyped = typedStates.get(surfaceId);
          if (batchTurn === undefined) {
            // Reopened watch arrived without a turn (locked or turnless transport): quarantine any
            // confirmed draft and revalidate.
            if (
              existingTyped !== undefined &&
              (existingTyped.turn !== undefined || existingTyped.quarantined !== null)
            ) {
              cancelHydration(existingTyped);
              quarantineDraft(surfaceId, existingTyped);
              revalidateSiblings(surfaceId);
            }
            hydrateTyped(
              surfaceId,
              existingTyped === undefined || existingTyped.turn === undefined,
              { fromTurnless: true },
            );
          } else if (
            existingTyped === undefined ||
            (existingTyped.turn === undefined && existingTyped.hydrating === null) ||
            existingTyped.activeHydration?.fromTurnless === true
          ) {
            hydrateTyped(
              surfaceId,
              existingTyped === undefined || existingTyped.turn === undefined,
            );
          }
        } else if (batchTurn === undefined) {
          const existingTyped = typedStates.get(surfaceId);
          if (
            existingTyped !== undefined &&
            (existingTyped.turn !== undefined ||
              existingTyped.observedBatchTurn !== undefined ||
              existingTyped.lastObservedTurn !== undefined)
          ) {
            if (existingTyped.turn !== undefined) {
              cancelHydration(existingTyped);
              quarantineDraft(surfaceId, existingTyped);
              if (entry.catalogKnown) {
                hydrateTyped(surfaceId, true, { fromTurnless: true });
              }
            } else {
              existingTyped.observedBatchTurn = undefined;
            }
            revalidateSiblings(surfaceId);
          }
        }
      }
      return;
    }
    if (entry.resyncing || batch.revision > entry.revision + 1) {
      // Immediately reconcile an authoritative turn change before buffering so A's view is hidden
      // while resync waits and stays hidden if `a2ui.state_get` fails (Critical #3).
      const gapBatchTurn = extractBatchTurn(batch);
      const gapTurnReconciled = reconcileBatchTurn(
        surfaceId,
        entry,
        gapBatchTurn,
        batch.revision,
        isWatchOpening,
      );
      if (gapBatchTurn === undefined) {
        // Turnless revision gap (e.g. locked B during a gap): immediately quarantine any confirmed
        // visible draft on this surface and revalidate siblings (including when the gap arrives on
        // a draftless panel that previously observed a turn, R908); `resynced` or `resyncFailed`
        // will then revalidate this surface independently via `a2ui.typed_get`.
        const hasDraftSurface = entry.catalogKnown && hasDraftBinding(entry.components);
        if (hasDraftSurface) {
          const existingTyped = getTypedState(surfaceId);
          cancelHydration(existingTyped);
          quarantineDraft(surfaceId, existingTyped);
          revalidateSiblings(surfaceId);
        } else {
          const existingTyped = typedStates.get(surfaceId);
          if (
            existingTyped !== undefined &&
            (existingTyped.turn !== undefined ||
              existingTyped.observedBatchTurn !== undefined ||
              existingTyped.lastObservedTurn !== undefined)
          ) {
            if (existingTyped.turn !== undefined) {
              cancelHydration(existingTyped);
              quarantineDraft(surfaceId, existingTyped);
            } else {
              existingTyped.observedBatchTurn = undefined;
            }
            revalidateSiblings(surfaceId);
          }
        }
      } else if (!gapTurnReconciled.changed) {
        const existingTyped = typedStates.get(surfaceId);
        if (
          existingTyped?.activeHydration?.fromTurnless === true &&
          entry.catalogKnown &&
          hasDraftBinding(entry.components)
        ) {
          hydrateTyped(surfaceId, existingTyped.turn === undefined);
        }
      }
      if (isWatchOpening) {
        openingBatches.add(batch);
      }
      // Behind any definitions a failed resync kept for this one.
      buffers.set(surfaceId, [...(buffers.get(surfaceId) ?? []), batch]);
      if (!entry.resyncing) {
        setEntry(surfaceId, { ...entry, resyncing: true });
        resync(surfaceId);
      }
      return;
    }
    commit(batch, receivedAt, false, isWatchOpening);
  };

  return {
    store,
    start() {
      if (stop === null && !disposed) {
        // A transport may start asynchronously and deliver late; a batch after the stop is ignored
        // here as well as there.
        let live = true;
        let inOpening = true;
        let currentOpeningId: number | null = null;
        const openingSeen = new Set<string>();
        const unsubscribe = transport.subscribe(
          (batch, meta) => {
            if (!live) {
              return;
            }
            const isOpening = meta?.opening ?? inOpening;
            if (isRecord(batch) && typeof batch.surfaceId === "string" && isOpening) {
              const oid = meta?.openingId ?? 0;
              if (currentOpeningId !== oid) {
                currentOpeningId = oid;
                openingSeen.clear();
              }
              openingSeen.add(batch.surfaceId);
            }
            receiveWithOrigin(batch, isOpening);
          },
          () => {
            if (live && !disposed) {
              inOpening = false;
              store.setState({ opened: true, subscribeFailed: false });
            }
          },
          () => {
            if (live && !disposed) {
              inOpening = false;
              store.setState({ subscribeFailed: true });
            }
          },
          (openingId) => {
            if (!live || disposed) {
              return;
            }
            const oid = openingId ?? 0;
            const seen = currentOpeningId === oid ? new Set(openingSeen) : new Set<string>();
            openingSeen.clear();
            currentOpeningId = null;
            inOpening = false;
            // Compare each completed opening against ALL retained live surfaces (including across
            // repeated empty reconnects and stop/restart cycles, R815, R820).
            const retained = new Set<string>([
              ...Object.keys(store.getState().surfaces),
              ...typedStates.keys(),
              ...drafts.keys(),
              ...buffers.keys(),
            ]);
            for (const sid of retained) {
              if (!seen.has(sid)) {
                invalidateOmittedSurface(sid);
              }
            }
          },
        );
        stop = () => {
          live = false;
          inOpening = false;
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
      const actionSurfaceGen = surfaceGens.get(surfaceId) ?? 0;
      const actionDefinitionRev = entry.definitionRev;
      const actionComponents = entry.components;
      const actionTypedState = typedStates.get(surfaceId);
      const actionTurnSessionId = actionTypedState?.turnSessionId ?? 0;
      let dispatchedObservationSeq = 0;
      const resolvedContext = isRecord(cloned) ? cloned : {};
      const snapshotDraft = drafts.get(surfaceId);
      const sentSnapshot = isContainer(snapshotDraft)
        ? collectSentDraftSnapshot(
            entry.components,
            request.sourceComponentId,
            request.event,
            resolvedContext,
            draftToTyped(snapshotDraft, effectiveSecretPaths(surfaceId, entry.components)),
          )
        : new Map<string, string>();
      const needsTurnCheck =
        sentSnapshot.size > 0 ||
        actionReferencesDraft(entry.components, request.sourceComponentId, request.event);
      const expectedTurn = actionTypedState?.turn;
      if (needsTurnCheck && (actionTypedState === undefined || expectedTurn === undefined)) {
        // C2: never dispatch a draft-bearing action without a confirmed turn.
        return false;
      }
      const sentFieldVersions = new Map<string, number>();
      if (expectedTurn !== undefined && actionTypedState !== undefined) {
        for (const path of sentSnapshot.keys()) {
          sentFieldVersions.set(
            path,
            fieldEditVersionAt(actionTypedState.fieldEditVersions, path, expectedTurn),
          );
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
        if (disposed || sentSnapshot.size === 0 || expectedTurn === undefined) {
          return;
        }
        // H7: ignore delayed action acknowledgements from an earlier surface instance (deleted,
        // forgotten, recreated, or restored).
        if (actionTypedState !== undefined && typedStates.get(surfaceId) !== actionTypedState) {
          return;
        }
        const latest = store.getState().surfaces[surfaceId];
        if (latest === undefined) {
          return;
        }
        const state = getTypedState(surfaceId);
        const matchesActive =
          state.turn === expectedTurn && state.turnSessionId === actionTurnSessionId;
        if (matchesActive) {
          if (needsTurnCheck && dispatchedObservationSeq > 0) {
            state.lastConfirmedObservationSeq = Math.max(
              state.lastConfirmedObservationSeq,
              dispatchedObservationSeq,
            );
          }
          const currentFlat = draftToTyped(
            drafts.get(surfaceId),
            effectiveSecretPaths(surfaceId, latest.components),
          );
          const nextVersion = state.version + 1;
          let retiredAny = false;
          for (const [path, serialized] of sentSnapshot) {
            const capturedVer = sentFieldVersions.get(path) ?? 0;
            const currentVer = fieldEditVersionAt(state.fieldEditVersions, path, expectedTurn);
            if (
              currentVer === capturedVer &&
              Object.getOwnPropertyDescriptor(currentFlat, path) !== undefined &&
              JSON.stringify(currentFlat[path]) === serialized
            ) {
              state.sentValues.set(path, {
                serialized,
                originTurn: expectedTurn,
                editVersion: nextVersion,
              });
              const knownLocalValues = new Set<string>(state.dispatchedValues.get(path));
              knownLocalValues.add(serialized);
              const preSendBaseline = state.lastKnownDiskFlat.get(path);
              if (preSendBaseline !== undefined) {
                knownLocalValues.add(preSendBaseline);
              }
              state.pendingRetirements.set(path, {
                sentSerialized: serialized,
                preSendBaseline,
                knownLocalValues,
                originTurn: expectedTurn,
                retiredVersion: nextVersion,
              });
              state.localIntents.delete(path);
              retiredAny = true;
            }
          }
          if (retiredAny && (state.mayBePersisted || state.dirty || state.writing !== null)) {
            state.version = nextVersion;
            becomesDirty(state);
            void sendTyped(surfaceId);
          }
          return;
        }
        // If the originating turn was quarantined while the accepted action reply was in flight,
        // apply matching retirements to the quarantined turn while preserving newer scoped edits
        // (and ignoring unscoped locked-period edits, R813).
        if (
          state.quarantined !== null &&
          state.quarantined.originTurn === expectedTurn &&
          state.quarantined.turnSessionId === actionTurnSessionId
        ) {
          const q = state.quarantined;
          const secretSegments = parseSecretSegments(
            effectiveSecretPaths(surfaceId, latest.components),
          );
          const nextVersion = state.version + 1;
          let retiredAny = false;
          for (const [path, serialized] of sentSnapshot) {
            const segs = parsePointer(path);
            if (segs !== null && isSecretPointer(segs, secretSegments)) {
              continue;
            }
            const capturedVer = sentFieldVersions.get(path) ?? 0;
            const currentVer = Math.max(
              fieldEditVersionAt(state.fieldEditVersions, path, expectedTurn),
              fieldEditVersionAt(q.fieldEditVersions, path, expectedTurn),
            );
            if (currentVer !== capturedVer) {
              continue;
            }
            const liveIntent = state.localIntents.get(path);
            if (
              liveIntent !== undefined &&
              liveIntent.originTurn === expectedTurn &&
              liveIntent.value !== EMPTY_DRAFT_LEAF &&
              JSON.stringify(liveIntent.value) !== serialized
            ) {
              continue;
            }
            const qIntent = q.localIntents.get(path);
            let matchesValue = false;
            if (qIntent !== undefined) {
              if (qIntent.value === EMPTY_DRAFT_LEAF) {
                matchesValue = true;
              } else if (JSON.stringify(qIntent.value) === serialized) {
                matchesValue = true;
              } else {
                continue;
              }
            } else if (
              q.lastKnownDiskFlat.get(path) === serialized ||
              q.dispatchedValues.get(path)?.has(serialized) === true
            ) {
              matchesValue = true;
            }
            if (!matchesValue) {
              continue;
            }
            q.sentValues.set(path, {
              serialized,
              originTurn: expectedTurn,
              editVersion: nextVersion,
            });
            const knownLocalValues = new Set<string>(q.dispatchedValues.get(path));
            knownLocalValues.add(serialized);
            const preSendBaseline = q.lastKnownDiskFlat.get(path);
            if (preSendBaseline !== undefined) {
              knownLocalValues.add(preSendBaseline);
            }
            q.pendingRetirements.set(path, {
              sentSerialized: serialized,
              preSendBaseline,
              knownLocalValues,
              originTurn: expectedTurn,
              retiredVersion: nextVersion,
            });
            if (qIntent !== undefined && qIntent.value !== EMPTY_DRAFT_LEAF) {
              q.localIntents.delete(path);
            }
            if (
              liveIntent !== undefined &&
              liveIntent.originTurn === expectedTurn &&
              liveIntent.value !== EMPTY_DRAFT_LEAF
            ) {
              state.localIntents.delete(path);
            }
            retiredAny = true;
          }
          if (retiredAny) {
            state.version = nextVersion;
            if (q.mayBePersisted || q.dirty || state.writing !== null) {
              q.dirty = true;
            }
          }
        }
      };
      const failed = (error: unknown) => {
        release();
        if (disposed) {
          return;
        }
        if (isOwnerChangedError(error)) {
          // Rust atomically rejected the action because the owner or document changed before
          // commit. Retire the stale draft and hydrate the new owner's view — including when a
          // same-turn `invalidateAccount()` or lock/unlock bumped `surfaceGen` while preserving
          // the active `(turn, turnSessionId)` session (R1006).
          const currentGen = surfaceGens.get(surfaceId) ?? 0;
          const sameGen = currentGen === actionSurfaceGen;
          const sameSession =
            expectedTurn !== undefined &&
            actionTypedState !== undefined &&
            actionTypedState.turn === expectedTurn &&
            actionTypedState.turnSessionId === actionTurnSessionId;
          if (
            actionTypedState !== undefined &&
            typedStates.get(surfaceId) === actionTypedState &&
            (sameGen || sameSession)
          ) {
            if (actionTypedState.dirty) {
              recordDiscardedDirtyVersion(
                surfaceId,
                actionTypedState,
                currentGen,
                actionTurnSessionId,
                actionTypedState.version,
              );
            }
            drafts.delete(surfaceId);
            notifyDraftHydrated(surfaceId, emptyDraftFor(surfaceId));
            cancelHydration(actionTypedState);
            actionTypedState.turn = undefined;
            actionTypedState.observedBatchTurn = undefined;
            actionTypedState.dirty = false;
            actionTypedState.mayBePersisted = false;
            actionTypedState.localIntents.clear();
            actionTypedState.sentValues.clear();
            actionTypedState.pendingRetirements.clear();
            actionTypedState.lastKnownDiskFlat.clear();
            actionTypedState.dispatchedValues.clear();
            actionTypedState.fieldEditVersions.clear();
            actionTypedState.quarantined = null;
            actionTypedState.staleClearedSnapshot.clear();
            if (actionTypedState.timer !== null) {
              clearTimeout(actionTypedState.timer);
              actionTypedState.timer = null;
            }
            actionTypedState.turnSessionId += 1;
            bumpSurfaceGen(surfaceId);
            revalidateSiblings(surfaceId);
            const latest = store.getState().surfaces[surfaceId];
            if (latest?.catalogKnown && hasDraftBinding(latest.components)) {
              hydrateTyped(surfaceId, true, { sweepId: currentSweepId });
            }
          }
          return;
        }
        if (isUnavailableError(error)) {
          if (
            needsTurnCheck &&
            actionTypedState !== undefined &&
            typedStates.get(surfaceId) === actionTypedState
          ) {
            const sameGen = (surfaceGens.get(surfaceId) ?? 0) === actionSurfaceGen;
            const sameSession =
              expectedTurn !== undefined &&
              actionTypedState.turn === expectedTurn &&
              actionTypedState.turnSessionId === actionTurnSessionId;
            onActionUnavailable(surfaceId, actionTypedState, {
              sentAt: dispatchedObservationSeq,
              sameGen,
              sameSession,
            });
          }
          if (isLockedError(error)) {
            return;
          }
        }
        const message = error instanceof Error ? error.message : String(error);
        recordError(surfaceId, "ACTION_FAILED", `a2ui.action_emit failed: ${message}`);
      };
      const dispatchAction = (): boolean => {
        if (actionTypedState !== undefined) {
          dispatchedObservationSeq = ++actionTypedState.nextObservationSeq;
        }
        let call: Promise<unknown>;
        try {
          call = transport.call("a2ui.action_emit", {
            surface_id: surfaceId,
            action_id: actionId,
            source_component_id: request.sourceComponentId,
            event: request.event,
            context: resolvedContext,
            ...(needsTurnCheck && expectedTurn !== undefined ? { turn: expectedTurn } : {}),
          });
        } catch (error) {
          failed(error);
          return false;
        }
        call.then(succeeded, failed);
        return true;
      };
      if (!needsTurnCheck) {
        return dispatchAction();
      }
      if (actionTypedState === undefined || expectedTurn === undefined) {
        release();
        return false;
      }
      // Stamp the preflight request AT DISPATCH TIME so an earlier save reply cannot mask a later
      // lock rejection (R914).
      const preflightSeq = ++actionTypedState.nextObservationSeq;
      let verifyCall: Promise<{
        surface_id: string;
        typed: Record<string, unknown>;
        turn: number;
      }>;
      try {
        verifyCall = transport.call("a2ui.typed_get", { surface_id: surfaceId });
      } catch (error) {
        failed(error);
        return false;
      }
      verifyCall.then(
        (answer) => {
          if (disposed || typedStates.get(surfaceId) !== actionTypedState) {
            release();
            return;
          }
          const latest = store.getState().surfaces[surfaceId];
          if (latest === undefined) {
            release();
            return;
          }
          const sameGen = (surfaceGens.get(surfaceId) ?? 0) === actionSurfaceGen;
          if (!sameGen) {
            // If this preflight is still newer than any confirmed observation — or belongs to the
            // same active `(turn, turnSessionId)` session after a same-turn revalidation bumped
            // `surfaceGen` (R1004) — and reports a different turn from the panel's current
            // confirmed turn, quarantine and revalidate.
            const sameSession =
              actionTypedState.turn === expectedTurn &&
              actionTypedState.turnSessionId === actionTurnSessionId;
            if (
              actionTypedState.turn !== undefined &&
              answer.turn !== actionTypedState.turn &&
              (preflightSeq >= actionTypedState.lastConfirmedObservationSeq || sameSession)
            ) {
              release();
              actionTypedState.lastConfirmedObservationSeq = Math.max(
                actionTypedState.lastConfirmedObservationSeq,
                preflightSeq,
              );
              actionTypedState.lastObservedTurn = answer.turn;
              cancelHydration(actionTypedState);
              quarantineDraft(surfaceId, actionTypedState);
              revalidateSiblings(surfaceId);
              if (latest.catalogKnown && hasDraftBinding(latest.components)) {
                hydrateTyped(surfaceId, true, { sweptBatchTurn: answer.turn });
              }
              return;
            }
            release();
            return;
          }
          actionTypedState.lastConfirmedObservationSeq = Math.max(
            actionTypedState.lastConfirmedObservationSeq,
            preflightSeq,
          );
          const definitionChanged =
            latest.definitionRev !== actionDefinitionRev || latest.components !== actionComponents;
          if (answer.turn !== expectedTurn) {
            // C2 / R915: authoritative owner or panel document changed before submit. Always block
            // dispatch, release the action lock, invalidate the stale draft, and revalidate under
            // the current definition even when a redraw also changed the surface definition.
            release();
            actionTypedState.lastObservedTurn = answer.turn;
            if (
              actionTypedState.dirty ||
              actionTypedState.localIntents.size > 0 ||
              actionTypedState.pendingRetirements.size > 0
            ) {
              recordDiscardedDirtyVersion(
                surfaceId,
                actionTypedState,
                actionSurfaceGen,
                actionTurnSessionId,
                actionTypedState.version,
              );
            }
            actionTypedState.turnSessionId += 1;
            bumpSurfaceGen(surfaceId);
            cancelHydration(actionTypedState);
            if (actionTypedState.timer !== null) {
              clearTimeout(actionTypedState.timer);
              actionTypedState.timer = null;
            }
            actionTypedState.hydrationFailed = false;
            actionTypedState.dirty = false;
            actionTypedState.localIntents.clear();
            actionTypedState.sentValues.clear();
            actionTypedState.pendingRetirements.clear();
            actionTypedState.lastKnownDiskFlat.clear();
            actionTypedState.dispatchedValues.clear();
            actionTypedState.fieldEditVersions.clear();
            actionTypedState.quarantined = null;
            actionTypedState.staleClearedSnapshot.clear();
            if (definitionChanged) {
              actionTypedState.turn = undefined;
              actionTypedState.observedBatchTurn = answer.turn;
              actionTypedState.mayBePersisted = false;
              drafts.delete(surfaceId);
              notifyDraftHydrated(surfaceId, emptyDraftFor(surfaceId));
              revalidateSiblings(surfaceId);
              if (latest.catalogKnown && hasDraftBinding(latest.components)) {
                hydrateTyped(surfaceId, true, { sweptBatchTurn: answer.turn });
              }
              return;
            }
            actionTypedState.turn = answer.turn;
            actionTypedState.observedBatchTurn = answer.turn;
            revalidateSiblings(surfaceId);
            const secretPaths = effectiveSecretPaths(surfaceId, latest.components);
            const mixedContainers = mixedDraftContainersOf(latest.components);
            const containerKinds = draftContainerKindsOf(latest.components);
            const hydratedDraft = isRecord(answer.typed)
              ? typedToDraft(answer.typed, secretPaths, mixedContainers, containerKinds)
              : undefined;
            const hydratedFlat =
              hydratedDraft !== undefined ? draftToTyped(hydratedDraft, secretPaths) : {};
            for (const [ptr, val] of Object.entries(hydratedFlat)) {
              actionTypedState.lastKnownDiskFlat.set(ptr, JSON.stringify(val));
            }
            actionTypedState.mayBePersisted = Object.keys(hydratedFlat).length > 0;
            if (hydratedDraft !== undefined) {
              drafts.set(surfaceId, hydratedDraft);
              notifyDraftHydrated(surfaceId, hydratedDraft);
            } else {
              drafts.delete(surfaceId);
              notifyDraftHydrated(surfaceId, emptyDraftFor(surfaceId));
            }
            return;
          }
          actionTypedState.lastObservedTurn = answer.turn;
          if (definitionChanged) {
            // Cancel pending send if definition or bindings changed during preflight.
            release();
            return;
          }
          dispatchAction();
        },
        (error: unknown) => {
          release();
          if (disposed) {
            return;
          }
          // Ignore stale lock/unavailable rejections ONLY when demonstrably newer confirmed
          // evidence arrived AFTER this preflight was dispatched (R807, R914). When ordering is
          // ambiguous or `surfaceGen` bumped on the same active session (R1001, R1005), revalidate
          // with a fresh non-replacing read so a real lock cannot leave A's draft visible.
          if (isUnavailableError(error) && typedStates.get(surfaceId) === actionTypedState) {
            const sameGen = (surfaceGens.get(surfaceId) ?? 0) === actionSurfaceGen;
            const sameSession =
              actionTypedState.turn === expectedTurn &&
              actionTypedState.turnSessionId === actionTurnSessionId;
            onActionUnavailable(surfaceId, actionTypedState, {
              sentAt: preflightSeq,
              sameGen,
              sameSession,
            });
          }
          if (!isLockedError(error) && !isUnknownSurfaceError(error)) {
            recordError(surfaceId, "ACTION_FAILED", "a2ui.typed_get failed before action");
          }
        },
      );
      return true;
    },
    rememberDraft(surfaceId, value, sourceDraftGen) {
      const entry = store.getState().surfaces[surfaceId];
      if (disposed || entry === undefined) {
        return;
      }
      const currentDraftGen = draftGens.get(surfaceId) ?? 0;
      if (sourceDraftGen !== undefined && sourceDraftGen < currentDraftGen) {
        return;
      }
      const skipStaleEchoCheck = sourceDraftGen !== undefined && sourceDraftGen === currentDraftGen;
      const prevDraft = drafts.get(surfaceId);
      const cloned = jsonClone(value);
      drafts.set(surfaceId, cloned);
      const state = getTypedState(surfaceId);
      const secretPaths = effectiveSecretPaths(surfaceId, entry.components);
      const mixedContainers = mixedDraftContainersOf(entry.components);
      state.version += 1;
      const originTurn: number | null =
        state.turn !== undefined
          ? state.turn
          : state.observedBatchTurn !== undefined
            ? state.observedBatchTurn
            : null;
      const changed = recordLocalIntents(
        state,
        prevDraft,
        cloned,
        state.version,
        originTurn,
        mixedContainers,
        skipStaleEchoCheck,
      );
      // Re-enable persistence for any previously sent field once the person edits or clears it,
      // and supersede any pending retirement when a newer non-empty edit replaces it (including
      // clear + equal retype, R803).
      if (state.sentValues.size > 0 || state.pendingRetirements.size > 0) {
        const currentFlat = draftToTyped(cloned, secretPaths);
        for (const [path, marker] of [...state.sentValues]) {
          const nowVal = currentFlat[path];
          const touched =
            [...changed.edited].some((ptr) => pointersOverlap(path, ptr)) ||
            [...changed.cleared].some((ptr) => pointersOverlap(path, ptr));
          const supersededByVersion =
            originTurn !== null &&
            (marker.originTurn !== originTurn ||
              fieldEditVersionAt(state.fieldEditVersions, path, originTurn) > marker.editVersion);
          if (
            touched ||
            supersededByVersion ||
            nowVal === undefined ||
            JSON.stringify(nowVal) !== marker.serialized
          ) {
            state.sentValues.delete(path);
          }
        }
        for (const [path, ret] of [...state.pendingRetirements]) {
          const nowVal = currentFlat[path];
          const reeditedNonEmpty = [...changed.edited].some((ptr) => pointersOverlap(path, ptr));
          const wrongTurn = originTurn !== null && ret.originTurn !== originTurn;
          if (
            wrongTurn ||
            reeditedNonEmpty ||
            (nowVal !== undefined &&
              (JSON.stringify(nowVal) !== ret.sentSerialized || !state.sentValues.has(path)))
          ) {
            state.pendingRetirements.delete(path);
          }
        }
      }
      const typed = draftToTyped(cloned, secretPaths, state.sentValues);
      const isNonEmpty = Object.keys(typed).length > 0;
      if (state.timer !== null) {
        clearTimeout(state.timer);
        state.timer = null;
      }
      if (
        !isNonEmpty &&
        !state.mayBePersisted &&
        state.writing === null &&
        state.hydrating === null &&
        state.pendingRetirements.size === 0
      ) {
        state.dirty = false;
        return;
      }
      // Also where it was dirty already: whoever flushes has not heard of these words.
      state.dirty = true;
      options.onTypedBegan?.();
      state.timer = setTimeout(() => {
        state.timer = null;
        void sendTyped(surfaceId);
      }, A2UI_TYPED_DEBOUNCE_MS);
    },
    draftGeneration(surfaceId) {
      return draftGens.get(surfaceId) ?? 0;
    },
    draft(surfaceId) {
      return jsonClone(drafts.get(surfaceId));
    },
    hasPendingTyped,
    typedOwnerUnknown: () => ownerUnknown,
    invalidateAccount() {
      revalidateSiblings(null);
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
        cancelHydration(state);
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
