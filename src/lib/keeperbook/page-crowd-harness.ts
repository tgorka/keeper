/**
 * Test only: several people on one page, each with a real `PageModel` over the app's own `CollabDocState`, and a
 * server between them. Everything is drawn from one seed, so a failure can be run again.
 */
import { ChangeSet } from "@codemirror/state";
import { expect } from "vitest";
import {
  CollabDocState,
  changeSetBetweenStrings,
  changeSetToSplices,
  splicesToChangeSet,
} from "@/components/viewers/live/collab-state";
import type { LiveSplice } from "@/components/viewers/live/types";
import { actBetween, type PageAct, replay } from "./acts";
import { looseRanges, newPageText, parsePage, readLines } from "./format";
import { pageSplices } from "./page-diff";
import { createPageModel } from "./page-model";
import { htmlTokens } from "./sanitize";
import { splicesOf } from "./session/page-lines";
import { recovered } from "./session/recover";
import type {
  ImageElement,
  PageChange,
  PageDoc,
  PageElement,
  PageModel,
  PageOp,
  StrokeElement,
  TextElement,
} from "./types";
import { diffTokens } from "./words";

export type Random = () => number;

export function randomFrom(seed: number): Random {
  let a = seed >>> 0;
  return () => {
    a = (a + 0x6d2b79f5) | 0;
    let t = Math.imul(a ^ (a >>> 15), 1 | a);
    t = (t + Math.imul(t ^ (t >>> 7), 61 | t)) ^ t;
    return ((t ^ (t >>> 14)) >>> 0) / 4294967296;
  };
}

/** Something like a written letter: a few joined bends, 200 samples a second, a trembling hand. */
export function letter(random: () => number, height: number) {
  const points: number[] = [];
  const pressure: number[] = [];
  const bends = 2 + Math.floor(random() * 3);
  let x = 0;
  let y = 0;
  let heading = random() * Math.PI * 2;
  let speed = 0;
  const samples = bends * 30;
  const turn = Array.from({ length: bends }, () => (random() - 0.35) * 0.24);
  for (let i = 0; i < samples; i += 1) {
    speed += ((0.6 + 0.4 * Math.sin((i / 30) * Math.PI)) * height * 0.4 - speed) * 0.2;
    heading += turn[Math.floor(i / 30)];
    x += Math.cos(heading) * speed * 0.25;
    y += Math.sin(heading) * speed * 0.25;
    points.push(x + (random() - 0.5) * 0.8, y + (random() - 0.5) * 0.8);
    pressure.push(Math.min(1, i / 8, (samples - i) / 8) * (0.55 + 0.15 * Math.sin(i / 11)));
  }
  return { points, pressure };
}

/**
 * How a late edit is brought up to date. `app`: `CollabDocState` in the window, and a server that keeps the edit as it
 * was made. `core`: the server finds the edit again by comparing texts letter by letter, as
 * `compute_three_way_splices` in keeper's core does. `window`: that server, with the page's own comparison in the window. `page`: both sides compare with {@link pageSplices}.
 */
export type Rebase = "app" | "core" | "window" | "page";

function pageChange(before: string, after: string): ChangeSet {
  const change = ChangeSet.of(pageSplices(before, after), before.length);
  if (splice(before, change) !== after) throw new Error("pageSplices is not the exact change");
  return change;
}

/** The part of `CollabDocState` the simulation uses. */
interface Collab {
  /** Whether the server has all that was done here. */
  readonly isShared?: boolean;
  readonly shadowVersion: number;
  readonly shadow: { readonly length: number };
  viewString(): string;
  recordLocalChange(change: ChangeSet): void;
  takeNextInFlight(
    editId: number,
  ): { readonly editId: number; readonly splices: readonly LiveSplice[] } | null;
  receiveFromCore(version: number, text: string, lastEditId: number): unknown;
  ackInFlight(editId: number, version: number, text: string | null, lastEditId: number): unknown;
}

/** The steps of `CollabDocState`, comparing texts line by line. */
class PageCollab implements Collab {
  shadowVersion: number;
  shadow: string;
  private flying: { readonly editId: number; change: ChangeSet } | null = null;
  private unsent: ChangeSet;

  constructor(text: string, version = 1) {
    this.shadowVersion = version;
    this.shadow = text;
    this.unsent = ChangeSet.empty(text.length);
  }

  get isShared(): boolean {
    return this.flying === null && this.unsent.empty;
  }

  viewString(): string {
    const sent = this.flying === null ? this.shadow : splice(this.shadow, this.flying.change);
    return splice(sent, this.unsent);
  }

  recordLocalChange(change: ChangeSet): void {
    this.unsent = this.unsent.compose(change);
  }

  takeNextInFlight(editId: number) {
    if (this.flying !== null || this.unsent.empty) return null;
    const change = this.unsent;
    this.flying = { editId, change };
    this.unsent = ChangeSet.empty(change.newLength);
    return { editId, splices: changeSetToSplices(change) };
  }

  receiveFromCore(version: number, text: string, lastEditId: number): ChangeSet | null {
    if (version < this.shadowVersion) return null;
    let view: ChangeSet;
    if (this.flying !== null && lastEditId >= this.flying.editId) {
      const seen = pageChange(splice(this.shadow, this.flying.change), text);
      view = seen.map(this.unsent, false);
      this.unsent = this.unsent.map(seen, true);
      this.flying = null;
    } else {
      const seen = pageChange(this.shadow, text);
      if (this.flying === null) {
        view = seen.map(this.unsent, false);
        this.unsent = this.unsent.map(seen, true);
      } else {
        const over = seen.map(this.flying.change, false);
        view = over.map(this.unsent, false);
        this.unsent = this.unsent.map(over, true);
        this.flying.change = this.flying.change.map(seen, true);
      }
    }
    this.shadow = text;
    this.shadowVersion = version;
    return view;
  }

  ackInFlight(editId: number, version: number, text: string | null, lastEditId: number) {
    if (this.flying?.editId !== editId) return null;
    const after = text ?? splice(this.shadow, this.flying.change);
    return this.receiveFromCore(version, after, lastEditId);
  }
}

class Server {
  text: string;
  version = 1;
  readonly lastEdit = new Map<number, number>();
  readonly texts: string[];
  private readonly changes: ChangeSet[] = [];
  private readonly rebase: Rebase;

  constructor(text: string, rebase: Rebase) {
    this.text = text;
    this.texts = [text];
    this.rebase = rebase;
  }

  /** Takes a batch written on version `base`. Answers whether others had written since. */
  take(person: number, editId: number, base: number, change: ChangeSet): boolean {
    const late = base < this.version;
    let mapped = change;
    if (late) {
      const old = this.texts[base - 1];
      if (this.rebase === "core" || this.rebase === "window") {
        const intended = splice(old, change);
        mapped = changeSetBetweenStrings(old, intended).map(
          changeSetBetweenStrings(old, this.text),
          true,
        );
      } else if (this.rebase === "page") {
        mapped = pageChange(old, splice(old, change)).map(pageChange(old, this.text), true);
      } else {
        for (const other of this.changes.slice(base - 1)) mapped = mapped.map(other, true);
      }
    }
    this.text = splice(this.text, mapped);
    this.changes.push(mapped);
    this.texts.push(this.text);
    this.version += 1;
    this.lastEdit.set(person, editId);
    return late;
  }
}

function splice(text: string, change: ChangeSet): string {
  let out = "";
  let at = 0;
  change.iterChanges((from, to, _fromB, _toB, inserted) => {
    out += text.slice(at, from) + inserted.toString();
    at = to;
  });
  return out + text.slice(at);
}

