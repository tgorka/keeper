/**
 * OKR-2 on the real thing: the app is killed right after a letter or a move, and opened again. What was written comes
 * back from the page's journal, from the core's own draft, from its outbox or from the server: once.
 */
import { afterAll, describe, expect, it } from "vitest";
import { SessionPage, THROUGH } from "./live-page";
import { endAll, missing, sleep, until } from "./real-core";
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

    /** The old commits then reach a document that is another one, made of the file's text. */
    it.concurrent.each([
      { what: "a stroke and a letter", how: "offline" },
      { what: "a stroke and a letter", how: "offline, and the app goes on" },
      { what: "letters alone", how: "offline" },
      { what: "letters alone", how: "offline, and the app goes on" },
      { what: "a stroke and a letter", how: "offline, left and opened again there" },
      { what: "letters alone", how: "offline, left and opened again there" },
    ])("$what, $how, while the other closes the page and opens it again", async ({ what, how }) => {
      const trial = await begin(["ann", "ben"]);
      const [ann, ben] = trial.people;
      const id = ann.box("words");
      await together(trial.people);
      ann.core.offline();
      await until("ann's page knows it", () => ann.isAway);
      if (what !== "letters alone") ann.write();
      for (let i = 0; i < 3; i += 1) {
        ann.type(id, trial.ledger.fresh(1), i);
        await sleep(300);
      }
      await sleep(1_500);
      if (how === "offline") {
        ann.drop();
        await ann.core.kill();
      }
      if (how === "offline, left and opened again there") {
        await ann.leave();
        // Nobody can say whether it is live there.
        if (ann instanceof SessionPage) ann.mustBeLive = false;
        await ann.join();
        ann.type(id, trial.ledger.fresh(1));
        await sleep(1_000);
      }
      const opening = async (close_if_alone: boolean) => {
        const told = await ben.core.call("files.live_join", { entry_id: trial.entryId });
        await ben.core.call("files.live_leave", { entry_id: trial.entryId, close_if_alone });
        return told.opening;
      };
      const before = await opening(false);
      await ben.leave();
      // Ann's connection may still count there for a while.
      await until("the page is another opening", async () => (await opening(true)) !== before);
      await ben.join();
      ben.write();
      ann.core.online();
      if (how === "offline") {
        await ann.core.startAgain();
        await ann.core.connected();
        await ann.join();
      }
      await prove(trial);
      expect(ann.doc.elements.size).toBe(what === "letters alone" ? 2 : 3);
    }, 90_000);

    /** Two people's equal letters are two letters: nothing but who typed them tells them apart. */
    it.concurrent.each([
      { first: "nothing of hers had arrived", how: "killed" },
      { first: "a letter of hers had arrived", how: "killed" },
      { first: "a letter of hers had arrived", how: "on the screen" },
    ])("both type the same letter in one place, $first, $how, in another opening", async (one) => {
      const trial = await begin(["ann", "ben"]);
      const [ann, ben] = trial.people;
      const id = ann.box("start");
      await together(trial.people);
      if (one.first === "a letter of hers had arrived") {
        ann.type(id, "q");
        await together(trial.people);
        // The next one goes the same way, and is not known to have arrived.
        ann.type(id, "w");
        void ann.flush();
      }
      await sleep(40);
      ann.core.offline();
      await until("ann's page knows it", () => ann.isAway);
      ann.type(id, "x");
      await sleep(1_500);
      if (one.how === "killed") {
        ann.drop();
        await ann.core.kill();
      }
      ben.type(id, "x");
      await ben.flush();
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
      if (one.how === "killed") {
        await ann.core.startAgain();
        await ann.core.connected();
        await ann.join();
      }
      await prove(trial);
      const box = ann.doc.elements.get(id);
      const words = box?.type === "text" ? box.html : "gone";
      const wanted = one.first === "a letter of hers had arrived" ? "qwxx" : "xx";
      const typed = [...words.replace("start", "")].sort().join("");
      console.log(`equal letters, ${one.first}, ${one.how}: ${words}`);
      expect(typed).toBe(wanted);
    }, 90_000);
  },
);
