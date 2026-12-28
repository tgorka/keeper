/**
 * How many values differ between two saved states of a panel (D-125), told from marks of them and not from
 * the states themselves: a mark is a number made of a value, so what was read once is compared with any other
 * state without being read again, and nothing an agent or a person wrote is held for it.
 *
 * Counted as Rust counts (`keeper-a2ui`'s `Differences`): a value is a scalar or an empty container, a list
 * is compared place by place, and what only one side has counts each value in it. What was typed is no part
 * of it. Long work is done in short pieces, so the window goes on meanwhile.
 */

/** How long one piece of the work may take. */
const PIECE_MS = 6;
/** After how many steps the clock is looked at. */
const LOOK_EVERY = 512;

/** Lets the window draw and hear between two pieces of long work. */
export class Pieces {
  private began = performance.now();

  /** Where a piece has taken its time. */
  async pause(): Promise<void> {
    if (performance.now() - this.began >= PIECE_MS) await this.turn();
  }

  /** Before a piece that cannot be cut. */
  async turn(): Promise<void> {
    await new Promise<void>((resolve) => setTimeout(resolve, 0));
    this.began = performance.now();
  }
}

const SCALAR = 0;
const OBJECT = 1;
const LIST = 2;

/**
 * A value as marks, each value in it before what it holds: `end` is where what it holds ends, `key` says
 * under which name or place it stands, and equal `high` and `low` say that it is the same.
 */
interface Tree {
  readonly kind: Uint8Array;
  readonly key: Float64Array;
  readonly high: Uint32Array;
  readonly low: Uint32Array;
  readonly end: Uint32Array;
}

/** One saved state, as far as another is compared with it. */
export interface StateMarks {
  readonly values: Tree;
  readonly drawing: string;
}

/** Another one each time keeper runs: what an agent writes cannot be made to look like something else. */
const [SEED_HIGH = 0, SEED_LOW = 0] = crypto.getRandomValues(new Uint32Array(2));

const stirred = (value: number): number => {
  let one = Math.imul(value ^ (value >>> 16), 0x85ebca6b);
  one = Math.imul(one ^ (one >>> 13), 0xc2b2ae35);
  return (one ^ (one >>> 16)) >>> 0;
};

/** The two halves of the mark of what was marked last. */
let high = 0;
let low = 0;

function mark(kind: number, text: string): void {
  high = Math.imul(SEED_HIGH ^ kind, 0x01000193);
  low = Math.imul(SEED_LOW ^ text.length, 0x5bd1e995) ^ kind;
  for (let at = 0; at < text.length; at += 1) {
    const unit = text.charCodeAt(at);
    high = Math.imul(high ^ unit, 0x01000193);
    low = Math.imul(low ^ unit, 0x5bd1e995);
  }
  high = stirred(high ^ (low >>> 15));
  low = stirred(low ^ high);
}

/** 53 bits of a mark, as a key. */
const keyOf = (name: string): number => {
  mark(3, name);
  return high * 0x200000 + (low >>> 11);
};

const isBag = (value: unknown): value is Record<string, unknown> =>
  typeof value === "object" && value !== null && !Array.isArray(value);

/** Whether a window tells this number from its neighbours: not a whole one past 2^53, nor what became infinite. */
const isExact = (one: number): boolean =>
  Number.isFinite(one) && (!Number.isInteger(one) || Number.isSafeInteger(one));

interface Open {
  readonly at: number;
  readonly held: Record<string, unknown> | readonly unknown[];
  /** Its names; `null` in a list. */
  readonly names: readonly string[] | null;
  readonly count: number;
  next: number;
  high: number;
  low: number;
}

const roomFor = (size: number): Tree => ({
  kind: new Uint8Array(size),
  key: new Float64Array(size),
  high: new Uint32Array(size),
  low: new Uint32Array(size),
  end: new Uint32Array(size),
});

/** The first `size` of `tree`, in arrays of `room`. */
function moved(tree: Tree, size: number, room: number): Tree {
  const next = roomFor(room);
  next.kind.set(tree.kind.subarray(0, size));
  next.key.set(tree.key.subarray(0, size));
  next.high.set(tree.high.subarray(0, size));
  next.low.set(tree.low.subarray(0, size));
  next.end.set(tree.end.subarray(0, size));
  return next;
}

/** `value` as marks; `null` where one of its numbers is not held exactly. The order of an object's names says nothing. */
async function treeOf(value: unknown, pieces: Pieces): Promise<Tree | null> {
  let tree = roomFor(256);
  let size = 0;
  const open: Open[] = [];
  let exact = true;

  /** Gives the value at `at` its mark, and its part in the mark of what holds it. */
  const marked = (at: number) => {
    tree.high[at] = high;
    tree.low[at] = low;
    tree.end[at] = size;
    const holder = open[open.length - 1];
    if (holder === undefined) return;
    const name = tree.key[at] ?? 0;
    const [front, back] = [(name / 0x200000) >>> 0, name >>> 0];
    // A sum: the same whatever comes first. The place in a list is in it as a name is.
    holder.high = (holder.high + stirred(stirred(front ^ 0x9e3779b9) ^ high)) >>> 0;
    holder.low = (holder.low + stirred(stirred(back ^ 0x7f4a7c15) ^ low)) >>> 0;
  };
  const enter = (one: unknown, under: number) => {
    const at = size;
    if (at === tree.kind.length) tree = moved(tree, size, size * 2);
    size += 1;
    const names = isBag(one) ? Object.keys(one) : null;
    const count = names?.length ?? (Array.isArray(one) ? one.length : 0);
    const kind = names !== null ? OBJECT : Array.isArray(one) ? LIST : SCALAR;
    tree.kind[at] = kind;
    tree.key[at] = under;
    if (count > 0) {
      const held = one as Open["held"];
      open.push({ at, held, names, count, next: 0, high: 0, low: 0 });
      return;
    }
    if (typeof one === "number" && !isExact(one)) exact = false;
    if (kind !== SCALAR) mark(kind === OBJECT ? 4 : 5, "");
    else mark(typeof one === "string" ? 6 : typeof one === "number" ? 7 : 8, String(one));
    marked(at);
  };

  enter(value, 0);
  // Every step counts, also one that only closes a container.
  let steps = 0;
  for (let top = open[open.length - 1]; top !== undefined; top = open[open.length - 1]) {
    steps += 1;
    if (steps % LOOK_EVERY === 0) await pieces.pause();
    if (top.next === top.count) {
      open.pop();
      mark(top.names === null ? 9 : 10, `${top.high}.${top.low}`);
      marked(top.at);
      continue;
    }
    const place = top.next;
    top.next += 1;
    const name = top.names?.[place];
    if (name === undefined) enter((top.held as readonly unknown[])[place], place);
    else enter((top.held as Record<string, unknown>)[name], keyOf(name));
  }
  return exact ? moved(tree, size, size) : null;
}

