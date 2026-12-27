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
  /** Whether `surfaceId` has unsent or in-flight typed persistence waiting to be confirmed. */
  hasPendingTyped(surfaceId: string): boolean;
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
 * numeric pointer segments and promoting arrays to plain objects whenever a non-index sibling key
 * appears at the same level so mixed numeric and named keys never drop siblings (H5).
 */
function setDraftAt(root: unknown, segments: readonly string[], value: unknown): unknown {
  if (segments.length === 0) {
    return value;
  }
  const [head, ...rest] = segments as [string, ...string[]];
  const index = parseArrayIndex(head);
  if (Array.isArray(root)) {
    if (index !== null && index <= MAX_DRAFT_ARRAY_INDEX) {
      const copy = [...root];
      while (copy.length < index) {
        copy.push(null);
      }
      copy[index] = setDraftAt(copy[index], rest, value);
      return copy;
    }
    const promoted: Record<string, unknown> = {};
    for (let i = 0; i < root.length; i += 1) {
      if (i in root && root[i] !== undefined && root[i] !== null) {
        promoted[String(i)] = root[i];
      }
    }
    promoted[head] = setDraftAt(undefined, rest, value);
    return promoted;
  }
  if (root === undefined || root === null) {
    if (index !== null && index <= MAX_DRAFT_ARRAY_INDEX) {
      const copy: unknown[] = [];
      while (copy.length < index) {
        copy.push(null);
      }
      copy[index] = setDraftAt(undefined, rest, value);
      return copy;
    }
    return { [head]: setDraftAt(undefined, rest, value) };
  }
  if (!isRecord(root)) {
    throw new PointerWriteError(`'${head}' is under a primitive draft value.`);
  }
  const copy: Record<string, unknown> = { ...root };
  const existing =
    Object.getOwnPropertyDescriptor(copy, head) !== undefined ? copy[head] : undefined;
  copy[head] = setDraftAt(existing, rest, value);
  return copy;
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
function flattenRawDraft(draft: unknown): Map<string, unknown> {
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
        if (prefix.length >= 2) {
          out.set(formatPointer(prefix), EMPTY_DRAFT_LEAF);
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

/**
 * Flatten a `/draft` subtree (object or array) into a canonical `/draft/...` leaf pointer map for
 * `a2ui.typed_keep`, stripping secret-marked paths (including root `/draft` and nested array
 * descendants) and omitting cleared/empty fields (`""`, `null`, `undefined`, empty arrays, empty
 * objects) so clearing all fields produces `{}` (H5, H8).
 */
export function draftToTyped(
  draft: unknown,
  secretPaths: ReadonlySet<string>,
  sentValues?: ReadonlyMap<string, string>,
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
        if (sentValues !== undefined && sentValues.get(pointer) === JSON.stringify(cloned)) {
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
        if (sentValues !== undefined && sentValues.get(pointer) === JSON.stringify(cloned)) {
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
      draft = setDraftAt(draft, segments.slice(1), value);
      any = true;
    } catch {
      // Ignore malformed conflicting paths without logging typed content.
    }
  }
  if (!any) {
    return undefined;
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
  const bumpSurfaceGen = (surfaceId: string): number => {
    const next = (surfaceGens.get(surfaceId) ?? 0) + 1;
    surfaceGens.set(surfaceId, next);
    return next;
  };
  interface HydrationTracker {
    gen: number;
    replaceExisting: boolean;
    priorTurn: number | undefined;
    hadPreExistingDraft: boolean;
    hadActiveHydrationAtStart: boolean;
    hadPendingLocal: boolean;
    /** Pending local edits carried from before an ordinary full redraw (preserved only if `turn` is unchanged). */
    preRedrawEdited: Map<string, unknown>;
    /** Pending local clears carried from before an ordinary full redraw (preserved only if `turn` is unchanged). */
    preRedrawCleared: Set<string>;
    /** Local leaf edits made while this hydration was in flight (raw values, including in-memory secrets). */
    edited: Map<string, unknown>;
    /** Local leaf pointers explicitly cleared while this hydration was in flight (tombstones). */
    cleared: Set<string>;
  }
  interface TypedState {
    version: number;
    hydrationGen: number;
    turn: number | undefined;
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
    activeHydration: HydrationTracker | null;
    writing: Promise<boolean> | null;
    /** `/draft/...` pointers whose current value was already sent by an action. */
    sentValues: Map<string, string>;
    /** Last confirmed disk flat map from `typed_get` / `typed_keep` for redraw diff preservation (H6). */
    lastDiskFlat: Record<string, unknown>;
    /**
     * Explicit user clears mapped to the `state.version` at which they occurred, kept across
     * uncertain writes and full redraws until confirmed by `typed_keep` or superseded by a turn
     * change (H4).
     */
    pendingClears: Map<string, number>;
    /**
     * Pointers sent in an in-flight or reply-lost `typed_keep` that may already be persisted on
     * disk even though `lastDiskFlat` has not been updated with an acknowledgement yet (H4).
     */
    uncertainDiskKeys: Set<string>;
    /** Secret paths ever declared on this surface instance; sticky across definition updates (H8). */
    everSecretPaths: Set<string>;
  }
  const typedStates = new Map<string, TypedState>();
  let stop: (() => void) | null = null;
  let disposed = false;

  const getTypedState = (surfaceId: string): TypedState => {
    let state = typedStates.get(surfaceId);
    if (state === undefined) {
      state = {
        version: 0,
        hydrationGen: 0,
        turn: undefined,
        dirty: false,
        mayBePersisted: false,
        hydratedOnce: false,
        timer: null,
        hydrating: null,
        activeHydration: null,
        writing: null,
        sentValues: new Map(),
        lastDiskFlat: {},
        pendingClears: new Map(),
        uncertainDiskKeys: new Set(),
        everSecretPaths: new Set(),
      };
      typedStates.set(surfaceId, state);
    }
    return state;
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

  const clearTypedState = (surfaceId: string) => {
    const state = typedStates.get(surfaceId);
    if (state !== undefined) {
      state.hydrationGen += 1;
      state.activeHydration = null;
      if (state.timer !== null) {
        clearTimeout(state.timer);
        state.timer = null;
      }
    }
    typedStates.delete(surfaceId);
    bumpSurfaceGen(surfaceId);
  };

  const notifyDraftHydrated = (surfaceId: string, draft: unknown) => {
    for (const listener of [...(draftHydrationListeners.get(surfaceId) ?? [])]) {
      try {
        listener(jsonClone(draft));
      } catch {
        // AD-18 / M3: never forward listener exception messages or stacks that may quote draft text.
        report("a2ui.listener_failed", new Error("a2ui: draft hydration listener failed"));
      }
    }
  };

  const recordHydrationLocalDiff = (
    tracker: HydrationTracker,
    prevDraft: unknown,
    nextDraft: unknown,
  ) => {
    const prevMap = flattenRawDraft(prevDraft);
    const nextMap = flattenRawDraft(nextDraft);
    for (const [ptr, nextVal] of nextMap) {
      if (nextVal === EMPTY_DRAFT_LEAF) {
        if (!prevMap.has(ptr) || prevMap.get(ptr) !== EMPTY_DRAFT_LEAF) {
          tracker.cleared.add(ptr);
          tracker.edited.delete(ptr);
        }
      } else {
        const prevVal = prevMap.get(ptr);
        if (
          prevVal === undefined ||
          prevVal === EMPTY_DRAFT_LEAF ||
          JSON.stringify(prevVal) !== JSON.stringify(nextVal)
        ) {
          tracker.edited.set(ptr, nextVal);
          tracker.cleared.delete(ptr);
        }
      }
    }
    for (const [ptr, prevVal] of prevMap) {
      if (!nextMap.has(ptr) && prevVal !== EMPTY_DRAFT_LEAF) {
        tracker.cleared.add(ptr);
        tracker.edited.delete(ptr);
      }
    }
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

  const scrubSecretsFromRecord = (
    record: Record<string, unknown>,
    secretSegments: readonly (readonly string[])[],
  ): Record<string, unknown> => {
    if (secretSegments.length === 0) {
      return record;
    }
    const next: Record<string, unknown> = {};
    for (const [ptr, val] of Object.entries(record)) {
      const segs = parsePointer(ptr);
      if (segs === null || segs.length < 2 || segs[0] !== "draft") {
        continue;
      }
      if (isSecretPointer(segs, secretSegments)) {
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
      if (!emptied) {
        next[ptr] = nextVal;
      }
    }
    return next;
  };

  const recordPendingClears = (
    state: TypedState,
    prevDraft: unknown,
    nextDraft: unknown,
    version: number,
  ) => {
    const prevMap = flattenRawDraft(prevDraft);
    const nextMap = flattenRawDraft(nextDraft);
    for (const [ptr, nextVal] of nextMap) {
      if (nextVal === EMPTY_DRAFT_LEAF) {
        if (!prevMap.has(ptr) || prevMap.get(ptr) !== EMPTY_DRAFT_LEAF) {
          state.pendingClears.set(ptr, version);
        }
      } else {
        const nextSegs = parsePointer(ptr);
        if (nextSegs !== null) {
          for (const clearedPtr of [...state.pendingClears.keys()]) {
            const clearedSegs = parsePointer(clearedPtr);
            if (
              clearedSegs !== null &&
              (pointerCovers(clearedSegs, nextSegs) || pointerCovers(nextSegs, clearedSegs))
            ) {
              state.pendingClears.delete(clearedPtr);
            }
          }
        }
      }
    }
    for (const [ptr, prevVal] of prevMap) {
      if (!nextMap.has(ptr) && prevVal !== EMPTY_DRAFT_LEAF) {
        state.pendingClears.set(ptr, version);
      }
    }
  };

  const capturePreRedrawPending = (
    state: TypedState,
    currentDraft: unknown,
  ): { edited: Map<string, unknown>; cleared: Set<string> } => {
    const edited = new Map<string, unknown>();
    const cleared = new Set<string>();
    const curMap = flattenRawDraft(currentDraft);
    for (const [ptr, curVal] of curMap) {
      if (curVal === EMPTY_DRAFT_LEAF) {
        if (
          Object.getOwnPropertyDescriptor(state.lastDiskFlat, ptr) !== undefined ||
          state.uncertainDiskKeys.has(ptr) ||
          state.pendingClears.has(ptr)
        ) {
          cleared.add(ptr);
        }
      } else {
        const diskVal =
          Object.getOwnPropertyDescriptor(state.lastDiskFlat, ptr) !== undefined
            ? state.lastDiskFlat[ptr]
            : undefined;
        if (diskVal === undefined || JSON.stringify(diskVal) !== JSON.stringify(curVal)) {
          edited.set(ptr, curVal);
        }
      }
    }
    for (const ptr of Object.keys(state.lastDiskFlat)) {
      if (!curMap.has(ptr)) {
        cleared.add(ptr);
      }
    }
    for (const ptr of state.uncertainDiskKeys) {
      if (!curMap.has(ptr)) {
        cleared.add(ptr);
      }
    }
    for (const ptr of state.pendingClears.keys()) {
      const curVal = curMap.get(ptr);
      if (curVal === undefined || curVal === EMPTY_DRAFT_LEAF) {
        cleared.add(ptr);
      }
    }
    return { edited, cleared };
  };

  const hydrateTyped = (surfaceId: string, replaceExisting: boolean) => {
    const state = getTypedState(surfaceId);
    const effectiveReplace = replaceExisting || state.activeHydration?.replaceExisting === true;
    const priorTurn = state.turn;
    const hadActiveHydrationAtStart = state.activeHydration !== null;
    const hadPreExistingDraft =
      drafts.has(surfaceId) || state.dirty || state.pendingClears.size > 0;
    const hadPendingLocal = state.dirty || state.writing !== null || state.pendingClears.size > 0;
    if ((effectiveReplace || priorTurn === undefined) && state.timer !== null) {
      clearTimeout(state.timer);
      state.timer = null;
    }
    if (effectiveReplace && !hadPendingLocal) {
      state.dirty = false;
    }
    // C1 / H6: ONLY carry pre-redraw local edits/clears when `priorTurn !== undefined` (we held
    // a confirmed turn for them). Unscoped edits from a locked or unfinished initial read are
    // never carried across a redraw onto a newly returned turn.
    const preRedraw =
      effectiveReplace && priorTurn !== undefined && hadPendingLocal
        ? capturePreRedrawPending(state, drafts.get(surfaceId))
        : { edited: new Map<string, unknown>(), cleared: new Set<string>() };
    state.hydratedOnce = true;
    state.hydrationGen += 1;
    const gen = state.hydrationGen;
    const tracker: HydrationTracker = {
      gen,
      replaceExisting: effectiveReplace,
      priorTurn,
      hadPreExistingDraft,
      hadActiveHydrationAtStart,
      hadPendingLocal,
      preRedrawEdited: preRedraw.edited,
      preRedrawCleared: preRedraw.cleared,
      edited: new Map(),
      cleared: new Set(),
    };
    state.activeHydration = tracker;
    let call: Promise<{ surface_id: string; typed: Record<string, unknown>; turn: number }>;
    try {
      call = transport.call("a2ui.typed_get", { surface_id: surfaceId });
    } catch {
      if (state.activeHydration === tracker) {
        state.activeHydration = null;
      }
      return;
    }
    const run = call
      .then(
        (answer) => {
          if (disposed || store.getState().surfaces[surfaceId] === undefined) {
            return;
          }
          if (typedStates.get(surfaceId) !== state || state.hydrationGen !== gen) {
            return;
          }
          const sameConfirmedTurn =
            tracker.priorTurn !== undefined && answer.turn === tracker.priorTurn;
          const turnChanged = tracker.priorTurn !== undefined && answer.turn !== tracker.priorTurn;
          const discardedUnscoped =
            tracker.priorTurn === undefined &&
            tracker.hadPreExistingDraft &&
            (tracker.replaceExisting || !tracker.hadActiveHydrationAtStart);
          const ownerOrDocChanged = turnChanged || discardedUnscoped;

          // Incremental definition update (`!replaceExisting`) for the exact same confirmed
          // `(owner, document)` turn: owner did not switch and this turn is already hydrated, so
          // leave current in-memory draft (pending edits, sent fields, in-memory secrets) intact.
          if (sameConfirmedTurn && !tracker.replaceExisting) {
            return;
          }

          if (ownerOrDocChanged) {
            bumpSurfaceGen(surfaceId);
            if (state.timer !== null) {
              clearTimeout(state.timer);
              state.timer = null;
            }
            state.sentValues.clear();
            state.pendingClears.clear();
            state.uncertainDiskKeys.clear();
          }
          state.turn = answer.turn;
          const entry = store.getState().surfaces[surfaceId];
          if (entry === undefined) {
            return;
          }
          const secretPaths = effectiveSecretPaths(surfaceId, entry.components);
          const secretSegments = parseSecretSegments(secretPaths);
          const hydratedDraft = isRecord(answer.typed)
            ? typedToDraft(answer.typed, secretPaths)
            : undefined;
          const hydratedFlat =
            hydratedDraft !== undefined ? draftToTyped(hydratedDraft, secretPaths) : {};
          state.lastDiskFlat = hydratedFlat;
          if (state.writing === null || ownerOrDocChanged) {
            state.mayBePersisted = Object.keys(hydratedFlat).length > 0;
          }

          // Combine local edits/clears:
          // - Carry pre-redraw pending edits/clears ONLY on an ordinary redraw of the exact same
          //   confirmed turn (`sameConfirmedTurn && tracker.hadPendingLocal`) (C1, H6).
          // - Include fresh edits/clears recorded AFTER this hydration started.
          const combinedEdited = new Map<string, unknown>();
          const combinedCleared = new Set<string>();
          if (sameConfirmedTurn && tracker.hadPendingLocal) {
            for (const [ptr, val] of tracker.preRedrawEdited) {
              combinedEdited.set(ptr, val);
            }
            for (const ptr of tracker.preRedrawCleared) {
              combinedCleared.add(ptr);
            }
          }
          for (const [ptr, val] of tracker.edited) {
            combinedEdited.set(ptr, val);
            combinedCleared.delete(ptr);
          }
          for (const ptr of tracker.cleared) {
            combinedCleared.add(ptr);
            combinedEdited.delete(ptr);
          }
          // H7: always filter combinedEdited against the current effective secret paths so a
          // delayed hydration can never reintroduce a field reclassified as secret.
          scrubSecretsFromMap(combinedEdited, secretSegments);

          const rebuildFromHydrated = tracker.replaceExisting || ownerOrDocChanged;
          const hasLocalChanges = combinedEdited.size > 0 || combinedCleared.size > 0;
          if (!hasLocalChanges) {
            state.sentValues.clear();
            if (ownerOrDocChanged || tracker.replaceExisting) {
              state.dirty = false;
            }
            if (hydratedDraft !== undefined) {
              drafts.set(surfaceId, hydratedDraft);
              notifyDraftHydrated(surfaceId, hydratedDraft);
            } else if (rebuildFromHydrated && drafts.has(surfaceId)) {
              drafts.delete(surfaceId);
              notifyDraftHydrated(surfaceId, {});
            }
            return;
          }

          // Merge untouched hydrated sibling fields with local edits and explicit local clears:
          // local edits win, explicit local clears stay cleared, and untouched hydrated fields
          // (including array siblings) are preserved and pushed to the live processor (H5, H6).
          const editedSegments: string[][] = [];
          for (const ptr of combinedEdited.keys()) {
            const segs = parsePointer(ptr);
            if (segs !== null && segs.length >= 2 && segs[0] === "draft") {
              editedSegments.push(segs);
            }
          }
          const clearedSegments: string[][] = [];
          for (const ptr of combinedCleared) {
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
              merged = setDraftAt(merged, hSegs.slice(1), jsonClone(val));
              addedUntouched = true;
            } catch {
              // Ignore conflicting paths without logging typed content.
            }
          }

          if (rebuildFromHydrated) {
            for (const [ptr, val] of combinedEdited) {
              const eSegs = parsePointer(ptr);
              if (eSegs !== null && eSegs.length >= 2 && eSegs[0] === "draft") {
                try {
                  merged = setDraftAt(merged, eSegs.slice(1), jsonClone(val));
                } catch {
                  // Ignore conflicting paths without logging typed content.
                }
              }
            }
          }

          const finalDraft = isContainer(merged) ? merged : {};
          if (addedUntouched || rebuildFromHydrated) {
            drafts.set(surfaceId, finalDraft);
            notifyDraftHydrated(surfaceId, finalDraft);
          }

          const mergedTyped = draftToTyped(finalDraft, secretPaths, state.sentValues);
          if (canonicalTypedString(mergedTyped) !== canonicalTypedString(hydratedFlat)) {
            state.dirty = true;
            if (state.timer === null && state.writing === null) {
              state.timer = setTimeout(() => {
                state.timer = null;
                void sendTyped(surfaceId);
              }, A2UI_TYPED_DEBOUNCE_MS);
            }
          } else if (ownerOrDocChanged) {
            state.dirty = false;
          }
        },
        (error: unknown) => {
          if (typedStates.get(surfaceId) !== state || state.hydrationGen !== gen) {
            return;
          }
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
        if (state.activeHydration === tracker) {
          state.activeHydration = null;
        }
      });
    state.hydrating = run;
  };

  /**
   * Reconcile secret-field reclassifications on definition updates before `notify` replays `/draft`:
   * remember every path that was ever secret on this surface instance (preventing secret -> public
   * downgrade exfiltration) and strip changed secret paths from in-memory `/draft`, any active
   * hydration tracker, `lastDiskFlat`, and `sentValues` (H7, H8).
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
      if (state.activeHydration !== null) {
        scrubSecretsFromMap(state.activeHydration.preRedrawEdited, changedSegments);
        scrubSecretsFromMap(state.activeHydration.edited, changedSegments);
      }
      state.lastDiskFlat = scrubSecretsFromRecord(state.lastDiskFlat, changedSegments);
      for (const ptr of [...state.sentValues.keys()]) {
        const segs = parsePointer(ptr);
        if (segs !== null && isSecretPointer(segs, changedSegments)) {
          state.sentValues.delete(ptr);
        }
      }
      for (const ptr of [...state.pendingClears.keys()]) {
        const segs = parsePointer(ptr);
        if (segs !== null && isSecretPointer(segs, changedSegments)) {
          state.pendingClears.delete(ptr);
        }
      }
      for (const ptr of [...state.uncertainDiskKeys]) {
        const segs = parsePointer(ptr);
        if (segs !== null && isSecretPointer(segs, changedSegments)) {
          state.uncertainDiskKeys.delete(ptr);
        }
      }
    }
  };

  /** Shared definition-hydration check used by both normal commits and revision-gap resyncs. */
  const maybeHydrate = (
    surfaceId: string,
    entry: A2uiSurfaceEntry | null,
    hasCreate: boolean,
    hadExisting: boolean,
    hasDefinition: boolean,
  ) => {
    if (entry === null) {
      return;
    }
    if (!entry.catalogKnown || !hasDraftBinding(entry.components)) {
      // Always invalidate any in-flight hydration when a surface has no draft bindings so a
      // delayed `a2ui.typed_get` reply can never land on it, and reset `hydratedOnce`/`turn` so
      // returning draft bindings re-hydrate and save cleanly (H6, M8).
      const existing = typedStates.get(surfaceId);
      if (existing !== undefined) {
        existing.hydrationGen += 1;
        existing.activeHydration = null;
        existing.hydratedOnce = false;
        existing.turn = undefined;
        if (existing.timer !== null) {
          clearTimeout(existing.timer);
          existing.timer = null;
        }
        if (hasCreate) {
          existing.dirty = false;
          existing.mayBePersisted = false;
          existing.sentValues.clear();
          existing.lastDiskFlat = {};
          existing.pendingClears.clear();
          existing.uncertainDiskKeys.clear();
          existing.everSecretPaths.clear();
          bumpSurfaceGen(surfaceId);
        }
      }
      if (hasCreate && drafts.has(surfaceId)) {
        drafts.delete(surfaceId);
        notifyDraftHydrated(surfaceId, {});
      }
      return;
    }
    const existingTyped = typedStates.get(surfaceId);
    if (hasCreate) {
      hydrateTyped(surfaceId, hadExisting);
    } else if (
      hasDefinition ||
      existingTyped === undefined ||
      !existingTyped.hydratedOnce ||
      (existingTyped.turn === undefined && existingTyped.hydrating === null)
    ) {
      // C2 / M8: re-validate authoritative owner/turn on incremental definition updates
      // (`updateComponents`) and re-hydrate whenever bindings return after removal.
      hydrateTyped(surfaceId, false);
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
    const prev = state.writing ?? Promise.resolve(true);
    const run: Promise<boolean> = prev
      .catch(() => false)
      .then(async (prevOk) => {
        // H3: never let a queued follow-up write (such as an action retirement queued before an
        // owner conflict) conceal a predecessor's failure or mutate the new owner's state.
        if (!prevOk && (surfaceGens.get(surfaceId) ?? 0) !== queuedSurfaceGen) {
          return false;
        }
        while (state.hydrating !== null) {
          await state.hydrating.catch(() => undefined);
        }
        const writeLoop = async (): Promise<boolean> => {
          for (;;) {
            if (disposed || !state.dirty) {
              return true;
            }
            if (typedStates.get(surfaceId) !== state) {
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
              return false;
            }
            const writeVersion = state.version;
            const sendSurfaceGen = surfaceGens.get(surfaceId) ?? 0;
            const sendTurn = state.turn;
            const secretPaths = effectiveSecretPaths(surfaceId, entry.components);
            const typed = draftToTyped(drafts.get(surfaceId), secretPaths, state.sentValues);
            const isNonEmpty = Object.keys(typed).length > 0;
            if (!isNonEmpty && !state.mayBePersisted) {
              if (state.version === writeVersion) {
                state.dirty = false;
                for (const [ptr, ver] of [...state.pendingClears]) {
                  if (ver <= writeVersion) {
                    state.pendingClears.delete(ptr);
                  }
                }
                state.uncertainDiskKeys.clear();
              }
              return true;
            }
            // H4: mark `mayBePersisted` and record sent keys BEFORE dispatching any non-empty
            // write so a lost reply after a backend commit can never skip a subsequent `{}` clear
            // or resurrect cleared text across a full redraw.
            if (isNonEmpty) {
              state.mayBePersisted = true;
              for (const ptr of Object.keys(typed)) {
                state.uncertainDiskKeys.add(ptr);
              }
            }
            const input = { surface_id: surfaceId, typed, turn: sendTurn };
            try {
              const answer = await transport.call("a2ui.typed_keep", input);
              // H6: discard stale acknowledgements that resolve after the surface was disposed,
              // replaced, or switched to a newer turn/generation.
              if (
                disposed ||
                typedStates.get(surfaceId) !== state ||
                (surfaceGens.get(surfaceId) ?? 0) !== sendSurfaceGen ||
                state.turn !== sendTurn
              ) {
                return true;
              }
              state.turn = answer.turn;
              state.mayBePersisted = isNonEmpty;
              state.lastDiskFlat = typed;
              for (const [ptr, ver] of [...state.pendingClears]) {
                if (ver <= writeVersion) {
                  state.pendingClears.delete(ptr);
                }
              }
              if (state.version === writeVersion) {
                state.uncertainDiskKeys.clear();
                state.dirty = false;
                return true;
              }
              // A newer edit arrived while `a2ui.typed_keep` was in flight. If the draft became
              // empty (cleared during flight) or no debounce timer is pending, immediately loop and
              // persist the latest state so clears and flushes are never dropped.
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
              const latestIsEmpty = Object.keys(latestTyped).length === 0;
              if (latestIsEmpty || state.timer === null) {
                if (state.timer !== null) {
                  clearTimeout(state.timer);
                  state.timer = null;
                }
                continue;
              }
              return true;
            } catch (error: unknown) {
              if (disposed || typedStates.get(surfaceId) !== state) {
                return true;
              }
              // H6: if a newer generation/turn already superseded this in-flight write, do NOT
              // clobber the new owner's draft or turn, while still reporting unconfirmed on conflict
              // or lock so callers from the old turn know it did not commit.
              if ((surfaceGens.get(surfaceId) ?? 0) !== sendSurfaceGen || state.turn !== sendTurn) {
                return isUnknownSurfaceError(error);
              }
              if (isLockedError(error)) {
                // Preserve in-memory `/draft` text intact while locked; keep dirty and report unconfirmed.
                return false;
              }
              if (isOwnerChangedError(error)) {
                // H3: owner (or panel document) changed. Retire the stale draft from view and memory,
                // trigger fresh hydration for the new owner so subsequent edits save cleanly, and
                // report unconfirmed (`false`) so dismissal and `window_end` are not acknowledged.
                drafts.delete(surfaceId);
                notifyDraftHydrated(surfaceId, {});
                state.turn = undefined;
                state.dirty = false;
                state.mayBePersisted = false;
                state.sentValues.clear();
                state.lastDiskFlat = {};
                state.pendingClears.clear();
                state.uncertainDiskKeys.clear();
                if (state.timer !== null) {
                  clearTimeout(state.timer);
                  state.timer = null;
                }
                bumpSurfaceGen(surfaceId);
                const latestEntry = store.getState().surfaces[surfaceId];
                if (latestEntry?.catalogKnown && hasDraftBinding(latestEntry.components)) {
                  hydrateTyped(surfaceId, true);
                }
                return false;
              }
              if (isUnknownSurfaceError(error)) {
                state.dirty = false;
                state.mayBePersisted = false;
                return true;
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
      });
    state.writing = run;
    return run;
  };

  const hasPendingTyped = (surfaceId: string): boolean => {
    const state = typedStates.get(surfaceId);
    if (state === undefined) {
      return false;
    }
    return state.dirty || state.writing !== null || state.timer !== null;
  };

  const flushTyped = async (surfaceId?: string): Promise<boolean> => {
    if (disposed) {
      return true;
    }
    let allConfirmed = true;
    const failedVersions = new Map<string, number>();
    for (;;) {
      const targets = surfaceId !== undefined ? [surfaceId] : [...typedStates.keys()];
      const round: Promise<void>[] = [];
      for (const id of targets) {
        const state = typedStates.get(id);
        if (state === undefined) {
          continue;
        }
        if (state.timer !== null) {
          clearTimeout(state.timer);
          state.timer = null;
        }
        if (state.writing !== null) {
          const observedVersion = state.version;
          round.push(
            state.writing.then((ok) => {
              if (!ok) {
                allConfirmed = false;
                if (state.version === observedVersion) {
                  failedVersions.set(id, observedVersion);
                }
              } else {
                failedVersions.delete(id);
              }
            }),
          );
          continue;
        }
        if (failedVersions.get(id) === state.version) {
          continue;
        }
        if (state.dirty) {
          const attemptVersion = state.version;
          round.push(
            sendTyped(id).then((ok) => {
              if (!ok) {
                allConfirmed = false;
                failedVersions.set(id, attemptVersion);
              } else {
                failedVersions.delete(id);
              }
            }),
          );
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
    const finalTargets = surfaceId !== undefined ? [surfaceId] : [...typedStates.keys()];
    for (const id of finalTargets) {
      const state = typedStates.get(id);
      if (state?.dirty) {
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
      if (current === null) {
        bumpSurfaceGen(batch.surfaceId);
      }
      reconcileDefinitionSecrets(batch.surfaceId, current?.components ?? null, result.entry);
      setEntry(batch.surfaceId, { ...result.entry, revision });
    }
    if (result.catalogUnknown && result.entry !== null && !result.entry.catalogKnown) {
      recordError(batch.surfaceId, "CATALOG_UNKNOWN", unknownCatalog(result.entry.catalogId));
    }
    if (result.applied.length > 0) {
      notify(batch.surfaceId, result.applied, { revision, receivedAt });
    }
    maybeHydrate(batch.surfaceId, result.entry, hasCreate, current !== null, definesSurface(batch));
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
    let hasCreate = false;
    let catalogUnknown = false;
    for (const batch of buffered.filter((candidate) => candidate.revision <= covered)) {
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
      maybeHydrate(surfaceId, next, hasCreate, true, defined);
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
      const actionSurfaceGen = surfaceGens.get(surfaceId) ?? 0;
      const actionTypedState = typedStates.get(surfaceId);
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
        // C2: never dispatch a draft-bearing action without a confirmed Rust-issued turn token.
        return false;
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
        // H7: ignore delayed action acknowledgements from an earlier surface instance (deleted,
        // forgotten, recreated, or restored).
        if ((surfaceGens.get(surfaceId) ?? 0) !== actionSurfaceGen) {
          return;
        }
        if (actionTypedState !== undefined && typedStates.get(surfaceId) !== actionTypedState) {
          return;
        }
        const latest = store.getState().surfaces[surfaceId];
        if (latest === undefined) {
          return;
        }
        const state = getTypedState(surfaceId);
        const currentFlat = draftToTyped(
          drafts.get(surfaceId),
          effectiveSecretPaths(surfaceId, latest.components),
        );
        let retiredAny = false;
        for (const [path, serialized] of sentSnapshot) {
          if (
            Object.getOwnPropertyDescriptor(currentFlat, path) !== undefined &&
            JSON.stringify(currentFlat[path]) === serialized
          ) {
            state.sentValues.set(path, serialized);
            retiredAny = true;
          }
        }
        if (retiredAny && (state.mayBePersisted || state.dirty || state.writing !== null)) {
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
      const dispatchAction = (): boolean => {
        let call: Promise<unknown>;
        try {
          call = transport.call("a2ui.action_emit", {
            surface_id: surfaceId,
            action_id: actionId,
            source_component_id: request.sourceComponentId,
            event: request.event,
            context: resolvedContext,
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
          if (
            disposed ||
            (surfaceGens.get(surfaceId) ?? 0) !== actionSurfaceGen ||
            typedStates.get(surfaceId) !== actionTypedState
          ) {
            release();
            return;
          }
          const latest = store.getState().surfaces[surfaceId];
          if (latest === undefined) {
            release();
            return;
          }
          if (answer.turn !== expectedTurn) {
            // C2: authoritative owner or panel document changed before submit. Block dispatch,
            // release the action lock, invalidate the stale draft, and hydrate the new owner's view.
            release();
            bumpSurfaceGen(surfaceId);
            actionTypedState.hydrationGen += 1;
            actionTypedState.activeHydration = null;
            if (actionTypedState.timer !== null) {
              clearTimeout(actionTypedState.timer);
              actionTypedState.timer = null;
            }
            actionTypedState.turn = answer.turn;
            actionTypedState.dirty = false;
            actionTypedState.sentValues.clear();
            actionTypedState.pendingClears.clear();
            actionTypedState.uncertainDiskKeys.clear();
            const secretPaths = effectiveSecretPaths(surfaceId, latest.components);
            const hydratedDraft = isRecord(answer.typed)
              ? typedToDraft(answer.typed, secretPaths)
              : undefined;
            const hydratedFlat =
              hydratedDraft !== undefined ? draftToTyped(hydratedDraft, secretPaths) : {};
            actionTypedState.lastDiskFlat = hydratedFlat;
            actionTypedState.mayBePersisted = Object.keys(hydratedFlat).length > 0;
            if (hydratedDraft !== undefined) {
              drafts.set(surfaceId, hydratedDraft);
              notifyDraftHydrated(surfaceId, hydratedDraft);
            } else {
              drafts.delete(surfaceId);
              notifyDraftHydrated(surfaceId, {});
            }
            return;
          }
          dispatchAction();
        },
        (error: unknown) => {
          release();
          if (!disposed && !isLockedError(error) && !isUnknownSurfaceError(error)) {
            recordError(surfaceId, "ACTION_FAILED", "a2ui.typed_get failed before action");
          }
        },
      );
      return true;
    },
    rememberDraft(surfaceId, value) {
      const entry = store.getState().surfaces[surfaceId];
      if (disposed || entry === undefined) {
        return;
      }
      const prevDraft = drafts.get(surfaceId);
      const cloned = jsonClone(value);
      drafts.set(surfaceId, cloned);
      const state = getTypedState(surfaceId);
      if (state.activeHydration !== null) {
        recordHydrationLocalDiff(state.activeHydration, prevDraft, cloned);
      }
      const secretPaths = effectiveSecretPaths(surfaceId, entry.components);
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
      recordPendingClears(state, prevDraft, cloned, state.version);
      if (state.timer !== null) {
        clearTimeout(state.timer);
        state.timer = null;
      }
      if (
        !isNonEmpty &&
        !state.mayBePersisted &&
        state.writing === null &&
        state.hydrating === null
      ) {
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
    hasPendingTyped,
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
