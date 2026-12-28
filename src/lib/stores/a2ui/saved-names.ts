/**
 * What a saved state of a panel is called on a drive, and what keeper calls the kept ones (D-125).
 *
 * `files/panels/<folder>/<time>-<name>.panel.json`: the name is the file's, typed or confirmed by the
 * person, so it holds no space, slash or bracket (a link to it would be cut there) and its dashes are shown
 * as spaces. The time is this device's clock's. What an agent wrote names nothing by itself: its panel's
 * title is only what the folder's field proposes.
 */
import type { KeptWhy } from "@/lib/core/gen/modules/a2ui";

/** Where saved panels lie on a drive, a folder for each panel. */
export const PANELS_FOLDER = "files/panels";

/** The longest name of a file, without its ending, and of a folder. */
const NAME_MAX = 80;
/** The most a drive takes for one name, in UTF-8. */
const NAME_MAX_BYTES = 255;

/** Whatever has no place in a name: spaces, separators, brackets, and what a drive or a link reads. */
const NOT_IN_A_NAME = /[\s\p{Z}\p{C}/\\()[\]{}<>:"'`|?*#%^&=,;]+/gu;

const bytesOf = (text: string): number => new TextEncoder().encode(text).byteLength;

/**
 * `text` as a part of a file's name, at most `max` characters and `maxBytes` long; empty where nothing of it
 * may stand there. A clock keeps its look: `07:52` is `07.52`, there and wherever it is shown again.
 */
export function nameSafe(
  text: string,
  max: number = NAME_MAX,
  maxBytes: number = NAME_MAX_BYTES,
): string {
  const clean = text
    .normalize("NFC")
    .replace(/(\d):(?=\d)/g, "$1.")
    .replace(NOT_IN_A_NAME, "-")
    .replace(/-{2,}/g, "-")
    .replace(/^[-.]+/, "");
  // By whole characters: half of a pair is no text.
  const kept = [...clean].slice(0, max);
  while (bytesOf(kept.join("")) > maxBytes) kept.pop();
  return kept.join("").replace(/[-.]+$/, "");
}

/**
 * `text` that somebody else may have written, as one line of at most `max` characters: nothing in it hides,
 * turns the line around or runs on. Who shows it sets it apart (`<bdi>`).
 */
export function plainLine(text: string, max: number = NAME_MAX): string {
  const line = [
    ...text
      .replace(/[\p{C}\p{Zl}\p{Zp}]+/gu, " ")
      .replace(/\s+/g, " ")
      .trim(),
  ];
  return line.length > max ? `${line.slice(0, max - 1).join("")}…` : line.join("");
}

/** Letters written from right to left: they would turn the words of a sentence around them. */
const RIGHT_TO_LEFT =
  /[\u0590-\u08ff\ufb1d-\ufdff\ufe70-\ufeff\u{10800}-\u{10fff}\u{1e800}-\u{1efff}]/u;

/** {@link plainLine} for the inside of a sentence that is text alone, set apart where it has to be. */
export function apart(text: string, max?: number): string {
  const line = plainLine(text, max);
  return RIGHT_TO_LEFT.test(line) ? `\u2068${line}\u2069` : line;
}

/** A name as a person reads it. */
export const shownName = (name: string): string => plainLine(name.replace(/-/g, " "));

const two = (n: number): string => String(n).padStart(2, "0");

/** The time that begins a file's name: `2026-12-26-0415`. */
export function timeInName(at: Date): string {
  const day = `${at.getFullYear()}-${two(at.getMonth() + 1)}-${two(at.getDate())}`;
  return `${day}-${two(at.getHours())}${two(at.getMinutes())}`;
}

/** What the field of the name proposes: never anything of the panel's. */
export const proposedName = (at: Date): string =>
  `Saved at ${two(at.getHours())}.${two(at.getMinutes())}`;

const ENDING = ".panel.json";

/** The name of a new file; `again` counts from 2 where the name before was taken. */
export function fileName(at: Date, name: string, again = 1): string {
  const time = timeInName(at);
  const number = again > 1 ? `-${again}` : "";
  const around = time.length + 1 + number.length;
  const safe = nameSafe(name, NAME_MAX - around, NAME_MAX_BYTES - around - ENDING.length);
  return `${time}${safe === "" ? "" : `-${safe}`}${number}${ENDING}`;
}

/** The folder `wanted` names; `again` counts from 2 where another panel has that one. */
export function folderName(wanted: string, again = 1): string {
  const number = again > 1 ? `-${again}` : "";
  const safe = nameSafe(wanted, NAME_MAX - number.length, NAME_MAX_BYTES - number.length);
  return `${safe === "" ? "Panel" : safe}${number}`;
}

/** Whether `folder` is what {@link folderName} makes of `wanted`, with any number. */
export function isFolderOf(folder: string, wanted: string): boolean {
  const [has, wants] = [folder, folderName(wanted)].map((one) =>
    one.normalize("NFC").toLowerCase(),
  );
  return (
    has === wants || (has.startsWith(`${wants}-`) && /^\d+$/.test(has.slice(wants.length + 1)))
  );
}

/**
 * Whether a file of a drive is a saved state by its name, a copy keeper numbered or dated beside one
 * included: the rule that makes its text outside content (`keeper-files-api`'s `is_saved_panel`).
 */
export const isSavedPanel = (name: string): boolean => /\.panel(?![a-z0-9]).*\.json$/i.test(name);

/** A saved state's file, as its name tells of it. */
export interface NamedState {
  readonly name: string;
  /** When it was saved, by the clock of the device that did; `null` where the name does not say. */
  readonly at: Date | null;
}

export function readFileName(file: string): NamedState {
  const stem = file.replace(/\.json$/i, "").replace(/\.panel(?![a-z0-9])/i, "");
  const told = /^(\d{4})-(\d{2})-(\d{2})-([01]\d|2[0-3])([0-5]\d)(?:-(.*))?$/su.exec(stem);
  if (told === null) return { name: shownName(stem) || "Saved state", at: null };
  const [year, month, day, hour, minute] = told.slice(1, 6).map(Number) as [
    number,
    number,
    number,
    number,
    number,
  ];
  const at = new Date(year, month - 1, day, hour, minute);
  const real = at.getMonth() === month - 1 && at.getDate() === day;
  return { name: shownName(told[6] ?? "") || "Saved state", at: real ? at : null };
}

/** What a state kept on this device is called: by what happened, in keeper's words alone. */
const KEPT_NAMES: Record<KeptWhy, string> = {
  saved: "Saved by you",
  restored_over: "Before restore",
  replaced_by_person: "Before your change",
  dismissed: "When you dismissed it",
  deleted: "Before its agent removed it",
  replaced: "Before its agent changed it",
  evicted: "Before it gave its place to another",
  refused: "As keeper found it at a start",
  changed_elsewhere: "Before another device changed it",
  replaced_elsewhere: "Before another device replaced it",
  removed_elsewhere: "Before another device removed it",
};

/** {@link KEPT_NAMES}, and a plain word for one a later keeper writes. */
export const keptName = (why: KeptWhy): string => KEPT_NAMES[why] ?? "Kept state";