/**
 * What is compared of a saved state; `null` for what is none, and where it holds a number that a window cannot
 * tell from the next one: nobody could say then that it did not change.
 */
export async function marksOf(
  saved: unknown,
  pieces: Pieces = new Pieces(),
): Promise<StateMarks | null> {
  if (!isBag(saved) || !isBag(saved.state) || !Array.isArray(saved.components)) return null;
  const values = await treeOf(saved.state, pieces);
  if (values === null) return null;
  const drawn = await treeOf([saved.catalog_id ?? null, saved.components], pieces);
  if (drawn === null) return null;
  return { values, drawing: `${drawn.high[0]}.${drawn.low[0]}` };
}

/** The values in what stands at `at`, itself where it holds none. */
function valuesIn({ end }: Tree, at: number): number {
  let count = 0;
  const last = end[at] ?? at + 1;
  for (let one = at; one < last; one += 1) if (end[one] === one + 1) count += 1;
  return count;
}

/** What stands right under `at`. */
function under({ end }: Tree, at: number): number[] {
  const children: number[] = [];
  const last = end[at] ?? 0;
  for (let one = at + 1; one < last; one = end[one] ?? last) children.push(one);
  return children;
}

export interface StateChange {
  /** Each value that was added, removed or changed, once. */
  readonly values: number;
  readonly drawing: boolean;
}

/** What changed from `was` to `now`. */
export async function changeBetween(
  was: StateMarks,
  now: StateMarks,
  pieces: Pieces = new Pieces(),
): Promise<StateChange> {
  const [a, b] = [was.values, now.values];
  let values = 0;
  const pairs: (readonly [number, number])[] = [[0, 0]];
  let looked = 0;
  const look = async () => {
    looked += 1;
    if (looked % LOOK_EVERY === 0) await pieces.pause();
  };
  for (let pair = pairs.pop(); pair !== undefined; pair = pairs.pop()) {
    await look();
    const [i, j] = pair;
    if (a.high[i] === b.high[j] && a.low[i] === b.low[j]) continue;
    if (a.kind[i] !== b.kind[j] || a.kind[i] === SCALAR) {
      values += 1;
      continue;
    }
    const [before, after] = [under(a, i), under(b, j)];
    if (a.kind[i] === LIST) {
      after.forEach((one, place) => {
        const other = before[place];
        if (other === undefined) values += valuesIn(b, one);
        else pairs.push([other, one]);
      });
      for (const one of before.slice(after.length)) values += valuesIn(a, one);
      continue;
    }
    const named = new Map(before.map((one) => [a.key[one], one]));
    for (const one of after) {
      const name = b.key[one];
      const other = named.get(name);
      if (other === undefined) values += valuesIn(b, one);
      else {
        named.delete(name);
        pairs.push([other, one]);
      }
    }
    for (const one of named.values()) values += valuesIn(a, one);
  }
  return { values, drawing: was.drawing !== now.drawing };
}

// ── What was read ───────────────────────────────────────────────────────────────────────────────

/** How many values are held as marks, some 25 bytes each; past that the longest unused go first. */
const MOST_HELD = 2_000_000;

interface Held {
  readonly marks: Promise<StateMarks | null>;
  size: number;
}

/** By what cannot change: a file's content, a kept state's id. */
const held = new Map<string, Held>();

/** What the marks of a file are held by: what it holds, whatever it is called. */
export const fileKey = (file: { id: string; revision: string; contentId: string | null }): string =>
  file.contentId ?? `${file.id}@${file.revision}`;

/** The marks of the state `key`, `read` once; a read that failed is not remembered. */
export function marksHeld(
  key: string,
  read: () => Promise<StateMarks | null>,
): Promise<StateMarks | null> {
  const known = held.get(key);
  if (known !== undefined) {
    // The last used last.
    held.delete(key);
    held.set(key, known);
    return known.marks;
  }
  const one: Held = { marks: read(), size: 0 };
  held.set(key, one);
  one.marks.then(
    (marks) => {
      one.size = marks?.values.end.length ?? 1;
      let sum = 0;
      for (const { size } of held.values()) sum += size;
      for (const [old, { size }] of held) {
        if (sum <= MOST_HELD) break;
        if (old === key) continue;
        held.delete(old);
        sum -= size;
      }
    },
    () => {
      if (held.get(key) === one) held.delete(key);
    },
  );
  return one.marks;
}

/** Test-only: forget what was read. */
export const forgetMarksForTest = (): void => held.clear();