export interface Person {
  readonly index: number;
  /** Another one once the window was killed and the page opened again. */
  model: PageModel;
  collab: Collab;
  /** What this person did and the server has not: the journal, each act with the window that wrote it down. */
  journal: { readonly act: PageAct; readonly by: number }[];
  /** The page before and after each of those acts. */
  steps: { readonly before: PageDoc; readonly after: PageDoc }[];
  /** How many windows of theirs died before this one. */
  window: number;
  editId: number;
  answer: {
    readonly editId: number;
    readonly version: number;
    readonly text: string | null;
  } | null;
  offlineFor: number;
  /** For how long the server has had all of it, in milliseconds. */
  shared: number;
  /** What this person did last. */
  last: string;
}

/**
 * Judges every undo and redo from what really happened: who wrote which version, and what each act did. It asks the model
 * nothing but the page before and after.
 */
class Judge {
  /** Acts of this person, as the page before and after each. */
  private undos: Remembered[] = [];
  private redos: Remembered[] = [];
  private clock = 0;
  private readonly others = new Map<string, number>();
  /** The boxes this person removed, each with the revision it had then. */
  private readonly left = new Map<string, number>();
  private readonly textOf = new WeakMap<PageDoc, string>();
  private page: PageDoc;
  /** Calls in the order they were made: their changes are told in the same order, some of them later. */
  private readonly calls: Call[] = [];

  constructor(
    private readonly person: number,
    private readonly authors: Map<string, Set<number>>,
    private readonly letterOf: ReadonlyMap<string, number>,
    page: PageDoc,
    private readonly acts: Record<string, number>,
    private readonly fail: (message: string) => Error,
  ) {
    this.page = page;
  }

  /** This person is about to act; `vain` is set when nothing came of it. */
  begin(name: string): Call {
    const call: Call = { name: name === "undo" || name === "redo" ? name : "act", vain: false };
    this.calls.push(call);
    return call;
  }

  /** An act that could not be taken back is gone all the same. Whoever removed something that is still theirs gets it back. */
  passVain(page = this.page): void {
    while (this.calls[0]?.vain) {
      const name = this.calls.shift()?.name;
      if (name === "act") continue;
      const act = (name === "undo" ? this.undos : this.redos).pop();
      for (const id of act?.before.elements.keys() ?? []) {
        if (act === undefined || act.after.elements.has(id)) continue;
        if ((this.others.get(id) ?? 0) > act.at || this.othersToo(id)) continue;
        const there = page.elements.get(id);
        throw this.fail(`${name} did not bring ${id} back: ${JSON.stringify(there ?? null)}`);
      }
    }
  }

  /**
   * Whether this is nothing but what others typed into a box while this person removed it. Whoever brings the box back, moves
   * it or gives it another look makes a revision of it.
   */
  private isRest(id: string, it: PageElement | undefined): boolean {
    const removed = this.left.get(id);
    if (removed === undefined || it === undefined) return removed !== undefined;
    return it.rev <= removed + 1 && !this.wroteAnother(it, false);
  }

  /** Whether somebody else changed or removed the box at the same time as this person removed it: then it is theirs too. */
  private othersToo(id: string): boolean {
    const removed = this.left.get(id) ?? Number.POSITIVE_INFINITY;
    return [...this.authors].some(([key, by]) => {
      const [one, rev] = key.split(" ");
      const others = [...by].filter((who) => who !== this.person).length;
      // Two who changed it at once made the same revision of it.
      const isAtOnce = Number(rev) === removed && by.size > 1;
      return one === id && others > 0 && (Number(rev) > removed || isAtOnce);
    });
  }

  /** Whether the box stands on no line of its own: all of it is what others typed while it was removed. */
  private isLeft(doc: PageDoc, id: string): boolean {
    const text = this.textOf.get(doc);
    // A page that was another one already when it was told: then only who made the revision says it.
    if (text === undefined) return !this.authors.has(`${id} ${doc.elements.get(id)?.rev}`);
    return !readLines(text).some(({ tokens }) =>
      tokens.some((token) => token.t === "element" && token.id === id),
    );
  }

  hear(
    { doc, origin, moved }: PageChange,
    now: { readonly doc: PageDoc; readonly text: string },
  ): void {
    if (now.doc === doc) this.textOf.set(doc, now.text);
    const before = this.page;
    this.page = doc;
    if (origin === "remote") {
      this.clock += 1;
      for (const id of new Set([...before.elements.keys(), ...doc.elements.keys()])) {
        const [old, now] = [before.elements.get(id), doc.elements.get(id)];
        if (this.isRest(id, old) && this.isRest(id, now)) {
          if (old !== now) this.others.set(`words ${id}`, this.clock);
          continue;
        }
        const width = Math.min(before.meta.width, doc.meta.width);
        // A row closed under an element is no change of the element.
        const under = old !== undefined && !doc.bands.some((band) => band.id === old.band);
        const same =
          old !== undefined &&
          now !== undefined &&
          (look(old, width) === look(now, width) ||
            (under && old.rev === now.rev && look(old, width, true) === look(now, width, true)));
        const byOthers = now === undefined || this.wroteAnother(now);
        if (!same || (old?.rev !== now?.rev && byOthers)) this.others.set(id, this.clock);
        if (wordsChanged(old, now)) this.others.set(`words ${id}`, this.clock);
      }
      for (const key of META) {
        if (before.meta[key] !== doc.meta[key]) this.others.set(`meta ${key}`, this.clock);
      }
      return;
    }
    for (const [id, element] of doc.elements) {
      const old = before.elements.get(id);
      if (old !== undefined && old.rev === element.rev) continue;
      const key = `${id} ${element.rev}`;
      this.authors.set(key, (this.authors.get(key) ?? new Set()).add(this.person));
    }
    this.passVain(before);
    const name = this.calls.shift()?.name;
    if ((origin === "local") !== (name === "act")) throw this.fail(`${name} was told as ${origin}`);
    for (const [id, it] of before.elements) {
      if (it.type === "text" && !doc.elements.has(id)) this.left.set(id, it.rev);
    }
    for (const id of doc.elements.keys()) if (!before.elements.has(id)) this.left.delete(id);
    if (origin === "local") {
      // The title is the file's name and rescuing loose letters is not an undoable user step.
      if (sameButTitle(before, doc) || moved !== undefined) return;
      this.undos.push({ before, after: doc, at: this.clock });
      this.redos = [];
      return;
    }
    const undo = name === "undo";
    const act = (undo ? this.undos : this.redos).pop();
    if (act === undefined) throw this.fail("something was taken back that was never done");
    this.judge(act, before, doc, undo ? "undo" : "redo");
    (undo ? this.redos : this.undos).push({ before, after: doc, at: this.clock });
  }

  private wroteAnother({ id, rev }: PageElement, unknown = true): boolean {
    const authors = this.authors.get(`${id} ${rev}`);
    if (authors === undefined) return unknown;
    return authors.size !== 1 || !authors.has(this.person);
  }

