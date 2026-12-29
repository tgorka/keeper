import { afterEach, beforeEach, describe, expect, it } from "vitest";
import { writeCookie } from "@/components/ui/cookie-writer";
import { pageFiles } from "@/lib/keeperbook/session/page-files";
import { createMemoryDrive, MEMORY_SERVER } from "@/lib/stores/a2ui/memory-drive";
import { createMemoryGraph, setPrincipalForTest } from "@/lib/stores/a2ui/memory-graph";
import { OUTSIDE_TITLE, owedOf, oweNode, paid } from "@/lib/stores/a2ui/nodes-owed";
import { forgetQueuedNodesForTest, nodeChanged, panelFollows } from "@/lib/stores/a2ui/panel-nodes";
import { forgetFoldersForTest, saveState } from "@/lib/stores/a2ui/saved-files";
import type { DrivePlace } from "@/lib/stores/a2ui/saved-places";
import { forgetSaidForTest } from "@/lib/stores/a2ui/state-said";

const FOLDER = "files/panels/Dawn-bird-count";
const PAGE = `${FOLDER}/Dawn-bird-count.panel.md`;
const PANEL = "a".repeat(32);
const node = (n: number) => `01JQ0KF00000000000000${String(n).padStart(5, "0")}`;
const text = (more: object = {}, n = 1) =>
  `${JSON.stringify({ format: 1, panel_id: PANEL, title: "Agent’s words", state: { n }, ...more })}\n`;

const readsOf = (drive: ReturnType<typeof createMemoryDrive>) => ({
  get: drive.shell.filesReadonlyGet,
  text: drive.shell.filesReadonlyText,
  bytes: async () => new ArrayBuffer(0),
});

function begin(own = true, hasGraph = true) {
  const drive = createMemoryDrive([
    { name: "harbor", displayName: "Harbor", kind: "personal", readers: ["Wren"], hasGraph },
  ]);
  const graph = createMemoryGraph(drive, "harbor");
  const files = pageFiles(
    graph.client,
    { server: MEMORY_SERVER, domain: "harbor" },
    readsOf(drive),
  );
  const place: DrivePlace = {
    ...{ server: MEMORY_SERVER, domain: "harbor", drive: "harbor", label: "Harbor" },
    ...{ own, readers: [], writable: true, hasGraph },
  };
  let minute = 0;
  /** One press of `Save state`: the file, what is owed for it, and what follows. */
  const save = async (name: string, more: object = {}, about: readonly string[] = []) => {
    minute += 1;
    const at = new Date(2026, 5, 18, 7, minute);
    const folder = { wanted: "Dawn bird count" };
    const end = await saveState(files, {
      ...{ place, panelId: PANEL, folder, name, at, text: text(more, minute) },
    });
    if (end.kind !== "saved") throw new Error(end.kind);
    oweNode(end.state.id, about);
    return { state: end.state, followed: await follow([end.state.id]) };
  };
  const follow = (asked: readonly string[] = []) =>
    panelFollows(graph.client, place, FOLDER, asked, files);
  const page = () => drive.files("harbor")[PAGE];
  const puts = () => drive.calls.filter(({ operation }) => operation === "files.put").length;
  return { drive, graph, files, place, save, follow, page, puts };
}
const cookie = () => /keeper_a2ui_nodes_owed=([^;]*)/.exec(document.cookie)?.[1] ?? "";

beforeEach(() => {
  setPrincipalForTest("ann");
  writeCookie("keeper_a2ui_nodes_owed=; path=/; max-age=0");
  forgetFoldersForTest();
  forgetSaidForTest();
  forgetQueuedNodesForTest();
});
afterEach(() => {
  setPrincipalForTest(null);
});

