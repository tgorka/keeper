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
 *   words are typed here, in the stone's own field: the bar at the top is another search
 *   (epic-journey-search, E05-REQ-03).
 *
 * Under its name stands what is in it (D-72): its overview, else its sentence; without either,
 * nothing. What a topic holds stands under the names of the modules it lies in (`topic-list.tsx`).
 *
 * On a map of several drives each row is marked with its drive, and the root, a stone of several
 * drives and an open filter list every drive, to take off the map or put back.
 */
import {
  ChevronDown,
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
  type ReactNode,
  type RefObject,
  useCallback,
  useContext,
  useRef,
  useState,
} from "react";
import type { NodeRefResolver } from "@/components/a2ui/node-ref-context";
import type { StoneNotebook } from "@/components/keeperbook/river/river-parts";
import type { DomainVm, GraphRiverNodeVm, GraphRiverStoneVm } from "@/lib/core/gen/operations";
import { NOTHING_TO_KEEP } from "@/lib/field-marks";
import { cn } from "@/lib/utils";
import { ASK_ABOUT } from "./ask-gate";
import { ALL_DRIVES, type Atlas, type Overview } from "./atlas";
import { useCame } from "./came";
import { DriveLookContext, DriveToggles, NodeDrives } from "./drive-marks";
import { MAX_TEXT } from "./find-words";
import { Highlighted } from "./finder";
import { overviewLines, type Rect, shortDate } from "./layout";
import { type MaybeNotebook, notebookPart } from "./page-parts";
import type { BareAt } from "./places/folder-rows";
import { FACE_FILTER, STONE_OVERVIEW, TOPIC_LIST, usePressed } from "./pressed";
import { ReferenceMark } from "./reference";
import { Said } from "./said";
import { LocationFlag } from "./stone";
import { Boulder, FaceList, FaceRow, fileType, type Pitch, TOUCH } from "./stone-face";
import type { TopicListProps } from "./topic-list";
import type { Finder, FinderHit, SearchScope } from "./use-finder";

const SORT_OPTIONS = [
  { id: "updated", label: "Updated" },
  { id: "date", label: "Date" },
  { id: "title", label: "Title" },
  { id: "order", label: "Order" },
] as const;

const SEARCH_SORT_OPTIONS = [
  { id: "updated", label: "Updated" },
  { id: "date", label: "Date" },
  { id: "title", label: "Title" },
] as const;

/**
 * Rows of the stone's own list, and of what its filter finds (a result says where it is). One height
 * whatever the stone's width, the least a small map had: a wider stone must never show fewer rows.
 */
const ENTRY_PITCH: Pitch = { share: 0, least: 34, most: 34 };
/** The same under a finger. */
const TOUCH_PITCH: Pitch = { share: 0, least: TOUCH, most: TOUCH, touch: true };
const MATCH_PITCH: Pitch = { share: 0, least: 48, most: 48 };
const TOUCH_MATCH_PITCH: Pitch = { ...MATCH_PITCH, touch: true };
const PAGER = { next: "Next files", first: "Back to first file" };

const idOf = (hit: FinderHit) => hit.node.id;

/** Where a list was scrolled to, by what it answers: another question starts at its top. */
export interface KeptTop {
  key: string;
  top: number;
}

/** The current stone's two lists, kept while the search stone stands in its place. */
export interface KeptTops {
  entries: KeptTop;
  matches: KeptTop;
}

export const NO_TOPS: KeptTops = { entries: { key: "", top: 0 }, matches: { key: "", top: 0 } };

