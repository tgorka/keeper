/**
 * A page's text by its lines (KB/AD-2): the difference between two states of it and the merge of
 * two people's work, both by element id. Knows the file format of `docs/keeperbook.md`, not the
 * model: a line it cannot read is carried as it is.
 *
 * A difference never cuts a stroke or a picture: such a line is taken out and put in whole
 * (KB/AD-14). Only the words of a text box are compared letter by letter, so that two people can
 * type in one box.
 */
import { ChangeSet, type ChangeSpec, Text } from "@codemirror/state";
import { changeSetBetweenStrings } from "@/components/viewers/live/collab-state";
import type { TextSplice } from "../types";

const ELEMENT = /<(svg|div|img)\b[^>]*?\bid="([^"]+)"[^>]*>/;
const BAND = /<section\b[^>]*?\bid="([^"]+)"[^>]*>/;
const REVISION = /\bdata-r="(\d+)"/;

type LineKind = "stroke" | "text" | "image" | "band" | "band-end" | "other";

export interface PageLine {
  readonly kind: LineKind;
  /** The element's or the band's id. */
  readonly id: string | null;
  readonly rev: number;
  /** Without its line end. */
  readonly text: string;
}

const KIND = { svg: "stroke", div: "text", img: "image" } as const;

/** What one line of a page holds: the first whole element of it, loose letters around it ignored. */
export function readPageLine(text: string): PageLine {
  const element = ELEMENT.exec(text);
  if (element !== null) {
    const kind = KIND[element[1] as keyof typeof KIND];
    const rev = Number(REVISION.exec(element[0])?.[1] ?? 0);
    return { kind, id: element[2], rev, text };
  }
  const band = BAND.exec(text);
  if (band !== null) return { kind: "band", id: band[1], rev: 0, text };
  return { kind: text.includes("</section>") ? "band-end" : "other", id: null, rev: 0, text };
}

/** The lines of `text`, each with its line end. */
function linesOf(text: string): string[] {
  const lines: string[] = [];
  let start = 0;
  while (start < text.length) {
    const end = text.indexOf("\n", start);
    const next = end === -1 ? text.length : end + 1;
    lines.push(text.slice(start, next));
    start = next;
  }
  return lines;
}

/** Pairs of equal lines that stand once in each text, in an order both have (patience diff). */
function anchors(
  a: readonly string[],
  b: readonly string[],
  [a0, a1, b0, b1]: Range,
): [number, number][] {
  const seen = new Map<string, { a: number; b: number; twice: boolean }>();
  for (let i = a0; i < a1; i += 1) {
    const known = seen.get(a[i]);
    if (known === undefined) seen.set(a[i], { a: i, b: -1, twice: false });
    else known.twice = true;
  }
  for (let j = b0; j < b1; j += 1) {
    const known = seen.get(b[j]);
    if (known === undefined) continue;
    if (known.b === -1) known.b = j;
    else known.twice = true;
  }
  const pairs = [...seen.values()].filter((one) => one.b !== -1 && !one.twice);
  // The longest run of them that rises in `b` too.
  const tails: number[] = [];
  const before = new Array<number>(pairs.length).fill(-1);
  pairs.forEach((pair, at) => {
    let low = 0;
    let high = tails.length;
    while (low < high) {
      const middle = (low + high) >> 1;
      if (pairs[tails[middle]].b < pair.b) low = middle + 1;
      else high = middle;
    }
    if (low > 0) before[at] = tails[low - 1];
    tails[low] = at;
  });
  const run: [number, number][] = [];
  for (let at = tails.length === 0 ? -1 : tails[tails.length - 1]; at !== -1; at = before[at]) {
    run.push([pairs[at].a, pairs[at].b]);
  }
  return run.reverse();
}

type Range = readonly [a0: number, a1: number, b0: number, b1: number];

