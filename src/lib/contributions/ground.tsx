/**
 * The River as the ground, and a view of keeper's as a room over it (D-123). The shell draws this for the River itself and for each
 * view of `ROOMS`, so the map is one mount before, during and after a view stands over it. Everything else of the shell goes on by
 * the id of the primary view, which stays the view's: whatever sets a view opens its room, and setting the River closes it.
 *
 * Where the map failed the view is drawn as it always was, and the room's own code comes with the first view that needs it.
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
import type { RoomHandle, RoomProps } from "@/components/room/room";
import { underDialog } from "@/lib/chord";
import { DesktopJourneyView } from "@/lib/contributions/journey-shell";
import { logFailure } from "@/lib/failure";
import { leaveKeepingDrafts } from "@/lib/kept-drafts";
import { keepQuiet } from "@/lib/quiet";
import { type RoomDoor, type RoomOnRiver, roomOnStoneStore } from "@/lib/room/ground";
import { findOpener, type Opener, openerNow } from "@/lib/room/opener";
import type { Rect, RoomSize } from "@/lib/room/room";
import {
  ROOMS,
  type RoomAsked,
  type RoomView,
  UNDER_FULL_SCREEN,
  type UnderFullScreen,
} from "@/lib/room/rooms";
import { holdViewDoor, primaryViewStore, RIVER_VIEW } from "@/lib/stores/primary-view";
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
  /** What becomes of the map under full screen: a test asks for the other one. */
  under?: UnderFullScreen;
}

export function Ground({ view, pane, under = UNDER_FULL_SCREEN }: GroundProps) {
  const [failed, setFailed] = useState(false);
  const id = view?.id ?? null;
  // On the map itself it says that it failed, with Retry; a view over it is not to wait for that.
  useEffect(() => {
    if (id === null) setFailed(false);
  }, [id]);
  const onFailed = useCallback((now: boolean) => {
    // Not while React draws what failed: the view goes to another place in the page, and what is typed in it is kept.
    queueMicrotask(() => leaveKeepingDrafts(() => setFailed(now)));
  }, []);
  if (failed && view !== null) return pane;
  return <Standing view={view} pane={pane} under={under} onFailed={onFailed} />;
}

const same = (a: Rect | null | undefined, b: Rect | null): boolean =>
  a === b ||
  (a != null &&
    b !== null &&
    a.left === b.left &&
    a.top === b.top &&
    a.width === b.width &&
    a.height === b.height);

function Standing({
  view,
  pane,
  under,
  onFailed,
}: Required<GroundProps> & { onFailed(failed: boolean): void }) {
  const id = view?.id ?? null;
  const Room = roomOverRiver;
  const ground = useRef<HTMLDivElement>(null);
  const room = useRef<RoomHandle>(null);
  const [face, setFace] = useState<Rect | null | undefined>(undefined);
  const [makesWay, setMakesWay] = useState(false);
  const [size, setSize] = useState<RoomSize | null>(null);
  const [need, setNeed] = useState<{ of: RoomView; px: number } | null>(null);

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

  const focusOpener = useCallback(
    () => findOpener(opener.current, ground.current)?.focus({ preventScroll: true }),
    [],
  );
  const way = useRef<{ go(): void; toMap: boolean } | null>(null);
  /** Since when the view is asked; another object with each asking. */
  const asking = useRef<{ since: number } | null>(null);
  /** `plain`: to the map and nothing more, which a way that is waiting and leads there already knows better. */
  const pass = useCallback((out: () => void, { toMap = false, plain = false } = {}) => {
    // Whatever was pressed meanwhile, the last of it is taken.
    if (!(plain && way.current?.toMap)) way.current = { go: out, toMap };
    const letGo = () => {
      const go = way.current?.go;
      way.current = null;
      asking.current = null;
      if (go !== undefined)
        leaveKeepingDrafts(go, room.current?.box() ?? ground.current ?? undefined);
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
            way.current = null;
            asking.current = null;
          }
        });
  }, []);
  // biome-ignore lint/correctness/useExhaustiveDependencies: another view is asked anew, whatever became of the one before.
  useEffect(
    () => () => {
      way.current = null;
      asking.current = null;
      setNeed(null);
    },
    [id],
  );
  useEffect(() => {
    if (id === null) return;
    return holdViewDoor((go, view) => {
      // Whoever leads to something on the map asks for the map too: that is the same way, and the first of the two knows more.
      const toMap = view === RIVER_VIEW;
      const out = () => {
        go();
        if (toMap) queueMicrotask(focusOpener);
      };
      pass(out, { toMap, plain: toMap });
    });
  }, [id, pass, focusOpener]);

  /** To the map, and `then` what the person asked of it; without that the focus goes back to where they came from. */
  const leave = useCallback(
    (then?: () => void) =>
      pass(
        () => {
          primaryViewStore.setState({ view: RIVER_VIEW });
          // Once the map is in reach again, after this drawing.
          queueMicrotask(() => {
            if (then !== undefined) then();
            else focusOpener();
          });
        },
        { toMap: true, plain: then === undefined },
      ),
    [pass, focusOpener],
  );
  const onLeave = useCallback(
    (focus?: "elsewhere") => leave(focus === undefined ? undefined : () => {}),
    [leave],
  );
  const door = useMemo<RoomDoor>(
    () => ({
      leave,
      back: () => {
        if (room.current === null) leave();
        else room.current.back();
      },
      focus: () => room.current?.focus(),
      owns: (event) => room.current?.owns(event) ?? false,
      place: (next) => setFace((was) => (same(was, next) ? was : next)),
      makeWay: setMakesWay,
    }),
    [leave],
  );

  // ── The map under it ──

  const asked: RoomAsked | null = view === null ? null : ROOMS[view.id];
  const width = asked === null ? 0 : Math.max(asked.width, need?.of === id ? need.px : 0);
  const prefer = asked?.prefer;
  const height = asked?.height;
  const covered = id !== null && size === "full";
  const title = view?.title ?? "";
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
            covered,
            door,
          },
    [id, title, width, prefer, height, covered, door],
  );
  useEffect(() => (covered ? keepQuiet() : undefined), [covered]);
  const onStone = id !== null && size === "stone";
  useLayoutEffect(() => {
    roomOnStoneStore.setState({ onStone });
    return () => roomOnStoneStore.setState({ onStone: false });
  }, [onStone]);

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
      {!(covered && under === "unmounted") && (
        <div
          className={cn("flex min-h-0 min-w-0 flex-1", covered && "invisible")}
          inert={covered}
          data-covered={covered ? "" : undefined}
        >
          <DesktopJourneyView room={onRiver} onFailed={onFailed} />
        </div>
      )}
      {view !== null && (
        <RoomBoundary key={view.id} onFailed={() => onFailed(true)}>
          <Suspense fallback={null}>
            <Room
              view={view.id}
              title={view.title}
              face={face}
              makesWay={makesWay}
              handle={room as RefObject<RoomHandle | null>}
              onLeave={onLeave}
              onSize={setSize}
              onNeed={(px) =>
                setNeed((was) => (was?.of === view.id && was.px === px ? was : { of: view.id, px }))
              }
            >
              {pane}
            </Room>
          </Suspense>
        </RoomBoundary>
      )}
    </div>
  );
}
