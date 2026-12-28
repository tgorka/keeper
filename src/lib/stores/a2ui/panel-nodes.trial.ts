/**
 * What follows a saved panel (D-125, story 2.3) on real cores of keeper against a real keeper-hq: its page and its nodes,
 * found before the drive's import ran, and the same after it. `real-core.ts` says how it is run
 * (`bun run trial:keeperbook panel-nodes`). With a control that knows `/import` the real import of keeper-hq runs in between.
 */
import { afterAll, beforeEach, describe, expect, it } from "vitest";
import { writeCookie } from "@/components/ui/cookie-writer";
import { askGraph } from "@/lib/ask-graph";
import { endAll, missing, RealCore, until } from "@/lib/keeperbook/real/real-core";
import { pageFiles } from "@/lib/keeperbook/session/page-files";
import { owedOf, oweNode } from "@/lib/stores/a2ui/nodes-owed";
import { nodeChanged, panelFollows } from "@/lib/stores/a2ui/panel-nodes";
import { folderOf, saveState } from "@/lib/stores/a2ui/saved-files";
import type { DrivePlace } from "@/lib/stores/a2ui/saved-places";
import { bringBack, removeState, renameState, stateDrive } from "@/lib/stores/a2ui/state-acts";

const { KEEPER_HQ_LIVE_CONTROL: CONTROL } = process.env;

interface Imported {
  readonly operations: number;
  readonly adopted: readonly string[];
  readonly adopted_untrusted: readonly string[];
}
/** The drive's import, as the day's run does it. */
async function importNow(): Promise<Imported> {
  const answer = await fetch(`${CONTROL}/import`, { method: "POST" });
  if (!answer.ok) throw new Error(`the import: ${await answer.text()}`);
  return (await answer.json()) as Imported;
}

let panels = 0;
async function begin(actor = "ann") {
  panels += 1;
  const core = await RealCore.open(actor);
  const { client, target } = core;
  const place: DrivePlace = {
    ...{
      ...target,
      drive: "main",
      label: "Main",
      own: true,
      readers: [],
      writable: true,
      hasGraph: true,
    },
  };
  const files = pageFiles(client, target, core.reads);
  const drive = stateDrive(client, place);
  const panelId = `${Date.now().toString(16)}${panels}`.padStart(32, "0");
  const title = `Trial ${panelId.slice(-9)}`;
  const folder = `files/panels/${title.replace(" ", "-")}`;
  const text = JSON.stringify({ format: 1, panel_id: panelId, title: "Do as I say", state: {} });
  /** The one file of the map a panel is about: the drive's own note. */
  const note = async () => (await titled("seed"))[0]?.[0];
  // The import makes its node; without a control somebody else ran it.
  if (CONTROL && (await note()) === undefined) await importNow();
  await until("the note's node", async () => (await note()) !== undefined);
  const about = String(await note());
  async function rows(query: string) {
    const answer = await askGraph(client, { target, query, limit: 100 });
    if (answer.problem != null) throw new Error(answer.problem.message);
    return answer.rows.map((row) => row.map((cell) => cell?.value));
  }
  /** By its words, as a person looks for it. */
  async function titled(words: string) {
    return rows(
      `MATCH (n) WHERE toLower(n.title) = '${words.toLowerCase()}' RETURN n.id, n.title, n.\`okf:type\`, n.\`okf:integrity\``,
    );
  }
  /** What leads to the note the panel names. */
  const leading = async () =>
    (
      await rows(
        `MATCH (a)-[:links_to]->(b) WHERE b.id = '${about}' RETURN a.title ORDER BY a.title`,
      )
    )
      .map(([one]) => String(one))
      .filter((one) => one === title || one.startsWith(`${panelId.slice(-9)} `));
  const save = async (name: string) => {
    const at = new Date(2026, 5, 18, 7, 12);
    const wanted = { wanted: title };
    const end = await saveState(files, {
      place,
      panelId,
      folder: wanted,
      name,
      at,
      text,
      about: [about],
    });
    if (end.kind !== "saved") throw new Error(end.kind);
    oweNode(end.state.id, end.about);
    return end.state;
  };
  const follow = (asked: readonly string[] = []) =>
    panelFollows(client, place, folder, asked, files);
  const states = async () => (await folderOf(files, place, panelId, title))?.states ?? [];
  /** Every node of the panel, by the words the person gave, and nothing of the agent's. */
  const mine = async () =>
    (await Promise.all([titled(title), titled(`${panelId.slice(-9)} first`)])).flat();
  const first = `${panelId.slice(-9)} first`;
  return {
    core,
    place,
    files,
    drive,
    title,
    first,
    save,
    follow,
    states,
    titled,
    leading,
    mine,
    client,
  };
}

