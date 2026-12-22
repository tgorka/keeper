/**
 * The River view (journey E02 S2; RJ/AD-1, RJ/AD-2, RJ/AD-10): every drive on this device walked as
 * one map ({@link Atlas}), one level at a time over the thread's art. The current collection sits in
 * the river, its parent on the left bank, its child collections on the right. The root holds what is
 * at the top of every drive, and folders of one name in several drives are one stone. The breadcrumb
 * is in every state (INV-14), every word on the map is DOM over a scrim (RJ/AD-10), and everything
 * shown comes from `graph.river` and `graph.find` answers read through `CoreClient` (INV-12, INV-18).
 *
 * The map has the whole view: no bar above or below it. The breadcrumb, the search bar and Options
 * float over its top edge, everything else is in Options or on the stones, and the Inspector rises
 * from the water only when asked for (`I`, Options, Inspect).
 *
 * The bar searches every drive on the map (epic-journey-search; `use-search.ts`). While an answer
 * stands, the search stone is in the river, the current stone waits on the left bank and nobody has
 * travelled: the breadcrumb stays, and ending the search leaves the river as it was. The current
 * stone's own filter is another state with its own field (`use-finder.ts`).
 *
 * Journey E02 S4: a node opens in its own keeper window (`Ctrl Enter`, New window; `new-window.ts`)
 * and a leaf in a trusted viewer over the map (Open, or Enter on the selected row; the shell's
 * `LeafViewer`) that changes nothing on the map when it closes. The view starts at a given focus in
 * a detached window, and in keeper's window travels to the focus of a
 * `keeper://view/journey?focus=…` link opened there (`openedLinkStore`, once per opened link).
 *
 * Over and among the art (journey E02 S5): the light (Soft shade, Original, Dusk; `L`), water,
 * lanterns and the calico (`ambience.tsx`), run by `useAmbience` only while the person's Motion is
 * on (`M`; off at start under reduced motion) and the window is visible and focused (INV-16).
 *
 * The default export of the lazy `graph-journey` chunk: only `src/lib/contributions/journey-view.tsx`
 * imports it, through `React.lazy` (INV-15).
 */
import "./river.css";
import "./river-controls.css";
import "./river-search.css";
import {
  AppWindow,
  BookOpen,
  Copy,
  FilePlus,
  FolderOpen,
  FolderPlus,
  Info,
  Link2,
  ListFilter,
  MapPin,
  MoreHorizontal,
  Pencil,
  Search,
  Sparkles,
  Sun,
  Trash2,
} from "lucide-react";
import {
  type KeyboardEvent,
  type MouseEvent,
  Suspense,
  useCallback,
  useEffect,
  useLayoutEffect,
  useMemo,
  useRef,
  useState,
} from "react";
import { useStore } from "zustand";
import type { NodeRefResolver } from "@/components/a2ui/node-ref-context";
import { nodeRefResolver, type ResolvedNode } from "@/components/a2ui/node-ref-resolver";
import {
  type SelectionRow,
  ShareSelection,
  type ViewPairing,
} from "@/components/context-view/share-selection";
import { coreClient } from "@/lib/core";
import type {
  DomainVm,
  GraphRiverBankVm,
  GraphRiverEdgeVm,
  GraphRiverLinkVm,
  GraphRiverNodeVm,
  GraphRiverOutput,
  GraphRiverStoneVm,
} from "@/lib/core/gen/operations";
import { logFailure } from "@/lib/failure";
import type { LinkTargetVm } from "@/lib/ipc/gen/LinkTargetVm";
import { openedLinkStore } from "@/lib/links/open-link";
import { primaryViewStore } from "@/lib/stores/primary-view";
import { settingsUiStore } from "@/lib/stores/settings-ui";
import { readWireReach, wireReachStore } from "@/lib/stores/wire-reach";
import { LIGHT_LABEL } from "./ambience.ts";
import { Lanterns, LightOverlay, RiverRipples, WaterLayer } from "./ambience.tsx";
import { artSources, preloadArt } from "./art";
import { ALL_DRIVES, type Atlas, driveKey, type Place, type SearchHit } from "./atlas";
import { Breadcrumb, pathLabel } from "./breadcrumb";
import {
  menuPoint,
  RiverContextMenu,
  type RiverMenuEntry,
  type RiverMenuState,
  wantsNativeContextMenu,
} from "./context-menu";
import { useDriveIcons } from "./drive-icons";
import { type DriveLook, DriveLookContext, DriveMark } from "./drive-marks";
import {
  JourneyActionDialog,
  type JourneyActionOutcome,
  type JourneyActionRequest,
} from "./journey-action-dialog";
import {
  aboveBar,
  bankOf,
  isSearchChord,
  isTyping,
  journeyBounds,
  journeyPlacement,
  type KeyAction,
  keyAction,
  LANDSCAPES,
  type LandscapeId,
  landscapeFor,
  type PlacedStone,
  pathTo,
  rowOf,
  STAGE,
  stoneDepth,
  stoneOfRow,
  useSearchChordLabel,
} from "./layout";
import { canOpenWindow, openFileWindow, openNodeWindow } from "./new-window";
import { Pager } from "./pager";
import { drawnEdges, FOUND_IN, RiverEdges, type StoneBox, useRowBoxes } from "./river-edges";
import { type KeptTops, NO_TOPS, RiverStoneFace } from "./river-stone-face";
import { SearchBar, type SearchBarHandle } from "./search-bar";
import type { SearchQuestion } from "./search-question";
import { useBarRoom } from "./search-room";
import {
  FileInspector,
  foundIn,
  hitTitle,
  SEARCH_STONE,
  SEARCH_STONE_VM,
  SearchStone,
} from "./search-stone";
import type { JourneyShell } from "./shell-port";
import { Spike } from "./spike.tsx";
import { Stone, type StonePlace } from "./stone";
import { type Ambience, useAmbience } from "./use-ambience";
import { type Finder, type FinderHit, useFinder } from "./use-finder";
import { useInspector } from "./use-inspector";
import { type RiverFocus, useRiver } from "./use-river";
import { type SearchAnswer, type SearchState, useCypherHelp, useSearch } from "./use-search";
import { WaterInspector } from "./water-inspector";

/** A label is narrower than its boulder: the edges end on the label's near side. */
const LABEL_SHARE = 0.8;

/** The stone's own filter field, wherever it is mounted. */
const FILTER_FIELD = "[data-filter-field]";
/** The first result on the search stone, and the stone itself when it lists none. */
const FIRST_FOUND = `[data-index="0"] [data-row-of="${SEARCH_STONE}"]`;
const FOUND_STONE = "[data-search-answer]";

function Landscape({ id }: { id: LandscapeId }) {
  const sources = artSources(LANDSCAPES[id].art);
  if (sources === null) return null;
  return (
    <picture key={id} className="journey-landscape" aria-hidden>
      <source type="image/avif" srcSet={sources.avif} sizes="100vw" />
      <source type="image/webp" srcSet={sources.webp} sizes="100vw" />
      <img src={sources.fallback} alt="" decoding="async" draggable={false} />
    </picture>
  );
}

function openDriveSettings() {
  settingsUiStore.getState().revealSection("sync");
  primaryViewStore.getState().setView("settings");
}

/**
 * A drive that is not here: Settings › Drives (keeper's window only: a detached window has no
 * Settings), and Retry (re-asks the root frame) when given.
 */
function Absent({
  sentence,
  onRetry,
  settings = true,
}: {
  sentence: string;
  onRetry?: () => void;
  settings?: boolean;
}) {
  return (
    <div className="journey-absent">
      <p>{sentence}</p>
      {settings && (
        <button type="button" className="journey-absent-link" onClick={openDriveSettings}>
          Settings › Drives
        </button>
      )}

      {onRetry !== undefined && (
        <button type="button" className="journey-absent-link" onClick={onRetry}>
          Retry
        </button>
      )}
    </div>
  );
}

interface MapProps {
  frame: GraphRiverOutput;
  selectedRow: string | null;
  onActivate(id: string, place: StonePlace): void;
  onSelectRow(id: string, stone: string, node?: GraphRiverNodeVm): void;
  onOpenRow(node: GraphRiverNodeVm, path?: readonly GraphRiverNodeVm[]): void;
  onAllEntries(stone: GraphRiverStoneVm): void;
  onStoneContextMenu(
    event: MouseEvent<HTMLElement>,
    stone: GraphRiverStoneVm,
    place: StonePlace,
  ): void;
  onRowContextMenu(
    event: MouseEvent<HTMLElement>,
    node: GraphRiverNodeVm,
    stoneId: string,
    hit?: FinderHit,
  ): void;
}

function syntheticChildStone(
  hit: FinderHit,
  focusId: string,
  cached: GraphRiverStoneVm | undefined,
): GraphRiverStoneVm {
  if (cached !== undefined) return cached;
  return {
    node: hit.node,
    role: "child",
    bank: focusId,
    view: { mode: "title", rows: 1, sort: "order", stored: false },
    collections: -1,
    entries: -1,
    rows: [],
    hidden_nodes: 0,
    below_priority: 0,
    hidden_edges: 0,
    unfolded: false,
  };
}

/** What the map needs to stand an answer in the river. */
interface FoundProps {
  /** The answer that stands; `null` leaves the current stone in the river. */
  found: SearchAnswer | null;
  search: SearchState;
  /** The drives on the map. */
  mapDrives: readonly DomainVm[];
  /** The bar is asked and has no answer yet: the stones wait under the water. */
  sunk: boolean;
  /** The result picked on the search stone. */
  picked: string | null;
  canOpenFound(hit: SearchHit): boolean;
  onPickFound(hit: SearchHit): void;
  onOpenFound(hit: SearchHit): void;
  onFoundMenu(event: MouseEvent<HTMLElement>, hit: SearchHit): void;
  onButtonMenu(button: HTMLButtonElement, label: string, entries: RiverMenuEntry[]): void;
  /** The name of the menu that is open. */
  menuOpen: string | null;
  onAsk(question: SearchQuestion): void;
  onLeaveFound(): void;
  /** A row of the current stone to bring into view and focus, and a result of the search's. */
  reveal: string | null;
  onRevealed(): void;
  revealFound: string | null;
  onRevealedFound(): void;
}

/**
 * Journey (E02-REQ-09, E02-REQ-16; 0.14.2 E04-REQ-05/07; 0.14.4 Spike & bottom waterline
 * inspector): one landscape per depth, stones in its slots. The current stone expands into the
 * riverlight scrollable rock face listing all direct items (both sub-collections and files).
 * Right-bank sub-stones scroll smoothly in place with a vertical scroll rail & indicator, and
 * mirror the active filter when searching.
 */
