/**
 * A page that is closed under somebody who has it open: between their coming in and their first edit, and between two edits.
 * Nobody tells them to do anything. They are live again by themselves, the lamp comes to "Saved", and all they did is there.
 *
 * A core closes a page when it has heard of nobody else on it, and the server takes its word. One that has not heard of
 * somebody yet closes it under them; here the server is asked for it outright, since that moment cannot be timed.
 */
import { afterAll, describe, expect, it } from "vitest";
import { SessionPage, THROUGH } from "./live-page";
import { endAll, missing, RealCore, sleep, until } from "./real-core";
import { begin, holds, prove, told } from "./trial";

afterAll(endAll);

const ROUNDS = 10;

/** Until the server closed it: it refuses while the page changes under its hands. */
async function closeUnder(core: RealCore, entry: string): Promise<void> {
  await until("the server closes the page", () =>
    core.closeLive(entry).then(
      () => true,
      (error: unknown) => {
        if (JSON.stringify(error).includes("files_live.conflict")) return false;
        throw error;
      },
    ),
  );
}

const within = (what: string, ms: number, done: Promise<void>): Promise<void> =>
  Promise.race([
    done,
    sleep(ms).then(() => {
      throw new Error(`not in ${ms} ms: ${what}`);
    }),
  ]);

const refusals = (core: RealCore): number =>
  JSON.stringify(core.trace).split("files_live.not_open").length - 1;

describe.skipIf(missing !== null || THROUGH !== "session")(
  `closed under somebody${missing ? ` (${missing})` : ""}`,
  () => {
    it.concurrent.each([
      { when: "between two edits", wait: 0, writes: false },
      { when: "between two edits", wait: 0, writes: true },
      { when: "between two edits", wait: 60, writes: true },
      { when: "between two edits", wait: 120, writes: false },
      { when: "between two edits", wait: 1_500, writes: false },
      { when: "between coming in and the first edit", wait: 0, writes: false },
      { when: "between coming in and the first edit", wait: 0, writes: true },
      { when: "between coming in and the first edit", wait: 60, writes: true },
      { when: "between coming in and the first edit", wait: 120, writes: false },
      { when: "between coming in and the first edit", wait: 1_500, writes: false },
    ])("$when, writing on all the while: $writes, and $wait ms after", async ({
      when,
      wait,
      writes,
    }) => {
      const trial = await begin(["ann"]);
      const [ann] = trial.people;
      if (!(ann instanceof SessionPage)) throw new Error("only a page's session shows a lamp");
      const cid = await RealCore.open("cid");
      await holds(cid, trial.entryId);
      const id = ann.box("start");
      await ann.flush();
      let slowest = 0;
      await told(trial, async () => {
        for (let round = 0; round < ROUNDS; round += 1) {
          if (when === "between coming in and the first edit") {
            await ann.leave();
            await ann.join();
          } else {
            ann.write();
            await within("saved before it is closed", 20_000, ann.toldSaved());
          }
          let closing = true;
          const closed = closeUnder(cid, trial.entryId).finally(() => {
            closing = false;
          });
          // An edit is then always on its way, also at the moment the page is closed.
          while (closing && writes) {
            ann.write();
            await sleep(8);
          }
          await closed;
          await sleep(wait);
          const from = performance.now();
          ann.write();
          ann.type(id, trial.ledger.fresh(1));
          await within(`"Saved" in round ${round}`, 20_000, ann.toldSaved());
          await until("they are live again", () => ann.isLive, 20_000);
          slowest = Math.max(slowest, performance.now() - from);
        }
      });
      await prove(trial);
      expect(ann.isLive).toBe(true);
      await within('"Saved" in the end', 20_000, ann.toldSaved());
      console.log(
        `closed ${when}, ${writes ? "writing on" : "quiet"}, ${wait} ms: ${ROUNDS} times, ${trial.ledger.openings.size} openings heard of, ` +
          `${refusals(ann.core)} edits met a closed page, ` +
          `live and "Saved" after ${Math.round(slowest)} ms at most`,
      );
    }, 170_000);

    it.concurrent.each([1, 2, 3, 4])("again and again while they write on, run %i", async (run) => {
      const trial = await begin(["ann"]);
      const [ann] = trial.people;
      if (!(ann instanceof SessionPage)) throw new Error("only a page's session shows a lamp");
      const cid = await RealCore.open("cid");
      await holds(cid, trial.entryId);
      let [writes, closes] = [true, 0];
      const closing = (async () => {
        while (writes) {
          await closeUnder(cid, trial.entryId);
          closes += 1;
          await sleep(run * 20);
        }
      })();
      closing.catch(() => {});
      for (let i = 0; i < 500; i += 1) {
        ann.write();
        await sleep(20);
      }
      writes = false;
      await told(trial, async () => {
        await closing;
        await within('"Saved" after the last close', 20_000, ann.toldSaved());
        await until("they are live again", () => ann.isLive, 20_000);
      });
      await prove(trial);
      expect(ann.isLive).toBe(true);
      await within('"Saved" in the end', 20_000, ann.toldSaved());
      console.log(
        `closed again and again: asked ${closes} times, ${trial.ledger.openings.size} openings heard of, ` +
          `${refusals(ann.core)} edits met a closed page`,
      );
    }, 170_000);
  },
);