  private judge(act: Remembered, before: PageDoc, after: PageDoc, name: string): void {
    const since = (key: string) => (this.others.get(key) ?? 0) > act.at;
    const bandsNow = new Set(after.bands.map((band) => band.id));
    for (const id of new Set([...before.elements.keys(), ...after.elements.keys()])) {
      const [old, now] = [before.elements.get(id), after.elements.get(id)];
      const [was, became] = [act.before.elements.get(id), act.after.elements.get(id)];
      const changed = was === undefined ? became !== undefined : was.rev !== became?.rev;
      // Letters of others: only those the act itself had taken or given may go or come.
      const theirs = (it: PageElement | undefined) => this.foreignLetters(it);
      const kept = (
        it: PageElement | undefined,
        a: PageElement | undefined,
        b: PageElement | undefined,
      ) => without(theirs(it), without(theirs(a), theirs(b))).join("");
      const letters = !wordsChanged(old, now) || kept(old, became, was) === kept(now, was, became);
      const isBack = was?.type === "text" && became === undefined && old?.type === "text";
      // A change somebody made as I removed it has the revision of what I left: then it may count as theirs or as mine.
      if (isBack && (!since(id) || wordsChanged(old, now))) {
        this.judgeWhole(name, was, old, now, act.before.meta.width);
        continue;
      }
      // With its last letter goes what was left of a removed box: there was nothing else to see of it. A box itself stays.
      if (old?.type === "text" && now === undefined && this.isLeft(before, id)) {
        if (tookAll(was, became, old.html)) continue;
      }
      this.judgeWords(name, [was, became, old, now], since(`words ${id}`) || since(id));
      if (!changed || since(id)) {
        // Not of this act, or somebody else's by now: it stays to the last field.
        if (old === undefined || now === undefined) {
          throw this.fail(
            `${name} made ${id} ${now === undefined ? "vanish" : "appear"}: ${JSON.stringify({ changed, since: since(id), was: was?.rev, became: became?.rev, old: old?.rev })}`,
          );
        }
        const asBefore =
          was !== undefined && look(was, act.before.meta.width) === look(now, after.meta.width);
        // A page all of whose rows were closed has a place without a name; the first row that comes back is that place.
        // So has what stands above the first row since the rows over it were closed: it counts to whichever is first.
        const onTop = old.band === before.bands[0].id && now.band === after.bands[0].id;
        const nameless = old.band.includes("~") || (onTop && old.y === now.y);
        if (
          // What lay beyond the edge of a narrow page shows at its own place when the page is wide again.
          look(old, before.meta.width, nameless) !== look(now, before.meta.width, nameless) &&
          !(after.meta.width < before.meta.width && asBefore)
        ) {
          throw this.fail(`${name} changed ${id}: ${look(old, 9999)} -> ${look(now, 9999)}`);
        }
        if (!letters) {
          throw this.fail(
            `${name} changed letters of others in ${id}: ${JSON.stringify([was, became, old, now].map((it) => (it?.type === "text" ? it.html : null)))}`,
          );
        }
        continue;
      }
      if (was === undefined && now !== undefined) {
        const written = this.foreignLetters(old).length > 0;
        if (!written && !wordsChanged(became, old))
          throw this.fail(`${name} left ${id}, which is mine`);
      }
      if (was !== undefined && became === undefined) {
        if (now === undefined) throw this.fail(`${name} did not bring ${id} back`);
        const width = act.before.meta.width;
        if (look(was, width, true) !== look(now, width, true)) {
          throw this.fail(
            `${name} brought ${id} back as another: ${look(was, width)} -> ${look(now, width)}`,
          );
        }
      }
      const stuck = wordsChanged(was, became) && !wordsChanged(old, now);
      if (stuck && old !== undefined && now !== undefined) {
        // Look and words of one act go back together or not at all.
        if (look(old, 9999) !== look(now, 9999)) throw this.fail(`${name} took back half of ${id}`);
      } else if (was !== undefined && became !== undefined && now !== undefined) {
        // At its own place: what comes back to a page that somebody has made narrow brings the width it needs.
        const width = act.before.meta.width;
        const level = (it: PageElement) =>
          after.bands.findIndex(({ id }) => id === it.band) * 40 + it.y;
        const gone = !bandsNow.has(was.band) || Math.abs(level(was) - level(now)) < 0.05;
        if (look(was, width, gone) !== look(now, width, gone)) {
          throw this.fail(
            `${name} did not put ${id} back: ${look(was, width)} -> ${look(now, width)}`,
          );
        }
        if (!letters) throw this.fail(`${name} changed letters of others in ${id}`);
      }
    }
    const had = (doc: PageDoc, id: string) => doc.bands.some((band) => band.id === id);
    for (const { id } of before.bands) {
      // A page without rows has one without a name, until there is a real one.
      if (bandsNow.has(id) || id.startsWith("band~")) continue;
      if (had(act.before, id) || !had(act.after, id))
        throw this.fail(`${name} closed row ${id} of others`);
      const left = [...after.elements.keys()].some((it) => before.elements.get(it)?.band === id);
      if (left) throw this.fail(`${name} closed row ${id} with something in it`);
    }
    for (const { id } of after.bands) {
      // In the place of a row without a name comes one with a name of its own.
      const nameless = [...before.bands, ...act.before.bands].some((it) => it.id.includes("~"));
      if (!nameless && !had(before, id) && !(had(act.before, id) && !had(act.after, id))) {
        throw this.fail(`${name} made row ${id} out of nothing`);
      }
    }
    if (before.meta.title !== after.meta.title) throw this.fail(`${name} changed the title`);
    for (const key of META) {
      if (before.meta[key] === after.meta[key]) continue;
      // Made wide again for what came back.
      const wide = key === "width" && before.meta.width < after.meta.width;
      const came = [...after.elements].some(
        ([id, it]) =>
          act.before.elements.has(id) &&
          before.elements.get(id)?.rev !== it.rev &&
          rightOf(it) >= before.meta.width - 10,
      );
      if (wide && came && after.meta.width === act.before.meta.width) continue;
      if (act.before.meta[key] === act.after.meta[key] || since(`meta ${key}`)) {
        throw this.fail(`${name} changed the page's ${key}, which is not of this act`);
      }
      if (after.meta[key] !== act.before.meta[key]) throw this.fail(`${name}: another ${key}`);
    }
  }

  /** Who takes a removal back gets one box: its own look, all it said, and behind a space what others typed meanwhile. */
  private judgeWhole(
    name: string,
    was: TextElement,
    typed: TextElement,
    now: PageElement | undefined,
    width: number,
  ): void {
    const told = JSON.stringify([was, typed, now]);
    if (now?.type !== "text") throw this.fail(`${name} lost what others typed: ${told}`);
    if (look(was, width, true) !== look(now, width, true)) {
      throw this.fail(`${name} brought back another box: ${told}`);
    }
    const all = [`${was.html}${typed.html}`, `${was.html} ${typed.html}`];
    const isApart = /(?:\s|&nbsp;|<br>|^)(?:<[^>]*>)*$/.test(was.html);
    const starts = /^(?:<(?!br)[^>]*>)*(?:\s|&nbsp;|<br>)/.test(typed.html);
    if (now.html !== all[isApart || starts ? 0 : 1]) {
      throw this.fail(`${name} did not put all words together: ${told}`);
    }
    const typedOnce = htmlTokens(now.html).filter((it) => it.charCodeAt(0) >= GLYPHS_FROM);
    if (new Set(typedOnce).size < typedOnce.length) throw this.fail(`${name}: twice in ${told}`);
    this.acts["words put together"] = (this.acts["words put together"] ?? 0) + 1;
  }

  /**
   * The words are either as they were before the undo, or exactly those without this act: the same letters in and out as in
   * the act, between the same neighbours. When nobody else has written in the box, they have to be the latter.
   */
  private judgeWords(
    name: string,
    versions: readonly (PageElement | undefined)[],
    others: boolean,
  ): void {
    const [was, became, old, now] = versions.map((it) => (it?.type === "text" ? it.html : null));
    if (old === null || now === null) return;
    const told = JSON.stringify([was, became, old, now]);
    if (old === now) {
      const free = was !== null && became !== null && was !== became && !others && old === became;
      if (free) throw this.fail(`${name} left words that are mine: ${told}`);
      return;
    }
    if (was === null || became === null || was === became) {
      throw this.fail(`${name} changed words it has nothing to do with: ${told}`);
    }
    if (edits(old, now) !== edits(became, was)) throw this.fail(`${name} mixed words: ${told}`);
  }

