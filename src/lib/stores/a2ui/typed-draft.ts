/**
 * A panel's `/draft` as a tree, which the renderer draws, and as leaves, which Rust keeps and
 * `typed.ts` compares (A2UI/AD-18): `{form: {a: "x"}}` is the leaf `/draft/form/a`. Pure functions.
 *
 * A pointer covers another when it is the same or stands above it. Both are RFC 6901 with their
 * escapes, so that is a matter of their text alone.
 */
import {
  formatPointer,
  getAt,
  hasForbiddenSegment,
  isRecord,
  PointerWriteError,
  parsePointer,
} from "@/lib/stores/a2ui-pointer";

type Components = readonly Record<string, unknown>[];
type Container = Record<string, unknown> | unknown[];

/** Values by their `/draft/…` pointer; none of them holds others. */
export type Leaves = Map<string, unknown>;

export type DraftContainerKind = "object" | "array";
/** What the fields of a definition make of each container they stand in, by its pointer. */
export type DraftShape = ReadonlyMap<string, DraftContainerKind>;

const ROOT = "/draft";

/** Upper bound of a draft's array index (`@a2ui/web_core`'s `MAX_ARRAY_INDEX`). */
const MAX_DRAFT_ARRAY_INDEX = 10_000;

const SECRET_TYPES: ReadonlySet<string> = new Set(["password", "secret", "obscured"]);

function isContainer(value: unknown): value is Container {
  return isRecord(value) || Array.isArray(value);
}

/** What a field holds that nobody filled, or that somebody emptied. */
export function isEmptyLeaf(value: unknown): boolean {
  return (
    value === undefined ||
    value === null ||
    value === "" ||
    (typeof value === "number" && !Number.isFinite(value))
  );
}

export function covers(above: string, pointer: string): boolean {
  return pointer === above || pointer.startsWith(`${above}/`);
}

export function overlaps(a: string, b: string): boolean {
  return covers(a, b) || covers(b, a);
}

function below(pointer: string, key: string): string {
  return pointer + formatPointer([key]);
}

/** A canonical index an array of a draft may have, or `null`. */
function arrayIndex(key: string): number | null {
  const index = /^(0|[1-9][0-9]*)$/.test(key) ? Number(key) : null;
  return index !== null && index <= MAX_DRAFT_ARRAY_INDEX ? index : null;
}

/** The segments of a pointer at or under `/draft`; `null` for any other. */
function draftSegments(pointer: unknown): string[] | null {
  const segments = typeof pointer === "string" ? parsePointer(pointer) : null;
  return segments?.[0] === "draft" && !hasForbiddenSegment(segments) ? segments : null;
}

/** Every pointer at or under `/draft` that something inside `value` is bound to, as segments. */
export function draftBindings(value: unknown): string[][] {
  const found: string[][] = [];
  const stack: unknown[] = [value];
  while (stack.length > 0) {
    const item = stack.pop();
    if (Array.isArray(item)) {
      for (const child of item) {
        stack.push(child);
      }
    } else if (isRecord(item)) {
      const segments = draftSegments(item["@path"]);
      if (segments !== null) {
        found.push(segments);
      }
      for (const child of Object.values(item)) {
        stack.push(child);
      }
    }
  }
  return found;
}

/** Whether a component's field is secret, as Rust's `validate::is_secret_component` decides it. */
export function isSecretA2uiComponent(component: Record<string, unknown>): boolean {
  const name = typeof component.component === "string" ? component.component.toLowerCase() : "";
  return (
    component.secret === true ||
    ["inputType", "type", "variant"].some((key) => {
      const value = component[key];
      return typeof value === "string" && SECRET_TYPES.has(value.toLowerCase());
    }) ||
    name.includes("password") ||
    name.includes("secret")
  );
}

/** The pointers under `/draft` that a secret field is bound to. */
export function secretDraftPathsOf(components: Components): ReadonlySet<string> {
  return new Set(draftBindings(components.filter(isSecretA2uiComponent)).map(formatPointer));
}

export function isSecretLeaf(pointer: string, secrets: ReadonlySet<string>): boolean {
  return [...secrets].some((secret) => covers(secret, pointer));
}

/** By container: whether a field stands in it at an index, and whether one stands at a name. */
function boundChildren(components: Components): Map<string, { index: boolean; name: boolean }> {
  const containers = new Map<string, { index: boolean; name: boolean }>();
  for (const segments of draftBindings(components)) {
    for (let depth = 1; depth < segments.length; depth += 1) {
      const pointer = formatPointer(segments.slice(0, depth));
      const seen = containers.get(pointer) ?? { index: false, name: false };
      seen[arrayIndex(segments[depth] as string) === null ? "name" : "index"] = true;
      containers.set(pointer, seen);
    }
  }
  return containers;
}

