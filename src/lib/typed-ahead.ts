/**
 * Letters that come before the field they were typed for. They are no shortcuts of the map's, though the focus is nowhere: `p` would pin
 * the folder somebody stands on, and the field would begin with the second letter.
 *
 * It happens in two ways. A press can lead to a field that is still on its way, a folder that is read first or a part that is loaded:
 * whoever takes such a press says so ({@link awaitField}). And on a busy page a key can overtake the press made before it: a webview
 * hands keys and presses on in two lines, and a press waits in its own until the page has answered the last move of the pointer. That
 * key comes late by the page's clock, and nothing else tells: it waits a moment for the press it may have overtaken.
 *
 * The field gets them, in their order, the moment it has the focus. Where none comes they are the map's again: a late one is pressed
 * then, and what was typed for a field that never came is forgotten, for whoever could not open it says so.
 *
 * Import it before anything that hears keys on the window: it has to be the first to hear them.
 */

/** A key heard this long after it was pressed may have overtaken a press. */
export const LATE_MS = 100;
const BEHIND_MOST_MS = 10_000;
/** So long a late key waits for that press: by then the webview has handed it on. */
export const OVERTAKEN_MS = 80;
/** And so long for what that press opens. */
const OPENS_MS = 400;
/** Nobody waits longer for a field, whatever became of it. */
const FIELD_MS = 15_000;

const OWN_LETTERS =
  "textarea, select, [contenteditable]:not([contenteditable='false']), [role='textbox'], [role='combobox'], input:not([type='button'], [type='checkbox'], [type='color'], [type='file'], [type='radio'], [type='range'], [type='reset'], [type='submit'])";
const isField = (target: EventTarget | null): target is HTMLElement =>
  target instanceof HTMLElement && target.closest(OWN_LETTERS) !== null;

interface Waiting {
  keys: KeyboardEvent[];
  /** A field was promised: else a late key waits, which may be the map's after all. */
  promised: boolean;
  timer: ReturnType<typeof setTimeout>;
}
let waiting: Waiting | null = null;
/** Pressed again by this module, and not to be held a second time. */
const again = new WeakSet<Event>();

function end(): KeyboardEvent[] {
  if (waiting === null) return [];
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

function begin(promised: boolean): Waiting {
  waiting ??= { keys: [], promised, timer: setTimeout(() => {}, 0) };
  waiting.promised ||= promised;
  until(waiting.promised ? FIELD_MS : OVERTAKEN_MS, waiting.promised ? end : giveBack);
  return waiting;
}

const isCharacter = (key: string): boolean => [...key].length === 1;

/** Writes `text` into `field` as if it was typed there, over what is chosen in it. */
function write(field: HTMLElement, text: string): void {
  if (field instanceof HTMLInputElement || field instanceof HTMLTextAreaElement) {
    const { selectionStart, selectionEnd, value } = field;
    field.setRangeText(text, selectionStart ?? value.length, selectionEnd ?? value.length, "end");
    field.dispatchEvent(
      new InputEvent("input", { bubbles: true, inputType: "insertText", data: text }),
    );
  } else document.execCommand?.("insertText", false, text);
}

function pressAgain(target: Element, event: KeyboardEvent): void {
  const { key, code, altKey, ctrlKey, metaKey, shiftKey, repeat } = event;
  const how = { key, code, altKey, ctrlKey, metaKey, shiftKey, repeat };
  const next = new KeyboardEvent("keydown", { ...how, bubbles: true, cancelable: true });
  again.add(next);
  target.dispatchEvent(next);
}

function put(field: HTMLElement, keys: readonly KeyboardEvent[]): void {
  let text = "";
  const written = () => {
    if (text !== "") write(field, text);
    text = "";
  };
  for (const event of keys) {
    if (event.key === "Backspace") text = [...text].slice(0, -1).join("");
    else if (isCharacter(event.key)) text += event.key;
    else {
      written();
      pressAgain(field, event);
    }
  }
  written();
}

/** No press had been overtaken: the keys mean what they always do. */
function giveBack(): void {
  const keys = end();
  for (const event of keys) {
    const target = document.activeElement ?? document.body;
    if (isField(target)) put(target, [event]);
    else pressAgain(target, event);
  }
}

/** A character, also one that is written with AltGr or, on a Mac, with Option; what the app's chords are written with is none. */
const writes = (event: KeyboardEvent): boolean =>
  isCharacter(event.key) &&
  !event.ctrlKey &&
  !event.metaKey &&
  (!event.altKey || event.getModifierState("AltGraph") || event.key > "\x7f");

function onKey(event: KeyboardEvent): void {
  if (again.has(event) || event.defaultPrevented) return;
  // An input method composes in a field alone, and its keys are its own.
  if (event.isComposing || event.key === "Process" || event.key === "Dead") return;
  if (isField(event.target)) return;
  const { key } = event;
  // It takes the press back, and that is somebody else's to do.
  if (key === "Escape") return void end();
  const letter = writes(event);
  if (waiting?.promised) {
    // Enter held down is still the press that asked for the field.
    if (letter || key === "Backspace" || (key === "Enter" && !event.repeat))
      waiting.keys.push(event);
    // No key of the map's either: neither the arrows nor Home.
    else if (!/^(Arrow|Home$|End$|Page|Delete$|Enter$)/.test(key) || event.altKey) return;
  } else {
    // A late Space or Enter presses the button that has the focus, which nobody could do for it afterwards.
    if (!letter || key === " " || (waiting === null && !isLate(event))) return;
    begin(false).keys.push(event);
  }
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
  // Somebody went on to something else.
  if (waiting.promised) return void end();
  // Made before the key that waits, it is what the key was for; made after it, the key comes first.
  if (event.timeStamp <= waiting.keys[0].timeStamp) until(OPENS_MS, giveBack);
  else giveBack();
}

function onFocus({ target }: Event): void {
  if (waiting === null || !isField(target)) return;
  const keys = end();
  // Whoever gave it the focus may choose what is in it, and what is typed takes the place of that.
  queueMicrotask(() => put(target, keys));
}

if (typeof window !== "undefined") {
  window.addEventListener("keydown", onKey, true);
  window.addEventListener("pointerdown", onPress, true);
  window.addEventListener("focusin", onFocus, true);
}

/**
 * A press led to a field that is not there yet. From now on no key is the map's, and what is typed is kept for the field that has the
 * focus next. Escape and any other press end it, and so does what is answered here, for a field that never comes.
 */
export function awaitField(): () => void {
  const mine = begin(true);
  return () => {
    if (waiting === mine) end();
  };
}

/** What was typed for something that takes letters and is no field: the list of places. It begins to hear them itself. */
export const typedAhead = (): string =>
  end()
    .filter(({ key }) => isCharacter(key))
    .map(({ key }) => key)
    .join("");
