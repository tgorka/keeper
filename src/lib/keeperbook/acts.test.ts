/** Doing a person's acts again on another text of the page (KB/AD-2, KB/AD-9, INV-1). */
import { describe, expect, it } from "vitest";
import { actBetween, type PageAct, replay, together, without } from "./acts";
import { pageWords, parsePage } from "./format";
import { createPageModel } from "./page-model";
import { randomFrom } from "./page-model-harness";
import { band, page, pid, stroke, strokeElement, words } from "./session/page-fixture";
import type { PageElement, PageModel, PageOp, TextElement } from "./types";
import { carryOver } from "./words";

const red = (text = "red", ...more: string[]) =>
  page([band("b1", words("t", text), ...more), band("b2")]);
const ids = (text: string) => [...parsePage(text).elements.keys()].sort();
const said = (text: string) => pageWords(parsePage(text)).replace(/^Page\n?/, "");

/** A model that writes down what is done to it. */
function writing(text: string) {
  const model = createPageModel(text);
  const acts: PageAct[] = [];
  const did = (what: (model: PageModel) => unknown) => {
    const before = model.doc;
    what(model);
    acts.push(actBetween(before, model.doc, null));
  };
  return { model, acts, did, act: (op: PageOp) => did((one) => one.apply(op)) };
}
const type = (html: string): PageOp => ({ kind: "text", id: pid("t"), html });
const add = (name: string, at = "b1"): PageOp => ({
  kind: "add",
  elements: [strokeElement(name, at)],
});

