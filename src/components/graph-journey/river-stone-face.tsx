/**
 * Blended in-map scrollable river stone face (0.14.2 E04-REQ-05, E04-REQ-07, E04-REQ-08):
 * implements the Astra 6.3 (`xhigh`) riverlight blend (`leaf-blend-prototype.html` &
 * `leaf-blend-spec.md`) directly on the current stone's `outcrop-water` cut-out inside the map.
 *
 * One shared river-blended surface serves BOTH:
 * - **Files mode:** all leaf entries of the current stone (fetched via `graph.find` with cursor
 *   pagination so 20, 100 or 1,000 leaves scroll smoothly inside the rock face with feathered
 *   14 px top/bottom scroll masks and a custom 3 px scrollbar);
 * - **Filter / Search results mode:** active search queries and filter chips scoped by default to
 *   `parent === current stone`, rendered inside the exact same rock face with amber match
 *   highlighting, inline filter chips, scope pill, sort selector, count and one-click Clear.
 */
import {
  ArrowUpRight,
  ChevronDown,
  Code2,
  Database,
  FileAudio,
  FileImage,
  FileText,
  FileType,
  Film,
  FolderOpen,
  MapPin,
  Search,
  Star,
  X,
} from "lucide-react";
import {
  type CSSProperties,
  type MouseEvent,
  useCallback,
  useEffect,
  useMemo,
  useRef,
  useState,
} from "react";
import { type CoreClient, coreClient } from "@/lib/core";
import type {
  DomainVm,
  GraphRiverNodeVm,
  GraphRiverPriority,
  GraphRiverStoneVm,
} from "@/lib/core/gen/operations";
import { cn } from "@/lib/utils";
import { extensionOf } from "@/lib/viewers/registry";
import { artSources } from "./art";
import { Highlighted } from "./finder";
import { shortDate } from "./layout";
import {
  FIND_PAGE,
  type Finder,
  type FinderHit,
  filtered,
  hitsOf,
  type SearchScope,
} from "./use-finder";
import type { RiverTick } from "./use-river";

const SORT_OPTIONS = [
  { id: "order", label: "Order" },
  { id: "date", label: "Date" },
  { id: "title", label: "Title" },
] as const;

const SEARCH_SORT_OPTIONS = [
  { id: "title", label: "Title" },
  { id: "date", label: "Date" },
] as const;

const IMAGE_EXTS = new Set(["png", "jpg", "jpeg", "webp", "gif", "avif", "bmp", "heic", "heif"]);
const VIDEO_EXTS = new Set(["mp4", "webm", "mov", "m4v", "mkv", "ogv"]);
const AUDIO_EXTS = new Set(["mp3", "wav", "ogg", "m4a", "flac", "aac", "opus"]);

type FileTone = "md" | "pdf" | "html" | "img" | "audio" | "video" | "collection" | "other";

function fileToneOf(node: GraphRiverNodeVm): { tone: FileTone; badge: string | null } {
  if (node.kind === "Collection") return { tone: "collection", badge: null };
  const ext = extensionOf(node.title)?.toLowerCase() ?? null;
  if (ext === "md" || ext === "markdown") return { tone: "md", badge: "MD" };
  if (ext === "pdf") return { tone: "pdf", badge: "PDF" };
  if (ext === "html" || ext === "htm") return { tone: "html", badge: "HTML" };
  if (ext !== null && IMAGE_EXTS.has(ext)) return { tone: "img", badge: ext.toUpperCase() };
  if (ext !== null && AUDIO_EXTS.has(ext)) return { tone: "audio", badge: ext.toUpperCase() };
  if (ext !== null && VIDEO_EXTS.has(ext)) return { tone: "video", badge: ext.toUpperCase() };
  if (ext !== null && ext.length <= 5) return { tone: "other", badge: ext.toUpperCase() };
  return { tone: "md", badge: null };
}

