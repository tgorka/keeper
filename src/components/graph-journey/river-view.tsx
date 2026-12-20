/**
 * The River view (journey E02 S2; RJ/AD-1, RJ/AD-2, RJ/AD-10): the drive walked one level at a
 * time over the thread's art. The current collection sits in the river, its parent on the left
 * bank, its child collections on the right (Journey), or up to sixteen collections on a darkened
 * bend with branches unfolded in place (Chart). The breadcrumb is in every state (INV-14), every
 * word on the map is DOM over a scrim (RJ/AD-10), and everything shown comes from `graph.river`
 * frames read through `CoreClient` (INV-12, INV-18).
 *
 * Journey E02 S4: a node opens in its own keeper window (`Ctrl Enter`, New window; `new-window.ts`)
 * and a leaf in a trusted viewer over the map (Open, or Enter on the selected row; `leaf-viewer.tsx`)
 * that changes nothing on the map when it closes. The view starts at a given focus in a detached
 * window, and in keeper's window travels to the focus of a `keeper://view/journey?focus=…` link
 * opened there (`openedLinkStore`, once per opened link).
 *
 * The default export of the lazy `graph-journey` chunk: only `src/lib/contributions/journey-view.tsx`
 * imports it, through `React.lazy` (INV-15).
 */
import "./river.css";
import { AppWindow, BookOpen } from "lucide-react";
import {
  type KeyboardEvent,
  Suspense,
  useCallback,
  useEffect,
  useMemo,
  useRef,
  useState,
} from "react";
import { useReducedMotion } from "@/hooks/use-reduced-motion";
import { coreClient } from "@/lib/core";
import type {
  DomainVm,
  GraphRiverNodeVm,
  GraphRiverOutput,
  GraphRiverStoneVm,
} from "@/lib/core/gen/operations";
import { logFailure } from "@/lib/failure";
import type { LinkTargetVm } from "@/lib/ipc/gen/LinkTargetVm";
import { openedLinkStore } from "@/lib/links/open-link";
import { primaryViewStore } from "@/lib/stores/primary-view";
import { settingsUiStore } from "@/lib/stores/settings-ui";
import { cn } from "@/lib/utils";
import { artSources, preloadArt } from "./art";
import { ChartControls, Legend, LevelInset, Pager } from "./bottom-bar";
import { Breadcrumb, pathLabel } from "./breadcrumb";
import {
  bankOf,
  CENTRE,
  CHART,
  type ChartSlots,
  chartPlacement,
  gridFor,
  isTyping,
  journeyPlacement,
  keyAction,
  LANDSCAPES,
  type LandscapeId,
  landscapeFor,
  pathTo,
  rowOf,
  stoneDepth,
  stoneOfRow,
} from "./layout";
import { canOpenWindow, openNodeWindow } from "./new-window";
import { drawnEdges, RiverEdges, type StoneBox } from "./river-edges";
import type { JourneyShell } from "./shell-port";
import { Stone, type StonePlace } from "./stone";
import { type RiverFocus, type RiverLayout, sameDomain, useRiver } from "./use-river";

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
  domains,
  domain,
  onChoose,
}: {
  domains: readonly DomainVm[];
  domain: DomainVm;
  onChoose(domain: DomainVm): void;
}) {
  const key = (d: DomainVm) => `${d.server} ${d.domain}`;
  return (
    <label className="flex items-center gap-1.5 text-xs text-muted-foreground">
      Drive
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
  onSelectRow(id: string, stone: string): void;
}

/** Journey (E02-REQ-09, E02-REQ-16): one landscape per depth, stones in its slots. */
function JourneyMap({ frame, selectedRow, onActivate, onSelectRow }: MapProps) {
  const depth = Math.max(frame.path.length, 1);
  const id = landscapeFor(depth);
  const landscape = LANDSCAPES[id];
  const placed = useMemo(() => journeyPlacement(frame, landscape), [frame, landscape]);
  const edges = useMemo(() => {
    const boxes = new Map<string, StoneBox>(
      placed.map(({ stone, slot }) => [
        stone.node.id,
        { x: slot.x, y: slot.y, width: slot.scale * LABEL_SHARE },
      ]),
    );
    return drawnEdges(frame.edges, boxes);
  }, [frame.edges, placed]);
  const next = landscapeFor(depth + 1);
  return (
    <div className="journey-stage" data-landscape={id}>
      <Landscape id={id} />
      <RiverEdges key={frame.focus} edges={edges} />
      <ul className="journey-stones" aria-label="Stones">
        {placed.map(({ stone, place, slot }) => (
          <Stone
            key={stone.node.id}
            stone={stone}
            place={place}
            x={slot.x}
            y={slot.y}
            scale={slot.scale}
            cutout={slot.cutout}
            floor={slot.floor}
            scrim={slot.scrim}
            root={depth === 1}
            selectedRow={selectedRow}
            onActivate={(s, p) => onActivate(s.node.id, p)}
            onSelectRow={onSelectRow}
            onPreview={place === "right" ? () => preloadArt(LANDSCAPES[next].art) : undefined}
          />
        ))}
      </ul>
    </div>
  );
}

interface ChartMapProps extends MapProps {
  slots: ChartSlots;
  unfold: readonly string[];
  onToggleUnfold(id: string): void;
}

/** Chart (E02-REQ-17 … 19): stones on grid slots over a darkened bend, unfolded in place. */
function ChartMap(props: ChartMapProps) {
  const { frame, slots, unfold, selectedRow, onActivate, onSelectRow } = props;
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
  );
  return (
    <div className="journey-stage" data-fit="contain" data-layout="chart">
      <Landscape id="bend" shaded />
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
  const bank = frame.banks.find((b) => b.stones.includes(id));
  if (bank === undefined) return [];
  return bank.stones.flatMap((stone) => {
    const el = map.querySelector<HTMLElement>(`[data-stone-button="${CSS.escape(stone)}"]`);
    return el === null ? [] : [el];
  });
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

/** A leaf open in the viewer, with the path to its stone. */
interface Viewing {
  node: GraphRiverNodeVm;
  path: GraphRiverNodeVm[];
}

export interface RiverViewProps {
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
  const { frame, shown, status, domain, error } = river;
  const [selectedRow, setSelectedRow] = useState<string | null>(null);
  const [viewing, setViewing] = useState<Viewing | null>(null);
  /** The row the viewer was opened from: focus returns to it when the viewer closes. */
  const returnFocus = useRef<string | null>(null);
  const mapRef = useRef<HTMLElement>(null);
  // Reduced motion: K0 → K2 at once (EXPERIENCE.md › Keyframes); the CSS reads `data-motion`.
  const reducedMotion = useReducedMotion();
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

  const activate = useCallback(
    (id: string, place: StonePlace) => {
      if (frame === null || id === frame.focus) return;
      setSelectedRow(null);
      travelFocus.current = mapRef.current?.contains(document.activeElement) ? id : null;
      river.travel(id, stoneDepth(frame, id, place === "source"));
    },
    [frame, river],
  );

  // A crumb is the map's own travel too: the crumb activated becomes the current crumb (a span,
  // not focusable), so focus lands on the new focus stone, as after a travel from the map.
  const jump = useCallback(
    (node: GraphRiverNodeVm, at: number) => {
      setSelectedRow(null);
      travelFocus.current = node.id;
      // The focus's own crumb, after a selected row: deselect, no travel.
      if (frame !== null && node.id === frame.focus) return;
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
      setSelectedRow(null);
      setViewing(null);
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

  /** Open the selected row in the viewer (E02-REQ-33). */
  const openViewer = useCallback(() => {
    if (shell === undefined || frame === null || selectedRow === null) return;
    const node = rowOf(frame, selectedRow);
    const stone = stoneOfRow(frame, selectedRow);
    if (node === undefined || stone === undefined) return;
    returnFocus.current = node.id;
    setViewing({ node, path: pathTo(frame, stone.node.id) });
  }, [frame, selectedRow, shell]);

  /**
   * A `keeper://` link clicked inside the viewer: resolved through `link.resolve` as the person,
   * and when it names a node of the river, the viewer closes and the map travels there. Any other
   * target does nothing (a link only navigates, never writes).
   */
  const keeperLink = useCallback(
    (link: string) => {
      coreClient()
        .call("link.resolve", { link })
        .then((target) => {
          const next = journeyFocusOf(target);
          if (next === null) return;
          setViewing(null);
          setSelectedRow(null);
          setChart(NO_CHART);
          goTo(next);
        })
        .catch(logFailure("journey.viewer.link"));
    },
    [goTo],
  );

  /** Close the viewer: the map is as it was (E02-REQ-34), focus back on the row. */
  const closeViewer = useCallback(() => setViewing(null), []);
  useEffect(() => {
    if (viewing !== null || returnFocus.current === null) return;
    const id = returnFocus.current;
    returnFocus.current = null;
    mapRef.current?.querySelector<HTMLElement>(`[data-row="${CSS.escape(id)}"]`)?.focus();
  }, [viewing]);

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

  const onKeyDown = (event: KeyboardEvent<HTMLElement>) => {
    if (frame === null || isTyping(event.target)) return;
    const action = keyAction(
      event.key,
      { ctrl: event.ctrlKey, meta: event.metaKey, alt: event.altKey },
      frame.layout,
    );
    if (action === null) return;
    const map = mapRef.current;
    if (map === null) return;
    const target = event.target instanceof HTMLElement ? event.target : null;
    // Enter opens the stone, selects the row it is on, or opens the selected row in the viewer; on
    // any other control it is that control's own (Unfold, Retry…).
    if (action.type === "open") {
      const stone = target?.dataset.stoneButton;
      const row = target?.dataset.row;
      if (target !== null && stone !== undefined) {
        event.preventDefault();
        activate(stone, placeOf(target));
      } else if (row !== undefined) {
        event.preventDefault();
        if (row === selectedRow && shell !== undefined) openViewer();
        else setSelectedRow(row);
      }
      return;
    }
    // Ctrl Enter: the stone or row it is on, else the selection, opens in its own window.
    if (action.type === "new-window") {
      if (!windowsOpen) return;
      event.preventDefault();
      newWindow(target?.dataset.stoneButton ?? target?.dataset.rowOf);
      return;
    }
    event.preventDefault();
    const focusStone = (id: string | undefined) => {
      if (id === undefined) return;
      map.querySelector<HTMLElement>(`[data-stone-button="${CSS.escape(id)}"]`)?.focus();
    };
    switch (action.type) {
      case "parent":
        if (frame.parent != null) activate(frame.parent, "parent");
        return;
      case "first-child": {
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
        setSelectedRow(null);
        focusStone(frame.focus);
        return;
      case "unfold": {
        const at = target?.dataset.stoneButton;
        const stone = frame.stones.find((s) => s.node.id === at);
        if (stone !== undefined && unfoldable(frame, stone)) river.toggleUnfold(stone.node.id);
        return;
      }
    }
  };

  const layout = frame?.layout ?? shown.layout;
  const focusTitle = path[path.length - 1]?.title ?? domain?.domain ?? "";
  const ownBank = frame === null ? undefined : bankOf(frame, frame.focus);
  // The domain named in every state: the walked one, or the one a focus named that is not here.
  const crumbDomain = river.absent ?? domain?.domain ?? null;
  const crumbs = pathLabel(path, crumbDomain);
  const row = frame === null || selectedRow === null ? null : (rowOf(frame, selectedRow) ?? null);
  const absentDomain = crumbDomain;

  return (
    <section
      className="journey-view"
      aria-label="River"
      data-motion={reducedMotion ? "reduce" : "full"}
    >
      {/* While a leaf is open, the viewer is the only thing reachable: the map is inert behind it. */}
      <header className="journey-header" inert={viewing !== null}>
        <Breadcrumb
          path={path}
          row={row}
          domain={crumbDomain}
          noDrive={status === "no-domain"}
          onJump={jump}
        />
        {river.domains.length > 1 && domain !== null && (
          <DrivePicker
            domains={river.domains}
            domain={domain}
            onChoose={(next) => {
              setSelectedRow(null);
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
                setSelectedRow(null);
                river.setLayout(option.id);
              }}
            >
              {option.label}
            </button>
          ))}
        </div>
        {/* biome-ignore lint/a11y/useSemanticElements: a toolbar's group of buttons, not a form's
          fieldset. */}
        <div role="group" aria-label="Open" className="flex items-center gap-1">
          {shell !== undefined && (
            <button
              type="button"
              className="inline-flex items-center gap-1 rounded-md border border-border px-2 py-1 text-xs hover:bg-secondary focus-visible:outline-2 focus-visible:outline-ring disabled:text-muted-foreground"
              disabled={row === null}
              onClick={openViewer}
            >
              <BookOpen className="size-3.5" aria-hidden />
              Open
            </button>
          )}
          {windowsOpen && (
            <button
              type="button"
              className="inline-flex items-center gap-1 rounded-md border border-border px-2 py-1 text-xs hover:bg-secondary focus-visible:outline-2 focus-visible:outline-ring disabled:text-muted-foreground"
              disabled={frame === null}
              aria-keyshortcuts="Control+Enter"
              onClick={() => newWindow()}
            >
              <AppWindow className="size-3.5" aria-hidden />
              New window
            </button>
          )}
        </div>
      </header>
      {error !== null && (
        <div role="alert" className="journey-error" inert={viewing !== null}>
          <p>{error}</p>
          <button type="button" className="journey-error-retry" onClick={river.retry}>
            Retry
          </button>
        </div>
      )}
      <nav
        ref={mapRef}
        inert={viewing !== null}
        className="journey-map"
        aria-label={`River map, ${crumbs}`}
        aria-busy={status === "loading"}
        onKeyDown={onKeyDown}
      >
        {/* The stones' headings sit under this one (heading order, E02-REQ-44). */}
        <h2 className="sr-only">River map</h2>
        {status === "no-domain" && (
          <Absent sentence="No drive is on this device." settings={!detached} />
        )}
        {status === "unavailable" && (
          <Absent
            sentence={`${absentDomain ?? "This drive"} is not on this device.`}
            onRetry={absentDomain === null ? undefined : river.retry}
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
            frame={frame}
            selectedRow={selectedRow}
            onActivate={activate}
            onSelectRow={(id) => setSelectedRow(id)}
          />
        )}
        {frame !== null && frame.layout === "chart" && (
          <ChartMap
            frame={frame}
            slots={slots}
            unfold={shown.unfold}
            selectedRow={selectedRow}
            onActivate={activate}
            onSelectRow={(id) => setSelectedRow(id)}
            onToggleUnfold={river.toggleUnfold}
          />
        )}
      </nav>
      <footer className="journey-bottom" inert={viewing !== null}>
        <LevelInset depth={depth} focus={focusTitle} />
        {/* No pager on a focus without child collections (2026 at the falls). */}
        {frame !== null &&
          frame.layout === "journey" &&
          ownBank !== undefined &&
          ownBank.total > 0 && (
            <Pager
              bank={ownBank}
              revealed={shown.minPriority === "low"}
              onTurn={river.turnPage}
              onReveal={river.reveal}
            />
          )}
        {frame !== null && frame.layout === "chart" && (
          <ChartControls
            zoom={shown.zoom}
            onZoom={river.setZoom}
            belowPriority={frame.below_priority}
            revealed={shown.minPriority === "low"}
            onReveal={river.reveal}
          />
        )}
        <Legend layout={layout} />
      </footer>
      {viewing !== null && domain !== null && shell !== undefined && (
        <Suspense fallback={null}>
          <shell.LeafViewer
            domain={domain}
            node={viewing.node}
            path={viewing.path}
            onClose={closeViewer}
            onJump={jump}
            onKeeperLink={keeperLink}
          />
        </Suspense>
      )}
    </section>
  );
}
