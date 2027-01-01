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
 * from the water when a file is pressed (`file-press.ts`) or when asked for (`I`, Options, Inspect).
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
import "./writing-stone.css";
import "./river-controls.css";
import "./river-search.css";
import "./places/places.css";
import "./places/keep-search.css";
import { ChevronDown, MoreHorizontal, Sun } from "lucide-react";
import {
  type KeyboardEvent,
  type MouseEvent,
  type ReactNode,
  type RefObject,
  useCallback,
  useEffect,
  useLayoutEffect,
  useMemo,
  useRef,
  useState,
  useSyncExternalStore,
} from "react";
import { useStore } from "zustand";
import type { NodeRefResolver } from "@/components/a2ui/node-ref-context";
import { nodeRefResolver, type ResolvedNode } from "@/components/a2ui/node-ref-resolver";
import {
  type SelectionRow,
  ShareSelection,
  type ViewPairing,
} from "@/components/context-view/share-selection";
import type { PagePress } from "@/components/keeperbook/river/river-parts";
import { underDialog } from "@/lib/chord";
import { coreClient } from "@/lib/core";
import type {
  DomainVm,
  GraphRiverBankVm,
  GraphRiverLinkVm,
  GraphRiverNodeVm,
  GraphRiverOutput,
  GraphRiverStoneVm,
} from "@/lib/core/gen/operations";
import { logFailure } from "@/lib/failure";
import type { LinkTargetVm } from "@/lib/ipc/gen/LinkTargetVm";
import { isSameLeaf, keptLeaf, knownLeaf, leafKey } from "@/lib/leaf-key";
import {
  agentShown,
  registerRiverShowHost,
  takePendingRiverRestore,
  type WindowShowEvent,
} from "@/lib/links/agent-show-river";
import { nodeLink } from "@/lib/links/keeper-link";
import { openedLinkStore } from "@/lib/links/open-link";
import { openSetting } from "@/lib/open-setting";
import { giveFocusBack } from "@/lib/places/question-focus";
import {
  askedOfRiver,
  type LocatedRiverNode,
  type RequestRiverNodeOptions,
  useRequestedNode,
  useRequestedPlace,
} from "@/lib/places/requested-place";
import type { RoomGround, RoomOnRiver } from "@/lib/room/ground";
import { RIVER_HOME } from "@/lib/room/river-home";
import { accountStore } from "@/lib/stores/account";
import { accountsStore } from "@/lib/stores/accounts";
import { useOpenFilesInWindow } from "@/lib/stores/open-files-pref";
import { RIVER_VIEW } from "@/lib/stores/primary-view";
import {
  closeFolderTexts,
  matchingProposedFolders,
  openFolderTexts,
  proposedTextsBarLabel,
  useProposedTextsStone,
} from "@/lib/stores/proposed-texts";
import { shellRegistryStore } from "@/lib/stores/shell-registry";
import { readWireReach, wireReachStore } from "@/lib/stores/wire-reach";
import { awaitField, onceSure } from "@/lib/typed-ahead";
import { LIGHT_LABEL, type Light } from "./ambience.ts";
import { Lanterns, LightOverlay } from "./ambience.tsx";
import { artSources, preloadArt } from "./art";
import { nextAskActionId, useCanAskAbout } from "./ask-gate";
import type {
  AskLaunchOptions,
  AskLiveContext,
  AskSource,
  ColdAskPress,
  OpenViewerOptions,
} from "./ask-handoff";
import type { AskNodeResolution } from "./ask-target";
import {
  ALL_DRIVES,
  type Atlas,
  type AtlasFrame,
  driveKey,
  type Place,
  type SearchHit,
} from "./atlas";
import { Breadcrumb, pathLabel } from "./breadcrumb";
import type { LinkPosition } from "./connections";
import { menuPoint, type RiverMenuEntry, wantsNativeContextMenu } from "./context-menu";
import { useDriveIcons } from "./drive-icons";
import { type DriveLook, DriveLookContext } from "./drive-marks";
import { useFilePress } from "./file-press";
import { heard, pressedNow, underWay, wholeOf } from "./heard";
import { LaterInboxDrop } from "./inbox-drop-later";
import type { JourneyActionOutcome, JourneyActionRequest } from "./journey-action-dialog";
import {
  aboveBar,
  bankOf,
  isSearchChord,
  isTyping,
  journeyBounds,
  journeyPlacement,
  keyAction,
  LANDSCAPES,
  type LandscapeId,
  landscapeFor,
  type PlacedStone,
  pathTo,
  type Rect,
  rowOf,
  STAGE,
  stoneDepth,
  stoneOfRow,
  useSearchChordLabel,
} from "./layout";
import type { MapMenuState } from "./map-menu";
import { canOpenWindow, journeyFocusOf, openFileWindow, openNodeWindow } from "./new-window";
import type { LeaveFor } from "./open-file/follow-file";
import { type FileFace, type OpenLeaf, useOpenFile, walkFile } from "./open-file/use-open-file";
import { type FileOpenMode, resolveFileOpenMode } from "./open-file-mode";
import { maybeNotebook } from "./page-parts";
import { Pager, pagerPlace } from "./pager";
import type {
  Opened,
  Pin,
  PlaceFace,
  PlacesDoc,
  PlaceTarget,
  PlaceVm,
  SavedSearch,
} from "./places/contract";
import { type Flag, PinButton, PlaceFlags } from "./places/flags";
import { useFreshHits } from "./places/fresh-hits";
import { PlaceGlyph } from "./places/icons";
import { useInspectorHeight } from "./places/inspector-height";
import {
  askedFor,
  type KeptAnswer,
  keptOf,
  keptReading,
  lookedAt,
  UNREAD,
  useKeptSearches,
} from "./places/kept-search";
import { type PlaceKey, placeKey, pointerStep } from "./places/keys";
import { linksOf } from "./places/links";
import { PINS_PLACE, pinsPlace, searchesPlace, withMapSettings } from "./places/own";
import { PinnedLine } from "./places/pinned-line";
import { flagOf, type Here, pinKey } from "./places/pins";
import type { PinActs } from "./places/pins-stone";
import type { KeptPlace } from "./places/place-stone";
import { nodesOn, PLACE_END, type RelationEnd } from "./places/relation-of";
import { placesLayout } from "./places/slots";
import { type FlagTie, flagEnd, tieEdges } from "./places/ties";
import { flagTies, type Pinning, usePinning, usePlaces } from "./places/use-places";
import { isStone, type KeptWalk, sameFocus, useWalk } from "./places/use-walk";
import { VisitControls } from "./places/visit-controls";
import {
  ACTION_DIALOG,
  ASK_HANDOFF,
  BUNDLE_DIALOG,
  CONNECTIONS,
  CONVERSATION_CHAT_DIALOG,
  came,
  FEATURE_STONE,
  FOLDER_TEXTS_PANEL,
  FOLLOW_FILE,
  LEAVE_OUT,
  OPEN_FILE,
  OPEN_MADE,
  openerOf,
  PROMOTE_DIALOG,
  placesListOf,
  RELATION_NOTE,
  REPLACE_FLAG,
  RIVER_MENU,
  RULES_DIALOG,
  SAVED_INSPECTOR,
  SEARCH_ANSWER,
  SOURCE_OPENER,
  TOPIC_DIALOG,
  usePressed,
  VARIANT_ENTRIES,
  WATER_INSPECTOR,
  WAYS_BACK,
} from "./pressed";
import {
  containsEdge,
  type DrawnEdge,
  drawnEdges,
  LINKS_TO,
  type NameRoom,
  RiverEdges,
  type StoneBox,
  useRowBoxes,
} from "./river-edges";
import {
  type KeptTops,
  NO_TOPS,
  RiverStoneFace,
  type RiverStoneFaceProps,
} from "./river-stone-face";
import { SearchBar, type SearchBarHandle } from "./search-bar";
import { answerTitle, hitTitle, SEARCH_STONE, SEARCH_STONE_VM } from "./search-found";
import { NO_QUESTION, type SearchQuestion } from "./search-question";
import { useBarRoom } from "./search-room";
import type { JourneyShell } from "./shell-port";
import { LaterSpike } from "./spike-later";
import { Stone, type StonePlace } from "./stone";
import { FaceList } from "./stone-face";
import { meet, talkBounds } from "./talk/talk-bounds";
import type { TalkHostProps, TalkState } from "./talk/talk-host";
import { LaterTalk } from "./talk/talk-later";
import type { TopicAsk, TopicState } from "./topics";
import { type Ambience, useAmbience } from "./use-ambience";
import { type Finder, type FinderHit, useFinder } from "./use-finder";
import type { Inspector } from "./use-inspector";
import { domainOf, type RiverFocus, type RiverRequest, useRiver } from "./use-river";
import { leaveRoomForMap, useBehindRoom, useRoomGivesWay, walkBehind } from "./use-room";
import type { SearchAnswer, SearchState } from "./use-search";
import { useSearch } from "./use-search";
import { LaterRiverRipples, LaterWaterLayer } from "./water-later";
import { writingBounds, writingLayout } from "./writing-layout";
import { LaterWritingPreview, useRowLinks } from "./writing-preview-later";
import { WritingStone } from "./writing-stone";

const samePlace = (a: Place, b: Place): boolean =>
  a.drive.server === b.drive.server && a.drive.domain === b.drive.domain && a.id === b.id;

const leafKeyOf = (leaf: OpenLeaf | null): string | null => leaf && leafKey(leaf);

/** A label is narrower than its boulder: the edges end on the label's near side. */
const LABEL_SHARE = 0.8;
const NO_EDGES: readonly DrawnEdge[] = [];
/** The opened stone's face, where its rows and controls are: `.journey-face`'s inset (`river.css`). */
const faceRect = (
  { left, top, width, height }: Rect,
  writing: boolean,
  inspecting: boolean,
): Rect => ({
  left: left + width * 0.14,
  top: top + height * (writing ? (inspecting ? 0.12 : 0.135) : 0.15),
  width: width * (writing ? 0.76 : 0.765),
  height: height * (writing ? (inspecting ? 0.78 : 0.755) : 0.72),
});

/** The stone's own filter field, wherever it is mounted. */
const FILTER_FIELD = "[data-filter-field]";
/** The search stone when it stands in the river. */
const FOUND_STONE = "[data-search-answer]";
/** How long the first landscape may take to be decoded and to fade in. */
const ARRIVES_MS = 1_500;
/** How long a row that is come back to may take to be listed. */
const REVEAL_MS = 1_200;

function Landscape({ id }: { id: LandscapeId }) {
  const sources = artSources(LANDSCAPES[id].art);
  if (sources === null) return null;
  return (
    <picture key={id} className="journey-landscape" aria-hidden>
      {sources.avif !== "" && <source type="image/avif" srcSet={sources.avif} sizes="100vw" />}
      <source type="image/webp" srcSet={sources.webp} sizes="100vw" />
      <img src={sources.fallback} alt="" decoding="async" draggable={false} />
    </picture>
  );
}

