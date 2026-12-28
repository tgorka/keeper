/**
 * Letters that come before the field they were typed for. They are no shortcuts of the map's, though the focus is nowhere: `p` would pin
 * the folder somebody stands on, and the field would begin with the second letter.
 *
 * It happens in two ways. A press can lead to a field that is still on its way, a folder that is read first or a part that is loaded:
 * whoever takes such a press says so ({@link awaitField}). And on a busy page a key can overtake the press made before it: a webview
 * hands keys and presses on in two lines, and a press waits in its own until the page has answered the last move of the pointer. That
 * key comes late by the page's clock, and nothing else tells. So the map asks before it acts on a letter ({@link onceSure}), and a late
 * one waits a moment for the press it may have overtaken.
 *
 * The field gets them, in their order, once it has the focus. Where none comes, a letter of the map's does what it does, and what was
 * typed for a field that never came is forgotten, for whoever could not open it says so.
 *
 * Nobody else's key passes through here: this hears the window only while something waits, and touches a key only while a field was
 * promised.
 */
import { flushSync } from "react-dom";
import { underDialog } from "@/lib/chord";

/** A key heard this long after it was pressed may have overtaken a press. */
export const LATE_MS = 100;
const BEHIND_MOST_MS = 10_000;
/** So long a late letter waits for that press: by then the webview has handed it on. */
export const OVERTAKEN_MS = 80;
/** And so long for what that press opens. */
export const OPENS_MS = 400;
/** Nobody waits longer for a field, whatever became of it. */
const FIELD_MS = 15_000;

const OWN_LETTERS =
  "textarea, select, [contenteditable]:not([contenteditable='false']), [role='textbox'], [role='combobox'], input:not([type='button'], [type='checkbox'], [type='color'], [type='file'], [type='radio'], [type='range'], [type='reset'], [type='submit'])";
const isField = (target: EventTarget | null | undefined): target is HTMLElement =>
  target instanceof HTMLElement && target.closest(OWN_LETTERS) !== null;

interface Kept {
  key: string;
  code: string;
  /** What the letter does on the map; `null` for one that was typed for a field. */
  does: (() => void) | null;
}

interface Waiting {
  keys: Kept[];
  /** A field was promised: else a letter of the map's waits, which may be meant for one after all. */
  promised: boolean;
  /** The press that the first letter overtook has come. */
  pressed: boolean;
  /** When the hand made the first letter, and the last event that was kept. */
  madeAt: number;
  last: Event | null;
  /** It has the focus: it is written in as soon as the press has set its cursor. */
  field: HTMLElement | null;
  timer: ReturnType<typeof setTimeout> | undefined;
}
let waiting: Waiting | null = null;

const HEARS = [
  ["keydown", (event: Event) => onKey(event as KeyboardEvent)],
  ["pointerdown", (event: Event) => onPress(event)],
  ["focusin", (event: Event) => onFocus(event)],
] as const;

function begin(): Waiting {
  if (waiting === null) {
    for (const [name, hear] of HEARS) window.addEventListener(name, hear, true);
    waiting = {
      keys: [],
      promised: false,
      pressed: false,
      madeAt: 0,
      last: null,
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
function giveBack(): void {
  const keys = end();
  // What came meanwhile and asks something has the keys now.
  if (underDialog()) return;
  for (const { does } of keys) if (does !== null) flushSync(does);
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
  for (const { key, code } of end()) {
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

/** Heard only while something waits. */
function onKey(event: KeyboardEvent): void {
  if (waiting === null) return;
  // The field has the focus already: what was typed before this key stands in it first.
  if (waiting.field !== null) {
    fill();
    return;
  }
  if (!waiting.promised) {
    // One that was made after a press is for what that opens; any other key comes after the letter that waits.
    const joins = waiting.pressed && !event.repeat && writes(event);
    if (!joins && event !== waiting.last) giveBack();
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
    if (!/^(Alt|Control|Meta|Shift)/.test(key)) end();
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
  return behind > LATE_MS && behind < BEHIND_MOST_MS;
};

function onPress(event: Event): void {
  if (waiting === null) return;
  if (waiting.field !== null) fill();
  // Somebody went on to something else.
  else if (waiting.promised) end();
  // Made before the letter that waits, it is what the letter was for; made after it, the letter comes first.
  else if (event.timeStamp > waiting.madeAt) giveBack();
  else {
    waiting.pressed = true;
    until(OPENS_MS, giveBack);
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
 * The map's `event` is about to do `does`. It does so at once; only a letter that may have overtaken a press waits for that, and is the
 * field's if one opens by it. What waits already comes first. `does` reads the map as it is when it runs, for that may be later.
 */
export function onceSure(event: KeyboardEvent, does: () => void): void {
  const { key, code, timeStamp } = event;
  // One that repeats is no word.
  const letter = writes(event) && !event.repeat;
  if (waiting !== null && !waiting.promised && !(waiting.pressed && letter)) giveBack();
  if (waiting?.promised || (waiting === null && !(letter && isLate(event)))) {
    does();
    return;
  }
  const first = waiting === null;
  const mine = begin();
  mine.keys.push({ key, code, does });
  mine.last = event;
  if (!first) return;
  mine.madeAt = timeStamp;
  until(OVERTAKEN_MS, giveBack);
}

/**
 * A press led to a field that is not there yet. From now on no key is the map's, and what is typed is kept for the field that has the
 * focus next. Escape, a chord and any other press end it, and so does what is answered here, for a field that never comes. While a
 * dialog stands every key is the dialog's.
 */
export function awaitField(): () => void {
  const mine = begin();
  mine.promised = true;
  for (const one of mine.keys) one.does = null;
  until(FIELD_MS, end);
  return () => {
    if (waiting === mine) end();
  };
}

/** What was typed for something that takes letters and is no field, the list of places, key by key. It begins to hear them itself. */
export const typedAhead = (): string[] => end().map(({ key }) => key);
