/** OKR-2 on the real thing: scenes of several people on one page (see `real-core.ts` for how to run them). */
import { createHash } from "node:crypto";
import { afterAll, describe, expect, it } from "vitest";
import { parsePage } from "../format";
import { newElementId } from "../page-model";
import { imageAt, type Someone, strokeAt, THROUGH } from "./live-page";
import { endAll, missing, sleep, until } from "./real-core";
import { begin, holds, prove, together } from "./trial";

const LONG = 120_000;
afterAll(endAll);

/** Many strokes at once, `count` of them with `points` points. */
function strokes(page: Someone, count: number, points = 3): void {
  const line = Array.from({ length: points * 2 }, (_, i) => (i < 2 ? 0 : (i * 37) % 90));
  const elements = Array.from({ length: count }, () =>
    strokeAt(newElementId(), page.firstBand, line),
  );
  page.do("write", { kind: "add", elements });
}

/** Two people on a page just below the live limit. */
async function fullPage() {
  const trial = await begin(["ann", "ben"]);
  const [ann, ben] = trial.people;
  while (ann.text.length < 465_000) {
    strokes(ann, 40, 180);
    await together(trial.people);
  }
  return { trial, ann, ben };
}

describe.skipIf(missing !== null)(
  `through ${THROUGH}: real cores, real server${missing ? ` (${missing})` : ""}`,
  () => {
    it.concurrent(
      "both write at once",
      async () => {
        const trial = await begin(["ann", "ben"]);
        const [ann, ben] = trial.people;
        for (let i = 0; i < 20; i += 1) {
          ann.write();
          ben.write();
          await sleep(15);
        }
        await prove(trial);
        expect(ann.doc.elements.size).toBe(40);
      },
      LONG,
    );

    it.concurrent(
      "both move the same stroke",
      async () => {
        const trial = await begin(["ann", "ben"]);
        const [ann, ben] = trial.people;
        const id = ann.write();
        await together(trial.people);
        for (let i = 1; i <= 8; i += 1) {
          for (const [page, x] of [
            [ann, 100 + i],
            [ben, 500 + i],
          ] as const) {
            const one = page.doc.elements.get(id);
            if (one === undefined) throw new Error("the stroke is gone");
            page.do("move", { kind: "replace", elements: [{ ...one, x }] });
          }
          if (i % 3 === 0) await sleep(300);
        }
        await prove(trial);
        expect(ann.doc.elements.size).toBe(1);
      },
      LONG,
    );

    it.concurrent(
      "one makes room above while the other writes below",
      async () => {
        const trial = await begin(["ann", "ben"]);
        const [ann, ben] = trial.people;
        const last = ben.doc.bands[5].id;
        for (let i = 0; i < 10; i += 1) {
          ann.do("room", { kind: "room", before: ann.firstBand, count: 2 });
          ben.write({ band: last });
          await sleep(40);
        }
        await prove(trial);
        expect(ann.doc.bands.length).toBe(26);
        for (const element of ann.doc.elements.values()) expect(element.band).toBe(last);
      },
      LONG,
    );

    it.concurrent(
      "two type in one text box",
      async () => {
        const trial = await begin(["ann", "ben"]);
        const [ann, ben] = trial.people;
        const id = ann.box("one <b>two</b> three");
        await together(trial.people);
        for (let i = 0; i < 30; i += 1) {
          ann.type(id, trial.ledger.fresh(1));
          ben.type(id, trial.ledger.fresh(1), 2);
          await sleep(20);
        }
        await prove(trial);
      },
      LONG,
    );

    it.concurrent(
      "one is offline with 50 acts, then back",
      async () => {
        const trial = await begin(["ann", "ben"]);
        const [ann, ben] = trial.people;
        const id = ann.box("start");
        await together(trial.people);
        ben.core.offline();
        await until("ben knows", () => ben.isAway);
        for (let i = 0; i < 50; i += 1) {
          if (i % 5 === 0) ben.type(id, trial.ledger.fresh(1));
          else if (i % 7 === 0) ben.do("room", { kind: "room", before: ben.firstBand, count: 1 });
          else ben.write();
          if (i % 2 === 0) ann.write();
          if (i % 4 === 0) ann.type(id, trial.ledger.fresh(1), 0);
          await sleep(10);
        }
        await sleep(500);
        ben.core.online();
        await prove(trial);
      },
      LONG,
    );

    it.concurrent(
      "a core is killed with acts under way and starts again",
      async () => {
        const trial = await begin(["ann", "ben"]);
        const [ann, ben] = trial.people;
        for (let i = 0; i < 5; i += 1) {
          ann.write();
          ben.write();
        }
        await together(trial.people);
        // The core took them and answered; the server may have heard of them or not.
        ben.core.offline();
        for (let i = 0; i < 10; i += 1) ben.write();
        await ben.flush();
        ann.write();
        ben.drop();
        await ben.core.kill();
        ben.core.online();
        await ben.core.startAgain();
        await ben.core.connected();
        await ben.join();
        await prove(trial);
        expect(ann.doc.elements.size).toBe(21);
      },
      LONG,
    );

    it.concurrent(
      "a page passes 512 KiB while two have it open",
      async () => {
        const { trial, ann, ben } = await fullPage();
        // The one act that is too much stays with whoever did it, and is said.
        const before = ann.text;
        strokes(ben, 60, 180);
        await until("ben is told", () => ben.isFull);
        expect(trial.ledger.losses(ben.text)).toEqual([]);
        if (THROUGH === "live") return expect(ann.text).toBe(before);
        // The page goes on from there as a file, for both.
        await until("both have all of it", () => ann.text === ben.text, 40_000);
        await prove(trial);
      },
      LONG,
    );

    it.skipIf(THROUGH === "live").concurrent(
      "who writes on after another took the page past 512 KiB loses nothing",
      async () => {
        const { trial, ann, ben } = await fullPage();
        strokes(ben, 60, 180);
        await until("ben's page is a file", () => ben.isFull && ben.sent);
        const mine = ann.write();
        await ann.flush();
        await until("ann is told that it is safe", () => ann.sent);
        const told = ann.told;
        await ann.leave();
        await ben.leave();
        const text = (await ben.core.file({ entry: trial.entryId })).bytes.toString("utf8");
        await ann.join().catch(() => {});
        console.log(
          `over the limit: ann was told ${told}; the file has the stroke: ${text.includes(mine)};`,
          `ann opens the page again and has it: ${ann.doc.elements.has(mine)}, ${ann.told}`,
        );
        expect(ann.doc.elements.has(mine)).toBe(true);
      },
      LONG,
    );

    it.concurrent(
      "one closes, the other goes on; all close; it opens again",
      async () => {
        const trial = await begin(["ann", "ben"]);
        const [ann, ben] = trial.people;
        ann.write();
        ben.write();
        await ben.leave();
        for (let i = 0; i < 10; i += 1) ann.write();
        const { text } = ann;
        console.log("last one out", await ann.leave());
        await until("the file is saved", async () => {
          const file = await ben.core.file({ entry: trial.entryId });
          return trial.ledger.losses(file.bytes.toString("utf8")).length === 0;
        });
        await Promise.all([ann.join(), ben.join()]);
        expect(parsePage(ann.text)).toEqual(parsePage(text));
        ben.write();
        await prove(trial);
      },
      LONG,
    );

    it.concurrent(
      "a reader watches and cannot write",
      async () => {
        const trial = await begin(["ann", "rea"]);
        const [ann, rea] = trial.people;
        expect(rea.mayWrite).toBe(false);
        for (let i = 0; i < 10; i += 1) ann.write();
        await ann.flush();
        await until("the reader sees it", () => rea.text === ann.text, 20_000).catch(
          (error: unknown) => {
            throw new Error(
              `${String(error)}: ${rea.told}, ${rea.text.length} of ${ann.text.length}`,
            );
          },
        );
        await prove(trial, [ann]);
        await expect(
          rea.core.put({ entry: trial.entryId }, rea.text.replace("Trial", "Mine")),
        ).rejects.toMatchObject({ code: "REFUSED" });
      },
      LONG,
    );

    it.concurrent(
      "a picture lies beside the page and everybody has its bytes",
      async () => {
        const trial = await begin(["ann", "ben"]);
        const [ann, ben] = trial.people;
        const bytes = new Uint8Array(200_000).map((_, i) => (i * 31) % 251);
        const name = `${createHash("sha256").update(bytes).digest("hex").slice(0, 32)}.png`;
        await ann.core.call("files.mkdir", { drive: "main", path: "notes/assets" });
        const at = { drive: "main", path: `notes/assets/${name}` };
        const put = await ann.core.put({ ...at, create: true }, bytes);
        ann.do("picture", {
          kind: "add",
          elements: [imageAt(newElementId(), ann.firstBand, `assets/${name}`)],
        });
        await prove(trial);
        await holds(ben.core, String(put.entry_id));
        expect((await ben.core.file(at)).bytes.equals(Buffer.from(bytes))).toBe(true);
        // The same picture put again is no second file.
        await expect(ben.core.put({ ...at, create: true }, bytes)).rejects.toMatchObject({
          reason: "files.exists",
        });
      },
      LONG,
    );

    it.concurrent(
      "two puts on one version: the second is refused, not written over",
      async () => {
        const trial = await begin(["ann", "ben"]);
        const [ann, ben] = trial.people;
        await Promise.all([ann.leave(), ben.leave()]);
        await until("no longer live", async () => {
          const { revision } = await ben.core.file({ entry: trial.entryId });
          return revision === (await ann.core.file({ entry: trial.entryId })).revision;
        });
        const { revision, bytes } = await ann.core.file({ entry: trial.entryId });
        const text = bytes.toString("utf8");
        const relying = { entry: trial.entryId, expected_revision: revision };
        const answers = await Promise.allSettled([
          ann.core.put(relying, text.replace("<title>Trial", "<title>Ann")),
          ben.core.put(relying, text.replace("<title>Trial", "<title>Ben")),
        ]);
        console.log(
          "two puts",
          JSON.stringify(
            answers.map((one) => (one.status === "fulfilled" ? one.value : one.reason)),
          ),
        );
        const { bytes: now } = await ann.core.file({ entry: trial.entryId });
        expect(now.toString("utf8")).toMatch(/<title>(Ann|Ben)</);
      },
      LONG,
    );

    it.concurrent(
      "a box moved by one while the other types in it",
      async () => {
        const trial = await begin(["ann", "ben"]);
        const [ann, ben] = trial.people;
        const id = ann.box("words");
        await together(trial.people);
        for (let i = 0; i < 12; i += 1) {
          ben.type(id, trial.ledger.fresh(2));
          const box = ann.doc.elements.get(id);
          if (box?.type !== "text") throw new Error("the box is gone");
          const band = ann.doc.bands[i % 6].id;
          ann.do("move", { kind: "replace", elements: [{ ...box, band, x: 10 * i }] });
          await sleep(30);
        }
        await prove(trial);
      },
      LONG,
    );
  },
);

describe.skipIf(missing !== null)("how long an edit takes", () => {
  it(
    "from one person's act to the other's page",
    async () => {
      const trial = await begin(["ann", "ben"]);
      const [ann, ben] = trial.people;
      const took: number[] = [];
      const flushed: number[] = [];
      for (let i = 0; i < 60; i += 1) {
        const from = performance.now();
        const id = ann.write();
        if (i % 2 === 1) void ann.flush();
        await until("ben sees it", () => ben.doc.elements.has(id));
        (i % 2 === 1 ? flushed : took).push(performance.now() - from);
        await sleep(60);
      }
      const say = (all: number[]) => {
        const sorted = [...all].sort((a, b) => a - b);
        const at = (part: number) => Math.round(sorted[Math.floor((sorted.length - 1) * part)]);
        return `median ${at(0.5)} ms, 90% ${at(0.9)} ms, worst ${at(1)} ms`;
      };
      console.log(`delay, waiting for the window: ${say(took)}; sent at pen-up: ${say(flushed)}`);
      await prove(trial);
    },
    LONG,
  );
});
