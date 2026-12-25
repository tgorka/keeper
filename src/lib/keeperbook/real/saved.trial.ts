/**
 * INV-1 on the real thing: what "saved" is worth. The device is lost for good, its disk with it, the moment its page says so;
 * whatever it wrote before has to be with the others and with a device that never saw the page.
 */
import { afterAll, describe, expect, it } from "vitest";
import { randomFrom } from "../page-model-harness";
import { SessionPage, THROUGH } from "./live-page";
import { randomAct } from "./random-act";
import { endAll, missing, RealCore, sleep, until } from "./real-core";
import { begin, fresh, holds, saved } from "./trial";

const TIMES = Number(process.env.KEEPERBOOK_TIMES ?? 8);
afterAll(endAll);

const cases = [
  "both are on the page",
  "the other closed it, and opens it anew after",
  "it was offline until just before",
  "it is alone on the page",
].flatMap((how) => Array.from({ length: TIMES }, (_, i) => ({ how, seed: i + 1 })));

describe.skipIf(missing !== null || THROUGH !== "session")(
  `lost the moment it says saved${missing ? ` (${missing})` : ""}`,
  () => {
    it.concurrent.each(cases)("$how, seed $seed", async ({ how, seed }) => {
      const trial = await begin(["ann", "ben"]);
      const [ann, ben] = trial.people as SessionPage[];
      const random = randomFrom(seed * 131);
      ann.box("start");
      if (
        how === "the other closed it, and opens it anew after" ||
        how === "it is alone on the page"
      ) {
        await until("ben has the box", () => ben.doc.elements.size > 0);
        await ben.leave();
      }
      if (how === "it was offline until just before") {
        ann.core.offline();
        await until("ann's page knows it", () => ann.isAway);
      }
      const acts = 3 + Math.floor(random() * 12);
      for (let i = 0; i < acts; i += 1) {
        randomAct(trial, ann, random);
        if (how === "both are on the page" && random() < 0.4) randomAct(trial, ben, random);
        await sleep(random() * 150);
      }
      if (how === "it was offline until just before") {
        expect(ann.sent, "says saved while offline").toBe(false);
        ann.core.online();
      }
      // One more, and the word is waited for from the very next moment on.
      ann.write();
      expect(ann.sent, "says saved of what was written just now").toBe(false);
      await ann.toldSaved();
      const took = ann.told;
      ann.drop();
      await ann.core.end();

      let other = ben;
      if (how === "it is alone on the page") {
        const core = await RealCore.open("ben");
        await holds(core, trial.entryId);
        other = new SessionPage(core, trial.entryId, trial.ledger);
        await other.join();
      } else if (how === "the other closed it, and opens it anew after") await ben.join();
      await until(
        `ben has all that ann was told is saved (${took})`,
        () => trial.ledger.losses(other.text).length === 0,
        30_000,
      ).catch((error: unknown) => {
        throw new Error(`${String(error)}\n${trial.ledger.losses(other.text).join("\n")}`);
      });
      await saved(trial, [other]);
      await fresh(trial, other.text);
    }, 120_000);
  },
);
