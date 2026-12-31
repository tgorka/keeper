/**
 * Where a person is in an agent's drawing, over a redraw of it (D-125): the drawing is made anew, and the
 * field they type in with it. The same field has the focus, the caret and the selection again; where it is
 * gone, the panel's bar has the focus, and not the page, whose keys mean something else. The drawing's scroll
 * stands too, for WebKit zeroes it when the old drawing leaves its box before the new one enters.
 *
 * No agent puts the focus anywhere by this. It is given back only where a field had it as the drawing went,
 * only to a field with the same mark, and never where the person has gone elsewhere. What a mark holds says
 * what the next letter would be written to: another binding under the old id is another field.
 */
import { standAtBar } from "./saved/open-bars";

const MARK = "data-a2ui-field";

/** What the catalogue knows of a component as it draws it. */
interface FieldContext {
  readonly componentModel: {
    readonly id: string;
    readonly type: string;
    readonly properties: Readonly<Record<string, unknown>>;
  };
  readonly dataContext: { readonly path: string };
}

/** What tells one field of a drawing from the others; `option` for one of several in a field. */
export function fieldMark({ componentModel, dataContext }: FieldContext, option?: string) {
  const { id, type, properties } = componentModel;
  const { value } = properties;
  const bound = typeof value === "object" && value !== null && "@path" in value && value["@path"];
  // A list draws one component for each of its items: the item's own path is part of it.
  return { [MARK]: JSON.stringify([type, id, dataContext.path, bound, option]) };
}

const isLost = () => document.activeElement === null || document.activeElement === document.body;

/** How long a drawing that is on its way is waited for. */
const COMES_MS = 2_000;

/**
 * Where the focus is in `place`, to be given back after what is drawn there changed; `null` where it is not
 * in there. The answer gives it back, at once or as soon as something is drawn.
 */
export function heldFocus(place: HTMLElement | null, surfaceId: string): (() => void) | null {
  const had = document.activeElement;
  if (place === null || !(had instanceof HTMLElement) || !place.contains(had)) return null;
  const mark = had.getAttribute(MARK);
  const typed =
    had instanceof HTMLInputElement && had.type === "text"
      ? {
          start: had.selectionStart ?? 0,
          end: had.selectionEnd ?? 0,
          direction: had.selectionDirection ?? "none",
          scrolled: had.scrollLeft,
        }
      : null;

  const again = () => {
    const field =
      mark === null
        ? undefined
        : [...place.querySelectorAll<HTMLElement>(`[${MARK}]`)].find(
            (one) => one.getAttribute(MARK) === mark,
          );
    field?.focus({ preventScroll: true });
    if (field === undefined || document.activeElement !== field) {
      if (standAtBar(surfaceId)) return;
      const drawing = place.closest<HTMLElement>("[data-a2ui-drawing]");
      if (drawing === null) return;
      drawing.tabIndex = -1;
      drawing.focus({ preventScroll: true });
      return;
    }
    if (typed === null || !(field instanceof HTMLInputElement)) return;
    field.setSelectionRange(typed.start, typed.end, typed.direction);
    field.scrollLeft = typed.scrolled;
  };

  return () => {
    if (!isLost()) return;
    if (place.firstElementChild !== null) {
      again();
      return;
    }
    const watch = new MutationObserver(() => {
      if (place.firstElementChild === null) return;
      over();
      if (isLost()) again();
    });
    const timer = setTimeout(() => watch.disconnect(), COMES_MS);
    const over = () => {
      clearTimeout(timer);
      watch.disconnect();
    };
    watch.observe(place, { childList: true, subtree: true });
  };
}

export interface HeldScroll {
  /** Capture `[data-a2ui-drawing]`'s scroll before a redraw; call the answer once the redraw is committed. */
  readonly hold: (place: HTMLElement | null) => (() => void) | null;
  /** Drop any waiting restore and its listeners. */
  readonly stop: () => void;
}

const SCROLL_KEYS = new Set([
  "ArrowUp",
  "ArrowDown",
  "ArrowLeft",
  "ArrowRight",
  "PageUp",
  "PageDown",
  "Home",
  "End",
  " ",
]);

const isControlTarget = (target: EventTarget | null, key: string) =>
  target instanceof HTMLElement &&
  (target.isContentEditable ||
    target.matches("input, textarea, select") ||
    (key === " " && target.closest("button, [role='button']") !== null));

