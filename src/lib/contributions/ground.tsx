/**
 * The River as the ground, and a view of keeper's as a room over it (D-123). The shell draws this for the River itself and for each
 * view of `ROOMS`, so the map is one mount before, during and after a view stands over it. Everything else of the shell goes on by
 * the id of the primary view, which stays the view's: whatever sets a view opens its room, and setting the River closes it.
 *
 * Where the map failed the view is drawn as it always was, and the room's own code comes with the first view that needs it.
 *
 * The companion's own view stands over the map too, in the whole window and under a bar of its own (D-120, D-122): the list of all places
 * opens over it as over a room in full screen, and the map under it reads what needs the person. It is one mount whatever becomes of the
 * map, for T3 Code's native view is laid over a rectangle of it, and somebody writes there.
 */
import {
  Component,
  type ComponentType,
  type LazyExoticComponent,
  lazy,
  type ReactNode,
  type RefObject,
  Suspense,
  useCallback,
  useEffect,
  useLayoutEffect,
  useMemo,
  useRef,
  useState,
} from "react";
import { flushSync } from "react-dom";
import { COMING_MS } from "@/components/coming";
import type { RoomHandle, RoomProps } from "@/components/room/room";
import { underDialog } from "@/lib/chord";
import { DesktopJourneyView } from "@/lib/contributions/journey-shell";
import { logFailure } from "@/lib/failure";
import { leaveKeepingDrafts } from "@/lib/kept-drafts";
import { keepQuiet } from "@/lib/quiet";
import { useComesBack } from "@/lib/room/comes-back";
import {
  BarEnd,
  type RoomDoor,
  type RoomGround,
  type RoomOnRiver,
  type RoomWalkHandlers,
  roomOnStoneStore,
} from "@/lib/room/ground";
import { findOpener, type Opener, openerNow } from "@/lib/room/opener";
import {
  type RoomPlaceIds,
  registerWindowTopsReader,
  sanitizeRoomPlace,
  setWindowMapPlace,
  setWindowRoom,
  setWindowRoomPlace,
} from "@/lib/room/place-of-window";
import { riverFailureStore, riverGroundStore } from "@/lib/room/river-state";
import type { Rect, RoomSize } from "@/lib/room/room";
import {
  isRoomView,
  ROOMS,
  type RoomAsked,
  type RoomView,
  UNDER_FULL_SCREEN,
  type UnderFullScreen,
} from "@/lib/room/rooms";
import { capabilitiesStore } from "@/lib/stores/capabilities";
import { hasHeldKeys, refocusOnceReleased, stoneInSightAgain } from "@/lib/stores/companion-inside";
import { hiddenViews } from "@/lib/stores/hidden-views";
import {
  COMPANION_VIEW,
  holdViewDoor,
  type PrimaryView,
  primaryViewStore,
  RIVER_VIEW,
} from "@/lib/stores/primary-view";
import { presentViews, shellRegistryStore } from "@/lib/stores/shell-registry";
import { cn } from "@/lib/utils";

type LazyRoom = LazyExoticComponent<ComponentType<RoomProps>>;

/** A `lazy` whose import failed keeps its rejection for good, so a failure starts the next one: the next view asks again. */
function generation(): LazyRoom {
  const room: LazyRoom = lazy(() =>
    import("@/components/room/room").catch((error: unknown) => {
      if (room === roomOverRiver) roomOverRiver = generation();
      throw error;
    }),
  );
  return room;
}

let roomOverRiver = generation();

/** The line and `Places` of the map's bar, which full screen covers (E04-REQ-01, E04-REQ-02). What does not come leaves the bar as it was. */
const RoomEnd = lazy(async (): Promise<{ default: ComponentType<{ onPlaces(): void }> }> => {
  try {
    return { default: (await import("./needs-line")).RoomEnd };
  } catch (raw) {
    logFailure("shell.roomEnd")(raw);
    return { default: () => null };
  }
});

/** The person's accounts for Options: of the app window alone, and not of what it loads first. */
const accountsInOptions = async () => (await import("./accounts-in-options")).AccountsInOptions;

/** A view that has not answered for this long whether it may go is left by the next press, with what can be kept kept. */
export const VIEW_THINKS_MS = 3_000;

/** A room that cannot be drawn takes nothing down: its view is drawn without one. */
class RoomBoundary extends Component<
  { onFailed(): void; children: ReactNode },
  { failed: boolean }