describe("what follows a saved panel (D-125)", () => {
  it("is a page and a node for the folder, the page and the state, in the person's words", async () => {
    const { graph, save, page } = begin();
    const about = [graph.add({ id: node(1) }).id, graph.add({ id: node(2) }).id];
    const { state, followed } = await save("First sweep", {}, about);
    expect(followed).toEqual({ page: true, nodes: true });
    expect(page()).toContain("- [First sweep](2026-06-18-0701-First-sweep.panel.json)");
    const untrusted = { "okf:integrity": "untrusted" };
    expect(graph.nodeAt(FOLDER)).toMatchObject({
      ...{ kind: "Collection", title: "Dawn bird count" },
      properties: { ...untrusted, "okf:type": "Panel" },
    });
    expect(graph.nodeAt(PAGE)).toMatchObject({
      ...{ kind: "Resource", title: "Dawn bird count" },
      properties: { ...untrusted, "okf:type": "Panel" },
    });
    expect(graph.nodeAt(state.path)).toMatchObject({
      ...{ kind: "Resource", title: "First sweep" },
      properties: { ...untrusted, "okf:type": "Panel state" },
    });
    expect(graph.nodes.map(({ title }) => title)).not.toContain("Agent’s words");
    const ids = [graph.nodeAt(state.path)?.id, graph.nodeAt(PAGE)?.id];
    expect(graph.links).toEqual(ids.flatMap((id) => about.map((to) => [id, to])));
    expect(cookie()).toBe("");
  });

  it("is made once, however often it is asked for, and at the same time", async () => {
    const { graph, save, follow, puts } = begin();
    const about = [graph.add({ id: node(1) }).id];
    const { state } = await save("First sweep", {}, about);
    const [nodes, links, sent] = [graph.nodes.length, graph.links.length, puts()];
    oweNode(state.id, about);
    await Promise.all([follow([state.id]), follow([state.id]), follow()]);
    expect([graph.nodes.length, graph.links.length, puts()]).toEqual([nodes, links, sent]);
  });

  it("is whole at the next try where the graph said no, or nothing, after the file was written", async () => {
    for (const mood of ["refuse", "fail"] as const) {
      const { drive, graph, save, follow } = begin();
      const about = [graph.add({ id: node(1) }).id];
      graph.setMood(mood);
      const { state, followed } = await save("First sweep", {}, about);
      expect(followed).toEqual({ page: true, nodes: false });
      expect(drive.files("harbor")[state.path]).toBeDefined();
      expect(graph.nodes).toHaveLength(1);
      // Ids alone are kept of it, also over a restart.
      expect(cookie()).toMatch(new RegExp(`^[0-9a-f]+\\.${state.id}\\.${node(1)}$`));
      forgetSaidForTest();
      graph.setMood("well");
      expect(await follow()).toEqual({ page: true, nodes: true });
      expect(graph.nodeAt(state.path)?.title).toBe("First sweep");
      expect(graph.links).toHaveLength(2);
      expect(cookie()).toBe("");
    }
  });

  it("still owes a state whose own node alone was refused, with the nodes it is tied to", async () => {
    const { graph, save, follow } = begin();
    const about = [graph.add({ id: node(1) }).id];
    await save("First sweep");
    // The folder's node and the page's stand already.
    graph.setMood("refuse");
    const { state, followed } = await save("Second sweep", {}, about);
    expect(followed).toEqual({ page: true, nodes: false });
    expect(cookie()).toContain(`${state.id}.${node(1)}`);
    graph.setMood("well");
    await follow();
    const second = graph.nodeAt(state.path)?.id;
    expect(graph.links.filter(([from]) => from === second)).toEqual([[second, node(1)]]);
    expect(cookie()).toBe("");
  });

  it("makes all of it once where two ask at the same moment for what is not there yet", async () => {
    const { drive, graph, follow, puts } = begin();
    drive.write("harbor", `${FOLDER}/2026-06-18-0600-First-sweep.panel.json`, text());
    const whole = { page: true, nodes: true };
    expect(await Promise.all([follow(), follow(), follow()])).toEqual([whole, whole, whole]);
    expect(puts()).toBe(1);
    const made = graph.nodes.filter(({ properties }) => properties["okf:type"] !== undefined);
    expect(made).toHaveLength(3);
  });

  it("makes by itself what is missing on the own drive, and on a group's only what this device owes", async () => {
    for (const own of [true, false]) {
      const { drive, graph, save, follow } = begin(own);
      const theirs = `${FOLDER}/2026-06-18-0600-Theirs.panel.json`;
      drive.write("harbor", theirs, text({}, 9));
      await follow();
      expect(graph.nodeAt(theirs) !== undefined, `own: ${own}`).toBe(own);
      const { state } = await save("Mine");
      expect(graph.nodeAt(state.path)?.title).toBe("Mine");
      expect(graph.nodeAt(theirs) !== undefined).toBe(own);
    }
  });

  it("gives the import's nameless node its title and leaves one that a person named", async () => {
    const { drive, graph, follow } = begin();
    const path = `${FOLDER}/2026-06-18-0600-First-sweep.panel.json`;
    const entry = drive.write("harbor", path, text());
    graph.add({ id: "node-import", entry, title: OUTSIDE_TITLE });
    const folder = drive.idAt("harbor", FOLDER);
    graph.add({ id: "node-folder", entry: folder, kind: "Collection", title: "Birds!" });
    expect(await follow()).toEqual({ page: true, nodes: true });
    expect(graph.nodeAt(path)).toMatchObject({ id: "node-import", title: "First sweep" });
    expect(graph.nodeAt(FOLDER)).toMatchObject({ id: "node-folder", title: "Birds!" });
  });

  it("takes a removed state's node along and brings the same one back with its edges", async () => {
    const { drive, graph, place, save, follow, page } = begin();
    const { state } = await save("First sweep", {}, [graph.add({ id: node(1) }).id]);
    const id = graph.nodeAt(state.path)?.id ?? "";
    const links = [...graph.links];
    const gone = { entry: state.id, expected_revision: "1" };
    const removed = await drive.client.call("files.delete", {
      ...{ target: { server: MEMORY_SERVER, domain: "harbor" }, ...gone },
    });
    expect(await nodeChanged(graph.client, place, id, "gone")).toBe(true);
    await follow();
    expect(graph.nodes.find((one) => one.id === id)?.active).toBe(false);
    expect(page()).toContain("There is none at the moment.");
    await drive.client.call("files.reverse", {
      ...{ target: { server: MEMORY_SERVER, domain: "harbor" } },
      event_id: String((removed as { event_id?: unknown }).event_id),
    });
    oweNode(state.id, [], { revive: true });
    await follow([state.id]);
    expect(graph.nodeAt(state.path)).toMatchObject({ id, active: true, title: "First sweep" });
    expect(graph.links).toEqual(links);
    expect(page()).toContain("- [First sweep](");
  });

  it("does not put back a mark its person took away or overwrite a custom type on folder, page or state", async () => {
    const { graph, save, follow } = begin();
    const { state } = await save("First sweep");
    graph.settle();
    const folder = graph.nodeAt(FOLDER);
    const page = graph.nodeAt(PAGE);
    const saved = graph.nodeAt(state.path);
    if (!folder || !page || !saved) throw new Error("expected all three nodes");
    folder.properties["okf:type"] = "Project";
    delete folder.properties["okf:integrity"];
    page.properties["okf:type"] = "Reference";
    delete page.properties["okf:integrity"];
    saved.properties["okf:type"] = "Note";
    delete saved.properties["okf:integrity"];
    await save("Second sweep");
    await follow([state.id]);
    expect(folder.properties).toEqual({ "okf:type": "Project" });
    expect(page.properties).toEqual({ "okf:type": "Reference" });
    expect(saved.properties).toEqual({ "okf:type": "Note" });
  });

  it("marks an existing untyped node (as from an interrupted add_entry) so no panel node is left unmarked", async () => {
    const { drive, graph, follow } = begin();
    const path = `${FOLDER}/2026-06-18-0605-First-sweep.panel.json`;
    const entry = drive.write("harbor", path, text());
    const folder = drive.idAt("harbor", FOLDER);
    // Simulates an interrupted earlier add_entry on the folder: person's title present, no okf:type or okf:integrity.
    graph.add({
      id: "node-interrupted",
      entry: folder,
      kind: "Collection",
      title: "Dawn bird count",
    });
    oweNode(entry, []);
    expect(await follow([entry])).toEqual({ page: true, nodes: true });
    expect(graph.nodeAt(FOLDER)?.properties).toEqual({
      "okf:integrity": "untrusted",
      "okf:type": "Panel",
    });
  });

  it("does not bring back by itself a node its person archived", async () => {
    const { graph, place, save, follow } = begin();
    const { state } = await save("First sweep");
    await nodeChanged(graph.client, place, graph.nodeAt(state.path)?.id ?? "", "gone");
    await follow();
    expect(graph.nodeAt(state.path)?.active).toBe(false);
  });

  it("makes the page anew where it is missing or old, and writes nothing where it says so already", async () => {
    const { drive, save, follow, page, puts } = begin();
    await save("First sweep");
    const first = page();
    drive.change("harbor", drive.idAt("harbor", PAGE) ?? "", null);
    await follow();
    expect(page()?.replace(/at: .*/, "")).toBe(first?.replace(/at: .*/, ""));
    drive.write("harbor", `${FOLDER}/2026-06-18-0600-Older.panel.json`, text({}, 9));
    await follow();
    expect(page()).toContain("[Older](");
    const sent = puts();
    await follow();
    expect(puts()).toBe(sent);
  });

  it("leaves a page that somebody changed, and still makes the nodes", async () => {
    const { drive, graph, save, page } = begin();
    await save("First sweep");
    const mine = `${page()}\nMy own words.\n`;
    drive.change("harbor", drive.idAt("harbor", PAGE) ?? "", null);
    drive.write("harbor", PAGE, mine);
    const { state, followed } = await save("Second sweep");
    expect(followed).toEqual({ page: true, nodes: true });
    expect(page()).toBe(mine);
    expect(graph.nodeAt(state.path)?.title).toBe("Second sweep");
  });

  it("keeps the page from agents once a state of the panel is", async () => {
    const { save, page } = begin();
    await save("First sweep");
    expect(page()).not.toContain("tags:");
    await save("Second sweep", { tags: ["private"] });
    expect(page()).toContain("\ntags: [private]\n");
    await save("Third sweep");
    expect(page()).toContain("\ntags: [private]\n");
  });

  it("names the conversation's file by its node, on the own drive alone and where there is one", async () => {
    const origin = { agent: "Sedge", t3_thread: "thread-42" };
    const cases = [
      [true, [[node(7), 1, "one"]], true],
      [
        true,
        [
          [node(8), 2, "one"],
          [node(7), 1, "one"],
        ],
        true,
      ],
      // Which of two copies it is, nobody can tell.
      [
        true,
        [
          [node(7), 1, "one"],
          [node(8), 1, "one"],
        ],
        false,
      ],
      [true, [], false],
      [false, [[node(7), 1, "one"]], false],
    ] as const;
    for (const [own, rows, named] of cases) {
      const { graph, save, page } = begin(own);
      graph.setConversation("thread-42", rows);
      await save("First sweep", { origin });
      expect(page()?.includes(`sources:\n  - "keeper://d/harbor/node/${node(7)}"`)).toBe(named);
      expect(page()).not.toContain("thread-42");
    }
  });

  it("lets an edge go that the graph does not take, and is whole without it", async () => {
    const { graph, save } = begin();
    const there = graph.add({ id: node(1) }).id;
    const { followed } = await save("First sweep", {}, [node(5), there]);
    expect(followed.nodes).toBe(true);
    expect(graph.links.map(([, to]) => to)).toEqual([there, there]);
    expect(cookie()).toBe("");
  });

  it("remembers the last few states it owes, by ids alone and in little room", () => {
    const about = Array.from({ length: 40 }, (_, n) => node(n));
    for (let n = 0; n < 12; n += 1) oweNode(node(100 + n), about);
    expect(cookie().length).toBeLessThanOrEqual(3000);
    expect(cookie()).toMatch(/^[0-9A-Za-z._-]+$/);
    expect(cookie()).toContain(node(111));
    expect(cookie()).not.toContain(node(100));
  });

  it("owes, pays and follows nothing while nobody is known, and leaves another person's cookie untouched", async () => {
    const { drive, graph, follow } = begin();
    const entry = drive.write("harbor", `${FOLDER}/2026-06-18-0600-First-sweep.panel.json`, text());
    const target = graph.add({ id: node(1) }).id;
    oweNode(entry, [target]);
    const annCookie = cookie();
    expect(owedOf(entry)?.about).toEqual([target]);

    // While nobody is known (pending or unpaired): nothing is owed, read, paid or followed up.
    for (const nobody of [null, "nobody"] as const) {
      setPrincipalForTest(nobody);
      oweNode(entry, [node(2)]);
      expect(owedOf(entry)).toBeUndefined();
      paid(entry);
      expect(cookie()).toBe(annCookie);
      expect(await follow([entry])).toEqual({ page: false, nodes: false });
      expect(graph.nodeAt(`${FOLDER}/2026-06-18-0600-First-sweep.panel.json`)).toBeUndefined();
    }

    // Another person signing in neither reads nor wipes Ann's owed entry, even on the same entry.
    setPrincipalForTest("ben");
    expect(owedOf(entry)).toBeUndefined();
    oweNode(entry, [node(2)]);
    expect(owedOf(entry)?.about).toEqual([node(2)]);
    paid(entry);
    expect(owedOf(entry)).toBeUndefined();
    expect(cookie()).toBe(annCookie);

    // Ann back: her owed entry and edge are still intact and complete on follow-up.
    setPrincipalForTest("ann");
    expect(owedOf(entry)?.about).toEqual([target]);
    expect(await follow()).toEqual({ page: true, nodes: true });
    expect(graph.links).toContainEqual([
      graph.nodeAt(`${FOLDER}/2026-06-18-0600-First-sweep.panel.json`)?.id,
      target,
    ]);
    expect(cookie()).toBe("");
  });

  it("keeps a state owed with no named nodes when the page write or the page node fails", async () => {
    // Case 1: page write fails (dropped) while state node succeeds and about = [].
    const a = begin();
    const stateA = a.drive.write(
      "harbor",
      `${FOLDER}/2026-06-18-0601-First-sweep.panel.json`,
      text(),
    );
    oweNode(stateA, []);
    a.drive.nextPut("dropped");
    const first = await a.follow([stateA]);
    expect(first).toEqual({ page: false, nodes: false });
    expect(owedOf(stateA)).toBeDefined();
    expect(a.graph.nodeAt(`${FOLDER}/2026-06-18-0601-First-sweep.panel.json`)).toBeDefined();
    // Next try writes the page and its node, then clears owed.
    a.graph.settle();
    expect(await a.follow()).toEqual({ page: true, nodes: true });
    expect(owedOf(stateA)).toBeUndefined();

    // Case 2: person-edited page exists, folder and state nodes succeed, only page node fails and about = [].
    const b = begin();
    const stateB = b.drive.write(
      "harbor",
      `${FOLDER}/2026-06-18-0602-Second-sweep.panel.json`,
      text({}, 2),
    );
    const pageEntry = b.drive.write("harbor", PAGE, "Person's own page\n");
    const origCall = b.graph.client.call.bind(b.graph.client);
    const selective = {
      ...b.graph.client,
      call: async (op: string, input: unknown) => {
        if (
          op === "graph.edit" &&
          (input as { edit?: { kind?: string; entry_id?: string } }).edit?.kind === "add_entry" &&
          (input as { edit?: { entry_id?: string } }).edit?.entry_id === pageEntry
        ) {
          return { ok: false, kept: false, sentence: "Refused." };
        }
        return origCall(op as never, input as never);
      },
    } as typeof b.graph.client;
    oweNode(stateB, []);
    const second = await panelFollows(selective, b.place, FOLDER, [stateB], b.files);
    expect(second).toEqual({ page: true, nodes: false });
    expect(owedOf(stateB)).toBeDefined();
    // Once the page node succeeds on the person-edited page, owed clears.
    b.graph.settle();
    expect(await b.follow()).toEqual({ page: true, nodes: true });
    expect(owedOf(stateB)).toBeUndefined();
  });

  it("finds a locally queued node before files.ls catches up, and keeps it owed across a restart until it does", async () => {
    const { drive, graph, place, files, follow } = begin();
    const target = graph.add({ id: node(1) }).id;
    const statePath = `${FOLDER}/2026-06-18-0609-Queued.panel.json`;
    const entry = drive.write("harbor", statePath, text());
    oweNode(entry, [target]);

    // Refuse set_property once so add_entry queues the nodes locally (invisible to files.ls) before marks/edges land.
    let refuseProps = true;
    const orig = graph.client.call.bind(graph.client);
    const partial = {
      ...graph.client,
      call: async (op: string, input: unknown) => {
        if (
          refuseProps &&
          op === "graph.edit" &&
          (input as { edit?: { kind?: string } }).edit?.kind === "set_property"
        ) {
          return { ok: false, kept: false, sentence: "Refused." };
        }
        return orig(op as never, input as never);
      },
    } as typeof graph.client;
    expect(await panelFollows(partial, place, FOLDER, [entry], files)).toEqual({
      page: true,
      nodes: false,
    });
    expect(owedOf(entry)).toBeDefined();

    // Same window, still before files.ls settles: remembered created_node lets follow() finish immediately.
    refuseProps = false;
    expect(await follow()).toEqual({ page: true, nodes: true });
    expect(graph.nodeAt(statePath)?.properties).toEqual({
      "okf:integrity": "untrusted",
      "okf:type": "Panel state",
    });
    expect(graph.links).toContainEqual([graph.nodeAt(statePath)?.id, target]);
    expect(owedOf(entry)).toBeUndefined();

    // After a restart while a second state's node is queued and not yet in files.ls, it stays owed until settle().
    const state2Path = `${FOLDER}/2026-06-18-0610-Queued-two.panel.json`;
    const entry2 = drive.write("harbor", state2Path, text({}, 2));
    oweNode(entry2, [target]);
    refuseProps = true;
    await panelFollows(partial, place, FOLDER, [entry2], files);
    refuseProps = false;
    forgetQueuedNodesForTest();
    expect(await follow()).toEqual({ page: true, nodes: false });
    expect(owedOf(entry2)).toBeDefined();
    graph.settle();
    expect(await follow()).toEqual({ page: true, nodes: true });
    expect(graph.links).toContainEqual([graph.nodeAt(state2Path)?.id, target]);
    expect(owedOf(entry2)).toBeUndefined();
  });

  it("writes the page and makes no graph calls on a drive without a graph", async () => {
    const { drive, graph, place, files, follow, page } = begin(true, false);
    const entry = drive.write("harbor", `${FOLDER}/2026-06-18-0611-Graphless.panel.json`, text());
    const graphCalls: string[] = [];
    const orig = graph.client.call.bind(graph.client);
    const spy = {
      ...graph.client,
      call: async (op: string, input: unknown) => {
        if (op.startsWith("graph.")) graphCalls.push(op);
        return orig(op as never, input as never);
      },
    } as typeof graph.client;
    expect(await panelFollows(spy, place, FOLDER, [entry], files)).toEqual({
      page: true,
      nodes: true,
    });
    expect(page()).toContain("- [Graphless](2026-06-18-0611-Graphless.panel.json)");
    expect(graphCalls).toEqual([]);
    expect(cookie()).toBe("");
    expect(await follow()).toEqual({ page: true, nodes: true });
  });

  it("qualifies okf:links_to, matches t3_environment, and ignores invalid part numbers", async () => {
    const { graph, save, page } = begin();
    graph.setAmbiguousLinks(true);
    const target = graph.add({ id: node(1) }).id;
    // Two environments share the same thread id, plus a row with a non-numeric part.
    graph.setConversation("thread-42", [
      [node(7), 1, "env-a"],
      [node(8), 1, "env-b"],
      [node(9), "bad", "env-a"],
    ]);
    const { followed } = await save(
      "First sweep",
      { origin: { agent: "Sedge", t3_thread: "thread-42", t3_environment: "env-a" } },
      [target],
    );
    expect(followed).toEqual({ page: true, nodes: true });
    expect(page()).toContain(`sources:\n  - "keeper://d/harbor/node/${node(7)}"`);
    expect(page()).not.toContain(node(8));

    // A mismatched environment links no conversation.
    const other = begin();
    other.graph.setConversation("thread-42", [[node(7), 1, "env-a"]]);
    await other.save("First sweep", {
      origin: { agent: "Sedge", t3_thread: "thread-42", t3_environment: "env-b" },
    });
    expect(other.page()).not.toContain("sources:");
  });

  it("treats waiting and conflict_copy page puts as pending and keeps the state owed", async () => {
    for (const outcome of ["proposed", "copy"] as const) {
      const { drive, follow } = begin();
      const entry = drive.write("harbor", `${FOLDER}/2026-06-18-0612-First.panel.json`, text());
      oweNode(entry, []);
      drive.nextPut(outcome);
      const end = await follow([entry]);
      expect(end.page, outcome).toBe(false);
      expect(owedOf(entry), outcome).toBeDefined();
    }
    // Offline revisioned page put queues as waiting (not done) and keeps owed until flush + retry.
    const { drive, graph, place, save, puts } = begin();
    await save("First");
    graph.settle();
    const second = drive.write(
      "harbor",
      `${FOLDER}/2026-06-18-0613-Second.panel.json`,
      text({}, 2),
    );
    oweNode(second, []);
    // Simulate local device cache already holding the page and states offline, so files.put actually queues.
    const cachedFiles = pageFiles(
      graph.client,
      { server: MEMORY_SERVER, domain: "harbor" },
      {
        get: async () => undefined,
        text: drive.shell.filesReadonlyText,
        bytes: async () => new ArrayBuffer(0),
      },
    );
    const putsBefore = puts();
    drive.setOffline(true);
    const offline = await panelFollows(graph.client, place, FOLDER, [second], cachedFiles);
    expect(offline.page).toBe(false);
    expect(puts() - putsBefore).toBe(1);
    expect(drive.waiting()).toContain(PAGE);
    expect(owedOf(second)).toBeDefined();
    drive.setOffline(false);
    drive.flush();
    expect(await panelFollows(graph.client, place, FOLDER, [], cachedFiles)).toEqual({
      page: true,
      nodes: true,
    });
    expect(owedOf(second)).toBeUndefined();
  });

  it("leaves an archived page node archived on the next save without stranding owed states", async () => {
    const { graph, place, save } = begin();
    await save("First sweep");
    graph.settle();
    const pageNode = graph.nodeAt(PAGE);
    if (!pageNode) throw new Error("missing page node");
    expect(await nodeChanged(graph.client, place, pageNode.id, "gone")).toBe(true);
    graph.settle();
    expect(pageNode.active).toBe(false);
    const { state, followed } = await save("Second sweep");
    expect(followed).toEqual({ page: true, nodes: true });
    expect(pageNode.active).toBe(false);
    expect(graph.nodeAt(state.path)?.active).toBe(true);
    expect(cookie()).toBe("");
  });

  it("keeps an edge owed on a transient connect refusal while letting gone or archived targets go", async () => {
    const { graph, save, follow } = begin();
    const live = graph.add({ id: node(1) }).id;
    const archived = graph.add({ id: node(2), active: false }).id;
    graph.setMood("refuse_connect");
    const { state, followed } = await save("First sweep", {}, [live, archived, node(9)]);
    expect(followed).toEqual({ page: true, nodes: false });
    expect(owedOf(state.id)?.about).toEqual([live, archived, node(9)]);
    graph.setMood("well");
    expect(await follow()).toEqual({ page: true, nodes: true });
    expect(graph.links.filter(([, to]) => to === live)).toHaveLength(2);
    expect(graph.links.some(([, to]) => to === archived || to === node(9))).toBe(false);
    expect(cookie()).toBe("");
  });

  it("serializes nodeChanged with panelFollows for the same folder", async () => {
    const { drive, graph, place, files } = begin();
    const path = `${FOLDER}/2026-06-18-0614-Ordered.panel.json`;
    const entry = drive.write("harbor", path, text());
    oweNode(entry, []);
    // Start panelFollows and immediately queue nodeChanged with node=null for the same folder.
    const [followed, renamed] = await Promise.all([
      panelFollows(graph.client, place, FOLDER, [entry], files),
      nodeChanged(
        graph.client,
        place,
        null,
        { title: "Renamed" },
        { folder: FOLDER, entryId: entry },
      ),
    ]);
    expect(followed).toEqual({ page: true, nodes: true });
    expect(renamed).toBe(true);
    expect(graph.nodeAt(path)?.title).toBe("Renamed");
  });

  it("aborts queued panelFollows, in-flight writePage and nodeChanged when the person switches or signs out", async () => {
    // 1) Queued panelFollows on a group drive after Ann -> Ben switch writes nothing and keeps Ann's owed entry.
    const a = begin(false);
    const annEntry = a.drive.write(
      "harbor",
      `${FOLDER}/2026-06-18-0600-Ann-state.panel.json`,
      text(),
    );
    oweNode(annEntry, []);
    let releaseFirst!: () => void;
    const firstGate = new Promise<void>((resolve) => {
      releaseFirst = resolve;
    });
    const origCall = a.graph.client.call.bind(a.graph.client);
    let gated = true;
    const heldClient = {
      ...a.graph.client,
      call: async (op: string, input: unknown) => {
        if (op === "files.ls" && gated) {
          gated = false;
          await firstGate;
        }
        return origCall(op as never, input as never);
      },
    } as typeof a.graph.client;
    const firstFiles = pageFiles(
      heldClient,
      { server: MEMORY_SERVER, domain: "harbor" },
      readsOf(a.drive),
    );
    const first = panelFollows(heldClient, a.place, FOLDER, [], firstFiles);
    const second = panelFollows(a.graph.client, a.place, FOLDER, [annEntry], a.files);
    // Ben signs in before the queued second follow starts.
    setPrincipalForTest("ben");
    releaseFirst();
    const [firstEnd, secondEnd] = await Promise.all([first, second]);
    expect(firstEnd).toEqual({ page: false, nodes: false });
    expect(secondEnd).toEqual({ page: false, nodes: false });
    expect(a.page()).toBeUndefined();
    expect(a.graph.nodeAt(`${FOLDER}/2026-06-18-0600-Ann-state.panel.json`)).toBeUndefined();
    setPrincipalForTest("ann");
    expect(owedOf(annEntry)).toBeDefined();

    // 2) In-flight writePage stops before files.put if Ann signs out while reading state files.
    const b = begin();
    const bEntry = b.drive.write(
      "harbor",
      `${FOLDER}/2026-06-18-0601-Mid-flight.panel.json`,
      text(),
    );
    oweNode(bEntry, []);
    const origText = b.files.text.bind(b.files);
    let pagePuts = 0;
    const origPut = b.files.put.bind(b.files);
    const watchedFiles: typeof b.files = {
      ...b.files,
      text: async (id) => {
        const body = await origText(id);
        setPrincipalForTest(null);
        return body;
      },
      put: async (...args) => {
        pagePuts += 1;
        return origPut(...args);
      },
    };
    expect(await panelFollows(b.graph.client, b.place, FOLDER, [bEntry], watchedFiles)).toEqual({
      page: false,
      nodes: false,
    });
    expect(pagePuts).toBe(0);
    expect(b.page()).toBeUndefined();
    setPrincipalForTest("ann");
    expect(owedOf(bEntry)).toBeDefined();

    // 3) nodeChanged refuses while signed out and aborts if Ben signs in while waiting in the folder queue.
    const c = begin();
    const { state } = await c.save("Dawn");
    const nodeId = c.graph.nodeAt(state.path)?.id ?? "";
    setPrincipalForTest(null);
    expect(await nodeChanged(c.graph.client, c.place, nodeId, { title: "Signed out" })).toBe(false);
    expect(c.graph.nodeAt(state.path)?.title).toBe("Dawn");

    setPrincipalForTest("ann");
    let releaseQueue!: () => void;
    const queueGate = new Promise<void>((resolve) => {
      releaseQueue = resolve;
    });
    let holdOnce = true;
    const origC = c.graph.client.call.bind(c.graph.client);
    const slowC = {
      ...c.graph.client,
      call: async (op: string, input: unknown) => {
        if (op === "files.ls" && holdOnce) {
          holdOnce = false;
          await queueGate;
        }
        return origC(op as never, input as never);
      },
    } as typeof c.graph.client;
    const slowFiles = pageFiles(
      slowC,
      { server: MEMORY_SERVER, domain: "harbor" },
      readsOf(c.drive),
    );
    const runningFollow = panelFollows(slowC, c.place, FOLDER, [], slowFiles);
    const queuedRename = nodeChanged(
      c.graph.client,
      c.place,
      nodeId,
      { title: "Switched" },
      { folder: FOLDER, entryId: state.id },
    );
    setPrincipalForTest("ben");
    releaseQueue();
    await runningFollow;
    expect(await queuedRename).toBe(false);
    expect(c.graph.nodeAt(state.path)?.title).toBe("Dawn");
  });

  it("makes no new node when the folder node is archived, still writes the page and clears owed, and Undo still revives an existing state node", async () => {
    const { drive, graph, place, save, follow, page } = begin();
    const { state: first } = await save("First sweep");
    graph.settle();
    const folderEntry = drive.idAt("harbor", FOLDER);
    const folderNode = graph.nodeAt(FOLDER);
    const firstNode = graph.nodeAt(first.path);
    if (!folderEntry || !folderNode || !firstNode) throw new Error("missing nodes");
    expect(await nodeChanged(graph.client, place, folderNode.id, "gone")).toBe(true);
    graph.settle();
    expect(folderNode.active).toBe(false);

    // Saving a new state in the archived folder writes the page, creates no second folder or state node, and clears owed.
    const { state: second, followed } = await save("Second sweep");
    expect(followed).toEqual({ page: true, nodes: true });
    expect(page()).toContain("[Second sweep](");
    expect(graph.nodes.filter((one) => one.entry === folderEntry)).toHaveLength(1);
    expect(folderNode.active).toBe(false);
    expect(graph.nodeAt(second.path)).toBeUndefined();
    expect(cookie()).toBe("");

    // Deleting and undoing the first state still unarchives its existing node without doubling or reviving the folder.
    const removed = await drive.client.call("files.delete", {
      target: { server: MEMORY_SERVER, domain: "harbor" },
      entry: first.id,
      expected_revision: "1",
    });
    expect(await nodeChanged(graph.client, place, firstNode.id, "gone")).toBe(true);
    graph.settle();
    expect(firstNode.active).toBe(false);
    await drive.client.call("files.reverse", {
      target: { server: MEMORY_SERVER, domain: "harbor" },
      event_id: String((removed as { event_id?: unknown }).event_id),
    });
    oweNode(first.id, [], { revive: true });
    expect(await follow([first.id])).toEqual({ page: true, nodes: true });
    expect(firstNode.active).toBe(true);
    expect(graph.nodes.filter((one) => one.entry === folderEntry)).toHaveLength(1);
    expect(folderNode.active).toBe(false);
    expect(cookie()).toBe("");
  });

  it("treats deleting an already-archived or gone node as done, while a refusal on an active node returns false", async () => {
    const { graph, place, save } = begin();
    const { state } = await save("First sweep");
    const id = graph.nodeAt(state.path)?.id ?? "";
    // Real refusal while node is still active: returns false.
    graph.setMood("refuse");
    expect(await nodeChanged(graph.client, place, id, "gone")).toBe(false);
    // Already archived: archive_node refuses, told() sees archived -> returns true.
    graph.setMood("well");
    expect(await nodeChanged(graph.client, place, id, "gone")).toBe(true);
    expect(await nodeChanged(graph.client, place, id, "gone")).toBe(true);
    // Already gone (NOT_FOUND): archive_node refuses, told() sees null -> returns true.
    expect(await nodeChanged(graph.client, place, "node-does-not-exist", "gone")).toBe(true);
  });

  it("does not re-propose an unchanged page on follow-up, proposes again when states change, and clears once approved", async () => {
    const { drive, follow, puts } = begin();
    const first = drive.write("harbor", `${FOLDER}/2026-06-18-0600-First.panel.json`, text());
    oweNode(first, []);
    drive.nextPut("proposed");
    expect((await follow([first])).page).toBe(false);
    expect(puts()).toBe(1);
    // Repeated follow-up while proposal stands and states are unchanged sends no new proposal.
    expect((await follow()).page).toBe(false);
    expect(puts()).toBe(1);
    // Saving a new state changes the page content, so a fresh proposal is sent once.
    const second = drive.write(
      "harbor",
      `${FOLDER}/2026-06-18-0601-Second.panel.json`,
      text({}, 2),
    );
    oweNode(second, []);
    drive.nextPut("proposed");
    expect((await follow([second])).page).toBe(false);
    expect(puts()).toBe(2);
    expect((await follow()).page).toBe(false);
    expect(puts()).toBe(2);
    // Once approved (flushed to the drive), follow-up settles cleanly and clears owed.
    drive.flush();
    expect(await follow()).toEqual({ page: true, nodes: true });
    expect(owedOf(first)).toBeUndefined();
    expect(owedOf(second)).toBeUndefined();
  });

  it("keeps a state node archived when its person archives it while save-owed, reviving on Undo alone", async () => {
    const { graph, place, save, follow } = begin();
    const target = graph.add({ id: node(1) }).id;
    graph.setMood("refuse_connect");
    const { state } = await save("First sweep", {}, [target]);
    expect(owedOf(state.id)).toMatchObject({ revive: false });
    const stateNode = graph.nodeAt(state.path);
    if (!stateNode) throw new Error("missing state node");
    graph.setMood("well");
    expect(await nodeChanged(graph.client, place, stateNode.id, "gone")).toBe(true);
    graph.settle();
    expect(stateNode.active).toBe(false);
    // Follow-up sees revive: false and keeps the person-archived state node archived while clearing owed.
    expect(await follow()).toEqual({ page: true, nodes: true });
    expect(stateNode.active).toBe(false);
    expect(owedOf(state.id)).toBeUndefined();
    // An archived import-created "outside content" node is not treated as untold either.
    const { isUntold } = await import("@/lib/stores/a2ui/nodes-owed");
    expect(isUntold({ node: { title: OUTSIDE_TITLE, lifecycle: "archived" } })).toBe(false);
    expect(isUntold({ node: { title: OUTSIDE_TITLE, lifecycle: "active" } })).toBe(true);
  });

  it("counts 'They are already connected this way.' as tied even before cypher sees the overlay edge", async () => {
    const { graph, save } = begin();
    const target = graph.add({ id: node(1) }).id;
    // Save 1 creates the page->target edge in the overlay without settling (cypher returns empty).
    expect((await save("First sweep", {}, [target])).followed).toEqual({ page: true, nodes: true });
    // Save 2 tries to tie the same pageNode->target before settle(): connect refuses as already connected -> counts as tied.
    const second = await save("Second sweep", {}, [target]);
    expect(second.followed).toEqual({ page: true, nodes: true });
    expect(owedOf(second.state.id)).toBeUndefined();
  });

  it("does not retry three times on a waiting page put whose local replica revision has not changed", async () => {
    const { drive, graph, place, save, puts } = begin();
    graph.setConversation("thread-wait", [[node(7), 1, null]]);
    await save("First", { origin: { agent: "Sedge", t3_thread: "thread-wait" } });
    graph.settle();
    const second = drive.write(
      "harbor",
      `${FOLDER}/2026-06-18-0602-Second.panel.json`,
      text({}, 2),
    );
    oweNode(second, []);
    const cachedReads = {
      get: async () => undefined,
      text: drive.shell.filesReadonlyText,
      bytes: async () => new ArrayBuffer(0),
    };
    drive.setOffline(true);
    const queued = await panelFollows(
      graph.client,
      place,
      FOLDER,
      [second],
      pageFiles(graph.client, { server: MEMORY_SERVER, domain: "harbor" }, cachedReads),
    );
    expect(queued.page).toBe(false);
    expect(drive.waiting()).toContain(PAGE);
    // A second follow while the revisioned page put is still queued offline gets files.changed and stops after 1 attempt.
    let cypherCalls = 0;
    const orig = graph.client.call.bind(graph.client);
    const counted = {
      ...graph.client,
      call: async (op: string, input: unknown) => {
        if (op === "graph.cypher") cypherCalls += 1;
        return orig(op as never, input as never);
      },
    } as typeof graph.client;
    const putsBefore = puts();
    const retry = await panelFollows(
      counted,
      place,
      FOLDER,
      [],
      pageFiles(counted, { server: MEMORY_SERVER, domain: "harbor" }, cachedReads),
    );
    expect(retry.page).toBe(false);
    expect(puts() - putsBefore).toBe(1);
    expect(cypherCalls).toBe(1);
    expect(owedOf(second)).toBeDefined();
  });

  it("keeps remembered queued node on mid-flight sign-out and never wipes a concurrent Undo owed entry", async () => {
    // 1) Sign-out while graph.told(remembered) is awaiting does not evict Ann's remembered node id.
    const a = begin();
    const entry = a.drive.write("harbor", `${FOLDER}/2026-06-18-0603-Held.panel.json`, text());
    oweNode(entry, []);
    await a.follow([entry]);
    const { knownNodeOf } = await import("@/lib/stores/a2ui/panel-nodes");
    const remembered = knownNodeOf(a.place, entry);
    expect(remembered).not.toBeNull();
    let releaseView!: () => void;
    const viewGate = new Promise<void>((resolve) => {
      releaseView = resolve;
    });
    let markEntered!: () => void;
    const enteredView = new Promise<void>((resolve) => {
      markEntered = resolve;
    });
    let gated = false;
    const origA = a.graph.client.call.bind(a.graph.client);
    const slowA = {
      ...a.graph.client,
      call: async (op: string, input: unknown) => {
        if (
          op === "graph.view_node" &&
          !gated &&
          (input as { readonly node?: string } | null)?.node === remembered
        ) {
          gated = true;
          markEntered();
          await viewGate;
        }
        return origA(op as never, input as never);
      },
    } as typeof a.graph.client;
    const pending = panelFollows(
      slowA,
      a.place,
      FOLDER,
      [entry],
      pageFiles(slowA, { server: MEMORY_SERVER, domain: "harbor" }, readsOf(a.drive)),
    );
    await enteredView;
    setPrincipalForTest(null);
    releaseView();
    await pending;
    expect(knownNodeOf(a.place, entry)).toBeNull();
    setPrincipalForTest("ann");
    expect(knownNodeOf(a.place, entry)).toBe(remembered);

    // 2) A save follow-up (revive: false) that finishes after a concurrent Undo wrote revive: true leaves the Undo entry owed.
    setPrincipalForTest("ann");
    const b = begin();
    const target = b.graph.add({ id: node(1) }).id;
    const bEntry = b.drive.write(
      "harbor",
      `${FOLDER}/2026-06-18-0604-Race.panel.json`,
      text({}, 2),
    );
    oweNode(bEntry, [target]);
    let undoWritten = false;
    const origB = b.graph.client.call.bind(b.graph.client);
    const racedB = {
      ...b.graph.client,
      call: async (op: string, input: unknown) => {
        const res = await origB(op as never, input as never);
        if (op === "graph.edit" && !undoWritten) {
          const edit = (input as { edit?: { kind?: string } })?.edit;
          if (edit?.kind === "connect") {
            undoWritten = true;
            oweNode(bEntry, [], { revive: true });
          }
        }
        return res;
      },
    } as typeof b.graph.client;
    await panelFollows(
      racedB,
      b.place,
      FOLDER,
      [bEntry],
      pageFiles(
        racedB,
        { server: MEMORY_SERVER, domain: "harbor" },
        {
          get: b.drive.shell.filesReadonlyGet,
          text: b.drive.shell.filesReadonlyText,
          bytes: async () => new ArrayBuffer(0),
        },
      ),
    );
    expect(owedOf(bEntry)).toMatchObject({ entry: bEntry, revive: true });
  });

  it("scopes remembered queued node ids by signed-in person so another person cannot see or evict them", async () => {
    const { drive, graph, place, follow } = begin();
    const entry = drive.write("harbor", `${FOLDER}/2026-06-18-0605-Queued.panel.json`, text());
    oweNode(entry, []);
    // Queue without settle() so files.ls still reports node = null and Ann's created_node lives in queuedNodes.
    await follow([entry]);
    const { knownNodeOf } = await import("@/lib/stores/a2ui/panel-nodes");
    const annNode = knownNodeOf(place, entry);
    expect(annNode).not.toBeNull();

    // Ben signs in on the same shared drive: cannot read Ann's queuedNodes entry, and even a NOT_FOUND on
    // Ben's graph during Ben's follow-up cannot evict Ann's remembered node id.
    setPrincipalForTest("ben");
    expect(knownNodeOf(place, entry)).toBeNull();
    const orig = graph.client.call.bind(graph.client);
    const benNotFound = {
      ...graph.client,
      call: async (op: string, input: unknown) => {
        if (
          op === "graph.view_node" &&
          (input as { readonly node?: string } | null)?.node === annNode
        ) {
          throw Object.assign(new Error("not found"), { code: "NOT_FOUND", retryable: false });
        }
        return orig(op as never, input as never);
      },
    } as typeof graph.client;
    await panelFollows(
      benNotFound,
      place,
      FOLDER,
      [entry],
      pageFiles(benNotFound, { server: MEMORY_SERVER, domain: "harbor" }, readsOf(drive)),
    );
    setPrincipalForTest("ann");
    expect(knownNodeOf(place, entry)).toBe(annNode);
  });
});