function JourneyMap(
  props: MapProps &
    FoundProps & {
      atlas: Atlas | null;
      onSelectionRows?: (rows: SelectionRow[]) => void;
      ambience: Ambience;
      finder: Finder;
      filterOpen: boolean;
      onToggleFilter(open: boolean): void;
      onToggleDrive(drive: DomainVm): void;
      agentResolver?: NodeRefResolver;
      windowsOpen: "desktop" | "mobile" | false;
      onPickHit(hit: FinderHit): void;
      onNewFile(stone: GraphRiverStoneVm): void;
      onNewFolder(stone: GraphRiverStoneVm): void;
      bankOffset: number;
      bankCache: ReadonlyMap<number, GraphRiverStoneVm>;
      revealed: boolean;
      onTurnPage(delta: 1 | -1): void;
      onScrollBank(delta: number): void;
      onSetBankOffset(offset: number): void;
      onReveal(): void;
      inspector: "closed" | "summary" | "full";
    },
) {
  const {
    frame,
    atlas,
    selectedRow,
    onActivate,
    onSelectRow,
    onOpenRow,
    onAllEntries,
    onStoneContextMenu,
    onRowContextMenu,
    ambience,
    finder,
    filterOpen,
    onToggleFilter,
    onToggleDrive,
    agentResolver,
    windowsOpen,
    onPickHit,
    onNewFile,
    onNewFolder,
    bankOffset,
    bankCache,
    revealed,
    onTurnPage,
    onScrollBank,
    onSetBankOffset,
    onReveal,
    inspector,
    found,
    search,
  } = props;
  const depth = Math.max(frame.path.length, 1);
  const id = landscapeFor(depth);
  const landscape = LANDSCAPES[id];
  const slotCount = landscape.right.length;
  const stage = useRef<HTMLDivElement>(null);
  const wheelAccum = useRef(0);
  const [filterOffset, setFilterOffset] = useState(0);
  const filterKey = finder.results.key;
  const [lastFilterKey, setLastFilterKey] = useState(filterKey);
  if (lastFilterKey !== filterKey) {
    setLastFilterKey(filterKey);
    setFilterOffset(0);
  }

  const ownBank = bankOf(frame, frame.focus);
  /** Where the current stone's lists were scrolled to, while another stone stands in its place. */
  const tops = useRef<KeptTops>(NO_TOPS);
  const hits = found?.hits;
  const about = found?.about;
  const holding = useMemo(
    () =>
      about === undefined ? [] : foundIn(about, frame.focus, (id) => atlas?.isRoot(id) ?? false),
    [about, frame.focus, atlas],
  );
  /** The stone in the river. */
  const riverId = found === null ? frame.focus : SEARCH_STONE;

  // Known child stones by id (from current frame + cached scrolled pages).
  const knownChildren = useMemo(() => {
    const map = new Map<string, GraphRiverStoneVm>();
    for (const s of frame.stones) {
      if (s.role === "child") map.set(s.node.id, s);
    }
    for (const s of bankCache.values()) map.set(s.node.id, s);
    return map;
  }, [frame.stones, bankCache]);

  // Matching collections when filtering/searching: filter right-bank sub-stones too!
  // Hold the previous settled matches while typing (loading) so sub-stones never flash empty.
  const [settledFilter, setSettledFilter] = useState<{
    focus: string;
    stones: GraphRiverStoneVm[];
    directIds: ReadonlySet<string>;
  } | null>(null);

  const liveFilter = useMemo(() => {
    if (!finder.searching) return null;
    if (finder.results.status !== "ready") return undefined;
    const seen = new Set<string>();
    const out: GraphRiverStoneVm[] = [];
    const directIds = new Set<string>();
    for (const hit of finder.results.hits) {
      if (hit.node.kind !== "Collection" || hit.node.id === frame.focus) continue;
      if (seen.has(hit.node.id)) continue;
      seen.add(hit.node.id);
      if (
        finder.scope === "collection" ||
        hit.collection?.id === frame.focus ||
        knownChildren.has(hit.node.id)
      ) {
        directIds.add(hit.node.id);
      }
      out.push(syntheticChildStone(hit, frame.focus, knownChildren.get(hit.node.id)));
    }
    return { focus: frame.focus, stones: out, directIds };
  }, [
    finder.searching,
    finder.results.status,
    finder.results.hits,
    finder.scope,
    frame.focus,
    knownChildren,
  ]);

  useEffect(() => {
    if (!finder.searching) {
      setSettledFilter(null);
    } else if (liveFilter !== undefined && liveFilter !== null) {
      setSettledFilter(liveFilter);
    }
  }, [finder.searching, liveFilter]);

  const activeFilter = !finder.searching
    ? null
    : liveFilter !== undefined
      ? liveFilter
      : settledFilter?.focus === frame.focus
        ? settledFilter
        : null;
  const filteredCollections = activeFilter?.stones ?? null;
  const filteredDirectIds = activeFilter?.directIds ?? null;

  // Effective placement & right-bank window (supports both smooth 1-by-1 scrolling and filtering).
  const { placed, effectiveBank, effectiveEdges, maxScrollOffset, currentScrollOffset } =
    useMemo(() => {
      if (riverId === SEARCH_STONE) {
        // The answer in the river, the stone the person is on where its parent stood, and where most
        // of it was found on the other bank.
        const here = frame.stones.find((stone) => stone.node.id === frame.focus);
        const banked = holding.slice(0, slotCount);
        return {
          placed: [
            { stone: SEARCH_STONE_VM, place: "river" as const, slot: landscape.river },
            ...(here === undefined
              ? []
              : [
                  {
                    stone: { ...here, role: "parent" as const, bank: null },
                    place: "parent" as const,
                    slot: landscape.parent,
                  },
                ]),
            ...banked.map(({ node }, i) => ({
              stone: { ...SEARCH_STONE_VM, node, role: "child" as const, bank: SEARCH_STONE },
              place: "right" as const,
              slot: landscape.right[i],
            })),
          ],
          effectiveBank: undefined,
          effectiveEdges: banked.map(({ node }) => ({
            id: `${FOUND_IN}:${node.id}`,
            relation: FOUND_IN,
            from: SEARCH_STONE,
            to: node.id,
            from_stone: SEARCH_STONE,
            to_stone: node.id,
          })),
          maxScrollOffset: 0,
          currentScrollOffset: 0,
        };
      }
      const basePlaced = journeyPlacement(frame, landscape);
      const nonRight = basePlaced.filter((p) => p.place !== "right");
      const nonChildEdges = frame.edges.filter(
        (e) => !(e.relation === "contains" && e.from_stone === frame.focus),
      );

      if (filteredCollections !== null) {
        const total = filteredCollections.length;
        const maxOff = Math.max(0, total - slotCount);
        const clamped = Math.max(0, Math.min(maxOff, filterOffset));
        const visible = filteredCollections.slice(clamped, clamped + slotCount);
        const rightPlaced: PlacedStone[] = visible.flatMap((stone, i) => {
          const slot = landscape.right[i];
          return slot === undefined ? [] : [{ stone, place: "right" as const, slot }];
        });
        const childEdges: GraphRiverEdgeVm[] = visible
          .filter((stone) => filteredDirectIds === null || filteredDirectIds.has(stone.node.id))
          .map((stone) => ({
            id: `contains:${frame.focus}:${stone.node.id}`,
            relation: "contains",
            from: frame.focus,
            to: stone.node.id,
            from_stone: frame.focus,
            to_stone: stone.node.id,
          }));
        const bank: GraphRiverBankVm = {
          owner: frame.focus,
          stones: visible.map((s) => s.node.id),
          total,
          first: clamped,
          hidden_nodes: Math.max(0, total - visible.length),
          below_priority: 0,
          hidden_edges: 0,
        };
        return {
          placed: [...nonRight, ...rightPlaced],
          effectiveBank: bank,
          effectiveEdges: [...nonChildEdges, ...childEdges],
          maxScrollOffset: maxOff,
          currentScrollOffset: clamped,
        };
      }

      if (ownBank === undefined || ownBank.total === 0) {
        return {
          placed: basePlaced,
          effectiveBank: ownBank,
          effectiveEdges: frame.edges,
          maxScrollOffset: 0,
          currentScrollOffset: 0,
        };
      }

      const reachable = Math.max(0, ownBank.total - ownBank.below_priority);
      const maxOff = Math.max(0, reachable - slotCount);
      if (bankOffset === ownBank.first) {
        return {
          placed: basePlaced,
          effectiveBank: ownBank,
          effectiveEdges: frame.edges,
          maxScrollOffset: maxOff,
          currentScrollOffset: ownBank.first,
        };
      }
      const clamped = Math.max(0, Math.min(maxOff, bankOffset));

      // Build sliding window from `bankCache` (falling back to current frame if a slot is still loading).
      const windowStones: GraphRiverStoneVm[] = [];
      for (let i = 0; i < slotCount && clamped + i < reachable; i += 1) {
        const stone = bankCache.get(clamped + i);
        if (stone !== undefined) windowStones.push(stone);
      }
      if (windowStones.length === 0) {
        return {
          placed: basePlaced,
          effectiveBank: ownBank,
          effectiveEdges: frame.edges,
          maxScrollOffset: maxOff,
          currentScrollOffset: ownBank.first,
        };
      }
      const rightPlaced: PlacedStone[] = windowStones.flatMap((stone, i) => {
        const slot = landscape.right[i];
        return slot === undefined ? [] : [{ stone, place: "right" as const, slot }];
      });
      const childEdges: GraphRiverEdgeVm[] = windowStones.map((stone) => ({
        id: `contains:${frame.focus}:${stone.node.id}`,
        relation: "contains",
        from: frame.focus,
        to: stone.node.id,
        from_stone: frame.focus,
        to_stone: stone.node.id,
      }));
      const bank: GraphRiverBankVm = {
        ...ownBank,
        stones: windowStones.map((s) => s.node.id),
        first: clamped,
      };
      return {
        placed: [...nonRight, ...rightPlaced],
        effectiveBank: bank,
        effectiveEdges: [...nonChildEdges, ...childEdges],
        maxScrollOffset: maxOff,
        currentScrollOffset: clamped,
      };
    }, [
      riverId,
      holding,
      frame,
      landscape,
      filteredCollections,
      filteredDirectIds,
      filterOffset,
      ownBank,
      bankOffset,
      bankCache,
      slotCount,
    ]);

  const rowLayout = useMemo(
    () => [frame, finder.results.hits, currentScrollOffset, hits],
    [frame, finder.results.hits, currentScrollOffset, hits],
  );
  const [rows, measure] = useRowBoxes(stage, rowLayout);
  const rightPlaced = placed.filter((p) => p.place === "right");
  const hasChildren = rightPlaced.length > 0;
  const currentRiverStone = placed.find((p) => p.place === "river")?.stone;
  const expanded =
    found !== null ||
    finder.searching ||
    filterOpen ||
    (currentRiverStone !== undefined &&
      currentRiverStone.entries + currentRiverStone.collections > 0);

  // Only this map knows the filtered, scrolled bank and the entries on the expanded face.
  const { onSelectionRows } = props;
  useLayoutEffect(() => {
    if (!onSelectionRows || atlas === null) return;
    const listed =
      hits !== undefined
        ? hits.flatMap(({ placed }) => placed ?? [])
        : finder.results.status === "ready"
          ? finder.results.hits
          : [];
    onSelectionRows(selectionRows(atlas, placed, expanded ? listed : undefined));
  }, [atlas, placed, expanded, hits, finder.results.status, finder.results.hits, onSelectionRows]);

  const [size, setSize] = useState({ width: STAGE.width, height: STAGE.height });
  useLayoutEffect(() => {
    const el = stage.current;
    if (el === null) return;
    const resize = () => {
      const { clientWidth: width, clientHeight: height } = el;
      if (width && height)
        setSize((old) => (old.width === width && old.height === height ? old : { width, height }));
    };
    resize();
    if (typeof ResizeObserver === "undefined") return;
    const observer = new ResizeObserver(resize);
    observer.observe(el);
    return () => observer.disconnect();
  }, []);

  // Room at the foot of the map for the waterline inspector, while it is open.
  const bottomReserve =
    size.width <= 630 || inspector === "closed"
      ? 0
      : inspector === "full"
        ? Math.min(310, Math.round(size.height * 0.42))
        : Math.min(168, Math.round(size.height * 0.24));

  // A phone's bar unfolds over the map's foot: what the words typed there find stands over it.
  const barRoom = useBarRoom(
    stage,
    size.width <= 630 && found !== null && search.unfolded && search.question.how !== "cypher",
  );
  const bounds = useMemo(() => {
    const all = journeyBounds(placed, size.width, size.height, expanded, bottomReserve);
    const answer = barRoom === 0 ? undefined : all.get(SEARCH_STONE);
    if (answer !== undefined) all.set(SEARCH_STONE, aboveBar(answer, size.height, barRoom));
    return all;
  }, [placed, size, expanded, bottomReserve, barRoom]);
  const riverBounds = bounds.get(riverId);
  const leftId = found === null ? frame.parent : frame.focus;
  const parentBox = leftId == null ? undefined : bounds.get(leftId);

  const edges = useMemo(() => {
    const boxes = new Map<string, StoneBox>();
    for (const { stone, place } of placed) {
      const rect = bounds.get(stone.node.id);
      if (!rect) continue;
      boxes.set(stone.node.id, {
        x: (100 * (rect.left + rect.width / 2)) / size.width,
        y: (100 * (rect.top + rect.height / 2)) / size.height,
        width:
          (100 * rect.width * (expanded && place === "river" ? 0.89 : LABEL_SHARE)) / size.width,
        height: (100 * rect.height) / size.height,
        stacked: size.width <= 630,
      });
    }
    return drawnEdges(effectiveEdges, boxes, rows);
  }, [effectiveEdges, bounds, placed, size, rows, expanded]);

  // Right-bank scroll track & pager anchor coordinates.
  const bankMetrics = useMemo(() => {
    if (rightPlaced.length === 0) return null;
    let top = Number.POSITIVE_INFINITY;
    let bottom = Number.NEGATIVE_INFINITY;
    let right = 0;
    let left = Number.POSITIVE_INFINITY;
    for (const p of rightPlaced) {
      const r = bounds.get(p.stone.node.id);
      if (!r) continue;
      top = Math.min(top, r.top);
      bottom = Math.max(bottom, r.top + r.height);
      left = Math.min(left, r.left);
      right = Math.max(right, r.left + r.width);
    }
    if (!Number.isFinite(top)) return null;
    return { top, bottom, left, right, height: Math.max(60, bottom - top) };
  }, [rightPlaced, bounds]);

  const scrollBankBy = useCallback(
    (delta: number) => {
      if (maxScrollOffset <= 0) return;
      if (filteredCollections !== null) {
        setFilterOffset((prev) => Math.max(0, Math.min(maxScrollOffset, prev + delta)));
      } else {
        onScrollBank(delta);
      }
    },
    [maxScrollOffset, filteredCollections, onScrollBank],
  );

  const jumpBankTo = useCallback(
    (offset: number) => {
      const clamped = Math.max(0, Math.min(maxScrollOffset, Math.round(offset)));
      if (filteredCollections !== null) setFilterOffset(clamped);
      else onSetBankOffset(clamped);
    },
    [maxScrollOffset, filteredCollections, onSetBankOffset],
  );

  // Attach a non-passive wheel listener on the stage so smooth right-bank scrolling prevents page
  // scrolling cleanly without browser passive-listener warnings.
  const wheelRef = useRef({ maxScrollOffset, width: size.width, scrollBankBy });
  wheelRef.current = { maxScrollOffset, width: size.width, scrollBankBy };
  useEffect(() => {
    void frame.focus;
    wheelAccum.current = 0;
  }, [frame.focus]);
  useEffect(() => {
    const el = stage.current;
    if (el === null) return;
    const onWheel = (event: globalThis.WheelEvent) => {
      const { maxScrollOffset: maxOff, width: w, scrollBankBy: scroll } = wheelRef.current;
      if (maxOff <= 0 || w <= 630) return;
      const target = event.target instanceof Element ? event.target : null;
      const overRight =
        target?.closest('[data-place="right"], .journey-bank-track, .journey-bank-pager') !== null;
      if (!overRight) {
        const stageRect = el.getBoundingClientRect();
        if (event.clientX < stageRect.left + stageRect.width * 0.68) return;
        if (target?.closest(".journey-stone-expanded, .journey-water-inspector") !== null) return;
      }
      event.preventDefault();
      wheelAccum.current += event.deltaY;
      const threshold = 34;
      if (Math.abs(wheelAccum.current) >= threshold) {
        const steps = Math.trunc(wheelAccum.current / threshold);
        wheelAccum.current -= steps * threshold;
        scroll(Math.sign(steps) * Math.min(2, Math.abs(steps)));
      }
    };
    el.addEventListener("wheel", onWheel, { passive: false });
    return () => el.removeEventListener("wheel", onWheel);
  }, []);

  const trackGrab = useRef(0);
  const next = landscapeFor(depth + 1);
  const showBankTrack =
    maxScrollOffset > 0 && bankMetrics !== null && size.width > 630 && effectiveBank !== undefined;
  const trackThumbRatio =
    effectiveBank !== undefined && effectiveBank.total > 0
      ? Math.max(
          0.18,
          Math.min(1, slotCount / Math.max(1, effectiveBank.total - effectiveBank.below_priority)),
        )
      : 1;
  const trackThumbHeight =
    bankMetrics !== null ? Math.max(26, bankMetrics.height * trackThumbRatio) : 26;
  const clampedThumbOffset = Math.max(0, Math.min(maxScrollOffset, currentScrollOffset));
  const trackThumbY =
    bankMetrics !== null && maxScrollOffset > 0
      ? ((bankMetrics.height - trackThumbHeight) * clampedThumbOffset) / maxScrollOffset
      : 0;

  return (
    <>
      <div
        ref={ambience.backdropRef}
        className="journey-stage journey-backdrop"
        data-landscape={id}
        aria-hidden
      >
        <Landscape id={id} />
        <LightOverlay scene={id} light={ambience.light} />
        <Lanterns scene={id} hot={ambience.hot} lit={ambience.lit} />
        {ambience.motion && (
          <WaterLayer scene={id} ripple={ambience.ripple} onRippleEnd={ambience.clearRipple} />
        )}
      </div>
      <div
        ref={stage}
        className="journey-stage journey-plane"
        data-landscape={id}
        data-sunk={props.sunk ? "" : undefined}
        data-found={found === null ? undefined : ""}
        onTransitionEnd={measure}
      >
        {ambience.motion && riverBounds && <RiverRipples bounds={riverBounds} />}
        <RiverEdges key={riverId} edges={edges} />
        <ul className="journey-stones" aria-label="Stones">
          {placed.map(({ stone, place, slot }) =>
            place === "river" && found !== null ? (
              <SearchStone
                key={stone.node.id}
                answer={found}
                waiting={search.waiting}
                order={search.order}
                onOrder={search.setOrder}
                drives={props.mapDrives}
                several={atlas?.several ?? false}
                bounds={bounds.get(stone.node.id) ?? { left: 0, top: 0, width: 0, height: 0 }}
                measure={measure}
                cutout={landscape.recordsCutout}
                mixed={hasChildren}
                selected={props.picked}
                windowsOpen={windowsOpen}
                canOpen={props.canOpenFound}
                onPick={props.onPickFound}
                onOpen={props.onOpenFound}
                onMenu={props.onFoundMenu}
                onButtonMenu={props.onButtonMenu}
                menuOpen={props.menuOpen}
                onMore={search.loadMore}
                onRetry={search.retry}
                onLeaveTop={props.onLeaveFound}
                reveal={props.revealFound}
                onRevealed={props.onRevealedFound}
                onAsk={props.onAsk}
              />
            ) : place === "river" && expanded ? (
              <RiverStoneFace
                key={stone.node.id}
                atlas={atlas}
                stone={stone}
                bounds={bounds.get(stone.node.id) ?? { left: 0, top: 0, width: 0, height: 0 }}
                measure={measure}
                cutout={landscape.recordsCutout}
                root={depth === 1}
                hasChildren={hasChildren}
                selectedRow={selectedRow}
                finder={finder}
                filterOpen={filterOpen}
                tops={tops}
                reveal={props.reveal}
                onRevealed={props.onRevealed}
                onToggleFilter={onToggleFilter}
                onToggleDrive={onToggleDrive}
                agentResolver={agentResolver}
                windowsOpen={windowsOpen}
                onInspectStone={(s) => onActivate(s.node.id, "river")}
                onOpenRow={onOpenRow}
                onPickHit={onPickHit}
                onNewFile={onNewFile}
                onNewFolder={onNewFolder}
                onStoneContextMenu={(event, s) => onStoneContextMenu(event, s, "river")}
                onRowContextMenu={(event, hit) =>
                  onRowContextMenu(event, hit.node, hit.collection?.id ?? stone.node.id, hit)
                }
              />
            ) : (
              <Stone
                key={stone.node.id}
                stone={stone}
                place={place}
                x={slot.x}
                y={slot.y}
                scale={slot.scale}
                bounds={bounds.get(stone.node.id)}
                cutout={slot.cutout}
                floor={slot.floor}
                scrim={slot.scrim}
                root={depth === 1}
                selectedRow={selectedRow}
                {...(found === null
                  ? {}
                  : place === "parent"
                    ? { eyebrow: "Back to", here: true }
                    : {
                        note: foundNote(holding, stone.node.id, found.rest || found.cut !== null),
                      })}
                onActivate={(s, p) => {
                  if (found === null || p !== "right") onActivate(s.node.id, p);
                  // Where it was found: the answer is narrowed to it, and nobody travels.
                  else {
                    const { id, title } = s.node;
                    props.onAsk({ ...found.question, under: { id, title } });
                  }
                }}
                onSelectRow={onSelectRow}
                onOpenRow={onOpenRow}
                onStoneContextMenu={onStoneContextMenu}
                onRowContextMenu={onRowContextMenu}
                onAllEntries={onAllEntries}
                onPreview={place === "right" ? () => preloadArt(LANDSCAPES[next].art) : undefined}
              />
            ),
          )}
        </ul>
        {showBankTrack && bankMetrics !== null && (
          <div
            className="journey-bank-track"
            aria-hidden
            title="Scroll sub-collections"
            style={{
              top: bankMetrics.top,
              height: bankMetrics.height,
            }}
            onPointerDown={(event) => {
              if (event.button !== 0) return;
              event.preventDefault();
              event.stopPropagation();
              const track = event.currentTarget;
              trackGrab.current =
                event.target === track
                  ? trackThumbHeight / 2
                  : event.clientY - (event.target as HTMLElement).getBoundingClientRect().top;
              track.setPointerCapture?.(event.pointerId);
              const ratio =
                (event.clientY - track.getBoundingClientRect().top - trackGrab.current) /
                Math.max(1, bankMetrics.height - trackThumbHeight);
              jumpBankTo(ratio * maxScrollOffset);
            }}
            onPointerMove={(event) => {
              if (!event.currentTarget.hasPointerCapture?.(event.pointerId)) return;
              const ratio =
                (event.clientY -
                  event.currentTarget.getBoundingClientRect().top -
                  trackGrab.current) /
                Math.max(1, bankMetrics.height - trackThumbHeight);
              jumpBankTo(ratio * maxScrollOffset);
            }}
          >
            <div
              className="journey-bank-thumb"
              style={{
                height: trackThumbHeight,
                transform: `translateY(${trackThumbY}px)`,
              }}
            />
          </div>
        )}
        {effectiveBank !== undefined &&
          effectiveBank.total > 0 &&
          (effectiveBank.total > slotCount || effectiveBank.below_priority > 0) && (
            <div
              className="journey-bank-pager"
              style={
                bankMetrics !== null && size.width > 630
                  ? {
                      top: Math.min(size.height - bottomReserve - 36, bankMetrics.bottom + 8),
                      left: (bankMetrics.left + bankMetrics.right) / 2,
                    }
                  : undefined
              }
            >
              <Pager
                bank={effectiveBank}
                revealed={revealed}
                onTurn={(delta) => {
                  if (filteredCollections !== null) {
                    scrollBankBy(delta * slotCount);
                  } else {
                    onTurnPage(delta);
                  }
                }}
                onReveal={onReveal}
              />
            </div>
          )}
        {found === null &&
          filteredCollections !== null &&
          filteredCollections.length === 0 &&
          ownBank !== undefined &&
          ownBank.total > 0 && (
            <div className="journey-bank-empty" role="status">
              No matching collections
            </div>
          )}
        {size.width > 630 && (
          <Spike
            scene={id}
            focus={frame.focus}
            width={size.width}
            height={size.height}
            parentBox={parentBox}
            bottomReserve={bottomReserve}
            ambient={ambience.ambient}
            motion={ambience.motion}
          />
        )}
      </div>
    </>
  );
}

