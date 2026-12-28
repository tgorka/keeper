/** Counts, for `SEEDS=people,first,runs,steps` and `CROWD=boxes|killed|page`, what became of the letters typed into removed boxes. */
import { appendFileSync } from "node:fs";
import { it } from "vitest";
import { type Crowd, type Fate, fates, losses, play } from "./page-crowd-harness";

it("counts what became of every letter", { timeout: 600_000 }, () => {
  const [people, first, runs, steps] = (process.env.SEEDS ?? "2,1,50,80").split(",").map(Number);
  const crowd = (process.env.CROWD ?? "boxes") as Crowd;
  const all: Fate = { shown: 0, loose: 0, both: 0, twice: 0, missing: 0 };
  const pages: Record<string, number[]> = {};
  const acts: Record<string, number> = {};
  const kinds = new Map<string, number[]>();
  const wrong = (kind: string, seed: number) => {
    const name = kind
      .replace(/seed=\d+ /, "")
      .replace(/[\u4e00-\u9fff]/g, "*")
      .replace(/\b[a-f][a-z0-9]{6}[a-z0-9]{3,}\b/g, "ID")
      .slice(0, 90);
    const seeds = kinds.get(name) ?? [];
    if (seeds[seeds.length - 1] !== seed) seeds.push(seed);
    kinds.set(name, seeds);
  };
  let bad = 0;
  for (let seed = first; seed < first + runs; seed += 1) {
    try {
      const outcome = play(seed, people, steps, "page", crowd);
      const one = fates(outcome);
      for (const key of Object.keys(all) as (keyof Fate)[]) {
        all[key] += one[key];
        if (one[key] > 0) pages[key] = [...(pages[key] ?? []), seed];
      }
      for (const [name, times] of Object.entries(outcome.acts))
        acts[name] = (acts[name] ?? 0) + times;
      const lost = losses(outcome, "page");
      if (lost.length > 0) bad += 1;
      for (const it of lost) wrong(it, seed);
    } catch (error) {
      bad += 1;
      wrong(String((error as Error).message), seed);
    }
  }
  const lines = [
    `${crowd}, ${people} people, seeds ${first}..${first + runs - 1}: ${bad} bad of ${runs}`,
    `letters ${JSON.stringify(all)}`,
    `pages ${JSON.stringify(Object.fromEntries(Object.entries(pages).map(([k, v]) => [k, `${v.length}: ${v.slice(0, 6).join(" ")}`])))}`,
    `acts ${JSON.stringify(Object.fromEntries(["remove", "type", "killed", "took letters in", "took a letter of another", "undo", "put together with a kept page"].map((k) => [k, acts[k] ?? 0])))}`,
    ...[...kinds].map(
      ([kind, seeds]) => `  ${seeds.length} x ${kind}: ${seeds.slice(0, 6).join(" ")}`,
    ),
  ];
  appendFileSync(process.env.OUT ?? "/dev/stdout", `${lines.join("\n")}\n`);
});
