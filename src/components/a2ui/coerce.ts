/**
 * Coercion for the values an agent binds into a component (INV-6, C1, I8).
 *
 * An agent writes any JSON at any `/state` path. A component must render whatever arrives without
 * throwing: an object handed to React as a child, or `Boolean("false")`, is the failure these exist
 * to prevent.
 */

/** Strings and finite numbers as text; anything else — object, array, boolean, null — as `""`. */
export function asText(value: unknown): string {
  if (typeof value === "string") {
    return value;
  }
  if (typeof value === "number" && Number.isFinite(value)) {
    return String(value);
  }
  return "";
}

/** `true` only for `true`: the string `"false"` is not truthy here. */
export function asBool(value: unknown): boolean {
  return value === true;
}

/** The strings of a list; a non-list is empty and a non-string item is dropped. */
export function asStringList(value: unknown): string[] {
  return Array.isArray(value)
    ? value.filter((item): item is string => typeof item === "string")
    : [];
}
