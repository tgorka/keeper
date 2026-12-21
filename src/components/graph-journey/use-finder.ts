/**
 * The search panel's data (journey E02-REQ-27 … E02-REQ-29; RJ/AD-3, RJ/AD-11): `graph.find`
 * through `CoreClient`, in two modes —
 *
 * - **Search**: the header field's words over the drive or the focus collection, narrowed by the
 *   filter chips, 150 ms after the last keystroke; results wait for the next keystroke when a watch
 *   tick arrives (EXPERIENCE.md › State patterns);
 * - **Entries**: a collection's own members in order, 100 a page, the next page fetched by `after`
 *   as the list nears its end; a watch tick re-reads the first page.
 *
 * Answers land in order: a first page asked later wins over one asked earlier, and a first page
 * (a new question, a tick, Retry) drops any next page still in flight. What `graph.find` would
 * refuse (`find-rules.ts`) is never asked: the panel says why in one sentence. A drive change
 * forgets the old drive's collection, scope and filters.
 */
import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { type CoreClient, coreClient } from "@/lib/core";
import type {
  DomainVm,
  GraphFindInput,
  GraphFindOutput,
  GraphRiverNodeVm,
  GraphRiverPriority,
  GraphRiverStoneVm,
} from "@/lib/core/gen/operations";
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

/** One hit with where it sits: its collection and the path from the root to it. */
export interface FinderHit {
  node: GraphRiverNodeVm;
  incoming: number;
  fileExtension?: string | null;
  collection: GraphRiverNodeVm | null;
  path: GraphRiverNodeVm[];
}

export function hitsOf(output: GraphFindOutput): FinderHit[] {
  return output.groups.flatMap((group) =>
    group.hits.map((hit) => ({
      node: hit.node,
      incoming: hit.incoming,
      fileExtension: hit.file_extension,
      collection: group.collection ?? null,
      path: group.path,
    })),
  );
}

interface Results {
  status: "idle" | "loading" | "ready" | "failed";
  hits: FinderHit[];
  count: number;
  next: string | null;
  error: string | null;
  /** What these results answer: a later answer for another question is dropped. */
  key: string;
}

const EMPTY: Results = {
  status: "idle",
  hits: [],
  count: 0,
  next: null,
  error: null,
  key: "",
};

/**
 * Search / filter scope (0.14.2 E04-REQ-06):
 * - `"collection"`: strict direct children whose parent is the current stone (`parent === focus`);
 * - `"subtree"`: all descendants under the current stone;
 * - `"drive"`: the whole drive.
 */
export type SearchScope = "drive" | "collection" | "subtree";

export interface Finder {
  open: boolean;
  mode: FinderMode;
  text: string;
  scope: SearchScope;
  filters: Filters;
  sort: string;
  /** Whether a search query or any filter chip is active (shown directly on the map, 0.14.2). */
  searching: boolean;
  /** The collection Entries lists. */
  entriesOf: GraphRiverNodeVm | null;
  results: Results;
  /** Why the words or a filter were not asked, in one sentence, or `null`. */
  notice: string | null;
  setOpen(open: boolean): void;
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
  /** List `collection`'s entries. */
  openEntries(collection: GraphRiverNodeVm): void;
  /** Entries follows the map: a travel lists the new focus. */
  follow(collection: GraphRiverNodeVm): void;
  loadMore(): void;
  retry(): void;
  /** Reload the first page from scratch (e.g. after creating, renaming or deleting an item). */
  refresh(): void;
}

/**
 * A cursor belongs to a specific first page. Switching questions, clearing a filter, or
 * refreshing the replica retires the entire chain, including an outstanding append.
 */
