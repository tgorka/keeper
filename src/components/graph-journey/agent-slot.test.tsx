import { act, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { A2UI_SOURCE_BADGE } from "@/components/a2ui/a2ui-panel";
import { NODE_NOT_AVAILABLE, type NodeRefResolver } from "@/components/a2ui/node-ref-context";
import { nodeRefResolver, type ResolvedNode } from "@/components/a2ui/node-ref-resolver";
import type { GraphRiverNodeVm, GraphRiverOutput } from "@/lib/core/gen/operations";
import type { WireReachVm } from "@/lib/ipc/gen/WireReachVm";
import { a2uiApp, resetA2uiAppForTest, startA2uiSurfaces } from "@/lib/stores/a2ui-app";
import {
  createMemoryA2uiTransport,
  type MemoryA2uiTransport,
} from "@/lib/stores/a2ui-memory-transport";
import { JOURNEY_FINDER_AGENT_SLOT, JOURNEY_INSPECTOR_AGENT_SLOT } from "@/lib/stores/a2ui-slots";
import { A2UI_GRAPH_CATALOG_ID } from "@/lib/stores/a2ui-transport";
import { resetPanelsStoreForTest } from "@/lib/stores/panels";
import { shellRegistryStore } from "@/lib/stores/shell-registry";
import { AGENT_SLOT_PICKER_LABEL, AgentSlot } from "./agent-slot";

const SERVER = "https://hq.example";
const HARBOR = "keeper://d/tgdrive/node/harbor_walk";
const NOBODY = "keeper://d/tgdrive/node/nobody";
const UNLISTED = "keeper://d/secrets/node/harbor_walk";
const ELSEWHERE = "keeper://d/work/node/harbor_walk";
const OTHER_SERVER = "keeper://d/remote/node/harbor_walk";

function node(id: string, title: string, kind = "Collection"): GraphRiverNodeVm {
  return {
    id,
    kind,
    title,
    link: `keeper://d/tgdrive/node/${id}`,
    priority: "normal",
  } as GraphRiverNodeVm;
}

const PATH = [
  node("root", "tgdrive"),
  node("notes", "Notes"),
  node("journal", "Journal"),
  node("y2026", "2026"),
];
const HARBOR_NODE = node("harbor_walk", "Harbor walk", "Note");

/** A replica holding Harbor walk in tgdrive and in work; `secrets` is not on the wire's list. */
function client() {
  const call = vi.fn(async (operation: string, input: Record<string, unknown>) => {
    if (operation === "link.resolve") {
      const link = input.link as string;
      const match = /^keeper:\/\/d\/([^/]+)\/node\/(.+)$/.exec(link);
      if (match === null) throw new Error("not a link");
      const domain = match[1] as string;
      return {
        kind: "node",
        server: domain === "remote" ? "https://elsewhere.example" : SERVER,
        domain,
        node: match[2],
      };
    }
    if (operation === "graph.river") {
      if (input.focus !== "harbor_walk") {
        return {
          ok: true,
          path: PATH,
          focus: "root",
          selected: null,
        } as unknown as GraphRiverOutput;
      }
      return {
        ok: true,
        path: PATH,
        focus: "y2026",
        selected: HARBOR_NODE,
      } as unknown as GraphRiverOutput;
    }
    throw new Error(`unexpected ${operation}`);
  });
  return { call };
}

const REACH: WireReachVm[] = [
  { server: SERVER, domain: "tgdrive", listed: true, group: false, reason: null },
  { server: SERVER, domain: "work", listed: true, group: false, reason: null },
  { server: SERVER, domain: "secrets", listed: false, group: false, reason: "not listed" },
  {
    server: "https://elsewhere.example",
    domain: "remote",
    listed: true,
    group: false,
    reason: null,
  },
];

function resolverOver(focus = vi.fn()) {
  const core = client();
  const resolver = nodeRefResolver({
    client: core as never,
    domains: [{ server: SERVER, domain: "tgdrive" }],
    reach: async () => REACH,
    focus,
  });
  return { resolver, core, focus };
}

let fake: MemoryA2uiTransport;
let desktop = shellRegistryStore.getState().registry;

beforeEach(() => {
  desktop = shellRegistryStore.getState().registry;
  resetPanelsStoreForTest();
  fake = createMemoryA2uiTransport();
  resetA2uiAppForTest(fake.transport);
});

afterEach(() => {
  resetA2uiAppForTest();
  shellRegistryStore.setState({ registry: desktop, failed: false });
});

describe("nodeRefResolver: keeper's facts for a node link (E03-REQ-03, E03-REQ-04, INV-12)", () => {
  it("answers the replica's title, kind and path for a node of a listed domain on the journey's server", async () => {
    const { resolver, core } = resolverOver();
    expect(await resolver.resolve(HARBOR)).toEqual({
      title: "Harbor walk",
      kind: "Note",
      path: ["tgdrive", "Notes", "Journal", "2026"],
      focusable: true,
    });
    expect(core.call).toHaveBeenCalledWith("graph.river", {
      target: { server: SERVER, domain: "tgdrive" },
      focus: "harbor_walk",
      selected: "harbor_walk",
      layout: "journey",
      budget: 1,
    });
    // Read once per resolver.
    await resolver.resolve(HARBOR);
    expect(core.call.mock.calls.filter(([op]) => op === "graph.river")).toHaveLength(1);
    // Another listed domain of the journey's server resolves, but is not the journey's to focus.
    expect(await resolver.resolve(ELSEWHERE)).toMatchObject({ focusable: false });
  });

  it("answers null alike for an unknown node, an unlisted domain, another server and a failed read", async () => {
    const { resolver, core } = resolverOver();
    expect(await resolver.resolve(NOBODY)).toBeNull();
    expect(await resolver.resolve(UNLISTED)).toBeNull();
    expect(await resolver.resolve(OTHER_SERVER)).toBeNull();
    expect(await resolver.resolve("keeper://d/tgdrive/path/a")).toBeNull();
    // The unlisted domain and the other server never reach the replica.
    const rivers = core.call.mock.calls
      .filter(([op]) => op === "graph.river")
      .map(([, input]) => (input as { target: { domain: string } }).target.domain);
    expect(rivers).toEqual(["tgdrive"]);
  });

  it("with no journey drive and no focus (the Panel Strip): any server, still the reach, never focusable", async () => {
    const core = client();
    const panel = nodeRefResolver({ client: core as never, reach: async () => REACH });
    expect(panel.focus).toBeUndefined();
    expect(await panel.resolve(HARBOR)).toMatchObject({ title: "Harbor walk", focusable: false });
    expect(await panel.resolve(OTHER_SERVER)).toMatchObject({ focusable: false });
    expect(await panel.resolve(UNLISTED)).toBeNull();
    expect(await panel.resolve(NOBODY)).toBeNull();
  });

  it("focuses only a resolved node of a drive on the map, as a search result's pick", async () => {
    const focus = vi.fn();
    const { resolver } = resolverOver(focus);
    resolver.focus?.(HARBOR);
    expect(focus).not.toHaveBeenCalled();
    await resolver.resolve(HARBOR);
    await resolver.resolve(ELSEWHERE);
    resolver.focus?.(ELSEWHERE);
    resolver.focus?.(HARBOR);
    expect(focus).toHaveBeenCalledTimes(1);
    const resolved = focus.mock.calls[0]?.[0] as ResolvedNode;
    expect(resolved.node).toEqual(HARBOR_NODE);
    expect(resolved.domain).toEqual({ server: SERVER, domain: "tgdrive" });
    expect(resolved.path.map((step) => step.title)).toEqual([
      "tgdrive",
      "Notes",
      "Journal",
      "2026",
    ]);
  });
});

describe("AgentSlot (E03-REQ-07, E03-REQ-08)", () => {
  const still: NodeRefResolver = { resolve: async () => null };

  it("draws the newest of two surfaces naming the slot in keeper's chrome, and the person picks", async () => {
    startA2uiSurfaces();
    fake.agent.upsert("first_help", {
      components: [{ id: "root", component: "Text", text: "Older suggestion" }],
      title: "First",
      catalogId: A2UI_GRAPH_CATALOG_ID,
      slot: JOURNEY_FINDER_AGENT_SLOT,
    });
    fake.agent.upsert("second_help", {
      components: [{ id: "root", component: "Text", text: "Newer suggestion" }],
      title: "Second",
      catalogId: A2UI_GRAPH_CATALOG_ID,
      slot: JOURNEY_FINDER_AGENT_SLOT,
    });
    fake.agent.upsert("inspector_help", {
      components: [{ id: "root", component: "Text", text: "Not here" }],
      catalogId: A2UI_GRAPH_CATALOG_ID,
      slot: JOURNEY_INSPECTOR_AGENT_SLOT,
    });
    render(<AgentSlot slot={JOURNEY_FINDER_AGENT_SLOT} resolver={still} />);
    expect(await screen.findByText("Newer suggestion")).toBeInTheDocument();
    expect(screen.queryByText("Older suggestion")).toBeNull();
    expect(screen.queryByText("Not here")).toBeNull();
    expect(screen.getByRole("heading", { name: "Second" })).toBeInTheDocument();
    expect(screen.getByText(A2UI_SOURCE_BADGE)).toBeInTheDocument();
    expect(screen.getByRole("button", { name: "Collapse Second" })).toHaveAttribute(
      "aria-expanded",
      "true",
    );
    expect(screen.getByRole("button", { name: "Dismiss Second" })).toBeInTheDocument();
    // Exactly one surface is drawn.
    expect(document.querySelectorAll("[data-agent-surface]")).toHaveLength(1);

    const picker = screen.getByLabelText(AGENT_SLOT_PICKER_LABEL);
    expect(
      within(picker)
        .getAllByRole("option")
        .map((option) => option.textContent),
    ).toEqual(["First", "Second"]);
    fireEvent.change(picker, { target: { value: "first_help" } });
    expect(await screen.findByText("Older suggestion")).toBeInTheDocument();
    expect(screen.queryByText("Newer suggestion")).toBeNull();
  });

  it("says who drew the surface shown, and changes with it (A2UI/AD-19)", async () => {
    startA2uiSurfaces();
    const draw = (id: string, agent?: string) =>
      fake.agent.upsert(id, {
        components: [{ id: "root", component: "Text", text: id }],
        catalogId: A2UI_GRAPH_CATALOG_ID,
        slot: JOURNEY_FINDER_AGENT_SLOT,
        origin: agent === undefined ? undefined : { told_by: "agent", agent },
      });
    draw("first_help", "Sedge");
    draw("second_help");
    render(<AgentSlot slot={JOURNEY_FINDER_AGENT_SLOT} resolver={still} />);
    expect(await screen.findByText("Not known who drew it")).toBeTruthy();
    fireEvent.change(screen.getByLabelText(AGENT_SLOT_PICKER_LABEL), {
      target: { value: "first_help" },
    });
    const line = await screen.findByText(/The agent says it is/);
    expect(line.textContent).toBe("The agent says it is “Sedge”");
    expect(screen.queryByText("Not known who drew it")).toBeNull();
  });

  it("collapses its body, and Dismiss is the person's dismissal", async () => {
    startA2uiSurfaces();
    fake.agent.upsert("finder_help", {
      components: [{ id: "root", component: "Text", text: "A suggestion" }],
      title: "Help",
      catalogId: A2UI_GRAPH_CATALOG_ID,
      slot: JOURNEY_FINDER_AGENT_SLOT,
    });
    const { container } = render(<AgentSlot slot={JOURNEY_FINDER_AGENT_SLOT} resolver={still} />);
    expect(await screen.findByText("A suggestion")).toBeInTheDocument();
    fireEvent.click(screen.getByRole("button", { name: "Collapse Help" }));
    expect(screen.queryByText("A suggestion")).toBeNull();
    expect(screen.getByRole("button", { name: "Expand Help" })).toHaveAttribute(
      "aria-expanded",
      "false",
    );
    fireEvent.click(screen.getByRole("button", { name: "Expand Help" }));
    expect(await screen.findByText("A suggestion")).toBeInTheDocument();
    await act(async () => {
      fireEvent.click(screen.getByRole("button", { name: "Dismiss Help" }));
    });
    await waitFor(() => {
      expect(container.querySelector("[data-agent-surface]")).toBeNull();
    });
    expect(fake.calls.some((call) => call.operation === "a2ui.surface_delete")).toBe(true);
    expect(a2uiApp().store.getState().surfaces.finder_help).toBeUndefined();
  });

  it("names the surface with its title as text, never markup", async () => {
    startA2uiSurfaces();
    fake.agent.upsert("finder_help", {
      components: [{ id: "root", component: "Text", text: "x" }],
      title: '<img src=x onerror="alert(1)">',
      catalogId: A2UI_GRAPH_CATALOG_ID,
      slot: JOURNEY_FINDER_AGENT_SLOT,
    });
    const { container } = render(<AgentSlot slot={JOURNEY_FINDER_AGENT_SLOT} resolver={still} />);
    expect(
      await screen.findByRole("heading", { name: '<img src=x onerror="alert(1)">' }),
    ).toBeInTheDocument();
    expect(container.querySelector("img")).toBeNull();
  });

  it("renders nothing outside the native window (no a2ui kind in the registry)", () => {
    startA2uiSurfaces();
    fake.agent.upsert("finder_help", {
      components: [{ id: "root", component: "Text", text: "x" }],
      slot: JOURNEY_FINDER_AGENT_SLOT,
    });
    if (desktop === null) throw new Error("the test setup's registry");
    shellRegistryStore.setState({ registry: { ...desktop, panelKinds: [] }, failed: false });
    const { container } = render(
      <div data-testid="slot">
        <AgentSlot slot={JOURNEY_FINDER_AGENT_SLOT} resolver={still} />
      </div>,
    );
    expect(container.querySelector('[data-testid="slot"]')?.innerHTML).toBe("");
  });

  it("E03-REQ-03, E03-REQ-04, E03-REQ-06: a NodeRef shows keeper's facts and its click focuses the journey and logs node_focused", async () => {
    const focus = vi.fn();
    const { resolver } = resolverOver(focus);
    startA2uiSurfaces();
    fake.agent.upsert("finder_help", {
      components: [
        { id: "root", component: "Column", children: ["walk", "gone", "hidden"] },
        { id: "walk", component: "NodeRef", node: HARBOR },
        { id: "gone", component: "NodeRef", node: NOBODY },
        { id: "hidden", component: "NodeRef", node: UNLISTED },
      ],
      title: "Look here",
      catalogId: A2UI_GRAPH_CATALOG_ID,
      slot: JOURNEY_FINDER_AGENT_SLOT,
    });
    const { container } = render(
      <AgentSlot slot={JOURNEY_FINDER_AGENT_SLOT} resolver={resolver} />,
    );
    const button = await screen.findByRole("button", { name: /Harbor walk/ });
    await waitFor(() => {
      expect(container.querySelectorAll('[data-node-ref="unavailable"]')).toHaveLength(2);
    });
    const [gone, hidden] = [...container.querySelectorAll('[data-node-ref="unavailable"]')];
    expect(gone?.outerHTML).toBe(hidden?.outerHTML);
    expect(gone?.textContent).toBe(NODE_NOT_AVAILABLE);
    expect(container.querySelector("a, [href]")).toBeNull();
    expect(container.innerHTML).not.toContain("secrets");

    await act(async () => {
      fireEvent.click(button);
    });
    expect(focus).toHaveBeenCalledTimes(1);
    expect((focus.mock.calls[0]?.[0] as ResolvedNode).node.id).toBe("harbor_walk");
    await waitFor(() => {
      expect(fake.actions).toHaveLength(1);
    });
    expect(fake.actions[0]).toMatchObject({
      surface_id: "finder_help",
      source_component_id: "walk",
      event: "node_focused",
      context: { node: HARBOR },
    });
  });

  it("draws nothing when no surface names the slot", () => {
    startA2uiSurfaces();
    const { container } = render(
      <div data-testid="slot">
        <AgentSlot slot={JOURNEY_FINDER_AGENT_SLOT} resolver={still} />
      </div>,
    );
    expect(container.querySelector('[data-testid="slot"]')?.innerHTML).toBe("");
  });
});
