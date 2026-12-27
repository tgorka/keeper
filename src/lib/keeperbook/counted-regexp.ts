/**
 * Test only: how many steps a regular expression takes on a text. The engine of the browser does not tell, and its searching
 * back is just what makes a hostile text slow; so the expression is run here once more as the language describes it, each step
 * counted. It has to find what the engine found, or the count is worth nothing and the test fails.
 *
 * It knows what Keeperbook's expressions use. Anything else (`\1`, `(?<=`, `(?<name>`, the flags `s`, `u` and `v`) is refused.
 */

type Test = (code: number) => boolean;
type Node =
  | { readonly t: "one"; readonly is: Test }
  | { readonly t: "all"; readonly of: readonly Node[] }
  | { readonly t: "any"; readonly of: readonly Node[] }
  | {
      readonly t: "many";
      readonly of: Node;
      readonly least: number;
      readonly most: number;
      readonly lazy: boolean;
    }
  | { readonly t: "at"; readonly is: (text: string, at: number) => boolean }
  | { readonly t: "ahead"; readonly of: Node; readonly not: boolean };

/** What the machine does one after the other; numbers are places in the program. */
type Step =
  | { readonly t: "one"; readonly is: Test }
  | { readonly t: "at"; readonly is: (text: string, at: number) => boolean }
  | { readonly t: "ahead"; readonly of: readonly Step[]; readonly not: boolean }
  | { t: "try"; first: number; otherwise: number }
  | { t: "go"; to: number }
  | { readonly t: "mark" | "moved"; readonly loop: number }
  /** As many letters as there are, then one less for each way back: `[^"]*`. */
  | { readonly t: "run"; readonly is: Test; readonly least: number; readonly most: number }
  | { readonly t: "found" };

const digit: Test = (c) => c >= 48 && c <= 57;
const wordy: Test = (c) => digit(c) || (c >= 65 && c <= 90) || (c >= 97 && c <= 122) || c === 95;
const blank: Test = (c) => /\s/.test(String.fromCharCode(c));
const lineBreak: Test = (c) => c === 10 || c === 13 || c === 0x2028 || c === 0x2029;
const not =
  (is: Test): Test =>
  (c) =>
    !is(c);
/** The same test, looked up for the letters of a page's file: it is asked for every step. */
const quick = (is: Test): Test => {
  const known = Array.from({ length: 128 }, (_, c) => is(c));
  return (c) => (c < 128 ? known[c] : is(c));
};
const SETS: Readonly<Record<string, Test>> = {
  d: digit,
  D: not(digit),
  w: wordy,
  W: not(wordy),
  s: blank,
  S: not(blank),
};
const SIGNS: Readonly<Record<string, number>> = { n: 10, r: 13, t: 9, f: 12, v: 11, "0": 0 };

