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

type Press = Pick<KeyboardEvent, "key" | "code" | "ctrlKey" | "metaKey" | "altKey" | "shiftKey">;

function isOne(event: Press, press: string): boolean {
  const parts = press.split("+");
  const name = (parts.pop() ?? "").toLowerCase();
  const plus = name === "plus";
  const wants = (held: string) => parts.includes(held);
  return (
    (event.ctrlKey || event.metaKey) === wants("Control") &&
    event.altKey === wants("Alt") &&
    // Many keyboards write a plus with Shift only.
    (plus || event.shiftKey === wants("Shift")) &&
    // Option types another letter on a Mac: there the key's place says which it is.
    (event.key.toLowerCase() === (plus ? "+" : name) || event.code.toLowerCase() === `key${name}`)
  );
}

/**
 * Whether `event` is a press `keys` names, as `aria-keyshortcuts` writes them: `Control+S`, or several
 * with a space between, as `= Plus`, where `Plus` is the + key. On a Mac Command is that Control too.
 */
export const isPress = (event: Press, keys: string): boolean =>
  keys.split(" ").some((press) => isOne(event, press));

/** The first press of `keys` as a menu shows it: `Alt Shift C`, or `+`. */
export const shownPress = (keys: string): string =>
  keys
    .split(" ")[0]
    .split("+")
    .map((part) => (part === "Plus" ? "+" : part))
    .join(" ");

/**
 * From the first on, as long as there is `room` in pixels. What does not fit ends the bar: a later one
 * would stand out of its order. Neighbours of one group come and go together. With `spared` those that may
 * go for the title's sake have gone: they stand first under More.
 */
export function fitControls(
  controls: readonly FileControl[],
  room: number,
  spared = false,
): { bar: FileControl[]; more: FileControl[] } {
  const more = controls.filter(({ at }) => at === "more");
  const goes = ({ at, spare }: FileControl) => spared && spare === true && at !== "more";
  const wanted = controls.filter((one) => one.at !== "more" && !goes(one));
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
  return { bar, more: [...controls.filter(goes), ...wanted.slice(at), ...more] };
}
