import { act, fireEvent, render, screen, waitFor } from "@testing-library/react";
import type { ReactNode } from "react";
import { describe, expect, it, vi } from "vitest";
import { KEEPER_A2UI_COMPONENTS } from "@/components/a2ui/catalog";
import {
  KEEPER_GRAPH_COMPONENTS,
  keeperGraphCatalog,
  NODE_FOCUSED_EVENT,
} from "@/components/a2ui/graph-catalog";
import {
  KEEPER_GRAPH_COMPONENT_APIS,
  NODE_LINK_PATTERN,
} from "@/components/a2ui/graph-catalog-api";
import {
  NODE_NOT_AVAILABLE,
  type NodeFacts,
  NodeRefContext,
  type NodeRefResolver,
} from "@/components/a2ui/node-ref-context";
import { catalogFor } from "@/components/a2ui/surface-session";
import A2uiSurfaceView from "@/components/a2ui/surface-view";
import { createMemoryA2uiTransport } from "@/lib/stores/a2ui-memory-transport";
import { createA2uiMirror } from "@/lib/stores/a2ui-mirror";
import { A2UI_GRAPH_CATALOG_ID } from "@/lib/stores/a2ui-transport";
import GRAPH_CATALOG from "../../../syncular/a2ui-catalog-graph-v1.json";
import LINK_VECTORS from "../../../syncular/link.vectors.json";

const HARBOR = "keeper://d/tgdrive/node/harbor_walk";
const UNKNOWN = "keeper://d/tgdrive/node/nobody";
const UNLISTED = "keeper://d/secrets/node/harbor_walk";

const HARBOR_FACTS: NodeFacts = {
  title: "Harbor walk",
  kind: "Note",
  path: ["tgdrive", "Notes", "Journal", "2026"],
  focusable: true,
};

/** keeper's facts for Harbor walk; every other link fails, each its own way. */
function resolver(focus?: (link: string) => void): NodeRefResolver {
  return {
    resolve: async (link) => {
      if (link === HARBOR) return HARBOR_FACTS;
      if (link === UNLISTED) throw new Error("outside the reach");
      return null;
    },
    ...(focus === undefined ? {} : { focus }),
  };
}

function nodeRef(node: string, id = "walk") {
  return { id, component: "NodeRef", node };
}

async function drawGraph(
  components: Record<string, unknown>[],
  provided: NodeRefResolver | null,
  surfaceId = "finder_help",
) {
  const fake = createMemoryA2uiTransport();
  fake.agent.upsert(surfaceId, { components, catalogId: A2UI_GRAPH_CATALOG_ID });
  const report = vi.fn();
  const mirror = createA2uiMirror(fake.transport, { report, onPaint: vi.fn() });
  mirror.start();
  const wrap = (node: ReactNode) =>
    provided === null ? (
      node
    ) : (
      <NodeRefContext.Provider value={provided}>{node}</NodeRefContext.Provider>
    );
  let container: HTMLElement = document.body;
  await act(async () => {
    ({ container } = render(wrap(<A2uiSurfaceView mirror={mirror} surfaceId={surfaceId} />)));
  });
  await waitFor(() => {
    expect(container.querySelector('[data-node-ref="resolving"]')).toBeNull();
  });
  return { fake, mirror, report, container };
}

/** Nothing an agent sent is a link, a script, an image or raw markup. */
function expectInert(container: HTMLElement) {
  expect(container.querySelector("a, [href], img, script, iframe")).toBeNull();
}

