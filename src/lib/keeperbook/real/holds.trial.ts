/**
 * OKR-2 on the real thing: what a live page's document says of itself in its second root, `holds` (`LiveEditInput`). A window
 * numbers its acts; the document names the last one its text has. The rule, asked after everything that can happen to a page:
 * the document says n of a window exactly when its text has that window's acts 1 to n and none after them.
 *
 * It asks the core's operations directly, without the page's session. `KEEPERBOOK_RESTART=1`, by itself, adds the restart.
 */
import { afterAll, describe, expect, it } from "vitest";
import { control, endAll, missing, missingWithout, RealCore, sleep, until } from "./real-core";
import { emptyPage, holds as hasFile } from "./trial";

const LONG = 150_000;
/** A page always follows; `KEEPERBOOK_FOLLOWS=0` shows a core that nobody listens to. */
const FOLLOWS = process.env.KEEPERBOOK_FOLLOWS !== "0";
afterAll(endAll);

interface Told {
  link_state?: string;
  readonly text: string;
  readonly holds?: Record<string, number>;
  readonly opening?: string;
  readonly status: string;
}

let files = 0;
/** One window of one core: its acts are strokes at the head of the first row. */
class Hand {
  done = 0;
  private edits = 0;
  private writer = `w${Math.random().toString(36).slice(2)}`;
  constructor(
    readonly core: RealCore,
    readonly entry: string,
    readonly window: string,
    /** Right behind the first row's opening line; nothing in front of it changes. */
    private readonly from: number,
  ) {}

  /** As a window does: it joins, and follows the page until it leaves or its core is gone. */
  async join(): Promise<Told> {
    const told = await this.ask();
    if (FOLLOWS) {
      const { client, target } = this.core;
      const input = { target, entry_id: this.entry };
      client.watch("files.live_follow", input, { onEvent: () => {} });
    }
    return told;
  }

  private ask(): Promise<Told> {
    this.writer = `w${Math.random().toString(36).slice(2)}`;
    this.edits = 0;
    return this.core.call("files.live_join", { entry_id: this.entry }) as unknown as Promise<Told>;
  }

  /** What a page that joins now is told. */
  async look(): Promise<Told> {
    const told = await this.ask();
    await this.leave(false);
    return told;
  }

  leave(close_if_alone: boolean) {
    return this.core.call("files.live_leave", { entry_id: this.entry, close_if_alone });
  }

  /** The stroke that is act `n`, as keeper writes one. */
  line = (n: number) => {
    const id = `${this.window.slice(0, 3)}${String(n).padStart(7, "0")}`;
    const at = `left:${n * 7}px;top:5px`;
    return `<svg id="${id}" class="s blue" style="${at}"><path d="m0 0 ${n} 30 50-20"/></svg>\n`;
  };

  /** Sends act `n`; whether that is a new one is the caller's to know. */
  send(n: number): Promise<Record<string, unknown>> {
    this.edits += 1;
    return this.core.call("files.live_edit", {
      entry_id: this.entry,
      client_edit_id: this.edits,
      writer: this.writer,
      splices: [{ from: this.from, to: this.from, insert: this.line(n) }],
      holds: { [this.window]: n },
      flush: true,
    });
  }

  async act(): Promise<void> {
    this.done += 1;
    expect((await this.send(this.done)).accepted).toBe(true);
  }

  /** The rule, for this window; how many acts the text has. */
  rule(told: Told): number {
    const says = told.holds?.[this.window] ?? 0;
    const times = Array.from({ length: this.done + 1 }, (_, i) => {
      return told.text.split(this.line(i + 1)).length - 1;
    });
    const has = times.filter((one) => one > 0).length;
    const wanted = times.map((_, i) => (i < says ? 1 : 0));
    expect(times, `${this.window}: the document says ${says}`).toEqual(wanted);
    return has;
  }
}

async function open(...actors: string[]): Promise<Hand[]> {
  const cores = await Promise.all(actors.map((actor) => RealCore.open(actor)));
  files += 1;
  const path = `notes/holds-${Date.now().toString(36)}-${files}.page.html`;
  const text = emptyPage();
  const row = text.indexOf(">\n", text.indexOf("<section ")) + 2;
  const made = await cores[0].put({ drive: "main", path, create: true }, text);
  const entry = String(made.entry_id);
  await Promise.all(cores.map((core) => hasFile(core, entry)));
  const hands = cores.map((core, i) => new Hand(core, entry, `${actors[i]}-window`, row));
  for (const hand of hands) expect((await hand.join()).status).toBe("live");
  return hands;
}

