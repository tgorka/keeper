/** Differences between two texts cut into tokens, and three texts brought together from them. */

/** Replaces the tokens `from`..`to` of the first text. */
export interface TokenEdit {
  readonly from: number;
  readonly to: number;
  readonly insert: readonly string[];
}

/** Up to this many differences the smallest edits are looked for; beyond it, see {@link farApart}. */
const MAX_DIFFERENCES = 400;
/** Largest table for two texts that are far apart: one byte for each pair of tokens. */
const MAX_TABLE = 1_000_000;
/** One token more in common counts more than any number of neighbours: no text in the table has as many. */
const KEPT = 1_024;
/** Lengths of the runs by which two long texts are laid beside each other. */
const RUNS = [16, 6, 3, 1] as const;

/** The smallest edits that turn `a` into `b` (Myers), sorted and not touching each other. */
export function diffTokens(a: readonly string[], b: readonly string[]): TokenEdit[] {
  return diffFrom(a, b, 0);
}

function diffFrom(a: readonly string[], b: readonly string[], run: number): TokenEdit[] {
  let head = 0;
  while (head < a.length && head < b.length && a[head] === b[head]) head += 1;
  let tail = 0;
  while (
    tail < a.length - head &&
    tail < b.length - head &&
    a[a.length - 1 - tail] === b[b.length - 1 - tail]
  ) {
    tail += 1;
  }
  const n = a.length - head - tail;
  const m = b.length - head - tail;
  if (n === 0 && m === 0) return [];
  const whole = [{ from: head, to: head + n, insert: b.slice(head, head + m) }];
  if (n === 0 || m === 0) return whole;
  const max = Math.min(n + m, MAX_DIFFERENCES);
  const v = new Int32Array(2 * max + 2);
  const trace: Int32Array[] = [];
  for (let d = 0; d <= max; d += 1) {
    trace.push(v.slice());
    for (let k = -d; k <= d; k += 2) {
      const down = k === -d || (k !== d && v[max + k - 1] < v[max + k + 1]);
      let x = down ? v[max + k + 1] : v[max + k - 1] + 1;
      let y = x - k;
      while (x < n && y < m && a[head + x] === b[head + y]) {
        x += 1;
        y += 1;
      }
      v[max + k] = x;
      if (x < n || y < m) continue;
      return backtrack(trace, max, n, m, head, b);
    }
  }
  const found = farApart(a.slice(head, head + n), b.slice(head, head + m), run);
  return (
    found?.map((it) => ({ from: it.from + head, to: it.to + head, insert: it.insert })) ?? whole
  );
}

/**
 * Two texts with many differences. To replace the whole of it would take out what others deleted meanwhile and put it in
 * anew, so what both have in common is kept here as well: by a table when one of them is short, else by the runs that stand
 * once in each. `null` when nothing holds them together.
 */
function farApart(a: readonly string[], b: readonly string[], run: number): TokenEdit[] | null {
  if (a.length * b.length <= MAX_TABLE) return byTable(a, b);
  for (let i = run; i < RUNS.length; i += 1) {
    const kept = longestRun(onlyOnce(a, RUNS[i]), new Map(onlyOnce(b, RUNS[i])));
    if (kept.length === 0) continue;
    const out: TokenEdit[] = [];
    let [at, next] = [0, 0];
    for (const [from, to] of [...kept, [a.length, b.length] as const]) {
      for (const it of diffFrom(a.slice(at, from), b.slice(next, to), i + 1)) {
        out.push({ from: it.from + at, to: it.to + at, insert: it.insert });
      }
      [at, next] = [from + 1, to + 1];
    }
    return out;
  }
  return null;
}

/** Runs of `length` tokens that stand in the text exactly once, with their place, in order. */
function onlyOnce(tokens: readonly string[], length: number): [string, number][] {
  const places = new Map<string, number>();
  for (let i = 0; i + length <= tokens.length; i += 1) {
    const key = length === 1 ? tokens[i] : tokens.slice(i, i + length).join("\n");
    places.set(key, places.has(key) ? -1 : i);
  }
  return [...places].filter(([, place]) => place >= 0);
}

/** As many common tokens as there are, and of those choices the one that keeps most of them side by side. */
function byTable(a: readonly string[], b: readonly string[]): TokenEdit[] {
  const width = b.length + 1;
  /** Bit 1: the pair is kept; bit 2: and the one before it as well. Bits 4 and 8: skip in `a`, in `b`. */
  const steps = new Uint8Array((a.length + 1) * width);
  let best = new Int32Array(width);
  let kept = new Int32Array(width).fill(-1);
  for (let i = 1; i <= a.length; i += 1) {
    const [bestNow, keptNow] = [new Int32Array(width), new Int32Array(width).fill(-1)];
    for (let k = 1; k < width; k += 1) {
      let step = best[k] >= bestNow[k - 1] ? 4 : 8;
      let score = Math.max(best[k], bestNow[k - 1]);
      if (a[i - 1] === b[k - 1]) {
        const alone = best[k - 1] + KEPT;
        const beside = kept[k - 1] < 0 ? -1 : kept[k - 1] + KEPT + 1;
        const value = Math.max(alone, beside);
        keptNow[k] = value;
        if (beside >= alone) step |= 2;
        if (value >= score) {
          score = value;
          step |= 1;
        }
      }
      bestNow[k] = score;
      steps[i * width + k] = step;
    }
    [best, kept] = [bestNow, keptNow];
  }
  const pairs: [number, number][] = [];
  let [i, k] = [a.length, b.length];
  let beside = false;
  while (i > 0 && k > 0) {
    const step = steps[i * width + k];
    if (beside || (step & 1) !== 0) {
      pairs.push([i - 1, k - 1]);
      beside = (step & 2) !== 0;
      i -= 1;
      k -= 1;
    } else if ((step & 4) !== 0) i -= 1;
    else k -= 1;
  }
  const out: TokenEdit[] = [];
  let [at, next] = [0, 0];
  for (const [from, to] of [...pairs.reverse(), [a.length, b.length] as const]) {
    if (from > at || to > next) out.push({ from: at, to: from, insert: b.slice(next, to) });
    [at, next] = [from + 1, to + 1];
  }
  return out;
}

