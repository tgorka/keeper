/**
 * OKR-2 on the real thing, by chance: people x acts x interruptions, drawn from a fixed seed. What each person does and
 * when they lose their network is the seed's; when the server answers is not, so a failure is run again more than once.
 *
 * `KEEPERBOOK_SEEDS=11,12` runs others; `KEEPERBOOK_ACTS=60` sets how many acts each person does,
 * `KEEPERBOOK_KILLS=0` lets every app live.
 */
import { afterAll, describe, expect, it } from "vitest";
import { randomFrom } from "../page-model-harness";
import { type Someone, THROUGH } from "./live-page";
import { randomAct } from "./random-act";
import { endAll, missing, sleep } from "./real-core";
import { begin, prove, type Trial, told } from "./trial";

const list = (value: string | undefined, otherwise: number[]) =>
  value ? value.split(",").map(Number) : otherwise;
const SEEDS = list(process.env.KEEPERBOOK_SEEDS, [1, 2, 3, 4]);
/** How often after an act the whole app is killed and started again. */
const KILLS = Number(process.env.KEEPERBOOK_KILLS ?? 0.03);
/** How often after an act somebody closes the page and opens it again. */
const LEAVES = Number(process.env.KEEPERBOOK_LEAVES ?? 0.06);
const ACTS = Number(process.env.KEEPERBOOK_ACTS ?? 60);
afterAll(endAll);

/** What one person does and what befalls them, all of it theirs alone. */
async function live(trial: Trial, page: Someone, random: () => number): Promise<void> {
  let away = 0;
  for (let i = 0; i < ACTS; i += 1) {
    if (away > 0) {
      away -= 1;
      if (away === 0) page.core.online();
    } else if (random() < 0.05) {
      away = 4 + Math.floor(random() * 12);
      page.core.offline();
    }
    page.step = `act ${i}`;
    randomAct(trial, page, random);
    // The app ends as when the system kills it: what its journal had written down is all that is left here.
    if (random() < KILLS) {
      // Without a journal only what the core was given is anybody's to bring back.
      await (THROUGH === "session" ? sleep(30) : page.flush());
      page.step = `killed after act ${i}`;
      page.drop();
      await page.core.kill();
      // Some are gone for a while.
      if (random() < 0.5) await sleep(random() * 2_500);
      away = 0;
      page.core.online();
      page.step = `starts again after act ${i}`;
      await page.core.startAgain();
      page.step = `connects after act ${i}`;
      await page.core.connected();
      page.step = `opens the page after act ${i}`;
      await page.join();
      trial.ledger.acts.killed = (trial.ledger.acts.killed ?? 0) + 1;
    }
    // They close the page for a while. Whoever is last to have it closes it for all, and the next one opens it anew: for
    // somebody who is offline or dead meanwhile it is another document.
    else if (away === 0 && random() < LEAVES) {
      page.step = `leaves after act ${i}`;
      await page.leave();
      await sleep(random() * 1_500);
      page.step = `comes back after act ${i}`;
      await page.join();
      trial.ledger.acts.left = (trial.ledger.acts.left ?? 0) + 1;
    }
    if (random() < 0.2) void page.flush();
    await sleep(random() * 60);
  }
  page.core.online();
  page.step = "through";
}

const joins = ({ joins: all }: Trial["ledger"]) =>
  `${all.length} joins, slowest ${Math.max(0, ...all.map(({ ms }) => ms))} ms, wrongly offline ${all.filter(({ wrongly }) => wrongly).length}, each: ${all.map(({ ms }) => ms).join(" ")}`;

describe.skipIf(missing !== null)(
  `random people through ${THROUGH}${missing ? ` (${missing})` : ""}`,
  () => {
    it.concurrent.each(
      SEEDS.flatMap((seed) => [2, 3].map((people) => ({ seed, people }))),
    )("nobody loses anything: seed $seed, $people people", async ({ seed, people }) => {
      const trial = await begin(["ann", "ben", "cid"].slice(0, people));
      await told(trial, async () => {
        await Promise.all(
          trial.people.map((page, i) => live(trial, page, randomFrom(seed * 1000 + i))),
        );
      });
      const { ledger } = trial;
      await prove(trial).finally(() => {
        const { acts, written } = ledger;
        console.log(
          `seed ${seed}, ${people} people:`,
          JSON.stringify(acts),
          `${written} things, ${ledger.openings.size} openings`,
          joins(ledger),
        );
      });
      const { acts } = ledger;
      expect(acts.write).toBeGreaterThan(5);
    }, 240_000);
  },
);