/**
 * The containers whose fields stand at indices and at names both. They have to be objects from the
 * start: `@a2ui/web_core`'s `DataModel` makes an array at the first index and refuses a name in it.
 */
export function mixedDraftContainersOf(components: Components): ReadonlySet<string> {
  const mixed = [...boundChildren(components)].filter(([, seen]) => seen.index && seen.name);
  return new Set(mixed.map(([pointer]) => pointer));
}

/** An object where a field stands at a name, an array where all of them stand at indices. */
export function draftContainerKindsOf(components: Components): DraftShape {
  return new Map(
    [...boundChildren(components)].map(([pointer, seen]) => [
      pointer,
      seen.name ? ("object" as const) : ("array" as const),
    ]),
  );
}

/** Whether `/draft` itself is an array: every field directly under it stands at an index. */
export function isNumericDraftRoot(components: Components): boolean {
  return draftContainerKindsOf(components).get(ROOT) === "array";
}

function withMixed(mixed: ReadonlySet<string> = new Set(), kinds: DraftShape = new Map()) {
  const shape = new Map(kinds);
  for (const pointer of mixed) {
    shape.set(pointer, "object");
  }
  return shape;
}

function toObject(list: readonly unknown[]): Record<string, unknown> {
  return Object.fromEntries(
    Object.entries(list).filter(([, item]) => item !== undefined && item !== null),
  );
}

/** The array of an object whose every key is an index; `null` where a name is among them. */
function toArray(object: Record<string, unknown>): unknown[] | null {
  const list: unknown[] = [];
  for (const [key, item] of Object.entries(object)) {
    const index = arrayIndex(key);
    if (index === null) {
      return null;
    }
    list[index] = item;
  }
  return list;
}

/** `node` with each container as `shape` wants it; a name among indices is never dropped for it. */
export function shaped(node: unknown, shape: DraftShape, at = ROOT): unknown {
  const kind = shape.get(at);
  if (node === undefined || (kind === undefined && !isContainer(node))) {
    return node;
  }
  if (!isContainer(node)) {
    // A plain value where fields stand below it now.
    return kind === "array" ? [] : {};
  }
  let next: Container = node;
  if (kind === "object" && Array.isArray(node)) {
    next = toObject(node);
  } else if (kind === "array" && isRecord(node)) {
    next = toArray(node) ?? node;
  }
  return Array.isArray(next)
    ? next.map((child, index) => shaped(child, shape, below(at, String(index))))
    : Object.fromEntries(
        Object.entries(next).map(([key, child]) => [key, shaped(child, shape, below(at, key))]),
      );
}

/** `root` with `value` at `segments`, copied along the path; containers are made as `shape` wants. */
function setLeaf(
  root: unknown,
  segments: readonly string[],
  value: unknown,
  shape: DraftShape,
  at = ROOT,
): unknown {
  const [head, ...rest] = segments;
  if (head === undefined) {
    return value;
  }
  const kind = shape.get(at);
  if (root !== undefined && root !== null && !isContainer(root) && kind === undefined) {
    throw new PointerWriteError("A field stands under a plain draft value.");
  }
  const node = isContainer(root) ? root : undefined;
  const index = kind === "object" ? null : arrayIndex(head);
  if (index !== null && !isRecord(node)) {
    const list = [...(node ?? [])];
    while (list.length < index) {
      list.push(null);
    }
    list[index] = setLeaf(list[index], rest, value, shape, below(at, head));
    return list;
  }
  const object = Array.isArray(node) ? toObject(node) : { ...node };
  const child = Object.getOwnPropertyDescriptor(object, head)?.value as unknown;
  object[head] = setLeaf(child, rest, value, shape, below(at, head));
  return object;
}

/** The leaves of `value`, which stands at `at`; an emptied field is one, a hole in a list is none. */
export function leavesOf(value: unknown, at = ROOT, leaves: Leaves = new Map()): Leaves {
  if (isContainer(value)) {
    for (const [key, child] of Object.entries(value)) {
      const hole = Array.isArray(value) && (child === undefined || child === null);
      if (!hole && !hasForbiddenSegment([key])) {
        leavesOf(child, below(at, key), leaves);
      }
    }
  } else if (at !== ROOT) {
    leaves.set(at, value);
  }
  return leaves;
}

