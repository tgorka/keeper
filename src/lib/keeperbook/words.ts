/** Differences between two texts cut into tokens, and three texts brought together from them. */

/** Replaces the tokens `from`..`to` of the first text. */
export interface TokenEdit {
  readonly from: number;
  readonly to: number;
  readonly insert: readonly string[];
}

/** Above this many differences the middle is replaced as a whole. */
const MAX_DIFFERENCES = 400;

/** The smallest edits that turn `a` into `b` (Myers), sorted and not touching each other. */
export function diffTokens(a: readonly string[], b: readonly string[]): TokenEdit[] {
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
  return whole;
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
    let before = edit.from - 1;
    while (before >= 0 && place[before] < 0) before -= 1;
    const to = before < 0 ? 0 : place[before] + 1;
    added.set(to, [...(added.get(to) ?? []), ...edit.insert]);
  }
  const out: string[] = [];
  for (let i = 0; i <= theirs.length; i += 1) {
    out.push(...(added.get(i) ?? []));
    if (i < theirs.length && !gone.has(i)) out.push(theirs[i]);
  }
  return out;
}
