/**
 * What a killed one still owed is brought home by two: by its core in the background, two seconds after it is there again and
 * every two after that, and by its page when somebody opens it. Whichever comes first, or both at once: it is there once.
 */
import { afterAll, describe, expect, it } from "vitest";
import { THROUGH } from "./live-page";
import { endAll, missing, sleep, until } from "./real-core";
import { begin, prove, together } from "./trial";

afterAll(endAll);

/** So long after the core began with it, or before it does at all. */
const waits = [-1, 0, 0, 10, 20, 40, 60, 80, 120, 160, 200, 300];

describe.skipIf(missing !== null || THROUGH !== "session")(
  `brought home by the core and by the page${missing ? ` (${missing})` : ""}`,
  () => {
    it.concurrent.each(
      waits,
    )("the page is asked for %i ms after the core began, case %#", async (wait) => {
      const trial = await begin(["ann", "ben"]);
      const [ann, ben] = trial.people;
      const id = ann.box("start");
      await together(trial.people);
      for (let round = 0; round < 3; round += 1) {
        ann.core.offline();
        await until("ann's page knows it", () => ann.isAway);
        ann.type(id, trial.ledger.fresh(2));
        // The draft is on the disk a second after it at the latest.
        await sleep(1_300);
        ann.drop();
        await ann.core.kill();
        const opening = async (close_if_alone: boolean) => {
          const told = await ben.core.call("files.live_join", { entry_id: trial.entryId });
          await ben.core.call("files.live_leave", { entry_id: trial.entryId, close_if_alone });
          return told.opening;
        };
        const before = await opening(false);
        await ben.leave();
        await until("the page is another opening", async () => (await opening(true)) !== before);
        await ben.join();
        ann.core.online();
        const settles = ann.core.settles();
        await ann.core.startAgain();
        await ann.core.connected();
        if (wait >= 0) {
          await Promise.race([settles, sleep(10_000)]);
          await sleep(wait);
          // The page reads the file and its versions first; this is what it then asks for.
          await ann.core.call("files.live_join", { entry_id: trial.entryId });
        }
        await ann.join();
        await prove(trial);
      }
      expect(ann.doc.elements.size).toBe(1);
    }, 170_000);
  },
);