  private foreignLetters(element: PageElement | undefined): string[] {
    if (element?.type !== "text") return [];
    return htmlTokens(element.html).filter((it) => {
      const author = this.letterOf.get(it);
      return author !== undefined && author !== this.person;
    });
  }
}

interface Call {
  readonly name: "undo" | "redo" | "act";
  vain: boolean;
}

interface Remembered {
  readonly before: PageDoc;
  readonly after: PageDoc;
  readonly at: number;
}

const META = ["template", "width"] as const;

const sameButTitle = (a: PageDoc, b: PageDoc) =>
  a.bands === b.bands &&
  a.meta.width === b.meta.width &&
  a.meta.template === b.meta.template &&
  a.elements.size === b.elements.size &&
  [...a.elements].every(([id, it]) => b.elements.get(id) === it);

function rightOf(element: PageElement): number {
  if (element.type !== "stroke") return element.x + element.w;
  return element.x + Math.max(...element.points.filter((_, i) => i % 2 === 0)) / 10;
}

/**
 * What turns one text into another. A letter that is put in comes with those beside it: it has to be the same place. For
 * letters that only go it is enough which; of `ab` in `aba` nobody can tell whether `ab` or `ba` went.
 */
function edits(before: string, after: string): string {
  const letters = htmlTokens(before);
  const all = diffTokens(letters, htmlTokens(after));
  if (all.every(({ insert }) => insert.length === 0)) {
    return JSON.stringify(all.flatMap(({ from, to }) => letters.slice(from, to)).sort());
  }
  return JSON.stringify(
    all.map(({ from, to, insert }) =>
      insert.length === 0
        ? letters.slice(from, to).sort()
        : [letters[from - 1] ?? "", letters.slice(from, to), insert, letters[to] ?? ""],
    ),
  );
}

/** What `all` has beyond `some`, one for one. */
function without(all: readonly string[], some: readonly string[]): string[] {
  const left = [...some];
  return all.filter((it) => {
    const at = left.indexOf(it);
    if (at >= 0) left.splice(at, 1);
    return at < 0;
  });
}

/** Whether the act from `was` to `became` put in all letters `left` has. */
function tookAll(was: PageElement | undefined, became: PageElement | undefined, left: string) {
  if (was?.type !== "text" || became?.type !== "text") return false;
  const [had, has, there] = [was.html, became.html, left].map((html) =>
    // A blank alone is nothing to read.
    htmlTokens(html).filter((it) => !/^(?:<.*>|\s|&nbsp;)$/.test(it)),
  );
  const times = (all: readonly string[], letter: string) =>
    all.filter((it) => it === letter).length;
  return there.every((it) => times(has, it) - times(had, it) >= times(there, it));
}

/** Every field of an element but its words and its revision; `width`: on a page that wide. */
function look(element: PageElement, width: number, anyBand = false): string {
  const place = anyBand ? {} : { band: element.band, y: element.y };
  return JSON.stringify({
    ...element,
    rev: 0,
    band: "",
    y: 0,
    html: "",
    ...place,
    x: Math.min(element.x, width - 10),
  });
}

const wordsChanged = (a: PageElement | undefined, b: PageElement | undefined) =>
  a?.type === "text" && b?.type === "text" && a.html !== b.html;

/** A page as one compares it by eye: what lies where, without revisions and whatever the order of its elements. */
export function plain(doc: PageDoc): unknown {
  const level = new Map(doc.bands.map((band, i) => [band.id, i * 40]));
  const all = [...doc.elements.values()].map((it) => ({
    ...it,
    rev: 0,
    band: "",
    y: Math.round(((level.get(it.band) ?? 0) + it.y) * 10) / 10,
  }));
  return {
    meta: doc.meta,
    bands: doc.bands.map((band) => band.id),
    elements: all.sort((a, b) => (a.id < b.id ? -1 : 1)),
  };
}

/** Everything that was ever written, and what somebody took away on purpose. */
interface Ledger {
  readonly versions: Map<string, PageElement[]>;
  readonly removed: Set<string>;
  readonly letters: Map<string, string>;
  readonly removedLetters: Set<string>;
  /** Letters that went with their whole box, each with those who removed it and did not take that back. */
  readonly wentAlong: Map<string, Set<number>>;
  /** Boxes of which a husk was swept: what comes too late for it has no place any more. */
  readonly swept: Set<string>;
  readonly bands: Set<string>;
  readonly closedBands: Set<string>;
}

export interface Outcome {
  readonly people: readonly Person[];
  readonly serverText: string;
  readonly ledger: Ledger;
  readonly acts: Readonly<Record<string, number>>;
  /** Letters that lay loose in the server's text at some time. */
  readonly unseen: ReadonlySet<string>;
}

const GLYPHS_FROM = 0x4e00;

/**
 * Where people are: all over the page, or all at its few text boxes, which they write in and remove again and again; `killed`:
 * there too, while now and then a window dies, and its page is opened again from what the journal kept.
 */
export type Crowd = "page" | "boxes" | "killed";
/** What somebody does in such a crowd, as the numbers {@link play} draws by. */
const AT_BOXES = [
  0, 25, 31, 31, 47, 51, 51, 51, 51, 51, 51, 51, 73, 73, 73, 73, 79, 86, 92, 92, 92, 92,
];

