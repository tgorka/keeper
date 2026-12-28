/**
 * `graph.find`'s input rules, as keeper-graph's `find.rs` `parse` checks them, so the search panel
 * refuses what the graph module would refuse — and says why — before asking: at most
 * {@link MAX_FILTERS} entries per list filter, words of 1 to {@link MAX_TEXT} characters once
 * trimmed, tags in their canonical form (`keeper-graph-protocol` `tag::normalise`), property keys
 * a node's properties admit (`value::property_key`) with no `"` or `\`. The fixture drive
 * (`dev/river-fixture.ts`) checks its `graph.find` with the same rules.
 */
import type { GraphRiverPriority } from "@/lib/core/gen/operations";

/** The longest text searched for, in characters, once trimmed (`find.rs` `MAX_TEXT`). */
export const MAX_TEXT = 200;
/** The most entries each list filter takes (`find.rs` `MAX_FILTERS`). */
export const MAX_FILTERS = 16;
/** The most UTF-8 bytes a property key holds (`vocabulary.rs` `MAX_NAME_BYTES`). */
const MAX_NAME_BYTES = 256;

/** What a chip narrows to, in the order the chips stand. */
export const BANDS: GraphRiverPriority[] = ["high", "normal", "low"];
export const KINDS: { id: "Collection" | "Resource"; label: string }[] = [
  { id: "Collection", label: "Folders" },
  { id: "Resource", label: "Files" },
];

/** A text's length in characters (Unicode scalar values), as Rust's `chars().count()`. */
export function characters(text: string): number {
  return [...text].length;
}

/**
 * A tag's canonical text, or `null` when it is not a tag (`tag::normalise`): trimmed, leading `#`s
 * dropped, lowercased, interior whitespace folded to `-` (to nothing beside a `/`), empty `/`
 * segments collapsed; one with no letter or digit is not a tag.
 */