/** The parts of `a` and `b` that differ, as ranges of lines. */
function hunks(a: readonly string[], b: readonly string[]): Range[] {
  const found: Range[] = [];
  const walk = (range: Range): void => {
    let [a0, a1, b0, b1] = range;
    while (a0 < a1 && b0 < b1 && a[a0] === b[b0]) {
      a0 += 1;
      b0 += 1;
    }
    while (a0 < a1 && b0 < b1 && a[a1 - 1] === b[b1 - 1]) {
      a1 -= 1;
      b1 -= 1;
    }
    if (a0 === a1 && b0 === b1) return;
    const fixed = a0 === a1 || b0 === b1 ? [] : anchors(a, b, [a0, a1, b0, b1]);
    if (fixed.length === 0) {
      found.push([a0, a1, b0, b1]);
      return;
    }
    let [fromA, fromB] = [a0, b0];
    for (const [i, j] of fixed) {
      walk([fromA, i, fromB, j]);
      [fromA, fromB] = [i + 1, j + 1];
    }
    walk([fromA, a1, fromB, b1]);
  };
  walk([0, a.length, 0, b.length]);
  return found;
}

/** The change of one box' words, letter by letter. */
function wordChange(prev: string, next: string, at: number): ChangeSpec[] {
  const specs: ChangeSpec[] = [];
  changeSetBetweenStrings(prev, next).iterChanges((from, to, _fromB, _toB, inserted) => {
    specs.push({ from: at + from, to: at + to, insert: inserted.toString() });
  });
  return specs;
}

/** An insertion as it is, `\r` too: a plain string would have its line ends read anew. */
const exact = (insert: string): Text => Text.of(insert.split("\n"));

/** One person's splices as a change of a text of `length`. */
export const changeOf = (splices: readonly TextSplice[], length: number): ChangeSet =>
  ChangeSet.of(
    splices.map(({ from, to, insert }) => ({ from, to, insert: exact(insert) })),
    length,
  );

/** What makes `next` of `prev`: whole lines, but for the words of a text box. */
export function pageChangeSet(prev: string, next: string): ChangeSet {
  if (prev === next) return ChangeSet.empty(prev.length);
  const [a, b] = [linesOf(prev), linesOf(next)];
  const starts: number[] = [0];
  for (const line of a) starts.push(starts[starts.length - 1] + line.length);
  const specs: ChangeSpec[] = [];
  for (const [a0, a1, b0, b1] of hunks(a, b)) {
    const boxes = new Map<string, number>();
    for (let i = a0; i < a1; i += 1) {
      const line = readPageLine(a[i]);
      if (line.kind === "text" && line.id !== null) boxes.set(line.id, i);
    }
    let [fromA, fromB] = [a0, b0];
    const whole = (toA: number, toB: number) => {
      if (fromA === toA && fromB === toB) return;
      const insert = b.slice(fromB, toB).join("");
      specs.push({ from: starts[fromA], to: starts[toA], insert: exact(insert) });
    };
    for (let j = b0; j < b1; j += 1) {
      const line = readPageLine(b[j]);
      const same = line.kind === "text" && line.id !== null ? boxes.get(line.id) : undefined;
      if (same === undefined || same < fromA) continue;
      whole(same, j);
      specs.push(...wordChange(a[same], b[j], starts[same]));
      [fromA, fromB] = [same + 1, j + 1];
    }
    whole(a1, b1);
  }
  return ChangeSet.of(specs, prev.length);
}

/** `change` as the model takes it: offsets of the text before, sorted, not overlapping. */
export function splicesOf(change: ChangeSet): TextSplice[] {
  const splices: TextSplice[] = [];
  change.iterChanges((from, to, _fromB, _toB, inserted) => {
    splices.push({ from, to, insert: inserted.toString() });
  });
  return splices;
}

interface BandLines {
  readonly key: string;
  readonly open: string;
  readonly lines: PageLine[];
  readonly end: string;
}

/** A page as its merge sees it: what stands above the bands, the bands, what stands below. */
interface PageShape {
  readonly head: string[];
  readonly bands: BandLines[];
  readonly foot: string[];
}

