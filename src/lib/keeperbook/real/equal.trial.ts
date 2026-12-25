/**
 * What two people did alike, one of them offline or dead, while the page was closed and opened anew: only the text can tell
 * then. The same letters in the same place may come out once (`docs/keeperbook.md`, "What is kept until the file has it").
 * That is the only thing: other letters, the same ones elsewhere, strokes and pictures stay both.
 */
import { afterAll, describe, expect, it } from "vitest";
import { newElementId } from "../page-model";
import { imageAt, type Someone, strokeAt, THROUGH } from "./live-page";
import { endAll, missing, sleep, until } from "./real-core";
import { begin, prove, together, told } from "./trial";

afterAll(endAll);

interface Case {
  readonly what: string;

  readonly ann: (page: Someone, box: string) => void;
  readonly ben: (page: Someone, box: string) => void;
  /** What has to stand there in the end, and how often: exactly, or at least and at most. */
  readonly after?: Readonly<Record<string, number | readonly [number, number]>>;
  readonly things?: number;
}

const put = (letters: string, at?: number) => (page: Someone, box: string) =>
  page.type(box, letters, at);
const draw = (page: Someone) =>
  void page.do("write", {
    kind: "add",
    elements: [strokeAt(newElementId(), page.firstBand, [0, 0, 40, 30])],
  });
const picture = (page: Someone) =>
  void page.do("picture", {
    kind: "add",
    elements: [imageAt(newElementId(), page.firstBand, "assets/a.png")],
  });

const CASES: readonly Case[] = [
  // Accepted: once or twice, never less.
  { what: "the same letter in the same place", ann: put("x"), ben: put("x"), after: { x: [1, 2] } },
  {
    what: "the same word in the same place",
    ann: put(" cat"),
    ben: put(" cat"),
    after: { cat: [1, 2] },
  },
  // Everything beyond that has to stay.
  { what: "other letters in the same place", ann: put("x"), ben: put("z"), after: { x: 1, z: 1 } },
  { what: "the same letter one place further", ann: put("x"), ben: put("x", 4), after: { x: 2 } },
  { what: "the same letter one place before", ann: put("x", 4), ben: put("x"), after: { x: 2 } },
  {
    what: "the same word at the other end",
    ann: put("cat ", 0),
    ben: put(" cat"),
    after: { cat: 2 },
  },
  {
    what: "a word the other has in a longer sentence there",
    ann: put(" cat"),
    ben: put(" my cat sleeps"),
    after: { cat: 2, my: 1, sleeps: 1 },
  },
  {
    what: "a longer sentence with the other's word in it",
    ann: put(" my cat sleeps"),
    ben: put(" cat"),
    after: { cat: 2, my: 1, sleeps: 1 },
  },
  { what: "two equal strokes", ann: draw, ben: draw, things: 3 },
  { what: "two equal pictures", ann: picture, ben: picture, things: 3 },
];
const cases = CASES.flatMap((one) => ["killed", "on the screen"].map((how) => ({ ...one, how })));

describe.skipIf(missing !== null || THROUGH !== "session")(
  `both did the same${missing ? ` (${missing})` : ""}`,
  () => {
    it.concurrent.each(cases)("$what, one offline and $how", async (one) => {
      const trial = await begin(["ann", "ben"]);
      const [ann, ben] = trial.people;
      const id = ann.box("start");
      await together(trial.people);
      ann.core.offline();
      await until("ann's page knows it", () => ann.isAway);
      one.ann(ann, id);
      await sleep(1_500);
      if (one.how === "killed") {
        ann.drop();
        await ann.core.kill();
      }
      one.ben(ben, id);
      await ben.flush();
      const opening = async (close_if_alone: boolean) => {
        const joined = await ben.core.call("files.live_join", { entry_id: trial.entryId });
        await ben.core.call("files.live_leave", { entry_id: trial.entryId, close_if_alone });
        return joined.opening;
      };
      const before = await opening(false);
      await ben.leave();
      await until("the page is another opening", async () => (await opening(true)) !== before);
      await ben.join();
      ann.core.online();
      if (one.how === "killed") {
        await ann.core.startAgain();
        await ann.core.connected();
        await ann.join();
      }
      await prove(trial);
      await told(trial, async () => {
        expect(ann.doc.elements.size).toBe(one.things ?? 1);
        const box = ann.doc.elements.get(id);
        const words = box?.type === "text" ? box.html : "gone";
        console.log(`alike: ${one.what}, ${one.how}: ${words}, ${ann.doc.elements.size} things`);
        for (const [word, times] of Object.entries(one.after ?? {})) {
          // "start" has none of the letters that are counted alone.
          const stands = words.split(word).length - 1;
          const [least, most] = typeof times === "number" ? [times, times] : times;
          expect(stands, `${word} in "${words}"`).toBeGreaterThanOrEqual(least);
          expect(stands, `${word} in "${words}"`).toBeLessThanOrEqual(most);
        }
      });
    }, 90_000);
  },
);
