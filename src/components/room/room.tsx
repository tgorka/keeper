/**
 * The room a view stands in over the River's map (D-123): a bar, and under it the view, in one box with two sizes. On the `stone`
 * it lies on the face of the enlarged rock, with the river alive around it; `full` covers the map. Going between them changes the
 * box alone: the view is mounted once.
 *
 * The box lies beside the map in the page, never in it: what is pressed or typed here would else be heard by the map too. Nothing
 * around the view has a transform or a filter, for pages and native views are placed by their rectangle.
 */
import "./room.css";
import { ArrowLeft, Maximize2 } from "lucide-react";
import {
  type KeyboardEvent,
  type MouseEvent,
  type ReactNode,
  type RefObject,
  useCallback,
  useEffect,
  useId,
  useLayoutEffect,
  useMemo,
  useReducer,
  useRef,
  useState,
} from "react";
import { useStore } from "zustand";
import { linuxChords, readChord, underDialog } from "@/lib/chord";
import { keepQuiet } from "@/lib/quiet";
import { PaneWidthProvider } from "@/lib/room/pane-width";
import {
  type EntryRef,
  type LeaveWhy,
  type Rect,
  type Room,
  RoomContext,
  type RoomSize,
} from "@/lib/room/room";
import { chooseRoomSize, fullOnceStore, type RoomView, roomSizeStore } from "@/lib/room/rooms";
import { leafDraftsStore } from "@/lib/stores/leaf-drafts";
import { notesVaultsStore } from "@/lib/stores/notes-vaults";
import { cn } from "@/lib/utils";
import { notePathForFile } from "@/lib/vault-link";

/** How long a map that is only just coming may take to say where its stone is, before the view has all of it. */
export const STONE_COMES_MS = 700;
/** Whoever has not typed for this long has stopped. */
const TYPED_MS = 1_500;

/** What the shell asks of the room that stands. */
export interface RoomHandle {
  /** The box, once it is drawn. */
  box(): HTMLElement | null;
  /** Asks the view whether it may go; `null` where nobody wants to be asked. */
  ask(why: LeaveWhy): Promise<boolean> | null;
  /** One step back inside the view (`room.within`); `false` when there is none. */
  within(): boolean;
  /** Escape on the map beside the stone: a step inside the view, else straight out to the river. */
  back(): void;
  /** The focus goes into the view, where it was last. */
  focus(): void;
  owns(event: Event): boolean;
}

export interface RoomProps {
  view: RoomView;
  title: string;
  /** Where the stone's face is; `null` where there is none for it, `undefined` while the map has not said. */
  face: Rect | null | undefined;
  /** Named faces in bounding-box-local coordinates when the room stands on several stones; `null` for one stone. */
  faces?: Readonly<Record<string, Rect>> | null;
  /** Something of the map's is unfolded over the stones. */
  makesWay: boolean;
  handle: RefObject<RoomHandle | null>;
  /** Off to the map, the focus back on what the room was opened by, unless `focus` says that it goes elsewhere. */
  onLeave(focus?: "elsewhere"): void;
  /** One history step back once `room.within` returns `false`; falls back to `onLeave` when absent. */
  onBack?(): void;
  /** One history step forward from this room. */
  onForward?(): void;
  /** Id-only inner place reported by the view via `room.place(ids)`. */
  onPlace?(view: RoomView, ids: unknown): void;
  /** The size it is drawn in now; `null` as it goes. */
  onSize(size: RoomSize | null): void;
  onNeed(px: number): void;
  /** What stands at the right of the bar in full screen, where the map's own bar is covered. */
  end?: ReactNode;
  children: ReactNode;
}

const isField = (target: EventTarget | null): boolean =>
  target instanceof HTMLElement &&
  (target.isContentEditable || target.matches("input, textarea, select"));

const isNowhere = (target: EventTarget | null): boolean =>
  target === document.body || target === document.documentElement;

