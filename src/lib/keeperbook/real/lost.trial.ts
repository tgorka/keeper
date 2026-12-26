/**
 * What waits for the server is lost on this device, or refused, or gets there in part. The core's own draft is then the only copy,
 * so these go through the live session alone, without the page's journal: the draft may only go once the server has every letter.
 */
import { afterAll, describe, expect, it } from "vitest";
import { isConflictCopy, isPageName } from "../page-name";
import { Ledger, LivePage, SessionPage } from "./live-page";
import { endAll, giveRole, missing, RealCore, sleep, until } from "./real-core";
import { emptyPage, holds, prove, type Trial, together, told } from "./trial";

afterAll(endAll);

/** How long the core may take to write its draft (`DRAFT_EVERY`, a second), and some more. */
const ON_THE_DISK = 1_600;
let files = 0;
const run = Date.now().toString(36);

async function made(cores: readonly RealCore[], name: string, text: string) {
  files += 1;
  const path = `notes/${run}-${files}.${name}`;
  const { outcome, entry_id } = await cores[0].put({ drive: "main", path, create: true }, text);
  expect(outcome).toBe("accepted");
  await Promise.all(cores.map((core) => holds(core, String(entry_id))));
  return { path, entryId: String(entry_id) };
}

async function begin(actors: readonly string[]): Promise<Trial> {
  const cores = await Promise.all(actors.map((actor) => RealCore.open(actor)));
  const file = await made(cores, "page.html", emptyPage());
  const ledger = new Ledger();
  const people = cores.map((core) => new LivePage(core, file.entryId, ledger));
  await Promise.all(people.map((one) => one.join()));
  return { ...file, ledger, people };
}

/** The server closes the file, whoever is still counted at it, and `core` opens it: another opening. */
async function openedAnew(core: RealCore, entry_id: string, before: unknown): Promise<void> {
  await core.closeLive(entry_id);
  await until("the file is another opening", async () => {
    const { opening, status } = await core.call("files.live_join", { entry_id });
    return status === "live" && opening !== before;
  });
}

/** Nothing of `trial` is on the disk of its first person any more, once the server has it all. */
const noDraftLeft = ([one]: Trial["people"]) =>
  until("the draft goes", () => one.core.drafts().length === 0, 30_000);