> {
  override state = { failed: false };

  static getDerivedStateFromError(): { failed: boolean } {
    return { failed: true };
  }

  override componentDidCatch(error: Error): void {
    logFailure("shell.room")(error);
    this.props.onFailed();
  }

  override render(): ReactNode {
    return this.state.failed ? null : this.props.children;
  }
}

export interface GroundProps {
  /** The view over the map; `null` while the map itself is what the person is at. */
  view: { id: RoomView; title: string } | null;
  /** The view as it is drawn anywhere. */
  pane: ReactNode;
  /** The companion's own view, in the place of `view` and `pane`. */
  whole?: ReactNode;
  /** `false`: there is no map to stand over, and only `whole` is drawn. */
  map?: boolean;
  /** What becomes of the map under full screen: a test asks for the other one. */
  under?: UnderFullScreen;
}

/**
 * Whatever stands on the map itself and waits for an answer: a note that only tells, as one on a relationship, is not modal. Those that
 * stand beside the page's root lie over a view too.
 */
const DIALOG_ON_MAP = '[data-covered] :is([role="alertdialog"], [aria-modal="true"])';

/** What the map is told of the companion's view. Its rock, while the list of places stands over it, is one of a single column. */
const WHOLE = { id: COMPANION_VIEW, title: "Companion" };
const WHOLE_ASKS: RoomAsked = { width: 640 };
type Over = RoomView | typeof COMPANION_VIEW;

export function Ground({
  view,
  pane,
  whole = null,
  map = true,
  under = UNDER_FULL_SCREEN,
}: GroundProps) {
  const [roomFailed, setRoomFailed] = useState(false);
  const [mapFailed, setMapFailed] = useState(false);
  const id = view?.id ?? null;
  const mounted = useRef(true);
  const mapFailedRef = useRef(false);
  useEffect(() => {
    mounted.current = true;
    return () => {
      mounted.current = false;
    };
  }, []);
  // Leaving a view for the River clears room-only failure so the next room asks for its chunk again.
  useEffect(() => {
    if (id === null) setRoomFailed(false);
  }, [id]);
  const onMapFailed = useCallback((now: boolean) => {
    mapFailedRef.current = now;
    if (!now) {
      if (!mounted.current) return;
      setMapFailed(false);
      riverFailureStore.getState().setFailed(false);
      return;
    }
    // Not while React draws what failed: the view goes to another place in the page, and what is typed in it is kept.
    queueMicrotask(() => {
      if (!mounted.current || !mapFailedRef.current) return;
      leaveKeepingDrafts(() => {
        setMapFailed(true);
        riverFailureStore.getState().setFailed(true);
      });
    });
  }, []);
  const onRoomFailed = useCallback(() => {
    queueMicrotask(() => {
      if (!mounted.current) return;
      leaveKeepingDrafts(() => setRoomFailed(true));
    });
  }, []);
  const roomless = roomFailed && view !== null;
  useLayoutEffect(() => {
    riverGroundStore.setState({ roomless });
    return () => riverGroundStore.setState({ roomless: false });
  }, [roomless]);
  if ((mapFailed || roomFailed) && view !== null) return pane;
  return (
    <Standing
      view={view}
      pane={pane}
      whole={whole}
      map={map && !(mapFailed && whole !== null)}
      under={under}
      onMapFailed={onMapFailed}
      onRoomFailed={onRoomFailed}
    />
  );
}

const same = (a: Rect | null | undefined, b: Rect | null): boolean =>
  a === b ||
  (a != null &&
    b !== null &&
    a.left === b.left &&
    a.top === b.top &&
    a.width === b.width &&
    a.height === b.height);

const sameFaces = (
  a: Readonly<Record<string, Rect>> | null,
  b: Readonly<Record<string, Rect>> | null,
): boolean => {
  if (a === b) return true;
  if (a === null || b === null) return false;
  const aKeys = Object.keys(a);
  const bKeys = Object.keys(b);
  if (aKeys.length !== bKeys.length) return false;
  return aKeys.every((key) => bKeys.includes(key) && same(a[key], b[key]));
};

function isRoomHere(view: string): boolean {
  if (!isRoomView(view)) return false;
  return presentViews(
    shellRegistryStore.getState().registry,
    capabilitiesStore.getState(),
    hiddenViews(),
  ).some((entry) => entry.id === view);
}

