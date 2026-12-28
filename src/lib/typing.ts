/**
 * Whether a person is writing. What a press asked for may come seconds later, as a chunk or a list does,
 * and by then they may be in a field: it takes the focus from nobody who types.
 */
const NON_TYPING_INPUTS = new Set(["checkbox", "radio", "button", "submit", "reset"]);

/** Whether `target` is a field a person writes or chooses in. */
export function isTypingField(target: EventTarget | null): target is HTMLElement {
  if (!(target instanceof HTMLElement)) return false;
  if (target.isContentEditable) return true;
  if (target.matches("textarea, select")) return true;
  return target instanceof HTMLInputElement && !NON_TYPING_INPUTS.has(target.type.toLowerCase());
}

/** Whether somebody writes now in a field that is not in `within`. */
export function typesElsewhere(within: Node | null): boolean {
  const { activeElement } = document;
  return isTypingField(activeElement) && within?.contains(activeElement) !== true;
}