function shapeOf(text: string): PageShape {
  const [head, foot]: [string[], string[]] = [[], []];
  const bands: BandLines[] = [];
  const times = new Map<string, number>();
  let open: BandLines | null = null;
  let tail: string[] = [];
  for (const raw of text.split("\n")) {
    const line = readPageLine(raw);
    if (line.kind === "band" && line.id !== null) {
      if (bands.length > 0) stray(bands[bands.length - 1], tail);
      tail = [];
      const time = (times.get(line.id) ?? 0) + 1;
      times.set(line.id, time);
      // A second band of one id counts as a band of its own.
      const key: string = time === 1 ? line.id : `${line.id}#${time}`;
      open = { key, open: raw, lines: [], end: "</section>" };
      bands.push(open);
    } else if (line.kind === "band-end") {
      if (open === null) tail.push(raw);
      open = null;
    } else if (open !== null) {
      open.lines.push(line);
    } else if (bands.length === 0) {
      head.push(raw);
    } else if (line.id !== null) {
      // An element outside any band belongs to the band before it.
      stray(bands[bands.length - 1], tail);
      tail = [];
      bands[bands.length - 1].lines.push(line);
    } else {
      tail.push(raw);
    }
  }
  foot.push(...tail);
  return { head, bands, foot };
}

function stray(band: BandLines, lines: readonly string[]): void {
  for (const text of lines) {
    if (text.trim() !== "" && !text.includes("</section>")) band.lines.push(readPageLine(text));
  }
}

interface Placed {
  readonly band: string;
  readonly line: PageLine;
}

/** The line that counts of every element: the higher revision, then the later one (KB/AD-2). */
function elementsOf(shape: PageShape): Map<string, Placed> {
  const elements = new Map<string, Placed>();
  for (const band of shape.bands) {
    for (const line of band.lines) {
      if (line.id === null) continue;
      const known = elements.get(line.id);
      if (known === undefined || line.rev >= known.line.rev) {
        elements.set(line.id, { band: band.key, line });
      }
    }
  }
  return elements;
}

const samePlace = (a: Placed | undefined, b: Placed | undefined): boolean =>
  a === b ||
  (a !== undefined && b !== undefined && a.band === b.band && a.line.text === b.line.text);

/** Both changed one box: the words of both, and the higher revision. */
function mergeWords(base: PageLine, local: PageLine, remote: PageLine): PageLine {
  const mine = changeSetBetweenStrings(base.text, local.text);
  const theirs = changeSetBetweenStrings(base.text, remote.text);
  let text = remote.text;
  for (const splice of splicesOf(mine.map(theirs)).reverse()) {
    text = text.slice(0, splice.from) + splice.insert + text.slice(splice.to);
  }
  const merged = readPageLine(text);
  const whole = merged.id === base.id && text.trimEnd().endsWith("</div>");
  const newer = local.rev >= remote.rev ? local : remote;
  if (!whole) return newer;
  const rev = Math.max(local.rev, remote.rev);
  return readPageLine(text.replace(REVISION, `data-r="${rev}"`));
}

/** What becomes of one element both sides may have changed; `undefined` where it is gone. */
function mergeElement(
  base: Placed | undefined,
  local: Placed | undefined,
  remote: Placed | undefined,
  mayBeOlder: boolean,
): Placed | undefined {
  // An older text says nothing by what it lacks, nor by an equal revision.
  if (mayBeOlder && local !== undefined && (remote?.line.rev ?? -1) <= local.line.rev) return local;
  if (samePlace(local, base)) return remote;
  if (samePlace(remote, base)) return local;
  // A change beats a removal: nothing one person wrote goes because another took it away.
  if (local === undefined) return remote;
  if (remote === undefined) return local;
  if (base !== undefined && local.line.kind === "text" && remote.line.kind === "text") {
    const moved = local.band !== base.band ? local : remote;
    return { band: moved.band, line: mergeWords(base.line, local.line, remote.line) };
  }
  return local.line.rev >= remote.line.rev ? local : remote;
}

/** `added` (keys of `local` that `into` lacks) put behind what they stand behind in `local`. */
function weave(into: readonly string[], local: readonly string[], keep: (key: string) => boolean) {
  const order = [...into];
  const present = new Set(order);
  let before: string | null = null;
  for (const key of local) {
    if (present.has(key)) {
      before = key;
    } else if (keep(key)) {
      const at: number = before === null ? 0 : order.indexOf(before) + 1;
      order.splice(at, 0, key);
      present.add(key);
      before = key;
    }
  }
  return order;
}

const changedSide = (base: string, local: string, remote: string): string =>
  local === base ? remote : local;