function Standing({
  view,
  pane,
  whole,
  map,
  under,
  onMapFailed,
  onRoomFailed,
}: Required<GroundProps> & { onMapFailed(failed: boolean): void; onRoomFailed(): void }) {
  const isWhole = whole !== null;
  const over: { id: Over; title: string } | null = isWhole ? WHOLE : view;
  const id = over?.id ?? null;
  const roomIdRef = useRef<Over | null>(id);
  roomIdRef.current = id;
  const Room = roomOverRiver;
  const ground = useRef<HTMLDivElement>(null);
  const room = useRef<RoomHandle>(null);
  // Mirror `<Ground>`'s live mount state so Linux `Alt+1..5` yield to River flags only
  // while `river-view.tsx` is actually mounted to handle them (never in Keeperbook).
  useLayoutEffect(() => {
    if (!map) return;
    riverGroundStore.getState().setMounted(true);
    return () => riverGroundStore.getState().setMounted(false);
  }, [map]);
  useLayoutEffect(() => {
    riverGroundStore.setState({
      focus: () => {
        if (room.current !== null) room.current.focus();
        else findOpener(null, ground.current)?.focus({ preventScroll: true });
      },
    });
    return () => riverGroundStore.setState({ focus: null });
  }, []);
  const walkHandlers = useRef<RoomWalkHandlers | null>(null);
  const roomPlaces = useRef(new Map<string, RoomPlaceIds>());
  const [face, setFace] = useState<Rect | null | undefined>(undefined);
  const [faces, setFaces] = useState<Readonly<Record<string, Rect>> | null>(null);
  const [makeWayCount, setMakeWayCount] = useState(0);
  const makesWay = makeWayCount > 0;
  const makeWay = useCallback(
    (unfolded: boolean) => setMakeWayCount((n) => (unfolded ? n + 1 : Math.max(0, n - 1))),
    [],
  );
  const [size, setSize] = useState<RoomSize | null>(null);
  const [need, setNeed] = useState<{ of: Over; px: number } | null>(null);

  // ── What the room was opened by ──

  const pressed = useRef<{ on: Element; at: number } | null>(null);
  const opener = useRef<Opener | null>(null);
  const last = useRef(id);
  if (last.current !== id) {
    last.current = id;
    // Opened from inside another room, it leads back to what opened that one.
    const inRoom = room.current?.box()?.contains(document.activeElement) === true;
    if (id !== null && !(inRoom && opener.current !== null))
      opener.current = openerNow(pressed.current);
  }

  // ── The ways out: each asks the view first, and nothing typed is lost ──

  const focusOpener = useCallback((menuTrigger?: HTMLElement | null) => {
    const target = findOpener(opener.current, ground.current);
    if (target === null) return;
    const { activeElement: now } = document;
    const nowhere = now === null || now === document.body;
    // Wait for key release before returning focus to the opener so a held Enter or
    // Escape cannot repeat into the restored row or stone. For ordinary room exits
    // restore only from nowhere; for a menu return override only if focus is still
    // on that exact menu trigger.
    if (nowhere) {
      refocusOnceReleased(target);
    } else if (menuTrigger != null && now === menuTrigger) {
      if (hasHeldKeys()) {
        menuTrigger.blur();
        refocusOnceReleased(target);
      } else {
        target.focus({ preventScroll: true });
      }
    }
  }, []);
  const way = useRef<{ go(): void; stays?: () => void; toMap: boolean } | null>(null);
  /** Since when the view is asked; another object with each asking. */
  const asking = useRef<{ since: number } | null>(null);
  /** Guards against nested `flushSync` inside `leaveKeepingDrafts` when `rooms.show` runs inside `pass`. */
  const inFlush = useRef(false);
  const runKeepingDrafts = useCallback((go: () => void) => {
    if (inFlush.current) {
      go();
      return;
    }
    inFlush.current = true;
    try {
      leaveKeepingDrafts(go, room.current?.box() ?? ground.current ?? undefined);
    } finally {
      inFlush.current = false;
    }
  }, []);
  /** `plain`: to the map and nothing more, which a way that is waiting and leads there already knows better. */
  const pass = useCallback(
    (
      out: () => void,
      {
        toMap = false,
        plain = false,
        stays,
      }: { toMap?: boolean; plain?: boolean; stays?: () => void } = {},
    ) => {
      // Whatever was pressed meanwhile, the last of it is taken; any displaced or
      // ignored caller is told once that it did not go.
      if (plain && way.current?.toMap) {
        stays?.();
      } else {
        const displaced = way.current;
        way.current = { go: out, stays, toMap };
        displaced?.stays?.();
      }
      const letGo = () => {
        const taken = way.current;
        way.current = null;
        asking.current = null;
        if (taken !== null) runKeepingDrafts(taken.go);
      };
      if (asking.current !== null) {
        // It may have put a question to the person: that is answered, not passed by.
        if (performance.now() - asking.current.since >= VIEW_THINKS_MS && !underDialog()) letGo();
        return;
      }
      const mine = { since: performance.now() };
      asking.current = mine;
      const asked = room.current?.ask("leave") ?? null;
      if (asked === null) letGo();
      else
        asked
          .catch((error: unknown) => {
            // A view that cannot say whether it may go stays, with what is in it.
            logFailure("shell.roomLeave")(error);
            return false;
          })
          .then((may) => {
            // It was left without an answer, or another view stands there.
            if (asking.current !== mine) return;
            if (may) letGo();
            else {
              const refused = way.current;
              way.current = null;
              asking.current = null;
              refused?.stays?.();
            }
          });
    },
    [runKeepingDrafts],
  );
  // biome-ignore lint/correctness/useExhaustiveDependencies: another view is asked anew, whatever became of the one before.
  useEffect(
    () => () => {
      const abandoned = way.current;
      way.current = null;
      asking.current = null;
      setNeed(null);
      setFaces(null);
      abandoned?.stays?.();
    },
    [id],
  );
  useEffect(() => {
    if (id === null) return;
    return holdViewDoor((go, view, hasCommit) => {
      // Whoever leads to something on the map asks for the map too: that is the same way, and the first of the two knows more —
      // unless the newer call carries its own `onCommit` (e.g. a superseding `window.show`, `goBack`, or `openOnRiver`), which
      // supersedes any pending `toMap` step instead of being dropped as plain.
      const toMap = view === RIVER_VIEW;
      const trigger =
        toMap && document.activeElement instanceof HTMLElement ? document.activeElement : null;
      const out = () => {
        go();
        if (!toMap || hasCommit) return;
        stoneInSightAgain();
        queueMicrotask(() => focusOpener(trigger));
      };
      pass(out, { toMap, plain: toMap && !hasCommit });
    });
  }, [id, pass, focusOpener]);

  /** To the map, and `then` what the person asked of it; without that the focus goes back to where they came from. */
  const leave = useCallback(
    (then?: () => void, stays?: () => void) =>
      pass(
        () => {
          primaryViewStore.setState({ view: RIVER_VIEW });
          if (then === undefined) stoneInSightAgain();
          // Once the map is in reach again, after this drawing.
          queueMicrotask(() => {
            if (then !== undefined) then();
            else focusOpener();
          });
        },
        { toMap: true, plain: then === undefined, stays },
      ),
    [pass, focusOpener],
  );
  const onLeave = useCallback(
    (focus?: "elsewhere") => leave(focus === undefined ? undefined : () => {}),
    [leave],
  );
  const open = useCallback(
    (target: string, stays?: () => void) =>
      pass(
        () => {
          primaryViewStore.setState({ view: target as PrimaryView });
        },
        { toMap: false, plain: false, stays },
      ),
    [pass],
  );
  const door = useMemo<RoomDoor>(
    () => ({
      leave,
      open,
      within: () => room.current?.within() ?? false,
      back: () => {
        if (room.current === null) leave();
        else room.current.back();
      },
      focus: () => room.current?.focus(),
      owns: (event) => room.current?.owns(event) ?? false,
      place: (next, nextFaces = null) => {
        setFace((was) => (same(was, next) ? was : next));
        setFaces((was) => (sameFaces(was, nextFaces) ? was : nextFaces));
      },
      makeWay,
    }),
    [leave, open, makeWay],
  );
  const isCovered = useRef(false);
  /** A question or a dialog that was left standing on the covered map asks first: it is led to, and nothing opens over it or under it. */
  const asks = useCallback(() => {
    // Of two that wait the one that can be answered, once the map is in reach: the other lies under it, out of reach by itself.
    const dialog = [...(ground.current?.querySelectorAll<HTMLElement>(DIALOG_ON_MAP) ?? [])]
      .filter((one) => one.closest("[inert]")?.matches("[data-covered]") === true)
      .pop();
    if (!isCovered.current || dialog === undefined) return false;
    leave(() => {
      // The dialog and none of its buttons: the first may be the one that deletes.
      if (!dialog.hasAttribute("tabindex")) dialog.tabIndex = -1;
      dialog.focus({ preventScroll: true });
    });
    return true;
  }, [leave]);
  /** Opens something of the map's from a view: in full screen the map has to be in reach before anything in it can have the focus. */
  const overView = useCallback(
    (open: (() => void) | undefined) => {
      if (open === undefined) return;
      if (!isCovered.current) return open();
      if (asks()) return;
      flushSync(() => makeWay(true));
      open();
      // By then what was opened holds the way itself.
      requestAnimationFrame(() => makeWay(false));
    },
    [makeWay, asks],
  );
  const rooms = useMemo<RoomGround>(
    () => ({
      isHere: isRoomHere,
      mayLeave: (commit, stays) => {
        if (roomIdRef.current === null) commit();
        // It is no step of its own, so the step does not lead off it by itself.
        else if (roomIdRef.current === COMPANION_VIEW) leave(commit, stays);
        else pass(commit, { toMap: false, plain: false, stays });
      },
      show: (target) => {
        const switchView = () => primaryViewStore.setState({ view: target as PrimaryView });
        if (roomIdRef.current !== null) runKeepingDrafts(switchView);
        else switchView();
      },
      placeOf: (target) => roomPlaces.current.get(target),
      asks,
      connect: (handlers) => {
        walkHandlers.current = handlers;
        registerWindowTopsReader(handlers?.readTops ?? null);
        riverGroundStore.setState({
          search: handlers?.search === undefined ? null : () => overView(handlers.search),
        });
      },
      reportMapPlace: (snapshot) => setWindowMapPlace(snapshot),
    }),
    [pass, leave, runKeepingDrafts, overView, asks],
  );
  const openList = useCallback(() => overView(walkHandlers.current?.list), [overView]);
  const onBack = useCallback(() => {
    if (!walkHandlers.current?.back()) onLeave();
  }, [onLeave]);
  const onForward = useCallback(() => {
    walkHandlers.current?.forward();
  }, []);
  const onPlace = useCallback((callerView: RoomView, ids: unknown) => {
    // Ignore stale or unmounting Room A after Room B has taken over.
    if (roomIdRef.current !== callerView) return;
    const clean = sanitizeRoomPlace(ids);
    if (clean === undefined) roomPlaces.current.delete(callerView);
    else roomPlaces.current.set(callerView, clean);
    setWindowRoomPlace(callerView, clean);
  }, []);
  // Keep in-memory window place aligned with active room after RiverView captures any leaving room's place.
  useEffect(() => {
    for (const key of roomPlaces.current.keys()) {
      if (key !== id) roomPlaces.current.delete(key);
    }
    if (id === null || !isRoomView(id)) setWindowRoom(null);
    else setWindowRoom(id, roomPlaces.current.get(id));
  }, [id]);
  useEffect(
    () => () => {
      roomPlaces.current.clear();
      registerWindowTopsReader(null);
      setWindowRoom(null);
    },
    [],
  );

  // ── The map under it ──

  const asked: RoomAsked | null = isWhole ? WHOLE_ASKS : view === null ? null : ROOMS[view.id];
  const needPx = need?.of === id ? need.px : 0;
  const width = asked === null ? 0 : Math.max(asked.width, needPx);
  const prefer = asked?.prefer;
  const height = asked?.height;
  const stones = needPx > 0 ? undefined : asked?.stones;
  // What is asked for over the view, the search or the list of places, is the map's: full screen makes way for it too.
  const covered = id !== null && (isWhole || size === "full") && !makesWay;
  isCovered.current = covered;
  const title = over?.title ?? "";
  const onRiver = useMemo<RoomOnRiver | null>(
    () =>
      id === null
        ? null
        : {
            view: id,
            title,
            width,
            ...(prefer === undefined ? {} : { prefer }),
            ...(height === undefined ? {} : { height }),
            ...(stones === undefined ? {} : { stones }),
            covered,
            ...(isWhole ? { apart: true } : {}),
            door,
          },
    [id, title, width, prefer, height, stones, covered, isWhole, door],
  );
  useEffect(() => (covered ? keepQuiet() : undefined), [covered]);
  const onStone = view !== null && size === "stone";
  useLayoutEffect(() => {
    roomOnStoneStore.setState({ onStone });
    return () => roomOnStoneStore.setState({ onStone: false });
  }, [onStone]);
  const end = useMemo(
    () => (
      <Suspense fallback={null}>
        <RoomEnd onPlaces={openList} />
      </Suspense>
    ),
    [openList],
  );

  return (
    <div
      ref={ground}
      data-slot="ground"
      className="relative flex min-h-0 min-w-0 flex-1"
      onPointerDownCapture={(event) => {
        const on = event.target instanceof Element ? event.target.closest("button, a") : null;
        pressed.current = on === null ? null : { on, at: performance.now() };
      }}
    >
      {map && !(covered && under === "unmounted") && (
        <div
          className={cn("flex min-h-0 min-w-0 flex-1", covered && "invisible")}
          inert={covered}
          data-covered={covered ? "" : undefined}
        >
          <DesktopJourneyView
            room={onRiver}
            rooms={rooms}
            onFailed={onMapFailed}
            accounts={accountsInOptions}
          />
        </div>
      )}
      {/* Until the room is drawn: persistent empty live region for AT plus dark river-styled pill above z-20 overlays. */}
      <OpeningSign title={view !== null && size === null ? view.title : null} />
      {view !== null && (
        <RoomBoundary key={view.id} onFailed={onRoomFailed}>
          <Suspense fallback={null}>
            <Room
              view={view.id}
              title={view.title}
              face={face}
              faces={stones !== undefined ? faces : null}
              makesWay={makesWay}
              handle={room as RefObject<RoomHandle | null>}
              onLeave={onLeave}
              onBack={onBack}
              onForward={onForward}
              onPlace={onPlace}
              onSize={setSize}
              end={end}
              onNeed={(px) =>
                setNeed((was) => (was?.of === view.id && was.px === px ? was : { of: view.id, px }))
              }
            >
              {pane}
            </Room>
          </Suspense>
        </RoomBoundary>
      )}
      {isWhole && (
        <Whole handle={room} makesWay={makesWay} onLeave={onLeave}>
          <BarEnd value={map ? end : null}>{whole}</BarEnd>
        </Whole>
      )}
    </div>
  );
}