export function normaliseTag(tag: string): string | null {
  const trimmed = tag.trim().replace(/^#+/, "");
  let out = "";
  let pendingSpace = false;
  let afterSlash = false;
  for (const c of trimmed) {
    if (/\s/u.test(c)) {
      pendingSpace = true;
      continue;
    }
    if (c === "/") {
      if (out !== "" && !afterSlash) {
        out += "/";
        afterSlash = true;
      }
      pendingSpace = false;
      continue;
    }
    if (pendingSpace && out !== "" && !afterSlash) out += "-";
    pendingSpace = false;
    afterSlash = false;
    out += c.toLowerCase();
  }
  while (out.endsWith("/")) out = out.slice(0, -1);
  if (out === "" || !/[\p{Alphabetic}\p{N}]/u.test(out)) return null;
  return out;
}

/** A node's and an edge's structural fields and assertion metadata: never a property key. */
const STRUCTURAL = new Set([
  "id",
  "kind",
  "title",
  "description",
  "description_source_id",
  "lifecycle",
  "lifecycle_revision",
  "revision",
  "merged_into_id",
  "from_id",
  "to_id",
  "type",
  "text",
  "generated_at",
  "observed_at",
  "verified_at",
  "verified_by",
  "stale_after",
  "status",
]);

/**
 * Whether `key` is a property key a filter may name: `value::property_key` (not empty, at most
 * 256 bytes, no `$` first, no control character, not a structural field) with no `"` or `\`.
 */
export function filterKey(key: string): boolean {
  return (
    key !== "" &&
    new TextEncoder().encode(key).length <= MAX_NAME_BYTES &&
    !key.startsWith("$") &&
    !/\p{Cc}/u.test(key) &&
    !STRUCTURAL.has(key) &&
    !key.includes('"') &&
    !key.includes("\\")
  );
}

/** A `key=value` filter split at its first `=`, or why it is not one. */
export function parsePropertyFilter(
  pair: string,
): { ok: true; key: string; value: string } | { ok: false; sentence: string } {
  const at = pair.indexOf("=");
  if (at < 0) return { ok: false, sentence: "Write a property filter as key=value." };
  const key = pair.slice(0, at);
  if (key.trim() === "") {
    return { ok: false, sentence: "A property filter needs a key before “=”." };
  }
  if (!filterKey(key)) return { ok: false, sentence: `“${key}” is not a property key.` };
  return { ok: true, key, value: pair.slice(at + 1) };
}

/** A list filter after an entry was added, or as it was and why not. */
export interface Added {
  list: string[];
  notice: string | null;
}

function added(list: string[], entry: string, noun: string): Added {
  if (list.includes(entry)) return { list, notice: null };
  if (list.length >= MAX_FILTERS) return { list, notice: `At most ${MAX_FILTERS} ${noun}.` };
  return { list: [...list, entry], notice: null };
}

/** `tags` with `raw` in its canonical form. */
export function withTag(tags: string[], raw: string): Added {
  const tag = normaliseTag(raw);
  if (tag === null) return { list: tags, notice: `“${raw.trim()}” is not a tag.` };
  return added(tags, tag, "tags");
}

/** A tag input parsed into canonical text and whether a leading `-`, `!` or `−` negates it. */
export function parseTagInput(raw: string): { tag: string; exclude: boolean } | null {
  const trimmed = raw.trim();
  const exclude = /^[-!−]/.test(trimmed);
  const body = exclude ? trimmed.slice(1) : trimmed;
  const tag = normaliseTag(body);
  return tag === null ? null : { tag, exclude };
}

/** Included and excluded tag lists held together by a stone filter or search bar. */
export interface TagLists {
  tags: string[];
  excludedTags: string[];
}

export interface TagsAdded extends TagLists {
  notice: string | null;
}

/**
 * Add `raw` to `current`'s included or excluded tags. A leading `-`, `!` or `−` (or `forceExclude`)
 * adds it as excluded; moving a tag to the opposite polarity removes it from the other list.
 */
export function addTagFilter(current: TagLists, raw: string, forceExclude?: boolean): TagsAdded {
  const parsed =
    forceExclude === undefined
      ? parseTagInput(raw)
      : (() => {
          const tag = normaliseTag(raw);
          return tag === null ? null : { tag, exclude: forceExclude };
        })();
  if (parsed === null) return { ...current, notice: `“${raw.trim()}” is not a tag.` };
  const { tag, exclude } = parsed;
  if (exclude) {
    const next = added(current.excludedTags, tag, "excluded tags");
    if (next.notice !== null) return { ...current, notice: next.notice };
    const tags = current.tags.includes(tag) ? current.tags.filter((t) => t !== tag) : current.tags;
    return { tags, excludedTags: next.list, notice: null };
  }
  const next = added(current.tags, tag, "tags");
  if (next.notice !== null) return { ...current, notice: next.notice };
  const excludedTags = current.excludedTags.includes(tag)
    ? current.excludedTags.filter((t) => t !== tag)
    : current.excludedTags;
  return { tags: next.list, excludedTags, notice: null };
}

/** Switch `tag` between included and excluded, checking `MAX_FILTERS` on the destination list. */
export function toggleTagFilter(current: TagLists, tag: string, fromExcluded: boolean): TagsAdded {
  if (fromExcluded) {
    const next = added(current.tags, tag, "tags");
    if (next.notice !== null) return { ...current, notice: next.notice };
    return {
      tags: next.list,
      excludedTags: current.excludedTags.filter((t) => t !== tag),
      notice: null,
    };
  }
  const next = added(current.excludedTags, tag, "excluded tags");
  if (next.notice !== null) return { ...current, notice: next.notice };
  return {
    tags: current.tags.filter((t) => t !== tag),
    excludedTags: next.list,
    notice: null,
  };
}

/** Remove `tag` from the included or excluded tag list. */
export function removeTagFilter(current: TagLists, tag: string, fromExcluded: boolean): TagLists {
  return fromExcluded
    ? { tags: current.tags, excludedTags: current.excludedTags.filter((t) => t !== tag) }
    : { tags: current.tags.filter((t) => t !== tag), excludedTags: current.excludedTags };
}

/**
 * What {@link withProperty} is with `raw`'s key whole: `status` is `okf:status` where the drives
 * have that, as a query reads it. `called` asks them; what is no pair, or is whole, asks nothing.
 */
export function withNamedProperty(
  properties: () => string[],
  raw: string,
  called: (written: string) => Promise<readonly string[]>,
): Added | Promise<Added> {
  const pair = raw.trim();
  const [key] = pair.split("=", 1);
  if (key === pair || key.trim() === "" || key.includes(":"))
    return withProperty(properties(), pair);
  return called(key).then((names) => {
    if (names.length < 2) {
      return withProperty(properties(), (names[0] ?? key) + pair.slice(key.length));
    }
    const all = names.map((name) => `“${name}”`).join(" or ");
    return { list: properties(), notice: `“${key}” could be ${all}: write the one you mean.` };
  });
}

/** `properties` with `raw`, a `key=value` pair. */
export function withProperty(properties: string[], raw: string): Added {
  const parsed = parsePropertyFilter(raw.trim());
  if (!parsed.ok) return { list: properties, notice: parsed.sentence };
  return added(properties, `${parsed.key}=${parsed.value}`, "property filters");
}