export default function RoomOverRiver(props: RoomProps) {
  const { view, title, face, faces = null, makesWay, handle, onSize, children } = props;
  const latest = useRef(props);
  latest.current = props;
  const [, again] = useReducer((n: number) => n + 1, 0);
  const box = useRef<HTMLElement>(null);
  const heading = useRef<HTMLHeadingElement>(null);
  const backButton = useRef<HTMLButtonElement>(null);
  const fullButton = useRef<HTMLButtonElement>(null);
  const name = useId();

  // ── The size ──

  /** What the person asks for now. What a small map forces is only drawn, and goes when there is room again. */
  const [asked, setAsked] = useState<RoomSize>(() =>
    roomSizeStore.getState().full[view] ? "full" : "stone",
  );
  const once = useStore(fullOnceStore, (s) => s.view === view);
  useLayoutEffect(() => {
    if (!once) return;
    fullOnceStore.setState({ view: null });
    setAsked("full");
  }, [once]);
  const choose = useCallback((size: RoomSize) => {
    chooseRoomSize(latest.current.view, size === "full");
    setAsked(size);
  }, []);
  const unknown = face === undefined;
  const [late, setLate] = useState(false);
  useEffect(() => {
    if (!unknown || late) return;
    const timer = setTimeout(() => setLate(true), STONE_COMES_MS);
    return () => clearTimeout(timer);
  }, [unknown, late]);
  /** A map that came late takes the view from nobody who has begun with it. */
  const touched = useRef(false);
  const [known, setKnown] = useState(!unknown);
  if (!unknown && !known) {
    setKnown(true);
    if (late && touched.current) setAsked("full");
  }

  const holds = useRef(new Set<symbol>());
  const waits = unknown && asked === "stone" && !late;
  const fits = face != null;
  const next: {
    size: RoomSize;
    face: Rect | null;
    faces: Readonly<Record<string, Rect>> | null;
  } =
    asked === "stone" && fits
      ? { size: "stone", face, faces }
      : { size: "full", face: null, faces: null };
  const placed = useRef(next);
  if (holds.current.size === 0) placed.current = next;
  const { size, face: at, faces: rawFaces } = placed.current;
  const onStone = size === "stone";
  const faceCount = onStone && rawFaces !== null ? Object.keys(rawFaces).length : 0;
  const activeFaces = faceCount >= 2 ? rawFaces : null;
  /** What there is to come back to from full screen. */
  const stoneThere = !onStone && fits;

  useLayoutEffect(() => {
    if (!waits) onSize(size);
  }, [waits, size, onSize]);
  useLayoutEffect(() => () => latest.current.onSize(null), []);

  // ── The ways out ──

  const steps = useRef<(() => boolean)[]>([]);
  const guards = useRef<((why: LeaveWhy) => Promise<boolean>)[]>([]);
  const stepInside = useCallback(() => [...steps.current].reverse().some((step) => step()), []);
  const back = useCallback(() => {
    if (!stepInside()) latest.current.onLeave();
  }, [stepInside]);
  const stepBack = useCallback(() => {
    if (stepInside()) return;
    if (latest.current.onBack !== undefined) latest.current.onBack();
    else latest.current.onLeave();
  }, [stepInside]);
  const stepForward = useCallback(() => {
    latest.current.onForward?.();
  }, []);
  const now = useRef({ stoneThere });
  now.current = { stoneThere };
  const outwards = useCallback(() => {
    if (stepInside()) return;
    // It says nothing of what the person prefers: the button does.
    if (now.current.stoneThere) setAsked("stone");
    else latest.current.onLeave();
  }, [stepInside]);

  // ── Whose a key is, as an open file has it ──

  const pointing = useRef(false);
  /** What came through the view from a menu or a dialog of its own, which stand elsewhere in the page. */
  const through = useRef<Event | null>(null);
  useEffect(() => {
    const elsewhere = ({ target }: FocusEvent) => {
      if (target instanceof Node && !box.current?.contains(target)) pointing.current = false;
    };
    document.addEventListener("focusin", elsewhere);
    return () => document.removeEventListener("focusin", elsewhere);
  }, []);
  const lastIn = useRef<HTMLElement | null>(null);
  const focusIn = useCallback(() => {
    const at = box.current?.contains(lastIn.current) ? lastIn.current : heading.current;
    at?.focus({ preventScroll: true });
  }, []);
  useLayoutEffect(() => {
    const mine: RoomHandle = {
      box: () => box.current,
      ask: (why) =>
        guards.current.length === 0
          ? null
          : (async () => {
              for (const guard of [...guards.current].reverse()) {
                if (!(await guard(why))) return false;
              }
              return true;
            })(),
      // Nor is there a step inside what nobody sees: it might be the Cancel of a draft.
      within: () => !latest.current.makesWay && stepInside(),
      back: () => {
        if (!latest.current.makesWay) back();
      },
      // Once what stood over it has gone.
      focus: () => void requestAnimationFrame(focusIn),
      // Nobody is in it while something of the map's stands over it, wherever the pointer was last.
      owns: (event) =>
        !latest.current.makesWay &&
        (through.current === event ||
          (event.target instanceof Node && box.current?.contains(event.target) === true) ||
          (pointing.current && (event.target == null || isNowhere(event.target)))),
    };
    handle.current = mine;
    return () => {
      if (handle.current === mine) handle.current = null;
    };
  }, [handle, stepInside, back, focusIn]);

  /** Of a key that is the room's; whether it was one of its own. */
  const onRoomKey = (event: globalThis.KeyboardEvent): boolean => {
    const { key, altKey, ctrlKey, metaKey, shiftKey } = event;
    const plain = !ctrlKey && !metaKey && !shiftKey;
    // Held down it is one press: it must not run through the field, the size and the view.
    if (key === "Escape" && plain && !altKey) {
      if (event.repeat) return true;
      if (isField(event.target)) heading.current?.focus({ preventScroll: true });
      else outwards();
      return true;
    }
    if (key === "ArrowLeft" && altKey && plain && !isField(event.target)) {
      if (event.repeat) return true;
      stepBack();
      return true;
    }
    if (key === "ArrowRight" && altKey && plain && !isField(event.target)) {
      if (event.repeat) return true;
      stepForward();
      return true;
    }
    return false;
  };
  const nowhere = useRef(onRoomKey);
  nowhere.current = onRoomKey;
  useEffect(() => {
    // With the focus nowhere a key goes to the page, and the map under full screen does not listen. While something of the map's
    // stands over the room, it is that one's.
    const hear = (event: globalThis.KeyboardEvent) => {
      if (
        latest.current.makesWay ||
        event.defaultPrevented ||
        event.isComposing ||
        !isNowhere(event.target)
      )
        return;
      if (underDialog() || !nowhere.current(event)) return;
      event.preventDefault();
      event.stopPropagation();
    };
    // Before a button that has the focus takes its Enter.
    const hearSize = (event: globalThis.KeyboardEvent) => {
      if (latest.current.makesWay || event.key !== "Enter" || !event.shiftKey) return;
      if (event.isComposing) return;
      const { mod, option } = readChord(event);
      if (!mod || option || underDialog()) return;
      event.preventDefault();
      event.stopPropagation();
      if (event.repeat) return;
      if (now.current.stoneThere) choose("stone");
      else if (latest.current.face != null) choose("full");
    };
    window.addEventListener("keydown", hear);
    window.addEventListener("keydown", hearSize, true);
    return () => {
      window.removeEventListener("keydown", hear);
      window.removeEventListener("keydown", hearSize, true);
    };
  }, [choose]);

  // ── The focus ──

  const drawn = !waits;
  useLayoutEffect(() => {
    if (drawn) heading.current?.focus({ preventScroll: true });
  }, [drawn]);
  // What was pressed to change the size may have gone with it.
  const was = useRef(size);
  useLayoutEffect(() => {
    if (was.current === size) return;
    was.current = size;
    const { activeElement } = document;
    if (isNowhere(activeElement) || activeElement === null || activeElement === backButton.current)
      (size === "stone" ? fullButton : backButton).current?.focus({ preventScroll: true });
  }, [size]);
  // Whoever folds the search again goes on where they were.
  const hidden = makesWay;
  const wasHidden = useRef(hidden);
  useEffect(() => {
    if (wasHidden.current === hidden) return;
    wasHidden.current = hidden;
    if (hidden) return;
    // Once the map has given it, and the browser has taken it from what is out of reach.
    const frame = requestAnimationFrame(() => {
      const { activeElement } = document;
      const elsewhere = activeElement !== null && !isNowhere(activeElement);
      if (!elsewhere || activeElement.closest("[inert]") !== null) focusIn();
    });
    return () => cancelAnimationFrame(frame);
  }, [hidden, focusIn]);

  // ── Whoever types is not to wait for the map ──

  const typing = useRef<{ over: number | undefined; letGo: (() => void) | null }>({
    over: undefined,
    letGo: null,
  });
  const typed = () => {
    const held = typing.current;
    held.letGo ??= keepQuiet();
    window.clearTimeout(held.over);
    held.over = window.setTimeout(() => {
      held.letGo?.();
      held.letGo = null;
    }, TYPED_MS);
  };
  useEffect(() => {
    const held = typing.current;
    return () => {
      window.clearTimeout(held.over);
      held.letGo?.();
      held.letGo = null;
    };
  }, []);

  // ── What the view is given ──

  const [pane, setPane] = useState<HTMLElement | null>(null);
  /** `null` until the box was measured: a view that is mounted before it would be laid out for the window. */
  const [measured, setMeasured] = useState<{ width: number; height: number } | null>(null);
  useLayoutEffect(() => {
    if (pane === null) return;
    const measure = () => {
      const { clientWidth: width, clientHeight: height } = pane;
      setMeasured((last) =>
        last?.width === width && last.height === height ? last : { width, height },
      );
    };
    measure();
    const observer = new ResizeObserver(measure);
    observer.observe(pane);
    return () => observer.disconnect();
  }, [pane]);
  // The room is the landmark by the view's name: the pane's own section, which has it too, is a group in it.
  useLayoutEffect(() => {
    if (pane === null) return;
    const group = () => {
      for (const own of pane.querySelectorAll(":scope > section"))
        own.setAttribute("role", "group");
    };
    group();
    const drawn = new MutationObserver(group);
    drawn.observe(pane, { childList: true });
    return () => drawn.disconnect();
  }, [pane]);
  const acts = useMemo(() => {
    const listed =
      <T,>(list: { current: T[] }) =>
      (one: T) => {
        list.current = [...list.current, one];
        return () => {
          list.current = list.current.filter((other) => other !== one);
        };
      };
    return {
      within: listed(steps),
      beforeLeave: listed(guards),
      need: (px: number) => latest.current.onNeed(px),
      hold: () => {
        const one = Symbol();
        holds.current.add(one);
        return () => {
          if (holds.current.delete(one) && holds.current.size === 0) again();
        };
      },
      bar: () => {},
      place: (ids: unknown) => latest.current.onPlace?.(latest.current.view, ids),
      leadToOpen: ({ domain, node, entryId, path }: EntryRef) => {
        const open = leafDraftsStore.getState().openLeaf;
        if (open?.place.drive.domain !== domain) return false;
        const its = [open.place.id, open.node.id, open.found?.place.id];
        const matchesNode = node !== undefined && its.includes(node);
        const matchesEntry = entryId !== undefined && open.entryId === entryId;
        // A note is open before its drive has said which entry it is. One without a link is in no drive here.
        const { note } = open;
        const vault = notesVaultsStore.getState().vaults?.find(({ id }) => id === note?.vaultId);
        const liesThere =
          path !== undefined &&
          open.node.link !== "" &&
          note?.path !== undefined &&
          vault !== undefined &&
          notePathForFile([vault], vault.profileId, path)?.vaultPath === note.path;
        if (!matchesNode && !matchesEntry && !liesThere) return false;
        latest.current.onLeave("elsewhere");
        return true;
      },
    };
  }, []);
  const barFace = useMemo<Rect | null>(() => {
    if (activeFaces === null) return null;
    if (activeFaces.editor !== undefined) return activeFaces.editor;
    let right: Rect | null = null;
    for (const rect of Object.values(activeFaces)) {
      if (right === null || rect.left + rect.width > right.left + right.width) right = rect;
    }
    return right;
  }, [activeFaces]);
  const room = useMemo<Room>(
    () => ({
      ...acts,
      width: measured?.width ?? 0,
      height: measured?.height ?? 0,
      size,
      hidden,
      faces: activeFaces,
    }),
    [acts, measured, size, hidden, activeFaces],
  );

  if (waits) return null;
  const chord = linuxChords() ? "Alt+Shift+Enter" : "⌘⇧Enter";
  const own = (event: { target: EventTarget }) =>
    event.target instanceof Node && box.current?.contains(event.target) === true;
  return (
    <section
      ref={box}
      aria-labelledby={name}
      data-room={view}
      data-size={size}
      data-faces={activeFaces !== null ? faceCount : undefined}
      data-hidden={hidden ? "" : undefined}
      inert={hidden}
      className={cn("room", onStone && "dark room-river")}
      style={at ?? undefined}
      onFocusCapture={(event) => {
        lastIn.current = event.target;
      }}
      onInputCapture={typed}
      onKeyDownCapture={(event) => {
        touched.current = true;
        through.current = event.nativeEvent;
      }}
      onPasteCapture={(event) => {
        through.current = event.nativeEvent;
      }}
      onPointerDownCapture={() => {
        touched.current = true;
        pointing.current = true;
      }}
      onPointerMove={() => {
        pointing.current = true;
      }}
      onPointerLeave={() => {
        pointing.current = false;
      }}
      onKeyDown={(event: KeyboardEvent<HTMLElement>) => {
        if (event.defaultPrevented || event.nativeEvent.isComposing || !own(event)) return;
        if (!onRoomKey(event.nativeEvent)) return;
        event.preventDefault();
        event.stopPropagation();
      }}
      onMouseUp={(event: MouseEvent<HTMLElement>) => {
        // The mouse's own back and forward: the page's history is not keeper's.
        if (event.defaultPrevented || (event.button !== 3 && event.button !== 4)) return;
        if (event.altKey || event.ctrlKey || event.metaKey || event.shiftKey) return;
        event.preventDefault();
        event.stopPropagation();
        if (event.button === 3) stepBack();
        else stepForward();
      }}
    >
      <header
        className="room-bar"
        style={
          barFace !== null
            ? { left: barFace.left, top: barFace.top, width: barFace.width }
            : undefined
        }
      >
        <button
          ref={backButton}
          type="button"
          className="room-button room-back"
          onClick={() => (stoneThere ? choose("stone") : props.onLeave())}
        >
          <ArrowLeft aria-hidden="true" />
          {stoneThere ? "Back to the stone" : "Back to river"}
        </button>
        {!onStone && (
          <span className="room-key" aria-hidden="true">
            Esc
          </span>
        )}
        <h1 ref={heading} id={name} className="room-title" tabIndex={-1}>
          {title}
        </h1>
        {onStone && (
          <button
            ref={fullButton}
            type="button"
            className="room-button room-full"
            title={`Full screen (${chord})`}
            onClick={() => choose("full")}
          >
            Full screen
            <Maximize2 aria-hidden="true" />
          </button>
        )}
        {!onStone && props.end !== undefined && <div className="room-end">{props.end}</div>}
        <p role="status" className="sr-only">
          {title}, {onStone ? "on the stone" : "full screen"}
        </p>
      </header>
      <PaneWidthProvider box={pane}>
        <RoomContext value={room}>
          <div ref={setPane} className="room-pane">
            {measured !== null && children}
          </div>
        </RoomContext>
      </PaneWidthProvider>
    </section>
  );
}
