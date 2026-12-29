/**
 * A press that was meant for what stood there before: something came, went or grew under the pointer, and the click falls on another
 * thing. What cannot be taken back (sending a draft, ending a recording) hears no such press.
 */

/**
 * For so long after something came, went or grew nothing is done with it: another stands under the pointer now, and a press meant for
 * the one before falls on it.
 */
export const RIPE_MS = 500;

/** When what can press a button and is held now went down, by its key or pointer. */
const presses = new Map<string, number>();

/**
 * Know when a press began, wherever on the page: its click comes only when the button or the key is let
 * go, and the rows may have moved since. Only what presses a button counts: Enter, Space and a pointer.
 * A release is not always heard of, so each has more than one end.
 */
function follow(): () => void {
  const over = new Set<ReturnType<typeof setTimeout>>();
  const down = (name: string) => presses.set(name, Date.now());
  const up = (name: string) => {
    const atMs = presses.get(name);
    if (atMs === undefined) return;
    // Its click may come a moment after, by touch above all.
    const timer = setTimeout(() => {
      over.delete(timer);
      if (presses.get(name) === atMs) presses.delete(name);
    }, RIPE_MS);
    over.add(timer);
  };
  const forget = (what: "key" | "pointer") => {
    for (const name of [...presses.keys()]) if (name.startsWith(what)) presses.delete(name);
  };
  const forgetAll = () => presses.clear();
  const pointerOf = (event: Event) => `pointer ${(event as PointerEvent).pointerId}`;
  const keyOf = (event: Event): string | null => {
    const { key, code } = event as KeyboardEvent;
    // Let go while Option is down on a Mac it writes another space than the one it was pressed with.
    if (code === "Space" || key === " ") return "key Space";
    return key === "Enter" ? "key Enter" : null;
  };
  const heard: [EventTarget, string, (event: Event) => void][] = [
    [document, "pointerdown", (event) => down(pointerOf(event))],
    [document, "pointerup", (event) => up(pointerOf(event))],
    [document, "pointercancel", (event) => up(pointerOf(event))],
    [
      document,
      "pointermove",
      // It was let go outside the window.
      (event) => {
        if ((event as PointerEvent).buttons === 0) presses.delete(pointerOf(event));
      },
    ],
    // What is dragged, or asked a menu of the system, is let go there.
    [document, "dragstart", () => forget("pointer")],
    [document, "contextmenu", forgetAll],
    [
      document,
      "keydown",
      (event) => {
        const name = keyOf(event);
        if (name === null) return;
        if (!(event as KeyboardEvent).repeat) down(name);
        // Held since before anybody looked.
        else if (!presses.has(name)) presses.set(name, 0);
      },
    ],
    [
      document,
      "keyup",
      (event) => {
        const name = keyOf(event);
        if (name !== null) up(name);
        // A Mac says nothing of a key that was let go while ⌘ was held.
        else if ((event as KeyboardEvent).key === "Meta") forget("key");
      },
    ],
    [
      document,
      "visibilitychange",
      () => {
        if (document.visibilityState === "hidden") forgetAll();
      },
    ],
    // The window's own: what loses the focus inside it is heard here as well, and a key goes on being held then.
    [window, "blur", ({ target }) => !(target instanceof Element) && forgetAll()],
  ];
  for (const [target, name, hear] of heard) target.addEventListener(name, hear, true);
  return () => {
    for (const [target, name, hear] of heard) target.removeEventListener(name, hear, true);
    for (const timer of over) clearTimeout(timer);
    forgetAll();
  };
}

let followers = 0;
let stop: (() => void) | null = null;

/** Hear of presses until the answer is called: the first to look begins, the last ends it. */
export function followPresses(): () => void {
  followers += 1;
  stop ??= follow();
  let followed = true;
  return () => {
    if (!followed) return;
    followed = false;
    followers -= 1;
    if (followers > 0) return;
    stop?.();
    stop = null;
  };
}

/** Whether something is held since before `atMs`: a key that repeats, or a pointer that is let go only now. */
export const heldSince = (atMs: number): boolean =>
  [...presses.values()].some((beganMs) => beganMs <= atMs);

/** What of a click says how and when it was made: the browser's own or React's. */
export type Click = Pick<MouseEvent, "detail" | "timeStamp">;

/** How long ago the hand made `click`. On a busy page that is long before anybody hears it. One that does not say when is of now. */
const agoMs = ({ timeStamp }: Click): number =>
  timeStamp > 0 ? Math.max(0, performance.now() - timeStamp) : 0;

/**
 * Whether a press now was meant for what stood there before rows moved at `atMs`: it comes right after,
 * or something is held since before. A click without any press, a screen reader's, counts after that
 * moment as any other. Each is asked when it was made: a busy page hears it later.
 *
 * With the click of a pointer nothing else is asked: a palm that lies on the screen, or a release nobody heard of, keeps no one from
 * answering.
 */
export const meantForAnother = (atMs: number, click?: Click): boolean => {
  const madeMs = Date.now() - (click === undefined ? 0 : agoMs(click));
  return madeMs - atMs < RIPE_MS || ((click?.detail ?? 0) === 0 && heldSince(atMs));
};
