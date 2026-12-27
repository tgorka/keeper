/**
 * Who answers for what a person types, when keeper quits or locks (`draft-writes.ts`). A field says it by a mark, on itself or on
 * what it stands in. What is typed into one that says nothing is in this page alone: while it stands there keeper does not say
 * that all is kept.
 *
 * What stands in a secret's field is never looked at. `src/test/text-fields.test.ts` knows every field, and fails for a new one.
 */
import { workBegan, writesWhenAsked } from "@/lib/draft-writes";

type Says = "kept" | "nothing" | "secret" | "saved" | "unsaved" | "on-leaving";
/** The mark, as props of a field or of what it stands in. */
export type FieldMark = Readonly<{ "data-typed": Says }>;
const mark = (says: Says): FieldMark => ({ "data-typed": says });

/** Its editor keeps the words and is asked for them. */
export const KEPT = mark("kept");
/** A question, a filter, a word typed to confirm: there is nothing to keep. */
export const NOTHING_TO_KEEP = mark("nothing");
/** A password, a key, a code: neither read nor kept. */
export const SECRET = mark("secret");
/** What is typed is saved as the person leaves the field, and shown on. */
export const SAVED_ON_LEAVING = mark("on-leaving");
/** The field shows what is saved, or what is not yet: its form knows which. */
export const savedWhen = (isSaved: boolean): FieldMark => mark(isSaved ? "saved" : "unsaved");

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
/** The fields the person typed in, since they were last asked for. */
const typedIn = new Set<Element>();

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
  if (typedIn.has(event.target as Element)) return;
  const field = fieldOf(event);
  if (field === null || typedIn.has(field)) return;
  for (const one of typedIn) if (!one.isConnected) typedIn.delete(one);
  typedIn.add(field);
  // Whoever asks just now asks once more.
  if (!isAnswered(saysOf(field))) workBegan();
}

/** Whether no field holds typed words that nobody answers for. */
function isAllAnswered(): boolean {
  for (const field of typedIn) if (!isUnsaved(field)) typedIn.delete(field);
  return typedIn.size === 0;
}

/** Watch what is typed in this page, and answer for the fields that nobody else does, until the answer is called. */
export function followTypedFields(): () => void {
  document.addEventListener("focusin", onFocus, true);
  document.addEventListener("focusout", onFocus, true);
  document.addEventListener("input", onInput, true);
  const forget = writesWhenAsked(isAllAnswered);
  return () => {
    document.removeEventListener("focusin", onFocus, true);
    document.removeEventListener("focusout", onFocus, true);
    document.removeEventListener("input", onInput, true);
    forget();
    typedIn.clear();
  };
}
