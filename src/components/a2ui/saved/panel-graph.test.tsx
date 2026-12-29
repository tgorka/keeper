/**
 * What a save, a new name, a deletion and `Undo` do to the graph (D-125, story 2.3), through the window: the real strip,
 * bar, form and list over the in-memory store, drive and graph.
 */
import { act, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

const shell = vi.hoisted(() => ({
  drive: null as null | import("@/lib/stores/a2ui/memory-drive").MemoryDrive["shell"],
}));
vi.mock("@/lib/ipc/client", async (importOriginal) => ({
  ...(await importOriginal<typeof import("@/lib/ipc/client")>()),
  filesReadonlyRoots: async () => shell.drive?.filesReadonlyRoots() ?? [],
  filesReadonlyGet: async (domain: string, id: string) => shell.drive?.filesReadonlyGet(domain, id),
  filesReadonlyText: async (domain: string, id: string) =>
    shell.drive?.filesReadonlyText(domain, id),
}));
vi.mock("@/lib/stores/wire-reach", async (importOriginal) => ({
  ...(await importOriginal<typeof import("@/lib/stores/wire-reach")>()),
  readWireReach: async () =>
    ["harbor", "marshwatch"].map((domain) => ({
      server: "https://hq.example.org",
      domain,
      listed: true,
    })),
}));

import { KEEPER_GRAPH_CATALOG_ID } from "@/components/a2ui/graph-catalog-api";
import { PanelStrip } from "@/components/layout/panel-strip";
import { writeCookie } from "@/components/ui/cookie-writer";
import { Toaster } from "@/components/ui/sonner";
import { resetCoreClientForTest } from "@/lib/core";
import { createMemoryDrive, MEMORY_SERVER, type MemoryDrive } from "@/lib/stores/a2ui/memory-drive";
import {
  createMemoryGraph,
  type MemoryGraph,
  setPrincipalForTest,
} from "@/lib/stores/a2ui/memory-graph";
import { forgetQueuedNodesForTest } from "@/lib/stores/a2ui/panel-nodes";
import { forgetFoldersForTest } from "@/lib/stores/a2ui/saved-files";
import { forgetSavesForTest, saveOnItsWay } from "@/lib/stores/a2ui/saves-on-their-way";
import { forgetSaidForTest } from "@/lib/stores/a2ui/state-said";
import { resetA2uiAppForTest, startA2uiSurfaces } from "@/lib/stores/a2ui-app";
import {
  createMemoryA2uiTransport,
  type MemoryA2uiTransport,
} from "@/lib/stores/a2ui-memory-transport";
import { hqHolderStore } from "@/lib/stores/hq-holder";
import { panelsStore, resetPanelsStoreForTest } from "@/lib/stores/panels";
import {
  BIRDS_COMPONENTS,
  BIRDS_ID,
  BIRDS_TITLE,
  birds,
  HARBOR,
  MARSH,
} from "../../../../dev/a2ui-saved-fixture";
import { savedStatesCommand } from "./commands";
import { forgetFollowUpsForTest, usePanelStates } from "./use-panel-states";

const REEDS = "01JQ0KF0000000000000000001";
const TIDES = "01JQ0KF0000000000000000002";
const FOLLOWS = "Its node in the graph follows";

let store: MemoryA2uiTransport;
let drive: MemoryDrive;
let graph: MemoryGraph;

/** A window over the one drive and the one graph of `domain`. */
function world(domain = HARBOR) {
  store = createMemoryA2uiTransport();
  drive = createMemoryDrive([domain]);
  graph = createMemoryGraph(drive, domain.name);
  shell.drive = drive.shell;
  resetCoreClientForTest(graph.client);
  const link = (id: string, at = domain.name) => `keeper://d/${at}/node/${id}`;
  const nodes = [link(REEDS), link(TIDES), link(REEDS, "elsewhere")];
  // Everything drawn hangs on the root.
  const drawn = BIRDS_COMPONENTS.map((one) =>
    one.id === "root" ? { ...one, children: [...(one.children as string[]), "named_nodes"] } : one,
  );
  store.agent.upsert(BIRDS_ID, {
    ...{ title: BIRDS_TITLE, state: birds(2, 1, 8), catalogId: KEEPER_GRAPH_CATALOG_ID },
    components: [...drawn, { id: "named_nodes", component: "NodeList", nodes }],
  });
  graph.add({ id: REEDS, title: "Reed beds" });
}
async function strip() {
  resetA2uiAppForTest(store.transport);
  startA2uiSurfaces();
  panelsStore.getState().presentPanel({ kind: "a2ui", surfaceId: BIRDS_ID });
  const view = render(
    <>
      <PanelStrip />
      <Toaster />
    </>,
  );
  await screen.findByText("North hide");
  return view;
}
const press = async (name: string | RegExp, within_: HTMLElement = document.body) => {
  const button = await within(within_).findByRole("button", { name });
  await act(async () => fireEvent.click(button));
};
const form = () => screen.findByRole("form", { name: "Where should keeper save this state?" });
const row = (name: string) =>
  waitFor(() => {
    const all = [...document.querySelectorAll<HTMLElement>("[data-saved-row]")];
    const found = all.find((one) => one.querySelector("bdi")?.textContent === name);
    if (found === undefined) throw new Error(`no row ${name}`);
    return found;
  });
const save = async (name: string) => {
  await press("Save state");
  const asked = await form();
  if (drive.shell && graph.nodes.some(({ id }) => id === REEDS)) {
    await within(asked).findByText("Reed beds");
  }
  fireEvent.change(within(asked).getByLabelText("State name"), { target: { value: name } });
  await press("Save state", asked);
  await row(name);
};
const more = async (name: string) =>
  press(/^More for/, (await row(name)).closest("li") as HTMLElement);
const nodeOf = (title: string) => graph.nodes.find((node) => node.title === title);

beforeEach(() => {
  setPrincipalForTest("ann");
  resetPanelsStoreForTest();
  forgetFoldersForTest();
  forgetSavesForTest();
  forgetSaidForTest();
  forgetQueuedNodesForTest();
  forgetFollowUpsForTest();
  writeCookie("keeper_a2ui_save_place=; path=/; max-age=0");
  writeCookie("keeper_a2ui_nodes_owed=; path=/; max-age=0");
  world();
});
afterEach(() => {
  setPrincipalForTest(null);
  resetA2uiAppForTest();
  resetCoreClientForTest();
});

describe("a saved panel in the graph, through the window", () => {
  it("says before the save what comes into the graph, and ties it to what was shown and no more", async () => {
    await strip();
    await press("Save state");
    const asked = await form();
    expect(asked).toHaveTextContent(
      "Beside it keeper writes a page of this panel, and adds both to the graph of Harbor.",
    );
    expect(await within(asked).findByText("Reed beds")).toBeInTheDocument();
    // One this device cannot show, and one of another domain, are not offered.
    expect(within(asked).getAllByRole("listitem")).toHaveLength(1);
    // It is on this device a moment later: the panel names it, but nobody was shown it.
    graph.add({ id: TIDES, title: "Tide tables" });
    fireEvent.change(within(asked).getByLabelText("State name"), { target: { value: "Dawn" } });
    await press("Save state", asked);
    await waitFor(() => expect(nodeOf("Dawn")).toBeDefined());
    await waitFor(() => expect(graph.links).toHaveLength(2));
    expect(new Set(graph.links.map(([, to]) => to))).toEqual(new Set([REEDS]));
    expect(await row("Dawn")).not.toHaveTextContent(FOLLOWS);
  });

  it("says who sees it on a drive others read", async () => {
    world(MARSH);
    await strip();
    await press("Save state");
    const asked = await form();
    fireEvent.change(within(asked).getByLabelText("Place"), {
      target: {
        value: within(asked).getByRole<HTMLOptionElement>("option", { name: /marsh/i }).value,
      },
    });
    expect(asked).toHaveTextContent(
      "Beside it keeper writes a page of this panel. Everybody with access to Marsh watch sees both in its graph too.",
    );
  });

  it("is saved where the graph says no; the row says that the node follows, and the next start makes it", async () => {
    const view = await strip();
    graph.setMood("refuse");
    await save("Dawn");
    expect(await row("Dawn")).toHaveTextContent(FOLLOWS);
    // In every panel's list too, separated from the panel's name.
    await act(async () => savedStatesCommand());
    const dialog = await screen.findByRole("dialog", { name: "Saved states of agent surfaces" });
    await waitFor(() => expect(dialog).toHaveTextContent(`“Dawn bird count” · ${FOLLOWS}`));
    await act(async () => fireEvent.click(within(dialog).getByRole("button", { name: "Close" })));
    await waitFor(() => expect(screen.queryByRole("dialog")).toBeNull());
    expect(Object.keys(drive.states("harbor"))).toHaveLength(1);
    expect(nodeOf("Dawn")).toBeUndefined();
    // As after a restart: only the cookie is left of this window. Gate graph.edit so the list is ALREADY open
    // showing FOLLOWS when follow-up finishes, proving the open list refreshes itself.
    view.unmount();
    forgetSaidForTest();
    forgetFollowUpsForTest();
    forgetSavesForTest();
    graph.setMood("well");
    let releaseEdit!: () => void;
    const editGate = new Promise<void>((resolve) => {
      releaseEdit = resolve;
    });
    const orig = graph.client.call.bind(graph.client);
    resetCoreClientForTest({
      ...graph.client,
      call: async (op: string, input: unknown) => {
        if (op === "graph.edit") await editGate;
        return orig(op as never, input as never);
      },
    } as typeof graph.client);
    await strip();
    await press(/^Saved states/);
    expect(await row("Dawn")).toHaveTextContent(FOLLOWS);
    releaseEdit();
    await waitFor(() => expect(nodeOf("Dawn")).toBeDefined());
    await waitFor(() => expect(graph.links).toHaveLength(2));
    // Already-open list clears FOLLOWS by itself after follow-up without re-clicking Saved states.
    await waitFor(async () => expect(await row("Dawn")).not.toHaveTextContent(FOLLOWS));
  });

  it("gives the node its state's new name, and says so where the graph does not take it", async () => {
    await strip();
    await save("Dawn");
    await waitFor(() => expect(graph.links).toHaveLength(2));
    const node = nodeOf("Dawn");
    const rename = async (from: string, to: string) => {
      await more(from);
      await press("Rename…");
      fireEvent.change(screen.getByLabelText(/new name/i), { target: { value: to } });
      await press("Rename");
    };
    await rename("Dawn", "Dusk");
    await row("Dusk");
    expect(nodeOf("Dusk")).toBe(node);
    expect(graph.links).toHaveLength(2);
    const [page = ""] = Object.entries(drive.files("harbor")).flatMap(([path, text]) =>
      path.endsWith(".md") ? [text] : [],
    );
    await waitFor(() => expect(Object.values(drive.files("harbor")).join()).toContain("[Dusk]("));
    expect(page).toContain("type: Panel");
    graph.setMood("refuse");
    await rename("Dusk", "Night");
    expect(await screen.findByText(/“Dusk” is now called “Night”\./)).toHaveTextContent(
      "The graph still has its old name.",
    );
  });

  it("takes the node along with a deleted state, and Undo brings both back", async () => {
    await strip();
    await save("Dawn");
    await waitFor(() => expect(graph.links).toHaveLength(2));
    const node = nodeOf("Dawn");
    await more("Dawn");
    await press("Delete");
    await screen.findByText(/^“Dawn” is deleted from Harbor\.$/);
    expect(node?.active).toBe(false);
    await press("Undo");
    await row("Dawn");
    await waitFor(() => expect(node?.active).toBe(true));
    expect(graph.nodes.filter(({ title }) => title === "Dawn")).toHaveLength(1);
    expect(graph.links).toHaveLength(2);
  });

  it("waits until identity mirrors settle before following up, preserving owed edges across startup", async () => {
    const view = await strip();
    graph.setMood("refuse");
    await save("Dawn");
    expect(nodeOf("Dawn")).toBeUndefined();
    // Restart before identity mirrors have settled (`principalNow() === null`).
    view.unmount();
    forgetSaidForTest();
    forgetFollowUpsForTest();
    forgetSavesForTest();
    setPrincipalForTest(null);
    graph.setMood("well");
    let domainReads = 0;
    const orig = graph.client.call.bind(graph.client);
    resetCoreClientForTest({
      ...graph.client,
      call: async (op: string, input: unknown) => {
        if (op === "accounts.domains") domainReads += 1;
        return orig(op as never, input as never);
      },
    } as typeof graph.client);
    await strip();
    // Nothing ran while nobody was known: only the initial reload (no follow-up reload), no node, cookie intact.
    await new Promise((resolve) => setTimeout(resolve, 60));
    expect(domainReads).toBe(1);
    expect(nodeOf("Dawn")).toBeUndefined();
    expect(document.cookie).toContain(REEDS);
    // Mirrors settle to Ann: follow-up runs once and creates the node with Ann's owed edges.
    act(() => setPrincipalForTest("ann"));
    await waitFor(() => expect(nodeOf("Dawn")).toBeDefined());
    await waitFor(() => expect(graph.links).toHaveLength(2));
    expect(new Set(graph.links.map(([, to]) => to))).toEqual(new Set([REEDS]));
  });

  it("ignores nodes an agent injects while the form is open, and ties only what was shown and saved", async () => {
    // Start with TIDES already in the graph, NOT named by the panel when SaveForm opens.
    graph.add({ id: TIDES, title: "Tide tables" });
    const withLink = (ids: readonly string[]) => {
      const drawn = BIRDS_COMPONENTS.map((one) =>
        one.id === "root"
          ? { ...one, children: [...(one.children as string[]), "named_nodes"] }
          : one,
      );
      store.agent.upsert(BIRDS_ID, {
        ...{ title: BIRDS_TITLE, state: birds(2, 1, 8), catalogId: KEEPER_GRAPH_CATALOG_ID },
        components: [
          ...drawn,
          {
            id: "named_nodes",
            component: "NodeList",
            nodes: ids.map((id) => `keeper://d/harbor/node/${id}`),
          },
        ],
      });
    };
    withLink([REEDS]);
    await strip();
    await press("Save state");
    const asked = await form();
    expect(await within(asked).findByText("Reed beds")).toBeInTheDocument();
    // Hostile agent injects TIDES while SaveForm is open, before the person submits.
    act(() => withLink([REEDS, TIDES]));
    await new Promise((resolve) => setTimeout(resolve, 40));
    expect(within(asked).queryByText("Tide tables")).toBeNull();
    fireEvent.change(within(asked).getByLabelText("State name"), { target: { value: "Dawn" } });
    await press("Save state", asked);
    await waitFor(() => expect(nodeOf("Dawn")).toBeDefined());
    await waitFor(() => expect(graph.links).toHaveLength(2));
    expect(new Set(graph.links.map(([, to]) => to))).toEqual(new Set([REEDS]));
    expect(graph.links.some(([, to]) => to === TIDES)).toBe(false);

    // If the agent removes REEDS before submit, only what is both shown and in the saved file (TIDES) is tied.
    graph.settle();
    await press("Save state");
    const second = await form();
    expect(await within(second).findByText("Reed beds")).toBeInTheDocument();
    expect(await within(second).findByText("Tide tables")).toBeInTheDocument();
    act(() => withLink([TIDES]));
    fireEvent.change(within(second).getByLabelText("State name"), { target: { value: "Noon" } });
    await press("Save state", second);
    await waitFor(() => expect(nodeOf("Noon")).toBeDefined());
    const noonId = nodeOf("Noon")?.id;
    await waitFor(() =>
      expect(graph.links.filter(([from]) => from === noonId)).toEqual([[noonId, TIDES]]),
    );
  });

  it("owes the node on Undo when the graph refuses, and unarchives it at the next start", async () => {
    const view = await strip();
    await save("Dawn");
    await waitFor(() => expect(graph.links).toHaveLength(2));
    graph.settle();
    const node = nodeOf("Dawn");
    // Reopen list so `files.ls` picks up the settled node before Delete.
    await press(/^Saved states/);
    await press(/^Saved states/);
    await more("Dawn");
    await press("Delete");
    await screen.findByText(/^“Dawn” is deleted from Harbor\.$/);
    expect(node?.active).toBe(false);
    graph.settle();
    // Graph refuses when Undo runs: file is back, row says node follows, node stays archived until next start.
    graph.setMood("refuse");
    await press("Undo");
    await waitFor(async () => expect(await row("Dawn")).toHaveTextContent(FOLLOWS));
    expect(node?.active).toBe(false);
    // Restart with graph healthy: follow-up unarchives the same node and clears the row note.
    view.unmount();
    forgetSaidForTest();
    forgetFollowUpsForTest();
    forgetSavesForTest();
    graph.setMood("well");
    await strip();
    await waitFor(() => expect(node?.active).toBe(true));
    expect(graph.nodes.filter(({ title }) => title === "Dawn")).toHaveLength(1);
    expect(graph.links).toHaveLength(2);
    await press(/^Saved states/);
    await waitFor(async () => expect(await row("Dawn")).not.toHaveTextContent(FOLLOWS));
  });

  it("issues no file or graph writes on a read-only drive, even when an owed entry remains", async () => {
    world({ ...HARBOR, writable: false });
    const { text: exported } = await store.transport.call("a2ui.state_export", {
      surface_id: BIRDS_ID,
    });
    const entry = drive.write(
      "harbor",
      "files/panels/Dawn-bird-count/2026-06-18-0712-Dawn.panel.json",
      exported,
    );
    const { oweNode } = await import("@/lib/stores/a2ui/nodes-owed");
    oweNode(entry, [REEDS]);
    const calls: string[] = [];
    let domainReads = 0;
    const orig = graph.client.call.bind(graph.client);
    resetCoreClientForTest({
      ...graph.client,
      call: async (op: string, input: unknown) => {
        if (op === "accounts.domains") domainReads += 1;
        if (op === "files.put" || op === "graph.edit") calls.push(op);
        return orig(op as never, input as never);
      },
    } as typeof graph.client);
    await strip();
    await new Promise((resolve) => setTimeout(resolve, 60));
    // foldersToFollow skips read-only drives, so only the initial reload runs (no follow-up reload or writes).
    expect(domainReads).toBe(1);
    await press(/^Saved states/);
    expect(await row("Dawn")).not.toHaveTextContent(FOLLOWS);
    await new Promise((resolve) => setTimeout(resolve, 60));
    expect(domainReads).toBe(2);
    expect(calls).toEqual([]);
    expect(
      graph.nodeAt("files/panels/Dawn-bird-count/2026-06-18-0712-Dawn.panel.json"),
    ).toBeUndefined();
  });

  it("does not say the graph still has its old name when the node already holds the new title", async () => {
    await strip();
    await save("Dawn");
    await waitFor(() => expect(graph.links).toHaveLength(2));
    const node = nodeOf("Dawn");
    if (!node) throw new Error("missing node");
    // 1) Before files.ls settles (row.node is null): applyNodeChange checks graph.told(id).
    node.title = "Dusk";
    await more("Dawn");
    await press("Rename…");
    fireEvent.change(screen.getByLabelText(/new name/i), { target: { value: "Dusk" } });
    await press("Rename");
    const notice = await screen.findByText(/“Dawn” is now called “Dusk”\./);
    expect(notice).not.toHaveTextContent("The graph still has its old name.");

    // 2) After files.ls settles (row.node already carries the target title): row-acts skips graph.edit altogether.
    node.title = "Night";
    graph.settle();
    await press(/^Saved states/);
    await press(/^Saved states/);
    await row("Dusk");
    let editCalls = 0;
    const orig = graph.client.call.bind(graph.client);
    resetCoreClientForTest({
      ...graph.client,
      call: async (op: string, input: unknown) => {
        if (op === "graph.edit") editCalls += 1;
        return orig(op as never, input as never);
      },
    } as typeof graph.client);
    await more("Dusk");
    await press("Rename…");
    fireEvent.change(screen.getByLabelText(/new name/i), { target: { value: "Night" } });
    await press("Rename");
    const second = await screen.findByText(/“Dusk” is now called “Night”\./);
    expect(second).not.toHaveTextContent("The graph still has its old name.");
    expect(editCalls).toBe(0);
  });

  it("omits graph promises, owed entries and row note on a drive without a graph while still writing the page", async () => {
    world({ ...HARBOR, hasGraph: false });
    const graphCalls: string[] = [];
    const orig = graph.client.call.bind(graph.client);
    resetCoreClientForTest({
      ...graph.client,
      call: async (op: string, input: unknown) => {
        if (op.startsWith("graph.")) graphCalls.push(op);
        return orig(op as never, input as never);
      },
    } as typeof graph.client);
    await strip();
    graphCalls.length = 0;
    await press("Save state");
    const asked = await form();
    expect(asked).toHaveTextContent("Beside it keeper writes a page of this panel.");
    expect(asked).not.toHaveTextContent(/graph/i);
    expect(within(asked).queryByText("Reed beds")).toBeNull();
    fireEvent.change(within(asked).getByLabelText("State name"), { target: { value: "Dawn" } });
    await press("Save state", asked);
    const savedRow = await row("Dawn");
    expect(savedRow).not.toHaveTextContent(FOLLOWS);
    await waitFor(() =>
      expect(Object.keys(drive.files("harbor")).some((path) => path.endsWith(".panel.md"))).toBe(
        true,
      ),
    );
    // Rename, Delete, and Undo on a graphless drive print no graph warnings, owe nothing, and make no graph calls.
    await more("Dawn");
    await press("Rename…");
    fireEvent.change(screen.getByLabelText(/new name/i), { target: { value: "Dusk" } });
    await press("Rename");
    const renamedNotice = await screen.findByText(/“Dawn” is now called “Dusk”\./);
    expect(renamedNotice).not.toHaveTextContent("The graph still has its old name.");
    await more("Dusk");
    await press("Delete");
    const deletedNotice = await screen.findByText(/“Dusk” is deleted from Harbor\./);
    expect(deletedNotice).not.toHaveTextContent("The graph still shows it.");
    await press("Undo");
    expect(await row("Dusk")).not.toHaveTextContent(FOLLOWS);
    expect(document.cookie).not.toContain("keeper_a2ui_nodes_owed=");
    expect(graphCalls).toEqual([]);
  });

  it("announces named nodes inside aria-live and references them from Place aria-describedby", async () => {
    await strip();
    await press("Save state");
    const asked = await form();
    const reeds = await within(asked).findByText("Reed beds");
    const live = reeds.closest('[aria-live="polite"]');
    expect(live).not.toBeNull();
    const select = within(asked).getByLabelText("Place");
    const nodesBox = reeds.closest("div[id]");
    expect(nodesBox?.id).toBeTruthy();
    expect(select.getAttribute("aria-describedby")?.split(/\s+/)).toContain(nodesBox?.id);
  });

  it("does not trigger a post-unmount reload after follow-up finishes", async () => {
    const view = await strip();
    graph.setMood("refuse");
    await save("Dawn");
    // Wait for the refused save's panelFollows to settle before unmounting and switching graph mood.
    await new Promise((resolve) => setTimeout(resolve, 40));
    view.unmount();
    forgetSaidForTest();
    forgetFollowUpsForTest();
    forgetSavesForTest();
    graph.setMood("well");
    let releaseEdit!: () => void;
    const gate = new Promise<void>((resolve) => {
      releaseEdit = resolve;
    });
    let readsAfterUnmount = 0;
    let unmounted = false;
    let enteredEdit = false;
    const orig = graph.client.call.bind(graph.client);
    resetCoreClientForTest({
      ...graph.client,
      call: async (op: string, input: unknown) => {
        if ((op === "files.ls" || op === "accounts.domains") && unmounted) readsAfterUnmount += 1;
        if (op === "graph.edit") {
          enteredEdit = true;
          await gate;
        }
        return orig(op as never, input as never);
      },
    } as typeof graph.client);
    const second = await strip();
    await waitFor(() => expect(enteredEdit).toBe(true));
    unmounted = true;
    second.unmount();
    readsAfterUnmount = 0;
    releaseEdit();
    await waitFor(() => expect(nodeOf("Dawn")).toBeDefined());
    await new Promise((resolve) => setTimeout(resolve, 60));
    expect(readsAfterUnmount).toBe(0);
  });

  it("writes the owed-node cookie before rememberPlace runs", async () => {
    await strip();
    graph.setMood("refuse");
    let sawOwedAtRemember: boolean | null = null;
    const origDigest = crypto.subtle.digest.bind(crypto.subtle);
    const spy = vi.spyOn(crypto.subtle, "digest").mockImplementation(async (alg, data) => {
      if (drive.sent() > 0 && sawOwedAtRemember === null) {
        sawOwedAtRemember = document.cookie.includes("keeper_a2ui_nodes_owed=");
      }
      return origDigest(alg, data);
    });
    try {
      await save("Dawn");
    } finally {
      spy.mockRestore();
    }
    expect(sawOwedAtRemember).toBe(true);
  });

  it("keeps owed entries with whoever initiated a save and writes no page or node if another person signs in mid-flight", async () => {
    world(MARSH);
    await strip();
    const orig = graph.client.call.bind(graph.client);
    let switched = false;
    resetCoreClientForTest({
      ...graph.client,
      call: async (op: string, input: unknown) => {
        const res = await orig(op as never, input as never);
        if (op === "files.put" && !switched) {
          switched = true;
          act(() => setPrincipalForTest("ben"));
        }
        return res;
      },
    } as typeof graph.client);
    await press("Save state");
    const asked = await form();
    fireEvent.change(within(asked).getByLabelText("Place"), {
      target: {
        value: within(asked).getByRole<HTMLOptionElement>("option", { name: /marsh/i }).value,
      },
    });
    await within(asked).findByText("Reed beds");
    fireEvent.change(within(asked).getByLabelText("State name"), { target: { value: "Dawn" } });
    await press("Save state", asked);
    await new Promise((resolve) => setTimeout(resolve, 60));
    const entry = Object.keys(drive.states("marshwatch"))[0];
    expect(entry).toBeDefined();
    const entryId = drive.idAt("marshwatch", entry ?? "") ?? "";
    expect(Object.keys(drive.files("marshwatch")).some((path) => path.endsWith(".panel.md"))).toBe(
      false,
    );
    expect(nodeOf("Dawn")).toBeUndefined();
    const { owedOf } = await import("@/lib/stores/a2ui/nodes-owed");
    // Ben sees nothing owed; Ann still owns the owed entry.
    expect(owedOf(entryId)).toBeUndefined();
    act(() => setPrincipalForTest("ann"));
    expect(owedOf(entryId)).toBeDefined();
  });

  it("shows no row note and creates no duplicate folder node when the folder node is archived, while Undo still revives a deleted state", async () => {
    await strip();
    await save("Dawn");
    await waitFor(() => expect(graph.links).toHaveLength(2));
    graph.settle();
    const folderEntry = drive.idAt("harbor", "files/panels/Dawn-bird-count");
    const folderNode = graph.nodeAt("files/panels/Dawn-bird-count");
    const dawnNode = nodeOf("Dawn");
    if (!folderEntry || !folderNode || !dawnNode) throw new Error("missing nodes");
    folderNode.active = false;
    graph.settle();

    // The save form says nothing of the graph and lists no named nodes when the panel's folder node is archived.
    await press("Save state");
    const duskForm = await form();
    await waitFor(() => {
      expect(duskForm).toHaveTextContent("Beside it keeper writes a page of this panel.");
      expect(duskForm).not.toHaveTextContent(/graph/i);
      expect(within(duskForm).queryByText("Reed beds")).toBeNull();
    });
    fireEvent.change(within(duskForm).getByLabelText("State name"), { target: { value: "Dusk" } });
    await press("Save state", duskForm);
    await row("Dusk");
    await waitFor(() => expect(Object.values(drive.files("harbor")).join()).toContain("[Dusk]("));
    await waitFor(async () => expect(await row("Dusk")).not.toHaveTextContent(FOLLOWS));
    expect(graph.nodes.filter((one) => one.entry === folderEntry)).toHaveLength(1);
    expect(folderNode.active).toBe(false);
    expect(nodeOf("Dusk")).toBeUndefined();

    // Refresh list so Dawn has its settled node, then verify the form still omits graph copy after reload too.
    await press(/^Saved states/);
    await press(/^Saved states/);
    await press("Save state");
    const afterReloadForm = await form();
    // Allow any errant async useNamedNodes resolution to settle before asserting no named nodes appear.
    await new Promise((resolve) => setTimeout(resolve, 40));
    expect(afterReloadForm).toHaveTextContent("Beside it keeper writes a page of this panel.");
    expect(afterReloadForm).not.toHaveTextContent(/graph/i);
    expect(within(afterReloadForm).queryByText("Reed beds")).toBeNull();
    // Saving into an archived folder owes nothing even when the .panel.md put stays proposed (pending).
    const origPut = graph.client.call.bind(graph.client);
    resetCoreClientForTest({
      ...graph.client,
      call: async (op: string, input: unknown) => {
        if (op === "files.put" && (input as { entry?: string })?.entry !== undefined) {
          return { outcome: "proposed", entry_id: (input as { entry: string }).entry };
        }
        return origPut(op as never, input as never);
      },
    } as typeof graph.client);
    fireEvent.change(within(afterReloadForm).getByLabelText("State name"), {
      target: { value: "Noon" },
    });
    await press("Save state", afterReloadForm);
    await row("Noon");
    const noonPath = Object.keys(drive.states("harbor")).find((one) => one.includes("Noon")) ?? "";
    const noonEntry = drive.idAt("harbor", noonPath) ?? "";
    expect(noonEntry).not.toBe("");
    const { owedOf } = await import("@/lib/stores/a2ui/nodes-owed");
    expect(owedOf(noonEntry)).toBeUndefined();
    expect(await row("Noon")).not.toHaveTextContent(FOLLOWS);
    resetCoreClientForTest(graph.client);
    await more("Dawn");
    await press("Delete");
    await screen.findByText(/^“Dawn” is deleted from Harbor\.$/);
    expect(dawnNode.active).toBe(false);
    graph.settle();
    await press("Undo");
    await row("Dawn");
    await waitFor(() => expect(dawnNode.active).toBe(true));
    expect(graph.nodes.filter((one) => one.entry === folderEntry)).toHaveLength(1);
    expect(folderNode.active).toBe(false);
  });

  it("snapshots named nodes when the save question is put after Save another and Let it be, and freezes them while open", async () => {
    graph.add({ id: TIDES, title: "Tide tables" });
    const withLink = (ids: readonly string[]) => {
      const drawn = BIRDS_COMPONENTS.map((one) =>
        one.id === "root"
          ? { ...one, children: [...(one.children as string[]), "named_nodes"] }
          : one,
      );
      store.agent.upsert(BIRDS_ID, {
        ...{ title: BIRDS_TITLE, state: birds(2, 1, 8), catalogId: KEEPER_GRAPH_CATALOG_ID },
        components: [
          ...drawn,
          {
            id: "named_nodes",
            component: "NodeList",
            nodes: ids.map((id) => `keeper://d/harbor/node/${id}`),
          },
        ],
      });
    };
    withLink([REEDS]);
    await strip();

    // 1) Create an unanswered OpenSave so the next Save state opens <SaveOpen>.
    drive.nextPut("silent");
    await press("Save state");
    const firstAsk = await form();
    await within(firstAsk).findByText("Reed beds");
    fireEvent.change(within(firstAsk).getByLabelText("State name"), { target: { value: "First" } });
    await press("Save state", firstAsk);
    await screen.findByText(/Did “First” reach Harbor\?/);
    drive.setSilent(false);
    // Panel changes to [TIDES] while <SaveOpen> stands open, before clicking Save another.
    act(() => withLink([TIDES]));
    await press("Save another");
    const afterAnother = await form();
    expect(await within(afterAnother).findByText("Tide tables")).toBeInTheDocument();
    expect(within(afterAnother).queryByText("Reed beds")).toBeNull();
    // Hostile redraw adding REEDS while the form stands open stays hidden and untied.
    act(() => withLink([TIDES, REEDS]));
    await new Promise((resolve) => setTimeout(resolve, 40));
    expect(within(afterAnother).queryByText("Reed beds")).toBeNull();
    fireEvent.change(within(afterAnother).getByLabelText("State name"), {
      target: { value: "Second" },
    });
    await press("Save state", afterAnother);
    await waitFor(() => expect(nodeOf("Second")).toBeDefined());
    const secondId = nodeOf("Second")?.id;
    await waitFor(() =>
      expect(graph.links.filter(([from]) => from === secondId)).toEqual([[secondId, TIDES]]),
    );

    // 2) Keep on this device from <SaveOpen>, reopen to see "Let it be", switch panel to [REEDS], then click Let it be.
    drive.emptyQueue();
    drive.nextPut("silent");
    withLink([TIDES]);
    await press("Save state");
    const openAgain = await form();
    await within(openAgain).findByText("Tide tables");
    fireEvent.change(within(openAgain).getByLabelText("State name"), {
      target: { value: "Third" },
    });
    await press("Save state", openAgain);
    await screen.findByText(/Did “Third” reach Harbor\?/);
    drive.setSilent(false);
    await press("Keep on this device");
    await waitFor(() => expect(screen.queryByText(/Did “Third”/)).toBeNull());
    await press("Save state");
    await screen.findByText(/Did “Third” reach Harbor\?/);
    act(() => withLink([REEDS]));
    await press("Let it be");
    const afterLetBe = await form();
    expect(await within(afterLetBe).findByText("Reed beds")).toBeInTheDocument();
    expect(within(afterLetBe).queryByText("Tide tables")).toBeNull();
    // Freeze still holds after Let it be.
    act(() => withLink([REEDS, TIDES]));
    await new Promise((resolve) => setTimeout(resolve, 40));
    expect(within(afterLetBe).queryByText("Tide tables")).toBeNull();
    fireEvent.change(within(afterLetBe).getByLabelText("State name"), {
      target: { value: "Fourth" },
    });
    await press("Save state", afterLetBe);
    await waitFor(() => expect(nodeOf("Fourth")).toBeDefined());
    const fourthId = nodeOf("Fourth")?.id;
    await waitFor(() =>
      expect(graph.links.filter(([from]) => from === fourthId)).toEqual([[fourthId, REEDS]]),
    );
  });

  it("says nothing of the graph when deleting a state whose node is already archived, and still warns on a real refusal", async () => {
    await strip();
    await save("Dawn");
    await waitFor(() => expect(graph.links).toHaveLength(2));
    const node = nodeOf("Dawn");
    if (!node) throw new Error("missing node");
    // Archived on the map before the list refreshes (row.node is stale/null).
    node.active = false;
    await more("Dawn");
    await press("Delete");
    const notice = await screen.findByText(/“Dawn” is deleted from Harbor\./);
    expect(notice).not.toHaveTextContent("The graph still shows it.");

    // Real refusal on an active node still warns the person.
    await save("Dusk");
    await waitFor(() => expect(nodeOf("Dusk")?.active).toBe(true));
    graph.setMood("refuse");
    await more("Dusk");
    await press("Delete");
    const refused = await screen.findByText(/“Dusk” is deleted from Harbor\./);
    expect(refused).toHaveTextContent("The graph still shows it.");
  });

  it("asks anew and sends nothing when a drive gains a graph while the save form stands open", async () => {
    world({ ...HARBOR, hasGraph: false });
    await strip();
    await press("Save state");
    const asked = await form();
    expect(asked).toHaveTextContent("Beside it keeper writes a page of this panel.");
    expect(asked).not.toHaveTextContent(/graph/i);
    // Drive gains a graph before submit.
    drive.setDomains([{ ...HARBOR, hasGraph: true }]);
    fireEvent.change(within(asked).getByLabelText("State name"), { target: { value: "Dawn" } });
    await press("Save state", asked);
    expect(
      await screen.findByText(
        "Whether Harbor has a graph has changed meanwhile. This state was not saved. Choose again where it goes.",
      ),
    ).toBeInTheDocument();
    expect(drive.sent()).toBe(0);
  });

  it("reopened SaveForm awaiting way.save writes, owes and tells nothing after Ann -> Ben switch, while same person still hears the end", async () => {
    // 1) Ann -> Ben switch while reopened SaveForm awaits way.save: Ben gets no owed entry, page, node, or notice.
    world(MARSH);
    const view = await strip();
    let releasePut!: () => void;
    const putGate = new Promise<void>((resolve) => {
      releasePut = resolve;
    });
    let enteredPut = false;
    const orig = graph.client.call.bind(graph.client);
    resetCoreClientForTest({
      ...graph.client,
      call: async (op: string, input: unknown) => {
        if (op === "files.put" && !enteredPut) {
          enteredPut = true;
          await putGate;
        }
        return orig(op as never, input as never);
      },
    } as typeof graph.client);
    await press("Save state");
    const asked = await form();
    fireEvent.change(within(asked).getByLabelText("Place"), {
      target: {
        value: within(asked).getByRole<HTMLOptionElement>("option", { name: /marsh/i }).value,
      },
    });
    await within(asked).findByText("Reed beds");
    fireEvent.change(within(asked).getByLabelText("State name"), { target: { value: "Dawn" } });
    await press("Save state", asked);
    await waitFor(() => expect(enteredPut).toBe(true));
    // Close SaveForm and reopen it while way.save is still in flight (shows "Saving…").
    const bar = screen.getByRole("group", { name: "This panel’s state" });
    await press("Save state", bar);
    await press("Save state", bar);
    await screen.findByText("Saving…");
    // Ben signs in before way.save finishes.
    act(() => setPrincipalForTest("ben"));
    releasePut();
    await new Promise((resolve) => setTimeout(resolve, 60));
    const entry = Object.keys(drive.states("marshwatch"))[0];
    expect(entry).toBeDefined();
    const entryId = drive.idAt("marshwatch", entry ?? "") ?? "";
    expect(Object.keys(drive.files("marshwatch")).some((path) => path.endsWith(".panel.md"))).toBe(
      false,
    );
    expect(nodeOf("Dawn")).toBeUndefined();
    expect(screen.queryByText(/“Dawn” is saved on Marsh watch\./)).toBeNull();
    const { owedOf } = await import("@/lib/stores/a2ui/nodes-owed");
    expect(owedOf(entryId)).toBeUndefined();
    act(() => setPrincipalForTest("ann"));
    expect(owedOf(entryId)).toBeDefined();
    view.unmount();

    // 2) Same person (Ann) reopening SaveForm while way.save is pending still hears the end and gets page + nodes.
    setPrincipalForTest("ann");
    resetPanelsStoreForTest();
    forgetFoldersForTest();
    forgetSavesForTest();
    forgetSaidForTest();
    forgetQueuedNodesForTest();
    forgetFollowUpsForTest();
    writeCookie("keeper_a2ui_save_place=; path=/; max-age=0");
    writeCookie("keeper_a2ui_nodes_owed=; path=/; max-age=0");
    world(MARSH);
    let releaseSame!: () => void;
    const sameGate = new Promise<void>((resolve) => {
      releaseSame = resolve;
    });
    let enteredSame = false;
    const origSame = graph.client.call.bind(graph.client);
    resetCoreClientForTest({
      ...graph.client,
      call: async (op: string, input: unknown) => {
        if (op === "files.put" && !enteredSame) {
          enteredSame = true;
          await sameGate;
        }
        return origSame(op as never, input as never);
      },
    } as typeof graph.client);
    await strip();
    await press("Save state");
    const askedSame = await form();
    fireEvent.change(within(askedSame).getByLabelText("Place"), {
      target: {
        value: within(askedSame).getByRole<HTMLOptionElement>("option", { name: /marsh/i }).value,
      },
    });
    await within(askedSame).findByText("Reed beds");
    fireEvent.change(within(askedSame).getByLabelText("State name"), {
      target: { value: "Noon" },
    });
    await press("Save state", askedSame);
    await waitFor(() => expect(enteredSame).toBe(true));
    const barSame = screen.getByRole("group", { name: "This panel’s state" });
    await press("Save state", barSame);
    await press("Save state", barSame);
    await screen.findByText("Saving…");
    releaseSame();
    expect(await screen.findByText(/“Noon” is saved on Marsh watch\./)).toBeInTheDocument();
    await new Promise((resolve) => setTimeout(resolve, 40));
    expect(screen.getAllByText(/“Noon” is saved on Marsh watch\./)).toHaveLength(1);
    await waitFor(() => expect(nodeOf("Noon")).toBeDefined());
    await waitFor(() => expect(graph.links).toHaveLength(2));
  });

  it("lookFor on a reopened OpenSave shows, tells and owes nothing if another person signs in while askAgain is awaiting", async () => {
    world(MARSH);
    await strip();
    // Create an unanswered OpenSave under Ann.
    drive.nextPut("silent");
    await press("Save state");
    const firstAsk = await form();
    fireEvent.change(within(firstAsk).getByLabelText("Place"), {
      target: {
        value: within(firstAsk).getByRole<HTMLOptionElement>("option", { name: /marsh/i }).value,
      },
    });
    await within(firstAsk).findByText("Reed beds");
    fireEvent.change(within(firstAsk).getByLabelText("State name"), {
      target: { value: "SecretDawn" },
    });
    await press("Save state", firstAsk);
    await screen.findByText(/Did “SecretDawn” reach Marsh watch\?/);
    drive.setSilent(false);
    // Close SaveForm, then gate files.ls so lookFor pauses inside askAgain when SaveForm reopens.
    await press("Save state");
    let releaseLs!: () => void;
    const lsGate = new Promise<void>((resolve) => {
      releaseLs = resolve;
    });
    let enteredLs = false;
    const orig = graph.client.call.bind(graph.client);
    resetCoreClientForTest({
      ...graph.client,
      call: async (op: string, input: unknown) => {
        if (op === "files.ls" && !enteredLs) {
          enteredLs = true;
          await lsGate;
        }
        return orig(op as never, input as never);
      },
    } as typeof graph.client);
    await press("Save state");
    await waitFor(() => expect(enteredLs).toBe(true));
    // Ben signs in before askAgain resolves (returns "unknown"): Ben must NOT see Ann's <SaveOpen> dialog.
    act(() => setPrincipalForTest("ben"));
    releaseLs();
    await new Promise((resolve) => setTimeout(resolve, 60));
    expect(screen.queryByText(/Did “SecretDawn” reach Marsh watch\?/)).toBeNull();
    expect(screen.queryByText(/“SecretDawn” is saved on Marsh watch\./)).toBeNull();
    expect(Object.keys(drive.files("marshwatch")).some((path) => path.endsWith(".panel.md"))).toBe(
      false,
    );
    expect(nodeOf("SecretDawn")).toBeUndefined();
    expect(document.cookie).not.toContain("keeper_a2ui_nodes_owed=");

    // Also when askAgain finds the file saved after Ann -> Ben switch: Ben gets no notice, page, node, or owed entry,
    // and Ann's OpenSave is not cleared by letSaveBe(). Close Ben's remounted form first, switch to Ann and let
    // onPrincipal("ann")'s reload settle, then arm the files.ls gate right before reopening SaveForm.
    const bar = screen.getByRole("group", { name: "This panel’s state" });
    await press("Save state", bar);
    drive.flush();
    act(() => setPrincipalForTest("ann"));
    await new Promise((resolve) => setTimeout(resolve, 40));
    let releaseLs2!: () => void;
    const lsGate2 = new Promise<void>((resolve) => {
      releaseLs2 = resolve;
    });
    let enteredLs2 = false;
    resetCoreClientForTest({
      ...graph.client,
      call: async (op: string, input: unknown) => {
        if (op === "files.ls" && !enteredLs2) {
          enteredLs2 = true;
          await lsGate2;
        }
        return orig(op as never, input as never);
      },
    } as typeof graph.client);
    await press("Save state", bar);
    await waitFor(() => expect(enteredLs2).toBe(true));
    act(() => setPrincipalForTest("ben"));
    releaseLs2();
    await new Promise((resolve) => setTimeout(resolve, 60));
    expect(screen.queryByText(/“SecretDawn” is saved on Marsh watch\./)).toBeNull();
    expect(Object.keys(drive.files("marshwatch")).some((path) => path.endsWith(".panel.md"))).toBe(
      false,
    );
    expect(nodeOf("SecretDawn")).toBeUndefined();
    expect(document.cookie).not.toContain("keeper_a2ui_nodes_owed=");
    // Close Ben's form before checking that Ann's OpenSave was not prematurely cleared by letSaveBe().
    await press("Save state", bar);
    act(() => setPrincipalForTest("ann"));
    expect(saveOnItsWay(BIRDS_ID)).toMatchObject({ open: { name: "SecretDawn" } });
  });

  it("does not overwrite a new surface's list when an earlier surface's followUp finishes without unmounting", async () => {
    const OTHER_SURFACE = "tide_log_surface";
    store.agent.upsert(OTHER_SURFACE, {
      title: "Tide log",
      state: { level: 3 },
      catalogId: KEEPER_GRAPH_CATALOG_ID,
      components: [{ id: "root", component: "Text", text: "Low water" }],
    });
    resetA2uiAppForTest(store.transport);
    startA2uiSurfaces();
    const { deviceStates } = await import("@/lib/stores/a2ui/saved-states");
    const { panelId: panelA } = await deviceStates(BIRDS_ID);
    const { panelId: panelB } = await deviceStates(OTHER_SURFACE);
    if (!panelA || !panelB) throw new Error("missing panel ids");

    // Panel A has an owed state so startup followUp runs graph.edit; Panel B has a settled state already.
    const entryA = drive.write(
      "harbor",
      "files/panels/Dawn-bird-count/2026-06-18-0600-Dawn.panel.json",
      `${JSON.stringify({ format: 1, panel_id: panelA, state: {} })}\n`,
    );
    const { oweNode } = await import("@/lib/stores/a2ui/nodes-owed");
    oweNode(entryA, []);
    const entryB = drive.write(
      "harbor",
      "files/panels/Tide-log/2026-06-18-0700-Tide.panel.json",
      `${JSON.stringify({ format: 1, panel_id: panelB, state: {} })}\n`,
    );
    graph.add({
      id: "01JQ0KF0000000000000000090",
      entry: drive.idAt("harbor", "files/panels/Tide-log") ?? null,
      kind: "Collection",
      title: "Tide log",
      properties: { "okf:integrity": "untrusted", "okf:type": "Panel" },
    });
    graph.add({
      id: "01JQ0KF0000000000000000091",
      entry: entryB,
      kind: "Resource",
      title: "Tide",
      properties: { "okf:integrity": "untrusted", "okf:type": "Panel state" },
    });
    graph.settle();

    let releaseEdit!: () => void;
    const editGate = new Promise<void>((resolve) => {
      releaseEdit = resolve;
    });
    let markEnteredEdit!: () => void;
    const enteredEdit = new Promise<void>((resolve) => {
      markEnteredEdit = resolve;
    });
    let gated = false;
    const orig = graph.client.call.bind(graph.client);
    resetCoreClientForTest({
      ...graph.client,
      call: async (op: string, input: unknown) => {
        if (op === "graph.edit" && !gated) {
          gated = true;
          markEnteredEdit();
          await editGate;
        }
        return orig(op as never, input as never);
      },
    } as typeof graph.client);

    function Host({ surfaceId, title }: { surfaceId: string; title: string }) {
      const states = usePanelStates(surfaceId, title, 0);
      const names = states.drives?.flatMap((g) => g.states.map((s) => s.name)).join(",") ?? "";
      return <div data-testid="host-states">{names}</div>;
    }

    const view = render(<Host surfaceId={BIRDS_ID} title={BIRDS_TITLE} />);
    await waitFor(() => expect(screen.getByTestId("host-states")).toHaveTextContent("Dawn"));
    await enteredEdit;
    // Switch surfaceId in place without unmounting (as another host like Story 2.4 may do).
    view.rerender(<Host surfaceId={OTHER_SURFACE} title="Tide log" />);
    await waitFor(() => expect(screen.getByTestId("host-states")).toHaveTextContent("Tide"));
    // Let surface A's followUp complete; it must NOT invoke A's stale reload() and overwrite B's list.
    releaseEdit();
    await new Promise((resolve) => setTimeout(resolve, 60));
    expect(screen.getByTestId("host-states")).toHaveTextContent("Tide");
    expect(screen.getByTestId("host-states")).not.toHaveTextContent("Dawn");
  });

  it("does not bring back 'Its node in the graph follows' when an in-flight reload finishes after sign-out", async () => {
    const COVE = { ...HARBOR, name: "cove", displayName: "Cove" };
    graph.setMood("refuse");
    await strip();
    await save("Dawn");
    await waitFor(async () => expect(await row("Dawn")).toHaveTextContent(FOLLOWS));
    // Close the list, add a second own drive Cove so reload() reads Harbor and Cove in parallel.
    await press(/^Saved states/);
    drive.setDomains([HARBOR, COVE]);

    let releaseCove!: () => void;
    const coveGate = new Promise<void>((resolve) => {
      releaseCove = resolve;
    });
    let markCove!: () => void;
    const coveEntered = new Promise<void>((resolve) => {
      markCove = resolve;
    });
    let markHarbor!: () => void;
    const harborDone = new Promise<void>((resolve) => {
      markHarbor = resolve;
    });
    let coveGated = false;
    let harborSeen = false;
    const orig = graph.client.call.bind(graph.client);
    resetCoreClientForTest({
      ...graph.client,
      call: async (op: string, input: unknown) => {
        if (op === "files.ls") {
          const inp = input as { target?: { domain?: string }; path?: string };
          if (inp?.target?.domain === "cove" && !coveGated) {
            coveGated = true;
            markCove();
            await coveGate;
          }
          const res = await orig(op as never, input as never);
          if (
            inp?.target?.domain === "harbor" &&
            !harborSeen &&
            inp?.path?.includes("Dawn-bird-count")
          ) {
            harborSeen = true;
            markHarbor();
          }
          return res;
        }
        return orig(op as never, input as never);
      },
    } as typeof graph.client);

    await press(/^Saved states/);
    // Wait until Harbor's folderOf has finished panelOf() -> shown() -> owedOf() (nodeFollows: true) while Cove pauses.
    await Promise.all([harborDone, coveEntered]);
    await new Promise((resolve) => setTimeout(resolve, 20));
    // Sign out before the in-flight reload() resolves: onPrincipal(null) clears FOLLOWS and bumps asked.drives.
    act(() => setPrincipalForTest(null));
    expect(await row("Dawn")).not.toHaveTextContent(FOLLOWS);
    releaseCove();
    await new Promise((resolve) => setTimeout(resolve, 60));
    expect(await row("Dawn")).not.toHaveTextContent(FOLLOWS);
  });

  it("restarts SaveForm when identity settles at startup and when the same person re-signs in during a save", async () => {
    // 1) At startup (mirrors pending): opening SaveForm while accounts.domains is pending does not stay stuck on
    // "Looking for a place…" once identity settles.
    setPrincipalForTest(null);
    const orig = graph.client.call.bind(graph.client);
    const view = await strip();
    await new Promise((resolve) => setTimeout(resolve, 40));
    let releaseFirstDomains!: () => void;
    const firstDomainsGate = new Promise<void>((resolve) => {
      releaseFirstDomains = resolve;
    });
    let gatedDomains = false;
    resetCoreClientForTest({
      ...graph.client,
      call: async (op: string, input: unknown) => {
        if (op === "accounts.domains" && !gatedDomains) {
          gatedDomains = true;
          await firstDomainsGate;
        }
        return orig(op as never, input as never);
      },
    } as typeof graph.client);
    await press("Save state");
    expect(await screen.findByText("Looking for a place…")).toBeInTheDocument();
    // Mirrors settle as Ann while the initial lookup is still pending: SaveForm remounts and opens the question.
    act(() => setPrincipalForTest("ann"));
    releaseFirstDomains();
    const asked = await form();
    expect(asked).toHaveTextContent("Beside it keeper writes a page of this panel");

    // 2) Same person (clientId rotation, then sign-out + re-sign-in as Ann) during an in-flight drive save:
    // SaveForm remounts, picks up saveOnItsWay, and delivers the final notice + page + nodes to Ann.
    let releasePut!: () => void;
    const putGate = new Promise<void>((resolve) => {
      releasePut = resolve;
    });
    let markPut!: () => void;
    const enteredPut = new Promise<void>((resolve) => {
      markPut = resolve;
    });
    let gatedPut = false;
    resetCoreClientForTest({
      ...graph.client,
      call: async (op: string, input: unknown) => {
        if (op === "files.put" && !gatedPut) {
          gatedPut = true;
          markPut();
          await putGate;
        }
        return orig(op as never, input as never);
      },
    } as typeof graph.client);
    await within(asked).findByText("Reed beds");
    fireEvent.change(within(asked).getByLabelText("State name"), { target: { value: "Dawn" } });
    await press("Save state", asked);
    await enteredPut;
    // Rotate clientId, then sign out and back in as the same person (Ann) before files.put finishes.
    act(() => {
      hqHolderStore
        .getState()
        .setHolder({ kind: "person", server: MEMORY_SERVER, actorId: "ann", clientId: "ann-c2" });
    });
    expect(await screen.findByText("Saving…")).toBeInTheDocument();
    act(() => setPrincipalForTest(null));
    act(() => setPrincipalForTest("ann"));
    expect(await screen.findByText("Saving…")).toBeInTheDocument();
    releasePut();
    expect(await screen.findByText(/“Dawn” is saved on Harbor\./)).toBeInTheDocument();
    await waitFor(() => expect(nodeOf("Dawn")).toBeDefined());
    await waitFor(() => expect(graph.links).toHaveLength(2));
    view.unmount();
  });

  it("does not leave SavedList stuck on 'Reading…' when sign-out happens during the initial reload", async () => {
    let releaseLs!: () => void;
    const lsGate = new Promise<void>((resolve) => {
      releaseLs = resolve;
    });
    let markLs!: () => void;
    const enteredLs = new Promise<void>((resolve) => {
      markLs = resolve;
    });
    let gated = false;
    const orig = graph.client.call.bind(graph.client);
    resetCoreClientForTest({
      ...graph.client,
      call: async (op: string, input: unknown) => {
        if (op === "files.ls") {
          if (!gated) {
            gated = true;
            markLs();
          }
          await lsGate;
        }
        return orig(op as never, input as never);
      },
    } as typeof graph.client);

    await strip();
    await press(/^Saved states/);
    await enteredLs;
    expect(await screen.findByText("Reading…")).toBeInTheDocument();
    // Sign out while the first reload() still has drives === null: list leaves "Reading…" and shows count 0.
    act(() => setPrincipalForTest(null));
    await waitFor(() => expect(screen.queryByText("Reading…")).toBeNull());
    expect(
      await screen.findByText(/keeper sees no saved states of this panel on this device\./),
    ).toBeInTheDocument();
    expect(screen.getByRole("button", { name: /^Saved states 0/ })).toBeInTheDocument();
    releaseLs();
    await new Promise((resolve) => setTimeout(resolve, 40));
    expect(screen.queryByText("Reading…")).toBeNull();
  });

  it("owes for the initiator when Send again lands after a principal switch, and suppresses unknown-save toasts after a switch", async () => {
    // 1) Send again: Ann retries an OpenSave on Marsh watch while files.put is gated; Ben signs in before it resolves.
    // Ann's owed entry is recorded under Ann (with named node REEDS), while Ben sees/writes/owes nothing.
    world(MARSH);
    const view = await strip();
    drive.nextPut("silent");
    await press("Save state");
    const firstAsk = await form();
    fireEvent.change(within(firstAsk).getByLabelText("Place"), {
      target: {
        value: within(firstAsk).getByRole<HTMLOptionElement>("option", { name: /marsh/i }).value,
      },
    });
    await within(firstAsk).findByText("Reed beds");
    fireEvent.change(within(firstAsk).getByLabelText("State name"), {
      target: { value: "ResentDawn" },
    });
    await press("Save state", firstAsk);
    await screen.findByText(/Did “ResentDawn” reach Marsh watch\?/);
    drive.setSilent(false);
    drive.emptyQueue();

    let releasePut!: () => void;
    const putGate = new Promise<void>((resolve) => {
      releasePut = resolve;
    });
    let markPut!: () => void;
    const enteredPut = new Promise<void>((resolve) => {
      markPut = resolve;
    });
    let gatedPut = false;
    const orig = graph.client.call.bind(graph.client);
    resetCoreClientForTest({
      ...graph.client,
      call: async (op: string, input: unknown) => {
        if (op === "files.put" && !gatedPut) {
          gatedPut = true;
          markPut();
          await putGate;
        }
        return orig(op as never, input as never);
      },
    } as typeof graph.client);

    await press("Send again");
    await enteredPut;
    act(() => setPrincipalForTest("ben"));
    releasePut();
    await new Promise((resolve) => setTimeout(resolve, 60));
    const resentPath = Object.keys(drive.states("marshwatch"))[0];
    expect(resentPath).toBeDefined();
    const resentId = drive.idAt("marshwatch", resentPath ?? "") ?? "";
    expect(screen.queryByText(/ResentDawn/)).toBeNull();
    expect(Object.keys(drive.files("marshwatch")).some((path) => path.endsWith(".panel.md"))).toBe(
      false,
    );
    expect(nodeOf("ResentDawn")).toBeUndefined();
    const { owedOf } = await import("@/lib/stores/a2ui/nodes-owed");
    expect(owedOf(resentId)).toBeUndefined();
    act(() => setPrincipalForTest("ann"));
    expect(owedOf(resentId)).toMatchObject({ entry: resentId, about: [REEDS] });
    view.unmount();

    // 2) onSubmit returning "unknown" after Ann -> Ben switch: tell()'s entry guard suppresses sayLate() toast to Ben.
    setPrincipalForTest("ann");
    resetPanelsStoreForTest();
    forgetFoldersForTest();
    forgetSavesForTest();
    forgetSaidForTest();
    forgetQueuedNodesForTest();
    forgetFollowUpsForTest();
    writeCookie("keeper_a2ui_save_place=; path=/; max-age=0");
    writeCookie("keeper_a2ui_nodes_owed=; path=/; max-age=0");
    world(MARSH);
    drive.nextPut("silent");
    let releaseLost!: () => void;
    const lostGate = new Promise<void>((resolve) => {
      releaseLost = resolve;
    });
    let markLost!: () => void;
    const enteredLost = new Promise<void>((resolve) => {
      markLost = resolve;
    });
    let gatedLost = false;
    const orig2 = graph.client.call.bind(graph.client);
    resetCoreClientForTest({
      ...graph.client,
      call: async (op: string, input: unknown) => {
        if (op === "files.put" && !gatedLost) {
          gatedLost = true;
          markLost();
          await lostGate;
        }
        return orig2(op as never, input as never);
      },
    } as typeof graph.client);

    await strip();
    await press("Save state");
    const lostForm = await form();
    fireEvent.change(within(lostForm).getByLabelText("Place"), {
      target: {
        value: within(lostForm).getByRole<HTMLOptionElement>("option", { name: /marsh/i }).value,
      },
    });
    await within(lostForm).findByText("Reed beds");
    fireEvent.change(within(lostForm).getByLabelText("State name"), {
      target: { value: "LostDawn" },
    });
    await press("Save state", lostForm);
    await enteredLost;
    act(() => setPrincipalForTest("ben"));
    releaseLost();
    await new Promise((resolve) => setTimeout(resolve, 60));
    expect(screen.queryByText(/LostDawn/)).toBeNull();
    expect(screen.queryByText(/Did “LostDawn” reach Marsh watch\?/)).toBeNull();
  });
});
