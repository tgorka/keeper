/**
 * Files in two versions for the browser rig (`?drivesSync=trouble`): `&twice=1` has one of them and `&twice=8` eight, else there are
 * six. They lie in `Plans` of the first drive and none has a node. Their copies come from this device, from another one, from one the
 * directory does not know and from the notes' editor; the third file has two of them, and of the sixth only its copy is left. The
 * copy of the fifth is not on this device, so it is not compared.
 */
import type { ReadOnlyListingVm } from "@/lib/ipc/gen/ReadOnlyListingVm";

type Listed = Omit<ReadOnlyListingVm["entries"][number], "local" | "node" | "tags">;

const asked = Number(new URLSearchParams(window.location.search).get("twice"));
const COUNT = Number.isInteger(asked) && asked > 0 ? asked : 6;
const FROM = ["ana.0a1b2c3d", "ana.9f8e7d6c", "ana.5e6f7a8b", "bea.77aa88bb", "mac2"];
const FOLDER = "Plans/";
const DAY = 86_400_000;
const FIRST = Date.UTC(2026, 11, 21, 10, 15);

const stamp = (ms: number) =>
  new Date(ms).toISOString().slice(0, 19).replace(/[-:]/g, "").replace("T", "-");
const week = (n: number, copied: boolean) =>
  `# Week ${n}\n\nMonday: row to the harbor at first light.\nTuesday: mend the nets.\n${
    copied ? "Wednesday: paint the boat house.\n" : "Wednesday: paint the boat.\nThursday: rest.\n"
  }`;

interface Held extends Listed {
  text: string;
}
const held: Held[] = Array.from({ length: COUNT }, (_, at) => {
  const n = at + 1;
  const file = (name: string, id: string, mtimeMs: number, copied: boolean): Held => ({
    id,
    name,
    path: `${FOLDER}${name}`,
    kind: "file",
    size: week(n, copied).length,
    revision: "1",
    mediaType: "text/markdown",
    mtimeMs,
    text: week(n, copied),
  });
  const copy = (from: string, atMs: number, id: string) =>
    file(`week ${n}.sync-conflict-${stamp(atMs)}-${from}.md`, id, atMs, true);
  const atMs = FIRST - at * DAY;
  return [
    ...(n === 6 ? [] : [file(`week ${n}.md`, `tw-${n}`, atMs + 3_600_000, false)]),
    copy(FROM[at % FROM.length], atMs, `tw-${n}-copy`),
    ...(n === 3 ? [copy(FROM[at % FROM.length], atMs - 7_200_000, `tw-${n}-copy-2`)] : []),
  ];
}).flat();

export const isTwice = (path: string): boolean => held.some((one) => one.path === path);
/** The conflict copies as the overview names them, in no order. */
export const twiceCopies = (): string[] =>
  held.filter(({ name }) => name.includes(".sync-conflict-")).map(({ path }) => path);
/** What the listing of `Plans` has. */
export const twiceEntries = (): Listed[] => held.map(({ text: _, ...entry }) => entry);
export const twiceText = (entry: string): string | null =>
  held.find(({ id }) => id === entry)?.text ?? null;
/** When a version of the file was saved, for its history. */
export const twiceAt = (entry: string): number =>
  held.find(({ id }) => id === entry)?.mtimeMs ?? FIRST;
export const twiceLocal = (path: string): ReadOnlyListingVm["entries"][number]["local"] => ({
  state: { kind: /week 5\.sync/.test(path) ? "virtual" : "materialized" },
  pinned: "none",
  releaseAtMs: null,
  arriving: false,
});
/** Another device saves the file, while its row says what it was. */
export function twiceChange(path: string): void {
  const one = held.find((it) => it.path === path);
  if (one === undefined) return;
  one.text += "Friday: another device was here.\n";
  one.size = one.text.length;
  one.revision = String(Number(one.revision) + 1);
}
/** `files.delete` of a file in two versions, at the revision that was shown; `undefined` for any other file. */
export function twiceDeleteCall(operation: string, input: unknown): unknown {
  const { entry, expected_revision: shown } = (input ?? {}) as Record<string, unknown>;
  const one = held.find((it) => it.id === entry);
  if (operation !== "files.delete" || one === undefined) return undefined;
  if (one.revision !== shown) {
    const message = "the file has changed since it was read";
    throw { code: "CONFLICT", reason: "files.changed", message, retryable: false };
  }
  held.splice(held.indexOf(one), 1);
  return { ok: true, outcome: "accepted", entry_id: one.id };
}