function openDriveSettings() {
  openSetting("sync");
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
  frame: AtlasFrame;
  selectedRow: string | null;
  onActivate(id: string, place: StonePlace): void;
  onSelectRow(id: string, stone: string, node?: GraphRiverNodeVm): void;
  onOpenRow(node: GraphRiverNodeVm, path?: readonly GraphRiverNodeVm[], mode?: FileOpenMode): void;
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
  onVariants(button: HTMLButtonElement, hit: FinderHit): void;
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
    tagged: hit.tagged,
    view: { mode: "title", rows: 1, sort: "updated", stored: false },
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
  /** What an answer stands on, once something was asked. */
  answerStone: ReturnType<typeof SEARCH_ANSWER.get>;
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

/** The stone of a feature that stands on one of its own: no drive's node has this id. */
const PLACE_STONE = "journey-place";
const PLACE_STONE_VM: GraphRiverStoneVm = {
  ...SEARCH_STONE_VM,
  node: { ...SEARCH_STONE_VM.node, id: PLACE_STONE },
};
/** The feature or the answer the person came from, on the left bank. */
const CAME_FROM = "journey-came-from";
/** A feature's neighbour in the bank's slot `at`. */
const neighbourId = (at: number): string => `${PLACE_STONE}:${at}`;
/** Stable relation endpoint id for a feature's bank link `id`. */
const neighbourEnd = (id: string): string => `${PLACE_STONE}:link:${id}`;

/** What the map needs of the places (epic-journey-places): the flags, and a feature's own stone. */
interface PlacesProps {
  pins?: PlaceVm;
  flags: readonly (Flag | null)[];
  ties: readonly FlagTie[];
  onFlag(slot: number): void;
  onFlagReading(slot: number): void;
  onFlagMenu(event: MouseEvent<HTMLElement>, slot: number): void;
  /** The feature whose own stone stands in the river, unless an answer does. */
  place: PlaceVm | null;
  /** What such a stone is drawn with, once a press has asked for one. */
  feature: ReturnType<typeof FEATURE_STONE.get>;
  onlyFresh: boolean;
  onOnlyFresh(only: boolean): void;
  /** How the person had the feature's stone when they left it, and how they have it now. */
  placeKept: KeptPlace | null;
  onPlaceKept(kept: KeptPlace): void;
  onTarget(target: PlaceTarget): void;
  /** A neighbour on the bank was pressed: no row of the stone. */
  onNeighbour(target: PlaceTarget): void;
  onPlaceRow(id: string | null): void;
  /** The pin control of what stands in the river, or the question which flag gives its place. */
  pin: ReactNode;
  /** `New` and `All` of the kept search that stands. */
  news: ReactNode;
  /** The feature that lives in the current stone's folder, above its list. */
  strip: ReactNode;
  /** There is something in the strip. */
  stripped: boolean;
  /** What such a feature shows where its folder holds nothing. */
  bare: RiverStoneFaceProps["bare"];
  /** Inline review surface replacing the folder's list inside the stone face (E02-REQ-06). */
  review?: ReactNode;
  /** What the left bank leads back to when that is no stone of the map: a feature, or an answer. */
  cameFrom: string | null;
  onCameFrom(): void;
  returnedTo: string | null;
  tops: RefObject<KeptTops>;
  /** What is new in the kept search that stands. */
  freshLinks: ReadonlySet<string>;
  /** How many stones the right bank draws. */
  onBankShown(count: number): void;
  /** An edge's name was pressed: say what it is. */
  onEdgeName?(edge: DrawnEdge, button: HTMLElement): void;
  edgeTitle(id: string): string | undefined;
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
    FoundProps &
    PlacesProps & {
      atlas: Atlas | null;
      connections: ReturnType<typeof CONNECTIONS.get>;
      subject: Selection | null;
      /** Resolves the owner-matched live Connections position on remount without re-rendering on scroll. */
      livePosition?(base: LinkPosition): LinkPosition;
      onLinks(hit: FinderHit): void;
      onVisit(hit: FinderHit): void;
      onPosition(position: LinkPosition): void;
      onSelectionRows?: (rows: SelectionRow[]) => void;
      ambience: Ambience;
      finder: Finder;
      filterOpen: boolean;
      onToggleFilter(open: boolean): void;
      onToggleDrive(drive: DomainVm): void;
      agentResolver?: NodeRefResolver;
      windowsOpen: "desktop" | "mobile" | false;
      onInspectHit(hit: FinderHit): void;
      onPickHit(hit: FinderHit): void;
      /** Opens a page of Keeperbook the map may have no node of yet. Absent where no notebook is shown. */
      onPagePress?(): PagePress;
      /** Its rows are pressed with a finger. */
      touch: boolean;
      onNewFile?(stone: GraphRiverStoneVm): void;
      onNewFolder?(stone: GraphRiverStoneVm): void;
      askFor?(
        node: Pick<GraphRiverNodeVm, "id" | "title">,
      ): { title: string; shortcut?: string; onAsk(options?: { keyboard?: boolean }): void } | null;
      bankOffset: number;
      bankCache: ReadonlyMap<number, GraphRiverStoneVm>;
      revealed: boolean;
      onTurnPage(delta: 1 | -1): void;
      onScrollBank(delta: number): void;
      onSetBankOffset(offset: number): void;
      onReveal(): void;
      /** The conversation, where somebody can be talked to; the map gives it its room. */
      talk: Omit<TalkHostProps, "writing" | "size" | "inspector" | "hidden"> | null;
      talkOpen: boolean;
      /** A file is open on the stone: the map says where its face is. */
      filed: boolean;
      onFace(face: FileFace | null): void;
      /** A view of keeper's stands on the stone. */
      room: RoomOnRiver | null;
      /** What stands on the rock in the river, over the stone that is there: that one stays as it was. */
      list: ((rock: Rect) => ReactNode) | null;
      /** Hides multi-stone rocks temporarily while an underlying file prompt stands over the river stone. */
      hideMultiRocks?: boolean;
      /** Reports whether free water beside the room's stone holds the map's Ask bar and conversation. */
      onAskBeside(beside: boolean): void;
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
    onVariants,
    ambience,
    finder,
    filterOpen,
    onToggleFilter,
    onToggleDrive,
    agentResolver,
    windowsOpen,
    onPickHit,
    touch,
    onNewFile,
    onNewFolder,
    askFor,
    bankOffset,
    bankCache,
    revealed,
    onTurnPage,
    onScrollBank,
    onSetBankOffset,
    onReveal,
    found,
    search,
    flags,
    tops,
    onBankShown,
    cameFrom,
  } = props;
  const { answerStone, feature } = props;
  /** An answer stands before a feature's stone, as it does before the current one. */
  const place = found === null && feature !== null ? props.place : null;
  const depth = Math.max(frame.path.length, 1);
  const id = landscapeFor(depth);
  const landscape = LANDSCAPES[id];
  const stage = useRef<HTMLDivElement>(null);
  const [measured, setSize] = useState<{ width: number; height: number } | null>(null);
  const size = measured ?? STAGE;
  useLayoutEffect(() => {
    const el = stage.current;
    if (el === null) return;
    const resize = () => {
      const { clientWidth: width, clientHeight: height } = el;
      if (width && height)
        setSize((old) => (old?.width === width && old.height === height ? old : { width, height }));
    };
    resize();
    if (typeof ResizeObserver === "undefined") return;
    const observer = new ResizeObserver(resize);
    observer.observe(el);
    return () => observer.disconnect();
  }, []);

  // What the waterline inspector covers of the map's foot, while it is open: as tall as it stands.
  const bottomReserve = useInspectorHeight(stage, size.width > 630);

  // The flags stand first: what room they leave is the stones' (JP/AD-4).
  const sources =
    found === null && place === null && frame.stones.some(({ role }) => role === "source");
  const filled = flags.map((flag) => flag !== null).join();
  const rightSlots = landscape.right.length;
  const showPins = props.pins !== undefined;
  const layout = useMemo(
    () =>
      measured &&
      writingLayout(
        measured,
        id,
        bottomReserve,
        filled.split(",").map((up) => up === "true"),
        showPins,
      ),
    [measured, id, bottomReserve, filled, showPins],
  );
  // The same one for as long as that is.
  const own = place && feature ? feature.wide(layout, size, place) : layout;
  const { room: over, onAskBeside } = props;
  const writing =
    over && feature
      ? feature.forRoom(own, size, over.width, over.height, over.prefer, over.stones)
      : own;
  const roomOnStone = over !== null && writing !== null && writing !== own;
  const askBeside =
    roomOnStone && !over.covered && props.talk !== null && writing.askBeside === true;
  const talkHidden = over !== null && !askBeside;
  const wasTalkHidden = useRef(talkHidden);
  const rescueTalkFocus = useRef(false);
  rescueTalkFocus.current =
    !wasTalkHidden.current &&
    talkHidden &&
    document.activeElement?.closest(".journey-ask, .journey-talk") != null;
  useLayoutEffect(() => {
    if (measured)
      feature?.standRoom(
        stage.current,
        over,
        roomOnStone ? writing.river : null,
        askBeside,
        roomOnStone ? writing.stones : null,
        props.hideMultiRocks,
      );
  });
  useLayoutEffect(() => {
    onAskBeside(askBeside);
  }, [onAskBeside, askBeside]);
  useLayoutEffect(() => () => onAskBeside(false), [onAskBeside]);
  useLayoutEffect(() => {
    const rescue = rescueTalkFocus.current;
    rescueTalkFocus.current = false;
    wasTalkHidden.current = talkHidden;
    if (rescue && over !== null) over.door.focus();
  }, [talkHidden, over]);
  const browsing = writing !== null && found === null && place === null;
  const { filed, onFace } = props;
  useLayoutEffect(() => {
    if (!filed || !own) return;
    // Under a view it is hidden and keeps its own size.
    onFace({ face: faceRect(own.river, true, bottomReserve > 0), rock: own.river });
    return () => onFace(null);
  }, [filed, own, bottomReserve, onFace]);
  const { connections: Connections, subject } = props;
  const subjectNode = subject?.node;
  const connected = browsing && !filed && subject?.connections;
  const counts = useRowLinks(browsing && !filed && !connected ? atlas : null, finder.results);
  const links = counts?.button;
  /** On a map too small for the writing stone the open conversation lies over the right bank. */
  const lies = writing === null && props.talkOpen && !talkHidden;
  /** It stands where the preview and the neighbours do. */
  const talking = lies || (writing !== null && props.talkOpen);
  const { flags: flagsLaid, room } = useMemo(
    () =>
      writing
        ? { flags: writing.flags, room: null }
        : placesLayout({
            ...size,
            filled: filled.split(",").map((up) => up === "true"),
            rightSlots,
            sources,
            bottomReserve,
          }),
    [size, filled, rightSlots, sources, bottomReserve, writing],
  );
  const flagBoxes = useMemo(() => {
    if (!lies) return flagsLaid;
    const talk = talkBounds(null, size, bottomReserve);
    return flagsLaid.map((box) => (box !== null && meet(box, talk) ? null : box));
  }, [lies, flagsLaid, size, bottomReserve]);
  const slotCount = browsing ? 1 : Math.min(rightSlots, room?.right.slots ?? rightSlots);
  useLayoutEffect(() => onBankShown(slotCount), [onBankShown, slotCount]);
  const wheelAccum = useRef(0);
  const [filterOffset, setFilterOffset] = useState(0);
  const filterKey = finder.results.key;
  // undefined follows the selection, null is a turn of the collections pager.
  const [pointed, point] = useState<string | null>();
  const [lastFilterKey, setLastFilterKey] = useState(filterKey);
  if (lastFilterKey !== filterKey) {
    setLastFilterKey(filterKey);
    setFilterOffset(0);
    point(undefined);
  }

  const ownBank = bankOf(frame, frame.focus);
  const hits = found?.hits;
  const about = found?.about;
  const holding = useMemo(
    () =>
      about === undefined || answerStone === null
        ? []
        : answerStone.foundIn(about, frame.focus, (id) => atlas?.isRoot(id) ?? false),
    [about, answerStone, frame.focus, atlas],
  );
  /** The stone in the river. */
  const riverId = found !== null ? SEARCH_STONE : place !== null ? PLACE_STONE : frame.focus;
  const neighbours = place?.face.links.length ?? 0;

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
  const {
    placed: bankStones,
    effectiveBank,
    effectiveEdges,
    maxScrollOffset,
    currentScrollOffset,
  } = useMemo(() => {
    const under = frame.stones.find((stone) => stone.node.id === frame.focus);
    // Off a feature or an answer the left bank is Back itself: the stone, the feature or the
    // answer they came from.
    const here =
      riverId !== frame.focus && cameFrom !== null
        ? {
            ...PLACE_STONE_VM,
            node: { ...PLACE_STONE_VM.node, id: CAME_FROM, title: cameFrom },
          }
        : under;
    /** The stone the person is on, where its parent stood. */
    const waiting =
      here === undefined
        ? []
        : [
            {
              stone: { ...here, role: "parent" as const, bank: null },
              place: "parent" as const,
              slot: landscape.parent,
            },
          ];
    if (riverId === PLACE_STONE && feature !== null) {
      return feature.placePlacement(
        waiting,
        neighbours,
        slotCount,
        landscape,
        PLACE_STONE_VM,
        PLACE_STONE,
        neighbourId,
      );
    }
    if (riverId === SEARCH_STONE && answerStone !== null) {
      return answerStone.searchPlacement(waiting, holding, slotCount, landscape);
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
      const childEdges = visible
        .filter(
          ({ node, tagged }) =>
            !tagged && (filteredDirectIds === null || filteredDirectIds.has(node.id)),
        )
        .map(({ node }) => containsEdge(frame.focus, node.id));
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
    // Flags beside the bank leave room for fewer than the frame's page of it.
    if (bankOffset === ownBank.first && ownBank.stones.length <= slotCount) {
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
    const childEdges = windowStones
      .filter(({ tagged }) => !tagged)
      .map(({ node }) => containsEdge(frame.focus, node.id));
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
    cameFrom,
    neighbours,
    holding,
    feature,
    answerStone,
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

  // On a wide map only an explicit page turn takes the preview away from the
  // focused row. The smaller map continues to show the whole page on the bank.
  const placed = useMemo(
    () => (browsing ? bankStones.filter((p) => p.place !== "right") : bankStones),
    [browsing, bankStones],
  );
  const pageStone = bankStones.find((p) => p.place === "right")?.stone;
  const pageChosen = pointed === null || (pointed === undefined && bankOffset > 0 && !selectedRow);
  const previewId = pageChosen ? pageStone?.node.id : (pointed ?? selectedRow);
  const previewHit =
    browsing && !sources
      ? (finder.results.hits.find((hit) => hit.node.id === previewId) ??
        (pageChosen ? undefined : finder.results.hits[0]))
      : undefined;
  const previewNode = previewHit?.node ?? (browsing && !sources ? pageStone?.node : undefined);
  const previewStone = previewNode && knownChildren.get(previewNode.id);
  // A file, or a collection outside the pages read so far, has no known position
  // among the collections. Next starts at the first one in that case.
  const previewIndex = useMemo(() => {
    if (!browsing || !previewNode) return undefined;
    if (filteredCollections)
      return filteredCollections.findIndex((s) => s.node.id === previewNode.id);
    for (const [index, stone] of bankCache) if (stone.node.id === previewNode.id) return index;
    return -1;
  }, [browsing, filteredCollections, bankCache, previewNode]);
  const pointRow = (target: EventTarget) => {
    if (!browsing || !(target instanceof Element)) return;
    const row = rowAt(target);
    const id = row?.dataset.row;
    if (id && row?.dataset.rowOf === frame.focus && id !== pointed) point(id);
  };
  const rowLayout = useMemo(
    () => [frame, finder.results.hits, currentScrollOffset, hits],
    [frame, finder.results.hits, currentScrollOffset, hits],
  );
  // Only rows referenced by a `links_to` edge or a pinned-place tie ever anchor an edge; skip DOM
  // row measurement entirely when no edge points at a row.
  const wantedRows = useMemo(() => {
    const ids = new Set<string>();
    for (const edge of effectiveEdges) {
      if (edge.relation === LINKS_TO) {
        ids.add(edge.from);
        ids.add(edge.to);
      }
    }
    if (place === null) {
      for (const tie of props.ties) {
        if (tie.row !== null) ids.add(tie.row);
      }
    }
    return ids;
  }, [effectiveEdges, place, props.ties]);
  const [rows, measure] = useRowBoxes(stage, rowLayout, wantedRows);
  const rightPlaced = placed.filter((p) => p.place === "right");
  const hasChildren = rightPlaced.length > 0;
  const currentRiverStone = placed.find((p) => p.place === "river")?.stone;
  const expanded =
    browsing ||
    found !== null ||
    place !== null ||
    props.list !== null ||
    // A feature that lives in an empty folder is said and used on it all the same.
    props.stripped ||
    finder.searching ||
    filterOpen ||
    (currentRiverStone !== undefined &&
      currentRiverStone.entries + currentRiverStone.collections + frame.overviews.length > 0);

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

  // A phone's bar unfolds over the map's foot: what the words typed there find stands over it.
  const barRoom = useBarRoom(
    stage,
    size.width <= 630 && found !== null && search.unfolded && search.question.how !== "cypher",
  );
  const bounds = useMemo(() => {
    if (writing) return writingBounds(writing, placed);
    const all = journeyBounds(placed, size.width, size.height, expanded, bottomReserve, room);
    const answer = barRoom === 0 ? undefined : all.get(SEARCH_STONE);
    if (answer !== undefined) all.set(SEARCH_STONE, aboveBar(answer, size.height, barRoom));
    return all;
  }, [placed, size, expanded, bottomReserve, barRoom, room, writing]);
  const riverBounds = bounds.get(riverId);
  const leftId =
    riverId === frame.focus ? frame.parent : cameFrom !== null ? CAME_FROM : frame.focus;
  const parentBox = leftId == null ? undefined : bounds.get(leftId);

  /** A feature's neighbours' boxes, in the order of its links. */
  const placeBoxes = useMemo(
    () =>
      place === null ? [] : place.face.links.flatMap((_, at) => bounds.get(neighbourId(at)) ?? []),
    [place, bounds],
  );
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
    const stage = { x: STAGE.width / size.width, y: STAGE.height / size.height };
    const inStage = ({ left, top, width, height }: Rect): Rect => ({
      left: left * stage.x,
      top: top * stage.y,
      width: width * stage.x,
      height: height * stage.y,
    });
    const river = bounds.get(riverId);
    // As `.journey-pill` in `.journey-edge-name` is sized (`river.css`, `relation.css`).
    const type = Math.max(9, Math.min(13, size.width * 0.007));
    const names: NameRoom | undefined =
      expanded && river !== undefined
        ? {
            taken: inStage(faceRect(river, !!writing, !!bottomReserve)),
            writing: !!writing,
            width: (name) => (name.length * type * 0.58 + type + 8) * stage.x,
            height: 26 * stage.y,
          }
        : undefined;
    return [
      ...drawnEdges(effectiveEdges, boxes, rows, names),
      ...(place !== null && feature !== null && river !== undefined
        ? feature.bankEdges(place.face.links, placeBoxes.map(inStage), inStage(river), PLACE_STONE)
        : []),
      // A feature's own stone says what it is connected to by itself.
      ...(place === null ? tieEdges(props.ties, flagBoxes, river, rows, size, riverId) : []),
    ];
  }, [
    effectiveEdges,
    bounds,
    writing,
    bottomReserve,
    placed,
    size,
    rows,
    expanded,
    place,
    placeBoxes,
    riverId,
    props.ties,
    flagBoxes,
    feature,
  ]);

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

  // Attach the non-passive wheel listener only while the right bank can actually scroll, so
  // WebKitGTK's async scrolling thread stays off the main thread everywhere else.
  const canWheelBank = maxScrollOffset > 0 && size.width > 630 && !writing;
  const wheelRef = useRef({ maxScrollOffset, width: size.width, scrollBankBy });
  wheelRef.current = { maxScrollOffset, width: size.width, scrollBankBy };
  useEffect(() => {
    void frame.focus;
    wheelAccum.current = 0;
  }, [frame.focus]);
  useEffect(() => {
    if (!canWheelBank) return;
    const el = stage.current;
    if (el === null) return;
    const onWheel = (event: globalThis.WheelEvent) => {
      const { maxScrollOffset: maxOff, width: w, scrollBankBy: scroll } = wheelRef.current;
      if (maxOff <= 0 || w <= 630 || el.hasAttribute("data-writing")) return;
      const target = event.target instanceof Element ? event.target : null;
      const overRight =
        target?.closest('[data-place="right"], .journey-bank-track, .journey-bank-pager') !== null;
      if (!overRight) {
        // Check expanded stone / inspector first so scrolling inside them skips forced layout.
        if (target?.closest(".journey-stone-expanded, .journey-water-inspector") !== null) return;
        const stageRect = el.getBoundingClientRect();
        if (event.clientX < stageRect.left + stageRect.width * 0.68) return;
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
  }, [canWheelBank]);

  const driveOf = (at: { domain: string; server?: string | null }) => driveNamed(atlas, at);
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

  const renderStone = ({ stone, place: at, slot }: PlacedStone) =>
    at === "river" && found !== null && answerStone !== null ? (
      <answerStone.SearchStone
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
        keep={props.pin}
        news={props.news}
        fresh={props.freshLinks}
      />
    ) : at === "river" && place !== null && feature !== null ? (
      <feature.PlaceStone
        key={place.id}
        place={place}
        bounds={bounds.get(stone.node.id) ?? { left: 0, top: 0, width: 0, height: 0 }}
        touch={touch}
        cutout={landscape.recordsCutout}
        onlyFresh={props.onlyFresh}
        onOnlyFresh={props.onOnlyFresh}
        kept={props.placeKept}
        onKept={props.onPlaceKept}
        pin={props.pin}
        returnedTo={props.returnedTo}
        onRow={props.onPlaceRow}
        onTarget={props.onTarget}
        driveOf={driveOf}
      />
    ) : at === "right" && place !== null ? null : at === "river" && expanded ? (
      <RiverStoneFace
        key={stone.node.id}
        atlas={atlas}
        stone={stone}
        overviews={frame.overviews}
        bounds={bounds.get(stone.node.id) ?? { left: 0, top: 0, width: 0, height: 0 }}
        measure={measure}
        cutout={landscape.recordsCutout}
        root={depth === 1}
        linksUnavailable={counts?.unavailable}
        links={links && ((hit) => links(hit, props.onLinks))}
        reading={browsing}
        previewRow={previewNode?.id}
        hasChildren={hasChildren}
        selectedRow={selectedRow}
        finder={finder}
        filterOpen={filterOpen}
        tops={tops}
        pin={props.pin}
        strip={props.strip}
        bare={props.bare}
        review={props.review}
        notebook={maybeNotebook(frame.path, atlas, stone.node.id, props.onPagePress)}
        returnedTo={props.returnedTo}
        reveal={props.reveal}
        onRevealed={props.onRevealed}
        onToggleFilter={onToggleFilter}
        onToggleDrive={onToggleDrive}
        agentResolver={agentResolver}
        windowsOpen={windowsOpen}
        onInspectStone={(s) => onActivate(s.node.id, "river")}
        onOpenRow={onOpenRow}
        onPickHit={onPickHit}
        touch={touch}
        onNewFile={onNewFile}
        onNewFolder={onNewFolder}
        ask={askFor?.(stone.node) ?? null}
        onStoneContextMenu={(event, s) => onStoneContextMenu(event, s, "river")}
        onRowContextMenu={(event, hit) =>
          onRowContextMenu(event, hit.node, hit.collection?.id ?? stone.node.id, hit)
        }
        onVariants={onVariants}
      />
    ) : (
      <Stone
        key={stone.node.id}
        stone={stone}
        place={at}
        x={slot.x}
        y={slot.y}
        scale={slot.scale}
        bounds={bounds.get(stone.node.id)}
        cutout={slot.cutout}
        floor={slot.floor}
        scrim={slot.scrim}
        root={depth === 1}
        selectedRow={selectedRow}
        {...(riverId === frame.focus
          ? {}
          : at === "parent"
            ? {
                eyebrow: "Back to",
                ...(stone.node.id === CAME_FROM ? { note: "" } : { here: true }),
              }
            : found === null
              ? {}
              : {
                  note: answerStone?.foundNote(
                    holding,
                    stone.node.id,
                    found.rest || found.cut !== null,
                  ),
                })}
        onActivate={(s, p) => {
          if (s.node.id === CAME_FROM) props.onCameFrom();
          else if (found === null || p !== "right") onActivate(s.node.id, p);
          // Where it was found: the answer is narrowed to it, and nobody travels.
          else {
            const { id, title } = s.node;
            props.onAsk({ ...found.question, under: { id, title } });
          }
        }}
        onSelectRow={onSelectRow}
        onOpenRow={onOpenRow}
        onStoneContextMenu={stone.node.id === CAME_FROM ? undefined : onStoneContextMenu}
        onRowContextMenu={onRowContextMenu}
        onAllEntries={onAllEntries}
        ask={stone.role === "current" ? (askFor?.(stone.node) ?? null) : null}
        onPreview={at === "right" ? () => preloadArt(LANDSCAPES[next].art) : undefined}
      />
    );
  return (
    <>
      <div
        ref={ambience.backdropRef}
        style={writing ? { left: `calc(50% + ${writing.shift}px)` } : undefined}
        className="journey-stage journey-backdrop"
        data-landscape={id}
        aria-hidden
      >
        <Landscape id={id} />
        <LightOverlay scene={id} light={ambience.light} still={!ambience.motion} />
        <Lanterns scene={id} hot={ambience.hot} lit={ambience.lit} />
        {ambience.motion && (
          <LaterWaterLayer scene={id} ripple={ambience.ripple} onRippleEnd={ambience.clearRipple} />
        )}
      </div>
      <div
        ref={stage}
        className="journey-stage journey-plane"
        data-landscape={id}
        data-writing={writing ? "" : undefined}
        data-inspecting={writing && bottomReserve ? "" : undefined}
        onFocusCapture={(event) => pointRow(event.target)}
        onPointerOver={(event) => {
          // WebKit can leave :has(:hover) lit after the pointer has gone.
          if (writing && event.target instanceof Element)
            event.currentTarget.toggleAttribute(
              "data-show-parent",
              !!event.target.closest('[data-place="parent"], [data-parent-edge]'),
            );
        }}
        onPointerLeave={(event) => event.currentTarget.removeAttribute("data-show-parent")}
        onPointerMove={(event) => {
          if (event.pointerType === "mouse") pointRow(event.target);
        }}
        data-sunk={props.sunk ? "" : undefined}
        data-filed={writing && filed ? "" : undefined}
        data-listing={props.list && ""}
        data-found={found === null && place === null ? undefined : ""}
        onTransitionEnd={measure}
      >
        {ambience.motion && riverBounds && <LaterRiverRipples bounds={riverBounds} />}
        {roomOnStone && writing.stones && !props.hideMultiRocks && feature && (
          <feature.RoomStones stones={writing.stones} cutout={landscape.recordsCutout} />
        )}
        <WritingStone
          replace={
            connected && writing && atlas && subjectNode && Connections
              ? (draw) => (
                  <Connections
                    key={subject.id}
                    atlas={atlas}
                    file={subjectNode}
                    revision={frame.revision}
                    cutout={landscape.recordsCutout}
                    layout={writing}
                    talking={talking}
                    position={props.livePosition ? props.livePosition(connected) : connected}
                    onPosition={props.onPosition}
                    onBack={props.onCameFrom}
                    onVisit={props.onVisit}
                    onMenu={(event) =>
                      onRowContextMenu(event, subjectNode, subject.holder ?? frame.focus)
                    }
                    onOpen={
                      subjectNode.source !== undefined || windowsOpen !== false
                        ? () => onOpenRow(subjectNode, subject.path, "inside")
                        : undefined
                    }
                    ask={askFor?.(subjectNode) ?? null}
                  >
                    {draw}
                  </Connections>
                )
              : undefined
          }
          face={placed.filter((p) => p.place === "river").map(renderStone)}
          upstream={placed.filter((p) => p.place === "parent").map(renderStone)}
          side={
            talking || (writing && filed) ? null : (
              <>
                {placed.filter((p) => p.place === "right" || p.place === "source").map(renderStone)}
                {writing && previewNode && (
                  <LaterWritingPreview
                    key={previewNode.id}
                    node={previewNode}
                    hit={previewHit}
                    links={previewHit && links?.(previewHit, props.onLinks, true)}
                    stone={previewStone}
                    bounds={writing.side}
                    canOpen={
                      previewNode.kind === "Collection" ||
                      previewNode.source !== undefined ||
                      windowsOpen !== false
                    }
                    ask={askFor?.(previewNode) ?? null}
                    onOpen={() => {
                      if (!previewHit) onActivate(previewNode.id, "right");
                      else if (previewNode.kind === "Collection") onPickHit(previewHit);
                      else onOpenRow(previewNode, previewHit.path);
                    }}
                    onMenu={(event) => {
                      if (previewNode.kind === "Collection") {
                        const card = previewStone ?? pageStone;
                        if (previewHit)
                          onStoneContextMenu(
                            event,
                            syntheticChildStone(previewHit, frame.focus, previewStone),
                            "right",
                          );
                        else if (card) onStoneContextMenu(event, card, "right");
                      } else
                        onRowContextMenu(
                          event,
                          previewNode,
                          previewHit?.collection?.id ?? frame.focus,
                          previewHit,
                        );
                    }}
                    onInspect={() => {
                      if (previewHit) props.onInspectHit(previewHit);
                    }}
                  />
                )}
                {place !== null && feature !== null && (
                  <feature.PlaceBank
                    links={place.face.links}
                    boxes={placeBoxes}
                    onTarget={props.onNeighbour}
                    driveOf={driveOf}
                  />
                )}
              </>
            )
          }
          ask={
            props.talk !== null && (
              <LaterTalk
                {...props.talk}
                covered={props.talk.covered || talkHidden}
                hidden={talkHidden}
                writing={writing}
                size={size}
                inspector={bottomReserve}
              />
            )
          }
          edges={
            <RiverEdges
              key={riverId}
              // Their ends stand where the conversation is, or under the open file.
              edges={talking || (writing && filed) ? NO_EDGES : edges}
              onName={props.onEdgeName}
              titleOf={props.edgeTitle}
            />
          }
          bank={
            <>
              {writing && (
                <button
                  type="button"
                  className="writing-light"
                  style={writing.house}
                  onClick={ambience.cycleLight}
                  aria-label={`Change light at the house, now ${LIGHT_LABEL[ambience.light]}`}
                  title="Change light (L)"
                >
                  <Sun size={15} aria-hidden />
                  {LIGHT_LABEL[ambience.light]}
                </button>
              )}
              <PlaceFlags
                flags={flags}
                boxes={flagBoxes}
                pins={
                  writing?.pins && props.pins
                    ? {
                        place: props.pins,
                        box: writing.pins,
                        here: place?.id === PINS_PLACE,
                        go: () => props.onNeighbour({ to: "place", id: PINS_PLACE }),
                      }
                    : undefined
                }
                motion={ambience.motion}
                onGo={props.onFlag}
                onReading={props.onFlagReading}
                onMenu={props.onFlagMenu}
              />
            </>
          }
        />
        {riverBounds && props.list?.(riverBounds)}
        {showBankTrack &&
          !talking &&
          bankMetrics !== null &&
          (() => {
            const jumpTrack = (track: Element, y: number) =>
              jumpBankTo(
                ((y - track.getBoundingClientRect().top - trackGrab.current) /
                  Math.max(1, bankMetrics.height - trackThumbHeight)) *
                  maxScrollOffset,
              );
            return (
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
                  jumpTrack(track, event.clientY);
                }}
                onPointerMove={(event) => {
                  if (event.currentTarget.hasPointerCapture?.(event.pointerId)) {
                    jumpTrack(event.currentTarget, event.clientY);
                  }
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
            );
          })()}
        {!connected &&
          !talking &&
          (!sources || !writing) &&
          effectiveBank !== undefined &&
          effectiveBank.total > 0 &&
          (effectiveBank.total > slotCount || effectiveBank.below_priority > 0) && (
            <div
              className="journey-bank-pager"
              style={
                writing
                  ? {
                      left: writing.side.left + writing.side.width / 2,
                      top: writing.side.top + writing.side.height + 6,
                    }
                  : bankMetrics !== null && size.width > 630
                    ? pagerPlace(bankMetrics, size, bottomReserve)
                    : undefined
              }
            >
              <Pager
                bank={effectiveBank}
                previewIndex={previewIndex}
                revealed={revealed}
                onTurn={(delta) => {
                  if (previewIndex !== undefined) {
                    point(null);
                    jumpBankTo(previewIndex + delta);
                    return;
                  }
                  // A page of what is drawn, when flags leave room for less than the frame's.
                  if (filteredCollections !== null || slotCount < rightSlots) {
                    scrollBankBy(delta * slotCount);
                  } else {
                    onTurnPage(delta);
                  }
                }}
                onReveal={onReveal}
              />
            </div>
          )}
        {riverId === frame.focus &&
          !writing &&
          filteredCollections !== null &&
          filteredCollections.length === 0 &&
          ownBank !== undefined &&
          ownBank.total > 0 && (
            <div className="journey-bank-empty" role="status">
              No matching collections
            </div>
          )}
        {size.width > 630 && (
          <LaterSpike
            scene={id}
            focus={frame.focus}
            width={size.width}
            height={size.height}
            parentBox={parentBox}
            bottomReserve={bottomReserve}
            ambient={ambience.ambient}
            motion={ambience.motion}
            dusk={ambience.light === "dusk"}
          />
        )}
      </div>
    </>
  );
}

/** The listed drive a feature names. */
const driveNamed = (
  atlas: Atlas | null,
  { domain, server }: { domain: string; server?: string | null },
): DomainVm | undefined =>
  atlas?.drives.find(
    (drive) => drive.domain === domain && (server == null || drive.server === server),
  );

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
  connections?: LinkPosition;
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

const logRiverFailure = logFailure("journey.river");
/**
 * The row `el` is on: the thing itself, in a list or a table, or the row or the first thing of the
 * cell whose button it is.
 */
const rowAt = (el: Element | null): HTMLElement | null =>
  el?.closest<HTMLElement>("[data-row]") ??
  el?.closest(".journey-face-row, td")?.querySelector<HTMLElement>("[data-row]") ??
  null;

/** Why a link leads nowhere now. */
const ASTRAY = {
  gone: "This is gone from the drive.",
  away: "The drive it is in is not on this device.",
  failed: "keeper could not find this just now.",
};
/** A row of a feature's stone, by its id. */
const placeRowOf = (id: string | null) => `[data-place-row="${CSS.escape(id ?? "")}"]`;

/** The name of the Options menu. */
const OPTIONS = "Map options";
const MENU = '[role="menu"]';
const QUESTION = '[role="alertdialog"]';
/** What keeper calls the module of a node that stands for something outside it (`source.open`, D-83). */
const SOURCE = "source";
/** A letter of the map's that is no key of the places'. */
type MapLetter = { type: "inspector" | "light" | "motion" };
const LETTERS: readonly string[] = ["inspector", "light", "motion"];
const isLetter = (action: { type: string }): action is MapLetter => LETTERS.includes(action.type);
type AddedOutcome = Extract<JourneyActionOutcome, { kind: "added" }>;
/** The inspector, as focus moves in and out of it. */
const INSPECTOR = ".journey-water-inspector";
const INSPECTOR_FOLD = `${INSPECTOR} [data-fold]`;

/** Where a stone sits, read back from its `data-place`. */
const PLACES: readonly StonePlace[] = ["river", "parent", "right", "source"];
const placeOf = (el: HTMLElement): StonePlace => {
  const place = el.closest<HTMLElement>("[data-place]")?.dataset.place;
  return PLACES.find((p) => p === place) ?? "right";
};

/**
 * How many opened links (`openedLinkStore.count`) the River view has followed: each is followed
 * once, whether it arrived while the view was mounted or opened the view (D1.3's hand-off).
 */
let followedLinks = 0;
let followedAgentShow = 0;

/** Test-only: forget which opened links and agent shows were followed. */
export function resetFollowedLinksForTest(): void {
  followedLinks = 0;
  followedAgentShow = 0;
}

/** Where the app window's map was when another view of keeper took its place, to go on from there. */
const keptWalk: { current: KeptWalk | null } = { current: null };

/** Test-only: forget any pending Ask-from-Inspector return token. */
export function resetInspectorReturnTokenForTest(): void {
  ASK_HANDOFF.get()?.resetAskHandoffForTest();
}

const NO_SEARCHES: readonly SavedSearch[] = [];
const NEVER = () => () => {};
const LIGHTS: readonly Light[] = ["soft-shade", "original", "dusk"];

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
  /** A view of keeper's that the shell lays over the map (D-123); the same object while nothing of it changed. */
  room?: RoomOnRiver | null;
  /** The shell's room ground bridge, present whenever the map stands inside `Ground` (even when `room === null`). */
  rooms?: RoomGround | null;
}

export default function RiverView({
  pairing,
  focus,
  detached = false,
  onFocusTitle,
  shell,
  room = null,
  rooms = null,
}: RiverViewProps) {
  // The first frame's focus: the window's, else a journey link opened in keeper's window before the
  // view mounted (it switched to this view), once.
  const [initial] = useState(() => {
    const { latest, count } = openedLinkStore.getState();
    const opened = !detached && count > followedLinks ? journeyFocusOf(latest) : null;
    return { focus: focus ?? opened ?? undefined, opened: focus ? null : opened, count };
  });
  const river = useRiver(initial.focus, shell?.queries, shell?.touch);
  const { frame, shown, status, atlas, error } = river;
  const client = coreClient();
  const [selection, setSelection] = useState<Selection | null>(null);
  const selectionRef = useRef(selection);
  selectionRef.current = selection;
  // Live Connections position held outside React state so scrolling a long connections list does
  // not re-render RiverView on every scroll pixel while staying synchronous for walk history
  // capture, Back/Forward, Files, remounts, unmount, and agentShow snapshots.
  const connectionsScroll = useRef<{
    owner: LinkPosition;
    position: LinkPosition;
  } | null>(null);
  useLayoutEffect(() => {
    if (
      connectionsScroll.current !== null &&
      connectionsScroll.current.owner !== selection?.connections
    ) {
      connectionsScroll.current = null;
    }
  }, [selection?.connections]);
  const liveConnections = useCallback((base: LinkPosition): LinkPosition => {
    const saved = connectionsScroll.current;
    return saved !== null && saved.owner === base ? saved.position : base;
  }, []);
  const liveSelection = useCallback((): Selection | null => {
    const cur = selectionRef.current;
    const saved = connectionsScroll.current;
    if (cur?.connections !== undefined && saved !== null && saved.owner === cur.connections) {
      return {
        ...cur,
        connections: saved.position,
      };
    }
    return cur;
  }, []);
  const [inspectorOpen, setInspectorOpen] = useState(false);
  const [inspectorFull, setInspectorFull] = useState(false);
  /** Which drive's part of a merged stone the inspector shows, by `driveKey`. */
  const [inspectIn, setInspectIn] = useState<string | null>(null);
  const [mapFilterOpen, setMapFilterOpen] = useState(false);
  const cancelPendingAskRef = useRef<(() => void) | null>(null);
  const mountedRef = useRef(true);
  useEffect(() => {
    mountedRef.current = true;
    return () => {
      mountedRef.current = false;
      cancelPendingAskRef.current?.();
      cancelPendingAskRef.current = null;
      ASK_HANDOFF.get()?.clearFileApproval();
    };
  }, []);
  const leavingRoomForMap = useRef(0);
  const rawFile = useOpenFile(detached);
  const file = useBehindRoom(rawFile, room, leavingRoomForMap);
  const openLeaf = file.leaf;
  const OpenFile = usePressed(OPEN_FILE, openLeaf !== null, {
    close: () => file.open(null),
    refuse: (sentence) => setRefusal(sentence),
  });
  /** What its module opens itself (D-77), from a row of a feature's stone. */
  const [opened, setOpened] = useState<Opened | null>(null);
  const opener = useMemo(() => openerOf(shell, opened), [shell, opened]);
  const NodeOpen = usePressed(opener, opened !== null, {
    close: () => setOpened(null),
    refuse: (sentence) => setRefusal(sentence),
    until: "press",
  });
  /** The list of all places (E04-REQ-01), over whatever stands in the river. */
  const [listing, setListing] = useState(false);
  const listPart = useMemo(() => placesListOf(shell), [shell]);
  const PlacesList = usePressed(listPart, listing, {
    close: () => setListing(false),
    // A view in full screen covers what the map says.
    refuse: (sentence) => sentence && (shell?.say ?? setRefusal)(sentence),
    until: "press",
  });
  // From the press on, also while the list is still on its way.
  const coverRiver = shell?.coverRiver;
  useLayoutEffect(
    () => (listing ? coverRiver?.(viewRef.current) : undefined),
    [listing, coverRiver],
  );
  /** Closes it and gives the focus back, once it stands. */
  const leaveList = useRef(() => setListing(false));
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
  const dialog =
    actionDialog?.kind === "leave-out"
      ? LEAVE_OUT
      : actionDialog?.kind === "rules"
        ? RULES_DIALOG
        : actionDialog?.kind === "export"
          ? BUNDLE_DIALOG
          : actionDialog?.kind === "promote"
            ? PROMOTE_DIALOG
            : actionDialog?.kind === "chat"
              ? CONVERSATION_CHAT_DIALOG
              : ACTION_DIALOG;
  const ActionDialog = usePressed(dialog, actionDialog !== null, {
    close: () => setActionDialog(null),
    refuse: (sentence) => setRefusal(sentence),
    until: "press",
  });
  /**
   * What was asked of topics, and then what became of it, which is said above the map; what became of a web
   * page is said there too.
   */
  /** Whether anything is changed from here (`lib/viewers/may-change.ts`): a phone's map is only read (D-116). */
  const mayChange = shell?.changes !== false;
  const [topics, setTopics] = useState<TopicState | null>(null);
  const TopicDialog = usePressed(TOPIC_DIALOG, topics !== null, {
    close: () => setTopics(null),
    refuse: (sentence) => setRefusal(sentence),
    until: "press",
  });
  const mapModal =
    (opened !== null && NodeOpen !== null) ||
    (actionDialog !== null && ActionDialog !== null) ||
    (topics !== null && topics.act !== "done" && TopicDialog !== null);
  const [contextMenu, setContextMenu] = useState<MapMenuState | null>(null);
  const RiverMenu = usePressed(RIVER_MENU, contextMenu !== null, {
    close: () => setContextMenu(null),
    refuse: (sentence) => setRefusal(sentence),
    until: "press",
  });
  // One left open would be hidden with the map, and open again with it.
  const [roomView, roomCovers] = [room?.view, room?.covered];
  // biome-ignore lint/correctness/useExhaustiveDependencies: as a view comes to stand, and as it covers the map.
  useEffect(() => {
    if (roomView !== undefined) setContextMenu(null);
  }, [roomView, roomCovers]);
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
  /**
   * What an opened link leads to, until its frame lands: a note is selected there. `failures` is what
   * the map had counted when it was asked for: once it counts another, the link could not be read.
   */
  const openedNode = useRef<(RiverFocus & { failures: number }) | null>(
    initial.opened && { ...initial.opened, failures: 0 },
  );
  /** The press under way folded the bar: its click does nothing more. */
  const foldedByPress = useRef(false);
  /** The stone travelled to is to be filtered: its field takes focus instead. */
  const filterThere = useRef<(() => void) | null>(null);

  const path = frame?.path ?? [];
  const depth = Math.max(path.length, 1);
  const current =
    frame === null ? null : (frame.stones.find((stone) => stone.node.id === frame.focus) ?? null);
  const finder = useFinder(atlas, current, shown.hidden, river.tick);
  // A preview may be beyond the current graph.river page. Keep the same drop and
  // paste destinations as each folder had on the old bank, including filtered hits.
  const dropStones = useMemo(() => {
    if (!frame) return [];
    const stones = new Map(frame.stones.map((stone) => [stone.node.id, stone]));
    for (const stone of river.bankCache.values()) stones.set(stone.node.id, stone);
    for (const hit of finder.results.hits) {
      if (hit.node.kind === "Collection" && !stones.has(hit.node.id))
        stones.set(hit.node.id, syntheticChildStone(hit, frame.focus, undefined));
    }
    return [...stones.values()];
  }, [frame, river.bankCache, finder.results.hits]);
  /** The drives this frame was read from: another when one has come to this device. */
  const readFrom = Object.keys(frame?.revisions ?? {})
    .sort()
    .join("\n");
  const stoneCame = SEARCH_ANSWER.get() !== null;
  const search = useSearch(atlas, shown.hidden, river.tick, readFrom, stoneCame);
  // A view that comes while the search is unfolded, as by a press on a notice, would come to stand hidden under it.
  const { fold } = search;
  useEffect(() => {
    if (roomView !== undefined) fold();
  }, [roomView, fold]);
  const answerStone = usePressed(SEARCH_ANSWER, search.waiting, {
    refuse: (sentence) => {
      setRefusal(sentence);
      // What they wrote stays in the bar: Enter asks it again.
      if (sentence !== null) search.stop();
    },
  });
  /** An open file covers the map, but for what is asked for over it: the search, the list of places. */
  const filesOver = file.covers && !search.unfolded && !listing;
  const modalOpen = room?.covered === true || (filesOver && OpenFile !== null) || mapModal;
  // Light, water, lanterns and the calico (journey E02 S5). Motion off — reduced motion at start,
  // or the person's toggle — is K0 → K2 at once too (EXPERIENCE.md › Keyframes): the CSS reads
  // `data-motion`.
  const shellCovered = shell?.useCovered?.() === true;
  const covered = shellCovered || room?.covered === true;
  const ambience = useAmbience(
    frame === null ? null : landscapeFor(depth),
    frame?.focus ?? null,
    search.unfolded || contextMenu !== null || modalOpen || covered,
  );
  // A mistake in a query is said in the panel while that is open, and stands on no stone.
  const answered =
    search.answer === null || (search.answer.problem !== null && search.unfolded)
      ? null
      : search.answer;
  const port = shell?.places;
  const kept = useSyncExternalStore(
    port?.doc.subscribe ?? NEVER,
    () => port?.doc.get()?.searches ?? NO_SEARCHES,
  );
  const answers = useKeptSearches({
    atlas,
    hidden: shown.hidden,
    searches: kept,
    tick: river.tick,
    active: frame !== null && !covered,
  });
  /** The kept search whose answer stands. */
  const keptHere = answered === null ? null : keptOf(kept, askedFor(answered));
  const wantsFresh = useRef(false);
  const fresh = useFreshHits(
    answered,
    keptHere,
    answers,
    search.loadMore,
    wantsFresh,
    answerStone?.narrowFresh,
  );
  /** What the search stone shows: all of the answer, or what is new in it. */
  const found = fresh.shown;
  const cypher = search.question.how === "cypher";
  /** The result picked on the search stone: the map's own selection waits for the search to end. */
  const [pickedId, setPickedId] = useState<string | null>(null);
  const picked =
    pickedId === null ? null : (found?.hits.find((hit) => hit.id === pickedId) ?? null);
  /** A row to bring into view on the current stone, once it is listed. */
  const [reveal, setReveal] = useState<string | null>(null);
  const onRevealed = useCallback(() => setReveal(null), []);
  const [revealFound, setRevealFound] = useState<string | null>(null);
  const onRevealedFound = useCallback(() => setRevealFound(null), []);
  // Whoever opens the bar has gone on: an answer whose table comes only now does not call them back.
  const barOpen = search.unfolded;
  useEffect(() => {
    if (barOpen && revealFound !== null) setRevealFound(null);
  }, [barOpen, revealFound]);
  const [refusal, setRefusal] = useState<string | null>(null);
  /** Where the current stone's lists were scrolled to: longer than it stands in the river. */
  const tops = useRef<KeptTops>(NO_TOPS);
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
    // The stone it is on is out of reach under a view.
    if (room !== null) return room.door.leave(filterHere);
    filterHere();
  };
  const filterHere = () => {
    closeFolderTexts();
    search.end();
    setMapFilterOpen(true);
    focusAfter.current = FILTER_FIELD;
  };

  const icons = useDriveIcons(client, atlas, frame !== null, river.tick, shell?.pictures);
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
  const inspector = useRef<Inspector | null>(null);
  const incomingShown = river.asked.selected !== null && river.asked.selected === inspected;

  const focusStone = useCallback((id: string | undefined) => {
    if (id === undefined) return;
    mapRef.current?.querySelector<HTMLElement>(`[data-stone-button="${CSS.escape(id)}"]`)?.focus();
  }, []);

  /** The focus goes to what stands in the river: the map's own stone, or a feature's. */
  const focusHome = () =>
    mapRef.current?.querySelector<HTMLElement>(RIVER_HOME)?.focus({ preventScroll: true });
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

  /** Whoever goes on while a drive is still searched is not brought to the row it may hold. */
  const wentOn = () => {
    if (found !== null && found.slow.length > 0) setRevealFound(null);
  };

  // A big folder is read for seconds: what was pressed says at once that it heard (`river.css`).
  const { going } = river;
  const hears = (of: string) => {
    const id = CSS.escape(of);
    const all = mapRef.current?.querySelectorAll(`[data-row="${id}"], [data-stone-button="${id}"]`);
    return heard(...[...(all ?? [])].map(wholeOf));
  };
  // biome-ignore lint/correctness/useExhaustiveDependencies: `hears` reads the map as it stands then.
  useEffect(() => {
    if (going !== null && going !== frame?.focus) return hears(going);
  }, [going, frame]);
  // The landscape of the wait stays under the map's own until that one has come in.
  const [arrived, setArrived] = useState(frame !== null);
  const drawn = frame !== null;
  useEffect(() => {
    if (!drawn) return;
    const timer = setTimeout(() => setArrived(true), ARRIVES_MS);
    return () => clearTimeout(timer);
  }, [drawn]);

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
      if (inspector.current?.editing) inspector.current.cancel();
      setInspectorFull(false);
      // The focus that is in it, or was to be once it had come.
      if (
        frame !== null &&
        (focusAfter.current === INSPECTOR_FOLD ||
          viewRef.current?.querySelector(INSPECTOR)?.contains(document.activeElement))
      ) {
        if (picked !== null && answerStone !== null) {
          const nextFocus = answerStone.searchInspectorCloseTarget(
            mapRef.current,
            picked.id,
            cells.current.at,
            setRevealFound,
          );
          if (nextFocus !== null) focusAfter.current = nextFocus;
        } else {
          const home = standing ? FOUND_STONE : onPlace === null ? null : RIVER_HOME;
          focusAfter.current = home ?? stoneButton(frame.focus);
        }
      }
    } else if (!inspectorOpen && !mapRef.current?.contains(document.activeElement)) {
      // Asked for from a menu that is gone now.
      focusAfter.current = INSPECTOR_FOLD;
    }
    setInspectorOpen(open);
  };

  /** Focus the first result, or the search stone when it lists none; whether one stands. */
  const top = found?.hits[0]?.id ?? null;
  const focusFound = (): boolean =>
    answerStone?.focusFoundOn(mapRef.current, top, setRevealFound) ?? false;

  /** They went from the bar to the answer, which has the focus once the view has gone. */
  const toFound = useRef(false);
  /** Out of the bar: down into the answer, or one step of Escape (EXPERIENCE.md › Escape). */
  const leaveBar = (to: "answer" | "bar") => {
    // Nothing to go down to: the cursor stays where it is.
    if (to === "answer" && found === null) return;
    // The stones are out of reach under a view, and what was asked leads off it by itself, once the bar is folded.
    if (room !== null) {
      if (to === "answer") {
        search.fold();
        toFound.current = anew;
        if (!anew) room.door.leave(() => void focusFound());
        return;
      }
      // Back to what had the keyboard as the bar was unfolded, which may stand beside the view, as the side menu does. What is in the
      // view is not in reach yet, and the view gives it back itself.
      // What they asked over it was a look, and ends with the fold: folded alone it would lead off the view.
      if (searchRef.current?.back(anew ? search.end : undefined) !== true) room.door.focus();
      return;
    }
    if (to === "answer") {
      search.fold();
      focusFound();
    } else if (search.unfolded) {
      if (!searchRef.current?.back() && !focusFound()) focusHome();
    } else if (search.answer !== null || search.waiting) {
      search.end();
      focusAfter.current = RIVER_HOME;
    } else focusHome();
  };

  // What had focus went when a stone took another's place, or another answer its list: what stands in
  // the river takes it. Focus a person let go of, by pressing the water, is not brought back, and a
  // row that was scrolled away is not either.
  const held = useRef<Element | null>(null);
  /** What had it when a menu took it: a menu that only copied something gives it back. */
  const beforeMenu = useRef<Element | null>(null);
  /** True only during River's synchronous `lost()` focus restoration from a closing menu. */
  const menuRestoringRef = useRef(false);
  const menuRestoreTarget = (): HTMLElement | null =>
    beforeMenu.current instanceof HTMLElement && beforeMenu.current.isConnected
      ? beforeMenu.current
      : (answerStone?.foundTarget(mapRef.current, top)?.target ??
        mapRef.current?.querySelector<HTMLElement>(RIVER_HOME) ??
        null);
  const lost = () => {
    const gone = held.current;
    if (gone === null || gone.isConnected || focusAfter.current !== null) return;
    held.current = null;
    const active = document.activeElement;
    if (active !== null && active !== document.body) return;
    const fromMenu = gone.closest(MENU) !== null;
    const back = fromMenu ? beforeMenu.current : null;
    const giveBack = () => {
      if (back instanceof HTMLElement && back.isConnected) back.focus({ preventScroll: true });
      else if (!focusFound()) focusHome();
    };
    // The question about an unsaved file went with its answer: nobody moved on.
    if (gone.closest(QUESTION) !== null) return giveFocusBack(giveBack);
    menuRestoringRef.current = fromMenu;
    try {
      giveBack();
    } finally {
      menuRestoringRef.current = false;
    }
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
    answerStone?.focusAfterSearchTick(
      mapRef.current,
      focused,
      found,
      was,
      order,
      search.order,
      focusFound,
      () => searchRef.current?.focus(),
      setRevealFound,
    );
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

  // ── Places: what stands beside the map's own stones, and the way back (epic-journey-places) ──

  /** Waiting for a row to show itself, before the focus goes to the stone instead. */
  const revealing = useRef<ReturnType<typeof setTimeout>>(undefined);
  useEffect(() => () => clearTimeout(revealing.current), []);
  /** The map asked for the answer on its way, and has counted the going. */
  const askedHere = useRef(false);
  /** The places, for what is asked of them before they are made below. */
  const placesNow = useRef<ReadonlyMap<string, PlaceVm>>(new Map());
  const placeKept = useRef<KeptPlace | null>(null);
  const keepPlace = useCallback((kept: KeptPlace) => {
    placeKept.current = kept;
  }, []);

  /** The question of the answer that stands, and whether the open file stands before it. */
  const answering = found === null ? null : askedFor(found);
  const filed = file.shown(answering);
  const openShown = useRef(openLeaf);
  openShown.current = filed ? openLeaf : null;
  /** From an answer to the stone under it nothing is left, not even a file that is open there. */
  const endsAnswer = (to: string | GraphRiverNodeVm) =>
    standing && (typeof to === "string" ? to : to.id) === frame?.focus;

  const standingRef = useRef(standing);
  standingRef.current = standing;
  const roomRef = useRef(room);
  roomRef.current = room;
  const anew = useRoomGivesWay(
    room,
    // Also while the list is still on its way: a view that came back between would take the keyboard.
    search.unfolded || listing,
    search.asking ?? answering,
    search.presses,
    () => {
      askedHere.current = !standingRef.current;
      if (toFound.current) focusFound();
      toFound.current = false;
    },
    () => leaveBar("bar"),
  );
  /** What they ask from a view stands on the stone while they write: to the map that view is gone, and there again once they go back to it. */
  const roomHere = anew && search.unfolded ? null : room;
  const [fileWay, setFileWay] = useState(0);
  useEffect(() => {
    if (room === null) setFileWay(0);
  }, [room]);
  const walked = useWalk(
    {
      ...walkFile(rawFile, filed),
      frame,
      river,
      finder,
      filterOpen: mapFilterOpen,
      setFilterOpen: setMapFilterOpen,
      tops,
      placeKept,
      row: selection,
      liveRow: liveSelection,
      setRow: (row) => {
        connectionsScroll.current = null;
        setSelection(row === null ? null : { node: null, ...row });
      },
      answer:
        found === null
          ? null
          : {
              question: askedFor(found),
              title: answerTitle(found),
              saved: keptHere?.id ?? null,
              picked: pickedId,
            },
      searching,
      asking: () =>
        found === null && askedHere.current && search.waiting
          ? {
              question: search.question,
              title: search.question.sentence ?? `“${search.question.text}”`,
              saved: null,
              picked: null,
            }
          : null,
      ask: (question) => {
        askedHere.current = !standing;
        search.ask(question);
      },
      endSearch: search.end,
      reveal: (at, id) => {
        if (at === "map") setReveal(id);
        else if (at === "answer") {
          setPickedId(id);
          setRevealFound(id);
          return;
        } else focusAfter.current = `[data-place-row="${CSS.escape(id)}"]`;
        // A row that is gone, or that never was one, leaves the focus to the stone.
        const wanted = focusAfter.current;
        clearTimeout(revealing.current);
        revealing.current = setTimeout(() => {
          setReveal((now) => (now === id ? null : now));
          if (wanted !== null && focusAfter.current === wanted) focusAfter.current = null;
          const { activeElement } = document;
          if (activeElement !== null && activeElement !== document.body) return;
          viewRef.current?.querySelector<HTMLElement>(RIVER_HOME)?.focus({ preventScroll: true });
        }, REVEAL_MS);
      },
      scroll: () => {
        // Once the list stands: it is another one, or the same one that was scrolled meanwhile.
        requestAnimationFrame(() => {
          // A feature's stone keeps its own (`placeKept`).
          const list = mapRef.current?.querySelector<HTMLElement>(
            '[data-place="river"]:not([data-place-stone]) .journey-face-scroller',
          );
          const { entries, matches } = tops.current;
          const kept = list?.closest('[data-filtering="true"]') ? matches : entries;
          if (list != null) list.scrollTop = kept.top;
        });
      },
      focusRiver: (at) => {
        focusAfter.current = at === "answer" ? FOUND_STONE : RIVER_HOME;
      },
      say: setRefusal,
      placeTitle: (id) => placesNow.current.get(id)?.title ?? "a place",
      placeIsHere: (id) => placesNow.current.has(id),
      drives: atlas?.drives.map(driveKey).join() ?? "",
      room: room === null || room.apart ? null : { view: room.view, title: room.title },
      leavingRoomForMap,
      requested: askedOfRiver,
      isRoomHere: (view) => rooms?.isHere(view) ?? room?.door.open !== undefined,
      leaveRoom: (commit, stays) => {
        if (rooms !== null) rooms.mayLeave(commit, stays);
        else if (room !== null) room.door.leave(commit, stays);
        else commit();
      },
      makeRoomWay: (unfolded) => {
        setFileWay((n) => (unfolded ? n + 1 : Math.max(0, n - 1)));
        room?.door.makeWay(unfolded);
      },
      showRoom: (target) => {
        if (rooms !== null) rooms.show(target ?? RIVER_VIEW);
        else if (target !== null) room?.door.open?.(target);
      },
      roomPlace: (view) => rooms?.placeOf(view),
    },
    detached ? null : { at: keptWalk, client, resume: initial.focus === undefined },
  );
  const walk = walkBehind(walked, room, listing && leaveList);
  const walkedRef = useRef(walked);
  walkedRef.current = walked;
  useEffect(() => {
    if (rooms === null) return;
    rooms.connect({
      back: () => {
        if (walkedRef.current.back === null) return false;
        walkedRef.current.goBack();
        return true;
      },
      forward: () => walkedRef.current.goForward(),
      search: () => searchRef.current?.open(),
      list: () => setListing(true),
      readTops: () => ({ entries: tops.current.entries.top, matches: tops.current.matches.top }),
    });
    return () => rooms.connect(null);
  }, [rooms]);
  const mapFocus = frame?.focus ?? null;
  const mapStandId = walk.standing?.id ?? null;
  const mapOnlyFresh = walk.standing?.onlyFresh ?? false;
  const mapSavedId = found === null ? null : (keptHere?.id ?? null);
  const mapHasAnswer = found !== null;
  const openFileDomain = openLeaf?.place.drive.domain ?? null;
  const openFileNode = (openLeaf && knownLeaf(openLeaf)?.node.id) ?? null;
  const bankOffset = river.bankOffset;
  useEffect(() => {
    rooms?.reportMapPlace?.({
      focus: mapFocus,
      stand: mapHasAnswer
        ? { at: "answer", savedId: mapSavedId }
        : mapStandId !== null
          ? { at: "place", id: mapStandId, ...(mapOnlyFresh ? { onlyFresh: true } : {}) }
          : { at: "map" },
      openFile:
        openFileDomain !== null && openFileNode !== null
          ? { domain: openFileDomain, node: openFileNode }
          : null,
      tops: { entries: tops.current.entries.top, matches: tops.current.matches.top },
      bankOffset,
    });
  }, [
    rooms,
    mapFocus,
    mapHasAnswer,
    mapSavedId,
    mapStandId,
    mapOnlyFresh,
    openFileDomain,
    openFileNode,
    bankOffset,
  ]);

  const focusedId = frame?.focus ?? null;
  const onPlace = walk.standing?.id ?? null;
  const selectedLink = selection?.node?.link ?? null;
  const selectedId = selection?.id ?? null;
  const here = useMemo<Here>(
    () => ({
      place: onPlace,
      search: keptHere?.id ?? null,
      // What stands in the river, and the row picked on it.
      links: [
        ...(atlas === null || focusedId === null || onPlace !== null || standing
          ? []
          : linksOf(atlas, focusedId)),
        ...(selectedLink === null || standing || onPlace !== null ? [] : [selectedLink]),
        // A folder of several drives is one row, with a link in each.
        ...(selectedLink === null ||
        selectedId === null ||
        atlas === null ||
        standing ||
        onPlace !== null
          ? []
          : linksOf(atlas, selectedId)),
      ],
    }),
    [atlas, focusedId, onPlace, keptHere?.id, selectedLink, selectedId, standing],
  );

  const pinningNow = useRef<PinActs | null>(null);
  const { light, setLight, motion, toggleMotion } = ambience;
  const { recent } = search;
  const askNow = useRef<(question: SearchQuestion) => void>(() => {});
  const forgetSearch = useMemo(() => {
    let ask: ((id: string) => unknown) | null = null;
    return (id: string) => {
      ask ??=
        FEATURE_STONE.get()?.askingFirst(
          (searchId) => {
            const { pins = [], more = [] } = port?.doc.get() ?? {};
            return [...pins, ...more].some((pin) => pin?.kind === "search" && pin.id === searchId);
          },
          async (searchId) => {
            await port?.change({ kind: "forgetSearch", id: searchId });
            return null;
          },
        ) ?? null;
      return ask?.(id);
    };
  }, [port]);
  // Nobody asked for it, so its failure is the log's.
  const waysBack = usePressed(WAYS_BACK, frame !== null, { refuse: NEVER });
  /** The stone of the kept history, once it is here and where one is kept. */
  const [history, setHistory] = useState<readonly PlaceVm[]>([]);
  /** Writes down a file that is opened. */
  const fileOpened = useRef<((node: GraphRiverNodeVm) => void) | null>(null);
  const own = useCallback(
    (feeds: readonly PlaceVm[], doc: PlacesDoc, pinned: PlaceFace | null): readonly PlaceVm[] => {
      // The pins stand on their stone once it came; what stands on the other two came with it.
      const stone = pinned === null ? null : FEATURE_STONE.get();
      const asked = {
        searches: doc.searches,
        answers,
        commands: doc.commands,
        recent,
        keep: async (question: SearchQuestion) => {
          const made = stone?.newSearch(question);
          if (made !== undefined) await port?.change({ kind: "keepSearch", search: made });
          return null;
        },
        forget: forgetSearch,
        open: (question: SearchQuestion) => askNow.current(question),
      };
      const searches =
        port === undefined
          ? []
          : [searchesPlace(asked, stone?.searchesFace(asked) ?? null), ...history];
      const pins = port === undefined ? null : pinsPlace(doc, pinned);
      // A window of one node has no feature's flag (JP/AD-3): the light and Motion are in Options.
      const feed = feeds.find(({ id }) => id === "settings");
      const map = { light, lights: LIGHTS, setLight, motion, toggleMotion, pins };
      const settings =
        feed && (stone ? stone.withSettings(feed, map) : withMapSettings(feed, map, null));
      return [
        ...feeds.filter(({ id }) => id !== "settings"),
        ...(settings === undefined ? [] : [settings]),
        ...(pins === null ? [] : [pins]),
        ...searches,
      ];
    },
    [port, light, setLight, motion, toggleMotion, answers, recent, forgetSearch, history],
  );
  const searchReading = useCallback(
    ({ id }: SavedSearch) => keptReading(answers[id] ?? UNREAD),
    [answers],
  );
  const places = usePlaces({
    port,
    client,
    atlas,
    tick: river.tick,
    hidden: shown.hidden,
    here,
    own,
    searchReading,
    pinActs: pinningNow,
  });
  placesNow.current = places.byId;
  const pinning = usePinning(places, setRefusal);
  const { cancel: cancelPinning } = pinning;
  // What the other windows show is marked wherever it is on this map.
  const windows = places.byId.get("windows")?.ties;
  const look = useMemo<DriveLook>(
    () => ({
      atlas,
      hidden: shown.hidden,
      icons,
      elsewhere: new Set(windows?.map(({ link }) => link)),
      pages: shell?.keeperbook,
    }),
    [atlas, shown.hidden, icons, windows, shell?.keeperbook],
  );
  /** The feature whose own stone stands in the river. */
  const placeHere = onPlace === null ? null : (places.byId.get(onPlace) ?? null);
  // A feature that is not here any more leaves its stone to the map.
  const met = useRef<string | null>(null);
  if (onPlace === null) met.current = null;
  else if (placeHere !== null) met.current = onPlace;
  const placeGone = onPlace !== null && placeHere === null && met.current === onPlace;
  const { toMap } = walk;
  useEffect(() => {
    if (placeGone) toMap(focusedId);
  }, [placeGone, toMap, focusedId]);

  const flagIds = places.flags
    .map((_, slot) => places.doc?.pins[slot] ?? null)
    .flatMap((pin) => (pin?.kind === "place" ? [pin.id] : []));
  // A stone also says how the features it lists or is joined to are: Pins lists those that are pinned.
  const saidThere = [...(placeHere?.face.rows ?? []), ...(placeHere?.face.links ?? [])].flatMap(
    ({ target }) => (target?.to === "place" ? [target.id] : []),
  );
  // So does a strip, of the ones that are part of its own.
  const partsThere = places.inFolder?.face.rows.flatMap(({ part }) => part ?? []) ?? [];
  // Under full screen nobody sees any of them.
  const showing = (
    room?.covered
      ? []
      : [...new Set([...flagIds, onPlace, places.inFolder?.id, ...saidThere, ...partsThere])]
  )
    .filter((id) => id != null)
    .join();
  const { showing: sayShowing } = port ?? {};
  useEffect(() => {
    sayShowing?.(showing === "" ? [] : showing.split(","));
    return () => sayShowing?.([]);
  }, [sayShowing, showing]);

  // What a kept search held is known once the person looked at it and went on.
  const answersNow = useRef(answers);
  answersNow.current = answers;
  const keptId = keptHere?.id ?? null;
  /** What stands on the stone, as its own reading: newer than the last check of it may be. */
  const onStone = useRef<KeptAnswer | null>(null);
  if (keptId !== null && answered !== null && atlas !== null && answerStone !== null) {
    onStone.current = answerStone.readOnStone(atlas, answered, shown.hidden);
  }
  // One just kept, for the first time or again, was looked at a moment ago: all of it is known, as
  // soon as all of it was read. These are the ones being told so.
  const firstKnown = useRef(new Set<string>());
  useEffect(() => {
    for (const search of kept) {
      const answer = answers[search.id];
      if (search.known !== null || answer?.status !== "ready") continue;
      if (firstKnown.current.has(search.id)) continue;
      firstKnown.current.add(search.id);
      const known = lookedAt(search, answer);
      if (known !== null) {
        port
          ?.change({ kind: "keepSearch", search: known })
          .catch(logRiverFailure)
          .finally(() => firstKnown.current.delete(search.id));
      }
    }
  }, [kept, answers, port]);
  useEffect(() => {
    if (keptId === null) return;
    return () => {
      const search = port?.doc.get()?.searches.find(({ id }) => id === keptId);
      const checked = answersNow.current[keptId] ?? UNREAD;
      const stood = onStone.current;
      onStone.current = null;
      // Everywhere was on the stone, not what the search finds: nothing of that was looked at.
      if (stood?.status === "gone") return;
      // The stone may hold newer ones than the last check, and the check more than the page read.
      const seen =
        checked.status === "ready"
          ? { ...checked, links: [...new Set([...checked.links, ...(stood?.links ?? [])])] }
          : stood !== null && !stood.more
            ? stood
            : UNREAD;
      const next = search === undefined ? null : lookedAt(search, seen);
      if (next !== null) port?.change({ kind: "keepSearch", search: next }).catch(logRiverFailure);
    };
  }, [keptId, port]);

  // An answer asked for in the bar is somewhere new: Back returns to what stood there. One the map
  // itself asked for (a flag, a step back) was counted before it was asked.
  const { leaveUnder, settleUnder } = walk;
  useEffect(() => {
    // Called off before it answered: the next one is the bar's.
    if (!searching) askedHere.current = false;
  }, [searching]);
  useEffect(() => {
    if (!standing) {
      settleUnder();
      return;
    }
    if (!askedHere.current && roomRef.current === null) leaveUnder();
    askedHere.current = false;
  }, [standing, leaveUnder, settleUnder]);
  /** Stand a question's answer up from where the person is now. */
  const askFrom = file.first((question: SearchQuestion, through: string | null = null) => {
    walk.leave(through);
    askedHere.current = !standing;
    walk.toMap(null);
    // A travel still on its way would end the search as it lands.
    walk.stay();
    search.ask(question);
  });
  askNow.current = askFrom;

  const frameRef = useRef(frame);
  frameRef.current = frame;
  const atlasRef = useRef(atlas);
  atlasRef.current = atlas;
  const onPlaceRef = useRef(onPlace);
  onPlaceRef.current = onPlace;
  const shownHiddenRef = useRef(shown.hidden);
  shownHiddenRef.current = shown.hidden;

  /**
   * Navigate to a node of the map once any open file has approved leaving. A drive that is hidden comes
   * back with it, also where the stone stood on already is the one it lies on.
   */
  const navigateToNode = (
    { hit, drive }: { hit: FinderHit; drive?: DomainVm },
    through: string | null = null,
  ) => {
    const liveFrame = frameRef.current;
    if (liveFrame === null) return;
    const folder = hit.node.kind === "Collection";
    const to = folder ? hit.node.id : (hit.collection?.id ?? liveFrame.focus);
    const there = isStone(atlasRef.current, liveFrame.focus, to);
    // A travel still on its way would take them from here as it lands.
    if (there && (river.asked.focus !== shown.focus || walk.landing.current !== null)) walk.stay();
    if (drive !== undefined && shownHiddenRef.current.includes(driveKey(drive))) {
      river.toggleDrive(drive);
    }
    // The stone's own name, where `to` is folded into it: the walk and the selection know it by that.
    const at = there ? liveFrame.focus : to;
    // To what one stands on already is no going: nothing is behind it, and what is ahead stays.
    const onIt =
      !selection?.connections &&
      there &&
      onPlaceRef.current === null &&
      !standingRef.current &&
      (folder || selectedRow === hit.node.id);
    if (!onIt) walk.leave(through);
    leaveFilter();
    keepIncomingOf(null);
    setSelection(folder ? null : { id: hit.node.id, holder: at, node: hit.node, path: hit.path });
    if (!folder) setReveal(hit.node.id);
    walk.toMap(at);
    if (there) {
      if (searching) search.end();
      if (folder) focusAfter.current = stoneButton(liveFrame.focus);
      return;
    }
    if (folder) travelFocus.current = to;
    river.travel(to, folder ? hit.path.length + 1 : Math.max(hit.path.length, 1));
  };
  /** To a node of the map from anywhere on it: a file is shown in its folder, picked. */
  const goNode = file.first(navigateToNode);
  const goLink = async (link: string, through: string | null = null) => {
    const asked = walk.press();
    const state = await places.links.read(link);
    // They have gone on meanwhile: nobody is moved from where they are now.
    if (asked !== walk.ticket()) return;
    if (typeof state !== "string") goNode(state, through);
    else setRefusal(ASTRAY[state]);
  };
  const awaitingNodeArrival = useRef<{
    targetId: string;
    driveKey: string;
    ticket: number;
    located: LocatedRiverNode;
    resolve: (located: LocatedRiverNode | null) => void;
  } | null>(null);
  useEffect(() => {
    const waiting = awaitingNodeArrival.current;
    if (waiting === null) return;
    if (walk.ticket() !== waiting.ticket) {
      awaitingNodeArrival.current = null;
      waiting.resolve(null);
      return;
    }
    if (frame === null) return;
    const here = isStone(atlasRef.current, frame.focus, waiting.targetId);
    const visible = !shown.hidden.includes(waiting.driveKey);
    if (here && visible && onPlace === null && !standing) {
      awaitingNodeArrival.current = null;
      waiting.resolve(waiting.located);
      return;
    }
    // The river stands still elsewhere: the journey failed. `river.error` does not tell that, since a
    // frame that came says there which drives it could not read.
    if (river.going === null && river.settled() && (!here || !visible)) {
      awaitingNodeArrival.current = null;
      waiting.resolve(null);
    }
  }, [frame, onPlace, standing, shown.hidden, river, walk]);
  useEffect(
    () => () => {
      const waiting = awaitingNodeArrival.current;
      if (waiting !== null) {
        awaitingNodeArrival.current = null;
        waiting.resolve(null);
      }
    },
    [],
  );
  /**
   * `go` once the open file lets them. It may think long, and they may write in it by then: it is closed only
   * once it is sure they go.
   */
  const leaveFor: LeaveFor = (asked, may, go, stays) => {
    const door = file.door.current;
    if (door === null) go();
    else
      door.ask(() => (asked === walk.ticket() && may() ? door.closeApproved(go) : stays()), stays);
  };
  const followNodeLink = async (
    link: string,
    onMissing?: () => void,
    open?: RequestRiverNodeOptions["open"],
    leave = leaveFor,
  ): Promise<LocatedRiverNode | null> => {
    const previous = awaitingNodeArrival.current;
    if (previous !== null) {
      awaitingNodeArrival.current = null;
      previous.resolve(null);
    }
    const asked = walk.press();
    const state = await places.links.read(link);
    const may = () => typeof open !== "function" || open();
    // Asked before anything of theirs is left, and again wherever time has passed.
    if (asked !== walk.ticket() || !may()) return null;
    if (typeof state === "string") {
      if (onMissing === undefined) setRefusal(ASTRAY[state]);
      else onMissing();
      return null;
    }
    const { node, path } = state.hit;
    // An address outside keeper is opened by a press alone, and here nobody pressed it.
    const opens = Boolean(open) && node.kind !== "Collection" && node.source === undefined;
    // Open before them already: there is nothing to leave for it.
    const leaf = openShown.current && knownLeaf(openShown.current);
    if (
      opens &&
      leaf !== null &&
      atlasRef.current?.idOf(leaf.place.drive, leaf.place.id) === node.id
    ) {
      setOpened(null);
      return { ...state.drive, node: leaf.place.id, title: node.title };
    }
    return new Promise<LocatedRiverNode | null>((done) => {
      const resolve = (located: LocatedRiverNode | null) => {
        if (located !== null && opens && !may()) return done(null);
        if (located !== null && opens) {
          // What stands over the map, as a room's chat, would lie over the file.
          setOpened(null);
          openedNow.current(node, path, "inside");
        }
        done(located);
      };
      const stays = () => resolve(null);
      const go = () => {
        const liveFrame = frameRef.current;
        if (liveFrame === null || asked !== walk.ticket()) return stays();
        const { hit, drive } = state;
        const targetDriveKey = driveKey(drive);
        const hiddenBefore = shownHiddenRef.current.includes(targetDriveKey);
        const folder = hit.node.kind === "Collection";
        const to = folder ? hit.node.id : (hit.collection?.id ?? liveFrame.focus);
        const there = isStone(atlasRef.current, liveFrame.focus, to);
        const rawPlace = atlasRef.current
          ?.placesOf(hit.node.id)
          .find((p) => p.drive.server === drive.server && p.drive.domain === drive.domain);
        const located: LocatedRiverNode = {
          server: drive.server,
          domain: drive.domain,
          node: rawPlace?.id ?? hit.node.id,
          title: hit.node.title,
        };
        navigateToNode(state);
        // A file is opened once the map has drawn that the one before it is gone: Back leads by both.
        const at = there && !hiddenBefore && onPlaceRef.current === null && !standingRef.current;
        if (at && !opens) {
          resolve(located);
        } else {
          awaitingNodeArrival.current = {
            targetId: to,
            driveKey: targetDriveKey,
            ticket: walk.ticket(),
            located,
            resolve,
          };
        }
      };
      leave(asked, may, go, stays);
    });
  };
  const landAt = async (
    link: string,
    onMissing?: () => void,
    open?: RequestRiverNodeOptions["open"],
    bare?: RequestRiverNodeOptions["bare"],
  ) => {
    const asked = walk.press();
    const located =
      bare === undefined
        ? await followNodeLink(link, onMissing, open)
        : (await came(FOLLOW_FILE, setRefusal)) &&
          asked === walk.ticket() &&
          (await FOLLOW_FILE.get()?.(
            {
              now: agentShowRef,
              map: mapRef,
              walk,
              holds: files.holds,
              putFile,
              setOpened,
              setSelection,
              followNodeLink,
              leaveFor,
              notes: shell?.notes,
              refuse: setRefusal,
            },
            {
              file: bare,
              folder: link,
              onMissing: onMissing ?? (() => setRefusal(ASTRAY.away)),
              open,
            },
          ));
    // A room that was left for it gave the focus to nobody, for where it led would have it.
    if (!located && document.activeElement === document.body) {
      viewRef.current?.querySelector<HTMLElement>(RIVER_HOME)?.focus({ preventScroll: true });
    }
    return located || null;
  };
  /**
   * What was pressed for a file shows that until the file's frame stands. By now only where the file lies was
   * looked up: its stone is still gone to, and the frame loaded.
   */
  const goNodeLink: typeof landAt = (link, onMissing, open, bare) => {
    const pressed = open ? pressedNow() : null;
    const going = landAt(link, onMissing, open, bare);
    void underWay(
      going.then((at) => (at === null ? undefined : OPEN_FILE.load())),
      pressed,
    );
    return going;
  };
  /** The file itself, as its own press opens it, over the stone of a feature it is a row of. */
  const goFile = async (
    { link, sure }: Extract<PlaceTarget, { to: "file" }>,
    through: string | null,
  ) => {
    const asked = walk.press();
    if (sure && !(await sure())) return;
    const state = await places.links.read(link);
    if (asked !== walk.ticket()) return;
    if (typeof state === "string") {
      setRefusal(ASTRAY[state]);
      return;
    }
    // Named as a file, and a folder now: that is gone to.
    if (state.hit.node.kind === "Collection") {
      goNode(state, through);
      return;
    }
    setRefusal(null);
    // Closed, it gives the focus back to what had it: a press gives a row none in a Mac's webview.
    mapRef.current?.querySelector<HTMLElement>(placeRowOf(through))?.focus({ preventScroll: true });
    openViewer(state.hit.node, state.hit.path, undefined, through);
  };
  /** To a feature: the folder it lives in when that is one stone here, else its own stone. Whether it went. */
  const toPlace = async (
    id: string,
    {
      onlyFresh = false,
      own = false,
      through = null as string | null,
      actionId = undefined as number | undefined,
    } = {},
  ): Promise<boolean> => {
    const place = places.byId.get(id);
    if (place === undefined) return false;
    const transition = ASK_HANDOFF.get()?.beginPlaceTransition(id, walk.ticket(), actionId);
    const asked = walk.press();
    transition?.bind(asked);
    const folder = own || onlyFresh ? null : await places.folderOf(place);
    if (asked !== walk.ticket()) {
      transition?.abort();
      return false;
    }
    if (folder !== null) {
      transition?.abort();
      goNode(folder, through);
      return true;
    }
    if (FEATURE_STONE.get() === null) {
      const here = await came(FEATURE_STONE, setRefusal);
      if (!here || asked !== walk.ticket()) {
        transition?.abort();
        return false;
      }
    }
    return new Promise((went) => {
      const go = () => {
        transition?.enter();
        setInspectorOpen(false);
        walk.standAt(id, onlyFresh, through);
        went(true);
      };
      if (transition?.consume(walk.ticket(), rawFile.leaf, rawFile.door.current, go)) return;
      file.leave(go, () => {
        transition?.abort();
        went(false);
      });
    });
  };
  /** Where a folder has to be looked for, or the feature's stone to be loaded, what was pressed says that it was heard. */
  const goPlace = (...to: Parameters<typeof toPlace>) => underWay(toPlace(...to));
  useRequestedPlace(places.byId, goPlace, detached, frame && room === null ? walk.landing : null);
  useRequestedNode(goNodeLink, detached, frame && room === null ? walk.landing : null, walkedRef);
  const goSearch = (id: string, through: string | null = null, onlyFresh = false) => {
    const search = kept.find((one) => one.id === id);
    if (search === undefined) return;
    if (keptHere?.id === id) {
      if (onlyFresh) fresh.setOnly(true);
      return;
    }
    wantsFresh.current = onlyFresh;
    askFrom(search.question, through);
  };
  const goTarget = (target: PlaceTarget, through: string | null = null) => {
    switch (target.to) {
      case "node":
        void goLink(target.link, through);
        return;
      case "file":
        void underWay(goFile(target, through));
        return;
      case "place":
        target.first?.();
        void goPlace(target.id, { through, own: target.own });
        return;
      case "search":
        goSearch(target.id, through);
        return;
      case "open":
        setRefusal(null);
        setOpened(target.what);
        return;
      case "delete":
        setActionDialog(target.request);
        return;
      case "under":
        walk.toUnder();
        return;
      case "elsewhere":
        target.run(through);
    }
  };
  /** The row picked on a feature's stone: what a target there is left through. */
  const placeRow = useRef<string | null>(null);
  /** Back on the row it was opened from: the list and its filter stood under it all the while. */
  const closeOpened = () => {
    setOpened(null);
    const rows = [placeRowOf(placeRow.current)];
    if (opened?.module === SOURCE) rows.push(`[data-row="${CSS.escape(opened.id)}"]`);
    focusAfter.current =
      rows.find((row) => viewRef.current?.querySelector(row) != null) ?? RIVER_HOME;
  };

  /** What the flag of `pin` says, whether it has one or not; `null` where this window cannot show it. */
  const flagFor = (pin: Pin) =>
    flagOf(pin, 0, {
      places: places.byId,
      link: places.links.get,
      searches: kept,
      searchReading,
      here,
    });
  const goPin = (pin: Pin, onlyFresh = false) => {
    const flag = flagFor(pin);
    if (flag === null) return;
    // Also to the very place the list stands over.
    if (listing) leaveList.current();
    // Its stone is under the open file: then it leads off the file.
    if (flag.here && !onlyFresh && !filed) {
      focusAfter.current = RIVER_HOME;
      setInspectorOpen((open) => open && (onPlace === null || saved !== null));
      return;
    }
    if (pin.kind === "node") void goLink(pin.link);
    else if (pin.kind === "search") goSearch(pin.id, null, onlyFresh);
    else void goPlace(pin.id, { onlyFresh });
  };
  const goFlag = (slot: number, onlyFresh = false) => {
    const pin = places.doc?.pins[slot] ?? null;
    if (pin !== null) goPin(pin, onlyFresh);
  };
  /** The command of a saved thing: the bar gives its words back, then it is a press on its flag. */
  const goCommand = (pin: Pin): boolean => {
    const flag = flagFor(pin);
    if (flag === null) return false;
    // An answer stands until they have gone: Back returns to it.
    if (answered !== null) search.ask(askedFor(answered));
    else {
      search.end();
      search.fold();
    }
    if (!focusFound()) focusHome();
    if (flag.away === null) goPin(pin);
    else setRefusal(flag.away);
    return true;
  };
  /** Give a pin its flag. Which one gives its place is asked on the stone: `from` has the focus after it. */
  const giveFlag = (what: Pinning, from: string) => {
    mapRef.current?.querySelector<HTMLElement>(from)?.focus({ preventScroll: true });
    return pinning.giveFlag(what);
  };
  pinningNow.current = {
    giveFlag: (what) => giveFlag(what, placeRowOf(`pin:${pinKey(what.pin)}`)),
    lower: pinning.lower,
    unpin: pinning.unpin,
  };
  const openFlagMenu = (event: MouseEvent<HTMLElement>, slot: number) => {
    const flag = places.flags[slot] ?? null;
    if (flag === null) return;
    event.preventDefault();
    event.stopPropagation();
    const { x, y } = menuPoint(event);
    setContextMenu({
      x,
      y,
      label: `${flag.title} flag`,
      entries: (build) => build(menuTools()).ofFlag(flag),
    });
  };

  /** What `P` and the pin control are about: a picked file, else what stands in the river. */
  const pinnable = (rowToo: boolean): Pinning | null => {
    if (places.doc === null || frame === null || atlas === null) return null;
    if (keptHere !== null)
      return { pin: { kind: "search", id: keptHere.id }, title: keptHere.name };
    if (standing || placeHere?.face.draw) return null;
    if (placeHere !== null)
      return { pin: { kind: "place", id: placeHere.id }, title: placeHere.title };
    const picked = rowToo ? (selection?.node ?? null) : null;
    if (picked !== null) return pinOf(picked);
    if (places.inFolder !== null) {
      return { pin: { kind: "place", id: places.inFolder.id }, title: places.inFolder.title };
    }
    return current === null || atlas.isRoot(current.node.id) ? null : pinOf(current.node);
  };
  const pinOf = (node: GraphRiverNodeVm): Pinning => ({
    pin: {
      kind: "node",
      // A stone of several drives is pinned by its folder in the first: going there finds the stone.
      link: (atlas === null ? undefined : linksOf(atlas, node.id)[0]) ?? node.link,
      title: node.title,
      folder: node.kind === "Collection",
    },
    title: node.title,
    links: atlas === null ? [] : linksOf(atlas, node.id),
  });
  const pinHere = pinnable(false);
  const pinControl = pinHere !== null && !standing && (
    <PinButton
      title={pinHere.title}
      pinned={places.held(pinHere.pin, pinHere.links) !== null}
      onToggle={() => void pinning.toggle(pinHere)}
    />
  );
  const ReplaceFlag = usePressed(REPLACE_FLAG, pinning.replacing !== null, {
    close: pinning.cancel,
    refuse: setRefusal,
  });
  const replaceFlag = ReplaceFlag !== null && pinning.replacing !== null && (
    <ReplaceFlag
      title={pinning.replacing.title}
      flags={places.flags}
      pins={places.doc?.pins}
      onReplace={pinning.replace}
      onCancel={pinning.cancel}
    />
  );
  const canKeep = port !== undefined && places.doc !== null;
  const keepControl =
    found !== null &&
    answerStone !== null &&
    canKeep &&
    answerStone.keepSearchControl(
      found.question,
      keptHere,
      (pin) => places.held(pin),
      places.change,
      pinning.toggle,
    );

  const feature = usePressed(
    FEATURE_STONE,
    room !== null || placeHere !== null || places.inFolder !== null,
    {
      refuse: setRefusal,
    },
  );
  const Connections = usePressed(CONNECTIONS, !!selection?.connections, {
    close: walk.goBack,
    refuse: setRefusal,
  });
  /** What stands in the river, is no node and is saved: it has an inspector of its own. */
  const noNode = standing ? (picked === null ? keptHere : null) : placeHere;
  const itsKey = noNode && pinKey({ kind: standing ? "search" : "place", id: noNode.id });
  const saved = itsKey !== null && places.doc?.commands?.[itsKey] !== undefined ? noNode : null;
  const SavedInspector = usePressed(SAVED_INSPECTOR, inspectorOpen && saved !== null, {
    close: () => setInspector(false),
    refuse: setRefusal,
  });
  // A found file that is not on the map has an inspector of its own.
  const ofNode = (placeHere === null || standing) && saved === null;
  const inspecting = inspectorOpen && ofNode && picked?.placed !== null;
  const WaterInspector = usePressed(WATER_INSPECTOR, frame !== null && inspecting, {
    close: () => setInspector(false),
    refuse: setRefusal,
  });

  /** What the flags are really about, of what stands in the river (E06-REQ-13). */
  const { hits: rowsHere } = finder.results;
  const rowsByLink = useMemo(() => {
    const out = new Map<string, string>();
    for (const { node } of rowsHere) out.set(node.link, node.id);
    return out;
  }, [rowsHere]);
  const { doc: keptDoc, byId } = places;
  const ties = useMemo(
    () =>
      onPlace !== null || standing
        ? []
        : flagTies(
            { doc: keptDoc, byId },
            (id) => answers[id]?.links ?? [],
            atlas === null || focusedId === null ? [] : linksOf(atlas, focusedId),
            (link) => rowsByLink.get(link) ?? null,
            selectedRow,
          ),
    [keptDoc, byId, answers, atlas, focusedId, rowsByLink, selectedRow, onPlace, standing],
  );

  /** What the places say on this very stone, each a way to it (D-85). */
  const spoken = useMemo(() => {
    if (onPlace !== null || standing || atlas === null || focusedId === null) return [];
    const here = linksOf(atlas, focusedId);
    const nativeTexts = !detached && shell?.folderTexts !== undefined;
    const ties = [...byId.values()].flatMap(({ ties }) => ties);
    return ties.filter(
      ({ kind, link, says }) =>
        says !== undefined && (!nativeTexts || kind !== "texts") && here.includes(link),
    );
  }, [byId, atlas, focusedId, onPlace, standing, detached, shell?.folderTexts]);
  const [openSpokenKey, setOpenSpokenKey] = useState<string | null>(null);
  const [busySpokenItem, setBusySpokenItem] = useState<string | null>(null);
  const [spokenRefusal, setSpokenRefusal] = useState<{ item: string; text: string } | null>(null);
  const spokenToggleRefs = useRef(new Map<string, HTMLButtonElement>());
  useEffect(() => {
    void focusedId;
    setOpenSpokenKey(null);
    setSpokenRefusal(null);
  }, [focusedId]);
  useEffect(() => {
    if (openSpokenKey === null) return;
    const stillOpen = spoken.some(
      (tie) => (tie.items?.length ?? 0) > 0 && `${tie.link}\0${tie.verb}` === openSpokenKey,
    );
    if (!stillOpen) {
      setOpenSpokenKey(null);
      setSpokenRefusal(null);
    }
  }, [openSpokenKey, spoken]);

  /** Waiting proposed texts on the current folder stone, matched by exact `(server, domain, id)` (E02-REQ-06). */
  const proposedFolders = useProposedTextsStone((s) => s.folders);
  const openProposedFolder = useProposedTextsStone((s) => s.openFolder);
  const activeFolderPlaces = useMemo(() => {
    if (
      detached ||
      onPlace !== null ||
      standing ||
      atlas === null ||
      focusedId === null ||
      shell?.folderTexts === undefined
    ) {
      return [];
    }
    const seen = new Set<string>();
    const out: { server: string; domain: string; id: string }[] = [];
    for (const place of [...atlas.placesOf(focusedId), ...atlas.foldersOf(focusedId)]) {
      if (shown.hidden.includes(driveKey(place.drive))) continue;
      const key = `${place.drive.server}\0${place.drive.domain}\0${place.id}`;
      if (seen.has(key)) continue;
      seen.add(key);
      out.push({ server: place.drive.server, domain: place.drive.domain, id: place.id });
    }
    return out;
  }, [detached, onPlace, standing, atlas, focusedId, shown.hidden, shell?.folderTexts]);
  const waitingTexts = useMemo(
    () => matchingProposedFolders(activeFolderPlaces, proposedFolders),
    [activeFolderPlaces, proposedFolders],
  );
  const activeTexts = useMemo(() => {
    if (openProposedFolder === null || shell?.folderTexts === undefined) return null;
    const matched = activeFolderPlaces.some(
      (place) =>
        place.server === openProposedFolder.server &&
        place.domain === openProposedFolder.domain &&
        place.id === openProposedFolder.folder,
    );
    return matched ? openProposedFolder : null;
  }, [openProposedFolder, activeFolderPlaces, shell?.folderTexts]);
  const closeActiveTexts = () => {
    const closing = activeTexts;
    closeFolderTexts();
    if (frame === null) return;
    if (waitingTexts.length > 0) {
      const stillWaiting =
        closing !== null &&
        waitingTexts.some(
          (w) =>
            w.server === closing.server && w.domain === closing.domain && w.id === closing.folder,
        );
      focusAfter.current = stillWaiting
        ? `[data-folder-texts-btn="${CSS.escape(`${closing.server}\u001f${closing.domain}\u001f${closing.folder}`)}"]`
        : "[data-folder-texts-bar] button";
    } else {
      focusAfter.current = stoneButton(frame.focus);
    }
  };
  const FolderTextsHost = usePressed(FOLDER_TEXTS_PANEL, activeTexts !== null, {
    close: closeActiveTexts,
    refuse: setRefusal,
  });
  useEffect(() => {
    if (detached || shell?.folderTexts === undefined) return;
    if (openProposedFolder !== null && activeTexts === null) {
      closeFolderTexts();
    }
  }, [detached, shell?.folderTexts, openProposedFolder, activeTexts]);
  useEffect(() => {
    if (detached || shell?.folderTexts === undefined) return;
    return () => closeFolderTexts();
  }, [detached, shell?.folderTexts]);

  // ── A relationship, asked about at its name (JP/AD-11) ──

  const [related, setRelated] = useState<{ edge: DrawnEdge; anchor: HTMLElement } | null>(null);

  // The conversation beside the stone: only where the person's companion is on and answers. It is
  // about the selected row, else the folder they are in; a drive's top is about nothing. What it is
  // comes after the map (`talk/talk-host.tsx`).
  const companion = places.byId.get("companion");
  const talkPort =
    !placeHere?.face.draw && companion !== undefined && companion.reading.unknown !== "yet"
      ? shell?.talk
      : undefined;
  const before =
    selection?.node ??
    (current !== null && atlas?.isRoot(current.node.id) === false ? current.node : null);
  const about =
    room !== null
      ? null
      : filed
        ? openLeaf && (openLeaf.found ?? openLeaf).node
        : placeHere !== null || standing
          ? (picked?.placed?.node ?? null)
          : before;
  const [talk, setTalk] = useState<TalkState | null>(null);
  const [askBeside, setAskBeside] = useState(false);
  if (talkPort === undefined && talk !== null) setTalk(null);
  /** Everything an edge may join, by its id on the map. */
  const ends = useMemo(() => {
    const nodes = nodesOn([...(frame?.stones ?? []), ...river.bankCache.values()], selection?.node);
    for (const { node } of rowsHere) if (!nodes.has(node.id)) nodes.set(node.id, node);
    const named = (id: string, title: string) =>
      nodes.set(id, { ...PLACE_STONE_VM.node, id, title, kind: PLACE_END });
    for (const flag of places.flags) if (flag !== null) named(flagEnd(flag.slot), flag.title);
    if (placeHere !== null) {
      named(PLACE_STONE, placeHere.title);
      for (const { id, title } of placeHere.face.links) named(neighbourEnd(id), title);
    }
    if (found !== null) named(SEARCH_STONE, answerTitle(found));
    return nodes;
  }, [frame, river.bankCache, selection?.node, rowsHere, places.flags, placeHere, found]);
  const hasEdgeEnds = (edge: DrawnEdge): boolean =>
    atlas !== null &&
    !!edge.from &&
    !!edge.to &&
    ends.has(edge.from) &&
    ends.has(edge.to) &&
    (!edge.id.startsWith("place:") ||
      (feature?.hasPlaceEdge(edge, placeHere, PLACE_STONE) ?? false));
  const relatedValid = related !== null && hasEdgeEnds(related.edge);
  const RelationNote = usePressed(RELATION_NOTE, relatedValid, {
    close: () => setRelated(null),
    refuse: setRefusal,
    until: related?.anchor,
  });
  useEffect(() => {
    if (related === null || relatedValid) return;
    const anchor = related.anchor;
    setRelated(null);
    const active = document.activeElement;
    if (active === null || active === document.body || !active.isConnected) {
      (anchor.isConnected
        ? anchor
        : (mapRef.current?.querySelector<HTMLElement>(RIVER_HOME) ??
          mapRef.current?.querySelector<HTMLElement>(
            '[data-place-link], [data-place="parent"] [data-stone-button]',
          ))
      )?.focus({ preventScroll: true });
    }
  }, [related, relatedValid]);
  const edgeTitle = useCallback((id: string) => ends.get(id)?.title, [ends]);
  const onEdgeName = (edge: DrawnEdge, anchor: HTMLElement) => {
    // The same name pressed again closes what it said.
    setRelated((open) => (!hasEdgeEnds(edge) || open?.anchor === anchor ? null : { edge, anchor }));
  };
  const goEnd = ({ id, kind, link }: RelationEnd) => {
    if (kind !== PLACE_END) {
      void goLink(link);
      return;
    }
    const flag = places.flags.find((one) => one !== null && flagEnd(one.slot) === id);
    if (flag != null) goFlag(flag.slot);
    const neighbour = placeHere?.face.links.find((one) => neighbourEnd(one.id) === id);
    if (neighbour !== undefined) goTarget(neighbour.target);
  };
  // biome-ignore lint/correctness/useExhaustiveDependencies: another stone in the river has other edges.
  useEffect(() => {
    setRelated(null);
    placeRow.current = null;
  }, [focusedId, onPlace, standing]);
  // Which flag gives its place was asked of the stone they were on, and what was pinned there was said on
  // it. Both go with that stone, before the next one can be pressed: later it would take the answer to a
  // quick press on the new one.
  // biome-ignore lint/correctness/useExhaustiveDependencies: another stone in the river, another question.
  useLayoutEffect(() => {
    cancelPinning();
  }, [focusedId, onPlace, standing, keptId]);

  /** A key or a mouse button of the places; whether it was one. */
  const onPlacesKey = (key: PlaceKey | MapLetter) => {
    switch (key.type) {
      case "inspector":
        if (found !== null || placeHere === null || saved !== null) setInspector(!inspectorOpen);
        return;
      case "light":
        ambience.cycleLight();
        return;
      case "motion":
        ambience.toggleMotion();
        return;
      case "back":
        walk.goBack();
        return;
      case "forward":
        walk.goForward();
        return;
      case "home": {
        const root = path[0];
        if (root !== undefined) jump(root, 1);
        return;
      }
      case "pin": {
        // What would be pinned is not in sight.
        if (room !== null) return;
        const what = pinnable(true);
        if (what !== null) void pinning.toggle(what);
        else if (current !== null && atlas?.isRoot(current.node.id) && !standing) {
          setRefusal("All drives needs no flag: Home leads there from anywhere.");
        }
        return;
      }
      case "flag":
        (places.flags[key.slot]?.reading.press ?? (() => goFlag(key.slot)))();
    }
  };

  /**
   * From the answer to the stone it stands over. When a feature stood between them that is somewhere
   * new, for the feature is what they were on; else they never left.
   */
  const offAnswer = (through: string | null = null) => {
    if (walk.under !== null) {
      walk.leave(through);
      walk.toMap(frame?.focus ?? null);
    }
    search.end();
  };

  /** `filter`: to its filter, which is waited for from here on, once the open file has let them go. */
  const activate = file.first((id: string, place: StonePlace, filter?: boolean) => {
    if (frame === null) return;
    if (standing && id === frame.focus) {
      offAnswer();
      return;
    }
    if (placeHere !== null && id === frame.focus) {
      walk.toUnder();
      return;
    }
    if (id !== frame.focus) {
      walk.leave(id);
      walk.toMap(id);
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
    travelFocus.current = filter || mapRef.current?.contains(document.activeElement) ? id : null;
    if (filter) setMapFilterOpen(true);
    filterThere.current = filter ? awaitField() : null;
    river.travel(id, stoneDepth(frame, id, place === "source"));
  }, endsAnswer);

  // A crumb is the map's own travel too: the crumb activated becomes the current crumb (a span,
  // not focusable), so focus lands on the new focus stone, as after a travel from the map.
  const jump = file.first((node: GraphRiverNodeVm, at: number) => {
    if (frame !== null && node.id === frame.focus && standing) {
      offAnswer();
      return;
    }
    if (frame !== null && node.id === frame.focus && placeHere !== null) {
      walk.toUnder();
      return;
    }
    if (frame?.focus === node.id && selection?.connections) return walk.goBack();
    if (frame !== null && node.id !== frame.focus) {
      walk.leave();
      walk.toMap(node.id);
    }
    setSelection(null);
    travelFocus.current = node.id;
    // The focus's own crumb, after a selected row: deselect (and hide its incoming links), no
    // travel.
    if (frame !== null && node.id === frame.focus) {
      river.showIncoming(null);
      return;
    }
    river.travel(node.id, at);
  }, endsAnswer);

  // Keeper's window follows each journey link opened in it (D1.3's hand-off), once: to that node on
  // that domain. A detached window never does.
  const { goTo: goToNode, failures } = river;
  const { leave: leaveFile, open: putFile } = file;
  const { leave: leaveRawFile } = rawFile;
  const { press, ticket } = walk;
  const { leave: leaveHere } = walk;
  const goTo = useCallback(
    (to: RiverFocus) => {
      leaveHere();
      toMap(null);
      goToNode(to);
    },
    [goToNode, leaveHere, toMap],
  );
  useEffect(() => {
    if (detached) return;
    followedLinks = Math.max(followedLinks, initial.count);
    const follow = (state: { latest: LinkTargetVm | null; count: number }) => {
      if (state.count <= followedLinks) return;
      followedLinks = state.count;
      const next = journeyFocusOf(state.latest);
      if (next === null) return;
      leaveFile(() => {
        setSelection(null);
        openedNode.current = { ...next, failures: failures() };
        goTo(next);
      });
    };
    // A link opened between the first render and this effect.
    follow(openedLinkStore.getState());
    return openedLinkStore.subscribe(follow);
  }, [detached, failures, goTo, initial.count, leaveFile]);

  // Agent `window.show` (CV/AD-7): snapshot/restore the person's place and apply node/search/cypher
  // events in keeper's window without moving focus or piling up windows.
  interface AgentRiverSnap {
    request: RiverRequest;
    bankOffset: number;
    selection: Selection | null;
    searchQuestion: SearchQuestion | null;
    openLeaf: OpenLeaf | null;
  }
  const agentShow = {
    shown,
    bankOffset: river.bankOffset,
    liveSelection,
    searching,
    searchQuestion: search.question,
    unfolded: search.unfolded,
    foldSearch: search.fold,
    answering,
    openLeaf,
    filed,
    onPlace,
    atlas,
    frame,
    revisit: river.revisit,
    stay: walk.stay,
    door: file.door,
    ask: search.ask,
    endSearch: search.end,
    room,
  };
  const agentShowRef = useRef(agentShow);
  agentShowRef.current = agentShow;
  useEffect(() => {
    if (detached) return;
    /** The very file they had open before stays as it is, with what they wrote in it. */
    const stays = (snap: AgentRiverSnap): boolean => {
      const { openLeaf: open } = agentShowRef.current;
      return open !== null && isSameLeaf(open, snap.openLeaf);
    };
    const leave = (raw: unknown, go: () => void) => {
      if (stays(raw as AgentRiverSnap)) return go();
      const asked = press();
      leaveRawFile(() => {
        // Asked for something else while the file thought: that stands now.
        if (asked === ticket()) go();
      });
    };
    const restore = (raw: unknown) => {
      const snap = raw as AgentRiverSnap | null;
      if (snap === null) return;
      const cur = agentShowRef.current;
      if (snap.searchQuestion !== null) cur.ask(snap.searchQuestion);
      else cur.endSearch();
      if (!stays(snap)) putFile(snap.openLeaf);
      connectionsScroll.current = null;
      setSelection(snap.selection);
      void cur.revisit(snap.request, snap.bankOffset);
    };
    const unregister = registerRiverShowHost({
      snapshot: (): AgentRiverSnap => {
        const cur = agentShowRef.current;
        return {
          request: cur.shown,
          bankOffset: cur.bankOffset,
          selection: cur.liveSelection(),
          searchQuestion: cur.searching ? cur.searchQuestion : null,
          openLeaf: cur.openLeaf,
        };
      },
      penDown: () => agentShowRef.current.door.current?.penDown() === true,
      leave,
      restore,
    });
    const pending = takePendingRiverRestore();
    if (pending !== null) restore(pending);
    const applyShow = (active: WindowShowEvent | null) => {
      if (active === null || active.seq <= followedAgentShow) return;
      if (active.kind === "path") return;
      followedAgentShow = active.seq;
      // A view that stands over the map may say no: until then the map stays where it is.
      const { room } = agentShowRef.current;
      if (room === null) lead(active, false);
      else leaveRoomForMap(room.door, leavingRoomForMap, () => lead(active, true));
    };
    const lead = (active: Exclude<WindowShowEvent, { kind: "path" }>, fromRoom: boolean) => {
      const cur = agentShowRef.current;
      putFile(null);
      if (active.kind === "node") {
        setSelection(null);
        const next: RiverFocus = {
          server: active.server === "" ? null : active.server,
          domain: active.domain,
          node: active.node,
        };
        openedNode.current = { ...next, failures: failures() };
        goTo(next);
        return;
      }
      if (fromRoom) askedHere.current = !standingRef.current;
      const matched = cur.atlas?.drives.find(
        (d) => d.domain === active.domain && (active.server === "" || d.server === active.server),
      );
      const drives = [matched ? driveKey(matched) : `${active.server} ${active.domain}`];
      // A travel still on its way would end the search as it lands.
      cur.stay();
      if (active.kind === "search") {
        cur.ask({ ...NO_QUESTION, how: "best", text: active.query, drives, literal: true });
      } else {
        cur.ask({ ...NO_QUESTION, how: "cypher", text: active.query, drives });
      }
    };
    applyShow(agentShown.getState().active);
    const unsub = agentShown.subscribe((state) => applyShow(state.active));
    return () => {
      unregister();
      unsub();
    };
  }, [detached, failures, goTo, putFile, leaveRawFile, press, ticket]);

  // A row picked, a filter or a search begun after a link was opened is the later choice: the map may
  // still arrive, but the link's note is not selected over it. What stood there before is not one.
  useEffect(() => {
    if (selection !== null) openedNode.current = null;
  }, [selection]);
  useEffect(() => {
    if (pickedId !== null) openedNode.current = null;
  }, [pickedId]);
  /** The stone in sight has a filter; under a feature or an answer it waits. */
  const filtering = mapFilterOpen || finder.searching;
  // biome-ignore lint/correctness/useExhaustiveDependencies: each change of the filter by the person.
  useEffect(() => {
    if (filtering) openedNode.current = null;
  }, [filtering, finder.text, finder.filters]);
  useEffect(() => {
    if (search.question.text.trim() !== "") openedNode.current = null;
  }, [search.question]);

  // An opened link's frame landed: a note is framed in its collection, and its row is selected there.
  // A collection stands in the river itself (a drive's own folder as the root): no row is.
  // biome-ignore lint/correctness/useExhaustiveDependencies: each frame that lands.
  useEffect(() => {
    const opened = openedNode.current;
    if (opened === null || frame === null || atlas === null) return;
    // It could not be read, and Retry was not pressed: this is the map read again without it.
    if (opened.failures !== failures()) {
      openedNode.current = null;
      return;
    }
    const drive = domainOf(atlas.drives, opened);
    if (drive === undefined) return;
    const id = atlas.idOf(drive, opened.node);
    // Another frame than the link's: that one is still on its way.
    if (shown.focus !== id) return;
    openedNode.current = null;
    const stands = [...atlas.placesOf(frame.focus), ...atlas.foldersOf(frame.focus)];
    if (stands.some((at) => at.id === opened.node && driveKey(at.drive) === driveKey(drive)))
      return;
    // What would hide the row: an answer over the map, or a filter it may not pass.
    if (searching) search.end();
    leaveFilter();
    const node = (frame.selected?.id === id ? frame.selected : null) ?? rowOf(frame, id) ?? null;
    setSelection({ id, holder: frame.focus, node });
    setReveal(id);
    if (node !== null) return;
    // A merged stone's frame does not hold the note: its own drive says what it is.
    void places.links.read(nodeLink(drive.domain, opened.node)).then((state) => {
      if (typeof state === "string" || state.hit.node.id !== id) return;
      const { node, path } = state.hit;
      setSelection((now) => (now?.id === id && now.node === null ? { ...now, node, path } : now));
    });
  }, [frame]);

  // The focus's title, for a detached window's document title.
  const focusNodeTitle = path[path.length - 1]?.title ?? null;
  useEffect(() => {
    if (focusNodeTitle !== null) onFocusTitle?.(focusNodeTitle);
  }, [focusNodeTitle, onFocusTitle]);

  /**
   * Whether standalone OS file viewer windows are available here (desktop shell only; phones fall
   * back to the in-app `FileWorkspace`, and the web extension has no shell — 0.14.2 review H1).
   */
  const fileWindowsOpen =
    shell !== undefined && (shell.canOpenFileWindow ? shell.canOpenFileWindow() : true);
  /** Whether `ui.open_files_in_window` makes a separate window the default (C1-REQ-12). */
  const openInWindowDefault = useOpenFilesInWindow();

  /** Whether a press opens `node` here: what is outside keeper opens wherever a browser is. */
  const canOpen = (node: GraphRiverNodeVm | null | undefined) =>
    shell !== undefined || node?.source !== undefined;

  /**
   * What a node stands for outside keeper opens by its locator's kind (D-83): a web page in the browser, at
   * once. The address of what opens nowhere is shown: over the map, or in the Inspector where nothing of
   * keeper's stands over it.
   */
  const openSource = async (node: GraphRiverNodeVm, path?: readonly GraphRiverNodeVm[]) => {
    const [place] = atlas?.placesOf(node.id) ?? [];
    if (place === undefined) return;
    const asked = walk.press();
    const gone = () => asked !== walk.ticket();
    if (!(await came(SOURCE_OPENER, setRefusal)) || gone()) return;
    const { drive, id } = place;
    const open = shell?.openAddress;
    const became = await SOURCE_OPENER.get()?.({
      client,
      drive,
      id,
      title: node.title,
      open,
      sources: shell?.sources,
      gone,
    });
    if (gone()) return;
    if (!became || became === "show") fileOpened.current?.(node);
    if (became !== "show") setRefusal(became?.refusal ?? null);
    else if (shell?.nodeOpen !== undefined) {
      const at = [{ server: drive.server, domain: drive.domain, node: id }];
      setOpened({ module: SOURCE, id: node.id, title: node.title, at });
    } else if (!files.holds(node.id)) {
      selectFile(node.id, path?.[path.length - 1]?.id ?? frame?.focus ?? "", node, path);
      setInspector(true);
      setInspectorFull(true);
    }
  };

  /**
   * Open `target` (or the selected row): inside keeper over the map in `FileWorkspace` by default
   * (C1-REQ-11, CV/AD-8), or in a separate OS window when explicitly requested or when
   * `ui.open_files_in_window` is enabled (C1-REQ-12).
   */
  const openViewer = (
    target?: GraphRiverNodeVm,
    leafPath?: readonly GraphRiverNodeVm[],
    mode?: FileOpenMode,
    /** The row of a feature's stone it is opened from. */
    through: string | null = null,
    options?: OpenViewerOptions,
  ): boolean => {
    if (frame === null || atlas === null) return false;
    if (options?.guard !== undefined && !options.guard()) return false;
    const node =
      target ??
      (selectedRow === null
        ? undefined
        : (rowOf(frame, selectedRow) ?? selection?.node ?? undefined));
    if (node === undefined) return false;
    if (node.source !== undefined) {
      void openSource(node, leafPath);
      return false;
    }
    if (shell === undefined) return false;
    if (resolveFileOpenMode(mode, fileWindowsOpen, openInWindowDefault) === "window") {
      fileOpened.current?.(node);
      void openFileWindow(node, shell.openWindow ?? null);
      return true;
    }
    const placesOfNode = atlas.placesOf(node.id);
    const wanted = options?.place;
    const place = wanted ? placesOfNode.find((one) => samePlace(one, wanted)) : placesOfNode[0];
    if (place === undefined) return false;
    const holder =
      stoneOfRow(frame, node.id)?.node.id ?? (selection?.id === node.id ? selection.holder : null);
    const fromHit = leafPath ?? (selection?.id === node.id ? selection.path : undefined);
    const resolvedPath =
      fromHit !== undefined && fromHit.length > 0
        ? fromHit
        : holder !== null
          ? pathTo(frame, holder)
          : frame.path;
    const active = document.activeElement instanceof HTMLElement ? document.activeElement : null;
    const fromMap =
      active !== null &&
      mapRef.current?.contains(active) === true &&
      active.closest('[role="menu"], .journey-menu') === null
        ? active
        : beforeMenu.current instanceof HTMLElement &&
            beforeMenu.current.isConnected &&
            mapRef.current?.contains(beforeMenu.current) === true
          ? beforeMenu.current
          : (mapRef.current?.querySelector<HTMLElement>('[aria-current="true"]') ?? null);
    const next = {
      node: { ...node, id: place.id },
      place,
      path: resolvedPath,
      row: standing
        ? (found?.hits.find(({ placed }) => placed?.node.id === node.id)?.id ?? null)
        : node.id,
      returnTo: fromMap,
      over: answering,
      step: mapRef.current?.querySelector("[data-writing]") != null,
    };
    // However it was opened, its row is the picked one now, and the way back leads to that. From a file's
    // connections it leads to them.
    const linked = selection?.connections != null;
    // Not over an edit of another one's properties, which stays with its row.
    const picks = !standing && through === null && !files.holds(node.id);
    const its = { id: node.id, holder: holder ?? frame.focus, node, path: fromHit };
    let committed = false;
    const put = (checked = false) => {
      if (!checked && options?.guard !== undefined && !options.guard()) return;
      if (next.step)
        walk.leave(standing ? next.row : (through ?? node.id), picks && !linked ? its : undefined);
      if (picks && (selectedRow !== node.id || linked)) setSelection(its);
      // One that was open under an answer keeps the name it was opened by.
      file.open(isOpen && openLeaf?.bare ? { ...next, ...keptLeaf(openLeaf) } : next);
      fileOpened.current?.(node);
      committed = true;
    };
    // The same file, which an answer hid: it is not left, it stands before the answer now.
    const isOpen = openLeaf !== null && isSameLeaf(openLeaf, next);
    if (!isOpen) {
      if (options?.preApproved) {
        if (options.guard !== undefined && !options.guard()) return false;
        rawFile.door.current = null;
        put(true);
      } else {
        file.leave(put);
      }
    } else if (!filed) put();
    else return true;
    return committed;
  };

  /** A press that opens a page by its entry, as one made this moment, once the map has it. */
  const pagePress = (): PagePress => {
    const asked = walk.press();
    const gone = () => asked !== walk.ticket();
    return {
      gone,
      open: async ({ domain, entryId, title }) => {
        if (!(await came(OPEN_MADE, setRefusal)) || gone()) return;
        await OPEN_MADE.get()?.({
          at: { domain, entryId, name: title },
          nodeOfEntry: shell?.nodeOfEntry,
          onLink: places.links.read,
          onOpen: (node, path) => openedNow.current(node, path, "inside"),
          refuse: setRefusal,
          gone,
        });
      },
    };
  };
  /** The map goes on while it waits: what opens the page is the newest. */
  const openedNow = useRef(openViewer);
  openedNow.current = openViewer;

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

  /** Selects in place, and no more: a press on a file opens the inspector too (`files`). */
  const selectFile = (
    id: string,
    holder: string,
    node?: GraphRiverNodeVm,
    path?: readonly GraphRiverNodeVm[],
  ) => {
    if (frame === null) return;
    walk.settle();
    keepIncomingOf(id);
    setSelection({ id, holder, node: node ?? rowOf(frame, id) ?? null, path });
  };

  /** A search result or an entry: travel to its collection and select it (E02-REQ-28). */
  const pick = file.first((hit: FinderHit) => {
    if (frame === null) return;
    if (hit.node.kind === "Collection") {
      setSelection(null);
      // A travel draws no incoming links; staying here, the ones shown go with the selection.
      if (hit.node.id !== frame.focus) {
        walk.leave(hit.node.id);
        walk.toMap(hit.node.id);
        travelFocus.current = hit.node.id;
        river.travel(hit.node.id, hit.path.length + 1);
      } else keepIncomingOf(null);
      return;
    }
    const holder = hit.collection?.id ?? null;
    if (holder !== null && holder !== frame.focus) {
      walk.leave(hit.node.id);
      walk.toMap(holder);
    }
    if (holder === null || holder === frame.focus) keepIncomingOf(hit.node.id);
    setSelection({ id: hit.node.id, holder, node: hit.node, path: hit.path });
    if (holder !== null && holder !== frame.focus) {
      river.travel(holder, Math.max(hit.path.length, 1));
    }
  });

  // ── What can be done with a result (EXPERIENCE.md › Acting on a row) ──

  const canOpenFound = (hit: SearchHit): boolean =>
    hit.placed === null ? shell?.openLink !== undefined : canOpen(hit.placed.node);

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

  // ── A press on a file (`file-press.ts`, D-111) ──

  const files = useFilePress({
    inspector,
    inspecting: inspectorOpen,
    picked: standing ? pickedId : selectedRow,
    open: () => {
      if (!inspectorOpen) setInspectorFull(false);
      setInspector(true);
    },
    setRefusal,
  });
  const pressFile: typeof selectFile = (id, ...of) => files.press(id, () => selectFile(id, ...of));
  /** An edit under way keeps the Inspector, and with it what is picked. */
  const pickFound = (id: string) => {
    if (!files.holds(id)) setPickedId(id);
  };

  const openFound = (hit: SearchHit) => {
    if (frame === null) return;
    answerStone?.openFoundHit(hit, {
      frameFocus: frame.focus,
      shell,
      leaveFilter,
      uncover,
      offAnswer,
      pick,
      pickFound,
      openViewer,
      hears,
      setRefusal,
    });
  };

  /** Travel to the collection that holds a result and show it there, picked. */
  const showOnMap = file.first((hit: FinderHit, drive: DomainVm) => {
    if (frame === null) return;
    answerStone?.showFoundOnMap(hit, drive, {
      frameFocus: frame.focus,
      leave: walk.leave,
      toMap: walk.toMap,
      leaveFilter,
      uncover,
      clearIncoming: () => keepIncomingOf(null),
      select: setSelection,
      reveal: setReveal,
      endSearch: search.end,
      travel: river.travel,
    });
  });

  const inspectFound = (hit: SearchHit) => {
    if (files.holds(hit.id)) return;
    setPickedId(hit.id);
    setInspector(true);
  };

  type LaterKey = PlaceKey | MapLetter | { type: "inspect-found"; id: string };
  const doesNow = useRef<(key: LaterKey) => void>(() => {});
  // What opened over the map while a letter waited has the keys now. The flags are the flags everywhere, unless the shell, a modal or a room's question covers the map.
  doesNow.current = (key) => {
    if (!mountedRef.current) return;
    if (key.type === "flag") {
      if (!(shellCovered || mapModal || rooms?.asks?.())) onPlacesKey(key);
      return;
    }
    if (covered || modalOpen || listing) return;
    if (key.type === "inspect-found") {
      const live = found?.hits.find((one) => one.id === key.id);
      if (live === undefined) return;
      if (inspectorOpen && live.id === picked?.id) setInspector(false);
      else inspectFound(live);
      return;
    }
    onPlacesKey(key);
  };
  /** The map takes `event`. A letter may wait a moment first (`lib/typed-ahead.ts`), and then does what it means there and then. */
  const takeKey = (event: globalThis.KeyboardEvent, key: LaterKey) =>
    onceSure(event, () => doesNow.current(key));

  const openContextMenu = (
    event: MouseEvent<HTMLElement>,
    label: string,
    entries: MapMenuState["entries"],
  ) => {
    if (wantsNativeContextMenu(event.target)) return;
    event.preventDefault();
    setContextMenu({ ...menuPoint(event), label, entries });
  };

  const openFoundMenu = (event: MouseEvent<HTMLElement>, hit: SearchHit) =>
    openContextMenu(event, `${hitTitle(hit)} actions`, (build) => build(menuTools()).found(hit));

  /** The answer that stands, asked again with some of its question changed. */
  const askAgain = (part: Partial<SearchQuestion>) => {
    if (found === null) return;
    const next = { ...found.question, ...part };
    // A query is run; words are asked by being there.
    if (next.how === "cypher") search.run(next, true);
    else search.change(next, { external: true });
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
  const openLink = file.first((link: GraphRiverLinkVm) => {
    if (frame === null || atlas === null || inspectedAt === null || link.collection == null) return;
    const own = (node: GraphRiverNodeVm) => atlas.idOf(inspectedAt.drive, node.id);
    const [source, holder] = [own(link.source), own(link.collection)];
    // Staying here, the links drawn go with the selection; a travel draws none anyway.
    const here = atlas.placesOf(frame.focus).some(({ id }) => id === link.collection?.id);
    if (here) {
      keepIncomingOf(source);
      search.end();
    } else {
      walk.leave();
      walk.toMap(holder);
    }
    setSelection({
      id: source,
      holder: here ? frame.focus : holder,
      node: { ...link.source, id: source },
    });
    if (!here) river.travel(holder, stoneDepth(frame, holder, true));
  });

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
      // It could not be read: then no field comes either, and what is typed is the map's again.
      if (river.going === null) filterThere.current?.();
      return;
    }
    travelFocus.current = null;
    const active = document.activeElement;
    if (filterThere.current) {
      filterThere.current = null;
      // Unless the person went on to write somewhere else meanwhile.
      if (!isTyping(active)) focusAfter.current = FILTER_FIELD;
      return;
    }
    if (active !== null && active !== document.body && active.isConnected) return;
    focusStone(frame.focus);
  }, [frame, selectedRow, river.going]);

  const closeFilter = () => {
    finder.clearSearch();
    setMapFilterOpen(false);
    if (current) focusAfter.current = stoneButton(current.node.id);
  };
  const onKeyDown = (event: KeyboardEvent<HTMLElement>) => {
    if (frame === null || event.defaultPrevented || file.owns(event.nativeEvent)) return;
    if (
      event.key === "Escape" &&
      room === null &&
      current &&
      !standing &&
      placeHere === null &&
      filtering &&
      activeTexts === null &&
      !selection?.connections &&
      !filed
    ) {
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
    // What the shell has over the corner is not the map's: Escape there leads out of it.
    if (target?.closest(".journey-corner") != null) return;
    // On the breadcrumb or Options, only the keys that mean one thing anywhere are the map's.
    if (
      target?.closest(".journey-topline") != null &&
      !isLetter(action) &&
      action.type !== "deselect"
    ) {
      return;
    }
    // What a view stands on is not walked unseen.
    if (room !== null && !isLetter(action)) {
      if (action.type !== "deselect") return;
      event.preventDefault();
      if (inspectorOpen) setInspector(false);
      else room.door.back();
      return;
    }
    // Enter opens the stone or selects the row it is on; on any other control it is that
    // control's own (Options, Retry…).
    const hitId = rowAt(target)?.dataset.row;
    if (found !== null && target !== null) {
      const result = found.hits.find((one) => one.id === hitId);
      if (
        answerStone?.onFoundKey(event, action.type, target, result, {
          picked,
          windowsOpen,
          inspectorOpen,
          frameFocus: frame?.focus,
          openWindow: shell?.openWindow,
          canOpen,
          canOpenFound,
          openFound,
          setPickedId,
          openViewer,
          newWindow,
          inspectFound: (hit) => takeKey(event.nativeEvent, { type: "inspect-found", id: hit.id }),
          endSearch: search.end,
          focusFound,
          setInspector,
        })
      ) {
        return;
      }
    }
    if (
      placeHere !== null &&
      target !== null &&
      feature?.onPlaceStoneKey(event, action.type, target, {
        map: mapRef.current,
        inspectorOpen,
        hasSaved: saved !== null,
        filed,
        setInspector,
        fileBack: () => file.door.current?.back(),
        toUnder: walk.toUnder,
      })
    ) {
      return;
    }
    const hit = hitId ? finder.results.hits.find((h) => h.node.id === hitId) : undefined;
    if (action.type === "open") {
      const stone = target?.dataset.stoneButton;
      const row = target?.dataset.row;
      if (target?.closest("[data-preview]")) return; // The preview's Open and Inspect are buttons.
      if (target !== null && stone !== undefined) {
        event.preventDefault();
        activate(stone, placeOf(target));
      } else if (row !== undefined) {
        event.preventDefault();
        if (hit) {
          if (hit.node.kind === "Collection") pick(hit);
          else if (row === selectedRow && canOpen(hit.node)) openViewer(hit.node, hit.path);
          else selectFile(row, hit.collection?.id ?? frame.focus, hit.node, hit.path);
        } else if (row === selectedRow && canOpen(rowOf(frame, row))) openViewer();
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
      if (leaf && leaf.node.kind !== "Collection" && canOpen(leaf.node)) {
        event.preventDefault();
        openViewer(leaf.node, leaf.path, "window");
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
    if (isLetter(action)) {
      takeKey(event.nativeEvent, action);
      return;
    }
    switch (action.type) {
      case "parent":
        if (frame.parent != null) activate(frame.parent, "parent");
        return;
      case "first-child": {
        const firstRight = map.querySelector<HTMLElement>(
          '[data-place="right"] [data-stone-button], [data-preview] button',
        );
        if (firstRight !== null) {
          firstRight.focus();
          return;
        }
        const firstFolder = map.querySelector<HTMLElement>(
          '[data-writing] .journey-face-row[data-tone="collection"] [data-row]',
        );
        if (firstFolder) firstFolder.focus();
        else focusStone(bankOf(frame, frame.focus)?.stones[0]);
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
        if (filed) {
          file.door.current?.back();
          return;
        }
        if (activeTexts !== null) {
          closeActiveTexts();
          return;
        }
        if (selection?.connections) return walk.goBack();
        setSelection(null);
        river.showIncoming(null);
        focusStone(frame.focus);
        return;
    }
  };

  /** The view's own keys outside the map: the search chord anywhere, the menu key, and I / Esc. */
  const onViewKeyDown = (event: KeyboardEvent<HTMLElement>) => {
    if (covered || mapModal) return;
    // The River view's own search, not the shell's palette (Flow C step 1), from an open file too; not under a question it asks.
    if (!event.defaultPrevented && isSearchChord(event.nativeEvent) && !underDialog()) {
      event.preventDefault();
      event.stopPropagation();
      searchRef.current?.open();
      return;
    }
    if (modalOpen || file.owns(event.nativeEvent)) return;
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
    const placesKey = placeKey(event.nativeEvent);
    if (placesKey !== null) {
      // A browser goes back on some of these by itself, and keeper's own views are on others.
      event.preventDefault();
      event.stopPropagation();
      takeKey(event.nativeEvent, placesKey);
      return;
    }
    if (event.isDefaultPrevented() || isTyping(event.target)) return;
    if (event.target instanceof Node && mapRef.current?.contains(event.target)) return;
    if (frame === null || event.ctrlKey || event.metaKey || event.altKey) return;
    const action = keyAction(event.key, { ctrl: false, meta: false, alt: false });
    if (action?.type === "deselect" && inspectorOpen) {
      event.preventDefault();
      setInspector(false);
      focusStone(frame.focus);
    } else if (action !== null && isLetter(action)) {
      event.preventDefault();
      takeKey(event.nativeEvent, action);
    }
  };

  const hasDesktopCompanion =
    shell?.conversation?.ask !== undefined || shell?.conversation?.aboutSection !== undefined;
  const askAvailable = useCanAskAbout(shell?.conversation);
  const askHandoff = usePressed(
    hasDesktopCompanion ? ASK_HANDOFF : null,
    shell?.conversation?.ask !== undefined && askAvailable,
    { refuse: NEVER },
  );
  const linuxAskShortcuts =
    !detached && askAvailable && (shell?.conversation?.linuxShortcuts?.() ?? false);
  const authSig = `${(atlas?.drives ?? []).map((d) => `${d.server}\0${d.domain}`).join("\n")}\x1f${shell?.conversation?.localEnvironment() ?? ""}`;
  const authRef = useRef({ gen: 0, sig: authSig, conv: shell?.conversation });
  if (authRef.current.sig !== authSig || authRef.current.conv !== shell?.conversation) {
    authRef.current = { gen: authRef.current.gen + 1, sig: authSig, conv: shell?.conversation };
  }
  useEffect(() => {
    if (!hasDesktopCompanion) return;
    const bump = () => {
      authRef.current.gen += 1;
    };
    const offs = [
      accountsStore.subscribe((now, before) => now.accounts !== before.accounts && bump()),
      accountStore.subscribe((now, before) => now.vm !== before.vm && bump()),
      shellRegistryStore.subscribe((now, before) => now.registry !== before.registry && bump()),
      shell?.conversation?.subscribeAvailability?.(bump),
    ];
    addEventListener("keeper:drives-changed", bump);
    return () => {
      for (const off of offs) off?.();
      removeEventListener("keeper:drives-changed", bump);
    };
  }, [hasDesktopCompanion, shell?.conversation]);
  const inspectorChoice = useMemo(
    () => ({ nodeId: inspected, at: inspectedAt, open: inspectorOpen }),
    [inspected, inspectedAt, inspectorOpen],
  );

  const askLiveRef = useRef<AskLiveContext>(null as unknown as AskLiveContext);
  askLiveRef.current = {
    client,
    viewEl: viewRef.current,
    mapEl: mapRef.current,
    atlas,
    frame,
    hidden: shown.hidden,
    current,
    finderHits: finder.results.hits,
    selection,
    crumbs: [],
    lastCrumb: null,
    onPlace,
    standing,
    found,
    picked,
    placeHere,
    inFolder: places.inFolder,
    filed,
    openLeaf,
    rawFile,
    fileOwns: file.owns,
    ticket: walk.ticket,
    press: walk.press,
    authorityGen: () => authRef.current.gen,
    getLink: places.links.proof,
    readLink: places.links.read,
    isFrameDriveFresh: river.isFrameDriveFresh,
    isMenuRestoring: () => menuRestoringRef.current,
    openViewer,
    shell,
    detached,
    linuxAskShortcuts,
    covered,
    mapModal,
    room,
    hasRooms: rooms !== null,
    searchUnfolded: search.unfolded,
    contextMenuOpen: contextMenu !== null,
    pinningReplacing: pinning.replacing !== null,
    relatedOpen: relatedValid,
    inspectorOpen,
    inspected,
    inspectedAt,
    inspector,
    ofNode,
    inspectorFull,
  };
  const askHost = useMemo(
    () => ({ mounted: mountedRef, live: askLiveRef, refuse: setRefusal }),
    [],
  );
  const restoreHost = useMemo(
    () => ({
      setInspectIn,
      setInspectorFull,
      setInspectorOpen,
      setFocusAfter: (selector: string) => {
        focusAfter.current = selector;
      },
      inspectorFoldSelector: INSPECTOR_FOLD,
    }),
    [],
  );
  const prevOnPlaceRef = useRef(onPlace);
  useEffect(() => askHandoff?.watchReturn(askLiveRef, restoreHost), [askHandoff, restoreHost]);
  useEffect(() => {
    const prev = prevOnPlaceRef.current;
    prevOnPlaceRef.current = onPlace;
    if (prev !== onPlace) askHandoff?.onPlaceLeft(prev, onPlace, askLiveRef.current, restoreHost);
  }, [askHandoff, onPlace, restoreHost]);

  const openLeafKey = leafKeyOf(openLeaf);
  const currentTicket = walk.ticket();
  // biome-ignore lint/correctness/useExhaustiveDependencies: cancel queued Ask and prune stale file approval on visit/target/access shift (not on ASK_HANDOFF load).
  useEffect(() => {
    cancelPendingAskRef.current?.();
    ASK_HANDOFF.get()?.pruneFileApproval(currentTicket, openLeaf, rawFile.door.current);
  }, [
    currentTicket,
    focusedId,
    onPlace,
    standing,
    filed,
    openLeafKey,
    selectedRow,
    pickedId,
    inspectIn,
    inspectorOpen,
    askAvailable,
    room,
    covered,
    modalOpen,
  ]);

  const queueAsk = (source: AskSource, options?: AskLaunchOptions) => {
    if (source.kind === "none") return;
    if (source.kind === "refuse") return setRefusal(source.sentence);
    const fromMenu = options?.fromMenu === true || document.activeElement?.closest(MENU) !== null;
    const menuRestore = fromMenu ? menuRestoreTarget() : null;
    const nextOptions = fromMenu ? { ...options, fromMenu: true, menuRestore } : options;
    const handoff = ASK_HANDOFF.get();
    if (handoff !== null) {
      handoff.launchAsk(source, askHost, cancelPendingAskRef, nextOptions);
      return;
    }
    const live = askLiveRef.current;
    const activationKey = fromMenu && nextOptions?.keyboard ? nextOptions.activationKey : undefined;
    const cold: ColdAskPress = {
      actionId: nextAskActionId(),
      source,
      options: nextOptions,
      startTicket: live.ticket(),
      startAuthorityGen: live.authorityGen(),
      startFocus: live.frame?.focus ?? null,
      startPlace: live.onPlace,
      startStanding: live.standing,
      startFiled: live.filed,
      startLeafKey: leafKeyOf(live.openLeaf),
      startLeafEditVersion: live.filed ? (live.rawFile.door.current?.editVersion() ?? null) : null,
      startActive: document.activeElement,
      menuRestore,
      activationKey,
    };
    cancelPendingAskRef.current?.();
    const ac = new AbortController();
    const keyAc = activationKey ? new AbortController() : null;
    let gone = false;
    const stop = () => {
      ac.abort();
      keyAc?.abort();
      if (cancelPendingAskRef.current === cancel) cancelPendingAskRef.current = null;
    };
    const cancel = () => {
      gone = true;
      stop();
    };
    const isRestore = (t: EventTarget | null): t is HTMLElement =>
      cold.menuRestore != null && t === cold.menuRestore && menuRestoringRef.current;
    const sig = { signal: ac.signal };
    const cap = { capture: true, signal: ac.signal };
    addEventListener("blur", cancel, sig);
    document.addEventListener(
      "visibilitychange",
      () => document.visibilityState !== "visible" && cancel(),
      sig,
    );
    document.addEventListener(
      "focusin",
      (e) => {
        if (isRestore(e.target)) {
          cold.startActive = e.target;
          cold.menuRestore = null;
        } else if (e.target !== cold.startActive) cancel();
      },
      cap,
    );
    document.addEventListener(
      "focusout",
      (e) => {
        const next = e.relatedTarget;
        if (
          next !== null
            ? !isRestore(next) && next !== cold.startActive
            : !(fromMenu && (cold.menuRestore !== null || cold.startActive?.closest(MENU))) &&
              cold.startActive?.isConnected &&
              e.target === cold.startActive
        )
          cancel();
      },
      cap,
    );
    if (keyAc && activationKey) {
      const kCap = { capture: true, signal: keyAc.signal };
      const sameKey = (e: globalThis.KeyboardEvent) =>
        e.key === activationKey ||
        (activationKey === " " && e.code === "Space") ||
        (activationKey === "Enter" && (e.code === "Enter" || e.code === "NumpadEnter"));
      addEventListener(
        "keydown",
        (e) => {
          if (e.repeat && sameKey(e)) {
            e.preventDefault();
            e.stopPropagation();
          }
        },
        kCap,
      );
      addEventListener(
        "keyup",
        (e) => {
          if (sameKey(e)) {
            cold.activationKey = undefined;
            keyAc.abort();
          }
        },
        kCap,
      );
    }
    cancelPendingAskRef.current = cancel;
    const stillValid = () => {
      stop();
      const now = askLiveRef.current;
      return (
        !gone &&
        mountedRef.current &&
        document.visibilityState === "visible" &&
        document.hasFocus() &&
        now.ticket() === cold.startTicket &&
        now.authorityGen() === cold.startAuthorityGen
      );
    };
    void ASK_HANDOFF.load().then(
      () => stillValid() && ASK_HANDOFF.get()?.launchColdAsk(cold, askHost, cancelPendingAskRef),
      () => {
        logFailure("journey.askAbout.handoff")(
          Object.assign(new Error("handoff_load_failed"), { stack: undefined }),
        );
        if (stillValid()) setRefusal("The conversation did not open.");
      },
    );
  };

  const askFor = (node: Pick<GraphRiverNodeVm, "id" | "title">) =>
    askAvailable && askHandoff !== null
      ? askHandoff.askForNode(node, askHost, cancelPendingAskRef)
      : null;

  // With nothing focused a key goes to the page, not to the map: the places' keys are heard there too
  // while River is on screen, before keeper's own views hear them (Alt 1 to 5 are theirs on Linux).
  // Linux `Alt+A` is also owned here (story 3.4), before the body-only restriction.
  const fromNowhere = useRef<(event: globalThis.KeyboardEvent) => void>(() => {});
  fromNowhere.current = (event) => {
    if (shellCovered || underDialog()) return;

    const key = placeKey(event);
    // While the list of places stands the flags alone are the map's: every other key is the list's (`places-list.tsx`).
    if (listing && key?.type !== "flag") return;
    if (ASK_HANDOFF.get()?.handleRiverAltA(event, askHost, cancelPendingAskRef)) return;
    if (key === null) return;
    const { target } = event;
    // The flags are the flags everywhere while River stands (map, room, sidebar/banners, and
    // non-editing open files in stone or full screen); every other place key keeps its own bounds.
    const inRoom = room !== null && (room.covered || file.owns(event));
    if (key.type === "flag") {
      // Under the view a dialog may wait on the map: the key leads out to it, and the flag waits for the answer.
      const asked = rooms?.asks?.() === true;
      if (asked) {
        event.preventDefault();
        event.stopPropagation();
      }
      if (asked || mapModal) return;
    } else {
      if (inRoom || covered || modalOpen) return;
      if (target !== document.body && target !== document.documentElement) return;
      if (file.owns(event)) return;
    }
    event.preventDefault();
    event.stopPropagation();
    takeKey(event, key);
  };
  useEffect(() => {
    const hear = (event: globalThis.KeyboardEvent) => fromNowhere.current(event);
    window.addEventListener("keydown", hear, true);
    return () => window.removeEventListener("keydown", hear, true);
  }, []);

  /** Read again what could not be read: an opened link's note is still to be selected there. */
  const retryRead = () => {
    if (openedNode.current !== null) openedNode.current.failures = failures();
    river.retry();
  };
  /** Read the map, its lists and the inspector again after a change. */
  const refresh = (here?: boolean) => {
    river.retry(here);
    finder.refresh();
    inspector.current?.retry();
  };
  /** Follow a rename or a delete; whether the map travelled off a stone that is gone. */
  const settleOutcome = (
    outcome: Exclude<JourneyActionOutcome, { kind: "added" | "ruled" }>,
  ): boolean => {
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
    walk.forget(
      ({ request, row, file }) =>
        request.focus?.split("+").includes(outcome.nodeId) === true ||
        row?.id === outcome.nodeId ||
        (file && (file.found ?? file).node.id) === outcome.nodeId,
    );
    const at = frame.path.findIndex((crumb) => crumb.id === outcome.nodeId);
    if (at <= 0) return false;
    setSelection(null);
    atlas.forget();
    river.travel(frame.path[at - 1].id, at);
    return true;
  };

  // Something new goes to a stone's folder in a drive, and a rename or a delete to one drive's node:
  // the dialog asks which when there are several.
  const createIn = (
    kind: "create-file" | "add-files" | "create-folder" | "add-page",
    node: GraphRiverNodeVm,
    address?: string,
    places?: readonly Place[],
  ) =>
    setActionDialog({
      kind,
      parentId: node.id,
      parentTitle: node.title,
      places: places ?? (atlas === null ? [] : onMap(atlas.foldersOf(node.id))),
      ...(address === undefined ? {} : { address }),
    });
  /** An address was added, which one press takes back; or its address stood there, and that node is shown. */
  const settleAdded = async ({ page, drive, done, pendingSentence }: AddedOutcome) => {
    const { nodeId, stood, sentence } = page;
    if (!stood) {
      refresh();
      setRefusal(null);
      setTopics(done);
      return;
    }
    const asked = walk.press();
    const state =
      nodeId === null ? "gone" : await places.links.read(nodeLink(drive.domain, nodeId));
    if (asked !== walk.ticket()) return;
    setTopics(null);
    if (typeof state !== "string") goNode(state);
    setRefusal(state === "gone" ? pendingSentence : sentence);
  };

  const change = (
    kind: "rename" | "delete" | "leave-out" | "rules" | "export",
    node: GraphRiverNodeVm,
    places?: readonly Place[],
  ) => {
    const at = places ?? (atlas === null ? [] : onMap(atlas.placesOf(node.id)));
    setActionDialog(
      kind === "rename"
        ? { kind, node, currentName: node.title, places: at }
        : { kind, node, places: at },
    );
  };

  // 0.14.2 E04-REQ-08: right-click context menus on every surface of River Journey.
  /** Opened for `only`, the drive the inspector shows, or for each drive that has the place. */
  const writeRules = (node: GraphRiverNodeVm, only?: Place) => {
    const at = atlas === null ? [] : onMap(atlas.rulesOf(node.id));
    const here = only === undefined ? at : at.filter(({ drive }) => drive === only.drive);
    change("rules", node, here);
  };
  const menuTools = () => ({
    atlas,
    frame,
    current,
    client,
    shell,
    onMap,
    places,
    river,
    windowsOpen,
    fileWindowsOpen,
    openInWindowDefault,
    canOpen,
    openViewer,
    newWindow,
    jump,
    activate,
    selectFile,
    pick,
    startFilter,
    createIn,
    change,
    writeRules,
    pinOf,
    pinning,
    goFlag,
    openActionDialog: setActionDialog,
    refuse: setRefusal,
    askTopic: (asked: TopicAsk) => setTopics({ ...asked, from: beforeMenu.current }),
    setInspector,
    inspectorOpen,
    ambience,
    talk,
    room,
    askBeside,
    goPlace,
    within,
    searchChord,
    canOpenFound,
    openFound,
    inspectFound,
    showOnMap,
    pickFound,
    askAgain,
    askNode: (
      resolution: AskNodeResolution,
      opts?: { keyboard?: boolean; activationKey?: string },
    ) => queueAsk(resolution, { ...opts, fromMenu: true }),
    inspectorChoice,
    linuxAskShortcuts,
    openSearch: () => searchRef.current?.open(),
    inspectStone: () => {
      setSelection(null);
      setPickedId(null);
      setInspector(true);
    },
    filterStone: (id: string, place: StonePlace, here: boolean) => {
      finder.setScope("collection");
      if (here) return startFilter();
      activate(id, place, true);
    },
  });
  const openStoneContextMenu = (
    event: MouseEvent<HTMLElement>,
    stone: GraphRiverStoneVm,
    place: StonePlace,
  ) =>
    openContextMenu(event, `${stone.node.title} actions`, (build) =>
      build(menuTools()).stone(stone, place),
    );

  /** Which variants there are, under the number that says how many. */
  const openVariants = async (button: HTMLButtonElement, hit: FinderHit) => {
    const label = `Variants of ${hit.node.title}`;
    if (contextMenu?.label === label) return openButtonMenu(button, label, []);
    const asked = walk.press();
    if (!(await came(VARIANT_ENTRIES, setRefusal)) || atlas === null) return;
    const entries =
      (await VARIANT_ENTRIES.get()?.variantEntriesThere(
        client,
        atlas,
        onMap,
        hit,
        openViewer,
        shell === undefined || !mayChange
          ? undefined
          : (at) => setActionDialog({ kind: "variant", node: hit.node, places: at }),
      )) ?? [];
    if (asked === walk.ticket() && button.isConnected) openButtonMenu(button, label, entries);
  };

  const openRowContextMenu = (
    event: MouseEvent<HTMLElement>,
    node: GraphRiverNodeVm,
    stoneId: string,
    hit?: FinderHit,
  ) =>
    openContextMenu(event, `${node.title} actions`, (build) =>
      build(menuTools()).row(node, stoneId, hit),
    );

  const openCrumbContextMenu = (
    event: MouseEvent<HTMLElement>,
    node: GraphRiverNodeVm,
    crumbDepth: number,
  ) =>
    openContextMenu(event, `${node.title} actions`, (build) =>
      build(menuTools()).crumb(node, crumbDepth),
    );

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
    const onFeature =
      !button &&
      placeHere !== null &&
      event.target instanceof Element &&
      event.target.closest("[data-place-stone], [data-place-link]") !== null;
    if (onFeature) {
      // What can be done there is on the stone; the map's own menu is about its folders.
      setContextMenu({
        x,
        y,
        label: `${placeHere.title} actions`,
        entries: (build) => build(menuTools()).pinEntry(pinnable(false)),
      });
      return;
    }
    const anchor = button?.getBoundingClientRect();
    button?.focus();
    setContextMenu({
      trigger: button,
      x: anchor?.left ?? x,
      y: anchor ? anchor.bottom + 6 : y,
      label: OPTIONS,
      entries: (build) => build(menuTools()).options(standing ? null : (selection?.node ?? null)),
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
    // A stone reached by one drive's id is the whole stone's once its frame lands.
    frame === null || selection === null || !sameFocus(selection.holder, frame.focus)
      ? null
      : (rowOf(frame, selection.id) ?? selection.node);
  // A feature's own stone is at the top of the map, beside the drives' folders.
  const above = filed && openLeaf !== null ? openLeaf.path : [];
  // So is a view of keeper's, whatever stands under it.
  const named = room ?? placeHere;
  const crumbs =
    room === null && above.length > 0 && above[above.length - 1].id !== frame?.focus
      ? above
      : named === null
        ? path
        : path.slice(0, 1);
  const lastCrumb =
    room === null && filed && openLeaf !== null
      ? openLeaf.node
      : named === null
        ? row
        : { ...PLACE_STONE_VM.node, title: named.title };
  askLiveRef.current.crumbs = crumbs;
  askLiveRef.current.lastCrumb = lastCrumb;
  const listOn = (rock?: Rect) =>
    PlacesList === null ? (
      <p className="places-waits" role="status" data-over-view="" style={rock}>
        Opening Places…
      </p>
    ) : (
      <PlacesList
        places={places.byId}
        map={{
          rock,
          Glyph: PlaceGlyph,
          List: FaceList,
          room,
          standing: onPlace,
          turn: `${walk.ticket()} ${search.unfolded} ${room?.view}`,
          leaving: leaveList,
        }}
        onClose={() => setListing(false)}
      />
    );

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
        onKeyDownCapture={wentOn}
        onPointerDownCapture={wentOn}
        onKeyDown={onViewKeyDown}
        onMouseUp={(event) => {
          const step = modalOpen ? null : pointerStep(event.nativeEvent);
          if (step === null) return;
          event.preventDefault();
          event.stopPropagation();
          onPlacesKey(step);
        }}
        // A press gives a button no focus in a Mac's webview.
        onPointerDown={(event) => goneTo(event.target)}
        onFocus={(event) => {
          if (
            event.target.closest(MENU) !== null &&
            (!held.current?.isConnected || held.current.closest(MENU) === null)
          ) {
            beforeMenu.current = held.current?.isConnected ? held.current : null;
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
          <div
            role="alert"
            className="journey-error"
            inert={modalOpen}
            aria-hidden={filesOver || undefined}
          >
            <p>{refusal}</p>
            <button type="button" className="journey-error-retry" onClick={() => setRefusal(null)}>
              Dismiss
            </button>
          </div>
        )}
        {places.doc !== null && (
          <PinnedLine
            title={pinning.pinnedNow?.title ?? null}
            inert={modalOpen}
            onGiveFlag={() => {
              if (pinning.pinnedNow === null) return;
              void giveFlag(pinning.pinnedNow, standing ? FOUND_STONE : RIVER_HOME);
            }}
            onDismiss={() => {
              pinning.cancel();
              focusAfter.current = standing ? FOUND_STONE : RIVER_HOME;
            }}
          />
        )}
        {/* While the file workspace or a modal stands over the map, the map behind it is inert. */}
        {error !== null && (
          <div
            role="alert"
            className="journey-error"
            inert={modalOpen}
            aria-hidden={filesOver || undefined}
          >
            <p>{error}</p>
            <button type="button" className="journey-error-retry" onClick={retryRead}>
              Retry
            </button>
          </div>
        )}
        {TopicDialog !== null && topics !== null && (
          <TopicDialog
            state={topics}
            client={client}
            onState={setTopics}
            onChanged={() => refresh()}
            onRefused={setRefusal}
          />
        )}
        <div className="journey-body" inert={modalOpen} aria-hidden={filesOver || undefined}>
          <div className="journey-map-shell" {...files.handlers}>
            <nav
              ref={mapRef}
              className="journey-map"
              aria-label={`River map, ${pathLabel(path, mapName)}`}
              aria-busy={status === "loading" || going !== null}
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
                // What is picked on the stone under a view or under the list of places stays picked.
                if (room !== null || listing) return;
                // The map's own selection waits for the search to end.
                if (standing) {
                  if (onScenery(event.target)) setPickedId(null);
                  return;
                }
                if (
                  selectedRow !== null &&
                  !selection?.connections &&
                  !filed &&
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
                <VisitControls
                  back={walk.back}
                  forward={walk.forward}
                  onBack={walk.goBack}
                  onForward={walk.goForward}
                  unfold={waysBack?.waysBack({
                    port,
                    atlas,
                    walk,
                    places,
                    search,
                    menu: contextMenu,
                    openButtonMenu,
                    goTarget,
                    askFrom,
                    setRefusal,
                    setHistory,
                    fileOpened,
                  })}
                />
                <Breadcrumb
                  path={crumbs}
                  row={lastCrumb}
                  domain={mapName}
                  noDrive={status === "no-domain"}
                  onJump={jump}
                  onCrumbContextMenu={openCrumbContextMenu}
                />
                {listPart !== null && (
                  <button
                    type="button"
                    className="journey-places"
                    id="journey-places"
                    aria-labelledby="journey-places journey-places-need"
                    aria-expanded={listing}
                    // Pressed with a mouse it leaves the cursor where it was, for the way back.
                    onMouseDown={(event) => search.unfolded || event.preventDefault()}
                    onClick={() => setListing(!listing)}
                  >
                    Places
                    <ChevronDown className="size-4" aria-hidden />
                  </button>
                )}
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
                  atlas={atlas}
                  hidden={shown.hidden}
                  commands={shell?.commands}
                  saved={{ places, go: goCommand }}
                  onOpenPlace={(id) => void goPlace(id)}
                  onTyping={() => {
                    openedNode.current = null;
                  }}
                  onLeave={leaveBar}
                />
                {shell?.Line && <shell.Line />}
                <button
                  type="button"
                  className="journey-map-options"
                  aria-describedby="journey-options-need"
                  aria-haspopup="menu"
                  aria-expanded={contextMenu?.label === OPTIONS}
                  onClick={openMapContextMenu}
                >
                  <MoreHorizontal className="size-4" aria-hidden />
                  <span>Options</span>
                </button>
              </div>
              {shell?.Corner !== undefined && (
                <shell.Corner
                  drives={mapDrives.map(({ domain }) => domain)}
                  at={(current === null || (atlas?.several && atlas.isRoot(current.node.id))
                    ? []
                    : onMap(atlas?.placesOf(current.node.id) ?? [])
                  ).map(({ drive: { server, domain }, id: node }) => ({ server, domain, node }))}
                  onRefuse={setRefusal}
                />
              )}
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
                  onRetry={mapName === null ? undefined : () => river.retry()}
                  settings={!detached}
                />
              )}
              {(frame === null ? status === "loading" || status === "failed" : !arrived) && (
                <div className="journey-stage" data-landscape="bend">
                  <Landscape id="bend" />
                  {frame === null && status === "loading" && (
                    <div className="journey-skeleton">
                      <span className="sr-only">Reading the river map…</span>
                      <span className="journey-skeleton-line" aria-hidden />
                      <span className="journey-skeleton-line journey-skeleton-short" aria-hidden />
                    </div>
                  )}
                </div>
              )}
              {/* There is no rock without a drive, and `Places` leads on all the same. */}
              {frame === null && listing && listOn()}
              {frame !== null && (
                <JourneyMap
                  connections={Connections}
                  subject={selection}
                  livePosition={liveConnections}
                  onLinks={(hit) => {
                    walk.leave(hit.node.id);
                    keepIncomingOf(null);
                    setSelection({
                      id: hit.node.id,
                      holder: hit.collection?.id ?? frame.focus,
                      node: hit.node,
                      path: hit.path,
                      connections: { offset: 0 },
                    });
                  }}
                  onVisit={(hit) => goNode({ hit })}
                  onPosition={(connections) => {
                    const cur = selectionRef.current;
                    if (!cur) return;
                    const prev = cur.connections;
                    if (prev !== undefined) {
                      // Publish the complete position synchronously before scheduling any semantic
                      // state update so a batched Back/Forward/leave in the same turn captures it.
                      connectionsScroll.current = { owner: prev, position: connections };
                      if (
                        prev.group === connections.group &&
                        prev.offset === connections.offset &&
                        prev.edge === connections.edge
                      ) {
                        return;
                      }
                    }
                    setSelection({ ...cur, connections });
                  }}
                  onSelectionRows={pairing ? updateJourneyRows : undefined}
                  frame={frame}
                  atlas={atlas}
                  found={found}
                  search={search}
                  mapDrives={mapDrives}
                  sunk={search.unfolded && (found === null || cypher || roomHere !== null)}
                  picked={picked?.id ?? null}
                  canOpenFound={canOpenFound}
                  onPickFound={(hit) => {
                    if (hit.placed?.node.kind === "Collection") openFound(hit);
                    else files.press(hit.id, () => setPickedId(hit.id));
                  }}
                  onOpenFound={openFound}
                  onFoundMenu={openFoundMenu}
                  onButtonMenu={openButtonMenu}
                  menuOpen={contextMenu?.label ?? null}
                  onAsk={askAgain}
                  onLeaveFound={() => searchRef.current?.focus()}
                  // The previous folder must not finish the destination's reveal while it loads.
                  reveal={shown.focus === river.asked.focus ? reveal : null}
                  onRevealed={onRevealed}
                  revealFound={barOpen ? null : revealFound}
                  onRevealedFound={onRevealedFound}
                  selectedRow={selectedRow}
                  flags={places.flags}
                  pins={flagIds.includes(PINS_PLACE) ? undefined : places.byId.get(PINS_PLACE)}
                  ties={ties}
                  onFlag={goFlag}
                  onFlagReading={(slot) =>
                    goFlag(slot, places.flags[slot]?.reading.onlyFresh === true)
                  }
                  onFlagMenu={openFlagMenu}
                  place={placeHere}
                  answerStone={answerStone}
                  feature={feature}
                  onlyFresh={walk.standing?.onlyFresh ?? false}
                  onOnlyFresh={walk.setOnlyFresh}
                  placeKept={placeKept.current}
                  onPlaceKept={keepPlace}
                  onTarget={(target) => goTarget(target, placeRow.current)}
                  onNeighbour={(target) => goTarget(target)}
                  onPlaceRow={(id) => {
                    placeRow.current = id;
                    walk.settle();
                  }}
                  pin={
                    standing
                      ? replaceFlag || keepControl || null
                      : placeHere !== null
                        ? replaceFlag || pinControl
                        : pinControl
                  }
                  news={
                    fresh.count > 0 &&
                    answered !== null &&
                    answerStone !== null && (
                      <answerStone.FreshSwitch fresh={fresh} all={answered.count} />
                    )
                  }
                  strip={
                    <>
                      {placeHere === null && replaceFlag}
                      {waitingTexts.length > 0 && (
                        <div className="place-strip" data-folder-texts-bar="">
                          {waitingTexts.map(({ server, domain, id, title, count }) => (
                            <button
                              key={`${server}\0${domain}\0${id}`}
                              type="button"
                              className="place-stone-act"
                              data-folder-texts-btn={`${server}\u001f${domain}\u001f${id}`}
                              onClick={() => openFolderTexts({ server, domain, folder: id, title })}
                            >
                              <span className="place-stone-act-label">
                                {proposedTextsBarLabel(
                                  count,
                                  waitingTexts.length > 1 ? domain : undefined,
                                )}
                              </span>
                              <PlaceGlyph icon="arrow" className="place-stone-act-icon" />
                            </button>
                          ))}
                        </div>
                      )}
                      {spoken.length > 0 && (
                        <div className="place-strip" data-spoken-strip="">
                          {spoken.map((tie) => {
                            const hasItems = (tie.items?.length ?? 0) > 0;
                            const key = hasItems
                              ? `${tie.link}\0${tie.verb}`
                              : `${tie.link}\0${tie.verb}\0${tie.says ?? ""}`;
                            const expanded = hasItems && openSpokenKey === key;
                            return (
                              <div key={key} className="place-strip-spoken">
                                <button
                                  ref={(el) => {
                                    if (el === null) {
                                      spokenToggleRefs.current.delete(key);
                                    } else {
                                      spokenToggleRefs.current.set(key, el);
                                    }
                                  }}
                                  type="button"
                                  className="place-stone-act"
                                  aria-expanded={hasItems ? expanded : undefined}
                                  onClick={() => {
                                    if (hasItems) {
                                      setSpokenRefusal(null);
                                      setOpenSpokenKey((prev) => (prev === key ? null : key));
                                    } else {
                                      tie.run?.();
                                    }
                                  }}
                                >
                                  <span className="place-stone-act-label">{tie.says}</span>
                                  <PlaceGlyph icon="arrow" className="place-stone-act-icon" />
                                </button>
                                {expanded && tie.items !== undefined && (
                                  // biome-ignore lint/a11y/noStaticElementInteractions: Escape collapses the open inline list on the folder stone.
                                  <div
                                    className="place-strip-spoken-panel"
                                    onKeyDown={(event) => {
                                      if (event.key !== "Escape" || event.defaultPrevented) return;
                                      event.preventDefault();
                                      event.stopPropagation();
                                      setOpenSpokenKey(null);
                                      spokenToggleRefs.current.get(key)?.focus();
                                    }}
                                  >
                                    <ul
                                      aria-label={tie.says}
                                      className="place-strip-spoken-list"
                                      data-spoken-list=""
                                    >
                                      {tie.items.map((item) => (
                                        <li key={item.id} className="place-strip-spoken-item">
                                          <div className="place-strip-spoken-words">
                                            <span className="place-strip-spoken-path">
                                              {item.title}
                                            </span>
                                            <span className="place-strip-spoken-detail">
                                              {item.detail}
                                            </span>
                                            {spokenRefusal?.item === item.id && (
                                              <p role="alert" className="place-stone-refusal">
                                                {spokenRefusal.text}
                                              </p>
                                            )}
                                          </div>
                                          <button
                                            type="button"
                                            className="place-stone-act"
                                            disabled={busySpokenItem === item.id}
                                            aria-label={`${item.actLabel}: ${item.title}`}
                                            onClick={() => {
                                              setSpokenRefusal(null);
                                              setBusySpokenItem(item.id);
                                              void item
                                                .run()
                                                .then(
                                                  (why) => {
                                                    if (why !== null) {
                                                      setSpokenRefusal({
                                                        item: item.id,
                                                        text: why,
                                                      });
                                                    }
                                                  },
                                                  (raw: unknown) => {
                                                    logFailure("river.spokenItem")(raw);
                                                    setSpokenRefusal({
                                                      item: item.id,
                                                      text: "That did not work. Try again.",
                                                    });
                                                  },
                                                )
                                                .finally(() => {
                                                  setBusySpokenItem((cur) =>
                                                    cur === item.id ? null : cur,
                                                  );
                                                });
                                            }}
                                          >
                                            <span className="place-stone-act-label">
                                              {item.actLabel}
                                            </span>
                                          </button>
                                        </li>
                                      ))}
                                    </ul>
                                  </div>
                                )}
                              </div>
                            );
                          })}
                        </div>
                      )}
                      {feature !== null && places.inFolder !== null && (
                        <feature.PlaceStrip
                          // Of other drives it is another strip: what an act there was refused goes with it.
                          key={[places.inFolder.id, ...shown.hidden].join()}
                          place={places.inFolder}
                          pin={null}
                          onTarget={(target) => goTarget(target)}
                          driveOf={(at) => driveNamed(atlas, at)}
                          onAll={() => void goPlace(places.inFolder?.id ?? "", { own: true })}
                        />
                      )}
                    </>
                  }
                  bare={
                    feature !== null && places.inFolder !== null
                      ? (at) => {
                          const here = places.inFolder as PlaceVm;
                          return (
                            <feature.FolderRows
                              {...at}
                              key={here.id}
                              place={here}
                              whole={places.byId.get(here.id)}
                              driveOf={(d) => driveNamed(atlas, d)}
                              onTarget={goTarget}
                            />
                          );
                        }
                      : undefined
                  }
                  review={
                    activeTexts !== null &&
                    shell?.folderTexts !== undefined &&
                    FolderTextsHost !== null ? (
                      <FolderTextsHost
                        key={`${activeTexts.server}\0${activeTexts.domain}\0${activeTexts.folder}`}
                        load={shell.folderTexts}
                        at={activeTexts}
                        onClose={closeActiveTexts}
                        several={(atlas?.drives.length ?? 0) > 1}
                        onChanged={() => refresh(true)}
                      />
                    ) : null
                  }
                  stripped={
                    placeHere === null &&
                    ((feature !== null && places.inFolder !== null) ||
                      waitingTexts.length > 0 ||
                      spoken.length > 0 ||
                      replaceFlag !== false)
                  }
                  cameFrom={
                    (placeHere === null && !standing) || walk.backTo === "map" ? null : walked.back
                  }
                  onCameFrom={walk.goBack}
                  returnedTo={walk.returnedTo}
                  tops={tops}
                  freshLinks={fresh.links}
                  onBankShown={river.setBankShown}
                  onEdgeName={standing ? undefined : onEdgeName}
                  talk={
                    talkPort === undefined
                      ? null
                      : {
                          port: talkPort,
                          about,
                          pinned: shell?.commands?.pinnedCompanion,
                          // Includes room?.covered === true via modalOpen.
                          covered: modalOpen || listing,
                          onState: setTalk,
                          refuse: setRefusal,
                        }
                  }
                  talkOpen={talk?.open === true}
                  filed={filed}
                  onFace={file.setFace}
                  room={roomHere}
                  hideMultiRocks={fileWay > 0 || listing}
                  list={listing ? listOn : null}
                  onAskBeside={setAskBeside}
                  edgeTitle={edgeTitle}
                  onActivate={activate}
                  onSelectRow={(id, stone) =>
                    // A link to this place may come from a folder: that row is no file.
                    (rowOf(frame, id)?.kind === "Collection" ? selectFile : pressFile)(id, stone)
                  }
                  onOpenRow={openViewer}
                  onStoneContextMenu={openStoneContextMenu}
                  onRowContextMenu={openRowContextMenu}
                  onVariants={(button, hit) => void openVariants(button, hit)}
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
                  windowsOpen={
                    shell === undefined
                      ? false
                      : fileWindowsOpen && openInWindowDefault
                        ? "desktop"
                        : "mobile"
                  }
                  onInspectHit={(hit) => {
                    selectFile(hit.node.id, hit.collection?.id ?? frame.focus, hit.node, hit.path);
                    setInspector(true);
                  }}
                  onPickHit={(hit) =>
                    hit.node.kind === "Collection"
                      ? pick(hit)
                      : pressFile(
                          hit.node.id,
                          hit.collection?.id ?? frame.focus,
                          hit.node,
                          hit.path,
                        )
                  }
                  onPagePress={shell?.keeperbook && pagePress}
                  touch={shell?.touch === true}
                  {...(mayChange && {
                    onNewFile: (stone: GraphRiverStoneVm) => createIn("create-file", stone.node),
                    onNewFolder: (stone: GraphRiverStoneVm) =>
                      createIn("create-folder", stone.node),
                  })}
                  askFor={askFor}
                  bankOffset={river.bankOffset}
                  bankCache={river.bankCache}
                  revealed={shown.minPriority === "low"}
                  onTurnPage={river.turnPage}
                  onScrollBank={river.scrollBank}
                  onSetBankOffset={river.setBankOffset}
                  onReveal={river.reveal}
                />
              )}
            </nav>
            {answerStone !== null && inspectorOpen && picked !== null && picked.placed === null && (
              <answerStone.FileInspector
                pressed={files.pressed}
                bank={river}
                hit={picked}
                canOpen={canOpenFound(picked)}
                onOpen={() => openFound(picked)}
                onClose={() => setInspector(false)}
              />
            )}
            {SavedInspector !== null && inspectorOpen && saved !== null && (
              <SavedInspector
                key={itsKey}
                saved={saved}
                drives={mapDrives}
                command={{ places, keys: [itsKey ?? ""] }}
                onClose={() => setInspector(false)}
              />
            )}
            {WaterInspector !== null &&
              frame !== null &&
              inspectorOpen &&
              ofNode &&
              (picked === null || picked.placed !== null) && (
                <WaterInspector
                  pressed={files.pressed}
                  bank={river}
                  node={inspectedAt?.id ?? null}
                  tick={river.tick}
                  held={inspector}
                  currentStone={current}
                  isSelectedFile={chosen !== null}
                  root={depth === 1}
                  drives={inspectedPlaces.map(({ drive }) => drive)}
                  allDrives={atlas?.drives}
                  drive={inspectedAt?.drive ?? null}
                  file={
                    standing
                      ? picked?.placed
                      : finder.results.hits.find((hit) => hit.node.id === inspected)
                  }
                  onPickDrive={(drive) => setInspectIn(driveKey(drive))}
                  linuxAskShortcuts={linuxAskShortcuts}
                  onAskAbout={(resolution, opts) =>
                    queueAsk(resolution, { ...opts, fromInspector: true })
                  }
                  askHost={hasDesktopCompanion ? askHost : undefined}
                  expanded={inspectorFull}
                  onSetExpanded={setInspectorFull}
                  onClose={() => setInspector(false)}
                  incomingShown={incomingShown}
                  onToggleIncoming={() => {
                    // Its links are drawn on the map: the file is shown there first.
                    if (picked?.placed != null) showOnMap(picked.placed, picked.drive);
                    else {
                      if (selection?.connections) {
                        walk.leave();
                        setSelection({ ...selection, connections: undefined });
                        setReveal(selection.id);
                      }
                      river.showIncoming(incomingShown ? null : inspected);
                    }
                  }}
                  onOpenLink={openLink}
                  openAddress={shell?.openAddress}
                  sources={shell?.sources}
                  {...(mayChange && {
                    onNewFile: (node: GraphRiverNodeVm) =>
                      createIn("create-file", node, undefined, inspectedAt ? [inspectedAt] : []),
                    onNewFolder: (node: GraphRiverNodeVm) =>
                      createIn("create-folder", node, undefined, inspectedAt ? [inspectedAt] : []),
                    onRules: (node: GraphRiverNodeVm) =>
                      inspectedAt !== null &&
                      writeRules({ ...node, id: inspected ?? node.id }, inspectedAt),
                    onRenameNode: (node: GraphRiverNodeVm) =>
                      inspectedAt !== null &&
                      change("rename", { ...node, id: inspected ?? node.id }, [inspectedAt]),
                    onDeleteNode: (node: GraphRiverNodeVm) =>
                      inspectedAt !== null &&
                      change("delete", { ...node, id: inspected ?? node.id }, [inspectedAt]),
                  })}
                  fixed={!mayChange}
                  conversation={shell?.conversation}
                  promote={shell?.promote}
                  onOpenChat={(req) => setActionDialog({ kind: "chat", ...req })}
                  onOpenPromote={(req) => setActionDialog({ kind: "promote", ...req })}
                  onRefuse={setRefusal}
                  agentResolver={agentResolver}
                  command={{
                    places,
                    keys: inspectedAll.map((at) => `node:${nodeLink(at.drive.domain, at.id)}`),
                  }}
                />
              )}
          </div>
        </div>
        {RiverMenu !== null && (
          <RiverMenu menu={contextMenu} onClose={() => setContextMenu(null)} />
        )}
        {/* Outside the map: a key or a press on the note is the note's. */}
        {relatedValid && related !== null && RelationNote !== null && (
          <RelationNote
            edge={related.edge}
            ends={ends}
            atlas={atlas}
            hidden={shown.hidden}
            anchor={related.anchor}
            onAsk={atlas?.queries ? askFrom : undefined}
            onGo={goEnd}
            onClose={() => setRelated(null)}
          />
        )}
        {ActionDialog !== null && atlas !== null && atlas.drives.length > 0 && (
          <ActionDialog
            request={actionDialog}
            client={client}
            domain={atlas.drives[0]}
            filesShell={shell?.files}
            leftOut={shell?.leftOut}
            pickFolder={shell?.pickFolder}
            promote={shell?.promote}
            conversation={shell?.conversation}
            onClose={() => setActionDialog(null)}
            onComplete={(outcome) => {
              if (outcome.kind === "added") {
                void settleAdded(outcome);
                return;
              }
              if (outcome.kind === "ruled") {
                setRefusal(null);
                setTopics(outcome.done);
                return;
              }
              const left = settleOutcome(outcome);
              if (!left) refresh();
            }}
          />
        )}
        {mayChange && (
          <LaterInboxDrop
            viewRef={viewRef}
            client={client}
            atlas={atlas}
            hiddenDrives={shown.hidden}
            stones={dropStones}
            current={current}
            standing={standing}
            placeHere={placeHere}
            inFolder={places.inFolder}
            inboxPlace={places.byId.get("inbox")}
            modalOpen={modalOpen || room !== null || listing}
            file={file}
            filesShell={shell?.files}
            connectionsShell={shell?.connections}
            onRefuse={(sentence) => setRefusal(sentence)}
            onPasteStoneAddress={(node, address) => createIn("add-page", node, address)}
            onDone={() => refresh()}
          />
        )}
        {opened !== null && NodeOpen !== null && (
          <NodeOpen key={opened.id} opened={opened} onClose={closeOpened} />
        )}
        {openLeaf !== null && OpenFile !== null && atlas !== null && shell !== undefined && (
          <OpenFile
            file={file}
            leaf={openLeaf}
            // The stones sink while the bar asks, and it unfolds over them.
            shown={
              filed &&
              room === null &&
              !search.unfolded &&
              !listing &&
              (frame !== null || status !== "loading")
            }
            shell={shell}
            map={mapRef}
            talk={talk}
            detached={detached}
            windows={fileWindowsOpen}
            offFile={walk.offFile}
            backToConnections={walk.backToConnections}
            onJump={jump}
            onGo={goTo}
            onLink={(link) => places.links.read(link)}
            tick={river.tick}
            onOpen={openViewer}
            refuse={setRefusal}
            onAskAboutFile={
              askAvailable && knownLeaf(openLeaf) !== null
                ? (opts) => queueAsk({ kind: "leaf", leaf: openLeaf }, opts)
                : undefined
            }
            askHint={askHandoff?.askFileHint(openLeaf.place.drive.domain, linuxAskShortcuts)}
            linuxAskShortcuts={linuxAskShortcuts}
            onMutated={(outcome) => {
              if (outcome.kind !== "renamed" && outcome.kind !== "deleted") return;
              const nodeId = atlas.idOf(openLeaf.place.drive, outcome.nodeId);
              settleOutcome({ ...outcome, nodeId });
              refresh();
            }}
          />
        )}
      </section>
    </DriveLookContext>
  );
}