/** The head by its lines: what this person changed there (the title, the template) over the rest. */
function mergeHead(base: readonly string[], local: readonly string[], remote: readonly string[]) {
  if (base.length !== local.length || base.length !== remote.length) {
    return changedSide(base.join("\n"), local.join("\n"), remote.join("\n"));
  }
  return remote.map((line, at) => changedSide(base[at], local[at], line)).join("\n");
}

/**
 * The page `remote` with what became of `base` in `local` put into it, by element id: every stroke,
 * word and picture of both. What both have already is there once, so merging again changes nothing.
 *
 * `mayBeOlder`: `remote` is perhaps from before `base`, as a file is that its live text ran ahead
 * of. Then nothing goes because `remote` lacks it: a stroke too many is erased, one too few is gone.
 */
export function mergePages(
  base: string,
  local: string,
  remote: string,
  { mayBeOlder = false }: { mayBeOlder?: boolean } = {},
): string {
  if (local === remote || (local === base && !mayBeOlder)) return remote;
  if (remote === base) return local;
  const [was, mine, theirs] = [shapeOf(base), shapeOf(local), shapeOf(remote)];
  const [wasAt, mineAt, theirsAt] = [elementsOf(was), elementsOf(mine), elementsOf(theirs)];

  const inBand = new Map<string, Map<string, PageLine>>();
  for (const id of new Set([...theirsAt.keys(), ...mineAt.keys()])) {
    const kept = mergeElement(wasAt.get(id), mineAt.get(id), theirsAt.get(id), mayBeOlder);
    if (kept === undefined) continue;
    const band = inBand.get(kept.band) ?? new Map<string, PageLine>();
    band.set(id, kept.line);
    inBand.set(kept.band, band);
  }

  const bandsOf = (shape: PageShape) => new Map(shape.bands.map((band) => [band.key, band]));
  const [wasBands, mineBands, theirBands] = [bandsOf(was), bandsOf(mine), bandsOf(theirs)];
  /** Lines without an element, kept as they are. */
  const plain = (key: string): PageLine[] => {
    const texts = (from: Map<string, BandLines>) =>
      (from.get(key)?.lines ?? []).filter((line) => line.id === null);
    const [old, here, there] = [texts(wasBands), texts(mineBands), texts(theirBands)];
    const known = new Set([...old, ...there].map((line) => line.text));
    return [...there, ...here.filter((line) => !known.has(line.text))];
  };
  const holds = (key: string) => (inBand.get(key)?.size ?? 0) > 0 || plain(key).length > 0;
  const order = weave(
    theirs.bands
      .map((band) => band.key)
      // One this person closed goes, unless somebody wrote in it meanwhile.
      .filter((key) => mineBands.has(key) || !wasBands.has(key) || holds(key)),
    mine.bands.map((band) => band.key),
    (key) => mayBeOlder || !wasBands.has(key) || holds(key),
  );

  const lines: string[] = [mergeHead(was.head, mine.head, theirs.head)];
  for (const key of order) {
    const band = theirBands.get(key) ?? mineBands.get(key);
    if (band === undefined) continue;
    const held = inBand.get(key) ?? new Map<string, PageLine>();
    const idsOf = (from: Map<string, BandLines>) =>
      [
        ...new Set(
          (from.get(key)?.lines ?? []).flatMap((line) => (line.id === null ? [] : [line.id])),
        ),
      ].filter((id) => held.has(id));
    const ids = weave(idsOf(theirBands), idsOf(mineBands), () => true);
    lines.push(band.open);
    for (const id of ids) lines.push(held.get(id)?.text ?? "");
    for (const line of plain(key)) lines.push(line.text);
    lines.push(band.end);
  }
  lines.push(mergeHead(was.foot, mine.foot, theirs.foot));
  return lines.join("\n");
}

/** The element that stands on the line at `offset` of `text`; `null` for none. */
export function elementAt(text: string, offset: number): string | null {
  const start = text.lastIndexOf("\n", Math.max(0, offset - 1)) + 1;
  const end = text.indexOf("\n", offset);
  const line = readPageLine(text.slice(start, end === -1 ? text.length : end));
  return line.kind === "band" ? null : line.id;
}

/** Where the line of element `id` begins in `text`; `null` when it stands nowhere. */
export function offsetOfElement(text: string, id: string): number | null {
  const at = text.indexOf(` id="${id}"`);
  return at === -1 ? null : text.lastIndexOf("\n", at) + 1;
}