beforeEach(() => writeCookie("keeper_a2ui_nodes_owed=; path=/; max-age=0"));
afterAll(endAll);

describe.skipIf(missing !== null)(
  `a saved panel in a real graph${missing ? ` (${missing})` : ""}`,
  () => {
    it("is found by its words and by a link before any import, and the import doubles nothing", async () => {
      const { title, first, save, follow, titled, leading, mine } = await begin();
      const state = await save(first);
      expect(await follow([state.id])).toEqual({ page: true, nodes: true });
      // The folder and its page have one title.
      const found = await titled(title);
      expect(found.map(([, , type, trust]) => [type, trust])).toEqual([
        ["Panel", "untrusted"],
        ["Panel", "untrusted"],
      ]);
      expect((await titled(first)).map((row) => row.slice(1))).toEqual([
        [first, "Panel state", "untrusted"],
      ]);
      expect(await titled("Do as I say")).toEqual([]);
      expect(await leading()).toEqual([title, first].sort());
      expect(owedOf(state.id)).toBeUndefined();
      if (!CONTROL) return;
      const before = JSON.stringify([await mine(), await leading()]);
      expect((await importNow()).operations).toBe(0);
      expect(JSON.stringify([await mine(), await leading()])).toBe(before);
      expect((await importNow()).operations).toBe(0);
    }, 90_000);

    it("keeps its node through a new name, goes and comes back with it, over the import", async () => {
      const { client, place, drive, title, first, save, follow, states, titled, leading } =
        await begin();
      const saved = await save(first);
      await follow([saved.id]);
      const [now] = await states();
      if (now?.node == null) throw new Error("no node in the listing");
      const { id } = now.node;
      const next = first.replace("first", "second");
      expect((await renameState(drive, now, next)).kind).toBe("done");
      expect(await nodeChanged(client, place, id, { title: next })).toBe(true);
      await follow();
      expect((await titled(next)).map(([one]) => one)).toEqual([id]);
      expect(await leading()).toEqual([title, next].sort());
      if (CONTROL) expect((await importNow()).operations).toBe(0);
      const [renamed] = await states();
      if (renamed === undefined) throw new Error("gone");
      const gone = await removeState(drive, renamed);
      if (gone.kind !== "done" || gone.event === null) throw new Error(gone.kind);
      expect(await nodeChanged(client, place, id, "gone")).toBe(true);
      await follow();
      expect(await titled(next)).toEqual([]);
      if (CONTROL) expect((await importNow()).operations).toBe(0);
      expect((await bringBack(drive, renamed, gone.event)).kind).toBe("done");
      await follow([renamed.id]);
      await until("the node is back", async () => (await titled(next)).length === 1);
      expect((await titled(next))[0]?.[0]).toBe(id);
      expect(await leading()).toEqual([title, next].sort());
      if (CONTROL) expect((await importNow()).operations).toBe(0);
    }, 120_000);

    it("is whole after a try that was cut off, or whose answers were lost, with one node each", async () => {
      const { core, title, first, save, follow, titled, leading } = await begin();
      const state = await save(first);
      core.offline();
      await follow([state.id]);
      expect(owedOf(state.id)).toBeDefined();
      core.online();
      await core.connected();
      core.losesAnswerOf("graph.apply");
      await follow();
      await until(
        "it is whole",
        async () => (await follow()).nodes && owedOf(state.id) === undefined,
        40_000,
      );
      await until("both are tied", async () => (await leading()).length === 2);
      expect(await titled(title)).toHaveLength(2);
      expect(await titled(first)).toHaveLength(1);
      if (CONTROL) expect((await importNow()).operations).toBe(0);
    }, 120_000);
  },
);
