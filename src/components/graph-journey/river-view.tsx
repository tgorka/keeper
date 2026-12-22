/**
 * The River view (journey E02 S2; RJ/AD-1, RJ/AD-2, RJ/AD-10): the drive walked one level at a
 * time over the thread's art. The current collection sits in the river, its parent on the left
 * bank, its child collections on the right (Journey), or up to sixteen collections on a darkened
 * bend with branches unfolded in place (Chart). The breadcrumb is in every state (INV-14), every
 * word on the map is DOM over a scrim (RJ/AD-10), and everything shown comes from `graph.river`
 * frames read through `CoreClient` (INV-12, INV-18).
 *
 * Journey lists and filters files on the current stone. The optional Inspector opens on the left.
 * Chart keeps its two folding panels and asks for 9 stones with a panel open, otherwise 16.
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
import {
  AppWindow,
  BookOpen,
  ChevronDown,
  Copy,
  Database,
  FilePlus,
  FolderOpen,
  FolderPlus,
  Info,
  Link2,
  Map as MapIcon,
  MoreHorizontal,
  Network,
  Pencil,
  Search,
  Sparkles,
  Sun,
  Trash2,
  Waves,
} from "lucide-react";
import {
  type KeyboardEvent,
  type MouseEvent,
  type RefObject,
  Suspense,
  useCallback,
  useEffect,
  useLayoutEffect,
  useMemo,
  useRef,
  useState,
} from "react";
import { useStore } from "zustand";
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
import { cn } from "@/lib/utils";
import type { Light } from "./ambience.ts";
import { AmbienceControls, Lanterns, LightOverlay, RiverRipples, WaterLayer } from "./ambience.tsx";
import { artSources, preloadArt } from "./art";
import { ChartControls, Legend, LevelInset, Pager, PanelToggles } from "./bottom-bar";
import { Breadcrumb, pathLabel } from "./breadcrumb";
import {
  menuPoint,
  RiverContextMenu,
  type RiverMenuEntry,
  type RiverMenuState,
  wantsNativeContextMenu,
} from "./context-menu";
import { FinderPanel, SearchField } from "./finder";
import { Inspector } from "./inspector";
import { JourneyActionDialog, type JourneyActionRequest } from "./journey-action-dialog";
import {
  bankOf,
  bothPanelsFit,
  CENTRE,
  CHART,
  type ChartSlots,
  chartPlacement,
  gridFor,
  isSearchChord,
  isTyping,
  journeyBounds,
  journeyPlacement,
  keyAction,
  LANDSCAPES,
  type LandscapeId,
  landscapeFor,
  type PlacedStone,
  type PlaneFit,
  pathTo,
  rowOf,
  STAGE,
  stoneDepth,
  stoneOfRow,
  useSearchChordLabel,
} from "./layout";
import { canOpenWindow, openFileWindow, openNodeWindow } from "./new-window";
import { drawnEdges, RiverEdges, type StoneBox, useRowBoxes } from "./river-edges";
import { RiverStoneFace } from "./river-stone-face";
import type { JourneyShell } from "./shell-port";
import { Spike } from "./spike.tsx";
import { Stone, type StonePlace } from "./stone";
import { type Ambience, useAmbience } from "./use-ambience";
import { type Finder, type FinderHit, useFinder } from "./use-finder";
import { useInspector } from "./use-inspector";
import { type RiverFocus, type RiverLayout, sameDomain, useRiver } from "./use-river";
import { WaterInspector } from "./water-inspector";

/** A label is narrower than its boulder: the edges end on the label's near side. */
const LABEL_SHARE = 0.8;

