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
 *   highlighting, inline filter chips, scope pill, sort selector, count and one-click Clear. The
 *   words themselves are typed in the map's one search field.
 *
 * On a map of several drives each row is marked with its drive, and the root, a stone of several
 * drives and an open filter list every drive, to take off the map or put back.
 */
import {
  ArrowRight,
  ArrowUpRight,
  ChevronDown,
  ChevronUp,
  Database,
  FilePlus,
  FolderOpen,
  FolderPlus,
  MapPin,
  Search,
  Star,
  X,
} from "lucide-react";
import {
  type MouseEvent,
  type RefObject,
  useCallback,
  useLayoutEffect,
  useRef,
  useState,
} from "react";
import type { NodeRefResolver } from "@/components/a2ui/node-ref-context";
import type { DomainVm, GraphRiverNodeVm, GraphRiverStoneVm } from "@/lib/core/gen/operations";
import { JOURNEY_FINDER_AGENT_SLOT } from "@/lib/stores/a2ui-slots";
import { cn } from "@/lib/utils";
import { VIEWER_ICON } from "@/lib/viewers/icons";
import { extensionOf, FILE_FORMATS, UNKNOWN_ENTRY } from "@/lib/viewers/registry";
import { AgentSlot } from "./agent-slot";
import { artSources } from "./art";
import { ALL_DRIVES, type Atlas } from "./atlas";
import { DriveToggles, NodeDrives } from "./drive-marks";
import { Filters, Highlighted } from "./finder";
import { type Rect, shortDate } from "./layout";
import { LocationFlag } from "./stone";
import type { Finder, FinderHit, SearchScope } from "./use-finder";
import { VirtualList } from "./virtual-list";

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

/** The index hint wins over the display title. A missing extension has no known format. */
function fileType(hit: FinderHit) {
  if (hit.node.kind === "Collection") return { Icon: FolderOpen, tone: "collection", badge: null };
  const ext = hit.fileExtension?.replace(/^\./, "").toLowerCase() || extensionOf(hit.node.title);
  const format = ext === null ? UNKNOWN_ENTRY : (FILE_FORMATS.get(ext) ?? UNKNOWN_ENTRY);
  const media =
    ext === null
      ? null
      : IMAGE_EXTS.has(ext)
        ? "image"
        : AUDIO_EXTS.has(ext)
          ? "audio"
          : VIDEO_EXTS.has(ext)
            ? "video"
            : null;
  const Icon = media === null ? VIEWER_ICON[format.icon] : VIEWER_ICON[`file-${media}`];
  const known = Boolean(hit.fileExtension) || format !== UNKNOWN_ENTRY || media !== null;
  const badge = known && ext !== null && /^[a-z0-9]{1,8}$/.test(ext) ? ext.toUpperCase() : null;
  return { Icon, tone: media ?? format.format, badge };
}

interface FaceListProps {
  finder: Finder;
  label: string;
  filtering: boolean;
  savedTop: RefObject<number>;
  measure(): void;
  renderRow(hit: FinderHit): React.ReactNode;
}

