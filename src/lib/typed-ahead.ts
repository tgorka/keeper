/**
 * Letters that come before the field they were typed for. They are no shortcuts of the map's, though the focus is nowhere: `p` would pin
 * the folder somebody stands on, and the field would begin with the second letter.
 *
 * It happens in two ways. A press can lead to a field that is still on its way, a folder that is read first or a part that is loaded:
 * whoever takes such a press says so ({@link awaitField}). And on a busy page a key can overtake the press made before it: a webview
 * hands keys and presses on in two lines, and a press waits in its own until the page has answered the last move of the pointer. That
 * key mostly comes late by the page's clock, and not always: nothing tells for sure. So the map asks before it acts on a letter
 * ({@link onceSure}), and each waits a moment for the press it may have overtaken, a late one a longer moment.
 *
 * The field gets them, in their order, once it has the focus. Where none comes, a letter of the map's does what it does, and what was
 * typed for a field that never came is forgotten, for whoever could not open it says so.
 *
 * Nobody else's key passes through here: this hears the window only while something waits, and touches a key only while a field was
 * promised.
 */
import { flushSync } from "react-dom";
import { underDialog } from "@/lib/chord";

/** A key heard this long after it was pressed comes from a page that is behind, and there a press may be behind it for long. */
export const LATE_MS = 50;
const BEHIND_MOST_MS = 10_000;
/** So long the page is free ({@link giveBackAfter}) before a late letter is the map's: by then the webview has handed that press on. */
export const OVERTAKEN_MS = 250;
/**
 * And so long before one that came in time is. It may have overtaken its press all the same: letters of 10, 29 and 38 ms did. The press
 * is there after a free step or two, and nobody feels those in a shortcut.
 */
export const IN_TIME_MS = 50;
/** And so long for what that press opens. */
export const OPENS_MS = 400;
/** But from the first letter on no longer than this by the clock, however busy the page is: a press was seen to come after 5.3 s. */
export const LONGEST_MS = 8_000;
/** The wait goes in steps of this length, */
export const STEP_MS = 25;
/** and in one that took longer than this the page was not free. */
export const BUSY_MS = 100;
/** Nobody waits longer for a field, whatever became of it. */
const FIELD_MS = 15_000;

const OWN_LETTERS =
  "textarea, select, [contenteditable]:not([contenteditable='false']), [role='textbox'], [role='combobox'], input:not([type='button'], [type='checkbox'], [type='color'], [type='file'], [type='radio'], [type='range'], [type='reset'], [type='submit'])";
const isField = (target: EventTarget | null | undefined): target is HTMLElement =>
  target instanceof HTMLElement && target.closest(OWN_LETTERS) !== null;

const isButton = (target: EventTarget | null | undefined): boolean =>
  target instanceof HTMLElement && target.closest("button, summary, [role='button']") !== null;

interface Kept {
  key: string;
  code: string;
  /** What the letter does on the map; `null` for one that was typed for a field, or that is no letter of the map's. */
  does: (() => void) | null;
  /** Its own event, where that was let go on to the page: whoever took it there has it. */
  event?: KeyboardEvent;
}

/** Somebody else on the page did something with it. */
const isTaken = ({ does, event }: Kept): boolean =>
  does === null && event?.defaultPrevented === true;

interface Waiting {
  keys: Kept[];
  /** A field was promised: else a letter of the map's waits, which may be meant for one after all. */
  promised: boolean;
  /** One of them came late. */
  late: boolean;
  /** The press that the first letter overtook has come. */
  pressed: boolean;
  /** It has the focus: it is written in as soon as the press has set its cursor. */
  field: HTMLElement | null;
  timer: ReturnType<typeof setTimeout> | undefined;
}
let waiting: Waiting | null = null;
/** When the first letter of those came, by the clock on the wall: the page's own may stand while the machine sleeps. */
let since = 0;

const HEARS = [
  ["keydown", (event: Event) => onKey(event as KeyboardEvent)],
  ["pointerdown", (event: Event) => onPress(event)],
  ["focusin", (event: Event) => onFocus(event)],
] as const;

function begin(): Waiting {
  if (waiting === null) {
    for (const [name, hear] of HEARS) window.addEventListener(name, hear, true);
    since = Date.now();
    waiting = {
      keys: [],
      promised: false,
      late: false,
      pressed: false,
      field: null,
      timer: undefined,
    };
  }
  return waiting;
}

function end(): Kept[] {
  if (waiting === null) return [];
  for (const [name, hear] of HEARS) window.removeEventListener(name, hear, true);
  clearTimeout(waiting.timer);
  const { keys } = waiting;
  waiting = null;
  return keys;
}

