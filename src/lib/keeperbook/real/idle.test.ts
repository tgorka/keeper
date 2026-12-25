/**
 * OKR-2 on the real thing: the server closes a live file nobody is at after five minutes. It takes that long, so it runs only
 * when asked for: `KEEPERBOOK_IDLE=1`.
 */
import { afterAll, describe, expect, it } from "vitest";
import { THROUGH } from "./live-page";
import { endAll, missing, sleep, until } from "./real-core";
import { begin, fresh, prove, together } from "./trial";

/** The server's limit, its sweep every 30 s, and some more. */
const IDLE_MS = 300_000 + 30_000 + 15_000;
const LONG = IDLE_MS + 90_000;
afterAll(endAll);

describe.skipIf(missing !== null || !process.env.KEEPERBOOK_IDLE)(
  `idle, through ${THROUGH}`,
  () => {
    it.concurrent(
      "whoever was killed has their strokes in the file after the idle close",
      async () => {
        const trial = await begin(["ann", "ben"]);
        const [ann, ben] = trial.people;
        for (let i = 0; i < 5; i += 1) {
          ann.write();
          ben.write();
        }
        await together(trial.people);
        const { text } = ann;
        for (const page of trial.people) {
          page.drop();
          await page.core.kill();
        }
        await sleep(IDLE_MS);
        await fresh(trial, text);
        for (const page of trial.people) {
          await page.core.startAgain();
          await page.core.connected();
          await page.join();
        }
        ann.write();
        await prove(trial);
        expect(ann.doc.elements.size).toBe(11);
      },
      LONG,
    );

    it.concurrent(
      "a page left open and untouched is still written on by both",
      async () => {
        const trial = await begin(["ann", "ben"]);
        const [ann, ben] = trial.people;
        ann.write();
        await together(trial.people);
        await sleep(IDLE_MS);
        console.log("open for so long:", ann.told, ben.told);
        const id = ann.write();
        const took = await until("ben sees it", () => ben.doc.elements.has(id), 40_000);
        console.log("the first stroke after the break took", Math.round(took), "ms");
        ben.write();
        await prove(trial);
        expect(ann.doc.elements.size).toBe(3);
      },
      LONG,
    );
  },
);
