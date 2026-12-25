/** OKR-2 on the real thing: the file written beside its live text, and a server that goes away. */
import { afterAll, describe, expect, it } from "vitest";
import { together as bothOf } from "../acts";
import { createPageModel, newElementId } from "../page-model";
import type { PageOp } from "../types";
import { strokeAt, THROUGH } from "./live-page";
import { control, endAll, missing, missingWithout, RealCore, sleep, until } from "./real-core";
import { begin, emptyPage, holds, prove, saved, type Trial, together } from "./trial";

const LONG = 150_000;
afterAll(endAll);

/** `op` done on the drive's file by a device that knows no live files, from the version it has. */
async function saveOutside(core: RealCore, trial: Trial, name: string, op: PageOp | PageOp[]) {
  const file = await core.file({ entry: trial.entryId });
  const model = createPageModel(file.bytes.toString("utf8"));
  const before = model.doc;
  model.apply(op);
  trial.ledger.note(name, before, model.doc);
  return core.put({ entry: trial.entryId, expected_revision: file.revision }, model.text);
}

describe.skipIf(missing !== null)(
  `through ${THROUGH}: beside the live file${missing ? ` (${missing})` : ""}`,
  () => {
    it.concurrent(
      "a third person without live files saves new strokes into the open page",
      async () => {
        const trial = await begin(["ann", "ben"]);
        const [ann, ben] = trial.people;
        const cid = await RealCore.open("cid");
        await holds(cid, trial.entryId);
        for (let i = 0; i < 4; i += 1) {
          ann.write();
          ben.write();
          const id = newElementId();
          const put = await saveOutside(cid, trial, "outside", {
            kind: "add",
            elements: [strokeAt(id, ann.firstBand)],
          });
          expect(put.outcome).toBe("accepted");
          await until("both see what was saved", () =>
            [ann, ben].every((page) => page.doc.elements.has(id)),
          );
          await until("cid has the newest file", async () => {
            await saved(trial, [ann]);
            const mine = await cid.file({ entry: trial.entryId });
            return mine.revision === (await ann.core.file({ entry: trial.entryId })).revision;
          });
        }
        await prove(trial);
      },
      LONG,
    );

    /** KB/AD-18: the server compares letters. What that costs is told, not hidden: see the report of the trial. */
    it.concurrent(
      "a stroke moved in the open page and in the saved file",
      async () => {
        const trial = await begin(["ann", "ben"]);
        const [ann, ben] = trial.people;
        const ids = [ann.write(), ann.write({ points: [0, 0, 70, 20, 10, 90] })];
        await together(trial.people);
        await saved(trial, [ann]);
        const cid = await RealCore.open("cid");
        await until("cid has the stroke", async () =>
          (await cid.file({ entry: trial.entryId })).bytes.toString("utf8").includes(ids[0]),
        );
        const one = ann.doc.elements.get(ids[0]);
        if (one === undefined) throw new Error("the stroke is gone");
        ann.do("move", { kind: "replace", elements: [{ ...one, x: 731 }] });
        await together(trial.people);
        const { bytes } = await cid.file({ entry: trial.entryId });
        const its = createPageModel(bytes.toString("utf8")).doc.elements.get(ids[0]);
        if (its === undefined) throw new Error("the file lacks the stroke");
        const put = await saveOutside(cid, trial, "outside", {
          kind: "replace",
          elements: [{ ...its, x: 258 }],
        });
        await sleep(1_500);
        await together(trial.people);
        console.log(
          "one stroke moved on both sides:",
          JSON.stringify(put),
          JSON.stringify(trial.ledger.losses(ben.text)),
        );
        // Whatever became of that one, the other is untouched and everybody sees the same.
        expect(ann.doc.elements.get(ids[1])).toBeDefined();
      },
      LONG,
    );

    it.concurrent(
      "a conflict copy arises and is merged by element",
      async () => {
        const trial = await begin(["ann", "ben"]);
        const { ledger, entryId, people } = trial;
        await Promise.all(people.map((page) => page.leave()));
        const [ann, ben] = people.map(({ core }) => core);
        const base = (await ann.file({ entry: entryId })).bytes.toString("utf8");
        await until("ben has it too", async () => {
          const [one, other] = await Promise.all(
            [ann, ben].map((core) => core.file({ entry: entryId })),
          );
          return one.revision === other.revision;
        });
        const write = (count: number) => {
          const model = createPageModel(base);
          for (let i = 0; i < count; i += 1) {
            const before = model.doc;
            const band = before.bands[i].id;
            model.apply({ kind: "add", elements: [strokeAt(newElementId(), band)] });
            ledger.note("write", before, model.doc);
          }
          return model.text;
        };
        // Ben's save waits on his device while Ann's goes to the drive.
        ben.offline();
        await until("ben is offline", async () => (await ben.state()).link !== "Connected");
        const mine = write(3);
        const queued = await ben.put({ entry: entryId }, mine);
        expect(queued.outcome).toBe("queued");
        expect((await ann.put({ entry: entryId }, write(2))).outcome).toBe("accepted");
        ben.online();
        await ben.connected();
        // What waits goes with the device's next round, which any other put makes.
        const path = trial.path.replace(".page", "-other.page");
        const next = await ben.put({ drive: "main", path, create: true }, base);
        console.log("what waited:", JSON.stringify(next.flushed), JSON.stringify(next.flush_error));
        let copy: { id: string; name: string } | undefined;
        await until("the copy is there", async () => {
          const { entries } = (await ann.call("files.ls", {
            drive: "main",
            path: "notes",
            limit: 500,
          })) as {
            entries: { id: string; name: string }[];
          };
          const stem = trial.path.slice("notes/".length).replace(".page.html", "");
          copy = entries.find(({ name }) => name.startsWith(stem) && name.includes("conflict"));
          return copy !== undefined;
        });
        const [theirs, other] = await Promise.all(
          [entryId, copy?.id].map(async (entry) => {
            const { bytes } = await ann.file({ entry });
            return bytes.toString("utf8");
          }),
        );
        expect(other).toBe(mine);
        const merged = bothOf(theirs, other);
        expect(ledger.losses(merged)).toEqual([]);
        const { revision } = await ann.file({ entry: entryId });
        await ann.put({ entry: entryId, expected_revision: revision }, merged);
        await Promise.all(people.map((page) => page.join()));
        await prove(trial);
      },
      LONG,
    );
  },
);

/** Stops the server for everybody: run by itself, with a server of its own (`-t restarted`). */
const why = missingWithout("KEEPERBOOK_RESTART");
describe.skipIf(why !== null)(`the server is restarted${why ? ` (${why})` : ""}`, () => {
  it(
    "in the middle of everybody's writing",
    async () => {
      const trial = await begin(["ann", "ben", "cid"], emptyPage(12));
      const { people, ledger } = trial;
      const id = people[0].box("start");
      await together(people);
      const all = async (count: number) => {
        for (let i = 0; i < count; i += 1) {
          for (const page of people) {
            if (i % 4 === 3) page.type(id, ledger.fresh(1));
            else page.write();
          }
          await sleep(25);
        }
      };
      await all(10);
      const down = control("down");
      await all(20);
      await down;
      await all(20);
      const up = control("up");
      await all(20);
      await up;
      console.log("back after a restart in", Math.round(await together(people)), "ms");
      await prove(trial);
    },
    LONG,
  );
});