/** "9 found here"; "9+" while not all of the answer is read. */
function foundNote(
  holding: readonly { node: GraphRiverNodeVm; count: number }[],
  id: string,
  rest: boolean,
): string {
  const count = holding.find(({ node }) => node.id === id)?.count ?? 0;
  return `${count}${rest ? "+" : ""} found here`;
}

/** The stones of one bank or one stone's rows a key moves within, in order. */
function siblings(map: HTMLElement, target: HTMLElement, frame: GraphRiverOutput): HTMLElement[] {
  const rowOf = target.dataset.rowOf;
  if (rowOf !== undefined) {
    return [...map.querySelectorAll<HTMLElement>(`[data-row-of="${CSS.escape(rowOf)}"]`)];
  }
  const id = target.dataset.stoneButton;
  if (id === undefined) return [];
  // The right bank can be smoothly scrolled or filtered independently of `frame.banks`; navigate
  // the rendered right-bank stones directly when focused on one.
  if (target.closest('[data-place="right"]') !== null) {
    return Array.from(
      map.querySelectorAll<HTMLElement>('[data-place="right"] [data-stone-button]'),
    );
  }
  const bank = frame.banks.find((b) => b.stones.includes(id));
  if (bank === undefined) return [];
  return bank.stones.flatMap((stone) => {
    const el = map.querySelector<HTMLElement>(`[data-stone-button="${CSS.escape(stone)}"]`);
    return el === null ? [] : [el];
  });
}

/** The row the person selected: its node when known, and the stone (collection) it was picked in. */
interface Selection {
  id: string;
  holder: string | null;
  node: GraphRiverNodeVm | null;
  path?: readonly GraphRiverNodeVm[];
}

/** Whether a press landed on the art, and on nothing that is there to be pressed. */
const onScenery = (target: EventTarget): boolean =>
  target instanceof Element &&
  target.closest(
    ".journey-search, .journey-stone, button, a, input, select, textarea, [role='link']",
  ) === null;

/**
 * The row `el` is on: the thing itself, in a list or a table, or the row or the first thing of the
 * cell whose button it is.
 */
const rowAt = (el: Element | null): HTMLElement | null =>
  el?.closest<HTMLElement>("[data-row]") ??
  el?.closest(".journey-face-row, td")?.querySelector<HTMLElement>("[data-row]") ??
  null;

/** The name of the Options menu. */
const OPTIONS = "Map options";
const MENU = '[role="menu"]';
/** The inspector, as focus moves in and out of it. */
const INSPECTOR = ".journey-water-inspector";

/** Where a stone sits, read back from its `data-place`. */
const PLACES: readonly StonePlace[] = ["river", "parent", "right", "source"];
const placeOf = (el: HTMLElement): StonePlace => {
  const place = el.closest<HTMLElement>("[data-place]")?.dataset.place;
  return PLACES.find((p) => p === place) ?? "right";
};