function until(ms: number, then: () => void): void {
  if (waiting === null) return;
  clearTimeout(waiting.timer);
  waiting.timer = setTimeout(then, ms);
}

/** Each letter does what it does on the map, and sees what the one before it did. */
function giveBack(keys: readonly Kept[] = end()): void {
  // What came meanwhile and asks something has the keys now.
  if (underDialog()) return;
  // Nobody expects its work any more who comes back to keeper, opens the lid or has set the clock.
  const ago = Date.now() - since;
  if (document.hidden || ago < 0 || ago > LONGEST_MS * 2) return;
  for (const { does } of keys) if (does !== null) flushSync(does);
}

/**
 * The keys that wait are the map's once the page was free for `ms`. By the clock alone they would be so as soon as one long task is over,
 * and the press comes only behind it: the webview hands it on when the page has answered the pointer's last move, and that takes its turns.
 * So the wait goes in steps, and one that the page is late for counts for nothing.
 */
function giveBackAfter(ms: number): void {
  const asked = performance.now();
  until(STEP_MS, () => {
    const left = performance.now() - asked > BUSY_MS ? ms : ms - STEP_MS;
    if (left <= 0 || Date.now() - since > LONGEST_MS) giveBack();
    else giveBackAfter(left);
  });
}

const isCharacter = (key: string): boolean => [...key].length === 1;

/** Writes `text` into `field` as if it was typed there, over what is chosen in it. */
function write(field: HTMLElement, text: string): void {
  const plain = field instanceof HTMLInputElement || field instanceof HTMLTextAreaElement;
  // A field for an address, a number or a date tells nothing of its cursor, and takes no text at one.
  if (!plain || field.selectionStart === null) {
    document.execCommand?.("insertText", false, text);
    return;
  }
  field.setRangeText(text, field.selectionStart, field.selectionEnd ?? field.selectionStart, "end");
  field.dispatchEvent(
    new InputEvent("input", { bubbles: true, inputType: "insertText", data: text }),
  );
}

/** The field has its cursor where the press set it, or whoever gave it the focus has chosen what is in it. */
function fill(): void {
  const field = waiting?.field ?? null;
  if (field === null || document.activeElement !== field) {
    giveBack();
    return;
  }
  let text = "";
  const written = () => {
    if (text !== "") write(field, text);
    text = "";
  };
  for (const { key, code } of end().filter((one) => !isTaken(one))) {
    if (key === "Backspace") text = [...text].slice(0, -1).join("");
    else if (isCharacter(key)) text += key;
    else {
      written();
      // Let go too: whoever knows the keys that are down would wait for that.
      for (const name of ["keydown", "keyup"])
        field.dispatchEvent(
          new KeyboardEvent(name, { key, code, bubbles: true, cancelable: true }),
        );
    }
  }
  written();
}

/** A character, also one that is written with AltGr or, on a Mac, with Option; what the app's chords are written with is none. */
const writes = (event: KeyboardEvent): boolean =>
  isCharacter(event.key) &&
  !event.ctrlKey &&
  !event.metaKey &&
  (!event.altKey || event.getModifierState("AltGraph") || event.key > "\x7f");

/** Half of a letter: what is held for it, or goes before it. */
const isHalf = ({ key }: KeyboardEvent): boolean => /^(Alt|Control|Meta|Shift|Dead)/.test(key);

/** One more letter, for a press that is on its way still or for what that opens. */
const joins = (event: KeyboardEvent): boolean =>
  waiting !== null && !waiting.promised && !event.repeat && writes(event);

function keep(event: KeyboardEvent, does: Kept["does"]): void {
  const { key, code } = event;
  const mine = begin();
  mine.late ||= isLate(event);
  mine.keys.push({ key, code, does, event });
  if (!mine.pressed) giveBackAfter(mine.late ? OVERTAKEN_MS : IN_TIME_MS);
}