/**
 * Holds `[data-a2ui-drawing]`'s scroll across a redraw (D-125): `@a2ui/react` empties `place` for one commit
 * whenever a new surface model replaces the last, and WebKit zeroes the box's scroll at once. Carries a
 * waiting offset across back-to-back redraws and stops as soon as the person scrolls or leaves.
 */
export function keepScroll(): HeldScroll {
  let waiting: {
    readonly drawing: HTMLElement;
    readonly top: number;
    readonly left: number;
    readonly drop: () => void;
  } | null = null;

  const stop = () => {
    waiting?.drop();
    waiting = null;
  };

  const hold = (place: HTMLElement | null): (() => void) | null => {
    const drawing = place?.closest<HTMLElement>("[data-a2ui-drawing]") ?? null;
    if (place === null || drawing === null) {
      stop();
      return null;
    }
    const carried = waiting !== null && waiting.drawing === drawing ? waiting : null;
    const top = carried ? carried.top : Math.max(0, drawing.scrollTop);
    const left = carried ? carried.left : Math.max(0, drawing.scrollLeft);
    stop();
    if (top === 0 && left === 0) return null;

    return () => {
      if (!drawing.isConnected) return;
      const apply = () => {
        drawing.scrollTop = top;
        drawing.scrollLeft = left;
        return Math.abs(drawing.scrollTop - top) <= 1 && Math.abs(drawing.scrollLeft - left) <= 1;
      };

      if (place.firstElementChild !== null && apply()) return;

      let frame: number | null = null;
      const onKey = (event: KeyboardEvent) => {
        if (SCROLL_KEYS.has(event.key) && !isControlTarget(event.target, event.key)) stop();
      };
      const drop = () => {
        clearTimeout(timer);
        if (frame !== null) cancelAnimationFrame(frame);
        watch.disconnect();
        drawing.removeEventListener("wheel", stop);
        drawing.removeEventListener("pointerdown", stop);
        drawing.removeEventListener("touchstart", stop);
        drawing.removeEventListener("keydown", onKey);
      };
      const settleAfterPaint = () => {
        if (frame !== null) return;
        frame = requestAnimationFrame(() => {
          frame = null;
          if (waiting?.drop === drop && drawing.isConnected) apply();
          stop();
        });
      };
      const watch = new MutationObserver(() => {
        if (place.firstElementChild === null) return;
        if (apply()) {
          stop();
          return;
        }
        settleAfterPaint();
      });
      const timer = setTimeout(stop, COMES_MS);
      waiting = { drawing, top, left, drop };
      drawing.addEventListener("wheel", stop, { passive: true });
      drawing.addEventListener("pointerdown", stop, { passive: true });
      drawing.addEventListener("touchstart", stop, { passive: true });
      drawing.addEventListener("keydown", onKey, { passive: true });
      watch.observe(place, { childList: true, subtree: true });
      if (place.firstElementChild !== null) settleAfterPaint();
    };
  };

  return { hold, stop };
}

export interface Composing {
  /** An input method has a word open in one of the fields. */
  readonly now: () => boolean;
  readonly stop: () => void;
}

/**
 * Hears whether an input method composes in `place`, and calls `ended` once it is over. A field that is taken
 * away under it loses the word, so nothing is redrawn until then.
 */
export function watchComposing(place: HTMLElement | null, ended: () => void): Composing {
  let open = false;
  let timer: ReturnType<typeof setTimeout> | null = null;
  const began = () => {
    open = true;
  };
  const over = () => {
    if (!open) return;
    open = false;
    if (timer !== null) clearTimeout(timer);
    // WebKit writes the word into the field only after it said that the composing ended.
    timer = setTimeout(() => {
      timer = null;
      if (!open) ended();
    });
  };
  const parts = [
    ["compositionstart", began],
    ["compositionend", over],
    // Whoever leaves the field has ended it, though no event said so.
    ["focusout", over],
  ] as const;
  for (const [event, hear] of parts) place?.addEventListener(event, hear);
  return {
    now: () => open || timer !== null,
    stop: () => {
      if (timer !== null) clearTimeout(timer);
      for (const [event, hear] of parts) place?.removeEventListener(event, hear);
    },
  };
}
