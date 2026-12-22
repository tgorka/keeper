/**
 * What the current stone lists (journey E02-REQ-27 … E02-REQ-29; RJ/AD-3, RJ/AD-11): `graph.find`
 * over the map's drives ({@link Atlas.search}), in two modes —
 *
 * - **Search**: the search field's words over the stone, what is under it or every drive, narrowed by
 *   the filter chips, 150 ms after the last keystroke; results wait for the next keystroke when a
 *   watch tick arrives (EXPERIENCE.md › State patterns);
 * - **Entries**: the stone's own members in order, 100 a page, the next page fetched by `after`
 *   as the list nears its end; a watch tick re-reads the first page.
 *
 * Answers land in order: a first page asked later wins over one asked earlier, and a first page
 * (a new question, a tick, Retry) drops any next page still in flight. What `graph.find` would
 * refuse (`find-rules.ts`) is never asked: the stone says why in one sentence.
 */
import { useCallback, useEffect, useRef, useState } from "react";
import type { GraphRiverPriority, GraphRiverStoneVm } from "@/lib/core/gen/operations";
import type { Atlas, AtlasQuestion, FinderHit } from "./atlas";
import { characters, MAX_FILTERS, MAX_TEXT, normaliseTag, parsePropertyFilter } from "./find-rules";
import { LINKS_TO } from "./river-edges";
import { sentenceOf } from "./use-inspector";
import type { RiverTick } from "./use-river";

/** Hits a page holds: `graphFindPage`. */
export const FIND_PAGE = 100;
/** The pause after a keystroke before a search runs. */
export const SEARCH_DEBOUNCE_MS = 150;

export type FinderMode = "search" | "entries";

export interface Filters {
  /** Only nodes an `okf:links_to` edge ends on. */
  incoming: boolean;
  priorities: GraphRiverPriority[];
  tags: string[];
  kind: string | null;
  /** `key=value` pairs. */
  properties: string[];
}

export const NO_FILTERS: Filters = {
  incoming: false,
  priorities: [],
  tags: [],
  kind: null,
  properties: [],
};

export function filtered(filters: Filters): boolean {
  return (
    filters.incoming ||
    filters.priorities.length > 0 ||
    filters.tags.length > 0 ||
    filters.kind !== null ||
    filters.properties.length > 0
  );
}

export type { FinderHit } from "./atlas";

interface Results {
  status: "idle" | "loading" | "ready" | "failed";
  hits: FinderHit[];
  count: number;
  next: string | null;
  error: string | null;
  /** Which drives could not answer, in one sentence, beside the results of the others. */
  partial: string | null;
  /** What these results answer: a later answer for another question is dropped. */
  key: string;
}

const EMPTY: Results = {
  status: "idle",
  hits: [],
  count: 0,
  next: null,
  error: null,
  partial: null,
  key: "",
};

/**
 * Search / filter scope (0.14.2 E04-REQ-06):
 * - `"collection"`: strict direct children whose parent is the current stone (`parent === focus`);
 * - `"subtree"`: all descendants under the current stone;
 * - `"drive"`: every drive on the map.
 *
 * Until the person picks one, the root is searched whole and any other stone in its own members.
 */
export type SearchScope = "drive" | "collection" | "subtree";

export interface Finder {
  mode: FinderMode;
  text: string;
  scope: SearchScope;
  filters: Filters;
  sort: string;
  /** Whether a search query or any filter chip is active (shown directly on the map, 0.14.2). */
  searching: boolean;
  results: Results;
  /** Why the words or a filter were not asked, in one sentence, or `null`. */
  notice: string | null;
  setText(text: string): void;
  setScope(scope: SearchScope): void;
  setFilters(filters: Filters): void;
  /** Add a `#tag` filter, in its canonical form; say why when it is not one. */
  addTag(raw: string): void;
  /** Add a `key=value` filter; say why when it is not one. */
  addProperty(raw: string): void;
  setSort(sort: string): void;
  /** Reset the filters (the words stay). */
  reset(): void;
  /** Clear both search words and filters, returning to the normal map. */
  clearSearch(): void;
  loadMore(): void;
  retry(): void;
  /** Reload the first page from scratch (e.g. after creating, renaming or deleting an item). */
  refresh(): void;
}

