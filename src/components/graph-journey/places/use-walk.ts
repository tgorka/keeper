/**
 * Walking the map (epic-journey-places, JP/AD-5): what stands in the river beside the map's own
 * collection, and Back and Forward over whole visits. The view says how things are and how to put
 * them back; this hook decides when a going is a visit and how a step lands.
 *
 * - The view calls {@link Walk.leave} as the person goes somewhere new, before anything moves.
 * - A step first asks for the map that was under the visit, and puts the rest back (the filter, the
 *   lists' offsets, the row, the place or the answer) once that frame is on screen.
 * - A place's stone stays until the map it is left for has come, so nothing flashes between.
 */
import {
  type RefObject,
  useCallback,
  useEffect,
  useLayoutEffect,
  useMemo,
  useRef,
  useState,
} from "react";
import { isSameLeaf } from "@/lib/leaf-key";
import { type Atlas, type AtlasFrame, driveKey } from "../atlas";
import type { KeptTops } from "../river-stone-face";
import type { SearchQuestion } from "../search-question";
import type { Finder } from "../use-finder";
import type { River } from "../use-river";
import type { KeptPlace } from "./place-stone";
import { type UseVisits, useVisits } from "./use-visits";
import {
  drawnAt,
  type KeptFile,
  type KeptRow,
  leave as leaveFrom,
  type Stand,
  sameStone,
  sameVisit,
  type Visit,
  type Visits,
} from "./visits";

export interface WalkView {
  frame: AtlasFrame | null;
  river: River;
  finder: Finder;
  filterOpen: boolean;
  setFilterOpen(open: boolean): void;
  tops: RefObject<KeptTops>;
  /**
   * How the person has the feature's stone, its row and its scroll: said by the stone as it changes,
   * and read by it as it comes to stand, after a step back as after an answer that stood over it.
   */
  placeKept: RefObject<KeptPlace | null>;
  row: KeptRow | null;
  /** Synchronous read of the current row including live scroll offsets kept outside React state. */
  liveRow?(): KeptRow | null;
  setRow(row: KeptRow | null): void;
  /** The answer that stands on the search stone, and the result picked on it. */
  answer: {
    question: SearchQuestion;
    title: string;
    saved: string | null;
    picked: string | null;
  } | null;
  /** The answer the map asked for that has not come: where the person is on their way to. */
  asking(): WalkView["answer"];
  /** The file open on the stone: the one before the person, or with `under` the one an answer hides. */
  file(under: boolean): KeptFile | null;
  /** Opens the file a visit had, and closes the one it had not. */
  openFile(file: KeptFile | null): void;
  /** Goes once the open file may be left; `stays` when the person chooses to keep editing. */
  away(go: () => void, stays?: () => void): void;
  /** Something is asked and has not answered, or stands. */
  searching: boolean;
  ask(question: SearchQuestion): void;
  endSearch(): void;
  /** Bring a row of what stands into view and focus it; what stands takes focus when it is gone. */
  reveal(at: Stand["at"], id: string): void;
  /** Scroll the current stone's lists back to where `tops` says. */
  scroll(): void;
  /** Focus what stands in the river. */
  focusRiver(at: Stand["at"]): void;
  /** Say one sentence to the person. */
  say(sentence: string): void;
  placeTitle(id: string): string;
  /** Whether the feature can be stood on here. */
  placeIsHere(id: string): boolean;
  /** The drives the map is of, so what was visited over others is not offered. */
  drives: string;
  /** Active room standing over the river, if any (D-123). */
  room?: { readonly view: string; readonly title: string } | null;
  /** Positive while the map is leaving a room on its way to a map destination (e.g. a flag, stone, or agent show). */
  leavingRoomForMap?: RefObject<number>;
  /** What something outside the map asked of it and it has not answered yet, by a name of its own. */
  requested?(): string | null;
  /** Whether `view` can open as a room here right now. */
  isRoomHere?(view: string): boolean;
  /** Ask the current room's `beforeLeave` guard before committing a history step. */
  leaveRoom?(commit: () => void, stays?: () => void): void;
  /** Temporarily hide the active room while an open-file save prompt awaits on the map underneath. */
  makeRoomWay?(unfolded: boolean): void;
  /** Switch to a room view id (or `null` for the river map) once approved. */
  showRoom?(view: string | null): void;
  /** Latest id-only inner place reported by room `view`, if any. */
  roomPlace?(view: string): unknown;
}