export interface RiverStoneFaceProps {
  atlas: Atlas | null;
  stone: GraphRiverStoneVm;
  overviews: readonly Overview[];
  bounds: Rect;
  measure(): void;
  cutout: string;
  root: boolean;
  hasChildren: boolean;
  reading?: boolean;
  links?(hit: FinderHit): ReactNode;
  linksUnavailable?: boolean;
  previewRow?: string;
  selectedRow: string | null;
  finder: Finder;
  filterOpen: boolean;
  /** Where its lists were scrolled to: kept by the map, longer than this stone stands. */
  tops: RefObject<KeptTops>;
  /** The control that puts its flag up (epic-journey-places). */
  pin?: ReactNode;
  /** What stands between its name and its list: a feature that lives in this folder. */
  strip?: ReactNode;
  /** What stands where an empty folder would say so: the rows of the feature that lives in it. */
  bare?(at: BareAt): ReactNode;
  /** Inline review surface replacing the list inside the folder stone (e.g. proposed texts, E02-REQ-06). */
  review?: ReactNode;
  /** The folder may be a notebook of Keeperbook: where it lies, and what opens a page the map has no node of yet. */
  notebook?: MaybeNotebook | null;
  /** The row the person came back to, until they choose something else. */
  returnedTo?: string | null;
  /** A row to bring into view and focus (Show on the map). */
  reveal: string | null;
  onRevealed(): void;
  onToggleFilter(open: boolean): void;
  onToggleDrive(drive: DomainVm): void;
  /** keeper's resolver for an agent surface in the slot under a search's results (RJ/AD-7). */
  agentResolver?: NodeRefResolver;

  windowsOpen: "desktop" | "mobile" | false;
  onInspectStone(stone: GraphRiverStoneVm): void;
  onOpenRow(node: GraphRiverNodeVm, path?: readonly GraphRiverNodeVm[]): void;
  onPickHit(hit: FinderHit): void;
  /** Its rows are pressed with a finger. */
  touch?: boolean;
  onNewFile?(stone: GraphRiverStoneVm): void;
  onNewFolder?(stone: GraphRiverStoneVm): void;
  /** Optional 32 px icon action to start a new conversation about this stone. */
  ask?: {
    title: string;
    shortcut?: string;
    icon?: ReactNode;
    onAsk(options?: { keyboard?: boolean }): void;
  } | null;
  onStoneContextMenu?(event: MouseEvent<HTMLElement>, stone: GraphRiverStoneVm): void;
  onRowContextMenu?(event: MouseEvent<HTMLElement>, hit: FinderHit): void;
  /** The variants of a row's file, under the number that was pressed. */
  onVariants?(button: HTMLButtonElement, hit: FinderHit): void;
}

