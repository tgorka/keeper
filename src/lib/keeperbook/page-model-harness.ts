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
import { newPageText, parsePage } from "./format";
import { pageSplices } from "./page-diff";
import { createPageModel } from "./page-model";
import { htmlTokens } from "./sanitize";
import type {
  ImageElement,
  PageDoc,
  PageElement,
  PageModel,
  PageOp,
  StrokeElement,
  TextElement,
} from "./types";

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
  shadowVersion = 1;
  shadow: string;
  private flying: { readonly editId: number; change: ChangeSet } | null = null;
  private unsent: ChangeSet;

  constructor(text: string) {
    this.shadow = text;
    this.unsent = ChangeSet.empty(text.length);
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

  receiveFromCore(version: number, text: string, lastEditId: number): void {
    if (version < this.shadowVersion) return;
    if (this.flying !== null && lastEditId >= this.flying.editId) {
      const seen = pageChange(splice(this.shadow, this.flying.change), text);
      this.unsent = this.unsent.map(seen, true);
      this.flying = null;
    } else {
      const seen = pageChange(this.shadow, text);
      if (this.flying === null) {
        this.unsent = this.unsent.map(seen, true);
      } else {
        this.unsent = this.unsent.map(seen.map(this.flying.change, false), true);
        this.flying.change = this.flying.change.map(seen, true);
      }
    }
    this.shadow = text;
    this.shadowVersion = version;
  }

  ackInFlight(editId: number, version: number, text: string | null, lastEditId: number): void {
    if (this.flying?.editId !== editId) return;
    this.receiveFromCore(version, text ?? splice(this.shadow, this.flying.change), lastEditId);
  }
}

class Server {
  text: string;
  version = 1;
  readonly lastEdit = new Map<number, number>();
  private readonly texts: string[];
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
  readonly model: PageModel;
  readonly collab: Collab;
  editId: number;
  answer: {
    readonly editId: number;
    readonly version: number;
    readonly text: string | null;
  } | null;
  offlineFor: number;
}

/** Everything that was ever written, and what somebody took away on purpose. */
interface Ledger {
  readonly versions: Map<string, PageElement[]>;
  readonly removed: Set<string>;
  readonly letters: Map<string, string>;
  readonly removedLetters: Set<string>;
  readonly bands: Set<string>;
  readonly closedBands: Set<string>;
}

export interface Outcome {
  readonly people: readonly Person[];
  readonly serverText: string;
  readonly ledger: Ledger;
  readonly acts: Readonly<Record<string, number>>;
}

const GLYPHS_FROM = 0x4e00;

