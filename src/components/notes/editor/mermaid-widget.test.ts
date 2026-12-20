import { waitFor } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";
import { type MermaidModule, MermaidWidget, renderMermaidInto } from "./mermaid-widget";

// The widget loads the real library through its default loader; the library is
// not what is under test here, the theme it is asked for is.
const mermaidInit = vi.hoisted(() => vi.fn());
const mermaidRender = vi.hoisted(() =>
  vi.fn(async (_id: string, _source: string) => ({ svg: "<svg><title>diagram</title></svg>" })),
);
vi.mock("mermaid", () => ({ default: { initialize: mermaidInit, render: mermaidRender } }));

const BROKEN = "graph TD\n  A --< B";

/** A mermaid stand-in whose `render` fails the way a parse error does. */
function failing(message: string): MermaidModule {
  return {
    initialize: () => {},
    render: () => Promise.reject(new Error(message)),
  };
}

describe("renderMermaidInto", () => {
  it("renders the fence's own source plus the reason when the diagram will not parse", async () => {
    const host = document.createElement("div");

    await renderMermaidInto(host, BROKEN, { load: async () => failing("Parse error on line 2") });

    expect(host.querySelector(".cm-mermaid-error-source")?.textContent).toBe(BROKEN);
    expect(host.querySelector('[role="alert"]')?.textContent).toBe("Parse error on line 2");
  });

  it("degrades to source when mermaid itself cannot be loaded", async () => {
    const host = document.createElement("div");

    await renderMermaidInto(host, BROKEN, {
      load: () => Promise.reject(new Error("chunk load failed")),
    });

    expect(host.querySelector(".cm-mermaid-error-source")?.textContent).toBe(BROKEN);
    expect(host.textContent).toContain("chunk load failed");
  });

  it("abandons a render that never resolves rather than leaving an empty node", async () => {
    const host = document.createElement("div");

    await renderMermaidInto(host, BROKEN, {
      timeoutMs: 5,
      load: async () => ({ initialize: () => {}, render: () => new Promise<never>(() => {}) }),
    });

    expect(host.querySelector(".cm-mermaid-error-source")?.textContent).toBe(BROKEN);
    expect(host.childElementCount).toBeGreaterThan(0);
  });

  it("adopts the rendered diagram when mermaid succeeds", async () => {
    const host = document.createElement("div");

    await renderMermaidInto(host, "graph TD\n  A --> B", {
      load: async () => ({
        initialize: () => {},
        render: async () => ({ svg: "<svg><title>ok</title></svg>" }),
      }),
    });

    expect(host.querySelector("svg title")?.textContent).toBe("ok");
    expect(host.querySelector(".cm-mermaid-error")).toBeNull();
  });
});

describe("MermaidWidget", () => {
  afterEach(() => {
    document.documentElement.classList.remove("dark");
    mermaidInit.mockClear();
    mermaidRender.mockClear();
  });

  const themes = () => mermaidInit.mock.calls.map(([config]) => config.theme);

  it("redraws a mounted diagram when the system appearance flips, and stops once destroyed", async () => {
    const widget = new MermaidWidget("graph TD\n  A --> B");
    const host = widget.toDOM();
    await waitFor(() => expect(themes()).toEqual(["neutral"]));

    document.documentElement.classList.add("dark");
    await waitFor(() => expect(themes()).toEqual(["neutral", "dark"]));
    expect(host.querySelector("svg title")?.textContent).toBe("diagram");

    // A second, live diagram sees the same flip: once it has redrawn, the flip
    // has been delivered, and the destroyed one (watched first, so it would
    // have been asked first) must not have redrawn with it.
    widget.destroy(host);
    const sentinel = "graph LR\n  C --> D";
    new MermaidWidget(sentinel).toDOM();
    const drawn = (source: string) =>
      mermaidRender.mock.calls.filter(([, drew]) => drew === source).length;
    await waitFor(() => expect(drawn(sentinel)).toBe(1));
    document.documentElement.classList.remove("dark");
    await waitFor(() => expect(drawn(sentinel)).toBe(2));
    expect(drawn("graph TD\n  A --> B")).toBe(2);
  });
});
