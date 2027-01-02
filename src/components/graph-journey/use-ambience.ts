/**
 * The River view's ambience, as state (journey E02 S5; INV-16, RJ/AD-12): the Light and Motion
 * the person chose (kept per device in one cookie), whether ambient motion runs now (Motion on,
 * the document visible, the window focused, the map in sight, nobody typing, and the page not having
 * to draw every frame of it itself), the lanterns hot under the pointer and kept lit in this view,
 * the one tap ripple on open water, and the calico's pose.
 *
 * Pointer handlers sit on the map. They hit-test against the backdrop's rect, cached when it is
 * attached, when it or the map resizes (ResizeObserver) or the pointer enters the map, and read
 * again on every click; they never read layout per frame: `pointermove` is folded into one
 * animation frame. An event whose target is a stone, a
 * label, an edge pill or any control is the map's own, never the art's.
 */
import {
  type MouseEvent as ReactMouseEvent,
  type PointerEvent as ReactPointerEvent,
  type RefCallback,
  useCallback,
  useEffect,
  useLayoutEffect,
  useRef,
  useState,
} from "react";
import { readCookies, writeCookie } from "@/components/ui/cookie-writer";
import { useReducedMotion } from "@/hooks/use-reduced-motion";
import { isQuiet, onQuiet } from "@/lib/quiet";
import {
  ambienceCookie,
  insideWater,
  type Light,
  lanternAt,
  motionAtStart,
  nextLight,
  nextPose,
  type Pose,
  readAmbience,
  SCENES,
  type SceneId,
  type ScenePoint,
  type StoredAmbience,
} from "./ambience.ts";

/** What the pointer may be over that belongs to the map, not the art behind it. */
const MAP_OWN =
  ".journey-search, .journey-stone, .journey-label, .journey-pill, .journey-water-inspector, .journey-bank-pager, .journey-bank-track, .journey-spike, button, a, input, select, textarea, [role='link']";
const CALICO = ".journey-calico";

/** `(x, y)` client pixels as stage percent of the backdrop's cached `rect`. */
function toScene(rect: DOMRect | null, x: number, y: number): ScenePoint | null {
  if (rect === null || rect.width <= 0 || rect.height <= 0) return null;
  return { x: ((x - rect.left) / rect.width) * 100, y: ((y - rect.top) / rect.height) * 100 };
}

const owns = (target: EventTarget | null, selector: string) =>
  target instanceof Element && target.closest(selector) !== null;

/**
 * Whether ambient animation runs: off (Motion off), paused (hidden or unfocused), held (the window is
 * looked at, and the ambience stands so as not to be in the way) or running. What the person's own
 * press set going, a ripple or a heart, runs while it is held.
 */
export type AmbientState = "off" | "paused" | "held" | "running";

/** A person who has not typed for this long has stopped. */
const TYPED_MS = 1_500;

export interface ExternalHold {
  get(): boolean;
  subscribe(listener: () => void): () => void;
}

/**
 * Whether somebody types, in the map or beside it: each letter is to be on the screen before the next
 * leaf is.
 */
function useTyping(active: boolean, held?: ExternalHold): boolean {
  const [typing, setTyping] = useState(false);
  useEffect(() => {
    if (!active) {
      setTyping(false);
      return;
    }
    let began: number | undefined;
    let over: number | undefined;
    const onInput = () => {
      if (held?.get()) return;
      window.clearTimeout(over);
      over = window.setTimeout(() => setTyping(false), TYPED_MS);
      // Never here: a state set by a listener of the page's own is drawn before React's hears of the
      // same event, and a field it controls is given its old value back. The letter is gone.
      window.clearTimeout(began);
      began = window.setTimeout(() => setTyping(true), 0);
    };
    document.addEventListener("input", onInput, true);
    return () => {
      window.clearTimeout(began);
      window.clearTimeout(over);
      document.removeEventListener("input", onInput, true);
    };
  }, [active, held]);
  return active && typing;
}