/** Everybody hears the same: every act there is, and the rule holds for each window at each core. */
async function agreed(hands: readonly Hand[], what: string): Promise<Told> {
  let told: Told[] = [];
  await until(`everybody has everything ${what}`, async () => {
    told = await Promise.all(hands.map((hand) => hand.look()));
    return told.every((one) =>
      hands.every((hand) => (one.holds?.[hand.window] ?? 0) === hand.done),
    );
  });
  for (const one of told) {
    for (const hand of hands) expect(hand.rule(one), what).toBe(hand.done);
    expect(one.text).toBe(told[0].text);
  }
  return told[0];
}

describe.skipIf(missing !== null)(
  `what the document holds${missing ? ` (${missing})` : ""}`,
  () => {
    it.concurrent(
      "two write at once; it is saved; an act is sent again",
      async () => {
        const hands = await open("ann", "ben");
        const [ann] = hands;
        for (let i = 0; i < 15; i += 1) await Promise.all(hands.map((hand) => hand.act()));
        const { opening } = await agreed(hands, "after writing at once");
        const saved = await ann.core.call("files.live_checkpoint", { entry_id: ann.entry });
        expect(saved.checkpointed).toBe(true);
        expect((await agreed(hands, "after a save")).opening).toBe(opening);
        // As a page does that never heard the answer.
        await ann.join();
        await ann.send(ann.done);
        await agreed(hands, "after an act came twice");
        // A text the core does not know any more: refused, and nothing is noted.
        const refused = await ann.core.call("files.live_edit", {
          entry_id: ann.entry,
          base_version: 0,
          client_edit_id: 99,
          writer: "late",
          splices: [{ from: 0, to: 0, insert: "never" }],
          holds: { [ann.window]: ann.done + 5 },
        });
        expect(refused.refused_code).toBe("files_live.resync");
        await agreed(hands, "after a resync");
      },
      LONG,
    );

    it.concurrent(
      "killed between sending and answer, forty times",
      async () => {
        const hands = await open("ann", "ben");
        const [ann, ben] = hands;
        const seen = { arrived: 0, not: 0, answered: 0 };
        for (let round = 0; round < 40; round += 1) {
          await ben.act();
          ann.done += 1;
          if (round % 5 === 4) ann.core.offline();
          let answered = false;
          ann.send(ann.done).then(
            () => {
              answered = true;
            },
            () => {},
          );
          await sleep((round * 7) % 60);
          await ann.core.kill();
          if (answered) seen.answered += 1;
          ann.core.online();
          await ann.core.startAgain();
          await ann.core.connected();
          const told = await ann.join();
          expect(told.status).toBe("live");
          const has = ann.rule(told);
          expect([ann.done - 1, ann.done]).toContain(has);
          if (answered) expect(has, "an answered act").toBe(ann.done);
          if (has === ann.done) seen.arrived += 1;
          else {
            seen.not += 1;
            // The page does again only what the document does not name.
            await ann.send(ann.done);
          }
        }
        await agreed(hands, "after forty kills");
        console.log("holds: killed after sending:", JSON.stringify(seen));
        expect(Math.min(seen.arrived, seen.not)).toBeGreaterThan(2);
      },
      LONG,
    );

    it.concurrent(
      "closed and opened again it is another opening, which says nothing",
      async () => {
        const hands = await open("ann", "ben");
        const [ann, ben] = hands;
        for (let i = 0; i < 4; i += 1) await Promise.all(hands.map((hand) => hand.act()));
        const before = await agreed(hands, "before the close");
        // Ann is away with an act of hers, and killed there, while the last one closes the page.
        ann.core.offline();
        await until(
          "ann's core knows it",
          async () => (await ann.core.state()).link !== "Connected",
        );
        await ann.act();
        const waits = await ann.core.state();
        await sleep(1_500);
        await ann.core.kill();
        const [draft] = ann.core.drafts();
        const has = (text: unknown) =>
          [1, 2, 3, 4, 5].map((n) => String(text).split(ann.line(n)).length - 1);
        console.log(
          "holds: the draft:",
          JSON.stringify([has(draft?.synced_text), has(draft?.text)]),
        );
        await until("ben closes it as the last one", async () => {
          if ((await ben.leave(true)).closed === true) return true;
          // Ann's connection still counts there.
          await ben.join();
          await sleep(1_000);
          return false;
        });
        const after = await ben.join();
        expect(after.opening).not.toBe(before.opening);
        expect(after.holds).toEqual({});
        for (let n = 1; n <= 4; n += 1) {
          for (const hand of hands) expect(after.text).toContain(hand.line(n));
        }
        ann.core.online();
        await ann.core.startAgain();
        await ann.core.connected();
        const back = await ann.join();
        expect(back.opening).toBe(after.opening);
        const count = (told: Told) =>
          [1, 2, 3, 4, 5].map((n) => told.text.split(ann.line(n)).length - 1);
        console.log(
          "holds: back in another opening:",
          JSON.stringify([waits, count(back), back.holds]),
        );
        await sleep(3_000);
        const later = await ann.look();
        console.log("holds: three seconds later:", JSON.stringify([count(later), later.holds]));
        // What the core itself brought over from the old opening it names.
        expect(count(later)).toEqual([1, 1, 1, 1, 1]);
        expect(later.holds?.[ann.window]).toBe(5);
      },
      LONG,
    );

    /** Whoever comes as the last one goes is told that the page was closed, never that they may not write. */
    it.concurrent(
      "one closes as the other joins and writes, forty times",
      async () => {
        const hands = await open("ann", "ben");
        const [ann, ben] = hands;
        const seen: Record<string, number> = {};
        const unheard: string[] = [];
        let openings = 0;
        let last = "";
        await ben.leave(false);
        // Ann gives the server a while of work before she closes: there Ben comes in between, now early, now late.
        let aim = 150;
        for (let round = 0; round < 40; round += 1) {
          await ann.act();
          const from = performance.now();
          let closed = 0;
          const closing = ann.leave(true).then((left) => {
            if (left.closed === true) closed = performance.now() - from;
          });
          await sleep(Math.max(0, aim));
          const asked = performance.now();
          let told = await ben.join();
          const joined = performance.now() - from;
          if (told.status !== "live") {
            // Nobody is offline here: the page was closed between his being let in and his copy of it.
            const waited = Math.round(performance.now() - asked);
            unheard.push(
              `round ${round}: ${told.status}, link ${told.link_state}, after ${waited} ms, closed ${closed > 0}`,
            );
            told = await ben.join();
          }
          expect(told.status).toBe("live");
          if (told.opening !== last) openings += 1;
          last = told.opening ?? "";
          const { refused_code } = await ben.send(1_000 + round);
          const said = String(refused_code ?? "taken");
          seen[said] = (seen[said] ?? 0) + 1;
          expect(said, `round ${round}`).not.toBe("files_live.not_editor");
          await closing;
          // He came too early where his being there kept it open, too late where it was closed long before.
          aim += closed === 0 ? 25 : closed < joined ? -20 : 5;
          await ben.leave(false).catch(() => {});
          expect((await ann.join()).status).toBe("live");
        }
        console.log(
          "holds: closed as the other wrote:",
          JSON.stringify({ ...seen, openings, unheard }),
        );
      },
      LONG,
    );

    it.concurrent(
      "somebody saves the file outside: what they left of an act",
      async () => {
        const hands = await open("ann", "ben");
        const [ann, ben] = hands;
        for (let i = 0; i < 4; i += 1) await Promise.all(hands.map((hand) => hand.act()));
        await agreed(hands, "before");
        await ann.core.call("files.live_checkpoint", { entry_id: ann.entry });
        const cid = await RealCore.open("cid");
        let text = "";
        await until("cid has it", async () => {
          text = (await cid.file({ entry: ann.entry })).bytes.toString("utf8");
          return text.includes(ann.line(4));
        });
        await Promise.all(hands.map((hand) => hand.act()));
        const mark = `<svg id="cid0000001" class="s red" style="left:9px;top:9px"><path d="m0 0 9 9"/></svg>\n`;
        await cid.put(
          { entry: ann.entry },
          text.replace("</section>\n</main>", `${mark}</section>\n</main>`),
        );
        await until("ann hears of it", async () => (await ann.look()).text.includes(mark));
        await agreed(hands, "after a save outside that took nothing away");
        // One that takes away: the document goes on saying that the act arrived, and it did.
        await ann.core.call("files.live_checkpoint", { entry_id: ann.entry });
        await until("cid has the newest", async () => {
          text = (await cid.file({ entry: ann.entry })).bytes.toString("utf8");
          return text.includes(ann.line(5)) && text.includes(mark);
        });
        await cid.put({ entry: ann.entry }, text.replace(ben.line(2), ""));
        await until(
          "ben's line is gone",
          async () => !(await ann.look()).text.includes(ben.line(2)),
        );
        expect((await ben.look()).holds?.[ben.window]).toBe(5);
      },
      LONG,
    );
  },
);

const why = missingWithout("KEEPERBOOK_RESTART");
describe.skipIf(why !== null)(`the server is restarted under it${why ? ` (${why})` : ""}`, () => {
  it(
    "and nothing is forgotten",
    async () => {
      const hands = await open("ann", "ben");
      const act = async (times: number) => {
        for (let i = 0; i < times; i += 1) await Promise.all(hands.map((hand) => hand.act()));
      };
      await act(4);
      const { opening } = await agreed(hands, "before the restart");
      await control("down");
      await act(4);
      await control("up");
      await act(2);
      expect((await agreed(hands, "after the restart")).opening).toBe(opening);
    },
    LONG,
  );
});
