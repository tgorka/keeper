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
  collection: GraphRiverNodeVm | null;
  path: GraphRiverNodeVm[];
}

export function hitsOf(output: GraphFindOutput): FinderHit[] {
  return output.groups.flatMap((group) =>
    group.hits.map((hit) => ({
      node: hit.node,
      incoming: hit.incoming,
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
  /** Which mode asked: a search keeps its hits while the next words load, nothing else does. */
  mode: FinderMode | null;
}

const EMPTY: Results = {
  status: "idle",
  hits: [],
  count: 0,
  next: null,
  error: null,
  key: "",
  mode: null,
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
}

/** The search panel over `domain`; `focus` is the collection "Search in" may narrow to. */
export function useFinder(
  domain: DomainVm | null,
  focus: GraphRiverNodeVm | null,
  root: boolean,
  tick: RiverTick,
): Finder {
  const client = useMemo<CoreClient>(() => coreClient(), []);
  const domainKey = domain === null ? null : `${domain.server} ${domain.domain}`;
  const [open, setOpen] = useState(false);
  const [mode, setMode] = useState<FinderMode>("entries");
  const [text, setTextState] = useState("");
  // 0.14.2 E04-REQ-06: default filtering/search scope to the current stone as parent.
  const [scope, setScope] = useState<SearchScope>("collection");
  const [filters, setFilters] = useState<Filters>(NO_FILTERS);
  const [searchSort, setSearchSort] = useState("title");
  const [entriesSort, setEntriesSort] = useState("order");
  // The collection Entries lists, with the drive it belongs to: never asked of another drive.
  const [entries, setEntries] = useState<{ node: GraphRiverNodeVm; domain: string | null } | null>(
    null,
  );
  const [results, setResults] = useState<Results>(EMPTY);
  const [retries, setRetries] = useState(0);
  const [notice, setNotice] = useState<string | null>(null);
  const latestKey = useRef("");
  /** Bumped by every first page asked: an answer to an older one, or a next page of it, drops. */
  const firstPage = useRef(0);
  /** The first page a next page is in flight for, or `null`. */
  const moreFor = useRef<number | null>(null);
  const entriesOf = entries !== null && entries.domain === domainKey ? entries.node : null;
  // At the root there is no sub-collection to narrow to unless the person stands inside one.
  const searchIn: SearchScope = root || focus === null ? "drive" : scope;
  const focusId = focus?.id ?? null;

  const trimmed = text.trim();
  const tooLong = characters(trimmed) > MAX_TEXT;
  const hasActiveFilters = filtered(filters);
  const searching = (trimmed !== "" && !tooLong) || hasActiveFilters;

  // Another drive: the old one's collection, scope and filters mean nothing there.
  const lastDomain = useRef(domainKey);
  useEffect(() => {
    if (lastDomain.current === domainKey) return;
    lastDomain.current = domainKey;
    setEntries(null);
    setScope("collection");
    setFilters(NO_FILTERS);
    setNotice(null);
  }, [domainKey]);

  /** The question asked now, as `graph.find`'s first page input, or `null` when none is. */
  const question = useMemo<GraphFindInput | null>(() => {
    if (domain === null) return null;
    const target = { server: domain.server, domain: domain.domain };
    // Active search or filters run even when the right side panel is folded, because results
    // render directly inside the river map (0.14.2 E04-REQ-07).
    if (mode === "search" || searching) {
      if ((trimmed === "" && !hasActiveFilters) || tooLong) return null;
      // The focus as it is now: a travel narrows the next search to the new current stone.
      // Server-side `direct` enforces depth-1 (`collection`) vs full subtree (`subtree`) in SQL
      // so `count` and pagination stay exact (0.14.2 E04-REQ-06, review M4).
      const within = searchIn === "drive" ? null : focusId;
      const input: GraphFindInput = { target, limit: FIND_PAGE, sort: searchSort };
      if (trimmed !== "") input.text = trimmed;
      if (within !== null) {
        input.collection = within;
        input.direct = searchIn === "collection";
      }
      if (filters.incoming) input.incoming = [LINKS_TO];
      if (filters.priorities.length > 0) input.priorities = filters.priorities;
      if (filters.tags.length > 0) input.tags = filters.tags;
      if (filters.kind !== null) input.kind = filters.kind;
      if (filters.properties.length > 0) input.properties = filters.properties;
      return input;
    }
    if (!open) return null;
    if (entriesOf === null) return null;
    return { target, collection: entriesOf.id, limit: FIND_PAGE, sort: entriesSort };
  }, [
    domain,
    open,
    mode,
    searching,
    entriesOf,
    entriesSort,
    trimmed,
    tooLong,
    hasActiveFilters,
    searchIn,
    focusId,
    filters,
    searchSort,
  ]);
  const key = question === null ? "" : JSON.stringify(question);

  const ask = useCallback(
    async (input: GraphFindInput, append: boolean) => {
      const asked = JSON.stringify({ ...input, after: undefined });
      if (!append) firstPage.current += 1;
      const page = firstPage.current;
      const current = () => latestKey.current === asked && page === firstPage.current;
      try {
        const output = await client.call("graph.find", input);
        if (!current()) return;
        const hits = hitsOf(output);
        setResults((r) => {
          // A next page lands only on the page it follows.
          if (append && (r.key !== asked || r.next !== input.after)) return r;
          return {
            status: "ready",
            hits: append ? [...r.hits, ...hits] : hits,
            count: output.count,
            next: output.next ?? null,
            error: null,
            key: asked,
            mode:
              input.text == null &&
              input.kind == null &&
              (input.tags?.length ?? 0) === 0 &&
              (input.priorities?.length ?? 0) === 0 &&
              (input.incoming?.length ?? 0) === 0 &&
              (input.properties?.length ?? 0) === 0
                ? "entries"
                : "search",
          };
        });
      } catch (error) {
        if (!current()) return;
        setResults((r) => ({
          ...r,
          status: "failed",
          next: append ? r.next : null,
          error: sentenceOf(error, "keeper could not search this drive."),
          key: asked,
        }));
      }
    },
    [client],
  );

  // A new question: Entries asks at once, a search after the debounce. `question` changes exactly
  // when `key` does; `retries` asks the same question again.
  // biome-ignore lint/correctness/useExhaustiveDependencies: see above.
  useEffect(() => {
    latestKey.current = key;
    if (question === null) {
      setResults(EMPTY);
      return;
    }
    // Words refined keep the last hits until the new ones land; another list starts empty, so
    // entries never stand in for search results (or another collection's entries).
    setResults((r) =>
      question.text != null && r.mode === "search"
        ? { ...r, status: "loading", error: null }
        : { ...EMPTY, status: "loading" },
    );
    if (question.text == null) {
      void ask(question, false);
      return;
    }
    const timer = setTimeout(() => void ask(question, false), SEARCH_DEBOUNCE_MS);
    return () => clearTimeout(timer);
  }, [key, ask, retries]);

  // A watch tick re-reads Entries' first page; a search waits for the next keystroke.
  const lastTick = useRef(tick.seq);
  // biome-ignore lint/correctness/useExhaustiveDependencies: only a tick re-reads here.
  useEffect(() => {
    if (tick.seq === lastTick.current) return;
    lastTick.current = tick.seq;
    if (question !== null && mode === "entries") void ask(question, false);
  }, [tick.seq]);

  const loadMore = useCallback(() => {
    if (question === null || results.next == null || results.key !== key) return;
    // One next page at a time for each first page; a new first page frees the lock.
    if (moreFor.current === firstPage.current) return;
    const page = firstPage.current;
    moreFor.current = page;
    void ask({ ...question, after: results.next }, true).finally(() => {
      if (moreFor.current === page) moreFor.current = null;
    });
  }, [ask, question, results.next, results.key, key]);

  return {
    open,
    mode,
    text,
    scope: searchIn,
    filters,
    sort: mode === "entries" ? entriesSort : searchSort,
    searching,
    entriesOf,
    results,
    notice: tooLong && mode === "search" ? `Search for at most ${MAX_TEXT} characters.` : notice,
    setOpen,
    setText: (next) => {
      setTextState(next);
      if (next.trim() !== "") {
        setMode("search");
        setOpen(true);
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
    setSort: (sort) => (mode === "entries" ? setEntriesSort(sort) : setSearchSort(sort)),
    reset: () => {
      setNotice(null);
      setFilters(NO_FILTERS);
    },
    clearSearch: () => {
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
    loadMore,
    retry: () => setRetries((n) => n + 1),
  };
}