/** One stone, though a drive may have come to it or gone from it since. */
export const sameFocus = (a: string | null, b: string | null): boolean =>
  a === b || (a !== null && b !== null && a.split("+").some((id) => b.split("+").includes(id)));

/** Whether the stone `focus` is `to`: that node, or the root a drive's own folder is folded into. */
export function isStone(map: Atlas | null, focus: string, to: string): boolean {
  if (sameFocus(focus, to) || map === null) return sameFocus(focus, to);
  const folders = map.foldersOf(focus);
  return map
    .placesOf(to)
    .some((one) =>
      folders.some(({ drive, id }) => id === one.id && driveKey(drive) === driveKey(one.drive)),
    );
}

export interface Standing {
  id: string;
  onlyFresh: boolean;
}

/** Somewhere new, or back or forward to where they were. */
export type Came = "going" | "step";

export interface Walk {
  /** The feature whose own stone stands in the river, unless an answer does. */
  standing: Standing | null;
  back: string | null;
  forward: string | null;
  /** What Back leads to: a stone of the map, a feature or an answer. */
  backTo: Stand["at"] | null;
  backToConnections: boolean;
  /** The row or the stone the person came back to, until they choose something else. */
  returnedTo: string | null;
  /**
   * The person goes on from here, through a row or a stone when they left by one. `row` is the one that is
   * picked there from now on, as the row of a file that was opened by its arrow.
   */
  leave(through?: string | null, row?: KeptRow): void;
  /**
   * An answer came to stand where they were, asked in the bar: what stood under it is what Back
   * returns to.
   */
  leaveUnder(): void;
  /** Off a place's stone, to the map it stands over: a step back when they came from there. */
  toUnder(): void;
  /** They went to the map: a place's stone goes when the map has come, or now when it is there. */
  toMap(focus: string | null): void;
  /** Stand on a feature's own stone. */
  standAt(id: string, onlyFresh?: boolean, through?: string | null): void;
  setOnlyFresh(only: boolean): void;
  goBack(): void;
  goForward(): void;
  /** Straight to one of the visits that way. One that is not there any more leads nowhere. */
  goStraight(way: "goBack" | "goForward", visit: Visit): void;
  /** Everything behind and ahead. */
  visited(): Visits;
  /** The visit a step is on its way to; `null` also once it failed, though Retry still leads there. */
  landing: { readonly current: Visit | null };
  /** They stay where they are: a journey that is on its way does not come, nor what a step would put back. */
  stay(): void;
  /** How the person came to what stands now, until whoever writes it down has read it. */
  came: RefObject<Came | null>;
  /** Off the open file to the list it was opened from, and whether that was a step back. */
  offFile(): boolean;
  /** Something was deleted: no step leads there any more. */
  forget(gone: (visit: Visit) => boolean): void;
  /** They chose something else: nothing is marked as come back to. */
  settle(): void;
  capture(through?: string | null): Visit | null;
  /** Moves on whenever the person does: an answer that comes under an old one is not acted on. */
  ticket(): number;
  /** A ticket of its own for a going that must be looked up first: the last one pressed is gone. */
  press(): number;
  /** An answer went: a step that would lead to where they stand is none. */
  settleUnder(): void;
  /** The feature an answer stands over, if one does. */
  under: Standing | null;
}

/** What the app window's map was when the person left it for another view of keeper. */
export interface KeptWalk {
  visits: Visits;
  here: Visit;
  /** The client it was read through, and the drives it was of. */
  client: unknown;
  drives: string;
}

export interface KeepWalk {
  /** Longer than the map is mounted. */
  at: { current: KeptWalk | null };
  client: unknown;
  /** Go on from there; `false` when the map was opened at something: then that is one step behind. */
  resume: boolean;
}

