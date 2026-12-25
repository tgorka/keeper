/**
 * OKR-2 on the real thing: the app is killed right after a letter or a move, and opened again. What was written comes
 * back from the page's journal, from the core's own draft, from its outbox or from the server: once.
 */
import { afterAll, describe, expect, it } from "vitest";
import { THROUGH } from "./live-page";
import { endAll, missing, sleep } from "./real-core";
import { begin, prove, together } from "./trial";

afterAll(endAll);

const AFTER_MS = [30, 150, 300, 450, 700, 1_500, 3_000];
const cases = AFTER_MS.flatMap((ms) =>
  ["online", "offline", "offline, and opened there"].map((where) => ({ ms, where })),
);

describe.skipIf(missing !== null || THROUGH !== "session")(
  `killed after an act${missing ? ` (${missing})` : ""}`,
  () => {
    it.concurrent.each(cases)("$ms ms after it, $where", async ({ ms, where }) => {
      const trial = await begin(["ann", "ben"]);
      const [ann, ben] = trial.people;
      const id = ann.box("words");
      const stroke = ann.write();
      await together(trial.people);
      if (where !== "online") ann.core.offline();
      ann.type(id, trial.ledger.fresh(1));
      const one = ann.doc.elements.get(stroke);
      if (one === undefined) throw new Error("the stroke is gone");
      ann.do("move", { kind: "replace", elements: [{ ...one, x: 700 }] });
      ben.type(id, trial.ledger.fresh(1), 0);
      await sleep(ms);
      ann.drop();
      await ann.core.kill();
      if (where !== "offline, and opened there") ann.core.online();
      await ann.core.startAgain();
      if (where === "offline, and opened there") {
        setTimeout(() => ann.core.online(), 2_500);
      } else {
        await ann.core.connected();
      }
      await ann.join();
      await prove(trial);
      expect(ann.doc.elements.size).toBe(2);
    }, 60_000);

    /** Written, killed, opened, written, killed again before the first work was known to have arrived. */
    it.concurrent.each([
      0, 100, 400, 900, 2_000,
    ])("again and again, %i ms after the last act", async (ms) => {
      const trial = await begin(["ann", "ben"]);
      const [ann, ben] = trial.people;
      const id = ann.box("words");
      await together(trial.people);
      for (let round = 0; round < 4; round += 1) {
        if (round % 2 === 0) ann.core.offline();
        for (let i = 0; i < 3; i += 1) {
          ann.type(id, trial.ledger.fresh(1));
          ann.write();
          ben.type(id, trial.ledger.fresh(1), 0);
          await sleep(60);
        }
        await sleep(ms);
        ann.drop();
        await ann.core.kill();
        ann.core.online();
        await ann.core.startAgain();
        await ann.core.connected();
        await ann.join();
      }
      await prove(trial);
      expect(ann.doc.elements.size).toBe(13);
    }, 60_000);
  },
);