export function play(seed: number, count: number, steps: number, rebase: Rebase): Outcome {
  const random = randomFrom(seed);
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
  const people: Person[] = Array.from({ length: count }, (_, index) => ({
    index,
    model: createPageModel(start, { newId }),
    collab:
      rebase === "page" || rebase === "window"
        ? new PageCollab(start)
        : new CollabDocState(start, 1),
    editId: 0,
    answer: null,
    offlineFor: 0,
  }));
  const ledger: Ledger = {
    versions: new Map(),
    removed: new Set(),
    letters: new Map(),
    removedLetters: new Set(),
    bands: new Set(parsePage(start).bands.map((band) => band.id)),
    closedBands: new Set(),
  };
  const acts: Record<string, number> = {};
  let glyphs = 0;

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

  // Whoever draws knows the page only from what it is told: a copy kept up from the events has to stay equal.
  const drawn = people.map(({ model }) => {
    const copy = new Map(model.doc.elements);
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
    return copy;
  });

  const act = (person: Person, name: string, run: () => ReturnType<PageModel["apply"]>) => {
    const before = person.model.doc;
    const text = person.model.text;
    const splices = run();
    if (splices.length === 0) {
      if (person.model.text !== text) throw say(`${name} changed the text and did not say so`);
      return;
    }
    acts[name] = (acts[name] ?? 0) + 1;
    const change = ChangeSet.of([...splices], text.length);
    if (splice(text, change) !== person.model.text)
      throw say(`${name}: splices are not the change`);
    person.collab.recordLocalChange(change);
    const after = person.model.doc;
    for (const [id, element] of after.elements) {
      if (before.elements.get(id) === element) continue;
      const all = ledger.versions.get(id) ?? [];
      all.push(element);
      ledger.versions.set(id, all);
    }
    for (const id of before.elements.keys()) if (!after.elements.has(id)) ledger.removed.add(id);
    const now = lettersOf(after);
    for (const [letter, id] of now) ledger.letters.set(letter, id);
    for (const letter of lettersOf(before).keys()) {
      if (!now.has(letter)) ledger.removedLetters.add(letter);
    }
    for (const band of after.bands) ledger.bands.add(band.id);
    const there = new Set(after.bands.map((band) => band.id));
    for (const band of before.bands) if (!there.has(band.id)) ledger.closedBands.add(band.id);
  };

  const see = (person: Person) => {
    const text = person.collab.viewString();
    person.model.acceptRemote(text);
    if (person.model.text !== text) throw say("the model does not hold the text it was given");
  };

  const send = (person: Person) => {
    const base = person.collab.shadowVersion;
    const length = person.collab.shadow.length;
    const batch = person.collab.takeNextInFlight(person.editId + 1);
    if (batch === null) return;
    person.editId = batch.editId;
    const change = splicesToChangeSet(length, batch.splices);
    const late = server.take(person.index, batch.editId, base, change);
    person.answer = {
      editId: batch.editId,
      version: server.version,
      text: late ? server.text : null,
    };
  };

  const hear = (person: Person) => {
    const { answer } = person;
    // The text itself may come before the answer to one's own edit.
    if (answer !== null && random() < 0.7) {
      person.answer = null;
      person.collab.ackInFlight(answer.editId, answer.version, answer.text, answer.editId);
    } else {
      person.collab.receiveFromCore(
        server.version,
        server.text,
        server.lastEdit.get(person.index) ?? 0,
      );
    }
    see(person);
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
      x: pick(11000) / 10,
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
    const target = one(hot);
    const boxes = all.filter((it): it is TextElement => it.type === "text");
    const box = random() < 0.7 ? boxes[0] : one(boxes);
    // Whoever took something back often wants it again.
    const roll = model.canRedo && random() < 0.3 ? 99 : pick(100);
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
      const next = { ...target, x: pick(11000) / 10, y: far ? pick(2000) / 10 : target.y + 0.5 };
      apply("move", { kind: "replace", elements: [next] });
    } else if (roll < 51 && target !== undefined && target.type !== "image") {
      const ink = one(["ink", "green", "teal"] as const) ?? "ink";
      apply("recolour", { kind: "replace", elements: [{ ...target, ink }] });
    } else if (roll < 73 && box !== undefined) {
      const letters = htmlTokens(box.html);
      const at = random() < 0.5 ? letters.length : pick(letters.length + 1);
      if (random() < 0.12) {
        const from = pick(letters.length);
        if (letters[from]?.startsWith("<") !== true) letters.splice(from, 1);
      } else {
        for (let i = 0; i < 1 + pick(3); i += 1) {
          letters.splice(at + i, 0, String.fromCharCode(GLYPHS_FROM + glyphs));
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
    } else if (roll < 90) {
      apply("template", {
        kind: "meta",
        meta: { template: one(["dots", "ruled", "grid"] as const) ?? "dots" },
      });
    } else if (roll < 97) {
      act(person, "undo", () => model.undo());
    } else {
      act(person, "redo", () => model.redo());
    }
  };

  for (let step = 0; step < steps; step += 1) {
    const person = people[pick(count)];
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
  return { people, serverText: server.text, ledger, acts };
}

/** Plays `runs` pages through and proves that nobody lost anything and all see the same page. */
export function prove(people: number, firstSeed: number, runs: number, steps: number): void {
  const acts: Record<string, number> = {};
  for (let seed = firstSeed; seed < firstSeed + runs; seed += 1) {
    const outcome = play(seed, people, steps, "page");
    const say = `seed=${seed} people=${people} steps=${steps}`;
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
  for (const name of ["write", "move", "type", "room", "close", "undo", "redo", "remove", "box"]) {
    expect(acts[name], name).toBeGreaterThan(runs / 4);
  }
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
      !versions.some((it) => same(it, element))
    ) {
      out.push(`${element.type} ${id} is as nobody left it`);
    } else if (element.type === "stroke" && !versions.some((it) => sameShape(it, element))) {
      out.push(`stroke ${id} has another shape`);
    }
  }
  const words = [...doc.elements.values()]
    .map((it) => (it.type === "text" ? it.html : ""))
    .join("");
  for (const [letter, id] of ledger.letters) {
    if (ledger.removedLetters.has(letter) || ledger.removed.has(id)) continue;
    const times = words.split(letter).length - 1;
    if (times !== 1) out.push(`letter ${letter} of ${id} stands ${times} times`);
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
const same = (a: PageElement, b: PageElement) => content(a) === content(b);
const sameShape = (a: PageElement, b: StrokeElement) =>
  a.type === "stroke" && a.points.join() === b.points.join();