export function RiverStoneFace({
  atlas,
  stone,
  overviews,
  bounds,
  measure,
  cutout,
  root,
  hasChildren,
  reading,
  links,
  linksUnavailable,
  previewRow,
  selectedRow,
  finder,
  filterOpen,
  tops,
  pin,
  strip,
  bare,
  review = null,
  notebook = null,
  returnedTo = null,
  reveal,
  onRevealed,
  onToggleFilter,
  onToggleDrive,
  agentResolver,

  windowsOpen,
  onInspectStone,
  onOpenRow,
  onPickHit,
  touch = false,
  onNewFile,
  onNewFolder,
  ask = null,
  onStoneContextMenu,
  onRowContextMenu,
  onVariants,
}: RiverStoneFaceProps) {
  const li = useRef<HTMLLIElement>(null);
  useCame(li);
  const { results, searching: filtering } = finder;
  const showFilterBar = filterOpen || filtering;
  const stoneTotal = stone.entries + stone.collections;
  /** Somebody is on the rows of the feature: what came into the folder meanwhile waits until they leave them. */
  const [onRows, setOnRows] = useState(false);
  const total = filtering || results.status === "ready" ? results.count : stoneTotal;
  const countLabel = filtering
    ? `${total} ${total === 1 ? "match" : "matches"}`
    : stone.collections > 0 && stone.entries > 0
      ? `${total} ${total === 1 ? "item" : "items"}`
      : stone.collections > 0 && stone.entries === 0
        ? `${total} ${total === 1 ? "collection" : "collections"}`
        : `${total} ${total === 1 ? "file" : "files"}`;
  const list = filtering ? "matches" : "entries";
  // The topic's own members, all or those its filter finds: a wider search has its own places.
  const topic = stone.node.tag != null && (!filtering || finder.scope === "collection");
  /** Why a topic's rows stand without their groups. */
  const [refusal, setRefusal] = useState<string | null>(null);
  const TopicList = usePressed(TOPIC_LIST, topic && refusal === null, { refuse: setRefusal });
  const coming = topic && TopicList === null && refusal === null;
  // While the stone is filtered its room is the results'.
  const lines = showFilterBar ? 0 : overviewLines(bounds.height);
  const overview = lines === 0 ? undefined : overviews[0];
  /** Why what unfolds it is not here. */
  const [folded, setFolded] = useState<string | null>(null);
  const Unfolding = usePressed(STONE_OVERVIEW, overview !== undefined && folded === null, {
    refuse: setFolded,
  });
  const { pages } = useContext(DriveLookContext);
  /** Why no page was made, or what a notebook is shown with did not come. */
  const [unmade, setUnmade] = useState<string | null>(null);
  const Notebook = usePressed(notebookPart(pages), notebook !== null, { refuse: setUnmade });
  /** The chips; the field stands without them. */
  const Filter = usePressed(FACE_FILTER, showFilterBar, { refuse: setUnmade });
  const [book, setBook] = useState<StoneNotebook | null>(null);
  const shelved =
    notebook !== null && book !== null && book.view === "shelf" && !filtering && !topic;
  // The list stands until the shelf is here, and again where it does not come.
  const Shelf = shelved ? book.Shelf : null;
  const lost = (topic ? refusal : null) ?? folded ?? unmade;
  const lacking = results.status === "failed" || results.partial !== null;
  const List: (props: TopicListProps) => ReactNode =
    topic && TopicList !== null ? TopicList : FaceList;
  const { key } = results;
  const onTop = useCallback(
    (top: number) => {
      tops.current = { ...tops.current, [list]: { key, top } };
    },
    [tops, list, key],
  );
  const kept = tops.current[list];
  const shelfKey = `${key} shelf`;
  const onShelfTop = useCallback(
    (top: number) => {
      tops.current = { ...tops.current, entries: { key: shelfKey, top } };
    },
    [tops, shelfKey],
  );
  const clear = () => onToggleFilter(false);

  const several = atlas?.several ?? false;
  const shared = several && (root || (atlas?.drivesOf(stone.node.id).length ?? 0) > 1);
  const lead = overview !== undefined && (
    <Said said={overview.said} lines={lines} drive={shared ? overview.drive : undefined} />
  );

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

  const renderRow = (hit: FinderHit) => {
    const { node } = hit;
    const isCollection = node.kind === "Collection";
    const {
      Icon,
      tone,
      badge,
      title = node.title,
    } = fileType({
      title: node.title,
      collection: isCollection,
      extension: hit.fileExtension,
      source: node.source,
    });
    const date = shortDate(node.date);
    const holderId = hit.collection?.id ?? stone.node.id;
    const subpath =
      filtering && holderId !== stone.node.id
        ? hit.path
            .slice(1)
            .map((p) => p.title)
            .join(" › ")
        : null;
    const open = () => onOpenRow(node, hit.path);
    // What is outside keeper opens in no window of keeper's, and wherever a browser is.
    const outside = node.source !== undefined;
    const opens = outside || windowsOpen !== false;
    return (
      <FaceRow
        links={links?.(hit)}
        id={node.id}
        of={stone.node.id}
        tone={tone}
        selected={node.id === selectedRow}
        className={cn(
          node.id === returnedTo && "journey-face-returned",
          node.id === previewRow && node.id !== selectedRow && "writing-preview-row",
        )}
        onPick={() => onPickHit(hit)}
        onOpen={!isCollection && opens ? open : undefined}
        onContextMenu={(event) => onRowContextMenu?.(event, hit)}
        variants={
          hit.variants === undefined || onVariants === undefined
            ? undefined
            : {
                count: hit.variants,
                of: node.title,
                open: (button) => onVariants(button, hit),
              }
        }
        action={
          isCollection
            ? {
                enter: true,
                label: `Enter ${node.title}`,
                title: `Enter ${node.title}`,
                run: () => onPickHit(hit),
              }
            : opens
              ? {
                  enter: false,
                  label: `Open ${node.title}${windowsOpen === "desktop" && !outside ? " in window" : ""}`,
                  title: `Open ${node.title}`,
                  run: open,
                }
              : null
        }
      >
        <Icon className="journey-face-row-icon" aria-hidden />
        <span className="journey-face-item">
          <span className="journey-face-line">
            <span className="journey-face-name">
              {filtering && finder.text.trim() !== "" ? (
                <Highlighted title={title} text={finder.text} />
              ) : (
                title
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
        <ReferenceMark node={node} />
        <NodeDrives id={node.id} />
        {date !== null && (
          <>
            <span className="sr-only">, </span>
            <time className="journey-face-date" dateTime={node.date ?? undefined}>
              {date}
            </time>
          </>
        )}
      </FaceRow>
    );
  };

  return (
    // biome-ignore lint/a11y/useKeyWithClickEvents: the full-cutout button handles keyboard activation.
    <li
      ref={li}
      className={cn("journey-stone journey-stone-expanded", hasChildren && "journey-stone-mixed")}
      data-stone={stone.node.id}
      data-stone-title={stone.node.title}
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
      <LocationFlag expanded />

      {/* Clicking the exposed rock rim inspects the current stone (E04-REQ-04). */}
      <button
        type="button"
        className="journey-expanded-hit"
        aria-label={stone.node.title}
        data-stone-button={stone.node.id}
        data-stone-title={stone.node.title}
        aria-current="location"
        onClick={() => onInspectStone(stone)}
      />
      {/* After the button, whose state lights it (river.css). */}
      <Boulder cutout={cutout} />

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
              {review === null && (
                <label className="journey-face-sort">
                  <span className="sr-only">Sort</span>
                  <span>
                    {(filtering ? SEARCH_SORT_OPTIONS : SORT_OPTIONS).find(
                      (o) => o.id === finder.sort,
                    )?.label ?? "Updated"}
                  </span>
                  <ChevronDown className="size-3.5" aria-hidden />
                  <select
                    aria-label="Sort files"
                    value={finder.sort}
                    onChange={(event) => finder.setSort(event.target.value)}
                  >
                    {(filtering ? SEARCH_SORT_OPTIONS : SORT_OPTIONS).map((opt) => (
                      <option key={opt.id} value={opt.id}>
                        {opt.label}
                      </option>
                    ))}
                  </select>
                </label>
              )}
              {pin}
              {ask !== null && (
                <button
                  type="button"
                  className="journey-face-minor journey-ask-icon"
                  data-testid="stone-ask-about"
                  data-ask-node={stone.node.id}
                  data-ask-title={stone.node.title}
                  aria-label={ASK_ABOUT}
                  title={ask.title}
                  aria-keyshortcuts={ask.shortcut}
                  onClick={(event) => {
                    event.stopPropagation();
                    ask.onAsk({ keyboard: event.detail === 0 });
                  }}
                >
                  {ask.icon}
                </button>
              )}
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
              {review === null && (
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
              )}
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
              <ReferenceMark node={stone.node} />
              {!shared && <NodeDrives id={stone.node.id} />}
            </h3>
            {notebook !== null && Notebook !== null && (
              <Notebook
                at={notebook.at}
                onNotebook={setBook}
                onPress={notebook.onPress}
                onRefuse={setUnmade}
                // Where nothing may be changed the map offers no new file either (D-116).
                mayChange={onNewFile !== undefined}
              />
            )}
          </div>
          {(shared || (several && showFilterBar)) && (
            <DriveToggles
              id={stone.node.id}
              every={root || showFilterBar}
              onToggle={onToggleDrive}
            />
          )}
        </div>

        {review !== null ? (
          review
        ) : (
          <>
            {lead === false ? (
              lines > 0 &&
              stone.sentence != null && (
                <div
                  className="journey-overview"
                  data-ask-node={stone.node.id}
                  data-ask-title={stone.node.title}
                >
                  <Said said={stone.sentence} lines={Math.min(lines, 2)} hover />
                </div>
              )
            ) : Unfolding === null ? (
              <div
                className="journey-overview"
                data-ask-node={stone.node.id}
                data-ask-title={stone.node.title}
              >
                {lead}
              </div>
            ) : (
              <Unfolding
                overviews={overviews}
                shared={shared}
                nodeId={stone.node.id}
                title={stone.node.title}
              >
                {lead}
              </Unfolding>
            )}
            {strip}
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
                  <input
                    {...NOTHING_TO_KEEP}
                    type="text"
                    data-filter-field=""
                    aria-label={`Filter ${stone.node.title}`}
                    placeholder={`Filter ${stone.node.title}`}
                    maxLength={MAX_TEXT}
                    spellCheck={false}
                    value={finder.text}
                    onChange={(event) => finder.setText(event.target.value)}
                  />
                  <button type="button" aria-label="Clear filter" onClick={clear}>
                    <X className="size-3.5" aria-hidden />
                  </button>
                </div>
                {Filter !== null && <Filter.Filters finder={finder} />}
                {finder.notice !== null && (
                  <p className="journey-face-notice" role="status">
                    {finder.notice}
                  </p>
                )}
              </div>
            )}
            {linksUnavailable && (
              <div className="journey-face-notice" role="status">
                Some link counts are unavailable.
                <button type="button" className="journey-face-clear" onClick={finder.refresh}>
                  Retry
                </button>
              </div>
            )}
            {(lacking || lost !== null) && (
              <div className="journey-face-notice" role="alert">
                <span>{results.error ?? results.partial ?? lost}</span>
                <button
                  type="button"
                  className="journey-face-clear"
                  onClick={() => {
                    setRefusal(null);
                    setFolded(null);
                    setUnmade(null);
                    if (lacking) finder.retry();
                  }}
                >
                  Retry
                </button>
              </div>
            )}
            {bare !== undefined &&
            !filtering &&
            !coming &&
            Shelf === null &&
            (stoneTotal === 0 || onRows) ? (
              // The map has read the folder and it holds nothing: a list that is still being read, or was not, says so itself.
              bare({
                of: stone.node.id,
                width: bounds.width,
                touch,
                returnedTo,
                reveal,
                onRevealed,
                onThem: setOnRows,
                several: shared,
              })
            ) : coming || (results.hits.length === 0 && results.next === null && Shelf === null) ? (
              <p className="journey-face-empty" role="status">
                {coming || results.status === "loading"
                  ? filtering
                    ? "Filtering…"
                    : "Reading files…"
                  : results.status === "failed"
                    ? null
                    : filtering
                      ? `Nothing matches this filter.`
                      : "Nothing here yet."}
              </p>
            ) : Shelf !== null && book !== null ? (
              <Shelf
                key={shelfKey}
                notebook={book.notebook}
                stone={stone.node.id}
                items={results.hits}
                sort={finder.sort}
                more={results.next !== null}
                onMore={finder.loadMore}
                selected={selectedRow}
                onPick={onPickHit}
                onOpen={(hit) => onOpenRow(hit.node, hit.path)}
                onMenu={onRowContextMenu}
                onOpenPage={book.openPage}
                renderRow={renderRow}
                dateOf={shortDate}
                startAt={kept.key === shelfKey ? kept.top : 0}
                onTop={onShelfTop}
                reveal={reveal}
                onRevealed={onRevealed}
                measure={measure}
              />
            ) : (
              <List
                key={key}
                reading={reading && !filtering && !topic}
                width={bounds.width}
                items={results.hits}
                total={results.count}
                more={results.next !== null}
                failed={results.status === "failed"}
                label={
                  filtering ? `${stone.node.title} filter results` : `${stone.node.title} entries`
                }
                idOf={idOf}
                pitch={
                  touch
                    ? filtering
                      ? TOUCH_MATCH_PITCH
                      : TOUCH_PITCH
                    : filtering
                      ? MATCH_PITCH
                      : ENTRY_PITCH
                }
                startAt={kept.key === key ? kept.top : 0}
                onTop={onTop}
                onMore={finder.loadMore}
                onRetry={finder.retry}
                pager={filtering ? null : PAGER}
                restore={returnedTo != null && returnedTo === reveal}
                reveal={reveal}
                onRevealed={onRevealed}
                measure={measure}
                renderRow={renderRow}
              />
            )}
            {showFilterBar && Filter !== null && agentResolver !== undefined && (
              <Filter.FaceAgents resolver={agentResolver} />
            )}
          </>
        )}
      </div>
    </li>
  );
}
