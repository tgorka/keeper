/**
 * OKR-2 on the real thing, by chance: people x acts x interruptions, drawn from a fixed seed. What each person does and
 * when they lose their network is the seed's; when the server answers is not, so a failure is run again more than once.
 *
 * `KEEPERBOOK_SEEDS=11,12` runs others; `KEEPERBOOK_ACTS=60` sets how many acts each person does,
 * `KEEPERBOOK_KILLS=0` lets every app live.
 */
import { afterAll, describe, expect, it } from "vitest";
import { newElementId } from "../page-model";
import { randomFrom } from "../page-model-harness";
import type { PageElement, PageOp, TextElement } from "../types";
import { boxAt, imageAt, type Someone, strokeAt, THROUGH } from "./live-page";
import { endAll, missing, sleep } from "./real-core";
import { begin, prove, type Trial } from "./trial";

const list = (value: string | undefined, otherwise: number[]) =>
  value ? value.split(",").map(Number) : otherwise;
const SEEDS = list(process.env.KEEPERBOOK_SEEDS, [1, 2, 3, 4]);
/** How often after an act the whole app is killed and started again. */
const KILLS = Number(process.env.KEEPERBOOK_KILLS ?? 0.03);
const ACTS = Number(process.env.KEEPERBOOK_ACTS ?? 60);
afterAll(endAll);

function act(trial: Trial, page: Someone, random: () => number): void {
  const pick = (max: number) => Math.floor(random() * max);
  const one = <T>(all: readonly T[]): T | undefined => all[pick(all.length)];
  const { model } = page;
  const { doc } = model;
  const all = [...doc.elements.values()];
  // A few things are in everybody's hands.
  const target = one<PageElement>(random() < 0.6 ? all.slice(0, 4) : all);
  const box = all.find((it): it is TextElement => it.type === "text");
  const band = one(doc.bands)?.id ?? "";
  const apply = (name: string, op: PageOp) => page.do(name, op);
  const roll = pick(100);
  if (roll < 32) {
    const points = [0, 0, ...Array.from({ length: 6 + pick(30) }, () => pick(200) - 100)];
    if (points.length % 2 === 1) points.push(0);
    const made = strokeAt(newElementId(), band, points, pick(11000) / 10, pick(400) / 10);
    apply("write", { kind: "add", elements: [made] });
  } else if (roll < 36) {
    const made = imageAt(newElementId(), band, `assets/${pick(1e6)}.png`);
    apply("picture", { kind: "add", elements: [made] });
  } else if (roll < 39 || (box === undefined && roll < 55)) {
    const made = boxAt(newElementId(), band, "one <b>two</b> &amp; three");
    apply("box", { kind: "add", elements: [made] });
  } else if (roll < 58 && box !== undefined) {
    page.type(box.id, trial.ledger.fresh(1), random() < 0.5 ? undefined : pick(6));
  } else if (roll < 74 && target !== undefined) {
    const next = { ...target, band: random() < 0.4 ? band : target.band, x: pick(11000) / 10 };
    apply("move", { kind: "replace", elements: [next] });
  } else if (roll < 79 && target !== undefined) {
    apply("remove", { kind: "remove", ids: [target.id] });
  } else if (roll < 87) {
    apply("room", { kind: "room", before: random() < 0.2 ? null : band, count: 1 + pick(3) });
  } else if (roll < 90) {
    const bands = doc.bands.filter(() => random() < 0.3).map(({ id }) => id);
    apply("close", { kind: "close", bands });
  } else if (roll < 96) {
    page.act("undo", () => model.undo());
  } else {
    page.act("redo", () => model.redo());
  }
}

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
    act(trial, page, random);
    // The app ends as when the system kills it: what its journal had written down is all that is left here.
    if (random() < KILLS) {
      // Without a journal only what the core was given is anybody's to bring back.
      await (THROUGH === "session" ? sleep(30) : page.flush());
      page.drop();
      await page.core.kill();
      away = 0;
      page.core.online();
      await page.core.startAgain();
      await page.core.connected();
      await page.join();
      trial.ledger.acts.killed = (trial.ledger.acts.killed ?? 0) + 1;
    }
    if (random() < 0.2) void page.flush();
    await sleep(random() * 60);
  }
  page.core.online();
}

describe.skipIf(missing !== null)(
  `random people through ${THROUGH}${missing ? ` (${missing})` : ""}`,
  () => {
    it.concurrent.each(
      SEEDS.flatMap((seed) => [2, 3].map((people) => ({ seed, people }))),
    )("nobody loses anything: seed $seed, $people people", async ({ seed, people }) => {
      const trial = await begin(["ann", "ben", "cid"].slice(0, people));
      await Promise.all(
        trial.people.map((page, i) => live(trial, page, randomFrom(seed * 1000 + i))),
      );
      const { ledger } = trial;
      await prove(trial).finally(() => {
        const { acts, written } = ledger;
        console.log(`seed ${seed}, ${people} people:`, JSON.stringify(acts), `${written} things`);
      });
      const { acts } = ledger;
      expect(acts.write).toBeGreaterThan(5);
    }, 240_000);
  },
);
