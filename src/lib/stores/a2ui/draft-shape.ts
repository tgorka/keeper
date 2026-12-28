/**
 * The containers of a panel's `/draft`, objects and arrays, as the fields of its definition want them:
 * for the renderer, whose `DataModel` makes an array at the first index it meets, and for `typed.ts`,
 * which builds the draft from its texts. Pure functions.
 */
import {
  formatPointer,
  getAt,
  hasForbiddenSegment,
  isRecord,
  PointerWriteError,
  parsePointer,
} from "@/lib/stores/a2ui-pointer";

export type Components = readonly Record<string, unknown>[];

export type DraftContainer = Record<string, unknown> | unknown[];

export type DraftContainerKind = "object" | "array";
/** What the fields of a definition make of each container they stand in, by its pointer. */
export type DraftShape = ReadonlyMap<string, DraftContainerKind>;

export const ROOT = "/draft";

/** Upper bound of a draft's array index (`@a2ui/web_core`'s `MAX_ARRAY_INDEX`). */
const MAX_DRAFT_ARRAY_INDEX = 10_000;

export function isContainer(value: unknown): value is DraftContainer {
  return isRecord(value) || Array.isArray(value);
}

export function below(pointer: string, key: string): string {
  return pointer + formatPointer([key]);
}

/** A canonical index an array of a draft may have, or `null`. */
function arrayIndex(key: string): number | null {
  const index = /^(0|[1-9][0-9]*)$/.test(key) ? Number(key) : null;
  return index !== null && index <= MAX_DRAFT_ARRAY_INDEX ? index : null;
}

/** The segments of a pointer at or under `/draft`; `null` for any other. */
export function draftSegments(pointer: unknown): string[] | null {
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

export function withMixed(mixed: ReadonlySet<string> = new Set(), kinds: DraftShape = new Map()) {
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
  let next: DraftContainer = node;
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
export function setLeaf(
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
