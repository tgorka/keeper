/** Which of a viewer's controls stand beside the title, and which wait under More. */
import type { FileControl } from "@/lib/viewers/file-frame";

/** What an icon alone takes in the bar, its gap with it, and a letter of a word beside it. */
const ICON = 32;
const LETTER = 7;
/** What stays the title's whatever else there is. */
export const TITLE_ROOM = 150;

const widthOf = ({ icon, text, label }: FileControl): number => {
  const word = text ?? (icon === undefined ? label : "");
  return (icon === undefined ? 12 : ICON) + (word === "" ? 0 : word.length * LETTER + 6);
};

/** Whether `event` is the press `keys` names, as `Control+S`: on a Mac Command is that Control too. */
export function isPress(
  event: Pick<KeyboardEvent, "key" | "code" | "ctrlKey" | "metaKey" | "altKey" | "shiftKey">,
  keys: string,
): boolean {
  const parts = keys.split("+");
  const key = (parts.pop() ?? "").toLowerCase();
  const wants = (name: string) => parts.includes(name);
  return (
    (event.ctrlKey || event.metaKey) === wants("Control") &&
    event.altKey === wants("Alt") &&
    event.shiftKey === wants("Shift") &&
    // Option types another letter on a Mac: there the key's place says which it is.
    (event.key.toLowerCase() === key || event.code.toLowerCase() === `key${key}`)
  );
}

/**
 * From the first on, as long as there is `room` in pixels. What does not fit ends the bar: a later one
 * would stand out of its order. Neighbours of one group come and go together.
 */
export function fitControls(
  controls: readonly FileControl[],
  room: number,
): { bar: FileControl[]; more: FileControl[] } {
  const more = controls.filter(({ at }) => at === "more");
  const wanted = controls.filter(({ at }) => at !== "more");
  const bar: FileControl[] = [];
  let left = room;
  let at = 0;
  while (at < wanted.length) {
    const { group } = wanted[at];
    let end = at + 1;
    while (group !== undefined && end < wanted.length && wanted[end].group === group) end += 1;
    const together = wanted.slice(at, end);
    left -= together.reduce((sum, one) => sum + widthOf(one), 0);
    if (left < 0) break;
    bar.push(...together);
    at = end;
  }
  return { bar, more: [...wanted.slice(at), ...more] };
}