/** Fit whole rows inside the two 10px insets. Fades and thumb track only the loaded range. */
function FaceList({ finder, label, filtering, savedTop, measure, renderRow }: FaceListProps) {
  const { results } = finder;
  const scroller = useRef<HTMLDivElement>(null);
  const [position, setPosition] = useState({ top: 0, height: 0, width: 0, extent: 0 });
  const { top, height, width, extent } = position;
  const ideal = filtering
    ? Math.max(44, Math.min(58, width * 0.096))
    : Math.max(34, Math.min(49, width * 0.077));
  const usable = Math.max(0, height - 20);
  const visible = Math.max(1, Math.round(usable / ideal));
  const pitch = height === 0 ? ideal : Math.max(32, usable / visible);
  const onPosition = useCallback(() => {
    const el = scroller.current;
    if (el === null) return;
    const next = {
      top: el.scrollTop,
      height: el.clientHeight,
      width: el.closest<HTMLElement>(".journey-stone")?.clientWidth ?? 0,
      extent: el.scrollHeight,
    };
    setPosition((prev) =>
      next.top === prev.top &&
      next.height === prev.height &&
      next.width === prev.width &&
      next.extent === prev.extent
        ? prev
        : next,
    );
    if (!filtering) savedTop.current = el.scrollTop;
    measure();
  }, [measure, filtering, savedTop]);
  useLayoutEffect(() => {
    if (!scroller.current || typeof ResizeObserver === "undefined") return;
    const observer = new ResizeObserver(onPosition);
    observer.observe(scroller.current);
    return () => observer.disconnect();
  }, [onPosition]);
  const max = Math.max(0, extent - height);
  const below = top < max - 1;
  const more = below || results.next !== null;
  const thumb = Math.min(usable, Math.max(25, (usable * height) / Math.max(1, extent)));
  const start = Math.min(results.hits.length, 1 + Math.round(top / pitch));
  const end = Math.min(results.hits.length, start + visible - 1);
  const grab = useRef(0);
  const drag = (clientY: number, track: HTMLElement) => {
    const el = scroller.current;
    if (el)
      el.scrollTop =
        (max * (clientY - track.getBoundingClientRect().top - grab.current)) /
        Math.max(1, usable - thumb);
  };
  return (
    <>
      <div
        className={cn(
          "journey-face-list",
          top > 1 && "journey-fade-above",
          below && "journey-fade-below",
        )}
      >
        <VirtualList
          items={results.hits}
          total={results.count}
          label={label}
          rowHeight={pitch}
          keyOf={(hit) => hit.node.id}
          onNearEnd={finder.loadMore}
          hasMore={results.next !== null}
          face={{ scroller, initialScrollTop: filtering ? 0 : savedTop.current, onPosition }}
          renderRow={renderRow}
        />
        {max > 1 && (
          <div
            className="journey-face-track"
            aria-hidden
            onPointerDown={(event) => {
              if (event.button !== 0) return;
              event.preventDefault();
              const track = event.currentTarget;
              grab.current =
                event.target === track
                  ? thumb / 2
                  : event.clientY - (event.target as HTMLElement).getBoundingClientRect().top;
              track.setPointerCapture(event.pointerId);
              drag(event.clientY, track);
            }}
            onPointerMove={(event) => {
              if (event.currentTarget.hasPointerCapture(event.pointerId))
                drag(event.clientY, event.currentTarget);
            }}
          >
            <div
              className="journey-face-thumb"
              style={{
                height: thumb,
                transform: `translateY(${((usable - thumb) * top) / max}px)`,
              }}
            />
          </div>
        )}
      </div>
      {!filtering &&
        results.hits.length > 0 &&
        (height === 0 || max > 1 || results.next !== null) && (
          <button
            type="button"
            className="journey-face-more"
            title={more ? "Next files" : "Back to first file"}
            onClick={() => {
              const el = scroller.current;
              if (!below && results.next !== null) {
                if (results.status === "failed") finder.retry();
                else finder.loadMore();
              } else if (el) el.scrollTop = below ? top + visible * pitch : 0;
            }}
          >
            {start}–{end} of {results.count}{" "}
            {more ? (
              <ChevronDown className="size-3.5" aria-hidden />
            ) : (
              <ChevronUp className="size-3.5" aria-hidden />
            )}
          </button>
        )}
    </>
  );
}

export interface RiverStoneFaceProps {
  atlas: Atlas | null;
  stone: GraphRiverStoneVm;
  bounds: Rect;
  measure(): void;
  cutout: string;
  root: boolean;
  hasChildren: boolean;
  selectedRow: string | null;
  finder: Finder;
  filterOpen: boolean;
  onToggleFilter(open: boolean): void;
  onToggleDrive(drive: DomainVm): void;
  /** keeper's resolver for an agent surface in the slot under a search's results (RJ/AD-7). */
  agentResolver?: NodeRefResolver;

  windowsOpen: "desktop" | "mobile" | false;
  onInspectStone(stone: GraphRiverStoneVm): void;
  onOpenRow(node: GraphRiverNodeVm, path?: readonly GraphRiverNodeVm[]): void;
  onPickHit(hit: FinderHit): void;
  onNewFile?(stone: GraphRiverStoneVm): void;
  onNewFolder?(stone: GraphRiverStoneVm): void;
  onStoneContextMenu?(event: MouseEvent<HTMLElement>, stone: GraphRiverStoneVm): void;
  onRowContextMenu?(event: MouseEvent<HTMLElement>, hit: FinderHit): void;
}