export function play(
  seed: number,
  count: number,
  steps: number,
  rebase: Rebase,
  crowd: Crowd = "page",
): Outcome {
  const random = randomFrom(seed);
  const atBoxes = crowd !== "page";
  const pick = (max: number) => Math.floor(random() * max);
  let ids = 0;
  const newId = () => {
    ids += 1;
    let id = "";
    for (let i = 0; i < 6; i += 1) id += "abcdefghijklmnopqrstuvwxyz0123456789"[pick(36)];
    return `${"abcdef"[pick(6)]}${id}${ids.toString(36).padStart(3, "0")}`;
  };
  const start = newPageText({ title: "Page", template: "dots", bands: 5 }, newId);
  const server = new Server(start, rebase);
  const open = (text: string) => createPageModel(text, { newId });
  const people: Person[] = Array.from({ length: count }, (_, index) => ({
    index,
    model: open(start),
    journal: [],
    steps: [],
    window: 0,
    collab:
      rebase === "page" || rebase === "window"
        ? new PageCollab(start)
        : new CollabDocState(start, 1),
    editId: 0,
    answer: null,
    offlineFor: 0,
    shared: 0,
    last: "",
  }));
  let clock = 0;
  /** When each line of an empty husk was first on anybody's page, on the clock of the room they all sit in. */
  const emptySince = new Map<string, number>();
  const ledger: Ledger = {
    versions: new Map(),
    removed: new Set(),
    letters: new Map(),
    removedLetters: new Set(),
    wentAlong: new Map(),
    swept: new Set(),
    bands: new Set(parsePage(start).bands.map((band) => band.id)),
    closedBands: new Set(),
  };
  const acts: Record<string, number> = {};
  const unseen = new Set<string>();
  let glyphs = 0;
  const authors = new Map<string, Set<number>>();
  const letterOf = new Map<string, number>();
  /** Set while somebody who listens acts in the middle of another act. */
  let depth = 0;
  let nested = 0;

  const say = (message: string) => new Error(`seed=${seed} people=${count} ${rebase}: ${message}`);

  const lettersOf = (doc: PageDoc) => {
    const out = new Map<string, string>();
    for (const element of doc.elements.values()) {
      if (element.type !== "text") continue;
      for (const letter of htmlTokens(element.html)) {
        if (letter.charCodeAt(0) >= GLYPHS_FROM) out.set(letter, element.id);
      }
    }
    return out;
  };

  const drawn: Map<string, PageElement>[] = [];
  const judges: Judge[] = [];
  /** Somebody opens the page: whoever draws it and whoever judges it listens from here on. */
  const sitDown = (person: Person) => {
    const { model, index } = person;
    // Whoever draws knows the page only from what it is told: a copy kept up from the events has to stay equal.
    const copy = new Map(model.doc.elements);
    drawn[index] = copy;
    model.subscribe(({ doc, touched }) => {
      for (const id of touched ?? doc.elements.keys()) {
        const element = doc.elements.get(id);
        if (element === undefined) copy.delete(id);
        else copy.set(id, element);
      }
      if (copy.size !== doc.elements.size) throw say("an element came or went untold");
      for (const [id, element] of doc.elements) {
        if (copy.get(id) !== element) throw say("an element changed untold");
      }
    });
    const judge = new Judge(index, authors, letterOf, model.doc, acts, say);
    judges[index] = judge;
    model.subscribe((change) => judge.hear(change, model));
    let told = model.doc;
    model.subscribe(({ doc, origin, touched, moved, taken }) => {
      if (origin !== "remote") {
        note(index, told, doc);
        if (crowd === "killed") {
          const movedFrom = taken === undefined ? undefined : [...taken.keys()];
          person.journal.push({
            act: actBetween(told, doc, touched, moved, movedFrom),
            by: person.window,
          });
          person.steps.push({ before: told, after: doc });
        }
      }
      told = doc;
      // Now and then whoever hears of a change does something at once, or hears of others at once.
      if (depth > 1 || random() > 0.04) return;
      depth += 1;
      nested += 1;
      sync(person);
      const roll = random();
      if (roll < 0.5) work(person);
      else hear(person);
      depth -= 1;
    });
  };

  /** The page as this person's collaboration knows it, brought up to what the model holds, as the session does it. */
  const sync = (person: Person) => {
    const view = person.collab.viewString();
    if (view !== person.model.text)
      person.collab.recordLocalChange(pageChange(view, person.model.text));
  };

  const note = (person: number, before: PageDoc, after: PageDoc) => {
    for (const [id, element] of after.elements) {
      if (before.elements.get(id) === element) continue;
      const all = ledger.versions.get(id) ?? [];
      all.push(element);
      ledger.versions.set(id, all);
    }
    for (const id of before.elements.keys()) if (!after.elements.has(id)) ledger.removed.add(id);
    const [had, now] = [lettersOf(before), lettersOf(after)];
    for (const [letter, id] of now) {
      ledger.letters.set(letter, id);
      if (!had.has(letter)) ledger.wentAlong.get(letter)?.delete(person);
    }
    for (const [letter, id] of had) {
      if (now.has(letter)) continue;
      if (after.elements.has(id)) ledger.removedLetters.add(letter);
      else {
        const by = ledger.wentAlong.get(letter) ?? new Set();
        ledger.wentAlong.set(letter, by.add(person));
      }
    }
    for (const band of after.bands) ledger.bands.add(band.id);
    const there = new Set(after.bands.map((band) => band.id));
    for (const band of before.bands) if (!there.has(band.id)) ledger.closedBands.add(band.id);
  };

  for (const person of people) sitDown(person);

  const EMPTY_HUSK = /^<div id="([^"]+)" class="u[ "][^\n]*><\/div>$/gm;
  const husksOf = (text: string) =>
    new Map([...text.matchAll(EMPTY_HUSK)].map((m) => [m[0], m[1]]));
  /** What a removed box leaves behind lies there for a minute at least before somebody sweeps it. */
  const noteHusks = (before: string, after: string, _isAlone: boolean) => {
    for (const line of husksOf(after).keys()) {
      if (!emptySince.has(line)) emptySince.set(line, clock);
    }
    for (const id of husksOf(before).values()) {
      if (after.includes(`id="${id}"`)) continue;
      // What was heard in the middle of an act is not told from what the act did.
      ledger.swept.add(id.split(".")[0]);
      acts["husk swept"] = (acts["husk swept"] ?? 0) + 1;
    }
  };

  const act = (person: Person, name: string, run: () => ReturnType<PageModel["apply"]>) => {
    const { text } = person.model;
    const calls = nested;
    const judge = judges[person.index];
    const call = judge.begin(name);
    const splices = run();
    call.vain = splices.length === 0;
    if (splices.length === 0) {
      if (person.model.text !== text && nested === calls) {
        throw say(`${name} changed the text and did not say so`);
      }
      judge.passVain();
      return;
    }
    acts[name] = (acts[name] ?? 0) + 1;
    person.last = name;
    noteHusks(text, person.model.text, nested === calls);
    if (nested > calls) {
      acts.nested = (acts.nested ?? 0) + 1;
      sync(person);
      return;
    }
    const change = ChangeSet.of([...splices], text.length);
    if (splice(text, change) !== person.model.text)
      throw say(`${name}: splices are not the change`);
    person.collab.recordLocalChange(change);
  };

  const see = (person: Person, change: unknown = null) => {
    const text = person.collab.viewString();
    const calls = nested;
    const exact = change instanceof ChangeSet && splice(person.model.text, change) === text;
    person.model.acceptRemote(text, exact ? splicesOf(change) : undefined);
    noteHusks("", person.model.text, true);
    if (person.model.text !== text && nested === calls)
      throw say("the model does not hold the text it was given");
    takeIn(person);
  };

  /** What this window typed into a box that went is put into one of its own, as the session does it at once. */
  const takeIn = (person: Person) => {
    const { model } = person;
    if (model.takeIn === undefined) return;
    const before = model.doc;
    const calls = nested;
    const done = acts["took letters in"] ?? 0;
    act(person, "took letters in", () => model.takeIn?.() ?? []);
    if ((acts["took letters in"] ?? 0) === done || nested > calls) return;
    for (const [id, it] of model.doc.elements) {
      if (before.elements.has(id) || it.type !== "text") continue;
      for (const letter of htmlTokens(it.html)) {
        const by = letterOf.get(letter);
        if (by !== undefined && by !== person.index) tally("took a letter of another");
      }
    }
  };
  const tally = (name: string) => {
    acts[name] = (acts[name] ?? 0) + 1;
  };

  const send = (person: Person) => {
    const base = person.collab.shadowVersion;
    const length = person.collab.shadow.length;
    const batch = person.collab.takeNextInFlight(person.editId + 1);
    if (batch === null) return;
    person.editId = batch.editId;
    const change = splicesToChangeSet(length, batch.splices);
    const late = server.take(person.index, batch.editId, base, change);
    for (const line of readLines(server.text)) {
      for (const [from, to] of looseRanges(line)) {
        for (const letter of line.text.slice(from, to)) {
          if (letter.charCodeAt(0) >= GLYPHS_FROM) unseen.add(letter);
        }
      }
    }
    person.journal = [];
    person.steps = [];
    person.answer = {
      editId: batch.editId,
      version: server.version,
      text: late ? server.text : null,
    };
  };

  /** The window dies with all that was not sent. Opened again, the page has it from the journal, over what the server has now. */
  const seenOf = (it: PageElement | undefined) =>
    it?.type === "text" ? JSON.stringify([it.html, it.ink, it.size]) : "nothing";
  /** A box that nobody else touched comes back as it was when the window died. */
  const comesBack = (person: Person, text: string) => {
    const [now, got] = [parsePage(server.text), parsePage(text)];
    const ids = new Set(
      person.steps.flatMap(({ before, after }) =>
        [...before.elements.keys(), ...after.elements.keys()].filter(
          (id) => before.elements.get(id) !== after.elements.get(id),
        ),
      ),
    );
    for (const id of ids) {
      const mine = person.steps.filter(
        ({ before, after }) => before.elements.get(id) !== after.elements.get(id),
      );
      const [base, last] = [
        mine[0].before.elements.get(id),
        mine[mine.length - 1].after.elements.get(id),
      ];
      if ((base ?? last)?.type !== "text") continue;
      const placeOf = (it: PageElement | undefined) => it && [it.band, it.x, it.y].join();
      if (placeOf(base) !== placeOf(now.elements.get(id))) continue;
      if (seenOf(base) !== seenOf(now.elements.get(id)) || base?.rev !== now.elements.get(id)?.rev)
        continue;
      if (server.text.includes(`id="${id}`) !== (base !== undefined)) continue;
      if (
        mine.some(
          ({ before }, i) =>
            i > 0 &&
            (seenOf(before.elements.get(id)) !== seenOf(mine[i - 1].after.elements.get(id)) ||
              before.elements.get(id)?.rev !== mine[i - 1].after.elements.get(id)?.rev),
        )
      ) {
        // Main's own older fault: a page opened again gives other revisions than its journal has.
        acts["revisions of a page opened again"] =
          (acts["revisions of a page opened again"] ?? 0) + 1;
        continue;
      }
      acts["came back whole"] = (acts["came back whole"] ?? 0) + 1;
      const dump = (globalThis as unknown as { kbDump?: (it: unknown) => void }).kbDump;
      if (seenOf(got.elements.get(id)) !== seenOf(last))
        dump?.({
          id,
          server: server.text,
          journal: person.journal,
          wanted: seenOf(last),
          got: seenOf(got.elements.get(id)),
        });
      if (seenOf(got.elements.get(id)) !== seenOf(last))
        throw say(
          `KIND 1 typed alone, came back as another: ${id} base ${seenOf(base)} died with ${seenOf(last)} got ${seenOf(got.elements.get(id))}`,
        );
    }
  };
  /** A kept page and a file that went on without it, each with what the other lacks: nothing of either is lost. */
  const goesOnWithout = (person: Person) => {
    const from = server.texts[Math.max(0, server.texts.length - 1 - pick(12))];
    const stranger = createPageModel(from, { newId });
    for (let i = 0; i < 1 + pick(3); i += 1) {
      const all = [...stranger.doc.elements.values()].filter(
        (it): it is TextElement => it.type === "text",
      );
      const it = one(all);
      if (it === undefined) break;
      const roll = random();
      if (roll < 0.7) {
        glyphs += 1;
        stranger.apply({
          kind: "text",
          id: it.id,
          html: `${it.html}${String.fromCharCode(GLYPHS_FROM + glyphs)}`,
        });
      } else if (roll < 0.85)
        stranger.apply({ kind: "replace", elements: [{ ...it, ink: "red" }] });
      else stranger.apply({ kind: "remove", ids: [it.id] });
    }
    const page = person.collab.viewString();
    for (const [file, kept] of [
      [stranger.text, page],
      [page, stranger.text],
    ]) {
      const got =
        recovered({ revision: "2", contentId: null, text: file }, [
          {
            head: { handed: [], within: 0, erased: {} },
            text: { text: kept, revision: "1", ahead: true, erased: {} },
            acts: [],
          },
        ] as never)?.text ?? "";
      const there = lettersOf(parsePage(got));
      acts["put together with a kept page"] = (acts["put together with a kept page"] ?? 0) + 1;
      for (const [letter, id] of [...lettersOf(parsePage(file)), ...lettersOf(parsePage(kept))]) {
        if (there.has(letter)) continue;
        const of = (t: string) =>
          JSON.stringify(
            [...parsePage(t).elements.values()]
              .filter((it) => it.id.startsWith(id.slice(0, 10)))
              .map((it) => (it.type === "text" ? [it.id, it.html] : [])),
          );
        throw say(
          `KIND 2 a letter of ${id} is lost between a kept page and the file: ${letter} file ${of(file)} kept ${of(kept)} got ${of(got)}`,
        );
      }
    }
  };

  const kill = (person: Person) => {
    const { journal } = person;
    const text = replay(
      server.text,
      journal.map(({ act }) => act),
      { mayBeThere: () => false, writer: (at) => `${journal[at].by}` },
    );
    comesBack(person, text);
    goesOnWithout(person);
    person.window += 1;
    person.model = open(server.text);
    person.collab = new PageCollab(server.text, server.version);
    Object.assign(person, { answer: null, offlineFor: 0, last: "" });
    sitDown(person);
    const { doc } = person.model;
    person.collab.recordLocalChange(pageChange(server.text, text));
    acts.killed = (acts.killed ?? 0) + 1;
    const calls = nested;
    person.model.acceptRemote(text);
    noteHusks("", person.model.text, true);
    if (nested > calls) sync(person);
    for (const { id, rev } of parsePage(text).elements.values()) {
      if (doc.elements.get(id)?.rev === rev) continue;
      const key = `${id} ${rev}`;
      authors.set(key, (authors.get(key) ?? new Set()).add(person.index));
    }
  };

  const hear = (person: Person) => {
    const { answer } = person;
    // The text itself may come before the answer to one's own edit.
    if (answer !== null && random() < 0.7) {
      person.answer = null;
      see(
        person,
        person.collab.ackInFlight(answer.editId, answer.version, answer.text, answer.editId),
      );
      return;
    }
    const last = server.lastEdit.get(person.index) ?? 0;
    see(person, person.collab.receiveFromCore(server.version, server.text, last));
  };

  const one = <T>(all: readonly T[]): T | undefined => all[pick(all.length)];
  const stroke = (doc: PageDoc): StrokeElement => {
    const points = [0, 0];
    for (let i = 0; i < 2 + pick(6); i += 1) {
      points.push(
        points[points.length - 2] + pick(90) - 30,
        points[points.length - 1] + pick(90) - 40,
      );
    }
    return {
      type: "stroke",
      id: newId(),
      rev: 1,
      band: one(doc.bands)?.id ?? "",
      x: pick(doc.meta.width * 10 - 1000) / 10,
      y: pick(400) / 10,
      kind: random() < 0.15 ? "marker" : "pen",
      ink: one(["ink", "blue", "red"] as const) ?? "ink",
      width: one([2.4, 3.2, 4.1]) ?? 2.4,
      points,
      pressure: random() < 0.7 ? points.slice(points.length / 2).map(() => pick(62) / 61) : null,
    };
  };

  const work = (person: Person) => {
    const { model } = person;
    const { doc } = model;
    const all = [...doc.elements.values()];
    // A few elements are in everybody's hands.
    const hot = random() < 0.6 ? all.slice(0, 4) : all;
    const boxes = all.filter((it): it is TextElement => it.type === "text");
    const box = random() < 0.7 ? boxes[0] : one(boxes);
    const target = atBoxes ? box : one(hot);
    // Whoever took something back often wants it again.
    const again = model.canRedo && random() < 0.35;
    // Who removed a box and sees that others typed in it often wants it back.
    const looks = atBoxes && person.last === "remove";
    const regrets = looks && restsShown(model.text) > 0 && random() < 0.8;
    if (looks && !regrets && random() < 0.6) return;
    const there = regrets ? 92 : boxes.length === 0 && random() < 0.5 ? 25 : (one(AT_BOXES) ?? 0);
    const roll = again ? 99 : atBoxes ? there : pick(100);
    const apply = (name: string, op: PageOp | readonly PageOp[]) =>
      act(person, name, () => model.apply(op));
    if (roll < 22) {
      apply("write", {
        kind: "add",
        elements: Array.from({ length: 1 + pick(2) }, () => stroke(doc)),
      });
    } else if (roll < 25) {
      const image: ImageElement = {
        type: "image",
        id: newId(),
        rev: 1,
        band: one(doc.bands)?.id ?? "",
        x: pick(600),
        y: pick(40),
        w: 200,
        h: 100,
        src: `assets/${pick(99999)}.png`,
        alt: "a picture",
      };
      apply("picture", { kind: "add", elements: [image] });
    } else if (roll < 31 && boxes.length < 4) {
      const text: TextElement = {
        type: "text",
        id: newId(),
        rev: 1,
        band: one(doc.bands)?.id ?? "",
        x: pick(600),
        y: pick(40),
        w: 400,
        ink: "ink",
        size: "body",
        html: "one <b>two</b> &amp; three",
      };
      apply("box", { kind: "add", elements: [text] });
    } else if (roll < 47 && target !== undefined) {
      const far = random() < 0.4;
      const next = {
        ...target,
        // Often to another row and nowhere else, as one drags straight down.
        x: random() < 0.4 ? target.x : pick(doc.meta.width * 10 - 1000) / 10,
        y: far ? pick(2000) / 10 : target.y + (random() < 0.5 ? 0.5 : 40),
      };
      apply("move", { kind: "replace", elements: [next] });
    } else if (roll < 51 && target !== undefined && target.type !== "image") {
      const ink = one(["ink", "green", "teal"] as const) ?? "ink";
      apply("recolour", { kind: "replace", elements: [{ ...target, ink }] });
    } else if (roll < 73 && box !== undefined) {
      const letters = htmlTokens(box.html);
      const at = random() < 0.5 ? letters.length : pick(letters.length + 1);
      const kind = random();
      const from = pick(letters.length);
      if (kind < 0.12) {
        if (letters[from]?.startsWith("<") !== true) letters.splice(from, 1);
      } else if (kind < 0.4) {
        // Over what stands there, often what was written last: "at 10" becomes "at 11".
        const last = random() < 0.5 ? letters.length - 1 : from;
        const glyph = String.fromCharCode(GLYPHS_FROM + glyphs);
        if (letters[last]?.startsWith("<") === false) {
          letterOf.set(glyph, person.index);
          glyphs += 1;
          letters.splice(last, 1, ...(random() < 0.3 ? [glyph, "e"] : [glyph]));
        }
      } else if (atBoxes && kind < 0.8 && !letters.some((it) => letterOf.has(it))) {
        // The same words once more.
        letters.push(" ", ...letters);
      } else if (crowd === "killed" && kind < 0.55) {
        const first = htmlTokens(box.html).indexOf(" ");
        const word = first > 0 ? letters.slice(0, first + 1) : [];
        // A letter that stands for whoever wrote it is typed once only.
        const html =
          (word.length > 0 &&
          !word.some(
            (it) => letterOf.has(it) || it.startsWith("<") || it.charCodeAt(0) >= GLYPHS_FROM,
          )
            ? word.join("")
            : "one ") + box.html;
        acts["same words in front"] = (acts["same words in front"] ?? 0) + 1;
        if (random() < 0.5) apply("type", { kind: "text", id: box.id, html });
        else
          apply("type", {
            kind: "replace",
            elements: [{ ...box, html, ink: one(["green", "teal", "red"] as const) ?? "ink" }],
          });
        return;
      } else if (kind < 0.46) {
        // Around a word of the box, whoever wrote it.
        const first = letters.findIndex((it, i) => i >= from && !it.startsWith("<"));
        if (first >= 0) letters.splice(first, 1, "<i>", letters[first], "</i>");
      } else {
        for (let i = 0; i < 1 + pick(3); i += 1) {
          const glyph = String.fromCharCode(GLYPHS_FROM + glyphs);
          letterOf.set(glyph, person.index);
          letters.splice(at + i, 0, glyph);
          glyphs += 1;
        }
      }
      apply("type", { kind: "text", id: box.id, html: letters.join("") });
    } else if (roll < 77 && target !== undefined) {
      apply("remove", { kind: "remove", ids: [target.id] });
    } else if (roll < 79 && target?.type === "stroke") {
      apply("erase part", [
        { kind: "remove", ids: [target.id] },
        { kind: "add", elements: [{ ...stroke(doc), band: target.band }] },
      ]);
    } else if (roll < 86) {
      const before = random() < 0.2 ? null : (one(doc.bands)?.id ?? null);
      apply("room", { kind: "room", before, count: 1 + pick(3) });
    } else if (roll < 89) {
      const bands = doc.bands.filter(() => random() < 0.4).map((band) => band.id);
      apply("close", { kind: "close", bands });
    } else if (roll < 92) {
      const wide = doc.meta.width > 1200;
      const kind = pick(4);
      if (kind === 0) {
        const template = one(["dots", "ruled", "grid"] as const) ?? "dots";
        apply("template", { kind: "meta", meta: { template } });
      } else if (kind === 1) {
        apply("title", { kind: "meta", meta: { title: `Page ${pick(5)}` } });
      } else if (kind === 2 && !wide) {
        // Ink that needs the wider page comes with it.
        apply("wide ink", [
          { kind: "meta", meta: { width: 2400 } },
          { kind: "add", elements: [{ ...stroke(doc), x: 1300 + pick(900) }] },
        ]);
      } else {
        apply("width", { kind: "meta", meta: { width: wide ? 1200 : 2400 } });
      }
    } else if (roll < 98) {
      const before = plain(model.doc);
      const calls = nested;
      const done = acts.undo ?? 0;
      act(person, "undo", () => model.undo());
      if ((acts.undo ?? 0) > done && random() < 0.4) {
        act(person, "redo", () => model.redo());
        // What stands above the first row counts to the row undo brings back there, so redo leaves that row: one empty
        // row more, and nothing lost. Two people closing the top rows while one writes there is what it takes.
        const stray = /<main[^>]*>\n(?!<section|<\/main)/.test(model.text);
        if (stray) acts["with strays"] = (acts["with strays"] ?? 0) + 1;
        if (nested === calls && !stray) {
          acts["there and back"] = (acts["there and back"] ?? 0) + 1;
          if (JSON.stringify(plain(model.doc)) !== JSON.stringify(before)) {
            throw say(
              `undo and redo give another page:\n${JSON.stringify(before)}\n${JSON.stringify(plain(model.doc))}`,
            );
          }
        }
      }
    } else {
      act(person, "redo", () => model.redo());
    }
  };

  for (let step = 0; step < steps; step += 1) {
    // A page is written on for some minutes: long enough for a husk to be swept, and for most to be found.
    const passed = pick(atBoxes ? 15_000 : 6_000);
    clock += passed;
    for (const it of people) if (it.offlineFor === 0 && it.collab.isShared) it.shared += passed;
    const person = people[pick(count)];
    if (crowd === "killed" && person.journal.length > 0 && random() < 0.08) kill(person);
    const roll = random();
    if (person.offlineFor > 0) person.offlineFor -= 1;
    else if (roll < 0.02) person.offlineFor = 3 + pick(12);
    if (roll < 0.55) work(person);
    else if (person.offlineFor > 0) continue;
    else if (roll < 0.78) send(person);
    else hear(person);
  }
  // Everybody comes back and hears everything.
  for (let round = 0; round < 60; round += 1) {
    for (const person of people) {
      send(person);
      hear(person);
      hear(person);
    }
  }
  if (drawn.some((copy, i) => copy.size !== people[i].model.doc.elements.size)) throw say("untold");
  if (restsShown(server.text) > 0) acts["typed into a removed box"] = 1;
  return { people, serverText: server.text, ledger, acts, unseen };
}

