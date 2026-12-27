/**
 * Test only: how much work a piece of Keeperbook's code does, counted and not timed, so that the answer is the same on a busy
 * machine. Counted is
 *  - each time a block of our own code runs: a call, a turn of a loop, a branch (V8's own exact counts),
 *  - each step of a regular expression, those of its searching back as well ({@link stepsOf}),
 *  - each letter a search in a text looks at, and each entry a copy or a walk through a list takes.
 *
 * Import it before the code that is counted runs for the first time: V8 counts blocks only in what it reads from then on.
 */
import { Session } from "node:inspector";
import { expect } from "vitest";
import { stepsOf } from "./counted-regexp";

const OURS = "/src/lib/keeperbook/";
const session = new Session();
session.connect();

interface Range {
  readonly count: number;
}
interface Coverage {
  readonly result: readonly {
    readonly url: string;
    readonly functions: readonly { readonly ranges: readonly Range[] }[];
  }[];
}

/** Within one thread the answer is there before `post` comes back. */
function ask(method: string, params: object = {}): unknown {
  let answer: { readonly result?: unknown } | null = null;
  session.post(method, params, (error, result) => {
    if (error !== null) throw new Error(`${method}: ${error.message}`);
    answer = { result };
  });
  if (answer === null) throw new Error(`${method}: no answer`);
  return (answer as { readonly result?: unknown }).result;
}

ask("Profiler.enable");
ask("Profiler.startPreciseCoverage", { callCount: true, detailed: true });

/** Blocks that ran since the last call. */
function blocks(): number {
  let sum = 0;
  for (const { url, functions } of (ask("Profiler.takePreciseCoverage") as Coverage).result) {
    if (!url.includes(OURS) || url.includes("/counted-")) continue;
    for (const { ranges } of functions) for (const { count } of ranges) sum += count;
  }
  return sum;
}

// biome-ignore lint/suspicious/noExplicitAny: built-in functions of every shape
type Native = (this: any, ...args: any[]) => any;

/** What the built-in functions do that go through a whole text or list: how much, from what they got and gave. */
const LETTERS = (text: string, [part, from]: unknown[], at: number) =>
  at >= 0 ? at - (Number(from) || 0) + String(part).length : text.length - (Number(from) || 0);
const { indexOf } = String.prototype;
const HOLDS = (text: string, args: [string, number?]) =>
  LETTERS(text, args, Reflect.apply(indexOf, text, args));
const BACKWARDS = (text: string, [, from]: unknown[], at: unknown) =>
  Math.min(text.length, Number(from ?? text.length)) - Math.max(0, Number(at));
const ENTRIES = (list: { readonly length: number }) => list.length;
const SIZE = (list: { readonly size: number }) => list.size;
const GIVEN = (_list: unknown, _args: unknown[], out: { readonly length: number }) => out.length;

const COUNTED: readonly (readonly [
  object,
  PropertyKey,
  (it: never, args: never, out: never) => number,
])[] = [
  [String.prototype, "indexOf", LETTERS],
  [String.prototype, "includes", HOLDS],
  [String.prototype, "lastIndexOf", BACKWARDS],
  [Array.prototype, Symbol.iterator, ENTRIES],
  [Array.prototype, "indexOf", ENTRIES],
  [Array.prototype, "includes", ENTRIES],
  [Array.prototype, "join", ENTRIES],
  [Array.prototype, "slice", GIVEN],
  [Array.prototype, "concat", GIVEN],
  [Array.prototype, "splice", ENTRIES],
  [Array.prototype, "unshift", ENTRIES],
  [Map.prototype, Symbol.iterator, SIZE],
  [Set.prototype, Symbol.iterator, SIZE],
];

/** The work `run` does. The same call gives the same number, whatever else the machine does. */
export function workOf(run: () => void): number {
  let native = 0;
  /** The counting uses the same built-in functions; that is no work of `run`. */
  let counting = false;
  const own: [object, PropertyKey, PropertyDescriptor][] = [];
  const replace = (on: object, name: PropertyKey, by: (was: Native) => Native) => {
    const descriptor = Object.getOwnPropertyDescriptor(on, name);
    if (descriptor === undefined) throw new Error(`no ${String(name)}`);
    own.push([on, name, descriptor]);
    Object.defineProperty(on, name, { ...descriptor, value: by(descriptor.value as Native) });
  };
  blocks();
  try {
    for (const [on, name, much] of COUNTED) {
      replace(on, name, (was) => {
        return function (...args) {
          const out = Reflect.apply(was, this, args);
          if (!counting) native += (much as Native)(this, args, out);
          return out;
        };
      });
    }
    // Every other way to use a regular expression goes through this one (`test`, `matchAll`, `replace`, `split`, ...).
    replace(RegExp.prototype, "exec", (was) => {
      return function (text) {
        const from = this.global || this.sticky ? this.lastIndex : 0;
        const found = Reflect.apply(was, this, [text]);
        if (counting) return found;
        counting = true;
        try {
          native += stepsOf(this, String(text), from, found);
        } finally {
          counting = false;
        }
        return found;
      };
    });
    run();
  } finally {
    for (const [on, name, descriptor] of own.reverse()) Object.defineProperty(on, name, descriptor);
  }
  return blocks() + native;
}

/**
 * How many times more work `large` does than `small`, where it gets four times as much: 4 when the work grows with what there is
 * to do, 16 when it grows with the square of it.
 */
export function growth(small: () => void, large: () => void): number {
  return workOf(large) / workOf(small);
}

/** The reader takes up to 200 attributes behind one id, which a short text does not reach: that alone makes 4 to 5.3. */
export const MOST_GROWTH = 6;

/** Proves that the work of `run` grows with the length of what it gets and not with its square. */
export function growsWithLength(run: (text: string) => void, part: string, lead = ""): void {
  const [small, large] = [4_000, 16_000].map((size) => lead + part.repeat(size / part.length));
  const times = growth(
    () => run(small),
    () => run(large),
  );
  expect(times, `${JSON.stringify(lead + part)} repeated`).toBeLessThan(MOST_GROWTH);
}