function parse({ source, flags }: RegExp): Node {
  if (/[suv]/.test(flags)) throw new Error(`not counted: /${source}/${flags}`);
  const [ignoreCase, multiline] = [flags.includes("i"), flags.includes("m")];
  let at = 0;
  const refuse = (): never => {
    throw new Error(`not counted: ${source.slice(at)} in /${source}/`);
  };
  const eat = (what: string) => {
    if (!source.startsWith(what, at)) return false;
    at += what.length;
    return true;
  };
  const cased = (is: Test): Test => {
    if (!ignoreCase) return is;
    return (c) => {
      const letter = String.fromCharCode(c);
      return (
        is(c) || is(letter.toLowerCase().charCodeAt(0)) || is(letter.toUpperCase().charCodeAt(0))
      );
    };
  };
  const same =
    (code: number): Test =>
    (c) =>
      c === code;
  /** Behind a backslash: a set, or the one letter it stands for. */
  const escaped = (): Test | number => {
    const sign = source[at];
    at += 1;
    if (SETS[sign] !== undefined) return SETS[sign];
    if (sign === "u" || sign === "x") {
      const length = sign === "u" ? 4 : 2;
      at += length;
      return Number.parseInt(source.slice(at - length, at), 16);
    }
    if (SIGNS[sign] !== undefined) return SIGNS[sign];
    if (/[a-zA-Z1-9]/.test(sign)) refuse();
    return sign.charCodeAt(0);
  };
  const set = (): Test => {
    const without = eat("^");
    const parts: Test[] = [];
    const member = (): Test | number => {
      if (eat("\\")) {
        if (eat("b")) return 8;
        return escaped();
      }
      at += 1;
      return source.charCodeAt(at - 1);
    };
    while (!eat("]")) {
      const from = member();
      if (typeof from === "number" && source[at] === "-" && source[at + 1] !== "]") {
        at += 1;
        const to = member();
        if (typeof to !== "number") return refuse();
        parts.push((c) => c >= from && c <= to);
      } else parts.push(typeof from === "number" ? same(from) : from);
    }
    const is = cased((c) => parts.some((part) => part(c)));
    return without ? not(is) : is;
  };
  const atom = (): Node => {
    if (eat("(?:")) return group();
    if (eat("(?=")) return { t: "ahead", of: group(), not: false };
    if (eat("(?!")) return { t: "ahead", of: group(), not: true };
    if (source.startsWith("(?", at)) refuse();
    if (eat("(")) return group();
    if (eat("[")) return { t: "one", is: set() };
    if (eat(".")) return { t: "one", is: not(lineBreak) };
    if (eat("^"))
      return {
        t: "at",
        is: (text, i) => i === 0 || (multiline && lineBreak(text.charCodeAt(i - 1))),
      };
    if (eat("$"))
      return {
        t: "at",
        is: (text, i) => i === text.length || (multiline && lineBreak(text.charCodeAt(i))),
      };
    if (eat("\\b") || eat("\\B")) {
      const edge = source[at - 1] === "b";
      const word = (text: string, i: number) =>
        i >= 0 && i < text.length && wordy(text.charCodeAt(i));
      return { t: "at", is: (text, i) => (word(text, i - 1) !== word(text, i)) === edge };
    }
    if (eat("\\")) {
      const one = escaped();
      return { t: "one", is: cased(typeof one === "number" ? same(one) : one) };
    }
    at += 1;
    return { t: "one", is: cased(same(source.charCodeAt(at - 1))) };
  };
  const counted = (of: Node): Node => {
    let [least, most] = [1, 1];
    const braces = /^\{(\d+)(,?)(\d*)\}/.exec(source.slice(at));
    if (eat("*")) [least, most] = [0, Number.POSITIVE_INFINITY];
    else if (eat("+")) most = Number.POSITIVE_INFINITY;
    else if (eat("?")) least = 0;
    else if (braces !== null) {
      at += braces[0].length;
      least = Number(braces[1]);
      most =
        braces[2] === "" ? least : braces[3] === "" ? Number.POSITIVE_INFINITY : Number(braces[3]);
    } else return of;
    return { t: "many", of, least, most, lazy: eat("?") };
  };
  /** Up to the bracket that closes it, or to the end. */
  const group = (): Node => {
    const ways: Node[] = [];
    let all: Node[] = [];
    while (at < source.length && !source.startsWith(")", at)) {
      if (eat("|")) {
        ways.push({ t: "all", of: all });
        all = [];
      } else all.push(counted(atom()));
    }
    at += 1;
    ways.push({ t: "all", of: all });
    return ways.length === 1 ? ways[0] : { t: "any", of: ways };
  };
  return group();
}

/** Whether it takes a letter whenever it fits. */
function takes(node: Node): boolean {
  if (node.t === "one") return true;
  if (node.t === "all") return node.of.some(takes);
  if (node.t === "any") return node.of.every(takes);
  return node.t === "many" && node.least > 0 && takes(node.of);
}

function programOf(node: Node): Step[] {
  const out: Step[] = [];
  let loops = 0;
  const write = (it: Node): void => {
    if (it.t === "one") out.push({ t: "one", is: quick(it.is) });
    else if (it.t === "at") out.push(it);
    else if (it.t === "ahead") out.push({ t: "ahead", of: programOf(it.of), not: it.not });
    else if (it.t === "all") it.of.forEach(write);
    else if (it.t === "any") {
      const ends: { t: "go"; to: number }[] = [];
      const last = it.of[it.of.length - 1];
      for (const way of it.of.slice(0, -1)) {
        const fork = { t: "try" as const, first: out.length + 1, otherwise: 0 };
        out.push(fork);
        write(way);
        const end = { t: "go" as const, to: 0 };
        ends.push(end);
        out.push(end);
        fork.otherwise = out.length;
      }
      write(last);
      for (const end of ends) end.to = out.length;
    } else if (it.of.t === "one" && !it.lazy) {
      out.push({ t: "run", is: quick(it.of.is), least: it.least, most: it.most });
    } else {
      for (let i = 0; i < it.least; i += 1) write(it.of);
      const fork = () => {
        const step = { t: "try" as const, first: 0, otherwise: 0 };
        out.push(step);
        const inside = out.length;
        return () => {
          [step.first, step.otherwise] = it.lazy ? [out.length, inside] : [inside, out.length];
        };
      };
      if (it.most === Number.POSITIVE_INFINITY) {
        const begin = out.length;
        const close = fork();
        if (takes(it.of)) write(it.of);
        else {
          // A turn that takes no letter ends the loop.
          const loop = loops;
          loops += 1;
          out.push({ t: "mark", loop });
          write(it.of);
          out.push({ t: "moved", loop });
        }
        out.push({ t: "go", to: begin });
        close();
      } else {
        const closes: (() => void)[] = [];
        for (let i = it.least; i < it.most; i += 1) {
          closes.push(fork());
          write(it.of);
        }
        for (const close of closes) close();
      }
    }
  };
  write(node);
  out.push({ t: "found" });
  return out;
}