/** Heard only while something waits. */
function onKey(event: KeyboardEvent): void {
  if (waiting === null) return;
  // The field has the focus already: what was typed before this key stands in it first.
  if (waiting.field !== null) {
    fill();
    return;
  }
  if (!waiting.promised) {
    // The map took it first ({@link onceSure}), or it is kept here, and goes on to whoever wants it; any other comes after what waits.
    if (waiting.keys.some((one) => one.event === event)) return;
    const on = event.composedPath()[0] as EventTarget | undefined;
    if (event.isComposing || event.key === "Process" || isHalf(event)) {
      if (!event.repeat && !waiting.pressed && !isField(on) && !underDialog()) {
        giveBackAfter(waiting.late ? OVERTAKEN_MS : IN_TIME_MS);
      }
      return;
    }
    // Space on a button presses that.
    const own = isField(on) || (event.key === " " && isButton(on)) || underDialog();
    if (!own && joins(event)) keep(event, null);
    else giveBack();
    return;
  }
  if (event.defaultPrevented || underDialog()) return;
  // An input method composes in a field alone, and its keys are its own.
  if (event.isComposing || event.key === "Process" || event.key === "Dead") return;
  // Also one in the page of an HTML file, which is a tree of its own.
  if (isField(event.composedPath()[0] as EventTarget | undefined)) return;
  const { key } = event;
  const letter = writes(event);
  const chord = event.ctrlKey || event.metaKey || event.altKey;
  // It takes the press back, or is a press of its own: whose it is, is somebody else's to say.
  if (key === "Escape" || (chord && !letter)) {
    if (!isHalf(event)) end();
    return;
  }
  // Enter held down is still the press that asked for the field.
  if (letter || key === "Backspace" || (key === "Enter" && !event.repeat))
    waiting.keys.push({ key, code: event.code, does: null });
  // No key of the map's either: neither the arrows nor Home.
  else if (!/^(Arrow|Home$|End$|Page|Delete$|Enter$)/.test(key)) return;
  event.preventDefault();
  event.stopImmediatePropagation();
}

const isLate = ({ timeStamp }: Event): boolean => {
  const behind = performance.now() - timeStamp;
  // A time of another clock's says nothing.
  return behind >= LATE_MS && behind < BEHIND_MOST_MS;
};

function onPress(event: Event): void {
  if (waiting === null) return;
  if (waiting.field !== null) fill();
  // Somebody went on to something else.
  else if (waiting.promised) end();
  else {
    // A letter that was made before it comes first; one that was made after it, and overtook it, is for what it opens.
    const { keys } = waiting;
    const behind = keys.findIndex((one) => (one.event?.timeStamp ?? 0) > event.timeStamp);
    const before = keys.splice(0, behind < 0 ? keys.length : behind);
    if (behind < 0) end();
    else {
      waiting.pressed = true;
      giveBackAfter(OPENS_MS);
    }
    giveBack(before);
  }
}

function onFocus({ target }: Event): void {
  if (waiting === null || !isField(target) || underDialog()) return;
  // A field that came by itself is nothing the letter was typed for.
  if (!waiting.promised && !waiting.pressed) return;
  waiting.field = target;
  // A press sets the cursor right after it gave the focus.
  until(0, fill);
}

/**
 * The map's `event` is about to do `does`. A letter waits first for a press that it may have overtaken, and is the field's if one opens
 * by that. Any other key does so at once: an arrow, a chord, one that is held down. What waits already comes first. `does` reads the map
 * as it is when it runs, for that may be later.
 */
export function onceSure(event: KeyboardEvent, does: () => void): void {
  const kept = waiting?.keys.find((one) => one.event === event);
  if (kept !== undefined) {
    kept.does = does;
    return;
  }
  // One that repeats is no word.
  const letter = writes(event) && !event.repeat;
  if (letter && !waiting?.promised) {
    keep(event, does);
    return;
  }
  // No key of the map's but its chords while a field is promised.
  if (waiting?.promised && (writes(event) || !(event.ctrlKey || event.metaKey || event.altKey))) {
    if (letter) waiting.keys.push({ key: event.key, code: event.code, does: null });
    return;
  }
  if (waiting !== null && !waiting.promised) giveBack();
  does();
}

/**
 * A press led to a field that is not there yet. From now on no key is the map's, and what is typed is kept for the field that has the
 * focus next. Escape, a chord and any other press end it, and so does what is answered here, for a field that never comes. While a
 * dialog stands every key is the dialog's.
 */
export function awaitField(): () => void {
  const mine = begin();
  mine.promised = true;
  // It is the next one that is promised, and not the one that has the focus now.
  mine.field = null;
  mine.keys = mine.keys
    .filter((one) => !isTaken(one))
    .map(({ key, code }) => ({ key, code, does: null }));
  until(FIELD_MS, end);
  return () => {
    if (waiting === mine) end();
  };
}

/** What was typed for something that takes letters and is no field, the list of places, key by key. It begins to hear them itself. */
export const typedAhead = (): string[] => end().flatMap((one) => (isTaken(one) ? [] : one.key));