/** The view has come up by then, and what its first frames cost is no longer in them. */
const SETTLED_MS = 1_200;
/**
 * How many frames are timed. The second quickest says it: where the page draws them itself none is
 * quick, and where it does not, some are, however busy it is with other things.
 */
const TIMED = 6;
/** Half of a frame's time. Moved by a graphics card it takes 0 to 3 ms, drawn by the page 60 to 300. */
const LIGHT_FRAME_MS = 8;

/**
 * Whether the page has to draw each frame of the ambience itself: on a virtual screen, or wherever
 * WebKit does without the graphics card, every moving leaf has the stones, their shadows and their
 * words under it painted again, 60 times a second, and a letter typed waits for all of it. Nothing
 * tells the page so; how long its frames hold it does. Asked once, when the ambience has run for a
 * while, and once more after `again`.
 */
function useDrawsItself(running: boolean, held?: ExternalHold): { heavy: boolean; again(): void } {
  const [heavy, setHeavy] = useState<boolean | null>(null);
  const ask = running && heavy === null;
  useEffect(() => {
    if (!ask || typeof MessageChannel === "undefined") return;
    const { port1, port2 } = new MessageChannel();
    const samples: number[] = [];
    let frame = 0;
    let began = 0;
    const isPaused = () => isQuiet() || Boolean(held?.get());
    const time = () => {
      began = performance.now();
      // The first task after the frame: style, layout and paint are behind it.
      port2.postMessage(null);
    };
    port1.onmessage = () => {
      if (isPaused()) return;
      samples.push(performance.now() - began);
      if (samples.length < TIMED) {
        frame = requestAnimationFrame(time);
        return;
      }
      samples.sort((a, b) => a - b);
      setHeavy(samples[1] > LIGHT_FRAME_MS);
    };
    let settled: number | undefined;
    // Nothing moves while it is quiet, and what somebody else does then would be timed: it begins anew after it.
    const begin = () => {
      window.clearTimeout(settled);
      cancelAnimationFrame(frame);
      samples.length = 0;
      if (isPaused()) return;
      settled = window.setTimeout(() => {
        frame = requestAnimationFrame(time);
      }, SETTLED_MS);
    };
    begin();
    const leave = onQuiet(begin);
    const leaveHeld = held?.subscribe(begin);
    return () => {
      leave();
      leaveHeld?.();
      window.clearTimeout(settled);
      cancelAnimationFrame(frame);
      port1.close();
    };
  }, [ask, held]);
  return { heavy: heavy === true, again: () => setHeavy(null) };
}

export interface TapRipple extends ScenePoint {
  id: number;
}

export interface MapPointerHandlers {
  onPointerEnter(event: ReactPointerEvent<HTMLElement>): void;
  onPointerMove(event: ReactPointerEvent<HTMLElement>): void;
  onPointerLeave(): void;
  onClick(event: ReactMouseEvent<HTMLElement>): void;
}

export interface Ambience {
  light: Light;
  /** Whether the person's Motion is on (reduced motion at start, the toggle after). */
  motion: boolean;
  ambient: AmbientState;
  /** The lantern under the pointer, or `-1`. */
  hot: number;
  /** The lanterns clicked lit in this view (cleared when the focus moves). */
  lit: ReadonlySet<number>;
  ripple: TapRipple | null;
  /** The calico's pose as shown (hover turns its head while it has its back turned). */
  pose: Pose;
  setLight(light: Light): void;
  cycleLight(): void;
  toggleMotion(): void;
  clearRipple(): void;
  /** The Journey backdrop: the art's own rect, which every hit-test maps into. */
  backdropRef: RefCallback<HTMLElement>;
  handlers: MapPointerHandlers;
}

/**
 * The ambience of a view on `scene` (Journey's landscape; `null` in Chart) focused on `focus`, with
 * the map `covered` or not: under the open search, a menu or a dialog nobody watches the water.
 */