describe.skipIf(missing !== null)(
  `what waited is lost or refused${missing ? ` (${missing})` : ""}`,
  () => {
    it.concurrent.each([
      { how: "under the running app", when: "offline" },
      { how: "under the running app", when: "online" },
      { how: "with the app killed", when: "offline" },
      { how: "with the app killed", when: "online" },
    ])("the replica is lost $how, $when", async ({ how, when }) => {
      const trial = await begin(["ann", "ben"]);
      const [ann, ben] = trial.people;
      const id = ann.box("words");
      await together(trial.people);
      await told(trial, async () => {
        for (let round = 0; round < 4; round += 1) {
          if (when === "offline") {
            ann.core.offline();
            await until("ann's page knows it", () => ann.isAway);
          }
          for (let i = 0; i < 3; i += 1) {
            ann.type(id, trial.ledger.fresh(1));
            ann.write();
            ben.type(id, trial.ledger.fresh(1), 0);
            await sleep(40);
          }
          await ann.flush();
          if (when === "offline") await sleep(ON_THE_DISK);
          if (how === "under the running app") {
            await ann.core.replicaAnew();
            ann.core.online();
            await holds(ann.core, trial.entryId);
          } else {
            // Taken by the core and flushed: from here on it is the core's to keep. For a second over a standing connection
            // only the replica has it (`OWED_GRACE`); that both are lost in that second is not tried here.
            const { core } = ann;
            await until("it is with the server or in a draft", async () => {
              return core.drafts().length > 0 || (await core.state()).pending === 0;
            });
            ann.drop();
            await ann.core.kill();
            ann.core.loseReplica();
            ann.core.online();
            await ann.core.startAgain();
            await ann.core.connected();
            await ann.join();
          }
          await together(trial.people);
          expect(trial.ledger.losses(ann.text)).toEqual([]);
        }
      });
      await prove(trial);
      await noDraftLeft(trial.people);
    }, 170_000);

    /** The outbox has the first of two acts, as when the disk is full at the second, and the file is opened anew meanwhile. */
    it.concurrent.each([
      1, 2, 3,
    ])("two acts over an empty file, one of them on its way, run %i", async () => {
      const [ann, ben] = await Promise.all(["ann", "ben"].map((it) => RealCore.open(it)));
      const { entryId: entry_id } = await made([ann, ben], "md", "");
      // A page that is followed looks at its row, and keeps its draft, by itself.
      const follow = (core: RealCore) =>
        core.client.watch(
          "files.live_follow",
          { target: core.target, entry_id },
          { onEvent: () => {} },
        );
      const join = (core: RealCore) => core.call("files.live_join", { entry_id });
      const write = async (words: string) => {
        const at = String((await join(ann)).text).length;
        follow(ann);
        const splices = [{ from: at, to: at, insert: `${words}\n` }];
        const { accepted } = await ann.call("files.live_edit", { entry_id, splices, flush: true });
        expect(accepted).toBe(true);
        await sleep(ON_THE_DISK);
      };
      const { opening } = await join(ann);
      ann.offline();
      await until("ann's core knows it", async () => (await ann.state()).link !== "Connected");
      await write("the first act");
      await ann.kill();
      const putBack = ann.keepReplica();
      await ann.startAgain();
      await write("the second act");
      await ann.kill();
      putBack();
      expect(JSON.stringify(ann.drafts())).toContain("the second act");
      await openedAnew(ben, entry_id, opening);
      ann.online();
      await ann.startAgain();
      await ann.connected();
      await join(ann);
      follow(ann);
      const read = async (core: RealCore) => String((await join(core)).text);
      await until("both are with ben", async () => {
        await read(ann);
        const text = await read(ben);
        return text.includes("the first act") && text.includes("the second act");
      });
      await until("the draft goes", () => ann.drafts().length === 0).catch((error: unknown) => {
        throw new Error(`${String(error)}: ${JSON.stringify(ann.drafts())}`);
      });
      const text = await read(ben);
      const times = (words: string) => text.split(words).length - 1;
      console.log(`empty: ${times("the first act")} and ${times("the second act")} times`);
      expect([times("the first act"), times("the second act")]).toEqual([1, 1]);
    }, 120_000);

    /**
     * The draft of an older keeper does not say what its words were written on, and the file is another by now: they come beside it
     * as they are, once, and open as a page. Twice, so that the second copy finds the first.
     */
    it("a draft over an unknown ground goes beside the page", async () => {
      const trial = await begin(["ann", "ben"]);
      const [ann, ben] = trial.people;
      ann.box("words");
      await together(trial.people);
      const mine: string[] = [];
      const copies = async () => {
        const listed = await ben.core.call("files.ls", { drive: "main", path: "notes" });
        const stem = `${trial.path.slice("notes/".length, -".page.html".length)}.page.sync-conflict-`;
        const entries = (listed.entries ?? listed.items) as { id: string; name: string }[];
        return entries.filter(({ name }) => name.startsWith(stem));
      };
      for (let round = 1; round <= 2; round += 1) {
        const { opening } = await ben.core.call("files.live_join", { entry_id: trial.entryId });
        ann.core.offline();
        await until("ann's page knows it", () => ann.isAway);
        // Into the core alone, and not into the page's ledger: they are to be in the copy.
        const at = { entry_id: trial.entryId };
        const before = String((await ann.core.call("files.live_join", at)).text);
        const from = before.indexOf("</section>");
        const box = `<div id="copy00000${round}" class="t" style="left:200px;top:5px;width:400px">round ${round}</div>\n`;
        const { accepted } = await ann.core.call("files.live_edit", {
          ...at,
          splices: [{ from, to: from, insert: box }],
          flush: true,
        });
        expect(accepted).toBe(true);
        mine.push(String((await ann.core.call("files.live_join", at)).text));
        await sleep(ON_THE_DISK);
        ann.drop();
        await ann.core.kill();
        ann.core.agesDrafts();
        ben.write();
        await ben.flush();
        await openedAnew(ben.core, trial.entryId, opening);
        ann.core.online();
        await ann.core.startAgain();
        await ann.core.connected();
        await ann.join();
        await until("the copy is in the drive", async () => (await copies()).length === round);
        await until("nothing waits here", () => ann.core.owesNothing(), 30_000);
        expect(ann.text).not.toContain(`round ${round}<`);
      }
      const there = await copies();
      const texts = await Promise.all(
        there.map(async (one) => (await ben.core.file({ entry: one.id })).bytes.toString("utf8")),
      );
      expect(texts.sort()).toEqual([...mine].sort());
      for (const one of there) {
        console.log(`the copy: ${one.name}`);
        expect(isPageName(one.name) && isConflictCopy(one.name)).toBe(true);
        const page = new SessionPage(ben.core, one.id, new Ledger());
        await page.join();
        expect(page.isLive && page.mayWrite).toBe(true);
        expect([...page.doc.elements.keys()].filter((it) => it.startsWith("copy"))).toHaveLength(1);
        await page.leave();
      }
      // The page itself lost nothing of what was agreed.
      await prove(trial, [ben]);
    }, 170_000);

    /** The right to write is taken for a while, and the question how the file stands is never answered. */
    it("an edit is refused, and the app is killed", async () => {
      const trial = await begin(["ann", "ben"]);
      const [ann, ben] = trial.people;
      const id = ann.box("words");
      await together(trial.people);
      await told(trial, async () => {
        ann.core.neverAsks("live_status");
        await giveRole("ann", "reader");
        try {
          ann.type(id, trial.ledger.fresh(1));
          ann.write();
          await ann.flush();
          await until("the edit is answered", async () => (await ann.core.state()).pending === 0);
          await sleep(ON_THE_DISK);
          console.log(`refused: ${ann.told}, drafts: ${ann.core.drafts().length}`);
          ann.drop();
          await ann.core.kill();
          expect(ann.core.drafts().length).toBe(1);
        } finally {
          await giveRole("ann", "owner");
        }
        ann.core.neverAsks(null);
        const { opening } = await ben.core.call("files.live_join", { entry_id: trial.entryId });
        await ben.leave();
        await openedAnew(ben.core, trial.entryId, opening);
        await ben.join();
        await ann.core.startAgain();
        await ann.core.connected();
        await ann.join();
      });
      await prove(trial);
      await noDraftLeft(trial.people);
    }, 120_000);
  },
);