/** Persistent live region + dark river-styled pill while a room opens lazily over the River. */
function OpeningSign({ title }: { title: string | null }) {
  const [late, setLate] = useState<string | null>(null);
  useEffect(() => {
    setLate(null);
    if (title === null) return;
    const timer = setTimeout(() => setLate(`Opening ${title}…`), COMING_MS);
    return () => clearTimeout(timer);
  }, [title]);
  return (
    <>
      <p role="status" className="sr-only">
        {late}
      </p>
      {late !== null && (
        <p
          aria-hidden="true"
          className="-translate-x-1/2 -translate-y-1/2 dark room-river pointer-events-none absolute top-1/2 left-1/2 z-[21] rounded-md bg-background/85 px-3 py-1.5 text-foreground text-sm"
        >
          {late}
        </p>
      )}
    </>
  );
}

/**
 * The box of the companion's view: as large as the ground, over the map, and out of reach while something of the map's is unfolded over
 * it. A native view that lies on a part of it goes by that (`agents-inside/slot.ts`), so nothing in it is mounted again.
 */
function Whole({
  handle,
  makesWay,
  onLeave,
  children,
}: {
  handle: RefObject<RoomHandle | null>;
  makesWay: boolean;
  onLeave(): void;
  children: ReactNode;
}) {
  const box = useRef<HTMLDivElement>(null);
  const lastIn = useRef<HTMLElement | null>(null);
  const now = useRef({ makesWay, onLeave });
  now.current = { makesWay, onLeave };
  const focusIn = useCallback(() => {
    const at = box.current?.contains(lastIn.current)
      ? lastIn.current
      : box.current?.querySelector<HTMLElement>("[data-view-home]");
    at?.focus({ preventScroll: true });
  }, []);
  useComesBack(makesWay, focusIn);
  useLayoutEffect(() => {
    const mine: RoomHandle = {
      box: () => box.current,
      ask: () => null,
      // It has no step inside. While something of the map's stands over it, that one's Back is the map's own.
      within: () => false,
      back: () => {
        if (!now.current.makesWay) now.current.onLeave();
      },
      // Once what stood over it has gone.
      focus: () => void requestAnimationFrame(focusIn),
      owns: ({ target }) =>
        !now.current.makesWay && target instanceof Node && box.current?.contains(target) === true,
    };
    handle.current = mine;
    return () => {
      if (handle.current === mine) handle.current = null;
    };
  }, [handle, focusIn]);
  return (
    <div
      ref={box}
      data-whole=""
      data-hidden={makesWay ? "" : undefined}
      inert={makesWay}
      className={cn(
        "absolute inset-0 z-[21] flex min-h-0 min-w-0 bg-background",
        makesWay && "invisible",
      )}
      onFocusCapture={(event) => {
        lastIn.current = event.target;
      }}
    >
      {children}
    </div>
  );
}