/**
 * A cursor belongs to a specific first page. Switching questions, clearing a filter, or
 * refreshing the replica retires the entire chain, including an outstanding append.
 */
function usePages(atlas: Atlas | null, question: AtlasQuestion | null, refresh: number) {
  const [results, setResults] = useState<Results>(EMPTY);
  const generation = useRef(0);
  const pending = useRef(false);
  const key = question === null ? "" : JSON.stringify(question);
  const ask = useCallback(
    async (input: AtlasQuestion, page: number) => {
      if (atlas === null) return;
      pending.current = true;
      try {
        const output = await atlas.search(input);
        if (generation.current !== page) return;
        setResults((previous) => {
          if (input.after != null && (previous.key !== key || previous.next !== input.after))
            return previous;
          const items = input.after == null ? [] : previous.hits;
          const seen = new Set(items.map((hit) => hit.node.id));
          const merged = [...items];
          for (const hit of output.hits) {
            if (seen.has(hit.node.id)) continue;
            merged.push(hit);
            seen.add(hit.node.id);
          }
          return {
            status: "ready",
            hits: merged,
            count: output.next === null ? merged.length : output.count,
            next: output.next,
            error: null,
            partial:
              output.failed.length === 0
                ? null
                : `keeper could not read ${output.failed.join(", ")} here.`,
            key,
          };
        });
      } catch (error) {
        if (generation.current !== page) return;
        setResults((previous) => ({
          ...(input.after == null ? EMPTY : previous),
          status: "failed",
          error: sentenceOf(error, "keeper could not search this drive."),
          key,
        }));
      } finally {
        if (generation.current === page) pending.current = false;
      }
    },
    [atlas, key],
  );

  // A page of folders is legitimate. A cursor, including one after an empty page, is
  // authoritative about whether more results can be read.
  // biome-ignore lint/correctness/useExhaustiveDependencies: key contains every field of question. An entries refresh invalidates its cursor.
  useEffect(() => {
    const page = ++generation.current;
    pending.current = false;
    if (question === null) {
      setResults(EMPTY);
      return;
    }
    setResults((previous) => ({
      ...(previous.key === key ? previous : EMPTY),
      key,
      status: "loading",
      error: null,
      next: null,
    }));
    const timer =
      question.text == null ? null : setTimeout(() => void ask(question, page), SEARCH_DEBOUNCE_MS);
    if (timer === null) void ask(question, page);
    return () => {
      if (timer !== null) clearTimeout(timer);
      generation.current++;
    };
  }, [key, refresh, ask]);

  const loadMore = useCallback(() => {
    if (
      pending.current ||
      question === null ||
      results.key !== key ||
      results.next === null ||
      results.status !== "ready"
    )
      return;
    void ask({ ...question, after: results.next }, generation.current);
  }, [ask, key, question, results.key, results.next, results.status]);

  const retry = () => {
    if (results.partial !== null) atlas?.forget();
    if (results.partial !== null && results.status === "ready") {
      reloadFromStart();
      return;
    }
    if (pending.current || question === null || results.key !== key) return;
    setResults({ ...results, status: "loading", error: null });
    void ask(
      results.next === null ? question : { ...question, after: results.next },
      generation.current,
    );
  };
  const reloadFromStart = () => {
    if (question === null) return;
    generation.current++;
    pending.current = false;
    setResults({ ...EMPTY, key, status: "loading" });
    void ask(question, generation.current);
  };
  // Never paint a previous folder or query while waiting for the effect to run.
  const current: Results = results.key === key ? results : { ...EMPTY, key, status: "loading" };
  return { results: current, loadMore, retry, refresh: reloadFromStart };
}