/** Plays `runs` pages through and proves that nobody lost anything and all see the same page. */
export function prove(
  people: number,
  firstSeed: number,
  runs: number,
  steps: number,
  crowd: Crowd = "page",
): void {
  const acts: Record<string, number> = {};
  for (let seed = firstSeed; seed < firstSeed + runs; seed += 1) {
    const outcome = play(seed, people, steps, "page", crowd);
    const say = `seed=${seed} people=${people} steps=${steps} ${crowd}`;
    expect(losses(outcome, "page"), say).toEqual([]);
    const fresh = parsePage(outcome.serverText);
    for (const { model } of outcome.people) {
      expect(model.doc, say).toEqual(fresh);
      expect([...model.doc.elements.keys()], say).toEqual([...fresh.elements.keys()]);
    }
    for (const [name, times] of Object.entries(outcome.acts)) {
      acts[name] = (acts[name] ?? 0) + times;
    }
  }
  // The run is worth something only if every kind of act took part, often.
  for (const name of crowd === "page" ? ALL_OVER : THERE) {
    expect(acts[name] ?? 0, name).toBeGreaterThan(runs / (crowd === "page" ? 6 : 10));
  }
  // It takes three things at once, and is counted by itself.
  if (crowd !== "page") expect(acts["words put together"] ?? 0).toBeGreaterThan(runs / 50);
}