/** The journey node a resolved link focuses: the journey view with a node focus, else `null`. */
export function journeyFocusOf(target: LinkTargetVm | null): RiverFocus | null {
  if (target === null || target.kind !== "view" || target.view !== "journey") return null;
  const focus = target.focus;
  if (focus === undefined || focus.kind !== "node") return null;
  if (focus.domain === undefined || focus.node === undefined) return null;
  return { domain: focus.domain, server: focus.server ?? null, node: focus.node };
}

/**
 * How many opened links (`openedLinkStore.count`) the River view has followed: each is followed
 * once, whether it arrived while the view was mounted or opened the view (D1.3's hand-off).
 */
let followedLinks = 0;

/** Test-only: forget which opened links were followed. */
export function resetFollowedLinksForTest(): void {
  followedLinks = 0;
}

/** Scope local node ids to their drive. No graph id or locator is a file id. */
export function journeyRowKey(domain: DomainVm, node: string): string {
  return JSON.stringify([domain.server, domain.domain, node]);
}

/** Mirror StoneBody, including compact records on the right bank and source stones. */
function selectionRows(
  atlas: Atlas,
  placed: readonly { stone: GraphRiverStoneVm; place: StonePlace }[],
  expandedHits?: readonly FinderHit[],
): SelectionRow[] {
  const rows = placed.flatMap(({ stone, place }) => {
    if (place === "parent") return [];
    if (place === "river" && expandedHits) return expandedHits.map((hit) => hit.node);
    const { mode } = stone.view;
    const count =
      stone.role === "source" || (place === "right" && mode === "records")
        ? 1
        : mode === "records"
          ? stone.rows.length
          : mode === "names" && stone.role !== "current"
            ? 3
            : 0;
    return stone.rows.slice(0, count).map(({ node }) => node);
  });
  return rows.flatMap((node) =>
    atlas
      .placesOf(node.id)
      .slice(0, 1)
      .map(({ drive, id }) => ({ id: journeyRowKey(drive, id), label: node.title })),
  );
}

export interface RiverViewProps {
  /** Only the paired desktop supplies approved refs, keyed by journeyRowKey. */
  pairing?: ViewPairing;
  /** Start at this node (a detached window's), not at the first domain's root. */
  focus?: RiverFocus;
  /**
   * A detached window (journey E02 S4): no Settings or primary-view links, and opened links are
   * keeper's window's to follow.
   */
  detached?: boolean;
  /** The focus's title, each time a frame lands: a detached window's document title. */
  onFocusTitle?(title: string): void;
  /**
   * What only keeper's shell can do (its own windows, the leaf viewer over the files cache), given
   * by the desktop binding and absent on the web, where Open hides and New window opens a tab
   * (RJ/AD-14): this chunk imports no shell command, so the web page bundles none.
   */
  shell?: JourneyShell;
}