export function useAmbience(
  scene: SceneId | null,
  focus: string | null,
  covered = false,
  held?: ExternalHold,
): Ambience {
  const reduced = useReducedMotion();
  const kept = useRef<StoredAmbience | null>(null);
  if (kept.current === null) {
    kept.current =
      typeof document === "undefined" ? { light: null, motion: null } : readAmbience(readCookies());
  }
  const [light, showLight] = useState<Light>(() => kept.current?.light ?? "soft-shade");
  // The person's toggle this session; until then the start rule (E02-REQ-41, E02-REQ-43).
  const [session, setSession] = useState<boolean | null>(null);
  const motion = session ?? motionAtStart(reduced, kept.current.motion);

  const [visible, setVisible] = useState(
    () => typeof document === "undefined" || document.visibilityState !== "hidden",
  );
  const [focused, setFocused] = useState(
    () =>
      typeof document === "undefined" ||
      typeof document.hasFocus !== "function" ||
      document.hasFocus(),
  );
  useEffect(() => {
    const onVisibility = () => setVisible(document.visibilityState !== "hidden");
    const onFocus = () => setFocused(true);
    const onBlur = () => setFocused(false);
    document.addEventListener("visibilitychange", onVisibility);
    window.addEventListener("focus", onFocus);
    window.addEventListener("blur", onBlur);
    return () => {
      document.removeEventListener("visibilitychange", onVisibility);
      window.removeEventListener("focus", onFocus);
      window.removeEventListener("blur", onBlur);
    };
  }, []);
  const watched = motion && visible && focused;
  const typing = useTyping(watched && !covered, held);
  const moves = watched && !covered && !typing;
  const drawn = useDrawsItself(moves, held);
  const ambient: AmbientState = !motion
    ? "off"
    : !watched
      ? "paused"
      : !moves || drawn.heavy
        ? "held"
        : "running";

  const write = (next: StoredAmbience) => {
    kept.current = next;
    try {
      writeCookie(ambienceCookie(next));
    } catch {
      // A jar that refuses the write costs the person the restore, never the choice.
    }
  };
  const setLight = (next: Light) => {
    showLight(next);
    write({ light: next, motion: kept.current?.motion ?? null });
  };
  const cycleLight = () => setLight(nextLight(light));
  const toggleMotion = () => {
    const next = !motion;
    setSession(next);
    // Switched on by hand, it is a wish to see it: it is timed again.
    drawn.again();
    // A tap ripple belongs to the motion it started in: it never replays when Motion comes back.
    setRipple(null);
    write({ light: kept.current?.light ?? null, motion: next });
  };

  // Lit lanterns, the ripple and the hot lantern belong to one place: travel clears them, a watch
  // tick (the same focus) keeps them. Derived from the previous render, never a ref written while
  // rendering.
  const [lit, setLit] = useState<ReadonlySet<number>>(() => new Set());
  const [hot, setHot] = useState(-1);
  const [ripple, setRipple] = useState<TapRipple | null>(null);
  const place = `${scene ?? "chart"} ${focus ?? ""}`;
  const [placed, setPlaced] = useState(place);
  if (placed !== place) {
    setPlaced(place);
    setLit(new Set());
    setHot(-1);
    setRipple(null);
  }

  const [base, setBase] = useState<Pose>(1);
  const [hover, setHover] = useState(false);
  const pose: Pose = hover && base === 1 ? 2 : base;
  // Whether the last pointer move was over the cat: only a fresh enter turns its head, so a click
  // (which ends the hover) lets the back pose show under a mouse still resting there.
  const overCalico = useRef(false);

  // ── Hit-tests ──
  const rect = useRef<DOMRect | null>(null);
  const backdrop = useRef<HTMLElement | null>(null);
  const measure = useCallback(() => {
    rect.current = backdrop.current?.getBoundingClientRect() ?? null;
  }, []);
  const backdropRef = useCallback<RefCallback<HTMLElement>>(
    (element) => {
      backdrop.current = element;
      if (element === null) {
        rect.current = null;
        return;
      }
      measure();
      if (typeof ResizeObserver === "undefined") return;
      const observer = new ResizeObserver(measure);
      observer.observe(element);
      // A height-bound map moves the backdrop sideways without resizing it when a panel opens or
      // folds: the map's own resize is the signal.
      if (element.parentElement !== null) observer.observe(element.parentElement);
      return () => {
        observer.disconnect();
        if (backdrop.current === element) {
          backdrop.current = null;
          rect.current = null;
        }
      };
    },
    [measure],
  );
  // While it is quiet (or search is unfolded) it stands still, as it does for typing. Past React on
  // purpose: a state here would draw all of the map at the very moment somebody asked for the
  // frames. React writes the attribute at a change of its own, so this follows each of them.
  const ambientRef = useRef(ambient);
  ambientRef.current = ambient;
  useLayoutEffect(() => {
    let lastView: HTMLElement | null = null;
    const show = () => {
      const view =
        scene === null ? null : (backdrop.current?.closest<HTMLElement>("[data-ambient]") ?? null);
      if (view) {
        lastView = view;
        view.dataset.ambient =
          ambient === "running" && (isQuiet() || Boolean(held?.get())) ? "held" : ambient;
      }
    };
    show();
    const off = [onQuiet(show), held?.subscribe(show)];
    return () => {
      for (const stop of off) stop?.();
      if (lastView) lastView.dataset.ambient = ambientRef.current;
    };
  }, [ambient, held, scene]);
  useEffect(() => {
    window.addEventListener("resize", measure);
    return () => window.removeEventListener("resize", measure);
  }, [measure]);

  const sceneData = scene === null ? null : SCENES[scene];
  // The rAF callback reads the scene through a ref, kept by an effect (never written in render).
  const sceneRef = useRef(sceneData);
  useEffect(() => {
    sceneRef.current = sceneData;
  }, [sceneData]);
  const pending = useRef<{
    x: number;
    y: number;
    target: EventTarget | null;
    mouse: boolean;
  } | null>(null);
  const frame = useRef(0);
  const flush = useCallback(() => {
    frame.current = 0;
    const move = pending.current;
    if (move === null) return;
    pending.current = null;
    const point = toScene(rect.current, move.x, move.y);
    const lanterns = sceneRef.current?.lanterns;
    const next =
      lanterns === undefined || point === null || owns(move.target, `${MAP_OWN}, ${CALICO}`)
        ? -1
        : lanternAt(point, lanterns);
    setHot((previous) => (previous === next ? previous : next));
    const over = move.mouse && owns(move.target, CALICO);
    if (!over) setHover(false);
    else if (!overCalico.current) setHover(true);
    overCalico.current = over;
  }, []);
  useEffect(() => () => cancelAnimationFrame(frame.current), []);

  const handlers: MapPointerHandlers = {
    onPointerEnter: () => measure(),
    onPointerMove: (event) => {
      pending.current = {
        x: event.clientX,
        y: event.clientY,
        target: event.target,
        mouse: event.pointerType === "mouse",
      };
      if (frame.current === 0) frame.current = requestAnimationFrame(flush);
    },
    onPointerLeave: () => {
      pending.current = null;
      overCalico.current = false;
      setHot(-1);
      setHover(false);
    },
    onClick: (event) => {
      if (owns(event.target, CALICO)) {
        setBase(nextPose(pose));
        setHover(false);
        return;
      }
      if (sceneData === null || owns(event.target, MAP_OWN)) return;
      // Measured on every click: a click is rare, and the backdrop may have moved since.
      measure();
      const point = toScene(rect.current, event.clientX, event.clientY);
      if (point === null) return;
      const lamp = lanternAt(point, sceneData.lanterns);
      if (lamp >= 0) {
        setLit((previous) => {
          const next = new Set(previous);
          if (next.has(lamp)) next.delete(lamp);
          else next.add(lamp);
          return next;
        });
        return;
      }
      if (motion && insideWater(point, sceneData.water)) {
        setRipple((previous) => ({ id: (previous?.id ?? 0) + 1, x: point.x, y: point.y }));
      }
    },
  };

  return {
    light,
    motion,
    ambient,
    hot,
    lit,
    ripple,
    pose,
    setLight,
    cycleLight,
    toggleMotion,
    clearRipple: () => setRipple(null),
    backdropRef,
    handlers,
  };
}