describe("acts done again", () => {
  it("on the text they were done on give that text, each once however often", () => {
    const mine = writing(red());
    mine.act(add("s1"));
    mine.act(type("red ink"));
    mine.act({ kind: "room", before: pid("b2"), count: 2 });
    mine.act({ kind: "meta", meta: { title: "Tuesday", template: "grid" } });
    const once = replay(red(), mine.acts);
    expect(parsePage(once)).toEqual(parsePage(mine.model.text));
    expect(replay(once, mine.acts)).toBe(once);
    expect(replay(mine.model.text, mine.acts)).toBe(mine.model.text);
  });

  it("on a text that has some of them do the rest, and type no word twice (finding 13)", () => {
    const mine = writing(red());
    mine.act(type("red ink"));
    mine.act(type("red ink pen"));
    expect(said(replay(red("red ink"), mine.acts))).toBe("red ink pen");
    expect(said(replay(red("red ink", stroke("peer")), mine.acts))).toBe("red ink pen");
    expect(said(replay(red("red ink, says Ada"), mine.acts))).toContain(" pen");
    expect(said(replay(red("red ink, says Ada"), mine.acts))).toContain(", says Ada");
    expect(said(replay(red("dark red"), mine.acts))).toBe("dark red ink pen");
  });

  it("know letters that strayed though one of them was typed, taken back and typed again", () => {
    const steps = [
      "one<b>two</b> three",
      "oXne<b>two</b> three",
      "one<b>two</b> three",
      "oXne<b>two</b> three",
      "oXne<b>two</b> threeY",
      "oXnZe<b>two</b> threeY",
    ];
    const mine = writing(red(steps[0]));
    for (const html of steps.slice(1)) mine.act(type(html));
    // Somebody moved the box: what was typed lies side by side where it had stood.
    const moved = createPageModel(red(steps[0]));
    const box = moved.doc.elements.get(pid("t")) as PageElement;
    moved.apply({ kind: "replace", elements: [{ ...box, band: pid("b2") }] });
    const husk = `<div id="${pid("t")}" class="u">`;
    expect(moved.text).toContain(husk);
    const text = moved.text.replace(husk, `${husk}XZY`);
    expect(said(replay(text, mine.acts))).toBe(said(text));
    // One that is not there either is typed once more, and only it and what came after.
    const less = moved.text.replace(husk, `${husk}XY`);
    expect(said(replay(less, mine.acts)).match(/Z/g)).toHaveLength(1);
    expect(said(replay(less, mine.acts)).match(/[XY]/g)).toHaveLength(2);
  });

  it("change a word where it stands, though the one before it was changed meanwhile, and only once", () => {
    const mine = writing(red("下one 上<b>two</b> three"));
    mine.act(type("下one 丏上<b>two</b> three"));
    const theirs = "丐丑下o且ne 上<b>two</b> three丌";
    const once = replay(red(theirs), mine.acts);
    expect(said(once)).toBe(said(red("丐丑下o且ne 丏上<b>two</b> three丌")));
    expect(replay(once, mine.acts)).toBe(once);
  });

  it("put a new word beside the neighbour that still stands", () => {
    const mine = writing(red("one two"));
    mine.act(type("one new two"));
    expect(said(replay(red("bone two"), mine.acts))).toBe("bone new two");
    expect(said(replay(red("one twofold"), mine.acts))).toBe("one new twofold");
    const first = writing(red("two"));
    first.act(type("two2"));
    expect(said(replay(red("one two"), first.acts))).toBe("one two2");
  });

  it("take an undone stroke away again from a text that has it (finding 13)", () => {
    const mine = writing(red());
    mine.act(add("s1"));
    mine.did((model) => model.undo());
    expect(ids(replay(red("red", stroke("s1"), stroke("peer")), mine.acts))).toEqual(
      [pid("peer"), pid("t")].sort(),
    );
    expect(replay(red(), mine.acts)).toBe(red());
  });

  it("remove only the revision the person saw", () => {
    const mine = writing(red("red", stroke("s1")));
    mine.act({ kind: "remove", ids: [pid("s1")] });
    expect(ids(replay(red("red", stroke("s1")), mine.acts))).toEqual([pid("t")]);
    expect(ids(replay(red("red", stroke("s1", 2)), mine.acts))).toContain(pid("s1"));
    const moved = createPageModel(red("red", stroke("s1")));
    moved.apply({ kind: "replace", elements: [strokeElement("s1", "b2")] });
    expect(ids(replay(moved.text, mine.acts))).toContain(pid("s1"));
  });

  it("judge an element as a whole, as undo does: the higher revision, theirs where both are alike", () => {
    const mine = writing(red("red", stroke("s1")));
    const now = mine.model.doc.elements.get(pid("s1")) as PageElement;
    mine.act({ kind: "replace", elements: [{ ...now, ink: "red" } as PageElement] });
    const theirs = createPageModel(red("red", stroke("s1")));
    theirs.apply({ kind: "replace", elements: [strokeElement("s1", "b2")] });
    const kept = () => parsePage(replay(theirs.text, mine.acts)).elements.get(pid("s1"));
    expect(kept()).toMatchObject({ ink: "blue", band: pid("b2"), rev: 2 });
    // Changed once more here it is the newer one, and no part of the other is picked into it.
    const again = mine.model.doc.elements.get(pid("s1")) as PageElement;
    mine.act({ kind: "replace", elements: [{ ...again, ink: "green" } as PageElement] });
    expect(kept()).toMatchObject({ ink: "green", band: pid("b1"), rev: 3 });
    // Removed by them, changed by me: a change beats a removal.
    expect(ids(replay(red(), mine.acts))).toContain(pid("s1"));
  });

  it("put an element whose row is gone where that row was", () => {
    const mine = writing(page([band("b1"), band("b2"), band("b3")]));
    mine.act(add("s1", "b2"));
    const text = replay(page([band("b1"), band("b3")]), mine.acts, {
      rows: mine.model.doc.bands.map(({ id }) => id),
    });
    expect(parsePage(text).elements.get(pid("s1"))?.band).toBe(pid("b3"));
  });

  it("put it there too when nothing but the acts is left to say where the row was", () => {
    const mine = writing(page([band("b1"), band("b2"), band("b3"), band("b4")]));
    mine.act(add("s1", "b3"));
    const bandIn = (...rows: string[]) => {
      const text = replay(page(rows.map((row) => band(row))), mine.acts);
      return parsePage(text).elements.get(pid("s1"))?.band;
    };
    expect(bandIn("b1", "b2", "b4")).toBe(pid("b4"));
    expect(bandIn("b1", "b2", "b3", "b4")).toBe(pid("b3"));
    expect(bandIn("b1", "b2")).toBe(pid("b2"));
  });

  it("know an element by the reader, not by whatever else is called an id (finding 14)", () => {
    const noted = (text: string) => text.replace(/<svg id=/g, '<svg data-id="same" id=');
    const mine = writing(noted(red()));
    mine.act(add("left"));
    const theirs = noted(red("red", stroke("right")));
    expect(ids(replay(theirs, mine.acts))).toEqual([pid("left"), pid("right"), pid("t")].sort());
  });

  it("leave a box that stands on two lines as it is when they do not touch it (finding 15)", () => {
    const twice = (...more: string[]) =>
      page([band("b1", words("t", "alpha"), words("t", "beta"), ...more), band("b2")]);
    const mine = writing(twice());
    mine.act(add("left"));
    const both = replay(twice(stroke("right")), mine.acts);
    expect(said(both)).toBe(said(twice()));
    expect(ids(both)).toEqual([pid("left"), pid("right"), pid("t")].sort());
  });

  it("change no letter they do not have to, with CRLF, a BOM and unread lines", () => {
    const odd = (text: string) => `\uFEFF${text.replace("</main>", "<<torn\n</main>")}`;
    const mine = writing(odd(red()));
    mine.act(add("left"));
    const text = replay(odd(red("red", stroke("right"))), mine.acts);
    expect(text).toContain("<<torn");
    expect(text.startsWith("\uFEFF")).toBe(true);
    const crlf = red("red", stroke("right")).replace(/\n/g, "\r\n");
    expect(ids(replay(crlf, mine.acts))).toContain(pid("left"));
  });

  it("hold for random acts of two people, whatever part arrived already", () => {
    let seed = 20261225;
    const random = (below: number) => {
      seed = (Math.imul(seed, 1664525) + 1013904223) >>> 0;
      return seed % below;
    };
    for (let round = 0; round < 250; round += 1) {
      const start = red("red", stroke("s0"));
      const [mine, theirs] = [writing(start), writing(start)];
      const added: string[] = [];
      for (const [who, name] of [
        [mine, "m"],
        [theirs, "h"],
      ] as const) {
        for (let at = 0; at < 1 + random(5); at += 1) {
          const box = who.model.doc.elements.get(pid("t"));
          const now = box?.type === "text" ? box.html : "";
          const what = random(4);
          if (what === 0) who.act(type(`${now} ${name}${at}`));
          else if (what === 1) who.act({ kind: "room", before: pid("b2"), count: 1 });
          else {
            const id = `${name}${at}`;
            added.push(pid(id));
            who.act(add(id, random(2) === 0 ? "b1" : "b2"));
          }
        }
      }
      const upTo = random(mine.acts.length + 1);
      const arrived = replay(theirs.model.text, mine.acts.slice(0, upTo));
      const all = replay(arrived, mine.acts);
      expect(ids(all), `round ${round}`).toEqual([...added, pid("s0"), pid("t")].sort());
      expect(replay(all, mine.acts), `round ${round}`).toBe(all);
      for (const { model } of [mine, theirs]) {
        for (const word of said(model.text).split(" ")) {
          expect(said(all).split(word), `round ${round}: ${word}`).toHaveLength(2);
        }
      }
    }
  });
});