export function RiverStoneFace({
  atlas,
  stone,
  bounds,
  measure,
  cutout,
  root,
  hasChildren,
  selectedRow,
  finder,
  filterOpen,
  onToggleFilter,
  onToggleDrive,
  agentResolver,

  windowsOpen,
  onInspectStone,
  onOpenRow,
  onPickHit,
  onNewFile,
  onNewFolder,
  onStoneContextMenu,
  onRowContextMenu,
}: RiverStoneFaceProps) {
  const { results, searching: filtering } = finder;
  const showFilterBar = filterOpen || filtering;
  const stoneTotal = stone.entries + stone.collections;
  const total = filtering || results.status === "ready" ? results.count : stoneTotal;
  const countLabel = filtering
    ? `${total} ${total === 1 ? "match" : "matches"}`
    : stone.collections > 0 && stone.entries > 0
      ? `${total} ${total === 1 ? "item" : "items"}`
      : stone.collections > 0 && stone.entries === 0
        ? `${total} ${total === 1 ? "collection" : "collections"}`
        : `${total} ${total === 1 ? "file" : "files"}`;
  const savedTop = useRef(0);
  const sources = artSources(cutout);
  const clear = () => onToggleFilter(false);

  const several = atlas?.several ?? false;
  const shared = several && (root || (atlas?.drivesOf(stone.node.id).length ?? 0) > 1);
  const scopeLabel =
    finder.scope === "drive"
      ? several
        ? ALL_DRIVES
        : (atlas?.drives[0]?.domain ?? "drive")
      : finder.scope === "subtree"
        ? `Under ${stone.node.title}`
        : `In ${stone.node.title}`;

  const cycleScope = () => {
    const order: SearchScope[] = ["collection", "subtree", "drive"];
    const next = order[(order.indexOf(finder.scope) + 1) % order.length];
    finder.setScope(next);
  };

  return (
    // biome-ignore lint/a11y/useKeyWithClickEvents: the full-cutout button handles keyboard activation.
    <li
      className={cn("journey-stone journey-stone-expanded", hasChildren && "journey-stone-mixed")}
      data-stone={stone.node.id}
      data-place="river"
      data-mode={filtering ? "filter" : "records"}
      data-view-sort={stone.view.sort}
      data-view-rows={stone.view.rows}
      data-filtering={filtering ? "true" : undefined}
      style={bounds}
      data-placed=""
      onClick={(event) => {
        if (
          event.target instanceof Element &&
          event.target.closest(
            ".journey-face-location, .journey-expanded-boulder, .journey-expanded-flag",
          )
        )
          onInspectStone(stone);
      }}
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
      <LocationFlag expanded />

      {/* Clicking the exposed rock rim inspects the current stone (E04-REQ-04). */}
      <button
        type="button"
        className="journey-expanded-hit"
        aria-label={stone.node.title}
        data-stone-button={stone.node.id}
        aria-current="location"
        onClick={() => onInspectStone(stone)}
      />

      <div className="journey-face" data-stone-no-activate>
        <div className="journey-face-summary">
          <div className="journey-face-topbar">
            <p className="journey-face-kicker">
              <MapPin className="size-3" aria-hidden />
              <span>{root ? (several ? "Root" : "Drive root") : "Current"}</span>
              <span aria-hidden>·</span>
              <span className="journey-face-total">{countLabel}</span>
            </p>
            <div className="journey-face-controls">
              <label className="journey-face-sort">
                <span className="sr-only">Sort</span>
                <span>
                  {(filtering ? SEARCH_SORT_OPTIONS : SORT_OPTIONS).find(
                    (o) => o.id === finder.sort,
                  )?.label ?? "Order"}
                </span>
                <ChevronDown className="size-3.5" aria-hidden />
                <select
                  aria-label="Sort files"
                  value={finder.sort}
                  onChange={(event) => {
                    if (!filtering) savedTop.current = 0;
                    finder.setSort(event.target.value);
                  }}
                >
                  {(filtering ? SEARCH_SORT_OPTIONS : SORT_OPTIONS).map((opt) => (
                    <option key={opt.id} value={opt.id}>
                      {opt.label}
                    </option>
                  ))}
                </select>
              </label>
              {onNewFile !== undefined && (
                <button
                  type="button"
                  className="journey-face-minor"
                  aria-label={`New file in ${stone.node.title}`}
                  title="New file (.md)"
                  onClick={() => onNewFile(stone)}
                >
                  <FilePlus className="size-4" aria-hidden />
                </button>
              )}
              {onNewFolder !== undefined && (
                <button
                  type="button"
                  className="journey-face-minor"
                  aria-label={`New folder in ${stone.node.title}`}
                  title="New folder (stone)"
                  onClick={() => onNewFolder(stone)}
                >
                  <FolderPlus className="size-4" aria-hidden />
                </button>
              )}
              <button
                type="button"
                className="journey-face-minor"
                data-filter-toggle=""
                aria-expanded={showFilterBar}
                aria-label={showFilterBar ? "Close filters" : `Filter in ${stone.node.title}`}
                onClick={() => (showFilterBar ? clear() : onToggleFilter(true))}
              >
                <Search className="size-4" aria-hidden />
              </button>
            </div>
          </div>
          <div className="journey-face-location">
            {root ? (
              <Database className="journey-face-type-icon" aria-hidden />
            ) : (
              <FolderOpen className="journey-face-type-icon" aria-hidden />
            )}
            <h3 className="journey-face-title-row">
              <span className="journey-face-title-button truncate" title={stone.node.title}>
                {stone.node.title}
              </span>
              {!shared && <NodeDrives id={stone.node.id} />}
            </h3>
          </div>
          {(shared || (several && showFilterBar)) && (
            <DriveToggles
              id={stone.node.id}
              every={root || showFilterBar}
              onToggle={onToggleDrive}
            />
          )}
        </div>

        {showFilterBar && (
          <div className="journey-face-filter" data-testid="journey-map-filter">
            <div className="journey-face-query">
              <button
                type="button"
                className="journey-face-scope"
                title="Change filter scope (current stone / subfolders / drive)"
                onClick={cycleScope}
              >
                {scopeLabel}
              </button>
              <span className="journey-face-asked">
                {finder.text.trim() === "" ? "Type in the search field" : `“${finder.text.trim()}”`}
              </span>
              <button type="button" aria-label="Clear filter" onClick={clear}>
                <X className="size-3.5" aria-hidden />
              </button>
            </div>
            <Filters finder={finder} />
            {finder.notice !== null && (
              <p className="journey-face-notice" role="status">
                {finder.notice}
              </p>
            )}
          </div>
        )}
        {(results.status === "failed" || results.partial !== null) && (
          <div className="journey-face-notice" role="alert">
            <span>{results.error ?? results.partial}</span>
            <button type="button" className="journey-face-clear" onClick={finder.retry}>
              Retry
            </button>
          </div>
        )}
        {results.hits.length === 0 && results.next === null ? (
          <p className="journey-face-empty" role="status">
            {results.status === "loading"
              ? filtering
                ? "Filtering…"
                : "Reading files…"
              : results.status === "failed"
                ? null
                : filtering
                  ? `Nothing matches this filter.`
                  : "Nothing here yet."}
          </p>
        ) : (
          <FaceList
            key={results.key}
            label={filtering ? `${stone.node.title} filter results` : `${stone.node.title} entries`}
            finder={finder}
            filtering={filtering}
            savedTop={savedTop}
            measure={measure}
            renderRow={(hit) => {
              const { node } = hit;
              const selected = node.id === selectedRow;
              const isCollection = node.kind === "Collection";
              const { Icon, tone, badge } = fileType(hit);
              const date = shortDate(node.date);
              const holderId = hit.collection?.id ?? stone.node.id;
              const subpath =
                filtering && holderId !== stone.node.id
                  ? hit.path
                      .slice(1)
                      .map((p) => p.title)
                      .join(" › ")
                  : null;
              return (
                // biome-ignore lint/a11y/noStaticElementInteractions: the row delegates context menus for both focusable controls.
                <div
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
                    data-vrow
                    className="journey-face-pick"
                    data-row={node.id}
                    data-row-of={stone.node.id}
                    aria-current={selected ? "true" : undefined}
                    onClick={(event) => {
                      event.stopPropagation();
                      onPickHit(hit);
                    }}
                    onDoubleClick={(event) => {
                      event.stopPropagation();
                      if (!isCollection && windowsOpen) onOpenRow(node, hit.path);
                    }}
                  >
                    <Icon className="journey-face-row-icon" aria-hidden />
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
                    <NodeDrives id={node.id} />
                    {date !== null && (
                      <>
                        <span className="sr-only">, </span>
                        <time className="journey-face-date" dateTime={node.date ?? undefined}>
                          {date}
                        </time>
                      </>
                    )}
                  </button>
                  {isCollection ? (
                    <button
                      type="button"
                      className="journey-face-detach"
                      aria-label={`Enter ${node.title}`}
                      title={`Enter ${node.title}`}
                      onClick={(event) => {
                        event.stopPropagation();
                        onPickHit(hit);
                      }}
                    >
                      <ArrowRight className="size-4" aria-hidden />
                    </button>
                  ) : (
                    windowsOpen && (
                      <button
                        type="button"
                        className="journey-face-detach"
                        aria-label={`Open ${node.title}${windowsOpen === "desktop" ? " in window" : ""}`}
                        title={`Open ${node.title}`}
                        onClick={(event) => {
                          event.stopPropagation();
                          onOpenRow(node, hit.path);
                        }}
                      >
                        <ArrowUpRight className="size-4" aria-hidden />
                      </button>
                    )
                  )}
                </div>
              );
            }}
          />
        )}
        {showFilterBar && agentResolver !== undefined && (
          <div className="journey-agent-slot" data-slot={JOURNEY_FINDER_AGENT_SLOT}>
            <AgentSlot slot={JOURNEY_FINDER_AGENT_SLOT} resolver={agentResolver} />
          </div>
        )}
      </div>
    </li>
  );
}
