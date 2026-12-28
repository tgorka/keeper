/**
 * The values of a saved state as a list a person reads, and how they differ from the panel now (D-125).
 *
 * Which values differ is Rust's word (`a2ui.state_check`), by their paths; here each gets a heading and its
 * two values as text. The headings and the values are what an agent wrote: data in keeper's table, never a
 * control and never markup.
 */
import type { ValueChange, ValueDifference } from "@/lib/core/gen/modules/a2ui";
import { getAt, parsePointer } from "@/lib/stores/a2ui-pointer";

/** The longest value and heading that is shown whole. */
const TEXT_MAX = 160;
/** How many values a list shows; the rest is counted. */
export const VALUES_SHOWN = 200;

type Bag = Record<string, unknown>;
const isBag = (value: unknown): value is Bag =>
  typeof value === "object" && value !== null && !Array.isArray(value);

const short = (text: string): string => {
  const one = text.replace(/\s+/g, " ").trim();
  const points = [...one];
  return points.length > TEXT_MAX ? `${points.slice(0, TEXT_MAX - 1).join("")}…` : one;
};

/** One value as text; `null` where there is none. */
export function valueText(value: unknown): string | null {
  if (value === undefined || value === null) return null;
  if (typeof value === "string") return value.trim() === "" ? "empty" : short(value);
  if (typeof value === "number") return String(value);
  if (typeof value === "boolean") return value ? "yes" : "no";
  if (Array.isArray(value)) return value.length === 1 ? "1 item" : `${value.length} items`;
  const held = Object.keys(value as Bag).length;
  return held === 1 ? "1 value" : `${held} values`;
}

/** What a list's item calls itself. */
const NAMING = ["name", "title", "label"] as const;

/** The key under which `value` names itself. */
const namingKey = (value: unknown): string | null => {
  if (!isBag(value)) return null;
  const named = (key: string) => typeof value[key] === "string" && String(value[key]).trim() !== "";
  return NAMING.find(named) ?? null;
};

const nameIn = (value: unknown): string | null => {
  const key = namingKey(value);
  return key === null ? null : short(String((value as Bag)[key]));
};

const spaced = (key: string): string =>
  short(key.replace(/([a-z\d])([A-Z])/g, "$1 $2").replace(/[_-]+/g, " "));

/**
 * The heading of the value at `segments` of `state`: the item of a list by the name it gives itself, else by
 * its place counted from 1, and then the keys.
 */
export function valueHeading(state: unknown, segments: readonly string[]): string {
  const words: string[] = [];
  segments.forEach((segment, index) => {
    const within = getAt(state, segments.slice(0, index));
    if (!Array.isArray(within)) {
      words.push(spaced(segment));
      return;
    }
    const name = nameIn(getAt(state, segments.slice(0, index + 1)));
    // The list's own key says nothing beside the item's name.
    if (name !== null) words.splice(words.length - 1, 1, name);
    else words.push(String(Number(segment) + 1));
  });
  return words.filter((word) => word !== "").join(" › ") || "The whole state";
}

export interface ValueRow {
  /** Its pointer under `/state`. */
  readonly path: string;
  readonly heading: string;
  readonly saved: string | null;
}

/** The values of `state`, each leaf once, in its order. */
export function valuesOf(state: Bag): { rows: ValueRow[]; more: number } {
  const rows: ValueRow[] = [];
  let count = 0;
  const walk = (value: unknown, segments: readonly string[], inList: boolean) => {
    const list = Array.isArray(value);
    const children = list
      ? value.map((item, index) => [String(index), item] as const)
      : isBag(value)
        ? Object.entries(value)
        : [];
    if (children.length > 0) {
      // The name of a list's item is the heading of its other values, and is not said once more.
      const heads = inList && children.length > 1 ? namingKey(value) : null;
      for (const [key, child] of children) if (key !== heads) walk(child, [...segments, key], list);
      return;
    }
    count += 1;
    if (rows.length >= VALUES_SHOWN) return;
    const path = segments.map((one) => one.replace(/~/g, "~0").replace(/\//g, "~1")).join("/");
    rows.push({
      path: `/${path}`,
      heading: valueHeading(state, segments),
      saved: valueText(value),
    });
  };
  walk(state, [], false);
  return { rows, more: count - rows.length };
}

export interface DifferenceRow extends ValueRow {
  readonly change: ValueChange;
  readonly now: string | null;
}

/** The differing values Rust named, with both sides: `saved` is the saved `/state`, `now` the panel's. */
export function differencesOf(
  differences: readonly ValueDifference[],
  saved: unknown,
  now: unknown,
): DifferenceRow[] {
  return differences.map(({ path, change }) => {
    const [, ...segments] = parsePointer(path) ?? [];
    const side = change === "added" ? now : saved;
    return {
      path,
      change,
      heading: valueHeading(side, segments),
      saved: change === "added" ? null : valueText(getAt(saved, segments)),
      now: change === "removed" ? null : valueText(getAt(now, segments)),
    };
  });
}