describe("a box that a merge tore", () => {
  const box = (text: string) => parsePage(text).elements.get(pid("t1"));
  const saidOn = (text: string) => {
    const found = box(text);
    return found?.type === "text" ? found.html.split(" ").filter((it) => it !== "") : [];
  };
  /** The page after a merge took the beginning of the box's line. */
  const torn = (text: string) => {
    const next = text.replace(/<div id="t1[^>]*class="t"[^>]*>[^<]*(?=<\/div>)/, "x");
    expect(box(next)).toBeUndefined();
    return next;
  };

  it("comes back as its writer last had it, whatever others did between the acts, and each word once", () => {
    for (let round = 0; round < 500; round += 1) {
      const random = randomFrom(round);
      const pick = (max: number) => Math.floor(random() * max);
      const model = createPageModel(page([band("b1", words("t1", "a b c d")), band("b2")]));
      const now = () => model.doc.elements.get(pid("t1")) as TextElement;
      const write = (one: PageModel, html: string) =>
        one.apply({ kind: "text", id: pid("t1"), html });
      /** One word comes, goes or becomes another; one that somebody took out may be written again. */
      const change = () => {
        const all = now()
          .html.split(" ")
          .filter((it) => it !== "");
        const free = [..."abcdefghij"].filter((it) => !all.includes(it));
        const [at, what] = [pick(all.length + 1), pick(3)];
        const next = free[pick(free.length)];
        if (what === 0 || all.length < 2) all.splice(at, 0, next);
        else if (what === 1) all.splice(Math.min(at, all.length - 1), 1);
        else all.splice(Math.min(at, all.length - 1), 1, next);
        return all.join(" ");
      };
      const acts: PageAct[] = [];
      for (let i = 0; i < 2 + pick(6); i += 1) {
        for (let k = pick(3); k > 0; k -= 1) {
          const other = createPageModel(model.text);
          write(other, change());
          model.acceptRemote(other.text);
        }
        const before = model.doc;
        if (random() < 0.25) {
          const to = pid(now().band === pid("b1") ? "b2" : "b1");
          model.apply({ kind: "replace", elements: [{ ...now(), band: to, html: change() }] });
        } else write(model, change());
        acts.push(actBetween(before, model.doc, null));
      }
      const came = pick(acts.length + 1);
      const how = {
        isThere: (at: number) => at < came,
        mayBeThere: (at: number) => at < came,
        writer: () => "one",
      };
      const text = replay(torn(model.text), acts, how);
      const why = `round ${round}, ${came} of ${acts.length} came`;
      expect(saidOn(text), why).toEqual(
        now()
          .html.split(" ")
          .filter((it) => it !== ""),
      );
      expect(box(text)?.band, why).toBe(now().band);
      // By now all of them are there, and nothing is done again.
      expect(replay(text, acts, { isThere: () => true }), why).toBe(text);
    }
  });

  it("is brought together as before where two windows wrote on it, or nobody knows who", () => {
    const start = page([band("b1", words("t1", "red ink")), band("b2")]);
    const acts = ["red ink pen", "dark red ink"].map((html) => {
      const model = createPageModel(start);
      const before = model.doc;
      model.apply({ kind: "text", id: pid("t1"), html });
      return actBetween(before, model.doc, null);
    });
    for (const writer of [(at: number) => `window ${at}`, () => "", undefined]) {
      const text = replay(torn(start), acts, { mayBeThere: () => false, writer });
      expect(saidOn(text).sort()).toEqual(["dark", "ink", "pen", "red"]);
    }
  });
});

describe("two texts nobody can order", () => {
  it("keep what only one of them has, words too (findings 11, 12)", () => {
    const file = red("red peer", stroke("outside"));
    const live = red("red", stroke("early"));
    const all = together(file, live);
    expect(ids(all)).toEqual([pid("early"), pid("outside"), pid("t")].sort());
    expect(said(all)).toBe("red peer");
    expect(together(all, live)).toBe(all);
    expect(together(live, live)).toBe(live);
  });

  it("write no letter twice and lose none, whatever part of the typing arrived, among what others type", () => {
    const LETTERS = "aaeeinnrsstt  ";
    const [twice, lost]: [string[], string[]] = [[], []];
    const box = (html: string) => page([band("b1", words("t1", html))]);
    const wordsOf = (text: string) => {
      const found = parsePage(text).elements.get(pid("t1"));
      return found?.type === "text" ? found.html : "";
    };
    for (let round = 0; round < 1_500; round += 1) {
      const random = randomFrom(round);
      const letter = () => LETTERS[Math.floor(random() * LETTERS.length)];
      const some = (count: number) => Array.from({ length: count }, letter).join("");
      const start = `m${some(4 + Math.floor(random() * 20))}m`;
      /** Typed at one place of a text, letter by letter, now and then one taken back. */
      const typing = (from: string, count: number) => {
        const steps: string[] = [from];
        let [text, at, mine] = [from, 1 + Math.floor(random() * (from.length - 1)), 0];
        for (let i = 0; i < count; i += 1) {
          if (mine > 0 && random() < 0.15) {
            text = text.slice(0, at - 1) + text.slice(at);
            at -= 1;
            mine -= 1;
          } else {
            text = text.slice(0, at) + letter() + text.slice(at);
            at += 1;
            mine += 1;
          }
          steps.push(text);
        }
        return steps;
      };
      const mine = typing(start, 1 + Math.floor(random() * 12));
      const theirs = typing(start, Math.floor(random() * 6)).pop() ?? start;
      const onto = (text: string) => carryOver([...start], [...text], [...theirs]).join("");
      const arrived = Math.floor(random() * mine.length);
      const acts = mine.slice(1).map((text, at) => {
        const [was, is] = [mine[at], text].map((html) => parsePage(box(html)));
        return actBetween(was, is, null);
      });
      const why = `round ${round}: ${JSON.stringify({ mine, theirs, arrived })}`;
      const done = wordsOf(replay(box(onto(mine[arrived])), acts));
      const whole = onto(mine[mine.length - 1]);
      const count = (text: string, one: string) => text.split(one).length;
      for (const one of new Set(whole + done)) {
        const [is, was] = [count(done, one), count(whole, one)];
        if (is > was) twice.push(why);
        if (is >= was) continue;
        // Only where the other typed the same letter there: one of the two stands for both.
        expect(count(theirs, one), why).toBeGreaterThan(count(start, one));
        lost.push(why);
      }
    }
    expect(twice).toEqual([]);
    expect(lost.length).toBeLessThan(60);
  });

  it("tell a new word from the letters of its neighbour", () => {
    const box = (html: string) => page([band("b1", words("t1", html))]);
    const steps = ["then we", "the then we"].map((html) => parsePage(box(html)));
    const act = actBetween(steps[0], steps[1], null);
    const wordsOf = (text: string) => pageWords(parsePage(replay(text, [act])));
    // Others wrote what has all its letters, and not the word.
    expect(wordsOf(box("other then we"))).toContain("the other then we");
    expect(wordsOf(box("the other then we"))).toContain("Page\nthe other then we");
  });

  it("know letters again that came to the place a box had stood in", () => {
    const model = createPageModel(page([band("b1", words("t1", "one two")), band("b2")]));
    const box = () => model.doc.elements.get(pid("t1")) as PageElement;
    const typed = (from: string, to: string) => {
      const [was, is] = [from, to].map((html) =>
        parsePage(page([band("b1", words("t1", html)), band("b2")])),
      );
      return actBetween(was, is, null);
    };
    const acts = [typed("one two", "onXe two"), typed("onXe two", "onXYe two")];
    // Somebody moved the box: its old line stays behind, and a letter typed there meanwhile is in that.
    model.apply({ kind: "replace", elements: [{ ...box(), band: pid("b2") }] });
    const husk = `<div id="${pid("t1")}" class="u">`;
    expect(model.text).toContain(husk);
    const wordsOf = (text: string) => pageWords(parsePage(text));
    for (const [came, more] of [
      ["", "XY"],
      ["X", "Y"],
      ["XY", ""],
    ]) {
      const text = model.text.replace(husk, husk + came);
      const done = wordsOf(replay(text, acts));
      for (const letter of "XY") expect(done.split(letter), `${came}+${more}`).toHaveLength(2);
      expect(replay(text, acts) === text).toBe(more === "");
    }
  });

  it("know letters again in the second line of a box that two moved at once", () => {
    const START = "one <b>two</b> &amp; three";
    const moved = (to: string) => {
      const model = createPageModel(page([band("b1", words("t1", START)), band("b2"), band("b3")]));
      const box = model.doc.elements.get(pid("t1")) as PageElement;
      model.apply({ kind: "replace", elements: [{ ...box, band: pid(to) }] });
      return model.text;
    };
    const [mine, theirs] = [moved("b2"), moved("b3")];
    const line = /<div id="t1[^>]*class="t".*<\/div>\n/.exec(theirs)?.[0] ?? "";
    for (let round = 0; round < 200; round += 1) {
      const random = randomFrom(round);
      let next = 0x4e00;
      /** Each letter is typed once, by one of the two, anywhere in the words. */
      const typing = (count: number) => {
        const all = [START];
        for (let i = 0; i < count; i += 1) {
          const letters = all[all.length - 1].match(/<[^>]*>|&amp;|./g) ?? [];
          letters.splice(Math.floor(random() * (letters.length + 1)), 0, String.fromCharCode(next));
          next += 1;
          all.push(letters.join(""));
        }
        return all;
      };
      const [steps, other] = [typing(8), typing(8)];
      const at = (html: string) => mine.replace(START, html);
      const acts = steps
        .slice(1)
        .map((html, i) => actBetween(parsePage(at(steps[i])), parsePage(at(html)), null));
      const came = Math.floor(random() * steps.length);
      const both = at(steps[came]).replace(
        `<section id="${pid("b3")}">\n`,
        (open) => `${open}${line.replace(START, other[8])}`,
      );
      const said = pageWords(parsePage(replay(both, acts)));
      for (let code = 0x4e00; code < next; code += 1) {
        const letter = String.fromCharCode(code);
        expect(said.split(letter).length, `round ${round}, ${came} came: ${said}`).toBe(2);
      }
    }
  });

  it("know letters again where a box with strayed ones was tidied (both as recorded on a real server)", () => {
    const at = (html: string) => page([band("b1", words("t1", html))]);
    const typed = (...steps: string[]) =>
      steps
        .slice(1)
        .map((html, i) => actBetween(parsePage(at(steps[i])), parsePage(at(html)), null));
    const shown = (text: string) => {
      const box = parsePage(text).elements.get(pid("t1"));
      return box?.type === "text" ? box.html : "";
    };
    // Others typed where the box had stood; their letters are in what the acts saw, behind its own words.
    const husk = `<div id="${pid("t1")}" class="u">丅万丂一丁七丄三丌不丏下丐且</div>\n`;
    const first = at("丈丑o与丒ne丕 <b>two</b> &amp; three丆上").replace(
      "</section>",
      `${husk}</section>`,
    );
    const acts = typed(
      "丈o与ne <b>two</b> &amp; three丆上丅万丂一丁七丄三丏下",
      "丈o与ne <b>two</b> &amp; three丆上丅万丂一丁七丄三丏下丐",
      "丈丑o与ne <b>two</b> &amp; three丆上丅万丂一丁七丄三丏下丐",
      "丈丑o与丒ne <b>two</b> &amp; three丆上丅万丂一丁七丄三丏下丐",
    );
    expect(replay(first, acts)).toBe(first);
    // Brought together to one line its letters stand at another place than they were typed at.
    const second = at("下与 on不丂丌上丄万e<b>two</b> &amp; three一七丆三丏丐丑丒");
    const more = typed(
      "one <b>two</b> &amp; three一",
      "one 下<b>two</b> &amp; three一",
      "one 下与<b>two</b> &amp; three一",
    );
    expect(replay(second, more)).toBe(second);
    // One more that had not arrived comes once.
    const late = typed("one 下与<b>two</b> &amp; three一", "one 下与<b>two</b> &amp; three一且");
    expect(shown(replay(second, [...more, ...late])).split("且")).toHaveLength(2);
  });

  it("put a new word beside one that begins alike, never inside it", () => {
    const typed = (from: string, to: string, onto: string) => {
      const [was, is] = [from, to].map((html) => parsePage(page([band("b1", words("t1", html))])));
      const box = parsePage(
        replay(page([band("b1", words("t1", onto))]), [actBetween(was, is, null)]),
      ).elements.get(pid("t1"));
      return box?.type === "text" ? box.html : "";
    };
    expect(typed("red wine", "red wind wine", "red old wine cellar")).toBe(
      "red wind old wine cellar",
    );
    expect(typed("wine", "wind wine", "wine wine")).toBe("wind wine wine");
    // Those it was written between are not there yet, or not any more: it is a word of its own all the same.
    expect(typed("red one two", "red one new two", "red")).toBe("red new");
    // Both typed on in one word: its letters are brought together.
    expect(typed("red", "reds", "bred")).toBe("breds");
  });

  it("join words as words: the one that holds the other, else both", () => {
    const joined = (theirs: string, mine: string) => {
      const box = parsePage(
        together(page([band("b1", words("t1", theirs))]), page([band("b1", words("t1", mine))])),
      ).elements.get(pid("t1"));
      return box?.type === "text" ? box.html : "";
    };
    expect(joined("red pee", "red peer wine")).toBe("red peer wine");
    expect(joined("red peer wine", "red pee")).toBe("red peer wine");
    expect(joined("red cat sits", "red dog sits")).toBe("red cat dog sits");
    expect(joined("cat", "dog")).toBe("cat dog");
    // Its letters stand there in this order, and it is lost all the same.
    expect(joined("red one", "red ocean and me")).toBe("red one ocean and me");
    expect(joined("a", "cat")).toBe("a cat");
    expect(joined("a <b>bold</b> one", "a <b>bold</b> one more")).toBe("a <b>bold</b> one more");
  });

  it("bring back nothing that was seen to go, from either side", () => {
    const [with1, without1] = [page([band("b1", stroke("s1"))]), page([band("b1")])];
    const erased = { [pid("s1")]: 1 };
    expect(together(with1, without1, erased)).toBe(without1);
    expect(together(without1, with1, erased)).toBe(without1);
    expect(without(with1, erased)).toBe(without1);
    // Drawn again by an undo it has another revision.
    const back = page([band("b1", stroke("s1", 2))]);
    expect(together(without1, back, erased)).toBe(back);
    expect(without(back, erased)).toBe(back);
  });

  it("take the higher revision of an element and rows the other lacks", () => {
    const one = page([band("b1", stroke("s1")), band("b2")]);
    const redder = stroke("s1", 3).replace("blue", "red");
    const other = page([band("b1", redder), band("new", stroke("in")), band("b2")]);
    const doc = parsePage(together(one, other));
    expect(doc.elements.get(pid("s1"))).toMatchObject({ ink: "red" });
    expect(doc.bands.map(({ id }) => id)).toEqual(["b1", "new", "b2"].map(pid));
    expect(doc.elements.get(pid("in"))?.band).toBe(pid("new"));
  });
});
