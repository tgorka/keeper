/**
 * Where a person is in an agent's drawing, over a redraw of it (D-125): the drawing is made anew, and the
 * field they type in with it. The same field has the focus, the caret and the selection again; where it is
 * gone, the panel's bar has the focus, and not the page, whose keys mean something else.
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
