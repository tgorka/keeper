/**
 * Who answers for what a person types, when keeper quits or locks (`draft-writes.ts`). A field says it by a mark, on itself or on
 * what it stands in (`field-marks.ts`). What is typed into one that says nothing is in this page alone: while it stands there keeper
 * does not say that all is kept.
 *
 * What stands in a secret's field is never looked at. `src/test/text-fields.test.ts` knows every field, and fails for a new one.
 */
import { workBegan, writesWhenAsked } from "@/lib/draft-writes";
import type { Says } from "@/lib/field-marks";

const FIELD =
  "textarea, [contenteditable]:not([contenteditable='false']), input:not([type='checkbox'], [type='radio'], [type='range'], [type='color'], [type='file'], [type='button'], [type='submit'], [type='reset'])";
/** What needs no mark: it says by itself what it is. */
const ASKS = "[type='search'], [role='searchbox'], [role='combobox'], [cmdk-input]";
const HIDES = "[type='password']";

/** The nearest mark, also of what a shadow stands in. An editor's own is of its words, and of no other field drawn in it. */
function saysOf(field: Element): Says | null {
  const marked = field.closest<HTMLElement>("[data-typed]");
  if (marked !== null && (marked === field || !marked.matches(FIELD))) {
    return marked.dataset.typed as Says;
  }
  if (field.matches(HIDES)) return "secret";
  if (field.matches(ASKS)) return "nothing";
  const root = field.getRootNode();
  return root instanceof ShadowRoot ? saysOf(root.host) : null;
}

/** Whether somebody answers for all that is ever typed there, or nobody has to. */
const isAnswered = (says: Says | null) =>
  says === "kept" || says === "nothing" || says === "secret";

const wordsIn = (field: Element): string =>
  field instanceof HTMLInputElement || field instanceof HTMLTextAreaElement
    ? field.value
    : (field.textContent ?? "");

/** What stood in a field nobody answers for, before the person typed. */
const before = new WeakMap<Element, string>();
/** The fields the person typed in, but for those that had nothing to lose when keeper last asked. */
const typedIn = new Set<Element>();
/** Those of them that were typed in since keeper last asked. */
let looked = new WeakSet<EventTarget>();

function isUnsaved(field: Element): boolean {
  if (!field.isConnected) return false;
  const says = saysOf(field);
  if (says === "unsaved") return true;
  if (says === "saved" || isAnswered(says)) return false;
  return wordsIn(field) !== (before.get(field) ?? "");
}

const fieldOf = (event: Event): Element | null => {
  const [at] = event.composedPath();
  return at instanceof Element ? at.closest(FIELD) : null;
};

/** The person came into a field, or left it: what stands in one that is saved on leaving is saved by then. */
function onFocus(event: Event) {
  const field = fieldOf(event);
  if (field === null) return;
  const says = saysOf(field);
  if (isAnswered(says)) return;
  if (says === "on-leaving" || !typedIn.has(field)) before.set(field, wordsIn(field));
}

/** Runs at every key: it looks at a field once, and then again only after keeper asked. */
function onInput(event: Event) {
  if (looked.has(event.target as Element)) return;
  const field = fieldOf(event);
  if (field === null || looked.has(field)) return;
  for (const one of typedIn) if (!one.isConnected) typedIn.delete(one);
  typedIn.add(field);
  looked.add(field);
  // Whoever asks just now asks once more.
  if (!isAnswered(saysOf(field))) workBegan();
}

/** How many fields hold typed words that nobody answers for. It may be asked at any time, and changes nothing. */
export function unansweredFields(): number {
  let count = 0;
  for (const field of typedIn) if (isUnsaved(field)) count += 1;
  return count;
}

/** Whether there is none, for keeper. What is typed from now on is said anew. */
function isAllAnswered(): boolean {
  looked = new WeakSet();
  for (const field of typedIn) {
    // One that its form calls saved may be called unsaved again, where the save fails after all.
    if (!isUnsaved(field) && !(field.isConnected && saysOf(field) === "saved")) {
      typedIn.delete(field);
    }
  }
  return unansweredFields() === 0;
}

/** Watch what is typed in this page, and answer for the fields that nobody else does, until the answer is called. */
export function followTypedFields(): () => void {
  document.addEventListener("focusin", onFocus, true);
  document.addEventListener("focusout", onFocus, true);
  document.addEventListener("input", onInput, true);
  // `countNow` asks {@link unansweredFields} itself.
  const forget = writesWhenAsked(isAllAnswered, () => []);
  return () => {
    document.removeEventListener("focusin", onFocus, true);
    document.removeEventListener("focusout", onFocus, true);
    document.removeEventListener("input", onInput, true);
    forget();
    typedIn.clear();
    looked = new WeakSet();
  };
}