/** The current stone's list: its members, or what the search finds. */
export function useFinder(
  atlas: Atlas | null,
  stone: GraphRiverStoneVm | null,
  hidden: readonly string[],
  tick: RiverTick,
): Finder {
  const [text, setTextState] = useState("");
  const [picked, setScope] = useState<SearchScope | null>(null);
  const [filters, setFilters] = useState<Filters>(NO_FILTERS);
  const [searchSort, setSearchSort] = useState("title");
  const [order, setOrder] = useState({ key: "", value: "order" });
  const [notice, setNotice] = useState<string | null>(null);
  const orderKey = JSON.stringify([stone?.node.id, stone?.view.sort]);
  const entriesSort = order.key === orderKey ? order.value : (stone?.view.sort ?? "order");
  const root = stone === null || atlas === null || atlas.isRoot(stone.node.id);
  const scope = picked ?? (root ? "drive" : "collection");
  const trimmed = text.trim();
  const tooLong = characters(trimmed) > MAX_TEXT;
  const searching = trimmed !== "" || filtered(filters);
  const mode: FinderMode = searching ? "search" : "entries";

  // Keep the loaded entries while filtering. Clear can restore the exact page and offset.
  // The current stone lists all direct members (both sub-collections and files), so browsing and
  // filtering cover the whole collection uniformly.
  const list: AtlasQuestion | null =
    stone !== null && stone.entries + stone.collections > 0
      ? { collection: stone.node.id, direct: true, limit: FIND_PAGE, sort: entriesSort, hidden }
      : null;
  const question: AtlasQuestion | null =
    stone !== null && searching && !tooLong ? { limit: FIND_PAGE, sort: searchSort, hidden } : null;
  if (question !== null) {
    if (trimmed !== "") question.text = trimmed;
    if (scope !== "drive" && stone !== null) {
      question.collection = stone.node.id;
      question.direct = scope === "collection";
    }
    if (filters.incoming) question.incoming = [LINKS_TO];
    if (filters.priorities.length > 0) question.priorities = filters.priorities;
    if (filters.tags.length > 0) question.tags = filters.tags;
    if (filters.kind !== null) question.kind = filters.kind;
    if (filters.properties.length > 0) question.properties = filters.properties;
  }
  const files = usePages(atlas, list, tick.seq);
  const matches = usePages(atlas, question, 0);
  return {
    mode,
    text,
    scope,
    filters,
    sort: mode === "entries" ? entriesSort : searchSort,
    searching,
    ...(mode === "entries" ? files : matches),
    notice: tooLong && mode === "search" ? `Search for at most ${MAX_TEXT} characters.` : notice,
    setText: setTextState,
    setScope,
    setFilters: (next) => {
      setNotice(null);
      setFilters(next);
    },
    addTag: (raw) => {
      const tag = normaliseTag(raw);
      if (tag === null) {
        setNotice(`“${raw.trim()}” is not a tag.`);
        return;
      }
      if (filters.tags.includes(tag)) {
        setNotice(null);
        return;
      }
      if (filters.tags.length >= MAX_FILTERS) {
        setNotice(`At most ${MAX_FILTERS} tags.`);
        return;
      }
      setNotice(null);
      setFilters({ ...filters, tags: [...filters.tags, tag] });
    },
    addProperty: (raw) => {
      const parsed = parsePropertyFilter(raw.trim());
      if (!parsed.ok) {
        setNotice(parsed.sentence);
        return;
      }
      const pair = `${parsed.key}=${parsed.value}`;
      if (filters.properties.includes(pair)) {
        setNotice(null);
        return;
      }
      if (filters.properties.length >= MAX_FILTERS) {
        setNotice(`At most ${MAX_FILTERS} property filters.`);
        return;
      }
      setNotice(null);
      setFilters({ ...filters, properties: [...filters.properties, pair] });
    },
    setSort: (sort) =>
      mode === "entries" ? setOrder({ key: orderKey, value: sort }) : setSearchSort(sort),
    reset: () => {
      setNotice(null);
      setFilters(NO_FILTERS);
    },
    clearSearch: () => {
      setScope(null);
      setNotice(null);
      setTextState("");
      setFilters(NO_FILTERS);
    },
  };
}