export function useWalk(view: WalkView, keep: KeepWalk | null): Walk {
  const [before] = useState(() => {
    const kept = keep?.at.current ?? null;
    return kept !== null && kept.client === keep?.client ? kept : null;
  });
  const [resume] = useState(keep?.resume ?? false);
  const initialVisits =
    before === null
      ? undefined
      : !resume
        ? leaveFrom(before.visits, before.here)
        : view.room == null
          ? before.here.stand.at === "room"
            ? leaveFrom(before.visits, before.here)
            : before.visits
          : before.here.stand.at === "room" && before.here.stand.view === view.room.view
            ? before.visits
            : leaveFrom(before.visits, before.here);
  const visits: UseVisits = useVisits(initialVisits);
  const [standing, setStanding] = useState<Standing | null>(null);
  const [returnedTo, setReturnedTo] = useState<string | null>(null);
  const now = useRef({ view, standing, visits });
  now.current = { view, standing, visits };
  /** The visit a step is on its way to: put back once its map is on screen. */
  const landing = useRef<Visit | null>(null);
  /** The place's stone goes with the next frame. */
  const leavingPlace = useRef(false);
  /** The room view last committed, so view changes push visits while stone <-> full resizes do not. */
  const prevRoom = useRef<{ view: string; title: string } | null>(
    view.room == null ? null : { view: view.room.view, title: view.room.title },
  );
  /** Expected room view (`null` = river) for an in-flight history step so it never triggers `leave()`. */
  const stepping = useRef<{ expected: string | null } | null>(null);
  /** Set when a room closed directly into a map navigation so the map's own `leave()` does not push the underlying stone. */
  const roomPushedOnLeave = useRef(false);
  const turn = useRef(0);
  // A map opened at something is a going there; one that is put back is none.
  const came = useRef<Came | null>(resume ? null : "going");

  /** The request from outside that the last room closed for. */
  const closedFor = useRef<string | null>(null);
  /** Whether the way off that room goes on to the map: the stone under the room is no visit of its own. */
  const ledToMap = useCallback(() => {
    const { view } = now.current;
    if ((view.leavingRoomForMap?.current ?? 0) > 0) return true;
    return closedFor.current !== null && view.requested?.() === closedFor.current;
  }, []);

  const captureAt = useCallback(
    (
      activeRoom: { readonly view: string; readonly title: string } | null,
      through: string | null = null,
      under = false,
    ): Visit | null => {
      const { view, standing } = now.current;
      const { frame, river, finder } = view;
      if (!under && activeRoom !== null) {
        const place = view.roomPlace?.(activeRoom.view);
        return {
          stand: {
            at: "room",
            view: activeRoom.view,
            ...(place === undefined ? {} : { place }),
          },
          file: null,
          request: { ...river.shown, focus: frame?.focus ?? river.shown.focus, selected: null },
          title: activeRoom.title,
          filter: null,
          row: null,
          through: null,
          tops: view.tops.current,
          bankOffset: river.bankOffset,
        };
      }
      const answer = under ? null : (view.answer ?? view.asking());
      if (frame === null) return null;
      const stand: Stand =
        answer !== null
          ? { at: "answer", question: answer.question, saved: answer.saved }
          : standing !== null
            ? { at: "place", ...standing, kept: view.placeKept.current }
            : { at: "map" };
      const current = frame.path[frame.path.length - 1];
      const file = view.file(under);
      const row = view.liveRow ? view.liveRow() : view.row;
      return {
        stand,
        file,
        request: { ...river.shown, focus: frame.focus, selected: null },
        title:
          file !== null
            ? file.node.title
            : answer !== null
              ? answer.title
              : standing !== null
                ? view.placeTitle(standing.id)
                : row?.connections && row.node
                  ? `Connections of ${row.node.title}`
                  : (current?.title ?? "the map"),
        filter:
          view.filterOpen || finder.searching
            ? {
                open: view.filterOpen,
                text: finder.text,
                scope: finder.scope,
                filters: finder.filters,
              }
            : null,
        row:
          answer !== null
            ? answer.picked === null
              ? null
              : { id: answer.picked, holder: null }
            : row,
        through,
        tops: view.tops.current,
        bankOffset: river.bankOffset,
      };
    },
    [],
  );

  const capture = useCallback(
    (through: string | null = null, under = false): Visit | null =>
      captureAt(under ? null : (now.current.view.room ?? null), through, under),
    [captureAt],
  );

  // Record a visit when the active room view commits a non-step transition (sidebar, shortcut, link,
  // Back to river, Escape). Resizing (stone <-> full) keeps `roomView` unchanged and never alters visits.
  const roomView = view.room?.view ?? null;
  const roomTitle = view.room?.title ?? null;
  // biome-ignore lint/correctness/useExhaustiveDependencies: react only to committed room view changes.
  useLayoutEffect(() => {
    const prev = prevRoom.current;
    const prevView = prev?.view ?? null;
    if (prevView === roomView) {
      if (stepping.current?.expected === roomView) stepping.current = null;
      if (prev !== null && roomTitle !== null && prev.title !== roomTitle) {
        prevRoom.current = { view: prev.view, title: roomTitle };
      }
      return;
    }
    prevRoom.current =
      roomView === null || roomTitle === null ? null : { view: roomView, title: roomTitle };
    if (roomView !== null) roomPushedOnLeave.current = false;
    if (stepping.current !== null && stepping.current.expected === roomView) {
      stepping.current = null;
      roomPushedOnLeave.current = false;
      return;
    }
    stepping.current = null;
    const from = captureAt(prev);
    if (from !== null) {
      landing.current = null;
      turn.current += 1;
      came.current = "going";
      setReturnedTo(null);
      now.current.visits.leave(from);
      if (prev !== null && roomView === null) {
        closedFor.current = now.current.view.requested?.() ?? null;
        if (ledToMap()) roomPushedOnLeave.current = true;
      }
    }
  }, [roomView, roomTitle]);

  const putBack = useCallback((visit: Visit) => {
    // Stepping to a room must never disturb the stones or any open file mounted underneath it.
    if (visit.stand.at === "room") return;
    const { view } = now.current;
    const { finder } = view;
    view.tops.current = visit.tops;
    view.scroll();
    if (visit.filter === null) finder.clearSearch();
    else {
      finder.setText(visit.filter.text);
      finder.setScope(visit.filter.scope);
      finder.setFilters(visit.filter.filters);
    }
    view.setFilterOpen(visit.filter?.open ?? false);
    leavingPlace.current = false;
    const { stand } = visit;
    // Another place comes a moment after the map. What a drawn face showed is there now, or has gone.
    if (stand.at === "place" && (drawnAt(visit) === undefined || view.placeIsHere(stand.id))) {
      const { id, onlyFresh, kept = null } = stand;
      view.placeKept.current = kept;
      setStanding({ id, onlyFresh });
    } else setStanding(null);
    if (stand.at === "answer") view.ask(stand.question);
    else if (view.searching) view.endSearch();
    view.setRow(stand.at === "map" ? visit.row : null);
    const file = visit.file ?? null;
    view.openFile(file);
    if (file !== null) {
      // It takes the focus itself, and nothing behind it is marked.
      setReturnedTo(null);
      return;
    }
    const back = visit.through ?? visit.row?.id ?? null;
    setReturnedTo(back);
    if (stand.at === "map" && visit.row?.connections) return;
    if (back === null) view.focusRiver(stand.at);
    else view.reveal(stand.at, back);
  }, []);

  const go = useCallback(
    async (visit: Visit, resumed = false) => {
      turn.current += 1;
      came.current = "step";
      const mine = turn.current;
      const { view } = now.current;
      const { shown } = view.river;
      const { request, stand } = visit;
      const passOver = (sentence: string) => {
        landing.current = null;
        now.current.view.say(sentence);
        const next = now.current.visits.passOver(visit);
        if (next !== null) void go(next);
        // They stay: what stands next was not stepped to.
        else came.current = null;
      };
      if (stand.at === "room") {
        if (!view.isRoomHere?.(stand.view)) {
          passOver(`${visit.title} is not here now.`);
          return;
        }
        landing.current = null;
        stepping.current = { expected: stand.view };
        view.showRoom?.(stand.view);
        return;
      }
      // One just mounted has not heard its features yet: they are waited for on their stone.
      if (stand.at === "place" && !resumed && !view.placeIsHere(stand.id)) {
        passOver(`${visit.title} is not here now.`);
        return;
      }
      if (view.room != null) {
        stepping.current = { expected: null };
        view.showRoom?.(null);
      }
      const there =
        view.river.settled() &&
        sameFocus(view.frame?.focus ?? null, request.focus) &&
        shown.minPriority === request.minPriority &&
        JSON.stringify(shown.hidden) === JSON.stringify(request.hidden);
      if (there) {
        landing.current = null;
        view.river.setBankOffset(visit.bankOffset);
        putBack(visit);
        return;
      }
      landing.current = visit;
      const became = await view.river.revisit(request, visit.bankOffset);
      if (mine !== turn.current || became !== "gone") return;
      passOver(`${visit.title} is gone.`);
    },
    [putBack],
  );

  // A step's map is on screen, or the map a place was left for: after everything else this frame
  // moved (a travel ends a search), so what is put back stays.
  const { frame } = view;
  // biome-ignore lint/correctness/useExhaustiveDependencies: each frame that lands.
  useEffect(() => {
    const visit = landing.current;
    // Read again where they are: the step failed, and they went on with something there.
    if (visit !== null && !now.current.view.river.stepped) landing.current = null;
    else if (visit !== null && frame !== null && sameFocus(frame.focus, visit.request.focus)) {
      landing.current = null;
      putBack(visit);
      return;
    }
    if (leavingPlace.current) {
      leavingPlace.current = false;
      setStanding(null);
    }
  }, [frame]);

  // The app window's map is taken off the screen by another view of keeper: when it comes back, it is
  // where the person left it, with what was behind and ahead.
  const resumed = useRef(false);
  useEffect(() => {
    if (resumed.current || frame === null) return;
    resumed.current = true;
    if (before === null) return;
    // Another person's drives, or fewer: their titles are not offered here.
    if (before.drives !== now.current.view.drives) now.current.visits.clear();
    else if (resume && now.current.view.room == null && before.here.stand.at !== "room") {
      void go(before.here, true);
    }
  }, [before, resume, frame, go]);
  const at = keep?.at;
  const client = keep?.client;
  useEffect(() => {
    if (at === undefined) return;
    return () => {
      const here = capture();
      const { visits, view } = now.current;
      if (here !== null) at.current = { visits: visits.all(), here, client, drives: view.drives };
    };
  }, [at, client, capture]);

  const actions = useMemo(() => {
    const leave = (through: string | null = null, row?: KeptRow) => {
      if (roomPushedOnLeave.current && ledToMap()) {
        roomPushedOnLeave.current = false;
        landing.current = null;
        turn.current += 1;
        came.current = "going";
        setReturnedTo(null);
        return;
      }
      roomPushedOnLeave.current = false;
      stepping.current = null;
      const here = capture(through);
      const from = here !== null && row !== undefined ? { ...here, row } : here;
      landing.current = null;
      turn.current += 1;
      came.current = "going";
      setReturnedTo(null);
      if (from !== null) now.current.visits.leave(from);
    };
    const take = (way: "goBack" | "goForward", chosen?: Visit) => {
      const from = capture();
      if (from === null) return;
      turn.current += 1;
      const to = now.current.visits[way](from, chosen);
      if (to === null) return;
      void go(to);
      // To a file and off it the same stone stands: nothing comes that this could be said of.
      if (sameStone(to, from)) came.current = null;
    };
    const step = (way: "goBack" | "goForward", chosen?: Visit) => {
      const { view, visits } = now.current;
      const next = chosen ?? (way === "goBack" ? visits.back : visits.forward);
      if (next === null) return;
      const run = () => {
        const cur = now.current;
        const here = capture();
        const open = cur.view.file(true);
        const stack = way === "goBack" ? cur.visits.all().back : cur.visits.all().forward;
        const start = chosen === undefined ? stack.length - 1 : stack.indexOf(chosen);
        let target: Visit | null = null;
        for (let i = start; i >= 0; i -= 1) {
          const candidate = stack[i];
          if (here !== null && sameVisit(candidate, here)) continue;
          if (candidate.stand.at === "room" && !cur.view.isRoomHere?.(candidate.stand.view)) {
            continue;
          }
          if (candidate.stand.at === "place" && !cur.view.placeIsHere(candidate.stand.id)) {
            continue;
          }
          target = candidate;
          break;
        }
        // To a room, or off an answer/room to the file already open underneath, that file is not left.
        const needAway =
          open !== null &&
          target !== null &&
          target.stand.at !== "room" &&
          !isSameLeaf(target.file ?? null, open);
        if (!needAway) {
          take(way, chosen);
          return;
        }
        const hiding = cur.view.room != null ? cur.view.makeRoomWay : undefined;
        hiding?.(true);
        let done = false;
        const restoreRoom = () => {
          if (done) return;
          done = true;
          hiding?.(false);
        };
        try {
          cur.view.away(() => {
            restoreRoom();
            take(way, chosen);
          }, restoreRoom);
        } catch (err) {
          restoreRoom();
          throw err;
        }
      };
      // Also off what stands over the map and is no step itself (`RoomOnRiver.apart`); with nothing there it goes at once.
      if (view.leaveRoom !== undefined) view.leaveRoom(run);
      else run();
    };
    const stay = () => {
      landing.current = null;
      now.current.view.river.stay();
    };
    const back = () => take("goBack");
    return {
      leave,
      leaveUnder: () => {
        const from = capture(null, now.current.view.room == null);
        turn.current += 1;
        came.current = "going";
        setReturnedTo(null);
        if (from !== null) now.current.visits.leave(from);
      },
      toUnder: () => {
        const { view, standing, visits } = now.current;
        if (standing === null) return;
        const { back: last } = visits;
        if (last?.stand.at === "map" && sameFocus(last.request.focus, view.frame?.focus ?? null)) {
          back();
          return;
        }
        // Reached from another feature: the way they came stays behind them, and this is no visit.
        turn.current += 1;
        came.current = null;
        setStanding(null);
        view.focusRiver("map");
      },
      toMap: (focus: string | null) => {
        if (now.current.standing === null) return;
        if (sameFocus(focus, now.current.view.frame?.focus ?? null)) setStanding(null);
        else leavingPlace.current = true;
      },
      standAt: (id: string, onlyFresh = false, through: string | null = null) => {
        const { standing, view } = now.current;
        if (view.answer === null && standing?.id === id) {
          setStanding({ id, onlyFresh });
          view.focusRiver("place");
          return;
        }
        leave(through);
        leavingPlace.current = false;
        view.setRow(null);
        if (view.searching) view.endSearch();
        view.placeKept.current = null;
        // A travel still on its way would change the map under the feature, and what is behind it.
        stay();
        setStanding({ id, onlyFresh });
        view.focusRiver("place");
      },
      setOnlyFresh: (onlyFresh: boolean) =>
        setStanding((held) => (held === null ? held : { ...held, onlyFresh })),
      goBack: () => step("goBack"),
      goForward: () => step("goForward"),
      goStraight: step,
      visited: () => now.current.visits.all(),
      landing: {
        get current() {
          return now.current.view.river.settled() ? null : landing.current;
        },
      },
      stay,
      came,
      offFile: () => {
        const here = capture();
        const { back: last } = now.current.visits;
        // Reached another way, as by a link: there is no list behind it to go back to.
        if (here === null || last === null || last.file != null || !sameStone(last, here)) {
          return false;
        }
        back();
        return true;
      },
      forget: (gone: (visit: Visit) => boolean) => {
        const here = capture();
        if (here !== null) now.current.visits.drop(gone, here);
      },
      settle: () => setReturnedTo(null),
      ticket: () => turn.current,
      press: () => {
        turn.current += 1;
        return turn.current;
      },
      settleUnder: () => {
        const here = capture();
        if (here !== null) now.current.visits.drop(() => false, here);
      },
      capture,
    };
  }, [capture, go, ledToMap]);

  return {
    standing: view.answer === null ? standing : null,
    under: view.answer === null ? null : standing,
    back: visits.back?.title ?? null,
    forward: visits.forward?.title ?? null,
    backTo: visits.back?.stand.at ?? null,
    backToConnections: !!visits.back?.row?.connections,
    returnedTo,
    ...actions,
  };
}
