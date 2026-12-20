/**
 * The search panel's data (journey E02-REQ-27 … E02-REQ-29; RJ/AD-3, RJ/AD-11): `graph.find`
 * through `CoreClient`, in two modes —
 *
 * - **Search**: the header field's words over the drive or the focus collection, narrowed by the
 *   filter chips, 150 ms after the last keystroke; results wait for the next keystroke when a watch
 *   tick arrives (EXPERIENCE.md › State patterns);
 * - **Entries**: a collection's own members in order, 100 a page, the next page fetched by `after`
 *   as the list nears its end; a watch tick re-reads the first page.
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

export type SearchScope = "drive" | "collection";

export interface Finder {
  open: boolean;
  mode: FinderMode;
  text: string;
  scope: SearchScope;
  filters: Filters;
  sort: string;
  /** The collection Entries lists. */
  entriesOf: GraphRiverNodeVm | null;
  results: Results;
  setOpen(open: boolean): void;
  setText(text: string): void;
  setScope(scope: SearchScope): void;
  setFilters(filters: Filters): void;
  setSort(sort: string): void;
  /** Reset the filters (the words stay). */
  reset(): void;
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
  const [open, setOpen] = useState(false);
  const [mode, setMode] = useState<FinderMode>("entries");
  const [text, setTextState] = useState("");
  const [scope, setScope] = useState<SearchScope>("drive");
  const [filters, setFilters] = useState<Filters>(NO_FILTERS);
  const [searchSort, setSearchSort] = useState("title");
  const [entriesSort, setEntriesSort] = useState("order");
  const [entriesOf, setEntriesOf] = useState<GraphRiverNodeVm | null>(null);
  const [results, setResults] = useState<Results>(EMPTY);
  const [retries, setRetries] = useState(0);
  const latestKey = useRef("");
  // At the root there is no collection to narrow to: "Search in" reads the drive.
  const searchIn: SearchScope = root || focus === null ? "drive" : scope;
  const focusId = focus?.id ?? null;

  const trimmed = text.trim();

  /** The question asked now, as `graph.find`'s first page input, or `null` when none is. */
  const question = useMemo<GraphFindInput | null>(() => {
    if (domain === null || !open) return null;
    const target = { server: domain.server, domain: domain.domain };
    if (mode === "entries") {
      if (entriesOf === null) return null;
      return { target, collection: entriesOf.id, limit: FIND_PAGE, sort: entriesSort };
    }
    if (trimmed === "") return null;
    // The focus as it is now: a travel narrows the next search to the new collection.
    const within = searchIn === "collection" ? focusId : null;
    const input: GraphFindInput = { target, text: trimmed, limit: FIND_PAGE, sort: searchSort };
    if (within !== null) input.collection = within;
    if (filters.incoming) input.incoming = [LINKS_TO];
    if (filters.priorities.length > 0) input.priorities = filters.priorities;
    if (filters.tags.length > 0) input.tags = filters.tags;
    if (filters.kind !== null) input.kind = filters.kind;
    if (filters.properties.length > 0) input.properties = filters.properties;
    return input;
  }, [domain, open, mode, entriesOf, entriesSort, trimmed, searchIn, focusId, filters, searchSort]);
  const key = question === null ? "" : JSON.stringify(question);

  const ask = useCallback(
    async (input: GraphFindInput, append: boolean) => {
      const asked = JSON.stringify({ ...input, after: undefined });
      try {
        const output = await client.call("graph.find", input);
        if (latestKey.current !== asked) return;
        setResults((r) => ({
          status: "ready",
          hits: append ? [...r.hits, ...hitsOf(output)] : hitsOf(output),
          count: output.count,
          next: output.next ?? null,
          error: null,
          key: asked,
          mode: input.text == null ? "entries" : "search",
        }));
      } catch (error) {
        if (latestKey.current !== asked) return;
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

  const loading = useRef(false);
  const loadMore = useCallback(() => {
    if (question === null || results.next == null || loading.current) return;
    if (results.key !== key) return;
    loading.current = true;
    void ask({ ...question, after: results.next }, true).finally(() => {
      loading.current = false;
    });
  }, [ask, question, results.next, results.key, key]);

  return {
    open,
    mode,
    text,
    scope: searchIn,
    filters,
    sort: mode === "entries" ? entriesSort : searchSort,
    entriesOf,
    results,
    setOpen,
    setText: (next) => {
      setTextState(next);
      if (next.trim() !== "") {
        setMode("search");
        setOpen(true);
      }
    },
    setScope,
    setFilters,
    setSort: (sort) => (mode === "entries" ? setEntriesSort(sort) : setSearchSort(sort)),
    reset: () => setFilters(NO_FILTERS),
    openEntries: (collection) => {
      setEntriesOf(collection);
      setMode("entries");
      setOpen(true);
    },
    follow: (collection) => setEntriesOf(collection),
    loadMore,
    retry: () => setRetries((n) => n + 1),
  };
}