function usePages(question: GraphFindInput | null, refresh: number, leaves: number | null) {
  const client = useMemo<CoreClient>(() => coreClient(), []);
  const [results, setResults] = useState<Results>(EMPTY);
  const generation = useRef(0);
  const pending = useRef(false);
  const key = question === null ? "" : JSON.stringify(question);
  const ask = useCallback(
    async (input: GraphFindInput, page: number) => {
      pending.current = true;
      try {
        const output = await client.call("graph.find", input);
        if (generation.current !== page) return;
        const hits = hitsOf(output);
        const batch = leaves === null ? hits : hits.filter((hit) => hit.node.kind !== "Collection");
        setResults((previous) => {
          if (input.after != null && (previous.key !== key || previous.next !== input.after))
            return previous;
          const items = input.after == null ? [] : previous.hits;
          const seen = new Set(items.map((hit) => hit.node.id));
          const merged = [...items];
          for (const hit of batch) {
            if (seen.has(hit.node.id)) continue;
            merged.push(hit);
            seen.add(hit.node.id);
          }
          return {
            status: "ready",
            hits: merged,
            // graph.find counts folders too. The frame counts direct leaves independently.
            count:
              leaves === null
                ? output.count
                : output.next == null
                  ? merged.length
                  : Math.max(leaves, merged.length),
            next: output.next ?? null,
            error: null,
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
    [client, key, leaves],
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

/** Journey owns one on-map list. Chart retains its independent, foldable panel. */
export function useFinder(
  domain: DomainVm | null,
  focus: GraphRiverNodeVm | null,
  root: boolean,
  tick: RiverTick,
  journey: GraphRiverStoneVm | null,
): Finder {
  const domainKey = domain === null ? null : `${domain.server} ${domain.domain}`;
  const [panelOpen, setOpen] = useState(false);
  const [panelMode, setMode] = useState<FinderMode>("entries");
  const [text, setTextState] = useState("");
  const [scope, setScope] = useState<SearchScope>("collection");
  const [filters, setFilters] = useState<Filters>(NO_FILTERS);
  const [searchSort, setSearchSort] = useState("title");
  const [order, setOrder] = useState({ key: "", value: "order" });
  const [entries, setEntries] = useState<{ node: GraphRiverNodeVm; domain: string | null } | null>(
    null,
  );
  const [notice, setNotice] = useState<string | null>(null);
  const open = journey === null && panelOpen;
  const entriesOf = journey?.node ?? (entries?.domain === domainKey ? entries.node : null);
  const orderKey =
    journey === null ? "chart" : JSON.stringify([domainKey, journey.node.id, journey.view.sort]);
  const entriesSort = order.key === orderKey ? order.value : (journey?.view.sort ?? "order");
  const searchIn = focus === null || (journey === null && root) ? "drive" : scope;
  const trimmed = text.trim();
  const tooLong = characters(trimmed) > MAX_TEXT;
  const searching = trimmed !== "" || filtered(filters);
  const mode = journey === null ? panelMode : searching ? "search" : "entries";
  const [lastDomain, setLastDomain] = useState(domainKey);
  if (lastDomain !== domainKey) {
    setLastDomain(domainKey);
    setEntries(null);
    setScope("collection");
    setFilters(NO_FILTERS);
    setTextState("");
    setNotice(null);
    setMode("entries");
  }

  const target = domain === null ? null : { server: domain.server, domain: domain.domain };
  // Keep the loaded entries while filtering. Clear can restore the exact page and offset.
  // In Journey mode, the current stone lists all direct members (both sub-collections and files),
  // so browsing and filtering cover the whole collection uniformly.
  const list =
    target !== null &&
    entriesOf !== null &&
    (journey !== null ? journey.entries + journey.collections > 0 : open && mode === "entries")
      ? {
          target,
          collection: entriesOf.id,
          ...(journey !== null && { direct: true }),
          limit: FIND_PAGE,
          sort: entriesSort,
        }
      : null;
  const question: GraphFindInput | null =
    target !== null && focus !== null && searching && !tooLong && mode === "search"
      ? { target, limit: FIND_PAGE, sort: searchSort }
      : null;
  if (question !== null) {
    if (trimmed !== "") question.text = trimmed;
    if (searchIn !== "drive" && focus !== null) {
      question.collection = focus.id;
      question.direct = searchIn === "collection";
    }
    if (filters.incoming) question.incoming = [LINKS_TO];
    if (filters.priorities.length > 0) question.priorities = filters.priorities;
    if (filters.tags.length > 0) question.tags = filters.tags;
    if (filters.kind !== null) question.kind = filters.kind;
    if (filters.properties.length > 0) question.properties = filters.properties;
  }
  const files = usePages(list, tick.seq, null);
  const matches = usePages(question, 0, null);
  return {
    open,
    mode,
    text,
    scope: searchIn,
    filters,
    sort: mode === "entries" ? entriesSort : searchSort,
    searching,
    entriesOf,
    ...(mode === "entries" ? files : matches),
    notice: tooLong && mode === "search" ? `Search for at most ${MAX_TEXT} characters.` : notice,
    setOpen,
    setText: (next) => {
      setTextState(next);
      if (next.trim() !== "") {
        setMode("search");
        if (journey === null) setOpen(true);
      }
    },
    setScope,
    setFilters: (next) => {
      setNotice(null);
      setFilters(next);
      if (filtered(next)) setMode("search");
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
      setMode("search");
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
      setMode("search");
      setFilters({ ...filters, properties: [...filters.properties, pair] });
    },
    setSort: (sort) =>
      mode === "entries" ? setOrder({ key: orderKey, value: sort }) : setSearchSort(sort),
    reset: () => {
      setNotice(null);
      setFilters(NO_FILTERS);
    },
    clearSearch: () => {
      if (journey !== null) {
        setScope("collection");
        setMode("entries");
      }
      setNotice(null);
      setTextState("");
      setFilters(NO_FILTERS);
    },
    openEntries: (collection) => {
      setEntries({ node: collection, domain: domainKey });
      setMode("entries");
      setOpen(true);
    },
    follow: (collection) => setEntries({ node: collection, domain: domainKey }),
  };
}