/** The tree of `leaves`. One that stands under another's plain value is left out, and not logged. */
export function treeOf(leaves: Leaves, shape: DraftShape): Container | undefined {
  let tree: unknown;
  for (const [pointer, value] of leaves) {
    try {
      tree = setLeaf(tree, (parsePointer(pointer) ?? []).slice(1), value, shape);
    } catch {
      // Two texts that cannot both stand: the first one does.
    }
  }
  tree = shaped(tree, shape);
  return isContainer(tree) && Object.keys(tree).length > 0 ? tree : undefined;
}

export function sameLeaves(a: Leaves, b: Leaves): boolean {
  return (
    a.size === b.size &&
    [...a].every(
      ([pointer, value]) =>
        b.has(pointer) && JSON.stringify(b.get(pointer)) === JSON.stringify(value),
    )
  );
}

/** What Rust answered as typed, as leaves: nothing secret, nothing empty, nothing beside `/draft`. */
export function typedLeaves(typed: unknown, secrets: ReadonlySet<string>): Leaves {
  const leaves: Leaves = new Map();
  for (const [pointer, value] of Object.entries(isRecord(typed) ? typed : {})) {
    const segments = draftSegments(pointer);
    if (segments !== null && segments.length > 1) {
      leavesOf(value, formatPointer(segments), leaves);
    }
  }
  for (const [pointer, value] of leaves) {
    if (isEmptyLeaf(value) || isSecretLeaf(pointer, secrets)) {
      leaves.delete(pointer);
    }
  }
  return leaves;
}

/** What `a2ui.typed_keep` takes of a draft: its filled leaves, without the secret ones. */
export function draftToTyped(
  draft: unknown,
  secrets: ReadonlySet<string>,
): Record<string, unknown> {
  return Object.fromEntries(
    [...leavesOf(draft)].filter(
      ([pointer, value]) => !isEmptyLeaf(value) && !isSecretLeaf(pointer, secrets),
    ),
  );
}

/** The draft of what `a2ui.typed_get` answered; `undefined` where nothing of it may be shown. */
export function typedToDraft(
  typed: Record<string, unknown>,
  secrets: ReadonlySet<string>,
  mixed?: ReadonlySet<string>,
  kinds?: DraftShape,
): Container | undefined {
  return treeOf(typedLeaves(typed, secrets), withMixed(mixed, kinds));
}

/** `draft` for the renderer's `DataModel`: in the shape its fields want, the mixed containers there. */
export function prepareSurfaceDraft(
  draft: unknown,
  mixed: ReadonlySet<string>,
  numericRoot = false,
  kinds?: DraftShape,
): unknown {
  const shape = withMixed(mixed, kinds);
  if (numericRoot && !shape.has(ROOT)) {
    shape.set(ROOT, "array");
  }
  const bare = isContainer(draft) && Object.keys(draft).length === 0;
  let tree = bare && mixed.size > 0 && !mixed.has(ROOT) ? undefined : shaped(draft, shape);
  // The outer ones first: a pointer is longer than the ones above it.
  for (const pointer of [...mixed].sort((a, b) => a.length - b.length)) {
    const segments = (parsePointer(pointer) ?? []).slice(1);
    if (!isContainer(getAt(tree, segments))) {
      tree = setLeaf(tree, segments, {}, shape);
    }
  }
  return tree;
}

/**
 * Which of `leaves` a click sends: those its event's context is bound to, where `context` holds them
 * as they are. `null` where that context names nothing under `/draft`. A `@call` sends its result and
 * not the text, and a `userMessage` is not the event's context: neither sends anything.
 */
export function sentLeaves(
  components: Components,
  click: { sourceComponentId: string; event: string; context: unknown },
  leaves: Leaves,
): Set<string> | null {
  const action = components.find((component) => component.id === click.sourceComponentId)?.action;
  const event = isRecord(action) ? action.event : undefined;
  if (!isRecord(event) || event.name !== click.event || draftBindings(event.context).length === 0) {
    return null;
  }
  const sent = new Set<string>();
  const walk = (spec: unknown, value: unknown) => {
    const bound = isRecord(spec) ? draftSegments(spec["@path"]) : null;
    if (bound !== null) {
      const above = formatPointer(bound);
      for (const [pointer, leaf] of leaves) {
        const inside = covers(above, pointer) ? parsePointer(pointer.slice(above.length)) : null;
        if (inside !== null && JSON.stringify(getAt(value, inside)) === JSON.stringify(leaf)) {
          sent.add(pointer);
        }
      }
    } else if (isContainer(spec) && isContainer(value) && !("@call" in spec)) {
      for (const [key, child] of Object.entries(spec)) {
        walk(child, getAt(value, [key]));
      }
    }
  };
  walk(event.context, click.context);
  return sent;
}
