/**
 * A page's text by its lines (KB/AD-2): the merge of two people's work by element id, and the
 * comparison of two texts as CodeMirror's changes, which the live session counts in. The comparison
 * itself is `page-diff.ts`: it never cuts a stroke (KB/AD-14). A line that cannot be read is carried
 * as it is.
 */
import { ChangeSet, Text } from "@codemirror/state";
import { pageSplices } from "../page-diff";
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

/** An insertion as it is, `\r` too: a plain string would have its line ends read anew. */
const exact = (insert: string): Text => Text.of(insert.split("\n"));

/** One person's splices as a change of a text of `length`. */
export const changeOf = (splices: readonly TextSplice[], length: number): ChangeSet =>
  ChangeSet.of(
    splices.map(({ from, to, insert }) => ({ from, to, insert: exact(insert) })),
    length,
  );

/** What makes `next` of `prev`: whole lines, but for the words of a text box ({@link pageSplices}). */
export const pageChangeSet = (prev: string, next: string): ChangeSet =>
  prev === next ? ChangeSet.empty(prev.length) : changeOf(pageSplices(prev, next), prev.length);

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

const OPENING = /^[\s\S]*?<div\b[^>]*>/;

/** Both changed one box: the words of both, in the box of the higher revision. */
function mergeWords(base: PageLine, local: PageLine, remote: PageLine): PageLine {
  const newer = local.rev >= remote.rev ? local : remote;
  const opening = OPENING.exec(newer.text)?.[0] ?? "";
  // One opening for all three, so that only the words differ.
  const boxed = (line: PageLine) => line.text.replace(OPENING, () => opening);
  const [was, mine, theirs] = [boxed(base), boxed(local), boxed(remote)];
  let text = theirs;
  const change = pageChangeSet(was, mine).map(pageChangeSet(was, theirs));
  for (const { from, to, insert } of splicesOf(change).reverse()) {
    text = text.slice(0, from) + insert + text.slice(to);
  }
  const merged = readPageLine(text);
  return merged.id === base.id && text.trimEnd().endsWith("</div>") ? merged : newer;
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

/**
 * The element a person is at, whose place spans its line from `anchor` to `head`; `null` for none.
 * Their numbers may be of a text without the last lines here: then the nearest line of an element that
 * is as long is theirs. A place that spans nothing is the line it is in.
 */
export function elementAt(text: string, anchor: number, head = anchor): string | null {
  const start = text.lastIndexOf("\n", Math.max(0, head - 1)) + 1;
  const end = text.indexOf("\n", start);
  const here = idOn(text.slice(start, end === -1 ? text.length : end));
  const length = head - anchor;
  if (length <= 0 || (start === anchor && end === head)) return here;
  let best: { id: string; far: number } | null = null;
  for (let from = 0; from < text.length; ) {
    const to = text.indexOf("\n", from);
    if (to === -1) break;
    const far = Math.abs(from - anchor);
    if (to - from === length && (best === null || far < best.far)) {
      const id = idOn(text.slice(from, to));
      if (id !== null) best = { id, far };
    }
    from = to + 1;
  }
  return best?.id ?? here;
}

function idOn(line: string): string | null {
  const { kind, id } = readPageLine(line);
  return kind === "band" ? null : id;
}

/** Where the line of element `id` stands in `text`, without its line end; `null` for nowhere. */
export function lineOfElement(text: string, id: string): { from: number; to: number } | null {
  const at = text.indexOf(` id="${id}"`);
  if (at === -1) return null;
  const end = text.indexOf("\n", at);
  return { from: text.lastIndexOf("\n", at) + 1, to: end === -1 ? text.length : end };
}