function RowIcon({ tone }: { tone: FileTone }) {
  switch (tone) {
    case "collection":
      return <FolderOpen className="journey-face-row-icon" aria-hidden />;
    case "pdf":
      return <FileType className="journey-face-row-icon" aria-hidden />;
    case "html":
      return <Code2 className="journey-face-row-icon" aria-hidden />;
    case "img":
      return <FileImage className="journey-face-row-icon" aria-hidden />;
    case "audio":
      return <FileAudio className="journey-face-row-icon" aria-hidden />;
    case "video":
      return <Film className="journey-face-row-icon" aria-hidden />;
    default:
      return <FileText className="journey-face-row-icon" aria-hidden />;
  }
}

interface EntriesState {
  status: "idle" | "loading" | "ready" | "failed";
  items: FinderHit[];
  total: number;
  next: string | null;
}

const EMPTY_ENTRIES: EntriesState = { status: "idle", items: [], total: 0, next: null };

/**
 * Fetches all direct leaf entries of the current stone via `graph.find` with cursor pagination,
 * independent of whether the right-hand side panel is open (0.14.2 E04-REQ-05).
 */
function useStoneEntries(
  domain: DomainVm | null,
  stone: GraphRiverStoneVm,
  sort: string,
  active: boolean,
  tick: RiverTick,
) {
  const client = useMemo<CoreClient>(() => coreClient(), []);
  const [state, setState] = useState<EntriesState>(EMPTY_ENTRIES);
  const seq = useRef(0);
  const loadingMore = useRef(false);

  const server = domain?.server ?? null;
  const domainName = domain?.domain ?? null;
  const stoneId = stone.node.id;

  const fallbackHits = useMemo<FinderHit[]>(
    () =>
      stone.rows.map((row) => ({
        node: row.node,
        incoming: row.incoming,
        collection: stone.node,
        path: [stone.node],
      })),
    [stone],
  );

  // biome-ignore lint/correctness/useExhaustiveDependencies: watch tick re-reads the current stone's list.
  useEffect(() => {
    if (!active || server === null || domainName === null) {
      setState(EMPTY_ENTRIES);
      return;
    }
    const mine = ++seq.current;
    loadingMore.current = false;
    setState((prev) => ({
      ...prev,
      status: "loading",
      items: prev.items.length > 0 ? prev.items : fallbackHits,
      total: Math.max(prev.total, stone.entries, fallbackHits.length),
    }));
    client
      .call("graph.find", {
        target: { server, domain: domainName },
        collection: stoneId,
        direct: true,
        limit: FIND_PAGE,
        sort,
      })
      .then(
        (output) => {
          if (seq.current !== mine) return;
          // Keep leaf rows (non-Collection) in Files mode when the stone also has child stones
          // on the right bank; collections already appear as stones on the right bank.
          // Never fall back to `stone.rows` while more pages remain (`output.next !== null`) so
          // subsequent pages never collide or duplicate ids (0.14.2 review M5).
          const all = hitsOf(output);
          const leaves = all.filter((hit) => hit.node.kind !== "Collection");
          const hasMore = output.next != null;
          const shown = leaves.length > 0 || hasMore ? leaves : fallbackHits;
          setState({
            status: "ready",
            items: shown,
            // `stone.entries` is the frame's authoritative non-collection member count (M5).
            total: Math.max(stone.entries, shown.length),
            next: output.next ?? null,
          });
        },
        () => {
          if (seq.current !== mine) return;
          setState({
            status: "ready",
            items: fallbackHits,
            total: Math.max(stone.entries, fallbackHits.length),
            next: null,
          });
        },
      );
  }, [active, client, server, domainName, stoneId, sort, tick.seq, stone.entries, fallbackHits]);

  const loadMore = useCallback(() => {
    if (
      !active ||
      server === null ||
      domainName === null ||
      state.next === null ||
      loadingMore.current
    ) {
      return;
    }
    const mine = seq.current;
    loadingMore.current = true;
    client
      .call("graph.find", {
        target: { server, domain: domainName },
        collection: stoneId,
        direct: true,
        limit: FIND_PAGE,
        sort,
        after: state.next,
      })
      .then(
        (output) => {
          if (seq.current !== mine) return;
          const nextLeaves = hitsOf(output).filter((hit) => hit.node.kind !== "Collection");
          setState((prev) => {
            const seen = new Set(prev.items.map((item) => item.node.id));
            const unique = nextLeaves.filter((item) => !seen.has(item.node.id));
            return {
              ...prev,
              items: [...prev.items, ...unique],
              next: output.next ?? null,
            };
          });
        },
        () => {},
      )
      .finally(() => {
        loadingMore.current = false;
      });
  }, [active, client, server, domainName, stoneId, sort, state.next]);

  return {
    items: state.items.length > 0 ? state.items : fallbackHits,
    total: Math.max(state.total, state.items.length, fallbackHits.length, stone.entries),
    status: state.status,
    hasMore: state.next !== null,
    loadMore,
  };
}