const EVERYWHERE = ["write", "move", "type", "room", "close", "undo", "redo", "remove", "box"];
const ALL_OVER = [...EVERYWHERE, "width", "wide ink", "nested", "there and back"];
const THERE = [...EVERYWHERE, "nested", "there and back", "typed into a removed box", "husk swept"];

/** How many boxes the page shows of which nothing but what was typed while they went is left. */
function restsShown(text: string): number {
  const { elements } = parsePage(text);
  const tokens = readLines(text).flatMap((line) => line.tokens);
  const boxes = new Set(tokens.flatMap((it) => (it.t === "element" ? [it.id] : [])));
  return [...elements.keys()].filter((id) => !boxes.has(id)).length;
}

/** The letters nobody took away. */
const stillWritten = ({ letters, removedLetters, wentAlong }: Ledger): string[] =>
  [...letters.keys()].filter(
    (letter) => !removedLetters.has(letter) && (wentAlong.get(letter)?.size ?? 0) === 0,
  );

export interface Fate {
  shown: number;
  /** In the file, not on the page: the page says that it cannot show something. */
  loose: number;
  /** In a box, and loose as well. */
  both: number;
  twice: number;
  missing: number;
}

/** What became of the letters that were typed into a box somebody removed without having seen them. */
export function fates({ serverText, ledger, unseen }: Outcome): Fate {
  const out: Fate = { shown: 0, loose: 0, both: 0, twice: 0, missing: 0 };
  const doc = parsePage(serverText);
  const words = [...doc.elements.values()]
    .map((it) => (it.type === "text" ? it.html : ""))
    .join("");
  const loose = readLines(serverText)
    .flatMap((line) => looseRanges(line).map(([from, to]) => line.text.slice(from, to)))
    .join("");
  for (const letter of stillWritten(ledger)) {
    if (!unseen.has(letter)) continue;
    const times = words.split(letter).length - 1;
    const lies = loose.includes(letter);
    if (times > 1) out.twice += 1;
    else if (times === 1) out[lies ? "both" : "shown"] += 1;
    else out[lies ? "loose" : "missing"] += 1;
  }
  return out;
}

