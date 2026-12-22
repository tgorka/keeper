/**
 * The keys and mouse buttons of places (epic-journey-places, EXPERIENCE.md › Keyboard), pure: what a
 * press means on the map, or `null` when it is not the map's.
 *
 * Whoever acts on an answer must prevent the event's default *and* stop it: a browser goes back on
 * `Alt ←` and on the mouse's own button by itself, and where keeper's chords are Alt (Linux,
 * `@/lib/chord`) `Alt 1` to `Alt 5` are its views, heard on the window.
 */
import { isTyping } from "../layout";
import { PIN_SLOTS } from "./contract";

/** A step through the visits. */
export type StepKey = { type: "back" } | { type: "forward" };

export type PlaceKey =
  | StepKey
  /** All drives. */
  | { type: "home" }
  /** Pin or unpin what stands in the river. */
  | { type: "pin" }
  /** Go to the flag in this slot, counted from 0 as `PlacesDoc.pins` is. */
  | { type: "flag"; slot: number };

/** The browser's own event (React's `nativeEvent`): only it says whether text is being composed. */
export type KeyPress = Pick<
  KeyboardEvent,
  | "key"
  | "code"
  | "altKey"
  | "ctrlKey"
  | "metaKey"
  | "shiftKey"
  | "repeat"
  | "isComposing"
  | "defaultPrevented"
  | "target"
  | "getModifierState"
>;

const LIST =
  '.journey-vlist, ul, ol, menu, [role="list"], [role="listbox"], [role="menu"], [role="grid"], [role="tree"], [role="tablist"], [role="radiogroup"]';
/** Lists in the markup alone, with no row to go to: the stones, the breadcrumb and the flags. */
const LAID_OUT =
  '.journey-stones, .journey-breadcrumb ol, [aria-label="Pinned places"], [aria-label="Pinned places"] *';

/** Whether focus is on something of a list, whose first row `Home` is then. */
function inList(target: EventTarget | null): boolean {
  const list = target instanceof Element ? target.closest(LIST) : null;
  return list !== null && !list.matches(LAID_OUT);
}

/**
 * The slot `Alt` and a digit name. By the key's place before what it types: Option writes a character
 * with a digit on a Mac, and a French row writes digits only with Shift.
 */
function slotOf(event: KeyPress): number | null {
  // AltGr types a character too, and is not Alt.
  if (event.getModifierState("AltGraph")) return null;
  const slot = Number(/^Digit(\d)$/.exec(event.code)?.[1] ?? event.key) - 1;
  return slot >= 0 && slot < PIN_SLOTS ? slot : null;
}

export function placeKey(event: KeyPress): PlaceKey | null {
  if (event.defaultPrevented || event.isComposing || isTyping(event.target)) return null;
  if (event.ctrlKey || event.metaKey || event.shiftKey) return null;
  if (event.altKey) {
    if (event.key === "ArrowLeft") return { type: "back" };
    if (event.key === "ArrowRight") return { type: "forward" };
    const slot = slotOf(event);
    return slot === null ? null : { type: "flag", slot };
  }
  switch (event.key) {
    case "[":
      return { type: "back" };
    case "]":
      return { type: "forward" };
    case "Home":
      return inList(event.target) ? null : { type: "home" };
    // Caps Lock writes a capital.
    case "p":
    case "P":
      // Held, it would take down the flag it put up.
      return event.repeat ? null : { type: "pin" };
    default:
      return null;
  }
}

/**
 * The mouse's own back and forward buttons, asked on `mouseup`: on Linux keeper's window has these
 * presses from wry, which sends `mousedown` and `mouseup` alone and walks the page's own history
 * unless `mouseup` is prevented.
 */
export function pointerStep(
  event: Pick<
    MouseEvent,
    "button" | "altKey" | "ctrlKey" | "metaKey" | "shiftKey" | "defaultPrevented"
  >,
): StepKey | null {
  if (event.defaultPrevented) return null;
  if (event.altKey || event.ctrlKey || event.metaKey || event.shiftKey) return null;
  if (event.button === 3) return { type: "back" };
  return event.button === 4 ? { type: "forward" } : null;
}
