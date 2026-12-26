/**
 * The narrow part beside an arrow, which opens the list of what lies that way (MW/AD-5). So do a long
 * press and a right press on the arrow, also on one that is disabled, and the arrow key down. It hears
 * them on what holds it and the arrow, so that the arrow itself knows nothing of a list.
 */
import { ChevronDown } from "lucide-react";
import { useEffect, useRef } from "react";
import { past, type Visit, type Visits, type Way } from "./visits";

/** What the list of a way is called. */
export const LIST_LABEL: Record<Way, string> = { back: "Places behind", forward: "Places ahead" };

/** How many visits a list shows. */
export const LISTED = 15;

/** What lies `way` from `here`, the nearest first. */
export function listed(visits: Visits, way: Way, here: Visit | null): Visit[] {
  return (here === null ? visits[way] : past(visits[way], here)).slice(-LISTED).reverse();
}

/** How long a press is held to be a long one. */
const LONG_MS = 450;
/** How far a finger may tremble meanwhile. */
const STILL_PX = 8;

export interface UnfoldProps {
  way: Way;
  /** The list is open. */
  open: boolean;
  /** Open it, or close it when it is open: `button` has the focus. Absent where nothing is to list. */
  onList?(button: HTMLButtonElement): void;
}

export function Unfold({ way, open, onList }: UnfoldProps) {
  const narrow = useRef<HTMLButtonElement>(null);
  const list = () => {
    // The menu gives the focus back to what had it.
    narrow.current?.focus();
    if (narrow.current !== null) onList?.(narrow.current);
  };
  const latest = useRef({ list, open });
  latest.current = { list, open };
  const offered = onList !== undefined;

  useEffect(() => {
    const whole = narrow.current?.parentElement;
    if (whole == null || !offered) return;
    const ends = new AbortController();
    const on = <K extends keyof HTMLElementEventMap>(
      type: K,
      hear: (event: HTMLElementEventMap[K]) => void,
      capture = false,
    ) => whole.addEventListener(type, hear, { capture, passive: false, signal: ends.signal });
    const its = (event: Event) => {
      event.preventDefault();
      event.stopPropagation();
    };
    let held: { timer: ReturnType<typeof setTimeout>; x: number; y: number } | null = null;
    /** This press has opened the list: what else the browser makes of it is nothing more. */
    let spent = false;
    const letGo = () => {
      clearTimeout(held?.timer);
      held = null;
    };
    ends.signal.addEventListener("abort", letGo);
    on("pointerdown", ({ button, target, clientX: x, clientY: y }) => {
      letGo();
      spent = false;
      if (button !== 0 || narrow.current?.contains(target as Node)) return;
      const timer = setTimeout(() => {
        held = null;
        spent = true;
        latest.current.list();
      }, LONG_MS);
      held = { timer, x, y };
    });
    on("pointermove", ({ clientX, clientY }) => {
      if (held !== null && Math.hypot(clientX - held.x, clientY - held.y) > STILL_PX) letGo();
    });
    for (const type of ["pointerup", "pointercancel", "pointerleave"] as const) on(type, letGo);
    on("touchend", (event) => {
      // Else the browser makes a press of the mouse of it, which would close the list again.
      if (spent) event.preventDefault();
    });
    on("contextmenu", (event) => {
      letGo();
      its(event);
      // A finger that is held asks for a menu too, after the long press or before it.
      if (!spent) latest.current.list();
      spent = true;
    });
    on(
      "click",
      (event) => {
        // A key's click has no count.
        if (!spent || event.detail === 0) return;
        spent = false;
        its(event);
      },
      true,
    );
    on("keydown", (event) => {
      spent = false;
      if (event.key !== "ArrowDown") return;
      if (event.ctrlKey || event.metaKey || event.altKey || event.shiftKey) return;
      its(event);
      if (!latest.current.open) latest.current.list();
    });
    return () => ends.abort();
  }, [offered]);

  return (
    <button
      ref={narrow}
      type="button"
      className="journey-visit-list"
      aria-label={LIST_LABEL[way]}
      aria-haspopup="menu"
      aria-expanded={open}
      title={LIST_LABEL[way]}
      disabled={!offered}
      onClick={list}
    >
      <ChevronDown className="size-3" aria-hidden />
    </button>
  );
}
