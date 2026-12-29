/**
 * RFC 6901 JSON pointers over plain JSON values, for the A2UI mirror's `/state` (A2UI/AD-5).
 *
 * Every write is an immutable copy along the path, so a value a listener already holds never
 * changes under it. `null` deletes, as `A2uiUpdateDataModel` says.
 */

const FORBIDDEN_SEGMENTS: ReadonlySet<string> = new Set(["__proto__", "constructor", "prototype"]);

/** A pointer's reference tokens, unescaped; `[]` for the whole document; `null` when malformed. */
export function parsePointer(pointer: string): string[] | null {
  if (pointer === "") {
    return [];
  }
  if (!pointer.startsWith("/")) {
    return null;
  }
  const segments: string[] = [];
  for (const raw of pointer.slice(1).split("/")) {
    if (/~(?![01])/.test(raw)) {
      return null;
    }
    segments.push(raw.replace(/~1/g, "/").replace(/~0/g, "~"));
  }
  return segments;
}

/** Whether a segment could reach an object's prototype. */
export function hasForbiddenSegment(segments: readonly string[]): boolean {
  return segments.some((segment) => FORBIDDEN_SEGMENTS.has(segment));
}

export function isRecord(value: unknown): value is Record<string, unknown> {
  return typeof value === "object" && value !== null && !Array.isArray(value);
}

/** A JSON copy of a plain value, so nothing the webview keeps aliases the sender's object. */
export function jsonClone(value: unknown): unknown {
  return value === undefined ? undefined : JSON.parse(JSON.stringify(value));
}

function hasOwn(value: Record<string, unknown>, key: string): boolean {
  return Object.getOwnPropertyDescriptor(value, key) !== undefined;
}

/** Whether two JSON values are the same, whatever the order of their keys. */
export function sameJson(a: unknown, b: unknown): boolean {
  if (typeof a !== "object" || typeof b !== "object" || a === null || b === null) {
    return Object.is(a, b);
  }
  const keys = Object.keys(a);
  return (
    Array.isArray(a) === Array.isArray(b) &&
    keys.length === Object.keys(b).length &&
    keys.every(
      (key) =>
        Object.getOwnPropertyDescriptor(b, key) !== undefined &&
        sameJson((a as Record<string, unknown>)[key], (b as Record<string, unknown>)[key]),
    )
  );
}

/** An array index segment: `0`, or digits without a leading zero. */
function arrayIndex(segment: string): number | null {
  return /^(0|[1-9][0-9]*)$/.test(segment) ? Number(segment) : null;
}

/** The value at `segments`, or `undefined` where there is none. */
export function getAt(root: unknown, segments: readonly string[]): unknown {
  let current: unknown = root;
  for (const segment of segments) {
    if (Array.isArray(current)) {
      const index = arrayIndex(segment);
      if (index === null) {
        return undefined;
      }
      current = current[index];
    } else if (isRecord(current) && hasOwn(current, segment)) {
      current = current[segment];
    } else {
      return undefined;
    }
  }
  return current;
}

/** A write `setAt` cannot apply: through a primitive, or to an array at no index within it. */
export class PointerWriteError extends Error {}

/**
 * `root` with `value` at `segments`, copying each container on the path and sharing the rest.
 * `null` deletes an object key or an array item (the item is spliced out, as RFC 6902's `remove`;
 * the mirror hands the renderer the whole array then, see `a2ui-mirror.ts`). A missing container on
 * the path becomes an object. The index equal to an array's length appends. A path through a
 * primitive, an array segment that is not an index (`-` included: `@a2ui/web_core`'s `DataModel`
 * refuses it, so the mirror must too), or an index past the array's length throws
 * {@link PointerWriteError} (RFC 6902 bounds an index by the length), so a write is never
 * silently skipped and never grows a sparse array. The caller has already refused forbidden
 * segments.
 */
export function setAt(root: unknown, segments: readonly string[], value: unknown): unknown {
  if (segments.length === 0) {
    return value;
  }
  const [head, ...rest] = segments as [string, ...string[]];
  if (Array.isArray(root)) {
    const copy = [...root];
    const index = arrayIndex(head);
    if (index === null || index > copy.length) {
      throw new PointerWriteError(`'${head}' is no index within an array of ${copy.length}.`);
    }
    if (rest.length === 0 && value === null) {
      if (index < copy.length) {
        copy.splice(index, 1);
      }
      return copy;
    }
    copy[index] = setAt(copy[index], rest, value);
    return copy;
  }
  if (root !== undefined && root !== null && !isRecord(root)) {
    throw new PointerWriteError(`'${head}' is under a value that holds no keys.`);
  }
  const copy: Record<string, unknown> = { ...(root ?? {}) };
  if (rest.length === 0 && value === null) {
    delete copy[head];
    return copy;
  }
  copy[head] = setAt(hasOwn(copy, head) ? copy[head] : undefined, rest, value);
  return copy;
}

/** The RFC 6901 pointer of `segments`, escaping `~` and `/`. */
export function formatPointer(segments: readonly string[]): string {
  return segments.map((segment) => `/${segment.replace(/~/g, "~0").replace(/\//g, "~1")}`).join("");
}