function Landscape({ id, shaded }: { id: LandscapeId; shaded?: boolean }) {
  const sources = artSources(LANDSCAPES[id].art);
  if (sources === null) return null;
  return (
    <>
      <picture key={id} className="journey-landscape" aria-hidden>
        <source type="image/avif" srcSet={sources.avif} sizes="100vw" />
        <source type="image/webp" srcSet={sources.webp} sizes="100vw" />
        <img src={sources.fallback} alt="" decoding="async" draggable={false} />
      </picture>
      {shaded && <div className="journey-shade" aria-hidden />}
    </>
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

/**
 * The drive walked, when this device holds more than one (the first listed by default). S3's
 * search-field domain chip reuses it.
 */
function DrivePicker({
  compact,
  domains,
  domain,
  onChoose,
}: {
  compact: boolean;
  domains: readonly DomainVm[];
  domain: DomainVm;
  onChoose(domain: DomainVm): void;
}) {
  const key = (d: DomainVm) => `${d.server} ${d.domain}`;
  return (
    <label className="journey-drive flex items-center gap-1.5 text-xs text-muted-foreground">
      <span className={compact ? "sr-only" : undefined}>Drive</span>
      {compact && <Database className="size-4" aria-hidden />}
      <select
        className="rounded-md border border-border bg-card px-2 py-1 text-xs text-foreground focus-visible:outline-2 focus-visible:outline-ring"
        value={key(domain)}
        onChange={(event) => {
          const next = domains.find((d) => key(d) === event.target.value);
          if (next !== undefined && !sameDomain(next, domain)) onChoose(next);
        }}
      >
        {domains.map((d) => (
          <option key={key(d)} value={key(d)}>
            {d.domain}
          </option>
        ))}
      </select>
      {compact && <ChevronDown className="size-3.5" aria-hidden />}
    </label>
  );
}

const LAYOUTS: { id: RiverLayout; label: string }[] = [
  { id: "journey", label: "One level" },
  { id: "chart", label: "River chart" },
];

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

/**
 * Journey (E02-REQ-09, E02-REQ-16; 0.14.2 E04-REQ-05/07; 0.14.4 Spike & bottom waterline
 * inspector): one landscape per depth, stones in its slots. The current stone expands into the
 * riverlight scrollable rock face listing all direct items (both sub-collections and files).
 * Right-bank sub-stones scroll smoothly in place with a vertical scroll rail & indicator, and
 * mirror the active filter when searching.
 */
function JourneyMap(
  props: MapProps & {
    domain: DomainVm | null;
    onSelectionRows?: (rows: SelectionRow[]) => void;
    fit: PlaneFit;
    ambience: Ambience;
    finder: Finder;
    filterOpen: boolean;
    onToggleFilter(open: boolean): void;
    filterRef: RefObject<HTMLInputElement | null>;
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
    inspectorExpanded: boolean;
  },
) {
  const {
    frame,
    domain,
    selectedRow,
    onActivate,
    onSelectRow,
    onOpenRow,
    onAllEntries,
    onStoneContextMenu,
    onRowContextMenu,
    fit,
    ambience,
    finder,
    filterOpen,
    onToggleFilter,
    filterRef,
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
    inspectorExpanded,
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
    () => [frame, finder.results.hits, currentScrollOffset],
    [frame, finder.results.hits, currentScrollOffset],
  );
  const [rows, measure] = useRowBoxes(stage, rowLayout);
  const rightPlaced = placed.filter((p) => p.place === "right");
  const hasChildren = rightPlaced.length > 0;
  const currentRiverStone = placed.find((p) => p.place === "river")?.stone;
  const expanded =
    finder.searching ||
    filterOpen ||
    (currentRiverStone !== undefined &&
      currentRiverStone.entries + currentRiverStone.collections > 0);

  // Only this map knows the filtered, scrolled bank and the entries on the expanded face.
  const { onSelectionRows } = props;
  useLayoutEffect(() => {
    if (!onSelectionRows || !domain || frame.domain !== domain.domain) return;
    const hits = finder.results.status === "ready" ? finder.results.hits : [];
    onSelectionRows(selectionRows(domain, placed, expanded ? hits : undefined));
  }, [
    domain,
    frame.domain,
    placed,
    expanded,
    finder.results.status,
    finder.results.hits,
    onSelectionRows,
  ]);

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

  // Reserve vertical space for the always-visible bottom waterline inspector.
  const bottomReserve =
    size.width <= 630
      ? 0
      : inspectorExpanded
        ? Math.min(310, Math.round(size.height * 0.42))
        : Math.min(168, Math.round(size.height * 0.24));

  const bounds = useMemo(
    () => journeyBounds(placed, size.width, size.height, expanded, bottomReserve),
    [placed, size, expanded, bottomReserve],
  );
  const riverBounds = bounds.get(frame.focus);
  const parentBox = frame.parent == null ? undefined : bounds.get(frame.parent);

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
        data-fit={fit === "contain" ? "contain" : undefined}
        onTransitionEnd={measure}
      >
        {ambience.motion && riverBounds && <RiverRipples bounds={riverBounds} />}
        <RiverEdges key={frame.focus} edges={edges} />
        <ul className="journey-stones" aria-label="Stones">
          {placed.map(({ stone, place, slot }) =>
            place === "river" && expanded ? (
              <RiverStoneFace
                key={stone.node.id}
                domain={domain}
                stone={stone}
                bounds={bounds.get(stone.node.id) ?? { left: 0, top: 0, width: 0, height: 0 }}
                measure={measure}
                filterRef={filterRef}
                cutout={landscape.recordsCutout}
                root={depth === 1}
                hasChildren={hasChildren}
                selectedRow={selectedRow}
                finder={finder}
                filterOpen={filterOpen}
                onToggleFilter={onToggleFilter}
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
                onActivate={(s, p) => onActivate(s.node.id, p)}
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
                vertical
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
        {filteredCollections !== null &&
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

interface ChartMapProps extends MapProps {
  slots: ChartSlots;
  unfold: readonly string[];
  onToggleUnfold(id: string): void;
  light: Light;
}

/** Chart (E02-REQ-17 … 19): stones on grid slots over a darkened bend, unfolded in place. */
function ChartMap(props: ChartMapProps) {
  const {
    frame,
    slots,
    unfold,
    selectedRow,
    onActivate,
    onSelectRow,
    onOpenRow,
    onStoneContextMenu,
    onRowContextMenu,
    onAllEntries,
    light,
  } = props;
  const stage = useRef<HTMLDivElement>(null);
  const [rows, measure] = useRowBoxes(stage, frame);
  const grid = CHART.grids[gridFor(frame.budget)];
  const scale = CHART.scale[gridFor(frame.budget)];
  const placed = frame.stones.flatMap((stone) => {
    const index = slots.get(stone.node.id);
    if (index === undefined) return [];
    const at = index === CENTRE ? CHART.center : grid[index];
    return at === undefined ? [] : [{ stone, x: at.x, y: at.y }];
  });
  const edges = drawnEdges(
    frame.edges,
    new Map(
      placed.map(({ stone, x, y }) => [
        stone.node.id,
        { x, y, width: (stone.role === "current" ? scale * 0.7 : scale) * LABEL_SHARE },
      ]),
    ),
    rows,
  );
  return (
    <div
      ref={stage}
      className="journey-stage"
      data-fit="contain"
      data-layout="chart"
      onTransitionEnd={measure}
    >
      <Landscape id="bend" shaded />
      <LightOverlay scene="bend" light={light} />
      <RiverEdges edges={edges} />
      <ul className="journey-stones" aria-label="Stones">
        {placed.map(({ stone, x, y }) => {
          const current = stone.role === "current";
          return (
            <Stone
              key={stone.node.id}
              stone={stone}
              place="chart"
              x={x}
              y={y}
              scale={current ? scale * 0.7 : scale}
              cutout={null}
              floor={null}
              scrim="scrim-strong"
              root={frame.path.length === 1}
              selectedRow={selectedRow}
              onActivate={(s, p) => onActivate(s.node.id, p)}
              onSelectRow={onSelectRow}
              onOpenRow={onOpenRow}
              onStoneContextMenu={onStoneContextMenu}
              onRowContextMenu={onRowContextMenu}
              onAllEntries={onAllEntries}
              unfold={
                !unfoldable(frame, stone)
                  ? undefined
                  : {
                      unfolded: unfold.includes(stone.node.id),
                      onToggle: () => props.onToggleUnfold(stone.node.id),
                    }
              }
            />
          );
        })}
      </ul>
    </div>
  );
}

/**
 * Whether Chart offers Unfold on `stone`: `graph.river` unfolds only the focus's own member
 * collections, so only the focus's child stones that hold collections.
 */
function unfoldable(frame: GraphRiverOutput, stone: GraphRiverStoneVm): boolean {
  return stone.bank === frame.focus && stone.role !== "current" && stone.collections > 0;
}

/** The stones of one bank or one stone's rows a key moves within, in order. */
function siblings(map: HTMLElement, target: HTMLElement, frame: GraphRiverOutput): HTMLElement[] {
  const rowOf = target.dataset.rowOf;
  if (rowOf !== undefined) {
    return [...map.querySelectorAll<HTMLElement>(`[data-row-of="${CSS.escape(rowOf)}"]`)];
  }
  const id = target.dataset.stoneButton;
  if (id === undefined) return [];
  // In Journey mode, the right bank can be smoothly scrolled or filtered independently of
  // `frame.banks`; navigate the rendered right-bank stones directly when focused on one.
  if (frame.layout === "journey" && target.closest('[data-place="right"]') !== null) {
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

/** The panels and their rails, as focus moves between them. */
const LEFT_PANEL = ":is(.journey-panel-left, .journey-water-inspector)";
const RIGHT_PANEL = ".journey-panel-right";
const LEFT_RAIL = '.journey-rail[data-side="left"], [data-inspector-trigger]';
const RIGHT_RAIL = '.journey-rail[data-side="right"]';

/** A folded panel: a 40 px rail with its icon and a vertical label (E02-REQ-30). */
function Rail({ side, label, onOpen }: { side: "left" | "right"; label: string; onOpen(): void }) {
  const Icon = side === "left" ? Info : Search;
  return (
    <button
      type="button"
      className="journey-rail"
      data-side={side}
      aria-label={`Unfold ${label.toLowerCase()}`}
      onClick={onOpen}
    >
      <Icon className="size-4" aria-hidden />
      <span className="journey-rail-label">{label}</span>
    </button>
  );
}

/** Where a stone sits, read back from its `data-place`. */
const PLACES: readonly StonePlace[] = ["river", "parent", "right", "source", "chart"];
const placeOf = (el: HTMLElement): StonePlace => {
  const place = el.closest<HTMLElement>("[data-place]")?.dataset.place;
  return PLACES.find((p) => p === place) ?? "right";
};

/** The Chart slots kept for one focus, and the frame they were placed for. */
interface ChartMemo {
  frame: GraphRiverOutput | null;
  focus: string | null;
  slots: ChartSlots;
}
const NO_CHART: ChartMemo = { frame: null, focus: null, slots: new Map() };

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
  domain: DomainVm,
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
          : mode === "names" && (place === "chart" || stone.role !== "current")
            ? 3
            : 0;
    return stone.rows.slice(0, count).map(({ node }) => node);
  });
  return rows.map((node) => ({ id: journeyRowKey(domain, node.id), label: node.title }));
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
  const { frame, shown, status, domain, error, setPanelsOpen } = river;
  const [selection, setSelection] = useState<Selection | null>(null);
  const [inspectorOpen, setInspectorOpen] = useState(false);
  const [mapFilterOpen, setMapFilterOpen] = useState(false);
  const [openLeaf, setOpenLeaf] = useState<{
    node: GraphRiverNodeVm;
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
  const mapRef = useRef<HTMLElement>(null);
  const searchRef = useRef<HTMLInputElement>(null);
  const filterRef = useRef<HTMLInputElement>(null);
  const selectedRow = selection?.id ?? null;
  /**
   * A travel the map started while focus was inside it: its target. When that frame lands and the
   * focused stone went with the old one (focus fell to the page), the current stone takes focus.
   * A watch tick, or a travel started from outside the map, never moves focus.
   */
  const travelFocus = useRef<string | null>(null);

  // Chart: a stone keeps its slot between frames of one focus (E02-REQ-18). Derived during render
  // from the previous frame's slots (React's "state from the previous render"), never a ref
  // written while rendering.
  const [chart, setChart] = useState<ChartMemo>(NO_CHART);
  // Only a new Chart frame touches this state: a Journey step costs no extra render.
  let slots = chart.slots;
  if (frame !== null && frame.layout === "chart" && frame !== chart.frame) {
    const previous = chart.focus === frame.focus ? chart.slots : new Map<string, number>();
    slots = chartPlacement(frame, CHART.grids[gridFor(frame.budget)], previous);
    setChart({ frame, focus: frame.focus, slots });
  }

  const path = frame?.path ?? [];
  const depth = Math.max(path.length, 1);
  const focusNode = path[path.length - 1] ?? null;
  // Light, water, lanterns and the calico (journey E02 S5). Motion off — reduced motion at start,
  // or the person's toggle — is K0 → K2 at once too (EXPERIENCE.md › Keyframes): the CSS reads
  // `data-motion`.
  const ambience = useAmbience(
    frame !== null && frame.layout === "journey" ? landscapeFor(depth) : null,
    frame?.focus ?? null,
  );

  const layout = frame?.layout ?? shown.layout;
  const current =
    frame?.layout === "journey"
      ? (frame.stones.find((stone) => stone.node.id === frame.focus) ?? null)
      : null;
  const finder = useFinder(domain, focusNode, path.length <= 1, river.tick, current);
  const pendingFilter = useRef<string | null>(null);
  // biome-ignore lint/correctness/useExhaustiveDependencies: a drive change retires pending focus and any empty filter bar.
  useLayoutEffect(() => {
    pendingFilter.current = null;
    setMapFilterOpen(false);
  }, [domain?.server, domain?.domain]);
  const startFilter = (id = frame?.focus) => {
    if (current === null || id === undefined) {
      searchRef.current?.focus();
      searchRef.current?.select();
      return;
    }
    setMapFilterOpen(true);
    if (id === current.node.id && filterRef.current !== null) {
      filterRef.current.focus();
      filterRef.current.select();
    } else pendingFilter.current = id;
  };
  useLayoutEffect(() => {
    if (pendingFilter.current === current?.node.id && filterRef.current !== null) {
      pendingFilter.current = null;
      filterRef.current.focus();
      filterRef.current.select();
    }
  });

  const panelsOpen = inspectorOpen || finder.open;

  // Both panels need a map at least MIN_MAP_WIDTH wide between them (1280 px windows do not
  // have one): below it, the panel opened last stays and the other folds to its rail.
  const bodyRef = useRef<HTMLDivElement>(null);
  const [bodyWidth, setBodyWidth] = useState(0);
  useEffect(() => {
    const el = bodyRef.current;
    if (el === null) return;
    const measure = () => setBodyWidth(el.clientWidth);
    measure();
    if (typeof ResizeObserver === "undefined") return;
    const observer = new ResizeObserver(measure);
    observer.observe(el);
    return () => observer.disconnect();
  }, []);
  // The panel the person asked for last: set by each of their actions, never read back from which
  // state flipped (a row selected with the inspector already open still asks for the inspector).
  const openedLast = useRef<"inspector" | "results">("inspector");
  const asked = useCallback((panel: "inspector" | "results") => {
    openedLast.current = panel;
  }, []);
  /** Entries of `stone`, as the person asked for them. */
  const askEntries = (stone: GraphRiverNodeVm) => {
    if (current !== null) {
      if (current.node.id !== stone.id) activate(stone.id, "right");
      return;
    }
    asked("results");
    finder.openEntries(stone);
  };
  // biome-ignore lint/correctness/useExhaustiveDependencies: `finder` is rebuilt every render; its `open` is what counts.
  useEffect(() => {
    if (!inspectorOpen || !finder.open) return;
    if (bothPanelsFit(bodyWidth, window.innerWidth)) return;
    if (openedLast.current === "inspector") finder.setOpen(false);
    else setInspectorOpen(false);
  }, [inspectorOpen, finder.open, bodyWidth]);
  useEffect(() => setPanelsOpen(panelsOpen), [panelsOpen, setPanelsOpen]);

  // The inspected node: in Journey mode the bottom waterline inspector is always live for the
  // selected file or the current collection; in Chart mode it loads when the left panel is open.
  const inspected =
    layout === "journey"
      ? (selectedRow ?? frame?.focus ?? null)
      : inspectorOpen
        ? (selectedRow ?? frame?.focus ?? null)
        : null;
  const inspector = useInspector(domain, inspected, river.tick);
  const incomingShown = river.asked.selected !== null && river.asked.selected === inspected;

  // Entries follows the map: a travel lists the new focus's entries.
  const followed = useRef<string | null>(null);
  // biome-ignore lint/correctness/useExhaustiveDependencies: only a new focus follows.
  useEffect(() => {
    if (focusNode === null || followed.current === focusNode.id) return;
    followed.current = focusNode.id;
    if (finder.mode === "entries") finder.follow(focusNode);
  }, [focusNode?.id]);

  const focusStone = useCallback((id: string | undefined) => {
    if (id === undefined) return;
    mapRef.current?.querySelector<HTMLElement>(`[data-stone-button="${CSS.escape(id)}"]`)?.focus();
  }, []);

  const activate = useCallback(
    (id: string, place: StonePlace) => {
      if (frame === null) return;
      if (id === frame.focus) {
        // The current stone: inspect the collection itself (Flow E); no row's links stay drawn.
        if (layout === "journey" && selectedRow !== null) {
          setSelection(null);
          river.showIncoming(null);
          return;
        }
        setSelection(null);
        river.showIncoming(null);
        asked("inspector");
        setInspectorOpen(true);
        return;
      }
      setSelection(null);
      travelFocus.current = mapRef.current?.contains(document.activeElement) ? id : null;
      river.travel(id, stoneDepth(frame, id, place === "source"));
    },
    [frame, layout, selectedRow, river, asked],
  );

  // A crumb is the map's own travel too: the crumb activated becomes the current crumb (a span,
  // not focusable), so focus lands on the new focus stone, as after a travel from the map.
  const jump = useCallback(
    (node: GraphRiverNodeVm, at: number) => {
      setSelection(null);
      travelFocus.current = node.id;
      // The focus's own crumb, after a selected row: deselect (and hide its incoming links), no
      // travel.
      if (frame !== null && node.id === frame.focus) {
        river.showIncoming(null);
        return;
      }
      river.travel(node.id, at);
    },
    [frame, river],
  );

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
      setChart(NO_CHART);
      goTo(next);
    };
    // A link opened between the first render and this effect.
    follow(openedLinkStore.getState());
    return openedLinkStore.subscribe(follow);
  }, [detached, goTo, initial.count]);

  // The focus's title, for a detached window's document title.
  const focusNodeTitle = frame?.path[frame.path.length - 1]?.title ?? null;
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
  const openViewer = useCallback(
    (target?: GraphRiverNodeVm, leafPath?: readonly GraphRiverNodeVm[]) => {
      if (frame === null) return;
      const node =
        target ??
        (selectedRow !== null
          ? (rowOf(frame, selectedRow) ?? selection?.node ?? undefined)
          : undefined);
      if (node === undefined) return;
      if (fileWindowsOpen && shell !== undefined) {
        void openFileWindow(node, shell.openWindow);
        return;
      }
      if (shell !== undefined) {
        const holder =
          stoneOfRow(frame, node.id)?.node.id ??
          (selection?.id === node.id ? selection.holder : null);
        const fromHit = leafPath ?? (selection?.id === node.id ? selection.path : undefined);
        const resolvedPath =
          fromHit !== undefined && fromHit.length > 0
            ? fromHit
            : holder !== null
              ? pathTo(frame, holder)
              : frame.path;
        const returnTo =
          document.activeElement instanceof HTMLElement ? document.activeElement : null;
        setOpenLeaf({ node, path: resolvedPath, returnTo });
      }
    },
    [fileWindowsOpen, frame, selectedRow, selection, shell],
  );

  /**
   * New window (E02-REQ-32) on stone `id`: the stone a key or button is on (a row's own stone — a
   * leaf is never a river focus, INV-13), else the selected row's stone, else the current stone.
   */
  const newWindow = useCallback(
    (id?: string) => {
      if (frame === null) return;
      const selectedStone = selectedRow === null ? undefined : stoneOfRow(frame, selectedRow);
      const stoneId = id ?? selectedStone?.node.id ?? frame.focus;
      const stone = frame.stones.find((s) => s.node.id === stoneId);
      if (stone !== undefined) void openNodeWindow(stone.node, shell?.openWindow ?? null);
    },
    [frame, selectedRow, shell],
  );
  // New window: a tab of the extension page on the web, else the shell's own window.
  const windowsOpen = canOpenWindow(shell?.openWindow ?? null);

  /** Draw no incoming links but `id`'s: another selection hides those shown. */
  const keepIncomingOf = (id: string | null) => {
    if (river.asked.selected !== null && river.asked.selected !== id) river.showIncoming(null);
  };

  /** A row of a stone: select it and inspect it. */
  const selectRow = (
    id: string,
    stoneId: string,
    node?: GraphRiverNodeVm,
    path?: readonly GraphRiverNodeVm[],
  ) => {
    if (frame === null) return;
    keepIncomingOf(id);
    setSelection({ id, holder: stoneId, node: node ?? rowOf(frame, id) ?? null, path });
    asked("inspector");
    setInspectorOpen(true);
  };

  /** A Journey click selects in place. Only an explicit Inspect changes the map width. */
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
        if (frame.layout === "journey") travelFocus.current = hit.node.id;
        river.travel(hit.node.id, hit.path.length + 1);
      } else keepIncomingOf(null);
      return;
    }
    const holder = hit.collection?.id ?? null;
    if (holder === null || holder === frame.focus) keepIncomingOf(hit.node.id);
    setSelection({ id: hit.node.id, holder, node: hit.node, path: hit.path });
    // Picking a hit asks to inspect it.
    asked("inspector");
    setInspectorOpen(true);
    if (holder !== null && holder !== frame.focus) {
      river.travel(holder, Math.max(hit.path.length, 1));
    }
  };

  // An agent surface's NodeRef focuses the journey as a pick does (E03-REQ-06): read through a
  // ref, so the resolver (and what it has read) lives as long as the drive and the frame's revision.
  const pickRef = useRef(pick);
  pickRef.current = pick;
  const server = domain?.server ?? null;
  const drive = domain?.domain ?? null;
  const revision = frame?.revision ?? null;
  // A new frame revision reads the titles again; a step within one revision does not. A change of the
  // wire's settings drops every node read under the old reach.
  const reachGeneration = useStore(wireReachStore, (state) => state.generation);
  // biome-ignore lint/correctness/useExhaustiveDependencies: the revision and the reach key the reads
  const agentResolver = useMemo(
    () =>
      nodeRefResolver({
        client: coreClient(),
        domain: server === null || drive === null ? null : { server, domain: drive },
        reach: readWireReach,
        focus: ({ node, path }: ResolvedNode) => {
          const collection = node.kind === "Collection" ? null : (path[path.length - 1] ?? null);
          pickRef.current({ node, incoming: 0, collection, path });
        },
      }),
    [server, drive, revision, reachGeneration],
  );

  /** An incoming link's source: travel to its collection and select it (Flow B step 3). */
  const openLink = (link: GraphRiverLinkVm) => {
    const collection = link.collection;
    if (frame === null || collection == null) return;
    // Staying here, the links drawn go with the selection; a travel draws none anyway.
    if (collection.id === frame.focus) keepIncomingOf(link.source.id);
    setSelection({ id: link.source.id, holder: collection.id, node: link.source });
    if (collection.id !== frame.focus) {
      river.travel(collection.id, stoneDepth(frame, collection.id, true));
    }
  };

  const closePanels = () => {
    setInspector(false);
    setResults(false);
  };

  // Folding or unfolding a panel unmounts the control pressed: focus moves to the one that takes
  // its place (a rail ↔ its panel's fold button), once it is mounted.
  const viewRef = useRef<HTMLElement>(null);
  const focusAfter = useRef<string | null>(null);
  useEffect(() => {
    const wanted = focusAfter.current;
    if (wanted === null) return;
    const target = viewRef.current?.querySelector<HTMLElement>(wanted);
    if (target == null) return;
    focusAfter.current = null;
    target.focus();
  });
  /** Whether focus is inside the element `selector` names in this view. */
  const focusIn = (selector: string) => {
    return viewRef.current?.querySelector(selector)?.contains(document.activeElement) === true;
  };
  const setInspector = (open: boolean) => {
    if (open) asked("inspector");
    if (!open && inspector.editing) inspector.cancel();
    if (open === inspectorOpen) return;
    if (!open && focusIn(LEFT_PANEL)) focusAfter.current = LEFT_RAIL;
    if (open && focusIn(LEFT_RAIL)) focusAfter.current = `${LEFT_PANEL} [data-fold]`;
    setInspectorOpen(open);
  };
  const setResults = (open: boolean, entries?: () => void) => {
    if (open) asked("results");
    if (open === finder.open) return;
    if (!open && focusIn(RIGHT_PANEL)) focusAfter.current = RIGHT_RAIL;
    if (open && focusIn(RIGHT_RAIL)) focusAfter.current = `${RIGHT_PANEL} [data-fold]`;
    if (entries !== undefined) entries();
    else finder.setOpen(open);
  };

  // The map's own travel landed (or its crumb deselected the row): if the focused stone, row or
  // crumb went with the old frame, the current stone takes focus. Focus anywhere else (the pager,
  // the zoom, the sidebar) is the person's: kept.
  // biome-ignore lint/correctness/useExhaustiveDependencies: a deselect by crumb lands here too.
  useEffect(() => {
    if (frame === null || travelFocus.current === null || travelFocus.current !== frame.focus) {
      return;
    }
    travelFocus.current = null;
    const active = document.activeElement;
    if (active !== null && active !== document.body && active.isConnected) return;
    mapRef.current
      ?.querySelector<HTMLElement>(`[data-stone-button="${CSS.escape(frame.focus)}"]`)
      ?.focus();
  }, [frame, selectedRow]);

  const closeFilter = () => {
    pendingFilter.current = null;
    finder.clearSearch();
    setMapFilterOpen(false);
    if (current) focusAfter.current = `[data-stone-button="${CSS.escape(current.node.id)}"]`;
  };
  const onKeyDown = (event: KeyboardEvent<HTMLElement>) => {
    if (frame === null || event.defaultPrevented) return;
    if (event.key === "Escape" && current && (mapFilterOpen || finder.searching)) {
      event.preventDefault();
      closeFilter();
      return;
    }
    if (isTyping(event.target)) return;
    const action = keyAction(
      event.key,
      { ctrl: event.ctrlKey, meta: event.metaKey, alt: event.altKey },
      frame.layout,
    );
    if (action === null) return;
    const map = mapRef.current;
    if (map === null) return;
    const target = event.target instanceof HTMLElement ? event.target : null;
    // Enter opens the stone or selects the row it is on; on any other control it is that
    // control's own (Unfold, Retry…).
    const hitId = target?.closest(".journey-face-row")?.querySelector<HTMLElement>("[data-row]")
      ?.dataset.row;
    const hit = current && hitId ? finder.results.hits.find((h) => h.node.id === hitId) : undefined;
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
        else (current ? selectFile : selectRow)(row, target?.dataset.rowOf ?? frame.focus);
      }
      return;
    }
    // Ctrl Enter: the stone or row it is on, else the selection, opens in its own window.
    if (action.type === "new-window") {
      const leaf =
        hit ??
        (current && target?.dataset.stoneButton === undefined && target?.dataset.row === undefined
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
        if (frame.layout === "journey") {
          const firstRight = map.querySelector<HTMLElement>(
            '[data-place="right"] [data-stone-button]',
          );
          if (firstRight !== null) {
            firstRight.focus();
            return;
          }
        }
        const at = target?.dataset.stoneButton;
        const own = at === undefined ? undefined : bankOf(frame, at)?.stones[0];
        focusStone(own ?? bankOf(frame, frame.focus)?.stones[0]);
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
        // An open panel closes first; the next Escape deselects, and hides its incoming links.
        if (panelsOpen) {
          closePanels();
          return;
        }
        setSelection(null);
        river.showIncoming(null);
        focusStone(frame.focus);
        return;
      case "unfold": {
        const at = target?.dataset.stoneButton;
        const stone = frame.stones.find((s) => s.node.id === at);
        if (stone !== undefined && unfoldable(frame, stone)) river.toggleUnfold(stone.node.id);
        return;
      }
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

  /** The view's own keys outside the map: the search chord anywhere, and I / Esc from a panel. */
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
      startFilter();
      return;
    }
    if (event.isDefaultPrevented() || isTyping(event.target)) return;
    if (event.target instanceof Node && mapRef.current?.contains(event.target)) return;
    if (frame === null || event.ctrlKey || event.metaKey || event.altKey) return;
    if (event.key === "Escape" && panelsOpen) {
      event.preventDefault();
      closePanels();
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

  const focusTitle = path[path.length - 1]?.title ?? domain?.domain ?? "";

  // 0.14.2 E04-REQ-08: right-click context menus on every surface of River Journey.
  const logRiverFailure = useMemo(() => logFailure("journey.river"), []);
  const copyText = (value: string) => {
    void navigator.clipboard?.writeText(value).catch(logRiverFailure);
  };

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
        onSelect: () => activate(stone.node.id, place),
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
    entries.push({
      kind: "item",
      id: "filter-here",
      label: `Filter inside ${stone.node.title}`,
      icon: <Search className="size-3.5" />,
      onSelect: () => {
        if (!isCurrent) activate(stone.node.id, place);
        finder.setScope("collection");
        startFilter(stone.node.id);
      },
    });
    if (frame !== null && layout === "chart" && unfoldable(frame, stone)) {
      const unfolded = shown.unfold.includes(stone.node.id);
      entries.push({
        kind: "item",
        id: "unfold",
        label: unfolded ? "Fold children" : "Unfold children",
        onSelect: () => river.toggleUnfold(stone.node.id),
      });
    }
    const isRootStone = frame !== null && frame.path[0]?.id === stone.node.id;
    entries.push(
      { kind: "separator", id: "sep-manage" },
      {
        kind: "item",
        id: "new-file",
        label: `New file in ${stone.node.title}…`,
        icon: <FilePlus className="size-3.5" />,
        onSelect: () =>
          setActionDialog({
            kind: "create-file",
            parentId: stone.node.id,
            parentTitle: stone.node.title,
          }),
      },
      {
        kind: "item",
        id: "new-folder",
        label: `New folder in ${stone.node.title}…`,
        icon: <FolderPlus className="size-3.5" />,
        onSelect: () =>
          setActionDialog({
            kind: "create-folder",
            parentId: stone.node.id,
            parentTitle: stone.node.title,
          }),
      },
    );
    if (!isRootStone) {
      entries.push(
        {
          kind: "item",
          id: "rename-stone",
          label: "Rename…",
          icon: <Pencil className="size-3.5" />,
          onSelect: () =>
            setActionDialog({ kind: "rename", node: stone.node, currentName: stone.node.title }),
        },
        {
          kind: "item",
          id: "delete-stone",
          label: "Delete…",
          icon: <Trash2 className="size-3.5" />,
          onSelect: () => setActionDialog({ kind: "delete", node: stone.node }),
        },
      );
    }
    entries.push(
      { kind: "separator", id: "sep-copy" },
      {
        kind: "item",
        id: "copy-title",
        label: "Copy name",
        icon: <Copy className="size-3.5" />,
        onSelect: () => copyText(stone.node.title),
      },
      {
        kind: "item",
        id: "copy-link",
        label: "Copy keeper link",
        icon: <Copy className="size-3.5" />,
        onSelect: () => copyText(stone.node.link),
      },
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
        onSelect: () => selectRow(node.id, stoneId, node, hit?.path),
      },
      {
        kind: "item",
        id: "incoming-links",
        label: river.asked.selected === node.id ? "Hide incoming links" : "Show incoming links",
        icon: <Link2 className="size-3.5" />,
        onSelect: () => {
          selectRow(node.id, stoneId, node, hit?.path);
          river.showIncoming(river.asked.selected === node.id ? null : node.id);
        },
      },
      { kind: "separator", id: "sep-manage" },
      ...(isCollection
        ? [
            {
              kind: "item" as const,
              id: "row-new-file",
              label: `New file in ${node.title}…`,
              icon: <FilePlus className="size-3.5" />,
              onSelect: () =>
                setActionDialog({
                  kind: "create-file",
                  parentId: node.id,
                  parentTitle: node.title,
                }),
            },
            {
              kind: "item" as const,
              id: "row-new-folder",
              label: `New folder in ${node.title}…`,
              icon: <FolderPlus className="size-3.5" />,
              onSelect: () =>
                setActionDialog({
                  kind: "create-folder",
                  parentId: node.id,
                  parentTitle: node.title,
                }),
            },
          ]
        : []),
      ...(frame?.path[0]?.id !== node.id
        ? [
            {
              kind: "item" as const,
              id: "rename-row",
              label: "Rename…",
              icon: <Pencil className="size-3.5" />,
              onSelect: () => setActionDialog({ kind: "rename", node, currentName: node.title }),
            },
            {
              kind: "item" as const,
              id: "delete-row",
              label: "Delete…",
              icon: <Trash2 className="size-3.5" />,
              onSelect: () => setActionDialog({ kind: "delete", node }),
            },
          ]
        : []),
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
    entries.push(
      { kind: "separator", id: "sep-copy" },
      {
        kind: "item",
        id: "copy-link",
        label: "Copy keeper link",
        icon: <Copy className="size-3.5" />,
        onSelect: () => copyText(node.link),
      },
    );
    setContextMenu({ x, y, label: `${node.title} actions`, entries });
  };

  const searchChord = useSearchChordLabel();
  const openMapContextMenu = (event: MouseEvent<HTMLElement>) => {
    const button =
      event.currentTarget instanceof HTMLButtonElement ? event.currentTarget : undefined;
    if (!button && wantsNativeContextMenu(event.target)) return;
    if (button && contextMenu?.label === "River map actions") {
      setContextMenu(null);
      button.focus();
      return;
    }
    event.preventDefault();
    const { x, y } = menuPoint(event);
    const entries: RiverMenuEntry[] = [
      ...(current !== null
        ? [
            {
              kind: "item" as const,
              id: "map-new-file",
              label: `New file in ${current.node.title}…`,
              icon: <FilePlus className="size-3.5" />,
              onSelect: () =>
                setActionDialog({
                  kind: "create-file",
                  parentId: current.node.id,
                  parentTitle: current.node.title,
                }),
            },
            {
              kind: "item" as const,
              id: "map-new-folder",
              label: `New folder in ${current.node.title}…`,
              icon: <FolderPlus className="size-3.5" />,
              onSelect: () =>
                setActionDialog({
                  kind: "create-folder",
                  parentId: current.node.id,
                  parentTitle: current.node.title,
                }),
            },
            { kind: "separator" as const, id: "sep-map-create" },
          ]
        : []),
      {
        kind: "item",
        id: "map-filter",
        label: focusTitle ? `Filter in ${focusTitle}` : "Search & filter",
        icon: <Search className="size-3.5" />,
        shortcut: searchChord,
        onSelect: () => startFilter(),
      },
      {
        kind: "item",
        id: "map-layout",
        label: layout === "journey" ? "Switch to River chart" : "Switch to One level",
        icon: <MapIcon className="size-3.5" />,
        onSelect: () => {
          setSelection(null);
          river.setLayout(layout === "journey" ? "chart" : "journey");
        },
      },
      {
        kind: "item",
        id: "map-light",
        label: "Cycle light",
        icon: <Sun className="size-3.5" />,
        shortcut: "L",
        onSelect: ambience.cycleLight,
      },
      {
        kind: "item",
        id: "map-motion",
        label: ambience.motion ? "Turn motion off" : "Turn motion on",
        icon: <Sparkles className="size-3.5" />,
        shortcut: "M",
        onSelect: ambience.toggleMotion,
      },
      { kind: "separator", id: "sep-panels" },
      {
        kind: "item",
        id: "map-inspector",
        label: inspectorOpen ? "Fold Inspector" : "Unfold Inspector",
        icon: <Info className="size-3.5" />,
        shortcut: "I",
        onSelect: () => setInspector(!inspectorOpen),
      },
    ];
    if (layout === "chart")
      entries.push({
        kind: "item",
        id: "map-finder",
        label: finder.open ? "Fold Search & filters" : "Unfold Search & filters",
        icon: <Search className="size-3.5" />,
        onSelect: () => setResults(!finder.open),
      });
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
      label: "River map actions",
      entries,
    });
  };
  // A focus whose domain this device does not list names that domain, never "Reading drives…".
  const crumbDomain = river.absent ?? domain?.domain ?? null;
  const crumbs = pathLabel(path, crumbDomain);
  // The breadcrumb ends with the selected row when it is one of the focus's own (Flow A step 6).
  const row =
    frame === null || selection === null || selection.holder !== frame.focus
      ? null
      : (rowOf(frame, selection.id) ?? selection.node);
  const selectedIncoming =
    finder.results.hits.find((hit) => hit.node.id === selectedRow)?.incoming ??
    (frame === null || selectedRow === null
      ? 0
      : (frame.stones.flatMap((s) => s.rows).find((r) => r.node.id === selectedRow)?.incoming ??
        0));

  const lighting = (
    <AmbienceControls
      light={ambience.light}
      motion={ambience.motion}
      onLight={ambience.cycleLight}
      onMotion={ambience.toggleMotion}
    />
  );
  const breadcrumb = (
    <Breadcrumb
      path={path}
      row={row}
      domain={crumbDomain}
      noDrive={status === "no-domain"}
      onJump={jump}
      onCrumbContextMenu={openCrumbContextMenu}
    />
  );

  return (
    <section
      ref={viewRef}
      className="journey-view"
      data-layout={layout}
      aria-label="River"
      data-motion={ambience.motion ? "full" : "reduce"}
      data-light={ambience.light}
      data-ambient={ambience.ambient}
      onKeyDown={onViewKeyDown}
    >
      {/* While the mobile leaf dialog is open, the view behind it is inert (review H1-R). */}
      <header className="journey-header" inert={modalOpen}>
        {current === null && breadcrumb}
        <div className="journey-header-tools">
          {layout === "journey" && (
            <div className="journey-brand">
              <Waves className="size-5" aria-hidden />
              <strong>River Journey</strong>
            </div>
          )}
          {river.domains.length > 1 && domain !== null && (
            <DrivePicker
              compact={layout === "journey"}
              domains={river.domains}
              domain={domain}
              onChoose={(next) => {
                setSelection(null);
                setChart(NO_CHART);
                river.chooseDomain(next);
              }}
            />
          )}
          {/* biome-ignore lint/a11y/useSemanticElements: a toolbar's group of toggle buttons, not a
            form's fieldset. */}
          <div role="group" aria-label="Layout" className="flex items-center gap-1">
            {LAYOUTS.map((option) => (
              <button
                key={option.id}
                type="button"
                aria-pressed={layout === option.id}
                disabled={frame === null}
                className={cn(
                  "rounded-md border border-border px-2 py-1 text-xs hover:bg-secondary focus-visible:outline-2 focus-visible:outline-ring disabled:text-muted-foreground",
                  layout === option.id && "border-ring font-semibold",
                )}
                onClick={() => {
                  setSelection(null);
                  river.setLayout(option.id);
                }}
              >
                {layout === "journey" &&
                  (option.id === "journey" ? (
                    <MapIcon className="size-4" aria-hidden />
                  ) : (
                    <Network className="size-4" aria-hidden />
                  ))}
                {option.label}
              </button>
            ))}
          </div>
          <SearchField
            ref={searchRef}
            finder={finder}
            domain={domain?.domain ?? null}
            onLeave={() => focusStone(frame?.focus)}
            onClear={current && (mapFilterOpen || finder.searching) ? closeFilter : undefined}
            onSearch={() => {
              if (current) setMapFilterOpen(true);
              else asked("results");
            }}
          />
          {/* biome-ignore lint/a11y/useSemanticElements: a toolbar's group of buttons, not a form's
            fieldset. */}
          <div role="group" aria-label="Open" className="flex items-center gap-1">
            {shell !== undefined && (
              <button
                type="button"
                className="inline-flex items-center gap-1 rounded-md border border-border px-2 py-1 text-xs hover:bg-secondary focus-visible:outline-2 focus-visible:outline-ring disabled:text-muted-foreground"
                disabled={!selection?.node || selection.node.kind === "Collection"}
                title="Open"
                onClick={() => openViewer()}
              >
                <BookOpen className="size-3.5" aria-hidden />
                <span>Open</span>
              </button>
            )}
            {windowsOpen && (
              <button
                type="button"
                className="inline-flex items-center gap-1 rounded-md border border-border px-2 py-1 text-xs hover:bg-secondary focus-visible:outline-2 focus-visible:outline-ring disabled:text-muted-foreground"
                disabled={frame === null}
                aria-keyshortcuts="Control+Enter"
                title="New window"
                onClick={() => newWindow()}
              >
                <AppWindow className="size-3.5" aria-hidden />
                <span>New window</span>
              </button>
            )}
          </div>
          {layout === "journey" && lighting}
        </div>
      </header>
      {pairing && (
        <ShareSelection
          surface="journey"
          pairing={pairing}
          rows={
            frame &&
            domain &&
            frame.domain === domain.domain &&
            status === "ready" &&
            !error &&
            !modalOpen
              ? frame.layout === "chart"
                ? selectionRows(
                    domain,
                    frame.stones
                      .filter((stone) => slots.has(stone.node.id))
                      .map((stone) => ({ stone, place: "chart" })),
                  )
                : journeyRows
              : []
          }
        />
      )}
      {error !== null && (
        <div role="alert" className="journey-error" inert={modalOpen}>
          <p>{error}</p>
          <button type="button" className="journey-error-retry" onClick={river.retry}>
            Retry
          </button>
        </div>
      )}
      <div
        ref={bodyRef}
        className="journey-body"
        inert={modalOpen}
        data-left={layout === "chart" && inspectorOpen ? "open" : "folded"}
        data-right={finder.open ? "open" : "folded"}
      >
        {layout === "chart" &&
          (inspectorOpen ? (
            <Inspector
              inspector={inspector}
              incomingShown={incomingShown}
              onToggleIncoming={() => river.showIncoming(incomingShown ? null : inspected)}
              onOpenLink={openLink}
              onFold={() => setInspector(false)}
              agentResolver={agentResolver}
            />
          ) : (
            <Rail side="left" label="Inspector" onOpen={() => setInspector(true)} />
          ))}
        <div className="journey-map-shell">
          <nav
            ref={mapRef}
            className="journey-map"
            aria-label={`River map, ${crumbs}`}
            aria-busy={status === "loading"}
            data-lantern={ambience.hot >= 0 ? "" : undefined}
            data-inspector-expanded={
              layout === "journey" && (inspectorOpen || inspector.editing) ? "true" : undefined
            }
            onKeyDown={onKeyDown}
            onContextMenu={openMapContextMenu}
            onPointerEnter={ambience.handlers.onPointerEnter}
            onPointerMove={ambience.handlers.onPointerMove}
            onPointerLeave={ambience.handlers.onPointerLeave}
            onClick={(event) => {
              ambience.handlers.onClick(event);
              if (
                layout === "journey" &&
                selectedRow !== null &&
                event.target instanceof Element &&
                event.target.closest(
                  ".journey-stone, .journey-label, .journey-water-inspector, .journey-bank-pager, .journey-bank-track, .journey-spike-layer, button, a, input, select, textarea, [role='link']",
                ) === null
              ) {
                setSelection(null);
                river.showIncoming(null);
              }
            }}
          >
            {/* The stones' headings sit under this one (heading order, E02-REQ-44). */}
            <h2 className="sr-only">River map</h2>
            {current !== null && (
              <>
                {breadcrumb}
                <button
                  type="button"
                  className="journey-map-options"
                  aria-haspopup="menu"
                  aria-expanded={contextMenu?.label === "River map actions"}
                  onClick={openMapContextMenu}
                >
                  <MoreHorizontal className="size-4" aria-hidden /> Map options
                </button>
              </>
            )}
            {status === "no-domain" && (
              <Absent sentence="No drive is on this device." settings={!detached} />
            )}
            {status === "unavailable" && (
              <Absent
                sentence={`${crumbDomain ?? "This drive"} is not on this device.`}
                onRetry={crumbDomain === null ? undefined : river.retry}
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
            {frame !== null && frame.layout === "journey" && (
              <JourneyMap
                onSelectionRows={pairing ? updateJourneyRows : undefined}
                frame={frame}
                domain={domain}
                fit="cover"
                selectedRow={selectedRow}
                onActivate={activate}
                onSelectRow={selectFile}
                onOpenRow={openViewer}
                onStoneContextMenu={openStoneContextMenu}
                onRowContextMenu={openRowContextMenu}
                onAllEntries={(stone) => askEntries(stone.node)}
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
                filterRef={filterRef}
                windowsOpen={shell === undefined ? false : fileWindowsOpen ? "desktop" : "mobile"}
                onPickHit={(hit) =>
                  hit.node.kind === "Collection"
                    ? pick(hit)
                    : selectFile(hit.node.id, hit.collection?.id ?? frame.focus, hit.node, hit.path)
                }
                onNewFile={(stone) =>
                  setActionDialog({
                    kind: "create-file",
                    parentId: stone.node.id,
                    parentTitle: stone.node.title,
                  })
                }
                onNewFolder={(stone) =>
                  setActionDialog({
                    kind: "create-folder",
                    parentId: stone.node.id,
                    parentTitle: stone.node.title,
                  })
                }
                bankOffset={river.bankOffset}
                bankCache={river.bankCache}
                revealed={shown.minPriority === "low"}
                onTurnPage={river.turnPage}
                onScrollBank={river.scrollBank}
                onSetBankOffset={river.setBankOffset}
                onReveal={river.reveal}
                inspectorExpanded={inspectorOpen || inspector.editing}
              />
            )}
            {frame !== null && frame.layout === "chart" && (
              <ChartMap
                frame={frame}
                slots={slots}
                unfold={shown.unfold}
                selectedRow={selectedRow}
                onActivate={activate}
                onSelectRow={selectRow}
                onOpenRow={(node) => openViewer(node)}
                onStoneContextMenu={openStoneContextMenu}
                onRowContextMenu={openRowContextMenu}
                onAllEntries={(stone) => askEntries(stone.node)}
                onToggleUnfold={river.toggleUnfold}
                light={ambience.light}
              />
            )}
          </nav>
          {frame !== null && frame.layout === "journey" && (
            <WaterInspector
              inspector={inspector}
              currentStone={current}
              isSelectedFile={selectedRow !== null}
              root={depth === 1}
              expanded={inspectorOpen}
              onSetExpanded={setInspector}
              incomingShown={incomingShown}
              onToggleIncoming={() => river.showIncoming(incomingShown ? null : inspected)}
              onOpenLink={openLink}
              onNewFile={(node) =>
                setActionDialog({
                  kind: "create-file",
                  parentId: node.id,
                  parentTitle: node.title,
                })
              }
              onNewFolder={(node) =>
                setActionDialog({
                  kind: "create-folder",
                  parentId: node.id,
                  parentTitle: node.title,
                })
              }
              onRenameNode={(node, currentName) =>
                setActionDialog({ kind: "rename", node, currentName })
              }
              onDeleteNode={(node) => setActionDialog({ kind: "delete", node })}
              agentResolver={agentResolver}
            />
          )}
        </div>
        {layout === "chart" &&
          (finder.open ? (
            <FinderPanel
              finder={finder}
              domain={domain?.domain ?? null}
              focusTitle={path.length > 1 ? (focusNode?.title ?? null) : null}
              selected={selectedRow}
              onPick={pick}
              onOpenRow={(hit) => {
                if (hit.node.kind === "Collection") pick(hit);
                else openViewer(hit.node, hit.path);
              }}
              onRowContextMenu={(event, hit) =>
                openRowContextMenu(event, hit.node, hit.collection?.id ?? frame?.focus ?? "")
              }
              onFold={() => setResults(false)}
              agentResolver={agentResolver}
            />
          ) : (
            <Rail
              side="right"
              label="Search & filters"
              onOpen={() =>
                setResults(
                  true,
                  finder.mode === "entries" && finder.entriesOf === null && focusNode !== null
                    ? () => finder.openEntries(focusNode)
                    : undefined,
                )
              }
            />
          ))}
      </div>
      <footer className="journey-bottom" inert={modalOpen}>
        <LevelInset depth={depth} focus={focusTitle} />
        {frame !== null && frame.layout === "chart" && (
          <ChartControls
            zoom={shown.zoom}
            onZoom={river.setZoom}
            belowPriority={frame.below_priority}
            revealed={shown.minPriority === "low"}
            onReveal={river.reveal}
          />
        )}
        <PanelToggles
          incoming={selectedIncoming}
          incomingShown={river.asked.selected !== null}
          onIncoming={() => river.showIncoming(river.asked.selected !== null ? null : selectedRow)}
          inspectorOpen={inspectorOpen}
          onInspector={() => setInspector(!inspectorOpen)}
          resultsOpen={finder.open}
          layout={layout}
          onResults={() => {
            if (layout === "journey") startFilter();
            else if (finder.open) finder.setOpen(false);
            else if (focusNode !== null) askEntries(focusNode);
          }}
        />
        {layout === "chart" && lighting}
        <Legend layout={layout} />
      </footer>
      <RiverContextMenu menu={contextMenu} onClose={() => setContextMenu(null)} />
      {domain !== null && (
        <JourneyActionDialog
          request={actionDialog}
          client={coreClient()}
          domain={domain}
          filesShell={shell?.files}
          onClose={() => setActionDialog(null)}
          onComplete={(outcome) => {
            if (outcome.kind === "renamed" && !outcome.proposed) {
              setSelection((prev) =>
                prev !== null && prev.id === outcome.nodeId && prev.node != null
                  ? { ...prev, node: { ...prev.node, title: outcome.title } }
                  : prev,
              );
            }
            if (outcome.kind === "deleted" && !outcome.proposed) {
              if (outcome.nodeId === selectedRow) {
                setSelection(null);
                river.showIncoming(null);
              }
              if (frame !== null) {
                // If the deleted stone is the focus OR any ancestor in `frame.path` (e.g. parent stone),
                // navigate up to the nearest surviving ancestor above it.
                const pathIdx = frame.path.findIndex((crumb) => crumb.id === outcome.nodeId);
                if (pathIdx > 0) {
                  setSelection(null);
                  river.travel(frame.path[pathIdx - 1].id, pathIdx);
                  return;
                }
                if (outcome.nodeId === frame.focus && frame.parent != null) {
                  setSelection(null);
                  river.travel(frame.parent, Math.max(1, depth - 1));
                  return;
                }
              }
            }
            river.retry();
            finder.refresh();
            inspector.retry();
          }}
        />
      )}
      {openLeaf !== null && domain !== null && shell !== undefined && (
        <Suspense fallback={null}>
          <shell.LeafViewer
            domain={domain}
            node={openLeaf.node}
            path={openLeaf.path}
            onMutated={(outcome) => {
              if (outcome.kind === "renamed" && !outcome.proposed) {
                setSelection((prev) =>
                  prev !== null && prev.id === outcome.nodeId && prev.node != null
                    ? { ...prev, node: { ...prev.node, title: outcome.title } }
                    : prev,
                );
              }
              if (
                outcome.kind === "deleted" &&
                !outcome.proposed &&
                outcome.nodeId === selectedRow
              ) {
                setSelection(null);
                river.showIncoming(null);
              }
              river.retry();
              finder.refresh();
              inspector.retry();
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
  );
}