export type Pair = readonly [old: number, next: number];

/** The longest run of names that stand in both parts in the same order, as pairs of their places. */
export function longestRun(
  old: readonly (readonly [name: string, place: number])[],
  next: ReadonlyMap<string, number>,
): Pair[] {
  /** For each length the pair with which the best run of that length ends, and what comes before it. */
  const ends: { readonly pair: Pair; readonly before: number }[] = [];
  const best: number[] = [];
  for (const [name, i] of old) {
    const place = next.get(name);
    if (place === undefined) continue;
    let low = 0;
    let high = best.length;
    while (low < high) {
      const mid = (low + high) >> 1;
      if (ends[best[mid]].pair[1] < place) low = mid + 1;
      else high = mid;
    }
    ends.push({ pair: [i, place], before: low === 0 ? -1 : best[low - 1] });
    best[low] = ends.length - 1;
  }
  const out: Pair[] = [];
  for (let at = best[best.length - 1] ?? -1; at >= 0; at = ends[at].before) out.push(ends[at].pair);
  return out.reverse();
}

function backtrack(
  trace: readonly Int32Array[],
  offset: number,
  n: number,
  m: number,
  head: number,
  b: readonly string[],
): TokenEdit[] {
  const edits: { from: number; to: number; insert: string[] }[] = [];
  let x = n;
  let y = m;
  for (let d = trace.length - 1; d > 0; d -= 1) {
    const v = trace[d];
    const k = x - y;
    const down = k === -d || (k !== d && v[offset + k - 1] < v[offset + k + 1]);
    const fromX = down ? v[offset + k + 1] : v[offset + k - 1];
    const fromY = fromX - (down ? k + 1 : k - 1);
    // The step itself, before the run of equal tokens that follows it.
    const at = head + fromX;
    const end = down ? at : at + 1;
    const insert = down ? [b[head + fromY]] : [];
    const next = edits[edits.length - 1];
    if (next !== undefined && next.from === end) {
      next.from = at;
      next.insert.unshift(...insert);
    } else {
      edits.push({ from: at, to: end, insert });
    }
    x = fromX;
    y = fromY;
  }
  return edits.reverse();
}

/**
 * Where in the other text goes what `edit` puts in: beside the nearest token that is left there, the one before it if both
 * are as near. The beginning of the text is always there, but a token that is replaced is the better place.
 */
function placeFor(edit: TokenEdit, place: readonly number[]): number {
  let before = edit.from - 1;
  while (before >= 0 && place[before] < 0) before -= 1;
  let after = edit.from;
  while (after < place.length && place[after] < 0) after += 1;
  const nearer = after - edit.to < edit.from - 1 - before;
  const replaced = before < 0 && after < edit.to;
  if (after < place.length && (nearer || replaced)) return place[after];
  return before < 0 ? 0 : place[before] + 1;
}

/**
 * Takes the change from `base` to `mine` over into `theirs`: what I put in is put in, what I took out is
 * taken out where it still stands, and nothing of theirs is touched.
 */
export function carryOver(
  base: readonly string[],
  mine: readonly string[],
  theirs: readonly string[],
): string[] {
  /** For each token of `base` its place in `theirs`, or -1. */
  const place = new Array<number>(base.length).fill(-1);
  let shift = 0;
  let at = 0;
  for (const edit of [
    ...diffTokens(base, theirs),
    { from: base.length, to: base.length, insert: [] },
  ]) {
    for (; at < edit.from; at += 1) place[at] = at + shift;
    at = edit.to;
    shift += edit.insert.length - (edit.to - edit.from);
  }
  const gone = new Set<number>();
  const added = new Map<number, string[]>();
  for (const edit of diffTokens(base, mine)) {
    for (let i = edit.from; i < edit.to; i += 1) if (place[i] >= 0) gone.add(place[i]);
    if (edit.insert.length === 0) continue;
    const to = placeFor(edit, place);
    added.set(to, [...(added.get(to) ?? []), ...edit.insert]);
  }
  const out: string[] = [];
  for (let i = 0; i <= theirs.length; i += 1) {
    for (const token of added.get(i) ?? []) out.push(token);
    if (i < theirs.length && !gone.has(i)) out.push(theirs[i]);
  }
  return out;
}
