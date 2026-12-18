import { gzipSync } from "node:zlib";
import { describe, expect, it } from "vitest";
import {
  analyseA2uiChunks,
  blindEntries,
  type ChunkFacts,
  DEFAULT_OPTIONS,
  WRAPPER_ENTRY,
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

  it("fails on a static renderer import in the lazy wrapper's own entry", () => {
    const wrapper = entry(WRAPPER_ENTRY, {
      facadeModuleId: "/repo/src/components/a2ui/lazy-surface.tsx",
      dynamicImports: ["assets/surface-view-x.js"],
    });
    const graph = new Map<string, readonly string[]>([
      ["/repo/src/components/a2ui/lazy-surface.tsx", [`${NM}/@a2ui/react/index.js`]],
    ]);
    const entries = [...DEFAULT_OPTIONS.entries, WRAPPER_ENTRY];
    const report = analyseA2uiChunks([...clean(), wrapper], { ...DEFAULT_OPTIONS, entries }, graph);
    expect(report.ok).toBe(false);
    expect(report.violations).toEqual([
      `${WRAPPER_ENTRY} › assets/${WRAPPER_ENTRY}-x.js › ${NM}/@a2ui/react/index.js`,
    ]);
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
});
