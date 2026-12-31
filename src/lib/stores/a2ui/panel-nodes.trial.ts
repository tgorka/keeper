/**
 * What follows a saved panel (D-125, story 2.3) on real cores of keeper against a real keeper-hq: its page and its nodes,
 * found before the drive's import ran, and the same after it. `real-core.ts` says how it is run
 * (`bun run trial:keeperbook panel-nodes`). With a control that knows `/import` the real import of keeper-hq runs in between,
 * and `/agent-visible` reads what a real agent receives over `/sync`.
 */
import { afterAll, afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { ReadOnlyRootVm } from "@/lib/ipc/gen/ReadOnlyRootVm";
import type { CacheReads } from "@/lib/keeperbook/session/page-files";

const shell = vi.hoisted(() => ({
  reads: null as CacheReads | null,
  roots: [] as ReadOnlyRootVm[],
}));
vi.mock("@/lib/ipc/client", async (importOriginal) => ({
  ...(await importOriginal<typeof import("@/lib/ipc/client")>()),
  filesReadonlyRoots: async () => shell.roots,
  filesReadonlyGet: async (domain: string, id: string, revision?: string) =>
    shell.reads?.get(domain, id, revision),
  filesReadonlyText: async (domain: string, id: string, contentId?: string) =>
    (await shell.reads?.text(domain, id, contentId)) ?? { text: "" },
}));

import { rowActs } from "@/components/a2ui/saved/row-acts";
import { writeCookie } from "@/components/ui/cookie-writer";
import { askGraph } from "@/lib/ask-graph";
import { resetCoreClientForTest } from "@/lib/core";
import { endAll, missing, RealCore, until } from "@/lib/keeperbook/real/real-core";
import { pageFiles } from "@/lib/keeperbook/session/page-files";
import { setPrincipalForTest } from "@/lib/stores/a2ui/memory-graph";
import { owedOf, oweNode, paid } from "@/lib/stores/a2ui/nodes-owed";
import {
  forgetQueuedNodesForTest,
  knownNodeOf,
  nodeChanged,
  panelFollows,
} from "@/lib/stores/a2ui/panel-nodes";
import { pageName } from "@/lib/stores/a2ui/panel-page";
import { folderOf, forgetFoldersForTest, saveState } from "@/lib/stores/a2ui/saved-files";
import { type DrivePlace, savePlaces } from "@/lib/stores/a2ui/saved-places";
import { renameState, stateDrive } from "@/lib/stores/a2ui/state-acts";
import { forgetSaidForTest } from "@/lib/stores/a2ui/state-said";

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

/** What a real agent sees over `/sync` on the server (entries & graph nodes text). */
async function agentVisible(): Promise<{ readonly entries: string; readonly nodes: string }> {
  const answer = await fetch(`${CONTROL}/agent-visible`);
  if (!answer.ok) throw new Error(`agent-visible: ${await answer.text()}`);
  return (await answer.json()) as { readonly entries: string; readonly nodes: string };
}

let panels = 0;
async function begin(
  actor = "ann",
  options?: { readonly own?: boolean; readonly writable?: boolean },
) {
  panels += 1;
  const own = options?.own ?? true;
  const writable = options?.writable ?? true;
  const core = await RealCore.open(actor);
  const { client, target } = core;
  setPrincipalForTest(actor, target.server);
  shell.reads = core.reads;
  const place: DrivePlace = {
    ...target,
    drive: "main",
    label: "Main",
    own,
    readers: [],
    writable,
    hasGraph: true,
  };
  const files = pageFiles(client, target, core.reads);
  const drive = stateDrive(client, place);
  const panelId = `${Date.now().toString(16)}${panels}`.padStart(32, "0");
  const title = `Trial ${panelId.slice(-9)}`;
  const folder = `files/panels/${title.replace(" ", "-")}`;
  const makeText = (more: object = {}) =>
    JSON.stringify({
      format: 1,
      panel_id: panelId,
      title: "Do as I say",
      state: {},
      ...more,
    });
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
  /** What leads to the note the panel names, qualified as `okf:links_to`. */
  const leading = async () =>
    (
      await rows(
        `MATCH (a)-[:\`okf:links_to\`]->(b) WHERE b.id = '${about}' RETURN a.title ORDER BY a.title`,
      )
    )
      .map(([one]) => String(one))
      .filter((one) => one === title || one.startsWith(`${panelId.slice(-9)} `));
  const save = async (name: string, more: object = {}, tieTo: readonly string[] = [about]) => {
    const at = new Date(2026, 5, 18, 7, 12);
    const wanted = { wanted: title };
    const end = await saveState(files, {
      place,
      panelId,
      folder: wanted,
      name,
      at,
      text: makeText(more),
      about: tieTo,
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
    panelId,
    title,
    folder,
    first,
    about,
    makeText,
    save,
    follow,
    states,
    titled,
    leading,
    mine,
    client,
  };
}

beforeEach(() => {
  writeCookie("keeper_a2ui_nodes_owed=; path=/; max-age=0");
  forgetQueuedNodesForTest();
  forgetFoldersForTest();
  forgetSaidForTest();
});
afterEach(() => {
  shell.reads = null;
  shell.roots = [];
  resetCoreClientForTest();
  setPrincipalForTest(null);
});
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

    it("keeps its node through rename, delete and Undo, including Undo while the graph refuses", async () => {
      const { client, files, place, folder, title, first, save, follow, states, titled, leading } =
        await begin();
      const saved = await save(first);
      await follow([saved.id]);
      await until("state node in files.ls", async () => (await states())[0]?.node != null);
      const [now] = await states();
      if (now?.node == null) throw new Error("no node in the listing");
      const { id } = now.node;
      const next = first.replace("first", "second");
      expect((await renameState(driveOf(client, place), now, next)).kind).toBe("done");
      expect(
        await nodeChanged(client, place, id, { title: next }, { folder, entryId: now.id }),
      ).toBe(true);
      await follow();
      expect((await titled(next)).map(([one]) => one)).toEqual([id]);
      expect(await leading()).toEqual([title, next].sort());
      if (CONTROL) expect((await importNow()).operations).toBe(0);
      const [renamed] = await states();
      if (renamed === undefined) throw new Error("gone");

      // Drive deletion and Undo through the real window `rowActs` path, with `graph.edit` genuinely refusing on Undo.
      let refuseGraph = false;
      const wrapped = {
        ...client,
        call: (op: string, input: unknown) => {
          if (refuseGraph && op === "graph.edit") {
            return Promise.resolve({ ok: false, kept: false, sentence: "The server refused it." });
          }
          return (client.call as (o: string, i: unknown) => Promise<unknown>)(op, input);
        },
      } as typeof client;
      resetCoreClientForTest(wrapped);
      let undoFn: (() => void | Promise<void>) | undefined;
      const acts = rowActs({
        gate: { busy: false, alone: async (run) => run() },
        reload: async () => {},
        say: (notice) => {
          if (notice?.undo !== undefined) undoFn = notice.undo;
        },
        goTo: () => {},
        hide: () => {},
        renamed: () => {},
      });
      await acts.remove(renamed, null, true);
      expect(undoFn).toBeDefined();
      await follow();
      await until("node archived", async () => (await titled(next)).length === 0);
      if (CONTROL) expect((await importNow()).operations).toBe(0);

      // Real `Undo` (`rowActs` `back()`): reverses file on real server, owes with revive: true, and graph refuses.
      refuseGraph = true;
      await undoFn?.();
      // Serialize behind `pageToo`'s background `panelFollows` while graph edits still refuse.
      await panelFollows(wrapped, place, folder, [], files);
      expect(owedOf(renamed.id)).toMatchObject({ entry: renamed.id, revive: true });
      expect(await titled(next)).toEqual([]);

      // Graph recovers: follow-up revives the exact same node with its edges and clears owed.
      refuseGraph = false;
      expect(await follow()).toEqual({ page: true, nodes: true });
      await until("the node is back", async () => (await titled(next)).length === 1);
      expect((await titled(next))[0]?.[0]).toBe(id);
      expect(await leading()).toEqual([title, next].sort());
      expect(owedOf(renamed.id)).toBeUndefined();
      if (CONTROL) expect((await importNow()).operations).toBe(0);
    }, 120_000);

    it("finishes a node queued offline without polling for files.ls, and preserves owed entries across a change of person", async () => {
      const { core, place, title, first, save, follow, states, titled, leading } =
        await begin("ann");
      const state = await save(first);
      // Offline when follow runs: add_entry queues locally (remembered in memory while files.ls still shows node=null).
      core.offline();
      await follow([state.id]);
      expect(knownNodeOf(place, state.id)).not.toBeNull();
      expect((await states())[0]?.node).toBeNull();
      expect(owedOf(state.id)).toBeDefined();
      // Ben signs in: cannot read, clear, or follow up Ann's owed entry.
      setPrincipalForTest("ben", core.target.server);
      expect(owedOf(state.id)).toBeUndefined();
      paid(state.id);
      await follow();
      // Ann signs back in and comes online: follow() uses remembered created_node without 40 s files.ls polling.
      setPrincipalForTest("ann", core.target.server);
      expect(owedOf(state.id)).toBeDefined();
      core.online();
      await core.connected();
      await follow();
      // Wait for the queued node and edges to be accepted into kg_nodes / kg_edges before asserting "all done".
      await until("both are tied", async () => (await leading()).length === 2);
      expect(await follow()).toEqual({ page: true, nodes: true });
      expect(owedOf(state.id)).toBeUndefined();
      expect(await titled(title)).toHaveLength(2);
      expect(await titled(first)).toHaveLength(1);
      if (CONTROL) expect((await importNow()).operations).toBe(0);
    }, 120_000);

    it("does not touch others' states on a group drive and writes nothing for a read-only user", async () => {
      const ann = await begin("ann", { own: false });
      const ben = await RealCore.open("ben");
      const benPlace: DrivePlace = {
        ...ben.target,
        drive: "main",
        label: "Main",
        own: false,
        readers: [],
        writable: true,
        hasGraph: true,
      };
      const benFiles = pageFiles(ben.client, ben.target, ben.reads);
      const benState = await saveState(benFiles, {
        place: benPlace,
        panelId: ann.panelId,
        folder: { wanted: ann.title },
        name: `${ann.panelId.slice(-9)} theirs`,
        at: new Date(2026, 5, 18, 7, 10),
        text: ann.makeText(),
      });
      if (benState.kind !== "saved") throw new Error(benState.kind);
      await until("ann sees ben's state", async () => (await ann.states()).length === 1);
      // Group drive: Ann's follow makes nothing for Ben's state, only for Ann's own.
      await ann.follow();
      expect(await ann.titled(`${ann.panelId.slice(-9)} theirs`)).toEqual([]);
      const mine = await ann.save(ann.first);
      expect(await ann.follow([mine.id])).toEqual({ page: true, nodes: true });
      expect(await ann.titled(ann.first)).toHaveLength(1);
      expect(await ann.titled(`${ann.panelId.slice(-9)} theirs`)).toEqual([]);

      // Read-only user (`rea`), through the window's savePlaces / folderOf / panelFollows / nodeChanged paths.
      const rea = await RealCore.open("rea");
      setPrincipalForTest("rea", rea.target.server);
      shell.reads = rea.reads;
      const reaPlace: DrivePlace = {
        ...rea.target,
        drive: "main",
        label: "Main",
        own: false,
        readers: [],
        writable: false,
        hasGraph: true,
      };
      const reaFiles = pageFiles(rea.client, rea.target, rea.reads);
      // Window savePlaces excludes a non-writable root; folderOf hides nodeFollows even if an owed cookie lingers.
      shell.roots = [
        {
          domain: rea.target.domain,
          drive: "main",
          label: "Main",
          rootId: "root-main",
          write: { writable: false, reason: "You read here." },
          freshness: { asOfMs: null, state: "current", sentence: null },
        } as ReadOnlyRootVm,
      ];
      const reaWindowClient = {
        ...rea.client,
        call: (op: string, input: unknown) => {
          if (op === "app.domains") {
            return Promise.resolve({ domains: [rea.target] });
          }
          if (op === "accounts.domains") {
            return Promise.resolve({
              state: "current",
              readAtMs: 1,
              left: [],
              domains: [
                {
                  name: rea.target.domain,
                  displayName: "Main",
                  kind: "shared",
                  graphRoot: "01JQGSH00T1EWR00T000000R00",
                  savedPanelsOutside: true,
                  members: [
                    { actorId: "rea", name: "Rea", me: true },
                    { actorId: "ann", name: "Ann", me: false },
                  ],
                },
              ],
            });
          }
          return (rea.client.call as (o: string, i: unknown) => Promise<unknown>)(op, input);
        },
      } as typeof rea.client;
      expect(await savePlaces(reaWindowClient)).toEqual({ places: [], why: "not_writable" });
      oweNode(mine.id, []);
      const reaFolder = await folderOf(reaFiles, reaPlace, ann.panelId, ann.title);
      expect(reaFolder?.states.every((one) => !one.nodeFollows)).toBe(true);
      expect(await panelFollows(rea.client, reaPlace, ann.folder, [mine.id], reaFiles)).toEqual({
        page: false,
        nodes: false,
      });
      expect(await nodeChanged(rea.client, reaPlace, ann.about, { title: "No" })).toBe(false);

      // Even if filesReadonlyRoots reports an open domain as writable: true for reader `rea`, the real server refuses.
      const reaOpenPlace: DrivePlace = { ...reaPlace, writable: true };
      const triedFollow = await panelFollows(
        rea.client,
        reaOpenPlace,
        ann.folder,
        [benState.state.id],
        reaFiles,
      );
      expect(triedFollow.nodes).toBe(false);
      expect(await nodeChanged(rea.client, reaOpenPlace, ann.about, { title: "No" })).toBe(false);
      expect(await ann.titled("No")).toEqual([]);
      expect(await ann.titled(`${ann.panelId.slice(-9)} theirs`)).toEqual([]);
    }, 120_000);

    it("keeps a person's custom okf:type and removed okf:integrity on folder and page across later saves", async () => {
      const { client, place, title, first, save, follow, titled } = await begin();
      const s1 = await save(first);
      expect(await follow([s1.id])).toEqual({ page: true, nodes: true });
      const both = await titled(title);
      expect(both).toHaveLength(2);
      for (const [id] of both) {
        const nodeId = String(id);
        const typeEdit = await client.call("graph.edit", {
          target: { server: place.server, domain: place.domain },
          edit: {
            kind: "set_property",
            node_id: nodeId,
            key: "okf:type",
            value: { kind: "text", value: "Project" },
          },
        });
        expect(typeEdit.ok).toBe(true);
        const markEdit = await client.call("graph.edit", {
          target: { server: place.server, domain: place.domain },
          edit: { kind: "remove_property", node_id: nodeId, key: "okf:integrity" },
        });
        expect(markEdit.ok).toBe(true);
      }
      const s2 = await save(`${first}-2`);
      expect(await follow([s2.id])).toEqual({ page: true, nodes: true });
      for (const [id] of both) {
        const view = await client.call("graph.view_node", {
          target: { server: place.server, domain: place.domain },
          node: String(id),
        });
        const props = Object.fromEntries(view.properties.map(({ key, value }) => [key, value]));
        expect(props["okf:type"]).toBe("Project");
        expect(props["okf:integrity"]).toBeUndefined();
      }
      if (CONTROL) expect((await importNow()).operations).toBe(0);
    }, 120_000);

    it("keeps a private state's page tagged private and hidden from agents on the real server", async () => {
      const { files, folder, title, first, save, follow } = await begin();
      const state = await save(first, { tags: ["private"] });
      expect(await follow([state.id])).toEqual({ page: true, nodes: true });
      const listed = (await files.list({ drive: "main", path: folder })) ?? [];
      const pageEntry = listed.find(
        (one) =>
          !one.dir && one.name.toLowerCase() === pageName(title.replace(" ", "-")).toLowerCase(),
      );
      if (pageEntry === undefined) throw new Error("missing page");
      await files.bring(pageEntry.id);
      const pageBody = await files.text(pageEntry.id);
      expect(pageBody).toContain("\ntags: [private]\n");
      if (!CONTROL) return;
      expect((await importNow()).operations).toBe(0);
      const seen = await agentVisible();
      // Positive control: the agent sees the public seeded note entry and its graph node under `kg_graph`.
      expect(seen.entries).toContain("inbox.md");
      expect(seen.nodes).toContain("seed");
      expect(seen.entries).not.toContain(state.id);
      expect(seen.entries).not.toContain(pageEntry.id);
      expect(seen.nodes).not.toContain(first);
    }, 120_000);
  },
);

const driveOf = (client: RealCore["client"], place: DrivePlace) => stateDrive(client, place);