export default function RiverView({
  pairing,
  focus,
  detached = false,
  onFocusTitle,
  shell,
}: RiverViewProps) {
  // The first frame's focus: the window's, else a journey link opened in keeper's window before the
  // view mounted (it switched to this view), once.
  const [initial] = useState(() => {
    const { latest, count } = openedLinkStore.getState();
    const opened = !detached && count > followedLinks ? journeyFocusOf(latest) : null;
    return { focus: focus ?? opened ?? undefined, count };
  });
  const river = useRiver(initial.focus);
  const { frame, shown, status, atlas, error } = river;
  const client = coreClient();
  const [selection, setSelection] = useState<Selection | null>(null);
  const [inspectorOpen, setInspectorOpen] = useState(false);
  const [inspectorFull, setInspectorFull] = useState(false);
  /** Which drive's part of a merged stone the inspector shows, by `driveKey`. */
  const [inspectIn, setInspectIn] = useState<string | null>(null);
  const [mapFilterOpen, setMapFilterOpen] = useState(false);
  const [openLeaf, setOpenLeaf] = useState<{
    node: GraphRiverNodeVm;
    place: Place;
    path: readonly GraphRiverNodeVm[];
    returnTo: HTMLElement | null;
  } | null>(null);
  const [actionDialog, setActionDialog] = useState<JourneyActionRequest | null>(null);
  const [journeyRows, setJourneyRows] = useState<SelectionRow[]>([]);
  const updateJourneyRows = useCallback((rows: SelectionRow[]) => {
    setJourneyRows((last) =>
      last.length === rows.length &&
      rows.every((row, i) => row.id === last[i]?.id && row.label === last[i]?.label)
        ? last
        : rows,
    );
  }, []);
  const modalOpen = openLeaf !== null || actionDialog !== null;
  const [contextMenu, setContextMenu] = useState<RiverMenuState | null>(null);
  const viewRef = useRef<HTMLElement>(null);
  const mapRef = useRef<HTMLElement>(null);
  /**
   * What to focus once it is mounted: it takes the place of what is about to go. The wish ends when
   * it is granted, and when anything else takes focus: then the person is there.
   */
  const focusAfter = useRef<string | null>(null);
  const searchRef = useRef<SearchBarHandle>(null);
  const selectedRow = selection?.id ?? null;
  /**
   * A travel the map started while focus was inside it: its target. When that frame lands and the
   * focused stone went with the old one (focus fell to the page), the current stone takes focus.
   * A watch tick, or a travel started from outside the map, never moves focus.
   */
  const travelFocus = useRef<string | null>(null);
  /** The press under way folded the bar: its click does nothing more. */
  const foldedByPress = useRef(false);
  /** The stone travelled to is to be filtered: its field takes focus instead. */
  const filterThere = useRef(false);

  const path = frame?.path ?? [];
  const depth = Math.max(path.length, 1);
  // Light, water, lanterns and the calico (journey E02 S5). Motion off — reduced motion at start,
  // or the person's toggle — is K0 → K2 at once too (EXPERIENCE.md › Keyframes): the CSS reads
  // `data-motion`.
  const ambience = useAmbience(frame === null ? null : landscapeFor(depth), frame?.focus ?? null);

  const current =
    frame === null ? null : (frame.stones.find((stone) => stone.node.id === frame.focus) ?? null);
  const finder = useFinder(atlas, current, shown.hidden, river.tick);
  /** The drives this frame was read from: another when one has come to this device. */
  const here = Object.keys(frame?.revisions ?? {})
    .sort()
    .join("\n");
  const search = useSearch(atlas, shown.hidden, river.tick, here);
  // A mistake in a query is said in the panel while that is open, and stands on no stone.
  const found =
    search.answer === null || (search.answer.problem !== null && search.unfolded)
      ? null
      : search.answer;
  const cypher = search.question.how === "cypher";
  // For the query that is written, and for the questions offered before a word is.
  const asking = cypher || search.question.text.trim() === "";
  const help = useCypherHelp(atlas, shown.hidden, search.unfolded && asking, search.question);
  /** The result picked on the search stone: the map's own selection waits for the search to end. */
  const [pickedId, setPickedId] = useState<string | null>(null);
  const picked =
    pickedId === null ? null : (found?.hits.find((hit) => hit.id === pickedId) ?? null);
  /** A row to bring into view on the current stone, once it is listed. */
  const [reveal, setReveal] = useState<string | null>(null);
  const onRevealed = useCallback(() => setReveal(null), []);
  const [revealFound, setRevealFound] = useState<string | null>(null);
  const onRevealedFound = useCallback(() => setRevealFound(null), []);
  const [refusal, setRefusal] = useState<string | null>(null);
  const standing = found !== null;
  useEffect(() => {
    if (standing) return;
    setPickedId(null);
    setRevealFound(null);
    setRefusal(null);
  }, [standing]);

  /** The drives on the map, those that are not on this device yet too: the bar waits for them. */
  const mapDrives = (atlas?.drives ?? []).filter(
    (drive) => !shown.hidden.includes(driveKey(drive)),
  );

  /** The current stone's own filter, its field focused. The bar is another search. */
  const startFilter = () => {
    if (current === null) return;
    search.end();
    setMapFilterOpen(true);
    focusAfter.current = FILTER_FIELD;
  };

  const icons = useDriveIcons(client, atlas, frame !== null, river.tick, shell?.pictures);
  const look = useMemo<DriveLook>(
    () => ({ atlas, hidden: shown.hidden, icons }),
    [atlas, shown.hidden, icons],
  );
  /** The places of a stone, in the drives on the map. */
  const onMap = (places: readonly Place[]) =>
    places.filter(({ drive }) => !shown.hidden.includes(driveKey(drive)));

  // The inspected node, while the inspector is open: the selected row, else the current stone. A
  // stone of several drives is inspected in one of them.
  const chosen = standing ? (picked === null ? null : (picked.placed?.node.id ?? "")) : selectedRow;
  const inspected = inspectorOpen ? (chosen ?? frame?.focus ?? null) : null;
  const inspectedAll = inspected === null || atlas === null ? [] : atlas.foldersOf(inspected);
  const inspectedSeen = onMap(inspectedAll);
  // A search finds things in a drive that is off the map, when it is asked of that drive.
  const inspectedPlaces = inspectedSeen.length === 0 ? inspectedAll : inspectedSeen;
  const inspectedAt =
    inspectedPlaces.find(({ drive }) => driveKey(drive) === inspectIn) ??
    inspectedPlaces[0] ??
    null;
  const inspector = useInspector(inspectedAt?.drive ?? null, inspectedAt?.id ?? null, river.tick);
  const incomingShown = river.asked.selected !== null && river.asked.selected === inspected;

  const focusStone = useCallback((id: string | undefined) => {
    if (id === undefined) return;
    mapRef.current?.querySelector<HTMLElement>(`[data-stone-button="${CSS.escape(id)}"]`)?.focus();
  }, []);

  /**
   * The cell each thing in a table was last gone to in, by its id: one can stand in many rows, and
   * the person comes back to the one they left. A new question has other cells.
   */
  const cells = useRef<{ of: SearchQuestion | null; at: Map<string, string> }>({
    of: null,
    at: new Map(),
  });
  const goneTo = (target: EventTarget) => {
    const of = found?.question ?? null;
    if (cells.current.of !== of) cells.current = { of, at: new Map() };
    const { row, at } = (target instanceof Element ? rowAt(target) : null)?.dataset ?? {};
    if (row !== undefined && at !== undefined) cells.current.at.set(row, at);
  };

  // Closing the inspector or the filter unmounts the control pressed: focus moves to what takes its
  // place, once that is mounted.
  useEffect(() => {
    const wanted = focusAfter.current;
    if (wanted === null) return;
    const target = viewRef.current?.querySelector<HTMLElement>(wanted);
    if (target == null) return;
    focusAfter.current = null;
    target.focus();
  });
  const stoneButton = (id: string) => `[data-stone-button="${CSS.escape(id)}"]`;
  const setInspector = (open: boolean) => {
    if (!open) {
      if (inspector.editing) inspector.cancel();
      setInspectorFull(false);
      if (
        frame !== null &&
        viewRef.current?.querySelector(INSPECTOR)?.contains(document.activeElement)
      ) {
        const row = picked === null ? null : `[data-row="${CSS.escape(picked.id)}"]`;
        if (picked !== null && row !== null && mapRef.current?.querySelector(row) === null) {
          // Scrolled away since: what was inspected comes back into view with the cursor on it.
          setRevealFound(picked.id);
        } else {
          const at = picked === null ? undefined : cells.current.at.get(picked.id);
          const cell = at === undefined ? null : `${row}[data-at="${at}"]`;
          // Read again since, it may stand in another cell: then the first that has it.
          const there = cell !== null && mapRef.current?.querySelector(cell) != null;
          focusAfter.current = (there ? cell : row) ?? stoneButton(frame.focus);
        }
      }
    } else if (!inspectorOpen && !mapRef.current?.contains(document.activeElement)) {
      // Asked for from a menu that is gone now.
      focusAfter.current = `${INSPECTOR} [data-fold]`;
    }
    setInspectorOpen(open);
  };

  /** Focus the first result, or the search stone when it lists none; whether one stands. */
  const top = found?.hits[0]?.id ?? null;
  const focusFound = (): boolean => {
    const answer = mapRef.current?.querySelector<HTMLElement>(FOUND_STONE) ?? null;
    if (answer === null) return false;
    const first = answer.querySelector<HTMLElement>(FIRST_FOUND);
    const list = answer.querySelector<HTMLElement>(".journey-face-scroller");
    const table = answer.querySelector<HTMLElement>("[data-answer-table]");
    if (table === null && first === null && top !== null) {
      // Scrolled away from it: the list goes back to its top first. A table may still be on its way:
      // the stone has the cursor until it is there.
      if (list === null) answer.focus({ preventScroll: true });
      setRevealFound(top);
      return true;
    }
    for (const one of [list, table]) if (one !== null) one.scrollTop = 0;
    // A table's first row may have nothing to go to, and all of it: then it has the cursor itself.
    const target = first ?? table?.querySelector<HTMLElement>("[data-row]") ?? table ?? answer;
    target.focus({ preventScroll: true });
    return true;
  };

  /** Out of the bar: down into the answer, or one step of Escape (EXPERIENCE.md › Escape). */
  const leaveBar = (to: "answer" | "bar") => {
    if (to === "answer") {
      // Nothing to go down to: the cursor stays where it is.
      if (found === null) return;
      search.fold();
      focusFound();
    } else if (search.unfolded) {
      search.fold();
      if (!focusFound()) focusStone(frame?.focus);
    } else if (search.answer !== null || search.waiting) {
      search.end();
      if (frame !== null) focusAfter.current = stoneButton(frame.focus);
    } else focusStone(frame?.focus);
  };

  // What had focus went when a stone took another's place, or another answer its list: what stands in
  // the river takes it. Focus a person let go of, by pressing the water, is not brought back, and a
  // row that was scrolled away is not either.
  const held = useRef<Element | null>(null);
  /** What had it when a menu took it: a menu that only copied something gives it back. */
  const beforeMenu = useRef<Element | null>(null);
  const lost = () => {
    const gone = held.current;
    if (gone === null || gone.isConnected || focusAfter.current !== null) return;
    held.current = null;
    const active = document.activeElement;
    if (active !== null && active !== document.body) return;
    const back = gone.closest(MENU) === null ? null : beforeMenu.current;
    if (back instanceof HTMLElement && back.isConnected) {
      back.focus({ preventScroll: true });
      return;
    }
    if (!focusFound()) focusStone(frame?.focus);
  };
  // biome-ignore lint/correctness/useExhaustiveDependencies: each of them may have unmounted what had focus.
  useEffect(lost, [found?.question, search.unfolded]);
  useEffect(() => {
    // A row that a reading took away is told below, with the one that takes its place.
    const { current } = held;
    if (current?.closest("[data-index]") === null && rowAt(current) === null) lost();
  });

  // A tick can take the result that has focus out of the answer: the next one has it then, else the
  // field. One that others were laid above is brought back into view. A person's own scroll takes
  // it away before this is drawn.
  const listed = useRef({ found, order: search.order });
  /** The result that has focus while this is drawn, before it goes. */
  const focusedRow = rowAt(document.activeElement);
  const focused =
    focusedRow?.dataset.rowOf === SEARCH_STONE ? (focusedRow.dataset.row ?? null) : null;
  // biome-ignore lint/correctness/useExhaustiveDependencies: only another reading takes a row away.
  useEffect(() => {
    const { found: was, order } = listed.current;
    listed.current = { found, order: search.order };
    // Another question's answer, or none, is told above.
    if (focused === null || found === null || was?.question !== found.question) return;
    if (document.activeElement !== document.body) return;
    // The person put them in another order: it begins at its top.
    if (order !== search.order) {
      focusFound();
      return;
    }
    const has = (id: string) => found.hits.some((hit) => hit.id === id);
    if (has(focused)) {
      setRevealFound(focused);
      return;
    }
    const at = was.hits.findIndex(({ id }) => id === focused);
    const next = was.hits.slice(at + 1).find(({ id }) => has(id));
    if (next === undefined) {
      searchRef.current?.focus();
      return;
    }
    const row = mapRef.current?.querySelector<HTMLElement>(`[data-row="${CSS.escape(next.id)}"]`);
    if (row == null) setRevealFound(next.id);
    else row.focus();
  }, [found]);

  // Travelling by any way ends the search: the person has gone on. A stone that gained or lost a
  // drive is the same stone.
  const stood = useRef(frame?.focus ?? null);
  const { end } = search;
  const searching = search.answer !== null || search.waiting;
  useEffect(() => {
    const [was, now] = [stood.current, frame?.focus ?? null];
    stood.current = now;
    if (!searching || was === null || now === null) return;
    const parts = now.split("+");
    if (!was.split("+").some((id) => parts.includes(id))) end();
  }, [frame?.focus, searching, end]);

  const activate = (id: string, place: StonePlace) => {
    if (frame === null) return;
    if (standing && id === frame.focus) {
      // Back to the stone the person never left.
      search.end();
      return;
    }
    setSelection(null);
    if (id === frame.focus) {
      // The current stone: inspect the collection itself (Flow E); no row's links stay drawn.
      river.showIncoming(null);
      if (selectedRow === null) setInspector(true);
      return;
    }
    if (found !== null) {
      leaveFilter();
      uncover(found.hits.flatMap((hit) => (hit.placed?.collection?.id === id ? [hit.drive] : [])));
    }
    travelFocus.current = mapRef.current?.contains(document.activeElement) ? id : null;
    river.travel(id, stoneDepth(frame, id, place === "source"));
  };

  // A crumb is the map's own travel too: the crumb activated becomes the current crumb (a span,
  // not focusable), so focus lands on the new focus stone, as after a travel from the map.
  const jump = (node: GraphRiverNodeVm, at: number) => {
    setSelection(null);
    travelFocus.current = node.id;
    // The focus's own crumb, after a selected row: deselect (and hide its incoming links), no
    // travel.
    if (frame !== null && node.id === frame.focus) {
      river.showIncoming(null);
      return;
    }
    river.travel(node.id, at);
  };

  // Keeper's window follows each journey link opened in it (D1.3's hand-off), once: to that node on
  // that domain. A detached window never does.
  const goTo = river.goTo;
  useEffect(() => {
    if (detached) return;
    followedLinks = Math.max(followedLinks, initial.count);
    const follow = (state: { latest: LinkTargetVm | null; count: number }) => {
      if (state.count <= followedLinks) return;
      followedLinks = state.count;
      const next = journeyFocusOf(state.latest);
      if (next === null) return;
      setSelection(null);
      goTo(next);
    };
    // A link opened between the first render and this effect.
    follow(openedLinkStore.getState());
    return openedLinkStore.subscribe(follow);
  }, [detached, goTo, initial.count]);

  // The focus's title, for a detached window's document title.
  const focusNodeTitle = path[path.length - 1]?.title ?? null;
  useEffect(() => {
    if (focusNodeTitle !== null) onFocusTitle?.(focusNodeTitle);
  }, [focusNodeTitle, onFocusTitle]);

  /**
   * Whether standalone OS file viewer windows are available here (desktop shell only; phones fall
   * back to the in-app `LeafViewer` dialog, and the web extension has no shell — 0.14.2 review H1).
   */
  const fileWindowsOpen =
    shell !== undefined && (shell.canOpenFileWindow ? shell.canOpenFileWindow() : true);

  /**
   * Open `target` (or the selected row): standalone OS window on desktop (0.14.2 E04-REQ-01),
   * or the in-app `LeafViewer` modal dialog on phones (review H1 / H1-R).
   */
  const openViewer = (target?: GraphRiverNodeVm, leafPath?: readonly GraphRiverNodeVm[]) => {
    if (frame === null || atlas === null || shell === undefined) return;
    const node =
      target ??
      (selectedRow === null
        ? undefined
        : (rowOf(frame, selectedRow) ?? selection?.node ?? undefined));
    if (node === undefined) return;
    if (fileWindowsOpen) {
      void openFileWindow(node, shell.openWindow);
      return;
    }
    const [place] = atlas.placesOf(node.id);
    if (place === undefined) return;
    const holder =
      stoneOfRow(frame, node.id)?.node.id ?? (selection?.id === node.id ? selection.holder : null);
    const fromHit = leafPath ?? (selection?.id === node.id ? selection.path : undefined);
    const resolvedPath =
      fromHit !== undefined && fromHit.length > 0
        ? fromHit
        : holder !== null
          ? pathTo(frame, holder)
          : frame.path;
    const returnTo = document.activeElement instanceof HTMLElement ? document.activeElement : null;
    setOpenLeaf({ node: { ...node, id: place.id }, place, path: resolvedPath, returnTo });
  };

  /**
   * New window (E02-REQ-32) on stone `id`: the stone a key or button is on (a row's own stone — a
   * leaf is never a river focus, INV-13), else the selected row's stone, else the current stone.
   */
  const newWindow = (id?: string) => {
    if (frame === null) return;
    // Where a search found something need not be on this frame of the map.
    const holder = found?.hits.find(({ placed }) => placed?.collection?.id === id)?.placed
      ?.collection;
    if (id !== undefined && id !== frame.focus && holder != null) {
      void openNodeWindow(holder, shell?.openWindow ?? null);
      return;
    }
    // The map's own selection waits, unseen, while an answer stands.
    const selectedStone =
      selectedRow === null || standing ? undefined : stoneOfRow(frame, selectedRow);
    const stoneId = id ?? selectedStone?.node.id ?? frame.focus;
    const stone = frame.stones.find((s) => s.node.id === stoneId);
    if (stone !== undefined) void openNodeWindow(stone.node, shell?.openWindow ?? null);
  };
  // New window: a tab of the extension page on the web, else the shell's own window.
  const windowsOpen = canOpenWindow(shell?.openWindow ?? null);

  /** Draw no incoming links but `id`'s: another selection hides those shown. */
  const keepIncomingOf = (id: string | null) => {
    if (river.asked.selected !== null && river.asked.selected !== id) river.showIncoming(null);
  };

  /** A click selects in place; only an explicit Inspect opens the inspector. */
  const selectFile = (
    id: string,
    holder: string,
    node?: GraphRiverNodeVm,
    path?: readonly GraphRiverNodeVm[],
  ) => {
    if (frame === null) return;
    keepIncomingOf(id);
    setSelection({ id, holder, node: node ?? rowOf(frame, id) ?? null, path });
  };

  /** A search result or an entry: travel to its collection and select it (E02-REQ-28). */
  const pick = (hit: FinderHit) => {
    if (frame === null) return;
    if (hit.node.kind === "Collection") {
      setSelection(null);
      // A travel draws no incoming links; staying here, the ones shown go with the selection.
      if (hit.node.id !== frame.focus) {
        travelFocus.current = hit.node.id;
        river.travel(hit.node.id, hit.path.length + 1);
      } else keepIncomingOf(null);
      return;
    }
    const holder = hit.collection?.id ?? null;
    if (holder === null || holder === frame.focus) keepIncomingOf(hit.node.id);
    setSelection({ id: hit.node.id, holder, node: hit.node, path: hit.path });
    if (holder !== null && holder !== frame.focus) {
      river.travel(holder, Math.max(hit.path.length, 1));
    }
  };

  // ── What can be done with a result (EXPERIENCE.md › Acting on a row) ──

  const canOpenFound = (hit: SearchHit): boolean =>
    hit.placed === null ? shell?.openLink !== undefined : shell !== undefined;

  /** What an answer opens on the map is seen whole there: not under the filter of the stone left. */
  const leaveFilter = () => {
    if (!mapFilterOpen && !finder.searching) return;
    finder.clearSearch();
    setMapFilterOpen(false);
  };
  /** What was found in a drive that is off the map is seen there once that is back on it. */
  const uncover = (drives: readonly DomainVm[]) => {
    for (const drive of new Set(drives)) {
      if (shown.hidden.includes(driveKey(drive))) river.toggleDrive(drive);
    }
  };

  const openFound = (hit: SearchHit) => {
    if (frame === null) return;
    if (hit.placed?.node.kind === "Collection") {
      leaveFilter();
      uncover([hit.drive]);
      // The search ends when its stone is reached.
      if (hit.placed.node.id === frame.focus) search.end();
      else pick(hit.placed);
    } else if (hit.placed !== null) {
      setPickedId(hit.id);
      openViewer(hit.placed.node, hit.placed.path);
    } else if (hit.file !== null) {
      setPickedId(hit.id);
      const title = hitTitle(hit);
      const refused = `keeper could not open ${title} here.`;
      void shell?.openLink?.(hit.file.link).then(
        (opened) => setRefusal(opened ? null : refused),
        (error: unknown) => {
          logRiverFailure(error);
          setRefusal(refused);
        },
      );
    }
  };

  /** Travel to the collection that holds a result and show it there, picked. */
  const showOnMap = (hit: FinderHit, drive: DomainVm) => {
    if (frame === null) return;
    const holder = hit.collection?.id ?? null;
    leaveFilter();
    uncover([drive]);
    keepIncomingOf(null);
    setSelection({ id: hit.node.id, holder, node: hit.node, path: hit.path });
    setReveal(hit.node.id);
    if (holder === null || holder === frame.focus) search.end();
    else river.travel(holder, Math.max(hit.path.length, 1));
  };

  const inspectFound = (hit: SearchHit) => {
    setPickedId(hit.id);
    setInspector(true);
  };

  const openFoundMenu = (event: MouseEvent<HTMLElement>, hit: SearchHit) => {
    if (wantsNativeContextMenu(event.target)) return;
    event.preventDefault();
    const { x, y } = menuPoint(event);
    const { placed, file } = hit;
    const folder = placed?.node.kind === "Collection" ? placed.node : null;
    /** What "this folder" is: the folder itself, or the one that holds the file. */
    const under = folder ?? placed?.collection ?? null;
    const link = placed?.node.link ?? file?.link ?? "";
    const entries: RiverMenuEntry[] = [
      ...(folder !== null || canOpenFound(hit)
        ? [
            {
              kind: "item" as const,
              id: "found-open",
              label: "Open",
              icon:
                folder === null ? (
                  <BookOpen className="size-3.5" />
                ) : (
                  <FolderOpen className="size-3.5" />
                ),
              shortcut: "↵",
              onSelect: () => openFound(hit),
            },
          ]
        : []),
      ...(folder !== null && windowsOpen
        ? [
            {
              kind: "item" as const,
              id: "found-window",
              label: "Open in a window",
              icon: <AppWindow className="size-3.5" />,
              shortcut: "Ctrl ↵",
              onSelect: () => void openNodeWindow(folder, shell?.openWindow ?? null),
            },
          ]
        : []),
      ...(placed !== null && placed.collection !== null
        ? [
            {
              kind: "item" as const,
              id: "found-show",
              label: "Show on the map",
              icon: <MapPin className="size-3.5" />,
              onSelect: () => showOnMap(placed, hit.drive),
            },
          ]
        : []),
      {
        kind: "item",
        id: "found-inspect",
        label: "Inspect",
        icon: <Info className="size-3.5" />,
        shortcut: "I",
        onSelect: () => inspectFound(hit),
      },
      ...(under !== null && atlas?.isRoot(under.id) !== true
        ? [
            {
              kind: "item" as const,
              id: "found-under",
              label: "Only under this folder",
              icon: <Search className="size-3.5" />,
              onSelect: () => askAgain({ under: { id: under.id, title: under.title } }),
            },
          ]
        : []),
      { kind: "separator", id: "sep-copy" },
      {
        kind: "item",
        id: "found-copy-link",
        label: "Copy link",
        icon: <Copy className="size-3.5" />,
        onSelect: () => copyText(link),
      },
      {
        kind: "item",
        id: "found-copy-title",
        label: "Copy title",
        icon: <Copy className="size-3.5" />,
        onSelect: () => copyText(hitTitle(hit)),
      },
    ];
    setContextMenu({ x, y, label: `${hitTitle(hit)} actions`, entries });
  };

  /** The answer that stands, asked again with some of its question changed. */
  const askAgain = (part: Partial<SearchQuestion>) => {
    if (found === null) return;
    const next = { ...found.question, ...part };
    // A query is run; words are asked by being there.
    if (next.how === "cypher") search.run(next);
    else search.change(next);
  };

  // An agent surface's NodeRef focuses the journey as a pick does (E03-REQ-06): read through a
  // ref, so the resolver (and what it has read) lives as long as the map and the frame's revision.
  const pickRef = useRef(pick);
  pickRef.current = pick;
  const revision = frame?.revision ?? null;
  // A new frame revision reads the titles again; a step within one revision does not. A change of the
  // wire's settings drops every node read under the old reach.
  const reachGeneration = useStore(wireReachStore, (state) => state.generation);
  // biome-ignore lint/correctness/useExhaustiveDependencies: the revision and the reach key the reads
  const agentResolver = useMemo(
    () =>
      nodeRefResolver({
        client: coreClient(),
        domains: atlas?.drives ?? null,
        reach: readWireReach,
        focus: ({ node, path, domain }: ResolvedNode) => {
          const drive = atlas?.drives.find(
            (one) => one.domain === domain.domain && one.server === domain.server,
          );
          if (atlas === null || drive === undefined) return;
          const own = (one: GraphRiverNodeVm) => ({ ...one, id: atlas.idOf(drive, one.id) });
          const above = atlas.pathOf(drive, path);
          const collection = node.kind === "Collection" ? null : (above[above.length - 1] ?? null);
          pickRef.current({ node: own(node), incoming: 0, collection, path: above });
        },
      }),
    [atlas, revision, reachGeneration],
  );

  /** An incoming link's source: travel to its collection and select it (Flow B step 3). */
  const openLink = (link: GraphRiverLinkVm) => {
    if (frame === null || atlas === null || inspectedAt === null || link.collection == null) return;
    const own = (node: GraphRiverNodeVm) => atlas.idOf(inspectedAt.drive, node.id);
    const [source, holder] = [own(link.source), own(link.collection)];
    // Staying here, the links drawn go with the selection; a travel draws none anyway.
    const here = atlas.placesOf(frame.focus).some(({ id }) => id === link.collection?.id);
    if (here) {
      keepIncomingOf(source);
      search.end();
    }
    setSelection({
      id: source,
      holder: here ? frame.focus : holder,
      node: { ...link.source, id: source },
    });
    if (!here) river.travel(holder, stoneDepth(frame, holder, true));
  };

  // The map's own travel landed (or its crumb deselected the row): if the focused stone, row or
  // crumb went with the old frame, the current stone takes focus. Focus anywhere else (the search
  // field, the pager, the sidebar) is the person's: kept.
  // biome-ignore lint/correctness/useExhaustiveDependencies: a deselect by crumb lands here too.
  useEffect(() => {
    if (frame === null || travelFocus.current === null) return;
    // A stone reached by one drive's id is the whole stone's once its frame lands.
    if (
      travelFocus.current !== frame.focus &&
      !frame.focus.split("+").includes(travelFocus.current)
    ) {
      return;
    }
    travelFocus.current = null;
    const active = document.activeElement;
    if (filterThere.current) {
      filterThere.current = false;
      // Unless the person went on to write somewhere else meanwhile.
      if (!isTyping(active)) focusAfter.current = FILTER_FIELD;
      return;
    }
    if (active !== null && active !== document.body && active.isConnected) return;
    focusStone(frame.focus);
  }, [frame, selectedRow]);

  const closeFilter = () => {
    finder.clearSearch();
    setMapFilterOpen(false);
    if (current) focusAfter.current = stoneButton(current.node.id);
  };
  const onKeyDown = (event: KeyboardEvent<HTMLElement>) => {
    if (frame === null || event.defaultPrevented) return;
    if (event.key === "Escape" && current && !standing && (mapFilterOpen || finder.searching)) {
      event.preventDefault();
      closeFilter();
      return;
    }
    if (isTyping(event.target)) return;
    const action = keyAction(event.key, {
      ctrl: event.ctrlKey,
      meta: event.metaKey,
      alt: event.altKey,
    });
    if (action === null) return;
    const map = mapRef.current;
    if (map === null) return;
    const target = event.target instanceof HTMLElement ? event.target : null;
    // On the breadcrumb or Options, only the keys that mean one thing anywhere are the map's.
    if (
      target?.closest(".journey-topline") != null &&
      !["inspector", "light", "motion", "deselect"].includes(action.type)
    ) {
      return;
    }
    // Enter opens the stone or selects the row it is on; on any other control it is that
    // control's own (Options, Retry…).
    const hitId = rowAt(target)?.dataset.row;
    if (found !== null && target !== null) {
      const result = found.hits.find((one) => one.id === hitId);
      if (onFoundKey(event, action.type, target, result)) return;
    }
    const hit = hitId ? finder.results.hits.find((h) => h.node.id === hitId) : undefined;
    if (action.type === "open") {
      const stone = target?.dataset.stoneButton;
      const row = target?.dataset.row;
      if (target !== null && stone !== undefined) {
        event.preventDefault();
        activate(stone, placeOf(target));
      } else if (row !== undefined) {
        event.preventDefault();
        if (hit) {
          if (hit.node.kind === "Collection") pick(hit);
          else if (row === selectedRow && shell) openViewer(hit.node, hit.path);
          else selectFile(row, hit.collection?.id ?? frame.focus, hit.node, hit.path);
        } else if (row === selectedRow && shell) openViewer();
        else selectFile(row, target?.dataset.rowOf ?? frame.focus);
      }
      return;
    }
    // Ctrl Enter: the stone or row it is on, else the selection, opens in its own window.
    if (action.type === "new-window") {
      const leaf =
        hit ??
        (target?.dataset.stoneButton === undefined && target?.dataset.row === undefined
          ? finder.results.hits.find((h) => h.node.id === selectedRow)
          : undefined);
      if (leaf && shell && leaf.node.kind !== "Collection") {
        event.preventDefault();
        openViewer(leaf.node, leaf.path);
        return;
      }
      if (!windowsOpen) return;
      event.preventDefault();
      if (leaf?.node.kind === "Collection")
        void openNodeWindow(leaf.node, shell?.openWindow ?? null);
      else if (leaf?.collection) void openNodeWindow(leaf.collection, shell?.openWindow ?? null);
      else newWindow(target?.dataset.stoneButton ?? target?.dataset.rowOf);
      return;
    }
    event.preventDefault();
    switch (action.type) {
      case "parent":
        if (frame.parent != null) activate(frame.parent, "parent");
        return;
      case "first-child": {
        const firstRight = map.querySelector<HTMLElement>(
          '[data-place="right"] [data-stone-button]',
        );
        if (firstRight !== null) {
          firstRight.focus();
          return;
        }
        focusStone(bankOf(frame, frame.focus)?.stones[0]);
        return;
      }
      case "move": {
        if (target === null) return;
        const list = siblings(map, target, frame);
        const index = list.indexOf(target);
        if (index < 0) {
          // From the current stone: into its rows, or its bank.
          const rows = map.querySelectorAll<HTMLElement>(
            `[data-row-of="${CSS.escape(frame.focus)}"]`,
          );
          if (target.dataset.stoneButton === frame.focus && rows.length > 0) {
            rows[action.delta > 0 ? 0 : rows.length - 1].focus();
          }
          return;
        }
        list[Math.min(Math.max(index + action.delta, 0), list.length - 1)]?.focus();
        return;
      }
      case "deselect":
        // An open inspector closes first; the next Escape deselects, and hides its incoming links.
        if (inspectorOpen) {
          setInspector(false);
          return;
        }
        setSelection(null);
        river.showIncoming(null);
        focusStone(frame.focus);
        return;
      case "inspector":
        setInspector(!inspectorOpen);
        return;
      case "light":
        ambience.cycleLight();
        return;
      case "motion":
        ambience.toggleMotion();
        return;
    }
  };

  /** A key on the map while an answer stands; whether it was the search's. */
  const onFoundKey = (
    event: KeyboardEvent<HTMLElement>,
    key: KeyAction["type"],
    target: HTMLElement,
    hit: SearchHit | undefined,
  ): boolean => {
    switch (key) {
      case "open":
        // On a stone or the arrow at a row's end, Enter presses it.
        if (hit === undefined || target.dataset.row === undefined) return true;
        event.preventDefault();
        if (hit.placed?.node.kind === "Collection" || canOpenFound(hit)) openFound(hit);
        else setPickedId(hit.id);
        return true;
      case "new-window": {
        event.preventDefault();
        const on = target.dataset.stoneButton;
        const one = hit ?? (on === undefined ? picked : null);
        if (one == null) {
          // The stone it is on, or nothing: what is selected on the map is not seen now.
          if (on !== undefined && windowsOpen) newWindow(on);
        } else if (one.placed?.node.kind !== "Collection") {
          if (canOpenFound(one)) openFound(one);
        } else if (windowsOpen) void openNodeWindow(one.placed.node, shell?.openWindow ?? null);
        return true;
      }
      case "inspector":
        if (hit === undefined || (inspectorOpen && hit.id === picked?.id)) return false;
        event.preventDefault();
        inspectFound(hit);
        return true;
      case "parent":
        event.preventDefault();
        search.end();
        return true;
      case "move":
        if (target.dataset.stoneButton !== frame?.focus) return false;
        event.preventDefault();
        focusFound();
        return true;
      case "deselect":
        event.preventDefault();
        if (inspectorOpen) setInspector(false);
        else search.end();
        return true;
      default:
        return false;
    }
  };

  /** The view's own keys outside the map: the search chord anywhere, the menu key, and I / Esc. */
  const onViewKeyDown = (event: KeyboardEvent<HTMLElement>) => {
    if (modalOpen) return;
    if (
      (event.key === "ContextMenu" || (event.shiftKey && event.key === "F10")) &&
      event.target instanceof HTMLElement &&
      !wantsNativeContextMenu(event.target)
    ) {
      event.preventDefault();
      event.target.dispatchEvent(
        new MouseEvent("contextmenu", { bubbles: true, cancelable: true }),
      );
      return;
    }
    if (isSearchChord(event.nativeEvent)) {
      // The River view's own search, not the shell's palette (Flow C step 1).
      event.preventDefault();
      event.stopPropagation();
      searchRef.current?.open();
      return;
    }
    if (event.isDefaultPrevented() || isTyping(event.target)) return;
    if (event.target instanceof Node && mapRef.current?.contains(event.target)) return;
    if (frame === null || event.ctrlKey || event.metaKey || event.altKey) return;
    if (event.key === "Escape" && inspectorOpen) {
      event.preventDefault();
      setInspector(false);
      focusStone(frame.focus);
    } else if (event.key === "i" || event.key === "I") {
      event.preventDefault();
      setInspector(!inspectorOpen);
    } else if (event.key === "l" || event.key === "L") {
      event.preventDefault();
      ambience.cycleLight();
    } else if (event.key === "m" || event.key === "M") {
      event.preventDefault();
      ambience.toggleMotion();
    }
  };

  /** Read the map, its lists and the inspector again after a change. */
  const refresh = () => {
    river.retry();
    finder.refresh();
    inspector.retry();
  };
  /** Follow a rename or a delete; whether the map travelled off a stone that is gone. */
  const settleOutcome = (outcome: JourneyActionOutcome): boolean => {
    if (outcome.kind === "created" || outcome.proposed) return false;
    if (outcome.kind === "renamed") {
      setSelection((prev) =>
        prev !== null && prev.id === outcome.nodeId && prev.node != null
          ? { ...prev, node: { ...prev.node, title: outcome.title } }
          : prev,
      );
      return false;
    }
    if (outcome.nodeId === selectedRow) {
      setSelection(null);
      river.showIncoming(null);
    }
    if (frame === null || atlas === null) return false;
    // A stone another drive on the map still has stays; else the map goes to what held it — the
    // current stone's own holder, or the one above any stone of the path.
    if (onMap(atlas.placesOf(outcome.nodeId)).length > 1) return false;
    const at = frame.path.findIndex((crumb) => crumb.id === outcome.nodeId);
    if (at <= 0) return false;
    setSelection(null);
    atlas.forget();
    river.travel(frame.path[at - 1].id, at);
    return true;
  };

  // Something new goes to a stone's folder in a drive, and a rename or a delete to one drive's node:
  // the dialog asks which when there are several.
  const createIn = (kind: "create-file" | "create-folder", node: GraphRiverNodeVm) =>
    setActionDialog({
      kind,
      parentId: node.id,
      parentTitle: node.title,
      places: atlas === null ? [] : onMap(atlas.foldersOf(node.id)),
    });
  const change = (kind: "rename" | "delete", node: GraphRiverNodeVm, places?: readonly Place[]) => {
    const at = places ?? (atlas === null ? [] : onMap(atlas.placesOf(node.id)));
    setActionDialog(
      kind === "rename"
        ? { kind, node, currentName: node.title, places: at }
        : { kind, node, places: at },
    );
  };

  // 0.14.2 E04-REQ-08: right-click context menus on every surface of River Journey.
  const logRiverFailure = useMemo(() => logFailure("journey.river"), []);
  const copyText = (value: string) => {
    void navigator.clipboard?.writeText(value).catch(logRiverFailure);
  };
  const copyEntries = (node: GraphRiverNodeVm): RiverMenuEntry[] => [
    { kind: "separator", id: "sep-copy" },
    {
      kind: "item",
      id: "copy-title",
      label: "Copy name",
      icon: <Copy className="size-3.5" />,
      onSelect: () => copyText(node.title),
    },
    {
      kind: "item",
      id: "copy-link",
      label: "Copy keeper link",
      icon: <Copy className="size-3.5" />,
      onSelect: () => copyText(node.link),
    },
  ];
  const createEntries = (id: string, node: GraphRiverNodeVm): RiverMenuEntry[] => [
    {
      kind: "item",
      id: `${id}new-file`,
      label: `New file in ${node.title}…`,
      icon: <FilePlus className="size-3.5" />,
      onSelect: () => createIn("create-file", node),
    },
    {
      kind: "item",
      id: `${id}new-folder`,
      label: `New folder in ${node.title}…`,
      icon: <FolderPlus className="size-3.5" />,
      onSelect: () => createIn("create-folder", node),
    },
  ];
  const changeEntries = (id: string, node: GraphRiverNodeVm): RiverMenuEntry[] =>
    frame?.path[0]?.id === node.id
      ? []
      : [
          {
            kind: "item",
            id: `rename-${id}`,
            label: "Rename…",
            icon: <Pencil className="size-3.5" />,
            onSelect: () => change("rename", node),
          },
          {
            kind: "item",
            id: `delete-${id}`,
            label: "Delete…",
            icon: <Trash2 className="size-3.5" />,
            onSelect: () => change("delete", node),
          },
        ];

  const openStoneContextMenu = (
    event: MouseEvent<HTMLElement>,
    stone: GraphRiverStoneVm,
    place: StonePlace,
  ) => {
    if (wantsNativeContextMenu(event.target)) return;
    event.preventDefault();
    const { x, y } = menuPoint(event);
    const isCurrent = frame !== null && stone.node.id === frame.focus;
    const entries: RiverMenuEntry[] = [
      {
        kind: "item",
        id: "open-or-inspect",
        label: isCurrent ? `Inspect ${stone.node.title}` : `Open ${stone.node.title}`,
        icon: isCurrent ? <Info className="size-3.5" /> : <FolderOpen className="size-3.5" />,
        onSelect: () => {
          if (!isCurrent) activate(stone.node.id, place);
          else {
            setSelection(null);
            setPickedId(null);
            setInspector(true);
          }
        },
      },
    ];
    if (windowsOpen) {
      entries.push({
        kind: "item",
        id: "new-window",
        label: "Open in new window",
        icon: <AppWindow className="size-3.5" />,
        shortcut: "Ctrl ↵",
        onSelect: () => newWindow(stone.node.id),
      });
    }
    entries.push(
      {
        kind: "item",
        id: "filter-here",
        label: `Filter inside ${stone.node.title}`,
        icon: <Search className="size-3.5" />,
        onSelect: () => {
          finder.setScope("collection");
          if (isCurrent) {
            startFilter();
            return;
          }
          activate(stone.node.id, place);
          setMapFilterOpen(true);
          travelFocus.current = stone.node.id;
          filterThere.current = true;
        },
      },
      { kind: "separator", id: "sep-manage" },
      ...createEntries("", stone.node),
      ...changeEntries("stone", stone.node),
      ...copyEntries(stone.node),
    );
    setContextMenu({ x, y, label: `${stone.node.title} actions`, entries });
  };

  const openRowContextMenu = (
    event: MouseEvent<HTMLElement>,
    node: GraphRiverNodeVm,
    stoneId: string,
    hit?: FinderHit,
  ) => {
    if (wantsNativeContextMenu(event.target)) return;
    event.preventDefault();
    const { x, y } = menuPoint(event);
    const isCollection = node.kind === "Collection";
    const entries: RiverMenuEntry[] = [];
    if (!isCollection && shell !== undefined) {
      entries.push({
        kind: "item",
        id: "open-file",
        label: fileWindowsOpen ? "Open in standalone window" : "Open",
        icon: <BookOpen className="size-3.5" />,
        onSelect: () =>
          openViewer(node, hit?.path ?? (frame !== null ? pathTo(frame, stoneId) : undefined)),
      });
    } else if (isCollection) {
      entries.push({
        kind: "item",
        id: "go-collection",
        label: `Open ${node.title}`,
        icon: <FolderOpen className="size-3.5" />,
        onSelect: () => {
          if (hit) pick(hit);
          else activate(node.id, "right");
        },
      });
    }
    entries.push(
      {
        kind: "item",
        id: "inspect-row",
        label: "Inspect",
        icon: <Info className="size-3.5" />,
        onSelect: () => {
          selectFile(node.id, stoneId, node, hit?.path);
          setInspector(true);
        },
      },
      {
        kind: "item",
        id: "incoming-links",
        label: river.asked.selected === node.id ? "Hide incoming links" : "Show incoming links",
        icon: <Link2 className="size-3.5" />,
        onSelect: () => {
          selectFile(node.id, stoneId, node, hit?.path);
          river.showIncoming(river.asked.selected === node.id ? null : node.id);
        },
      },
      { kind: "separator", id: "sep-manage" },
      ...(isCollection ? createEntries("row-", node) : []),
      ...changeEntries("row", node),
      ...copyEntries(node),
    );
    setContextMenu({ x, y, label: `${node.title} actions`, entries });
  };

  const openCrumbContextMenu = (
    event: MouseEvent<HTMLElement>,
    node: GraphRiverNodeVm,
    crumbDepth: number,
  ) => {
    if (wantsNativeContextMenu(event.target)) return;
    event.preventDefault();
    const { x, y } = menuPoint(event);
    const entries: RiverMenuEntry[] = [
      {
        kind: "item",
        id: "jump-crumb",
        label: `Go to ${node.title}`,
        icon: <FolderOpen className="size-3.5" />,
        onSelect: () => jump(node, crumbDepth),
      },
    ];
    if (windowsOpen) {
      entries.push({
        kind: "item",
        id: "crumb-window",
        label: "Open in new window",
        icon: <AppWindow className="size-3.5" />,
        onSelect: () => void openNodeWindow(node, shell?.openWindow ?? null),
      });
    }
    entries.push(...copyEntries(node).filter((entry) => entry.id !== "copy-title"));
    setContextMenu({ x, y, label: `${node.title} actions`, entries });
  };

  /** The menu of a button on a stone, under it; pressed again, it closes. */
  const openButtonMenu = (button: HTMLButtonElement, label: string, entries: RiverMenuEntry[]) => {
    if (contextMenu?.label === label) {
      setContextMenu(null);
      button.focus();
      return;
    }
    const { left, bottom } = button.getBoundingClientRect();
    setContextMenu({ trigger: button, x: left, y: bottom + 4, label, entries });
  };

  const searchChord = useSearchChordLabel();
  /** Options: everything the map can do that is not on a stone. A right click on the water opens it. */
  const openMapContextMenu = (event: MouseEvent<HTMLElement>) => {
    const button =
      event.currentTarget instanceof HTMLButtonElement ? event.currentTarget : undefined;
    if (!button && wantsNativeContextMenu(event.target)) return;
    if (button && contextMenu?.label === OPTIONS) {
      setContextMenu(null);
      button.focus();
      return;
    }
    event.preventDefault();
    const { x, y } = menuPoint(event);
    const file = standing ? null : (selection?.node ?? null);
    const drives = atlas?.several ? atlas.drives : [];
    const kept = atlas === null || frame === null ? [] : onMap(atlas.placesOf(frame.focus));
    const entries: RiverMenuEntry[] = [
      ...(shell !== undefined && file !== null && file.kind !== "Collection"
        ? [
            {
              kind: "item" as const,
              id: "map-open",
              label: `Open ${file.title}`,
              icon: <BookOpen className="size-3.5" />,
              shortcut: "↵",
              onSelect: () => openViewer(),
            },
            { kind: "separator" as const, id: "sep-map-open" },
          ]
        : []),
      ...(current !== null
        ? [
            ...createEntries("map-", current.node),
            { kind: "separator" as const, id: "sep-map-create" },
          ]
        : []),
      {
        kind: "item",
        id: "map-search",
        label: `Search ${within}`,
        icon: <Search className="size-3.5" />,
        shortcut: searchChord,
        onSelect: () => searchRef.current?.open(),
      },
      ...(current !== null
        ? [
            {
              kind: "item" as const,
              id: "map-filter",
              label: `Filter in ${current.node.title}`,
              icon: <ListFilter className="size-3.5" />,
              onSelect: startFilter,
            },
          ]
        : []),
      ...drives.map((drive): RiverMenuEntry => {
        const off = shown.hidden.includes(driveKey(drive));
        const missing = atlas?.missing.includes(drive) ?? false;
        return {
          kind: "item",
          id: `map-drive-${driveKey(drive)}`,
          label: drive.domain,
          icon: <DriveMark drive={drive} />,
          checked: !off && !missing,
          // The last drive of the current stone stays on the map.
          disabled: missing || (!off && kept.length === 1 && kept[0].drive === drive),
          onSelect: () => river.toggleDrive(drive),
        };
      }),
      { kind: "separator", id: "sep-map-look" },
      {
        kind: "item",
        id: "map-light",
        label: `Light: ${LIGHT_LABEL[ambience.light]}`,
        icon: <Sun className="size-3.5" />,
        shortcut: "L",
        onSelect: ambience.cycleLight,
      },
      {
        kind: "item",
        id: "map-motion",
        label: "Motion",
        icon: <Sparkles className="size-3.5" />,
        shortcut: "M",
        checked: ambience.motion,
        onSelect: ambience.toggleMotion,
      },
      {
        kind: "item",
        id: "map-inspector",
        label: "Inspector",
        icon: <Info className="size-3.5" />,
        shortcut: "I",
        checked: inspectorOpen,
        disabled: frame === null,
        onSelect: () => setInspector(!inspectorOpen),
      },
    ];
    if (windowsOpen && frame !== null) {
      entries.push(
        { kind: "separator", id: "sep-window" },
        {
          kind: "item",
          id: "map-new-window",
          label: "Open current stone in new window",
          icon: <AppWindow className="size-3.5" />,
          shortcut: "Ctrl ↵",
          onSelect: () => newWindow(),
        },
      );
    }
    const anchor = button?.getBoundingClientRect();
    button?.focus();
    setContextMenu({
      trigger: button,
      x: anchor?.left ?? x,
      y: anchor ? anchor.bottom + 6 : y,
      label: OPTIONS,
      entries,
    });
  };
  // A focus whose domain this device does not list names that domain, never "Reading drives…".
  const mapName =
    river.absent ??
    (atlas === null ? null : atlas.several ? ALL_DRIVES : (atlas.drives[0]?.domain ?? null));
  /** What the bar searches, in words. */
  const within = atlas?.several ? "every drive" : (mapName ?? "the drives");
  // The breadcrumb ends with the selected row when it is one of the focus's own (Flow A step 6). A
  // search travels nowhere: what is picked on its stone is not said here (INV-14).
  const row =
    frame === null || selection === null || selection.holder !== frame.focus
      ? null
      : (rowOf(frame, selection.id) ?? selection.node);

  return (
    <DriveLookContext value={look}>
      <section
        ref={viewRef}
        className="journey-view"
        data-layout="journey"
        aria-label="River"
        data-motion={ambience.motion ? "full" : "reduce"}
        data-light={ambience.light}
        data-ambient={ambience.ambient}
        onKeyDown={onViewKeyDown}
        // A press gives a button no focus in a Mac's webview.
        onPointerDown={(event) => goneTo(event.target)}
        onFocus={(event) => {
          if (event.target.closest(MENU) !== null && held.current?.closest(MENU) == null) {
            beforeMenu.current = held.current;
          }
          held.current = event.target;
          goneTo(event.target);
          const wanted = focusAfter.current;
          if (wanted !== null && !event.target.matches(wanted)) focusAfter.current = null;
          // Nor is a row still being looked for brought to a person who is typing.
          if (!isTyping(event.target)) return;
          setReveal(null);
          setRevealFound(null);
        }}
      >
        {pairing && (
          <ShareSelection
            surface="journey"
            pairing={pairing}
            rows={frame && status === "ready" && !error && !modalOpen ? journeyRows : []}
          />
        )}
        {refusal !== null && (
          <div role="alert" className="journey-error" inert={modalOpen}>
            <p>{refusal}</p>
            <button type="button" className="journey-error-retry" onClick={() => setRefusal(null)}>
              Dismiss
            </button>
          </div>
        )}
        {/* While the mobile leaf dialog is open, the view behind it is inert (review H1-R). */}
        {error !== null && (
          <div role="alert" className="journey-error" inert={modalOpen}>
            <p>{error}</p>
            <button type="button" className="journey-error-retry" onClick={river.retry}>
              Retry
            </button>
          </div>
        )}
        <div className="journey-body" inert={modalOpen}>
          <div className="journey-map-shell">
            <nav
              ref={mapRef}
              className="journey-map"
              aria-label={`River map, ${pathLabel(path, mapName)}`}
              aria-busy={status === "loading"}
              data-lantern={ambience.hot >= 0 ? "" : undefined}
              onKeyDown={onKeyDown}
              onContextMenu={openMapContextMenu}
              onPointerEnter={ambience.handlers.onPointerEnter}
              onPointerMove={ambience.handlers.onPointerMove}
              onPointerLeave={ambience.handlers.onPointerLeave}
              onMouseDown={(event) => {
                foldedByPress.current = false;
                if (event.button !== 0 || !search.unfolded || !onScenery(event.target)) return;
                // Pressing the scenery folds the bar and does nothing else: kept from moving focus to
                // the page, the press leaves it where Escape would.
                event.preventDefault();
                foldedByPress.current = true;
                leaveBar("bar");
              }}
              onClick={(event) => {
                if (foldedByPress.current) {
                  foldedByPress.current = false;
                  return;
                }
                if (search.unfolded && onScenery(event.target)) {
                  leaveBar("bar");
                  return;
                }
                ambience.handlers.onClick(event);
                // The map's own selection waits for the search to end.
                if (standing) {
                  if (onScenery(event.target)) setPickedId(null);
                  return;
                }
                if (
                  selectedRow !== null &&
                  event.target instanceof Element &&
                  event.target.closest(
                    ".journey-search, .journey-stone, .journey-label, .journey-water-inspector, .journey-bank-pager, .journey-bank-track, .journey-spike-layer, button, a, input, select, textarea, [role='link']",
                  ) === null
                ) {
                  setSelection(null);
                  river.showIncoming(null);
                }
              }}
            >
              {/* The stones' headings sit under this one (heading order, E02-REQ-44). */}
              <h2 className="sr-only">River map</h2>
              <div className="journey-topline" data-search={search.unfolded ? "open" : undefined}>
                <Breadcrumb
                  path={path}
                  row={row}
                  domain={mapName}
                  noDrive={status === "no-domain"}
                  onJump={jump}
                  onCrumbContextMenu={openCrumbContextMenu}
                />
                <SearchBar
                  ref={searchRef}
                  search={search}
                  drives={mapDrives}
                  current={
                    current === null || atlas?.isRoot(current.node.id) !== false
                      ? null
                      : { id: current.node.id, title: current.node.title }
                  }
                  within={within}
                  motion={ambience.motion}
                  help={help}
                  onLeave={leaveBar}
                />
                <button
                  type="button"
                  className="journey-map-options"
                  aria-haspopup="menu"
                  aria-expanded={contextMenu?.label === OPTIONS}
                  onClick={openMapContextMenu}
                >
                  <MoreHorizontal className="size-4" aria-hidden />
                  <span>Options</span>
                </button>
              </div>
              {status === "no-domain" && (
                <Absent sentence="No drive is on this device." settings={!detached} />
              )}
              {status === "unavailable" && (
                <Absent
                  sentence={
                    river.absent === null && atlas?.several
                      ? "None of the drives' maps is on this device."
                      : `${mapName ?? "This drive"} is not on this device.`
                  }
                  onRetry={mapName === null ? undefined : river.retry}
                  settings={!detached}
                />
              )}
              {frame === null && (status === "loading" || status === "failed") && (
                <div className="journey-stage" data-landscape="bend">
                  <Landscape id="bend" />
                  {status === "loading" && (
                    <div className="journey-skeleton">
                      <span className="sr-only">Reading the river map…</span>
                      <span className="journey-skeleton-line" aria-hidden />
                      <span className="journey-skeleton-line journey-skeleton-short" aria-hidden />
                    </div>
                  )}
                </div>
              )}
              {frame !== null && (
                <JourneyMap
                  onSelectionRows={pairing ? updateJourneyRows : undefined}
                  frame={frame}
                  atlas={atlas}
                  found={found}
                  search={search}
                  mapDrives={mapDrives}
                  sunk={search.unfolded && (found === null || cypher)}
                  picked={picked?.id ?? null}
                  canOpenFound={canOpenFound}
                  onPickFound={(hit) => {
                    if (hit.placed?.node.kind === "Collection") openFound(hit);
                    else setPickedId(hit.id);
                  }}
                  onOpenFound={openFound}
                  onFoundMenu={openFoundMenu}
                  onButtonMenu={openButtonMenu}
                  menuOpen={contextMenu?.label ?? null}
                  onAsk={askAgain}
                  onLeaveFound={() => searchRef.current?.focus()}
                  reveal={reveal}
                  onRevealed={onRevealed}
                  revealFound={revealFound}
                  onRevealedFound={onRevealedFound}
                  selectedRow={selectedRow}
                  onActivate={activate}
                  onSelectRow={selectFile}
                  onOpenRow={openViewer}
                  onStoneContextMenu={openStoneContextMenu}
                  onRowContextMenu={openRowContextMenu}
                  onAllEntries={(stone) => activate(stone.node.id, "right")}
                  ambience={ambience}
                  finder={finder}
                  filterOpen={mapFilterOpen}
                  onToggleFilter={(open) => {
                    if (open) startFilter();
                    else {
                      closeFilter();
                      if (current && current.entries + current.collections > 0)
                        focusAfter.current = "[data-filter-toggle]";
                    }
                  }}
                  onToggleDrive={river.toggleDrive}
                  agentResolver={agentResolver}
                  windowsOpen={shell === undefined ? false : fileWindowsOpen ? "desktop" : "mobile"}
                  onPickHit={(hit) =>
                    hit.node.kind === "Collection"
                      ? pick(hit)
                      : selectFile(
                          hit.node.id,
                          hit.collection?.id ?? frame.focus,
                          hit.node,
                          hit.path,
                        )
                  }
                  onNewFile={(stone) => createIn("create-file", stone.node)}
                  onNewFolder={(stone) => createIn("create-folder", stone.node)}
                  bankOffset={river.bankOffset}
                  bankCache={river.bankCache}
                  revealed={shown.minPriority === "low"}
                  onTurnPage={river.turnPage}
                  onScrollBank={river.scrollBank}
                  onSetBankOffset={river.setBankOffset}
                  onReveal={river.reveal}
                  inspector={
                    !inspectorOpen
                      ? "closed"
                      : inspectorFull || inspector.editing
                        ? "full"
                        : "summary"
                  }
                />
              )}
            </nav>
            {inspectorOpen && picked !== null && picked.placed === null && (
              <FileInspector
                hit={picked}
                canOpen={canOpenFound(picked)}
                onOpen={() => openFound(picked)}
                onClose={() => setInspector(false)}
              />
            )}
            {frame !== null && inspectorOpen && (picked === null || picked.placed !== null) && (
              <WaterInspector
                inspector={inspector}
                currentStone={current}
                isSelectedFile={chosen !== null}
                root={depth === 1}
                drives={inspectedPlaces.map(({ drive }) => drive)}
                drive={inspectedAt?.drive ?? null}
                onPickDrive={(drive) => setInspectIn(driveKey(drive))}
                expanded={inspectorFull}
                onSetExpanded={setInspectorFull}
                onClose={() => setInspector(false)}
                incomingShown={incomingShown}
                onToggleIncoming={() => {
                  // Its links are drawn on the map: the file is shown there first.
                  if (picked?.placed != null) showOnMap(picked.placed, picked.drive);
                  else river.showIncoming(incomingShown ? null : inspected);
                }}
                onOpenLink={openLink}
                onNewFile={(node) =>
                  setActionDialog({
                    kind: "create-file",
                    parentId: node.id,
                    parentTitle: node.title,
                    places: inspectedAt === null ? [] : [inspectedAt],
                  })
                }
                onNewFolder={(node) =>
                  setActionDialog({
                    kind: "create-folder",
                    parentId: node.id,
                    parentTitle: node.title,
                    places: inspectedAt === null ? [] : [inspectedAt],
                  })
                }
                onRenameNode={(node) =>
                  inspectedAt !== null &&
                  change("rename", { ...node, id: inspected ?? node.id }, [inspectedAt])
                }
                onDeleteNode={(node) =>
                  inspectedAt !== null &&
                  change("delete", { ...node, id: inspected ?? node.id }, [inspectedAt])
                }
                agentResolver={agentResolver}
              />
            )}
          </div>
        </div>
        <RiverContextMenu menu={contextMenu} onClose={() => setContextMenu(null)} />
        {atlas !== null && atlas.drives.length > 0 && (
          <JourneyActionDialog
            request={actionDialog}
            client={client}
            domain={atlas.drives[0]}
            filesShell={shell?.files}
            onClose={() => setActionDialog(null)}
            onComplete={(outcome) => {
              const left = settleOutcome(outcome);
              if (!left) refresh();
            }}
          />
        )}
        {openLeaf !== null && atlas !== null && shell !== undefined && (
          <Suspense fallback={null}>
            <shell.LeafViewer
              domain={openLeaf.place.drive}
              node={openLeaf.node}
              path={openLeaf.path}
              onMutated={(outcome) => {
                if (outcome.kind === "created") return;
                const nodeId = atlas.idOf(openLeaf.place.drive, outcome.nodeId);
                settleOutcome({ ...outcome, nodeId });
                refresh();
              }}
              onClose={() => {
                const target = openLeaf.returnTo;
                setOpenLeaf(null);
                if (target !== null) {
                  requestAnimationFrame(() => target.focus());
                }
              }}
              onJump={(node, targetDepth) => {
                setOpenLeaf(null);
                setSelection(null);
                river.travel(node.id, targetDepth);
              }}
              onKeeperLink={(link) => {
                setOpenLeaf(null);
                void coreClient()
                  .call("link.resolve", { link })
                  .then((resolved) => {
                    const target =
                      resolved.kind === "node" &&
                      resolved.domain !== undefined &&
                      resolved.node !== undefined
                        ? { domain: resolved.domain, node: resolved.node }
                        : journeyFocusOf(resolved);
                    if (target !== null) goTo(target);
                  })
                  .catch(logRiverFailure);
              }}
            />
          </Suspense>
        )}
      </section>
    </DriveLookContext>
  );
}