/**
 * Where to go on when a way ends: places in the program and in the text, there from the last one back to the first, and the
 * loops as they were. One for all, as they are asked for hundreds of thousands of times; `height` is how much of it counts.
 */
const steps: number[] = [];
const places: number[] = [];
const firsts: number[] = [];
const marks: (readonly number[])[] = [];
let height = 0;
let spent = 0;
const NO_LOOPS: readonly number[] = [];

function goOn(step: number, place: number, first: number, loops: readonly number[]): void {
  steps[height] = step;
  places[height] = place;
  firsts[height] = first;
  marks[height] = loops;
  height += 1;
}

/** Where a match that begins at `from` ends, or -1. `spent` grows by each step. */
function runFrom(program: readonly Step[], text: string, from: number): number {
  const ground = height;
  goOn(0, from, from, NO_LOOPS);
  while (height > ground) {
    const top = height - 1;
    let next = steps[top];
    let at = places[top];
    let loops = marks[top];
    if (at > firsts[top]) places[top] = at - 1;
    else height = top;
    for (;;) {
      spent += 1;
      const step = program[next];
      next += 1;
      if (step.t === "found") {
        height = ground;
        return at;
      }
      if (step.t === "one") {
        if (at >= text.length || !step.is(text.charCodeAt(at))) break;
        at += 1;
      } else if (step.t === "run") {
        const first = at;
        const last = Math.min(text.length, first + step.most);
        while (at < last && step.is(text.charCodeAt(at))) at += 1;
        spent += at - first;
        if (at < first + step.least) break;
        if (at > first + step.least) goOn(next, at - 1, first + step.least, loops);
      } else if (step.t === "at") {
        if (!step.is(text, at)) break;
      } else if (step.t === "ahead") {
        if (runFrom(step.of, text, at) >= 0 === step.not) break;
      } else if (step.t === "try") {
        goOn(step.otherwise, at, at, loops);
        next = step.first;
      } else if (step.t === "go") next = step.to;
      else if (step.t === "mark") {
        const now = loops.slice();
        now[step.loop] = at;
        loops = now;
      } else if (loops[step.loop] === at) break;
    }
  }
  return -1;
}

interface Known {
  readonly program: readonly Step[];
  /** Only at the beginning of the text: the engine does not look for it further on. */
  readonly anchored: boolean;
}
/** Some are written once, some are made anew for each use. */
const byObject = new WeakMap<RegExp, Known>();
const byName = new Map<string, Known>();

function programFor(regexp: RegExp): Known {
  const same = byObject.get(regexp);
  if (same !== undefined) return same;
  const name = String(regexp);
  let known = byName.get(name);
  if (known === undefined) {
    const node = parse(regexp);
    const anchored = regexp.source.startsWith("^") && !regexp.multiline && node.t === "all";
    known = { program: programOf(node), anchored };
    byName.set(name, known);
  }
  byObject.set(regexp, known);
  return known;
}

/** The steps `regexp` takes from `from` on, where the engine `found` what it did. */
export function stepsOf(
  regexp: RegExp,
  text: string,
  from: number,
  found: RegExpExecArray | null,
): number {
  const { program, anchored } = programFor(regexp);
  spent = 0;
  const last = regexp.sticky || anchored ? from : text.length;
  let end = -1;
  let begin = from;
  for (; begin <= last && begin <= text.length; begin += 1) {
    end = runFrom(program, text, begin);
    if (end >= 0) break;
  }
  const same = found === null ? end < 0 : begin === found.index && end === begin + found[0].length;
  if (!same) throw new Error(`counted another match than the engine's: ${String(regexp)}`);
  return spent;
}
