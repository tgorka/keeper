import { fireEvent, render, screen, within } from "@testing-library/react";
import { describe, expect, it, vi } from "vitest";
import type { GraphNeighbourhoodVm } from "@/lib/ipc/gen/GraphNeighbourhoodVm";
import { contrast, INDICATOR_FLOOR, THEMES } from "@/test/colour";
import { place, StructureView } from "./structure-view";

function ref(id: string, kind = "Concept") {
  return { id, kind, title: `Node ${id}`, lifecycle: "active", pending: false };
}

function vm(overrides: Partial<GraphNeighbourhoodVm> = {}): GraphNeighbourhoodVm {
  return {
    domain: "tgdrive",
    focus: "A",
    depth: 2,
    nodes: [
      { node: ref("A", "Resource"), depth: 0 },
      { node: ref("B"), depth: 1 },
      { node: ref("C", "ex:Person"), depth: 1 },
      { node: { ...ref("D"), pending: true }, depth: 2 },
    ],
    edges: [
      { id: "e1", from: "A", to: "B", relation: "ex:cites", pending: false },
      { id: "e2", from: "C", to: "A", relation: "ex:wrote", pending: false },
      { id: "e3", from: "B", to: "D", relation: "ex:related", pending: true },
    ],
    truncated: false,
    sentence: null,
    kinds: ["Resource", "Concept", "ex:Person"],
    ...overrides,
  };
}

describe("the structure view", () => {
  it("focuses a node when it is clicked or chosen with the keyboard", () => {
    const onFocus = vi.fn();
    render(<StructureView vm={vm()} onFocus={onFocus} />);
    fireEvent.click(screen.getByRole("button", { name: "Node B (Concept)" }));
    expect(onFocus).toHaveBeenLastCalledWith("B");
    fireEvent.keyDown(screen.getByRole("button", { name: "Node C (ex:Person)" }), { key: "Enter" });
    expect(onFocus).toHaveBeenLastCalledWith("C");
  });

  it("draws the focus in the middle and an outer node beside the neighbour that reaches it", () => {
    const placed = place(vm());
    const centre = placed.get("A");
    const b = placed.get("B");
    const d = placed.get("D");
    expect(centre).toMatchObject({ x: 300, y: 300 });
    const angle = (p?: { x: number; y: number }) =>
      Math.atan2((p?.y ?? 0) - 300, (p?.x ?? 0) - 300);
    expect(Math.abs(angle(d) - angle(b))).toBeLessThan(0.01);
    const radius = (p?: { x: number; y: number }) =>
      Math.hypot((p?.x ?? 0) - 300, (p?.y ?? 0) - 300);
    expect(radius(d)).toBeGreaterThan(radius(b));
  });

  it("lists the nodes instead of drawing a cut picture when more are near than shown", () => {
    const onFocus = vi.fn();
    render(
      <StructureView
        vm={vm({ truncated: true, sentence: "More nodes are near than the 3 shown." })}
        onFocus={onFocus}
      />,
    );
    expect(screen.queryByRole("img")).toBeNull();
    const list = screen.getByRole("list", { name: "Nodes near" });
    fireEvent.click(within(list).getByRole("button", { name: "Node D" }));
    expect(onFocus).toHaveBeenCalledWith("D");
    expect(screen.getByText("More nodes are near than the 3 shown.")).toBeInTheDocument();
    expect(within(list).getByText("waiting to sync")).toBeInTheDocument();
  });

  it("asks for another depth through its own control", () => {
    const onDepth = vi.fn();
    render(<StructureView vm={vm()} onFocus={vi.fn()} onDepth={onDepth} />);
    fireEvent.click(screen.getByRole("button", { name: "1 hop" }));
    expect(onDepth).toHaveBeenCalledWith(1);
  });

  // A token's contrast against the ground the picture sits on, in one theme.
  function strokeOn(element: Element | null, theme: string): number {
    const token = /(?:^|\s)stroke-([\w-]+)/.exec(element?.getAttribute("class") ?? "")?.[1];
    const ink = token === undefined ? undefined : THEMES[theme][token];
    if (ink === undefined) throw new Error(`no stroke token on ${element?.outerHTML}`);
    return contrast(ink, THEMES[theme].background);
  }

  it("draws edges and a waiting node's dashes where they can be seen, in both themes", () => {
    const { container } = render(<StructureView vm={vm()} onFocus={vi.fn()} />);
    const edges = container.querySelector("line")?.parentElement?.parentElement ?? null;
    const waiting = screen
      .getByRole("button", { name: "Node D (Concept)" })
      .querySelector("circle");
    const settled = screen
      .getByRole("button", { name: "Node B (Concept)" })
      .querySelector("circle");
    for (const theme of Object.keys(THEMES)) {
      expect(strokeOn(edges, theme)).toBeGreaterThanOrEqual(INDICATOR_FLOOR);
      expect(strokeOn(waiting, theme)).toBeGreaterThanOrEqual(INDICATOR_FLOOR);
    }
    // A settled node keeps its halo in the ground: only waiting says so.
    expect(waiting?.getAttribute("class")).not.toBe(settled?.getAttribute("class"));
  });
});
