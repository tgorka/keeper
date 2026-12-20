import { gzipSync } from "node:zlib";
import { describe, expect, it } from "vitest";
import {
  analyseA2uiChunks,
  blindEntries,
  type ChunkFacts,
  DEFAULT_OPTIONS,
  GRAPH_CATALOG_MODULE,
  wrapperReached,
} from "./check-a2ui-chunks";

const NM = "/repo/node_modules";
const VIEW = "/repo/src/components/a2ui/surface-view.tsx";

function chunk(fileName: string, facts: Partial<ChunkFacts> = {}): ChunkFacts {
  return {
    fileName,
    name: fileName.replace(/^assets\//, "").replace(/-.*$/, ""),
    isEntry: false,
    isDynamicEntry: false,
    facadeModuleId: null,
    imports: [],
    dynamicImports: [],
    moduleIds: [],
    code: `export const ${fileName.replace(/\W/g, "_")} = 1;`,
    ...facts,
  };
}

const entry = (name: string, facts: Partial<ChunkFacts> = {}) =>
  chunk(`assets/${name}-x.js`, {
    name,
    isEntry: true,
    facadeModuleId: `/repo/${name}.html`,
    moduleIds: [`/repo/src/${name}.tsx`],
    ...facts,
  });

const lazyView = (facts: Partial<ChunkFacts> = {}) =>
  chunk("assets/surface-view-x.js", {
    isDynamicEntry: true,
    facadeModuleId: VIEW,
    moduleIds: [VIEW, `${NM}/@a2ui/react/index.js`, `${NM}/lit/index.js`],
    code: "export default function View() { return 'a2ui'.repeat(100); }",
    ...facts,
  });

/** A clean build: three entries, the renderer behind a dynamic import, a shared vendor chunk. */
function clean(): ChunkFacts[] {
  return [
    entry("main", {
      imports: ["assets/vendor-x.js"],
      dynamicImports: ["assets/surface-view-x.js"],
    }),
    entry("capture", { imports: ["assets/vendor-x.js"] }),
    entry("voice"),
    chunk("assets/vendor-x.js", { moduleIds: [`${NM}/react/index.js`] }),
    lazyView({ imports: ["assets/vendor-x.js", "assets/a2ui-core-x.js"] }),
    chunk("assets/a2ui-core-x.js", { moduleIds: [`${NM}/@a2ui/web_core/src/index.js`] }),
  ];
}

describe("check:a2ui-chunks' analysis", () => {
  it("passes a clean build and names every entry free of the renderer", () => {
    const report = analyseA2uiChunks(clean());
    expect(report.ok).toBe(true);
    expect(report.violations).toEqual([]);
    expect(report.perEntry).toEqual({ main: 0, capture: 0, voice: 0 });
    expect(report.lazyChunks).toEqual(["assets/a2ui-core-x.js", "assets/surface-view-x.js"]);
    expect(report.lazyA2uiModules).toBe(3);
    expect(report.summary).toMatch(
      /^check:a2ui-chunks — main, capture, voice: 0 A2UI modules; A2UI lazy chunk \d+\.\d KB gzip \/ 120 KB \(OK\)$/,
    );
  });

  it("fails on an A2UI module reached statically through a shared chunk, naming entry, chunk, module", () => {
    const chunks = clean().map((item) =>
      item.fileName === "assets/vendor-x.js"
        ? { ...item, moduleIds: [...item.moduleIds, `${NM}/@lit/reactive-element/index.js`] }
        : item,
    );
    const report = analyseA2uiChunks(chunks);
    expect(report.ok).toBe(false);
    expect(report.violations).toEqual([
      `main › assets/vendor-x.js › ${NM}/@lit/reactive-element/index.js`,
      `capture › assets/vendor-x.js › ${NM}/@lit/reactive-element/index.js`,
    ]);
    expect(report.perEntry).toEqual({ main: 1, capture: 1, voice: 0 });
  });

  it("fails on zod reached statically from main (review (Neon) minor 3)", () => {
    const chunks = clean().map((item) =>
      item.name === "main"
        ? { ...item, moduleIds: [...item.moduleIds, `${NM}/zod/v4/classic/schemas.js`] }
        : item,
    );
    const report = analyseA2uiChunks(chunks);
    expect(report.ok).toBe(false);
    expect(report.violations).toEqual([
      `main › assets/main-x.js › ${NM}/zod/v4/classic/schemas.js`,
    ]);
  });

  it("fails on an A2UI module in an entry's static module graph that tree-shaking dropped", () => {
    const graph = new Map<string, readonly string[]>([
      ["/repo/main.html", ["/repo/src/main.tsx"]],
      ["/repo/src/main.tsx", [`${NM}/@a2ui/react/index.js`, `${NM}/react/index.js`]],
      [`${NM}/@a2ui/react/index.js`, [`${NM}/lit-html/lit-html.js`]],
    ]);
    const report = analyseA2uiChunks(clean(), DEFAULT_OPTIONS, graph);
    expect(report.ok).toBe(false);
    expect(report.violations).toEqual([
      `main › assets/main-x.js › ${NM}/@a2ui/react/index.js`,
      `main › assets/main-x.js › ${NM}/lit-html/lit-html.js`,
    ]);
  });

  it("passes when main's static module graph reaches the lazy wrapper and no renderer module", () => {
    const graph = new Map<string, readonly string[]>([
      ["/repo/main.html", ["/repo/src/main.tsx"]],
      ["/repo/src/main.tsx", ["/repo/src/components/a2ui/lazy-surface.tsx"]],
      ["/repo/src/components/a2ui/lazy-surface.tsx", ["/repo/src/lib/panel-kinds.tsx"]],
    ]);
    expect(analyseA2uiChunks(clean(), DEFAULT_OPTIONS, graph).ok).toBe(true);
  });

  it("fails on a static renderer import in the lazy wrapper, reached from main", () => {
    const graph = new Map<string, readonly string[]>([
      ["/repo/main.html", ["/repo/src/main.tsx"]],
      ["/repo/src/main.tsx", ["/repo/src/components/a2ui/a2ui-panel.tsx"]],
      ["/repo/src/components/a2ui/a2ui-panel.tsx", ["/repo/src/components/a2ui/lazy-surface.tsx"]],
      ["/repo/src/components/a2ui/lazy-surface.tsx", [`${NM}/@a2ui/react/index.js`]],
    ]);
    const report = analyseA2uiChunks(clean(), DEFAULT_OPTIONS, graph);
    expect(report.ok).toBe(false);
    expect(report.violations).toEqual([`main › assets/main-x.js › ${NM}/@a2ui/react/index.js`]);
  });

  it("knows whether main's static module graph reaches the lazy wrapper", () => {
    const reaching = new Map<string, readonly string[]>([
      ["/repo/main.html", ["/repo/src/main.tsx"]],
      ["/repo/src/main.tsx", ["/repo/src/lib/contributions/panels.tsx"]],
      ["/repo/src/lib/contributions/panels.tsx", ["/repo/src/components/a2ui/a2ui-panel.tsx"]],
      ["/repo/src/components/a2ui/a2ui-panel.tsx", ["/repo/src/components/a2ui/lazy-surface.tsx"]],
    ]);
    expect(wrapperReached(clean(), reaching)).toBe(true);

    // Only through a dynamic import (not in the static graph), or not at all: not reached.
    const notReaching = new Map<string, readonly string[]>([
      ["/repo/main.html", ["/repo/src/main.tsx"]],
      ["/repo/src/main.tsx", ["/repo/src/lib/panel-kinds.tsx"]],
      ["/repo/src/components/a2ui/lazy-surface.tsx", []],
    ]);
    expect(wrapperReached(clean(), notReaching)).toBe(false);
    expect(wrapperReached(clean(), new Map())).toBe(false);
    // Another entry reaching it does not count for main.
    const captureOnly = new Map<string, readonly string[]>([
      ["/repo/main.html", []],
      ["/repo/capture.html", ["/repo/src/components/a2ui/lazy-surface.tsx"]],
    ]);
    expect(wrapperReached(clean(), captureOnly)).toBe(false);
    expect(
      wrapperReached(clean(), captureOnly, { entry: "capture", wrapper: /lazy-surface/ }),
    ).toBe(true);
  });

  it("names the entries whose facade the module graph does not hold (a blind run)", () => {
    const graph = new Map<string, readonly string[]>([
      ["/repo/main.html", ["/repo/src/main.tsx"]],
      ["/repo/capture.html", []],
    ]);
    expect(blindEntries(clean(), DEFAULT_OPTIONS.entries, graph)).toEqual(["voice"]);
    expect(blindEntries(clean(), DEFAULT_OPTIONS.entries, new Map())).toEqual([
      "main",
      "capture",
      "voice",
    ]);
  });

  it("does not count a lit-lookalike package", () => {
    const chunks = clean().map((item) =>
      item.name === "voice" ? { ...item, moduleIds: [`${NM}/literal-thing/index.js`] } : item,
    );
    expect(analyseA2uiChunks(chunks).ok).toBe(true);
  });

  it("fails a vacuous lazy set: no renderer chunk, or one without an A2UI module", () => {
    const withoutView = clean().filter((item) => item.facadeModuleId !== VIEW);
    const missingView = analyseA2uiChunks(withoutView);
    expect(missingView.ok).toBe(false);
    expect(missingView.summary).toContain("vacuous");

    const emptyView = clean().map((item) =>
      item.facadeModuleId === VIEW ? { ...item, moduleIds: [VIEW], imports: [] } : item,
    );
    expect(analyseA2uiChunks(emptyView).ok).toBe(false);
  });

  it("fails when a named entry is missing from the build", () => {
    const report = analyseA2uiChunks(clean().filter((item) => item.name !== "voice"));
    expect(report.ok).toBe(false);
    expect(report.missing).toEqual(["voice"]);
    expect(report.summary).toContain("missing: voice");
  });

  it("sums the gzip size of the lazy set, minus what an entry loads, and reports OVER without failing", () => {
    const chunks = clean();
    const lazy = chunks.filter((item) =>
      ["assets/surface-view-x.js", "assets/a2ui-core-x.js"].includes(item.fileName),
    );
    const expected = lazy.reduce((sum, item) => sum + gzipSync(item.code).length, 0);
    const report = analyseA2uiChunks(chunks);
    expect(report.lazyGzipBytes).toBe(expected);

    const over = analyseA2uiChunks(chunks, { ...DEFAULT_OPTIONS, budgetKb: 0.01 });
    expect(over.overBudget).toBe(true);
    expect(over.ok).toBe(true);
    expect(over.summary).toContain("(OVER)");
  });

  it("warns MARGIN with the size above the 110 KB margin, still passing (E03-REQ-39)", () => {
    expect(DEFAULT_OPTIONS.marginKb).toBe(110);
    const chunks = clean();
    const within = analyseA2uiChunks(chunks);
    expect(within.overMargin).toBe(false);
    expect(within.marginWarning).toBeNull();

    const lowered = analyseA2uiChunks(chunks, { ...DEFAULT_OPTIONS, marginKb: 0.01 });
    expect(lowered.ok).toBe(true);
    expect(lowered.overMargin).toBe(true);
    expect(lowered.overBudget).toBe(false);
    expect(lowered.summary).toContain("(OK)");
    const size = (lowered.lazyGzipBytes / 1024).toFixed(1);
    expect(lowered.marginWarning).toBe(
      `MARGIN: the A2UI lazy chunk is ${size} KB gzip, above the 0.01 KB margin of the 120 KB budget`,
    );

    // A vacuous lazy set fails on its own terms; no margin is measured.
    const vacuous = analyseA2uiChunks(
      chunks.filter((item) => item.facadeModuleId !== VIEW),
      { ...DEFAULT_OPTIONS, marginKb: 0 },
    );
    expect(vacuous.marginWarning).toBeNull();
  });

  describe("the graph catalog (E03-REQ-14)", () => {
    for (const module of ["graph-catalog.tsx", "graph-catalog-api.ts"]) {
      it(`fails on ${module} in an initial chunk, naming entry, chunk and module`, () => {
        const id = `/repo/src/components/a2ui/${module}`;
        const chunks = clean().map((item) =>
          item.fileName === "assets/vendor-x.js"
            ? { ...item, moduleIds: [...item.moduleIds, id] }
            : item,
        );
        const report = analyseA2uiChunks(chunks);
        expect(report.ok).toBe(false);
        expect(report.violations).toEqual([
          `main › assets/vendor-x.js › ${id}`,
          `capture › assets/vendor-x.js › ${id}`,
        ]);
      });
    }

    it("passes the graph catalog in the lazy chunk, and reports as before", () => {
      const chunks = clean().map((item) =>
        item.fileName === "assets/surface-view-x.js"
          ? {
              ...item,
              moduleIds: [
                ...item.moduleIds,
                "/repo/src/components/a2ui/graph-catalog.tsx",
                "/repo/src/components/a2ui/graph-catalog-api.ts",
              ],
            }
          : item,
      );
      const report = analyseA2uiChunks(chunks);
      expect(report.ok).toBe(true);
      expect(report.lazyA2uiModules).toBe(3);
      expect(report.summary).toMatch(/A2UI lazy chunk \d+\.\d KB gzip \/ 120 KB \(OK\)$/);
    });

    it("names the catalog's modules and nothing else of src/components/a2ui", () => {
      expect(GRAPH_CATALOG_MODULE.test("/repo/src/components/a2ui/graph-catalog.tsx")).toBe(true);
      expect(GRAPH_CATALOG_MODULE.test("/repo/src/components/a2ui/graph-catalog-api.ts")).toBe(
        true,
      );
      expect(GRAPH_CATALOG_MODULE.test("/repo/src/components/a2ui/node-ref-context.ts")).toBe(
        false,
      );
      expect(GRAPH_CATALOG_MODULE.test("/repo/src/components/a2ui/lazy-surface.tsx")).toBe(false);
    });
  });
});
