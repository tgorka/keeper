/**
 * What the current stone lists (journey E02-REQ-27 … E02-REQ-29; RJ/AD-3, RJ/AD-11): `graph.find`
 * over the map's drives ({@link Atlas.search}), in two modes —
 *
 * - **Search**: the words of the stone's own filter field over the stone, what is under it or every
 *   drive, narrowed by the filter chips, 150 ms after the last keystroke; results wait for the next
 *   keystroke when a watch tick arrives (EXPERIENCE.md › State patterns);
 * - **Entries**: the stone's own members in order, 100 a page, the next page fetched by `after`
 *   as the list nears its end; a watch tick re-reads the first page. A topic's are read whole before
 *   they are shown, for they stand by module (`topic-list.tsx`), and a tick reads them behind that.
 *
 * The search bar at the top is another state (`use-search.ts`): neither changes the other
 * (epic-journey-search, E05-REQ-03). What `graph.find` would refuse (`find-rules.ts`) is never
 * asked: the stone says why in one sentence.
 */
import { useMemo, useRef, useState } from "react";
import type { GraphRiverPriority, GraphRiverStoneVm } from "@/lib/core/gen/operations";
import { logFailure } from "@/lib/failure";
import type { Atlas, AtlasQuestion, FinderHit } from "./atlas";
import { type Added, characters, MAX_TEXT, withNamedProperty, withTag } from "./find-rules";
import { LINKS_TO } from "./river-edges";
import { type Results, usePages } from "./use-pages";
import type { RiverTick } from "./use-river";

const logNames = logFailure("journey.propertyNames");

/** Hits a page holds: `graphFindPage`. */
export const FIND_PAGE = 100;
/** The most rows of a topic read before any is shown; past it they come as the list is scrolled. */
export const TOPIC_ROWS = 1_000;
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
  results: Results<FinderHit>;
  /** Why the words or a filter were not asked, in one sentence, or `null`. */
  notice: string | null;
  setText(text: string): void;
  setScope(scope: SearchScope): void;
  setFilters(filters: Filters): void;
  /** Add a `#tag` filter, in its canonical form; say why when it is not one. */
  addTag(raw: string): boolean;
  /** Add a `key=value` filter; say why when it is not one. */
  addProperty(raw: string): boolean | Promise<boolean>;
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

const PAGES = {
  idOf: (hit: FinderHit) => hit.node.id,
  failure: "keeper could not search this drive.",
};

/** The current stone's list: its members, or what its filter finds. */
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
  /** The sort picked for a stone's entries, by {@link orderKey}: another stone's is forgotten. */
  const [order, setOrder] = useState<Record<string, string | undefined>>({});
  const [notice, setNotice] = useState<string | null>(null);
  const latest = useRef(filters.properties);
  latest.current = filters.properties;
  // A sort saved on the stone replaces the one picked; one nobody chose may change under it.
  const orderKey = JSON.stringify([stone?.node.id, stone?.view.sort_chosen && stone.view.sort]);
  // Until one is picked here, the stone's: its drives list their members by it.
  const chosen = order[orderKey];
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
      ? { collection: stone.node.id, direct: true, limit: FIND_PAGE, sort: chosen, hidden }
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
  const ask = useMemo(
    () => (atlas === null ? null : (input: AtlasQuestion) => atlas.search(input)),
    [atlas],
  );
  const topic = stone?.node.tag != null;
  const files = usePages(ask, list, {
    ...PAGES,
    refresh: tick.seq,
    pause: 0,
    quiet: topic,
    whole: topic ? TOPIC_ROWS : 0,
  });
  const matches = usePages(ask, question, {
    ...PAGES,
    refresh: 0,
    pause: trimmed === "" ? 0 : SEARCH_DEBOUNCE_MS,
    whole: topic && scope === "collection" ? TOPIC_ROWS : 0,
  });
  return {
    mode,
    text,
    scope,
    filters,
    sort: mode === "entries" ? (chosen ?? stone?.view.sort ?? "") : searchSort,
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
      const { list, notice } = withTag(filters.tags, raw);
      setNotice(notice);
      if (list !== filters.tags) setFilters({ ...filters, tags: list });
      return notice === null;
    },
    addProperty: (raw) => {
      const take = ({ list, notice }: Added) => {
        setNotice(notice);
        setFilters((now) => (now.properties === list ? now : { ...now, properties: list }));
        return notice === null;
      };
      const called = async (key: string) =>
        (await atlas?.propertiesCalled(key, hidden).catch(logNames)) ?? [];
      const added = withNamedProperty(() => latest.current, raw, called);
      return added instanceof Promise ? added.then(take) : take(added);
    },
    setSort: (sort) => (mode === "entries" ? setOrder({ [orderKey]: sort }) : setSearchSort(sort)),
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