/** What is wrong at the end, in words; `[]` when nobody lost anything. */
export function losses(outcome: Outcome, rebase: Rebase): string[] {
  const { people, serverText, ledger } = outcome;
  const out: string[] = [];
  const doc = parsePage(serverText);
  for (const { index, model } of people) {
    if (model.text !== serverText) out.push(`person ${index} has another text`);
  }
  for (const [id, versions] of ledger.versions) {
    if (ledger.removed.has(id)) continue;
    const element = doc.elements.get(id);
    if (element === undefined) {
      out.push(`${versions[0].type} ${id} is lost`);
    } else if (
      rebase === "page" &&
      element.type !== "text" &&
      !versions.some((it) => same(it, element, doc.meta.width, outcome.acts.killed !== undefined))
    ) {
      out.push(`${element.type} ${id} is as nobody left it`);
    } else if (element.type === "stroke" && !versions.some((it) => sameShape(it, element))) {
      out.push(`stroke ${id} has another shape`);
    }
  }
  const words = [...doc.elements.values()]
    .map((it) => (it.type === "text" ? it.html : ""))
    .join("");
  const lines = readLines(serverText);
  for (const letter of stillWritten(ledger)) {
    const id = ledger.letters.get(letter) ?? "";
    const removed = ledger.removed.has(id);
    const times = words.split(letter).length - 1;
    if (times === 1 || (removed && rebase !== "page")) continue;
    // It came later than a minute after the removal: it lies loose in the file, and the page says so.
    const loose = lines.some(
      (it) =>
        it.unread && looseRanges(it).some(([from, to]) => it.text.slice(from, to).includes(letter)),
    );
    if (times === 0 && loose && doc.unread.size > 0) continue;
    // Who removes a box takes what they saw. What somebody typed into it meanwhile is shown, once.
    out.push(`letter ${letter} of ${removed ? "the removed box " : ""}${id} stands ${times} times`);
  }
  if (rebase === "page") {
    // Without an end of its own a band would hold the next one in an ordinary browser.
    let open: string | null = null;
    for (const token of lines.flatMap((line) => line.tokens)) {
      if (token.t !== "open" && token.t !== "close") continue;
      if (token.t === "open" && open !== null) out.push(`band ${open} has no end`);
      if (token.t === "close" && open === null) out.push("an end without a band");
      open = token.t === "open" ? token.value : null;
    }
    if (open !== null) out.push(`band ${open} has no end`);
    for (const { unread, text } of lines) {
      if (!unread) continue;
      // Letters of the box as it was made may be typed again: by whoever takes back that they were deleted.
      const loose = text.replace(/<\/?[^<>]*>| (?:class|data-r|style)="[^"<>]*"/g, "").trim();
      const typed = [...text].some((it) => it.charCodeAt(0) >= GLYPHS_FROM);
      if (!typed && !/^(?:[onetwhr ]|&amp;)+$/.test(loose))
        out.push(`told as unread though nobody wrote it: ${text.trim()}`);
    }
  }
  if (rebase === "page") {
    const bands = new Set(doc.bands.map((band) => band.id));
    for (const id of ledger.bands) {
      if (!bands.has(id) && !ledger.closedBands.has(id)) out.push(`band ${id} is lost`);
    }
  }
  return out;
}

const content = (element: PageElement) => JSON.stringify({ ...element, rev: 0, band: "" });
/** `lower`: what the journal brings to a row that is gone stands in the one above, so many rows lower: the same place. */
const same = (a: PageElement, b: PageElement, width: number, lower: boolean) => {
  const y = (it: PageElement) => (lower ? Math.round((((it.y % 40) + 40) % 40) * 10) : it.y);
  return content({ ...a, x: Math.min(a.x, width - 10), y: y(a) }) === content({ ...b, y: y(b) });
};
const sameShape = (a: PageElement, b: StrokeElement) =>
  a.type === "stroke" && a.points.join() === b.points.join();
