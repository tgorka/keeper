/**
 * OKR-2 on the real thing: somebody who knows nothing of live pages (an agent, an older keeper) saves the file while two
 * people write on it. The server merges that letter by letter (KB/AD-18). Counted, not demanded: what the page session
 * brings back and what stays broken; `KEEPERBOOK_THROUGH=live` shows the same without anybody mending.
 *
 * Demanded all the same: everybody ends with one page, and so does a new device.
 */
import { afterAll, describe, expect, it } from "vitest";
import { createPageModel, newElementId } from "../page-model";
import { randomFrom } from "../page-model-harness";
import type { PageOp } from "../types";
import { strokeAt, THROUGH } from "./live-page";
import { randomAct } from "./random-act";
import { endAll, missing, RealCore, sleep, until } from "./real-core";
import { begin, fresh, holds, saved, together } from "./trial";

const SEEDS = (process.env.KEEPERBOOK_SEEDS ?? "1,2,3,4,5,6").split(",").map(Number);
const SAVES = 5;
afterAll(endAll);

const cases = ["the newest file", "an older file"].flatMap((base) =>
  ["adds", "changes"].flatMap((what) => SEEDS.map((seed) => ({ base, what, seed }))),
);

describe.skipIf(missing !== null)(
  `an outsider saves, through ${THROUGH}${missing ? ` (${missing})` : ""}`,
  () => {
    it.concurrent.each(cases)("made from $base, $what, seed $seed", async ({
      base,
      what,
      seed,
    }) => {
      const trial = await begin(["ann", "ben"]);
      const { ledger, entryId, people } = trial;
      const outsider = await RealCore.open("cid");
      await holds(outsider, entryId);
      const random = randomFrom(seed * 77 + (what === "adds" ? 1 : 0));
      const theirs = new Set<string>();
      for (let i = 0; i < 6; i += 1) for (const page of people) page.write();
      await together(people);
      await saved(trial, people);
      let over = false;
      const writing = people.map(async (page, i) => {
        const mine = randomFrom(seed * 1000 + i);
        while (!over) {
          randomAct(trial, page, mine);
          if (mine() < 0.3) void page.flush();
          await sleep(60 + mine() * 200);
        }
      });
      const outcomes: Record<string, number> = {};
      for (let i = 0; i < SAVES; i += 1) {
        const file = await outsider.file({ entry: entryId });
        const model = createPageModel(file.bytes.toString("utf8"));
        const before = model.doc;
        const strokes = [...before.elements.values()].filter((it) => it.type === "stroke");
        const some = () => strokes[Math.floor(random() * strokes.length)];
        const add = (): PageOp => {
          const id = newElementId();
          theirs.add(id);
          const band = before.bands[Math.floor(random() * before.bands.length)].id;
          return { kind: "add", elements: [strokeAt(id, band)] };
        };
        const ops: PageOp[] = [add(), add()];
        if (what === "changes" && strokes.length > 1) {
          ops.push({ kind: "remove", ids: [some().id] });
          const moved = some();
          ops.push({ kind: "replace", elements: [{ ...moved, x: Math.floor(random() * 900) }] });
        }
        // It thinks for a while, as an agent does; with an older file others save meanwhile.
        if (base === "an older file") {
          await sleep(400);
          await people[0].core.call("files.live_checkpoint", { entry_id: entryId }).catch(() => {});
          await until("a newer file is there", async () => {
            const now = await outsider.file({ entry: entryId });
            return now.revision !== file.revision;
          });
        } else await sleep(150);
        for (const op of ops) model.apply(op);
        ledger.note("outside", before, model.doc);
        const put = await outsider.put({ entry: entryId }, model.text).catch(String);
        const outcome = typeof put === "string" ? put.slice(0, 60) : String(put.outcome);
        outcomes[outcome] = (outcomes[outcome] ?? 0) + 1;
        await sleep(900);
      }
      over = true;
      await Promise.all(writing);
      await together(people);
      await sleep(1_500);
      await together(people);
      const { text } = people[0];
      const wrong = ledger.losses(text);
      const its = wrong.filter((line) => [...theirs].some((id) => line.includes(id)));
      const count = (all: string[], sort: RegExp) => all.filter((line) => sort.test(line)).length;
      const own = wrong.filter((line) => !its.includes(line));
      const told = {
        base,
        what,
        seed,
        outcomes,
        things: ledger.written,
        lost: count(own, /is lost$/),
        changed: count(own, /as nobody left it$/),
        torn: count(own, /^torn/),
        letters: count(own, /^letter/),
        strangers: count(own, /written by nobody$/),
        outsiders: its.length,
        examples: [...its.slice(0, 2), ...own.slice(0, 3)].map((line) => line.slice(0, 220)),
      };
      console.log(`outsider ${JSON.stringify(told)}`);
      await saved(trial, people);
      await fresh(trial, people[0].text);
      expect(people[1].text).toBe(people[0].text);
    }, 90_000);
  },
);
