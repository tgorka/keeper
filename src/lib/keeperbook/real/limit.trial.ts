/**
 * OKR-2 on the real thing: a server keeps so many files of a domain live at once (`filesLiveMaxOpenPerDomain`). A page that
 * gets no place is written on alone, loses nothing, and goes live by itself when a place is free. It takes every place of the
 * domain, so it runs by itself and only when asked for: `KEEPERBOOK_LIMIT=1`.
 */
import { afterAll, describe, expect, it } from "vitest";
import type { CoreWatch } from "@/lib/core/client";
import limits from "../../../../syncular/limits.json";
import { Ledger, SessionPage } from "./live-page";
import { endAll, missingWithout, RealCore, sleep, until } from "./real-core";
import { emptyPage, fresh, holds, prove, type Trial } from "./trial";

const PLACES = limits.filesLiveMaxOpenPerDomain;
afterAll(endAll);

const why = missingWithout("KEEPERBOOK_LIMIT");
describe.skipIf(why !== null)(`no live place is left${why ? ` (${why})` : ""}`, () => {
  it("a page is written on alone, and goes live when a place is free", async () => {
    const [filler, a, b] = await Promise.all(["cid", "ann", "ben"].map((it) => RealCore.open(it)));
    const run = Date.now().toString(36);
    const make = async (name: string, text: string) => {
      const path = `notes/${run}-${name}.page.html`;
      const made = await filler.put({ drive: "main", path, create: true }, text);
      return { entry: String(made.entry_id), path };
    };
    const page = await make("page", emptyPage());
    const taken = new Map<string, CoreWatch>();
    const answers: Record<string, number> = {};
    // Some places may be taken already.
    for (let i = 0; i <= PLACES && answers.too_many_open === undefined; i += 8) {
      const eight = Array.from({ length: 8 }, async (_, n) => {
        const { entry } = await make(`filler-${i + n}`, `filler ${i + n}\n`);
        const { status } = await filler.call("files.live_join", { entry_id: entry });
        answers[String(status)] = (answers[String(status)] ?? 0) + 1;
        if (status !== "live") return;
        // A window that never follows what it opened is forgotten, and its place is free.
        const input = { target: filler.target, entry_id: entry };
        taken.set(entry, filler.client.watch("files.live_follow", input, { onEvent: () => {} }));
      });
      await Promise.all(eight);
    }
    console.log("limit: places", PLACES, "answers", JSON.stringify(answers));
    expect(answers.too_many_open).toBeGreaterThan(0);

    const ledger = new Ledger();
    await Promise.all([a, b].map((core) => holds(core, page.entry)));
    const people = [a, b].map((core) => new SessionPage(core, page.entry, ledger));
    for (const one of people) one.mustBeLive = false;
    await Promise.all(people.map((one) => one.join()));
    const trial: Trial = { entryId: page.entry, ledger, people, path: page.path };
    const [ann, ben] = people;
    await sleep(1_500);
    console.log("limit: without a place:", ann.told);
    expect([ann.isLive, ben.isLive]).toEqual([false, false]);
    expect([ann.mayWrite, ben.mayWrite]).toEqual([true, true]);

    const id = ann.box("words");
    for (let i = 0; i < 12; i += 1) {
      ann.write();
      ben.write();
      ann.type(id, ledger.fresh(1));
      await sleep(250);
    }
    // The app of one is killed before all of it is saved, and opened again.
    ann.write();
    await sleep(30);
    ann.drop();
    await ann.core.kill();
    await ann.core.startAgain();
    await ann.core.connected();
    await ann.join();
    const alone = await until(
      "both have everything, though not live",
      () => ann.text === ben.text && ledger.losses(ann.text).length === 0,
      60_000,
    );
    console.log("limit: both had the same page after", Math.round(alone), "ms;", ann.told);
    expect([ann.isLive, ben.isLive]).toEqual([false, false]);
    await until("saved", () => ann.sent && ben.sent, 30_000);
    await fresh(trial, ann.text);

    const [[entry_id, follows]] = taken;
    follows.stop();
    const left = await filler.call("files.live_leave", { entry_id, close_if_alone: true });
    expect(left.closed).toBe(true);
    const took = await until("both are live", () => ann.isLive && ben.isLive, 60_000);
    console.log("limit: live", Math.round(took), "ms after a place was free");
    for (let i = 0; i < 5; i += 1) {
      ann.write();
      ben.write();
      await sleep(50);
    }
    await prove(trial);
    expect(ann.doc.elements.size).toBe(1 + 24 + 1 + 10);
  }, 280_000);
});