describe("the keeper:graph/v1 renderer catalog (RJ/AD-6)", () => {
  it("implements exactly the graph file's components and functions, v1's unchanged", () => {
    expect([...keeperGraphCatalog.components.keys()].sort()).toEqual(
      [...GRAPH_CATALOG.components].sort(),
    );
    expect([...keeperGraphCatalog.functions.keys()].sort()).toEqual(
      [...GRAPH_CATALOG.functions].sort(),
    );
    expect(keeperGraphCatalog.id).toBe(GRAPH_CATALOG.catalogId);
    expect(KEEPER_GRAPH_COMPONENTS).toHaveLength(15);
    expect(KEEPER_GRAPH_COMPONENTS.slice(0, 12)).toEqual(KEEPER_A2UI_COMPONENTS);
    expect(KEEPER_GRAPH_COMPONENTS.map((component) => component.schema)).toEqual(
      KEEPER_GRAPH_COMPONENT_APIS.map((api) => api.schema),
    );
    expect(catalogFor(A2UI_GRAPH_CATALOG_ID)).toBe(keeperGraphCatalog);
    expect(catalogFor("keeper:a2ui/v1")).not.toBe(keeperGraphCatalog);
  });

  it("E03-REQ-03 renders keeper's title, kind and path for a NodeRef, as text", async () => {
    const { container, report } = await drawGraph([nodeRef(HARBOR, "root")], resolver());
    expect(await screen.findByText("Harbor walk")).toBeInTheDocument();
    expect(screen.getByText("Note")).toBeInTheDocument();
    expect(screen.getByText("tgdrive › Notes › Journal › 2026")).toBeInTheDocument();
    expect(container.querySelector('[data-node-ref="text"]')).not.toBeNull();
    expect(screen.queryByRole("button")).toBeNull();
    expectInert(container);
    expect(container.innerHTML).not.toContain(HARBOR);
    expect(report).not.toHaveBeenCalled();
  });

  it("E03-REQ-04 renders an unknown node and an unlisted domain with identical bytes", async () => {
    const unknown = await drawGraph([nodeRef(UNKNOWN, "root")], resolver(), "unknown_ref");
    const unlisted = await drawGraph([nodeRef(UNLISTED, "root")], resolver(), "unlisted_ref");
    // No host's resolver at all (every host of keeper's provides one, the Panel Strip's included).
    const outside = await drawGraph([nodeRef(HARBOR, "root")], null, "unhosted_ref");
    for (const drawn of [unknown, unlisted, outside]) {
      const ref = drawn.container.querySelector("[data-node-ref]");
      expect(ref?.textContent).toBe(NODE_NOT_AVAILABLE);
      expectInert(drawn.container);
    }
    const bytes = (container: HTMLElement) =>
      container.querySelector("[data-node-ref]")?.outerHTML ?? "";
    expect(bytes(unknown.container)).toBe(bytes(unlisted.container));
    expect(bytes(unknown.container)).toBe(bytes(outside.container));
    expect(unknown.container.innerHTML).not.toContain("nobody");
    expect(unlisted.container.innerHTML).not.toContain("secrets");
  });

  it("lists a NodeList's nodes and draws a PathTrail from the root, all keeper's", async () => {
    const { container } = await drawGraph(
      [
        { id: "root", component: "Column", children: ["list", "trail"] },
        { id: "list", component: "NodeList", nodes: [HARBOR, UNKNOWN] },
        { id: "trail", component: "PathTrail", node: HARBOR },
      ],
      resolver(),
    );
    const items = container.querySelectorAll("ul > li");
    expect(items).toHaveLength(2);
    expect(items[0]).toHaveTextContent("Harbor walk");
    expect(items[1]).toHaveTextContent(NODE_NOT_AVAILABLE);
    const trail = screen.getByRole("navigation", { name: "Path" });
    expect(trail).toHaveTextContent("tgdrive›Notes›Journal›2026›Harbor walk");
    expect(trail.querySelector('[aria-current="location"]')).toHaveTextContent("Harbor walk");
    expectInert(container);
  });

  it("E03-REQ-06 makes a NodeRef a button where the host focuses: the click focuses and logs node_focused", async () => {
    const focus = vi.fn();
    const { container, fake } = await drawGraph([nodeRef(HARBOR, "root")], resolver(focus));
    const button = await screen.findByRole("button", { name: /Harbor walk/ });
    expect(container.querySelector('[data-node-ref="button"]')).toBe(button);
    await act(async () => {
      fireEvent.click(button);
    });
    expect(focus).toHaveBeenCalledWith(HARBOR);
    await waitFor(() => {
      expect(fake.actions).toHaveLength(1);
    });
    expect(fake.actions[0]).toMatchObject({
      surface_id: "finder_help",
      source_component_id: "root",
      event: NODE_FOCUSED_EVENT,
      context: { node: HARBOR },
    });
    expectInert(container);
  });

  it("never makes an unavailable or unfocusable node a button", async () => {
    const focus = vi.fn();
    const unknown = await drawGraph([nodeRef(UNKNOWN, "root")], resolver(focus), "gone_ref");
    expect(unknown.container.querySelector("button")).toBeNull();
    const elsewhere: NodeRefResolver = {
      resolve: async () => ({ ...HARBOR_FACTS, focusable: false }),
      focus,
    };
    const other = await drawGraph([nodeRef(HARBOR, "root")], elsewhere, "other_ref");
    expect(other.container.querySelector("button")).toBeNull();
    expect(other.container).toHaveTextContent("Harbor walk");
    expect(focus).not.toHaveBeenCalled();
    expect(unknown.fake.actions).toEqual([]);
  });

  it("renders a resolver's markup-looking title as text, never as HTML", async () => {
    const hostile: NodeRefResolver = {
      resolve: async () => ({
        ...HARBOR_FACTS,
        title: '<img src=x onerror="alert(1)">',
        path: ["<b>bold</b>"],
      }),
    };
    const { container } = await drawGraph([nodeRef(HARBOR, "root")], hostile);
    expect(container.querySelector("img, b")).toBeNull();
    expect(container).toHaveTextContent('<img src=x onerror="alert(1)">');
  });

  it("refuses a reference in a v1 surface: the processor holds v1's catalog only", async () => {
    const fake = createMemoryA2uiTransport();
    fake.agent.upsert("v1_surface", { components: [nodeRef(HARBOR, "root")] });
    const report = vi.fn();
    const mirror = createA2uiMirror(fake.transport, { report, onPaint: vi.fn() });
    mirror.start();
    let container: HTMLElement = document.body;
    await act(async () => {
      ({ container } = render(
        <NodeRefContext.Provider value={resolver()}>
          <A2uiSurfaceView mirror={mirror} surfaceId="v1_surface" />
        </NodeRefContext.Provider>,
      ));
    });
    expect(container.querySelector('[data-a2ui-surface-refused="v1_surface"]')).not.toBeNull();
    expect(container).not.toHaveTextContent("Harbor walk");
  });

  describe("a session whose surface changes catalog never feeds the wrong processor", () => {
    const refusals = (mirror: ReturnType<typeof createA2uiMirror>) =>
      mirror.store.getState().errors.filter((error) => error.code === "CATALOG_REFUSED");

    it("mounted before its entry arrives (v1 assumed), it draws the graph surface once it does", async () => {
      const fake = createMemoryA2uiTransport();
      const mirror = createA2uiMirror(fake.transport, { report: vi.fn(), onPaint: vi.fn() });
      mirror.start();
      let container: HTMLElement = document.body;
      await act(async () => {
        ({ container } = render(
          <NodeRefContext.Provider value={resolver()}>
            <A2uiSurfaceView mirror={mirror} surfaceId="late_ref" />
          </NodeRefContext.Provider>,
        ));
      });
      await act(async () => {
        fake.agent.upsert("late_ref", {
          components: [nodeRef(HARBOR, "root")],
          catalogId: A2UI_GRAPH_CATALOG_ID,
        });
      });
      expect(await screen.findByText("Harbor walk")).toBeInTheDocument();
      expect(refusals(mirror)).toEqual([]);
      expect(container.querySelector("[data-a2ui-surface-refused]")).toBeNull();
    });

    it("a v1 surface redefined under keeper:graph/v1 draws its references, refusing nothing", async () => {
      const fake = createMemoryA2uiTransport();
      fake.agent.upsert("moving_ref", {
        components: [{ id: "root", component: "Text", text: "plain" }],
      });
      const mirror = createA2uiMirror(fake.transport, { report: vi.fn(), onPaint: vi.fn() });
      mirror.start();
      await act(async () => {
        render(
          <NodeRefContext.Provider value={resolver()}>
            <A2uiSurfaceView mirror={mirror} surfaceId="moving_ref" />
          </NodeRefContext.Provider>,
        );
      });
      expect(await screen.findByText("plain")).toBeInTheDocument();
      await act(async () => {
        fake.agent.upsert("moving_ref", {
          components: [nodeRef(HARBOR, "root")],
          catalogId: A2UI_GRAPH_CATALOG_ID,
        });
      });
      expect(await screen.findByText("Harbor walk")).toBeInTheDocument();
      expect(refusals(mirror)).toEqual([]);
    });
  });

  it("takes every accepted node link of syncular/link.vectors.json in keeper's written form", () => {
    // The vectors are the one grammar's (keeper-link-api, keeper-link.ts); a NodeRef names a node
    // in the form `node_link` writes: lowercase `keeper://d/`, which the pattern holds to.
    const nodes = LINK_VECTORS.accept.filter(
      (vector) => (vector.target as { kind?: string }).kind === "node",
    );
    const written = nodes.filter((vector) => vector.link.startsWith("keeper://d/"));
    expect(written.length).toBeGreaterThan(5);
    for (const vector of written) {
      expect(NODE_LINK_PATTERN.test(vector.link), vector.why).toBe(true);
    }
    // Only another spelling of the scheme is left out.
    for (const vector of nodes.filter((v) => !written.includes(v))) {
      expect(vector.link.toLowerCase().startsWith("keeper://d/"), vector.why).toBe(true);
    }
  });
});
