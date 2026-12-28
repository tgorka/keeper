/**
 * What keeper has over a rectangle of its page. The companion view is a native one and lies over
 * everything the page draws (AA/AD-5), so a menu, a dialog, a search, a tooltip or a toast that would
 * stand there is found here, whoever opened it, and the view gives way.
 *
 * It asks the page and not the stores: what Radix, cmdk or sonner puts on it counts from its first frame
 * to the last one of its way out, and one that a later story adds counts without a line here.
 */

/** Never on screen, whatever its box says. */
const NOTHING = "script,style,link,template,noscript,[data-radix-focus-guard]";
/** What floats though it is drawn inside the app's own root. */
const FLOATS = [
  "[data-radix-popper-content-wrapper]",
  "[role=dialog]",
  "[role=alertdialog]",
  "[role=menu]",
  "[role=tooltip]",
  "[data-over-view]",
].join(",");

/** The map lies hidden under the whole window with all that stood open on it, and has its boxes still. */
const UNSEEN = "[data-covered]";

/** Said to a screen reader alone: a box of one pixel. */
const SEEN_PX = 2;

function boxesOf(element: Element, depth = 0): DOMRect[] {
  if (element.matches(NOTHING)) return [];
  const box = element.getBoundingClientRect();
  if (box.width >= SEEN_PX && box.height >= SEEN_PX) return [box];
  // A wrapper of no size of its own may hold what is fixed to the window.
  return depth === 3 ? [] : [...element.children].flatMap((child) => boxesOf(child, depth + 1));
}

/**
 * The boxes of all that floats over `root`'s page now: what stands beside it in the body, and `FLOATS`.
 * What is inside `slot` itself covers nothing.
 */
export function floating(root: Element | null, slot: Element): DOMRect[] {
  const beside = [...document.body.children].filter(
    (child) => child !== root && !child.contains(root) && !child.matches(NOTHING),
  );
  const inside =
    root === null
      ? []
      : [...root.querySelectorAll(FLOATS)].filter((one) => one.closest(UNSEEN) === null);
  return [...beside, ...inside]
    .filter((one) => !slot.contains(one) && !one.contains(slot))
    .flatMap((one) => boxesOf(one));
}

/** The boxes of keeper's toasts: they come by themselves, and most are given room of their own. */
export const toasts = (): DOMRect[] =>
  [...document.querySelectorAll("[data-sonner-toast]")].flatMap((one) => boxesOf(one));

/** Whether one of `boxes` stands on `area`. */
export const covered = (boxes: readonly DOMRect[], area: DOMRect): boolean =>
  boxes.some(
    (box) =>
      box.left < area.right &&
      box.right > area.left &&
      box.top < area.bottom &&
      box.bottom > area.top,
  );