export interface RiverStoneFaceProps {
  domain: DomainVm | null;
  stone: GraphRiverStoneVm;
  x: number;
  y: number;
  cutout: string;
  root: boolean;
  hasChildren: boolean;
  selectedRow: string | null;
  finder: Finder;
  filterOpen: boolean;
  onToggleFilter(open: boolean): void;
  tick: RiverTick;
  windowsOpen: boolean;
  onInspectStone(stone: GraphRiverStoneVm): void;
  onSelectRow(id: string, stoneId: string, node?: GraphRiverNodeVm): void;
  onOpenRow(node: GraphRiverNodeVm): void;
  onPickHit(hit: FinderHit): void;
  onStoneContextMenu?(event: MouseEvent<HTMLElement>, stone: GraphRiverStoneVm): void;
  onRowContextMenu?(event: MouseEvent<HTMLElement>, hit: FinderHit): void;
}

const PRIORITY_CHIPS: GraphRiverPriority[] = ["high", "normal", "low"];

export function RiverStoneFace({
  domain,
  stone,
  x,
  y,
  cutout,
  root,
  hasChildren,
  selectedRow,
  finder,
  filterOpen,
  onToggleFilter,
  tick,
  windowsOpen,
  onInspectStone,
  onSelectRow,
  onOpenRow,
  onPickHit,
  onStoneContextMenu,
  onRowContextMenu,
}: RiverStoneFaceProps) {
  const sortKey = `${stone.node.id}:${stone.view.sort}`;
  const [sortSource, setSortSource] = useState<string>(sortKey);
  const [entrySort, setEntrySort] = useState<string>(stone.view.sort);
  if (sortSource !== sortKey) {
    setSortSource(sortKey);
    setEntrySort(stone.view.sort);
  }
  const scrollerRef = useRef<HTMLDivElement>(null);
  const filterInputRef = useRef<HTMLInputElement>(null);
  const [fadeAbove, setFadeAbove] = useState(false);
  const [fadeBelow, setFadeBelow] = useState(false);

  const filtering = finder.searching;
  const showFilterBar = filterOpen || filtering;
  const sharingFinderEntries =
    !filtering &&
    finder.open &&
    finder.mode === "entries" &&
    finder.entriesOf?.id === stone.node.id;

  const entries = useStoneEntries(
    domain,
    stone,
    entrySort,
    !filtering && !sharingFinderEntries,
    tick,
  );
  const items = filtering
    ? finder.results.hits
    : sharingFinderEntries
      ? finder.results.hits.filter((hit) => hit.node.kind !== "Collection")
      : entries.items;
  const total = filtering
    ? finder.results.count
    : sharingFinderEntries
      ? finder.results.count
      : entries.total;
  const loadMore = filtering || sharingFinderEntries ? finder.loadMore : entries.loadMore;

  const syncScrollFades = useCallback(() => {
    const el = scrollerRef.current;
    if (el === null) return;
    setFadeAbove(el.scrollTop > 4);
    const remaining = el.scrollHeight - el.clientHeight - el.scrollTop;
    setFadeBelow(remaining > 4);
    if (remaining < 140) loadMore();
  }, [loadMore]);

  // biome-ignore lint/correctness/useExhaustiveDependencies: recompute scroll masks whenever item count or mode changes.
  useEffect(() => {
    syncScrollFades();
  }, [items.length, filtering, syncScrollFades]);

  const sources = artSources(cutout);
  const style = {
    "--x": x,
    "--y": y,
  } as CSSProperties;

  const scopeLabel =
    finder.scope === "drive"
      ? (domain?.domain ?? "drive")
      : finder.scope === "subtree"
        ? `Under ${stone.node.title}`
        : `In ${stone.node.title}`;

  const cycleScope = () => {
    if (root) return;
    const order: SearchScope[] = ["collection", "subtree", "drive"];
    const next = order[(order.indexOf(finder.scope) + 1) % order.length];
    finder.setScope(next);
  };

  const togglePriority = (band: GraphRiverPriority) => {
    const has = finder.filters.priorities.includes(band);
    finder.setFilters({
      ...finder.filters,
      priorities: has
        ? finder.filters.priorities.filter((b) => b !== band)
        : [...finder.filters.priorities, band],
    });
  };

  return (
    <li
      className={cn("journey-stone journey-stone-expanded", hasChildren && "journey-stone-mixed")}
      data-stone={stone.node.id}
      data-place="river"
      data-mode={filtering ? "filter" : "records"}
      data-view-sort={stone.view.sort}
      data-view-rows={stone.view.rows}
      data-filtering={filtering ? "true" : undefined}
      style={style}
      onContextMenu={(event) => {
        if (onStoneContextMenu === undefined) return;
        event.stopPropagation();
        onStoneContextMenu(event, stone);
      }}
    >
      {sources !== null && (
        <picture className="journey-expanded-boulder" aria-hidden>
          <source type="image/avif" srcSet={sources.avif} sizes="44vw" />
          <source type="image/webp" srcSet={sources.webp} sizes="44vw" />
          <img src={sources.fallback} alt="" decoding="async" draggable={false} />
        </picture>
      )}
      <svg className="journey-expanded-flag" viewBox="0 0 24 32" aria-hidden="true">
        <path className="journey-flag-pole" d="M4 2 V31" />
        <path className="journey-flag-cloth" d="M5 3 H21 L17 8.5 L21 14 H5 Z" />
      </svg>

      {/* Clicking the exposed rock rim inspects the current stone (E04-REQ-04). */}
      <button
        type="button"
        className="journey-expanded-hit"
        aria-label={`Inspect ${stone.node.title}`}
        onClick={() => onInspectStone(stone)}
      />

      <div className="journey-face" data-stone-no-activate>
        <div className="journey-face-summary">
          <div className="journey-face-location">
            {root ? (
              <Database className="journey-face-type-icon" aria-hidden />
            ) : (
              <FolderOpen className="journey-face-type-icon" aria-hidden />
            )}
            <div className="min-w-0">
              <p className="journey-face-kicker">
                <MapPin className="size-3" aria-hidden />
                {root ? "Drive root" : "Current"}
              </p>
              <h3 className="journey-face-title-row">
                <button
                  type="button"
                  className="journey-stone-button journey-face-title-button"
                  data-stone-button={stone.node.id}
                  aria-current="location"
                  onClick={() => onInspectStone(stone)}
                >
                  <span className="truncate">{stone.node.title}</span>
                </button>
                <span className="journey-face-total">
                  {filtering
                    ? `${total} ${total === 1 ? "match" : "matches"}`
                    : `${total} ${total === 1 ? "file" : "files"}`}
                </span>
              </h3>
            </div>
          </div>

          <div className="journey-face-controls">
            <label className="journey-face-sort">
              <span className="sr-only">Sort</span>
              <span>
                {(filtering ? SEARCH_SORT_OPTIONS : SORT_OPTIONS).find(
                  (o) => o.id === (filtering ? finder.sort : entrySort),
                )?.label ?? "Order"}
              </span>
              <ChevronDown className="size-3.5" aria-hidden />
              <select
                aria-label="Sort files"
                value={filtering ? finder.sort : entrySort}
                onChange={(event) => {
                  if (filtering) finder.setSort(event.target.value);
                  else setEntrySort(event.target.value);
                }}
              >
                {(filtering ? SEARCH_SORT_OPTIONS : SORT_OPTIONS).map((opt) => (
                  <option key={opt.id} value={opt.id}>
                    {opt.label}
                  </option>
                ))}
              </select>
            </label>
            <button
              type="button"
              className="journey-face-minor"
              aria-pressed={showFilterBar}
              aria-label={showFilterBar ? "Hide filter bar" : `Filter in ${stone.node.title}`}
              onClick={() => {
                if (showFilterBar && !filtering) {
                  onToggleFilter(false);
                } else {
                  onToggleFilter(true);
                  requestAnimationFrame(() => filterInputRef.current?.focus());
                }
              }}
            >
              <Search className="size-4" aria-hidden />
            </button>
          </div>
        </div>

        {showFilterBar && (
          <div className="journey-face-filter" data-testid="journey-map-filter">
            <div className="journey-face-query">
              <button
                type="button"
                className="journey-face-scope"
                disabled={root}
                title={
                  root
                    ? `Searching ${domain?.domain ?? "drive"}`
                    : "Click to change filter scope (current stone / subfolders / drive)"
                }
                onClick={cycleScope}
              >
                {scopeLabel}
              </button>
              <input
                ref={filterInputRef}
                type="search"
                aria-label={`Filter inside ${stone.node.title}`}
                placeholder={`Filter in ${stone.node.title}…`}
                value={finder.text}
                onChange={(event) => finder.setText(event.target.value)}
                onKeyDown={(event) => {
                  if (event.key !== "Escape") return;
                  event.preventDefault();
                  event.stopPropagation();
                  if (finder.text !== "" || filtered(finder.filters)) {
                    finder.clearSearch();
                  } else {
                    onToggleFilter(false);
                  }
                }}
              />
              {(finder.text !== "" || filtered(finder.filters)) && (
                <button
                  type="button"
                  aria-label="Clear filter"
                  onClick={() => finder.clearSearch()}
                >
                  <X className="size-3.5" aria-hidden />
                </button>
              )}
            </div>
            {/* biome-ignore lint/a11y/useSemanticElements: a group of filter toggle chips, matching finder.tsx */}
            <div className="journey-face-chips" role="group" aria-label="Quick filters">
              <button
                type="button"
                aria-pressed={finder.filters.incoming}
                onClick={() =>
                  finder.setFilters({ ...finder.filters, incoming: !finder.filters.incoming })
                }
              >
                Incoming
              </button>
              {PRIORITY_CHIPS.map((band) => (
                <button
                  key={band}
                  type="button"
                  aria-pressed={finder.filters.priorities.includes(band)}
                  onClick={() => togglePriority(band)}
                >
                  {band[0].toUpperCase() + band.slice(1)}
                </button>
              ))}
              <button
                type="button"
                aria-pressed={finder.filters.kind === "Resource"}
                onClick={() =>
                  finder.setFilters({
                    ...finder.filters,
                    kind: finder.filters.kind === "Resource" ? null : "Resource",
                  })
                }
              >
                Files
              </button>
              <button
                type="button"
                aria-pressed={finder.filters.kind === "Collection"}
                onClick={() =>
                  finder.setFilters({
                    ...finder.filters,
                    kind: finder.filters.kind === "Collection" ? null : "Collection",
                  })
                }
              >
                Folders
              </button>
              {finder.filters.tags.map((tag) => (
                <button
                  key={`#${tag}`}
                  type="button"
                  aria-pressed
                  onClick={() =>
                    finder.setFilters({
                      ...finder.filters,
                      tags: finder.filters.tags.filter((t) => t !== tag),
                    })
                  }
                >
                  #{tag} ×
                </button>
              ))}
            </div>
          </div>
        )}

        <div
          ref={scrollerRef}
          className={cn(
            "journey-face-scroller",
            fadeAbove && "journey-fade-above",
            fadeBelow && "journey-fade-below",
          )}
          data-testid="journey-map-leaf-list"
          onScroll={syncScrollFades}
        >
          {filtering && finder.results.status === "loading" && items.length === 0 ? (
            <p className="journey-face-empty" role="status">
              Filtering…
            </p>
          ) : items.length === 0 ? (
            <div className="journey-face-empty">
              <p>
                {filtering
                  ? `Nothing in ${stone.node.title} matches this filter.`
                  : "Nothing here yet."}
              </p>
              {filtering && (
                <button
                  type="button"
                  className="journey-face-clear"
                  onClick={() => finder.clearSearch()}
                >
                  Clear filter
                </button>
              )}
            </div>
          ) : (
            <ul
              className="journey-face-rows"
              aria-label={
                filtering ? `${stone.node.title} filter results` : `${stone.node.title} entries`
              }
            >
              {items.map((hit) => {
                const { node } = hit;
                const selected = node.id === selectedRow;
                const isCollection = node.kind === "Collection";
                const { tone, badge } = fileToneOf(node);
                const date = shortDate(node.date);
                const holderId = hit.collection?.id ?? stone.node.id;
                const subpath =
                  filtering && hit.collection !== null && hit.collection.id !== stone.node.id
                    ? hit.path
                        .slice(1)
                        .map((p) => p.title)
                        .join(" › ")
                    : null;
                return (
                  <li
                    key={node.id}
                    className={cn("journey-face-row", selected && "journey-face-row-selected")}
                    data-tone={tone}
                    onContextMenu={(event) => {
                      event.stopPropagation();
                      onRowContextMenu?.(event, hit);
                    }}
                  >
                    {/* biome-ignore lint/a11y/useSemanticElements: row link matches stone.tsx accessibility pattern */}
                    <button
                      type="button"
                      role="link"
                      className="journey-face-pick"
                      data-row={node.id}
                      data-row-of={holderId}
                      aria-current={selected ? "true" : undefined}
                      onClick={(event) => {
                        event.stopPropagation();
                        if (filtering) onPickHit(hit);
                        else onSelectRow(node.id, holderId, node);
                      }}
                      onDoubleClick={(event) => {
                        event.stopPropagation();
                        if (isCollection) onPickHit(hit);
                        else if (windowsOpen) onOpenRow(node);
                      }}
                    >
                      <RowIcon tone={tone} />
                      <span className="journey-face-item">
                        <span className="journey-face-line">
                          <span className="journey-face-name">
                            {filtering && finder.text.trim() !== "" ? (
                              <Highlighted title={node.title} text={finder.text} />
                            ) : (
                              node.title
                            )}
                          </span>
                          {badge !== null && <span className="journey-face-ext">{badge}</span>}
                          {node.priority === "high" && (
                            <span className="journey-face-star" title="High priority">
                              <Star className="size-3 fill-current" aria-hidden />
                              <span className="sr-only">High priority</span>
                            </span>
                          )}
                        </span>
                        {subpath !== null && subpath !== "" && (
                          <span className="journey-face-subpath">{subpath}</span>
                        )}
                      </span>
                      {date !== null && (
                        <>
                          <span className="sr-only">, </span>
                          <time className="journey-face-date" dateTime={node.date ?? undefined}>
                            {date}
                          </time>
                        </>
                      )}
                    </button>
                    {!isCollection && windowsOpen && (
                      <button
                        type="button"
                        className="journey-face-detach"
                        aria-label={`Open ${node.title} in window`}
                        title={`Open ${node.title} in standalone window`}
                        onClick={(event) => {
                          event.stopPropagation();
                          onOpenRow(node);
                        }}
                      >
                        <ArrowUpRight className="size-4" aria-hidden />
                      </button>
                    )}
                  </li>
                );
              })}
            </ul>
          )}
        </div>

        {!filtering && total > 0 && (
          <div className="journey-face-more">
            <span>
              {items.length < total
                ? `1–${items.length} of ${total}`
                : `${total} ${total === 1 ? "file" : "files"}`}
            </span>
            {entries.hasMore && (
              <button type="button" className="journey-face-more-btn" onClick={entries.loadMore}>
                Load more <ChevronDown className="size-3.5" aria-hidden />
              </button>
            )}
          </div>
        )}
      </div>
    </li>
  );
}
