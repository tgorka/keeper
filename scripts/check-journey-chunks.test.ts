import { randomBytes } from "node:crypto";
import { readFileSync } from "node:fs";
import { join } from "node:path";
import { describe, expect, it } from "vitest";
import {
  analyseJourneyChunks,
  assetImportLeaks,
  BUDGETS,
  builtLeaks,
  DEFAULT_OPTIONS,
  resolveReference,
  sceneBudgets,
} from "./check-journey-chunks";
import { ASSET_DIR, MANIFEST, type Manifest } from "./lib/journey-art";
import type { AssetFacts, ChunkFacts, ModuleGraph } from "./lib/vite-chunks";

const NM = "/repo/node_modules";
const ART = "/repo/src/assets/graph-journey/bend.1672.avif";
const VIEW = "/repo/src/components/graph-journey/river-view.tsx";
const PANEL = "/repo/src/components/graph-journey/cypher/cypher-panel.tsx";
const FEEDS = "/repo/src/lib/places/feeds.tsx";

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

/** Five entries (the detached journey window's and the messages window's among them) and a shared vendor chunk. */
function clean(): ChunkFacts[] {
  return [
    entry("main", { imports: ["assets/vendor-x.js"] }),
    entry("capture", { imports: ["assets/vendor-x.js"] }),
    entry("voice"),
    entry("journey", { imports: ["assets/vendor-x.js"] }),
    entry("messages", { imports: ["assets/vendor-x.js"] }),
    chunk("assets/vendor-x.js", { moduleIds: [`${NM}/react/index.js`] }),
  ];
}

/**
 * The same build once S2 lands: the journey view behind a dynamic import of `main`, and what
 * keeper's features say on it behind another, asked for together.
 */
function withJourney(code = "export default function Journey() { return 'river'; }"): ChunkFacts[] {
  return clean()
    .map((item) =>
      item.name === "main"
        ? { ...item, dynamicImports: ["assets/journey-view-x.js", "assets/feeds-x.js"] }
        : item,
    )
    .concat(
      chunk("assets/feeds-x.js", {
        isDynamicEntry: true,
        facadeModuleId: FEEDS,
        imports: ["assets/vendor-x.js"],
        moduleIds: [FEEDS],
      }),
      chunk("assets/journey-view-x.js", {
        isDynamicEntry: true,
        facadeModuleId: VIEW,
        imports: ["assets/vendor-x.js"],
        moduleIds: [VIEW, ART],
        code,
      }),
    );
}

const graphOf = (chunks: readonly ChunkFacts[]): ModuleGraph =>
  new Map(chunks.flatMap((item) => (item.facadeModuleId ? [[item.facadeModuleId, []]] : [])));

describe("check:journey-chunks' analysis (INV-15, E02-REQ-07)", () => {
  it("passes a build with no journey code yet and reports that no journey chunk exists", () => {
    const chunks = clean();
    const report = analyseJourneyChunks(chunks, graphOf(chunks));
    expect(report.ok).toBe(true);
    expect(report.perEntry).toEqual({
      main: 0,
      capture: 0,
      voice: 0,
      journey: 0,
      messages: 0,
    });
    expect(report.lazyLine).toBe(
      "journey lazy JS: no journey chunk yet (src/components/graph-journey/ does not exist)",
    );
  });

  it("fails on an asset statically imported by main, naming entry › chunk › module", () => {
    const chunks = clean().map((item) =>
      item.name === "main" ? { ...item, moduleIds: [...item.moduleIds, ART] } : item,
    );
    const report = analyseJourneyChunks(chunks, graphOf(chunks));
    expect(report.ok).toBe(false);
    expect(report.violations).toEqual([`main › assets/main-x.js › ${ART}`]);
  });

  it("fails on a journey module reached through a shared chunk", () => {
    const chunks = clean().map((item) =>
      item.fileName === "assets/vendor-x.js"
        ? { ...item, moduleIds: [...item.moduleIds, VIEW] }
        : item,
    );
    const report = analyseJourneyChunks(chunks, graphOf(chunks));
    expect(report.violations).toEqual([
      `main › assets/vendor-x.js › ${VIEW}`,
      `capture › assets/vendor-x.js › ${VIEW}`,
      `journey › assets/vendor-x.js › ${VIEW}`,
      `messages › assets/vendor-x.js › ${VIEW}`,
    ]);
    expect(report.perEntry).toEqual({
      main: 1,
      capture: 1,
      voice: 0,
      journey: 1,
      messages: 1,
    });
  });

  it("fails on a journey module main's module graph asks for, even when tree-shaking dropped it", () => {
    const chunks = clean();
    const graph = new Map([
      ["/repo/main.html", ["/repo/src/main.tsx"]],
      ["/repo/src/main.tsx", [VIEW]],
      ["/repo/capture.html", []],
      ["/repo/voice.html", []],
      ["/repo/journey.html", []],
      ["/repo/messages.html", []],
    ]);
    const report = analyseJourneyChunks(chunks, graph);
    expect(report.violations).toEqual([`main › assets/main-x.js › ${VIEW}`]);
  });

  it.each([
    ["journey", "the detached journey window's: the river must stay behind its dynamic import"],
    ["messages", "the messages window's: it shows one chat and no river"],
  ])("checks the entry %s, %s", (name) => {
    expect(DEFAULT_OPTIONS.entries).toContain(name);
    const chunks = clean().map((item) =>
      item.name === name ? { ...item, moduleIds: [...item.moduleIds, VIEW] } : item,
    );
    const report = analyseJourneyChunks(chunks, graphOf(chunks));
    expect(report.ok).toBe(false);
    expect(report.violations).toEqual([`${name} › assets/${name}-x.js › ${VIEW}`]);
  });

  it("names a missing entry and fails", () => {
    const chunks = clean().filter((item) => item.name !== "voice");
    const report = analyseJourneyChunks(chunks, graphOf(chunks));
    expect(report.ok).toBe(false);
    expect(report.missing).toEqual(["voice"]);
  });

  it("passes the art behind a dynamic import and reports the lazy chunk's gzip size (E02-REQ-08)", () => {
    const chunks = withJourney();
    const report = analyseJourneyChunks(chunks, graphOf(chunks), {
      ...DEFAULT_OPTIONS,
      journeyFolder: true,
    });
    expect(report.ok).toBe(true);
    expect(report.lazyChunks).toEqual(["assets/feeds-x.js", "assets/journey-view-x.js"]);
    expect(report.lazyLine).toMatch(
      /^journey lazy JS: \d+\.\d KB gzip \/ 120\.0 KB Passable, 90\.0 KB Good \(Good\)$/,
    );
  });

  it("fails when the lazy JS is over the 120 KB Passable line", () => {
    const code = `export const blob = "${randomBytes(130 * 1024).toString("base64")}";`;
    const chunks = withJourney(code);
    const report = analyseJourneyChunks(chunks, graphOf(chunks), {
      ...DEFAULT_OPTIONS,
      journeyFolder: true,
    });
    expect(report.lazyGzipBytes).toBeGreaterThan(BUDGETS.lazyJs.passable);
    expect(report.ok).toBe(false);
    expect(report.lazyLine).toMatch(/\(OVER\)$/);
  });

  /** The river with a panel a press loads, which shares a chunk with it. */
  const withPanel = (panel: string) => [
    ...withJourney().map((item) =>
      item.facadeModuleId === VIEW
        ? {
            ...item,
            imports: [...item.imports, "assets/shared-x.js"],
            dynamicImports: ["assets/cypher-panel-x.js"],
          }
        : item,
    ),
    chunk("assets/shared-x.js", { moduleIds: ["/repo/src/components/graph-journey/atlas.ts"] }),
    chunk("assets/cypher-panel-x.js", {
      name: "cypher-panel",
      isDynamicEntry: true,
      facadeModuleId: PANEL,
      imports: ["assets/shared-x.js", "assets/vendor-x.js"],
      moduleIds: [PANEL],
      code: panel,
    }),
  ];
  const noise = (kib: number) =>
    `export const blob = "${randomBytes(kib * 1024).toString("base64")}";`;

  it("counts what a press loads apart from the river, without what the river brought", () => {
    const chunks = withPanel(noise(20));
    const report = analyseJourneyChunks(chunks, graphOf(chunks), {
      ...DEFAULT_OPTIONS,
      journeyFolder: true,
    });
    expect(report.ok).toBe(true);
    expect(report.lazyChunks).toEqual([
      "assets/feeds-x.js",
      "assets/journey-view-x.js",
      "assets/shared-x.js",
    ]);
    expect(report.pressed.map(({ name }) => name)).toEqual(["cypher-panel"]);
    expect(report.pressed[0]?.line).toMatch(
      /^loaded by a press, cypher-panel: 2\d\.\d KB gzip \/ 30\.0 KB \(OK\)$/,
    );
  });

  it("names a panel whose chunk lost its facade", () => {
    const chunks = withPanel(noise(40)).map((item) =>
      item.name === "cypher-panel" ? { ...item, facadeModuleId: null } : item,
    );
    const report = analyseJourneyChunks(chunks, graphOf(chunks), {
      ...DEFAULT_OPTIONS,
      journeyFolder: true,
    });
    expect(report.pressed.map(({ name }) => name)).toEqual(["cypher-panel"]);
    expect(report.ok).toBe(false);
  });

  it("counts a panel with the river when the river imports it, whatever its name", () => {
    const chunks = withPanel(noise(130)).map((item) =>
      item.facadeModuleId === VIEW
        ? { ...item, imports: [...item.imports, "assets/cypher-panel-x.js"], dynamicImports: [] }
        : item,
    );
    const report = analyseJourneyChunks(chunks, graphOf(chunks), {
      ...DEFAULT_OPTIONS,
      journeyFolder: true,
    });
    expect(report.lazyChunks).toContain("assets/cypher-panel-x.js");
    expect(report.pressed).toEqual([]);
    expect(report.lazyLine).toMatch(/\(OVER\)$/);
    expect(report.ok).toBe(false);
  });

  it("fails when what one press loads is over 30 KB", () => {
    const chunks = withPanel(noise(40));
    const report = analyseJourneyChunks(chunks, graphOf(chunks), {
      ...DEFAULT_OPTIONS,
      journeyFolder: true,
    });
    expect(report.ok).toBe(false);
    expect(report.lazyLine).toMatch(/\(Good\)$/);
    expect(report.pressed[0]?.line).toMatch(/\(OVER\)$/);
  });

  const analyse = (chunks: readonly ChunkFacts[]) =>
    analyseJourneyChunks(chunks, graphOf(chunks), { ...DEFAULT_OPTIONS, journeyFolder: true });
  /** `chunks` with `facts` of the one of that facade changed. */
  const change = (chunks: ChunkFacts[], facade: string, facts: Partial<ChunkFacts>) =>
    chunks.map((item) => (item.facadeModuleId === facade ? { ...item, ...facts } : item));

  it("counts what River's features load when it is opened", () => {
    const light = analyse(withJourney());
    const heavy = analyse(change(withJourney(), FEEDS, { code: noise(130) }));
    expect(light.ok).toBe(true);
    expect(heavy.ok).toBe(false);
    expect(heavy.lazyLine).toMatch(/\(OVER\)$/);
  });

  it("counts a chunk that the river and the features share once", () => {
    const shared = chunk("assets/shared-x.js", { code: noise(70) });
    const both = { imports: ["assets/vendor-x.js", "assets/shared-x.js"] };
    const chunks = change(change([...withJourney(), shared], VIEW, both), FEEDS, both);
    const report = analyse(chunks);
    expect(report.ok).toBe(true);
    expect(report.lazyGzipBytes).toBeLessThan(BUDGETS.lazyJs.passable);
  });

  it("counts the river's chunk when another shares its code and it has no facade", () => {
    const report = analyse(change(withJourney(noise(130)), VIEW, { facadeModuleId: null }));
    expect(report.lazyChunks).toContain("assets/journey-view-x.js");
    expect(report.pressed).toEqual([]);
    expect(report.lazyLine).toMatch(/\(OVER\)$/);
  });

  it("fails when the features' chunk is not there to be counted", () => {
    const report = analyse(withJourney().filter((item) => item.facadeModuleId !== FEEDS));
    expect(report.ok).toBe(false);
    expect(report.lazyLine).toMatch(/NO JOURNEY FEEDS/);
  });

  /** The river, or what `from` names, loading `facade` by an `import()` of its own. */
  const loading = (facade: string | null, facts: Partial<ChunkFacts> = {}, from = VIEW) => [
    ...change(withPanel(noise(1)), from, {
      dynamicImports: [
        ...(from === VIEW ? ["assets/cypher-panel-x.js"] : []),
        "assets/elsewhere-x.js",
      ],
    }),
    chunk("assets/elsewhere-x.js", {
      name: "elsewhere",
      isDynamicEntry: true,
      facadeModuleId: facade,
      moduleIds: facade === null ? [] : [facade],
      code: noise(100),
      ...facts,
    }),
  ];

  it("fails on a library a press loads straight from the river, and names it", () => {
    const report = analyse(loading(`${NM}/big/index.js`));
    expect(report.ok).toBe(false);
    expect(report.lazyLine).toMatch(/\(Good\)$/);
    expect(report.elsewhere).toHaveLength(1);
    expect(report.elsewhere[0]).toMatchObject({ name: `${NM}/big/index.js`, allowed: false });
    expect(report.elsewhere[0]?.line).toMatch(/big\/index\.js: \d+\.\d KB gzip \(NOT ALLOWED/);
  });

  it("counts a feed that comes after the map apart from the river, against a line of its own", () => {
    const PEOPLE = "/repo/src/lib/places/people.tsx";
    const [light, heavy] = [20, 40].map((kib) =>
      analyse(loading(PEOPLE, { code: noise(kib) }, FEEDS)),
    );
    expect(light?.ok).toBe(true);
    expect(light?.lazyChunks).not.toContain("assets/elsewhere-x.js");
    expect(light?.elsewhere).toEqual([]);
    expect(light?.later[0]?.line).toMatch(
      /^loaded after the map, People: 2\d\.\d KB gzip \/ 30\.0 KB \(OK\)$/,
    );
    expect(heavy?.ok).toBe(false);
    expect(heavy?.later[0]?.line).toMatch(/\(OVER\)$/);
    // What such a feed asks for in its turn is looked at too.
    const chunks = loading(PEOPLE, { code: "1", dynamicImports: ["assets/more-x.js"] }, FEEDS);
    const report = analyse([
      ...chunks,
      chunk("assets/more-x.js", { isDynamicEntry: true, facadeModuleId: `${NM}/big/index.js` }),
    ]);
    expect(report.elsewhere.map(({ allowed }) => allowed)).toEqual([false]);
  });

  it("counts the settings a feature's stone opens as a press, not as another part of keeper", () => {
    const SETTINGS = "/repo/src/lib/places/recordings-settings.ts";
    const [light, heavy] = [20, 40].map((kib) =>
      analyse(loading(SETTINGS, { code: noise(kib) }, FEEDS)),
    );
    expect(light?.ok).toBe(true);
    expect(light?.elsewhere).toEqual([]);
    expect(light?.later).toEqual([]);
    expect(light?.pressed.map(({ name }) => name)).toContain("elsewhere");
    expect(heavy?.ok).toBe(false);
  });

  it("counts what the river loads by itself once it has drawn with the feeds that do, not as a press", () => {
    const SPIKE = "/repo/src/components/graph-journey/spike.tsx";
    const [light, heavy] = [20, 40].map((kib) => analyse(loading(SPIKE, { code: noise(kib) })));
    expect(light?.ok).toBe(true);
    expect(light?.pressed.map(({ name }) => name)).toEqual(["cypher-panel"]);
    expect(light?.later.map(({ name }) => name)).toEqual(["Spike"]);
    expect(light?.elsewhere).toEqual([]);
    expect(heavy?.ok).toBe(false);
    expect(heavy?.later[0]?.line).toMatch(/\(OVER\)$/);
  });

  it("fails on another part of keeper that a panel or a feature loads", () => {
    for (const from of [PANEL, FEEDS]) {
      const report = analyse(loading("/repo/src/components/notes/notes-pane.tsx", {}, from));
      expect(report.ok, from).toBe(false);
      expect(report.elsewhere.map(({ allowed }) => allowed)).toEqual([false]);
    }
  });

  it("names what the list allows with its size and its reason, each once", () => {
    const [first, ...rest] = loading(`${NM}/@codemirror/view/dist/index.js`, {}, PANEL).reverse();
    const second = {
      ...(first as ChunkFacts),
      fileName: "assets/state-x.js",
      facadeModuleId: null,
      moduleIds: [`${NM}/@codemirror/state/dist/index.js`],
    };
    const chunks = change([...rest, first as ChunkFacts, second], PANEL, {
      dynamicImports: ["assets/elsewhere-x.js", "assets/state-x.js"],
    });
    const report = analyse(chunks);
    expect(report.ok).toBe(true);
    expect(report.elsewhere).toHaveLength(1);
    expect(report.elsewhere[0]).toMatchObject({ name: "CodeMirror", allowed: true });
    expect(report.elsewhere[0]?.line).toMatch(/CodeMirror: \d+\.\d KB gzip \(.*editor/);
    expect(report.elsewhere[0]?.gzipBytes).toBeGreaterThan(150 * 1024);
  });

  it("does not follow what an allowed part of keeper loads later", () => {
    const viewers = loading("/repo/src/lib/viewers/index.ts", {
      dynamicImports: ["assets/pdf-x.js"],
    });
    const pdf = chunk("assets/pdf-x.js", {
      isDynamicEntry: true,
      facadeModuleId: `${NM}/pdfjs-dist/build/pdf.mjs`,
    });
    const report = analyse([...viewers, pdf]);
    expect(report.ok).toBe(true);
    expect(report.elsewhere.map(({ name }) => name)).toEqual(["keeper's file viewers"]);
  });

  it("counts Settings as a feed after the map and allows its Settings stone body on ELSEWHERE, while rejecting other Settings chunks", () => {
    const SETTINGS = "/repo/src/lib/places/settings.tsx";
    const BODY = "/repo/src/components/settings/settings-stone-body.tsx";
    const allowedChunks = [
      ...loading(
        SETTINGS,
        { code: noise(8), dynamicImports: ["assets/settings-body-x.js"] },
        FEEDS,
      ),
      chunk("assets/settings-body-x.js", {
        name: "settings-stone-body",
        isDynamicEntry: true,
        facadeModuleId: BODY,
        moduleIds: [BODY],
        code: noise(25),
      }),
    ];
    const allowed = analyse(allowedChunks);
    expect(allowed.ok).toBe(true);
    expect(allowed.later.map(({ name }) => name)).toEqual(["Settings"]);
    expect(allowed.elsewhere).toHaveLength(1);
    expect(allowed.elsewhere[0]).toMatchObject({ name: "Settings stone body", allowed: true });

    const rejected = analyse(
      loading("/repo/src/components/settings/settings-dialog.tsx", {}, FEEDS),
    );
    expect(rejected.ok).toBe(false);
    expect(rejected.elsewhere.map(({ allowed: ok }) => ok)).toEqual([false]);
  });

  it("counts Drafts as a feed after the map, and allows the body of one draft (all-in-river E03-REQ-04)", () => {
    const DRAFTS = "/repo/src/lib/places/drafts.tsx";
    const BODY = "/repo/src/components/approval/drafts-stone-body.tsx";
    const report = analyse([
      ...loading(DRAFTS, { code: noise(4), dynamicImports: ["assets/drafts-body-x.js"] }, FEEDS),
      chunk("assets/drafts-body-x.js", {
        name: "drafts-stone-body",
        isDynamicEntry: true,
        facadeModuleId: BODY,
        moduleIds: [BODY],
        code: noise(5),
      }),
    ]);
    expect(report.ok).toBe(true);
    expect(report.later.map(({ name }) => name)).toEqual(["Drafts"]);
    expect(report.elsewhere).toMatchObject([{ name: "Drafts stone body", allowed: true }]);
  });

  it("allows FolderTextsStone on ELSEWHERE without adding weight to journey lazy JS (E02-REQ-06)", () => {
    const FOLDER_TEXTS = "/repo/src/components/settings/folder-texts-stone.tsx";
    const report = analyse(loading(FOLDER_TEXTS, { code: noise(25) }, VIEW));
    expect(report.ok).toBe(true);
    expect(report.lazyChunks).not.toContain("assets/elsewhere-x.js");
    expect(report.elsewhere).toHaveLength(1);
    expect(report.elsewhere[0]).toMatchObject({ name: "Folder proposed texts", allowed: true });
    expect(report.elsewhere[0]?.line).toMatch(/E02-REQ-06/);
  });

  it("does not name what an entry has loaded already", () => {
    const chunks = change(withJourney(), VIEW, { dynamicImports: ["assets/vendor-x.js"] });
    const report = analyse(chunks);
    expect(report.ok).toBe(true);
    expect(report.elsewhere).toEqual([]);
  });

  it("fails when src/components/graph-journey/ exists but no journey chunk does", () => {
    const chunks = clean();
    const report = analyseJourneyChunks(chunks, graphOf(chunks), {
      ...DEFAULT_OPTIONS,
      journeyFolder: true,
    });
    expect(report.ok).toBe(false);
    expect(report.lazyLine).toMatch(/NO JOURNEY CHUNK/);
  });
});

describe("check:journey-chunks' source scan", () => {
  it("names a source outside src/components/graph-journey/ that imports the art", () => {
    expect(
      assetImportLeaks([
        { path: "src/main.tsx", text: 'import bend from "@/assets/graph-journey/bend.1672.avif";' },
        {
          path: "src/app.css",
          text: ".x { background: url(./assets/graph-journey/bend.1672.png); }",
        },
        {
          path: "src/lib/lazy.ts",
          text: 'const m = import("../assets/graph-journey/assets.json");',
        },
        {
          path: "src/components/graph-journey/scene.tsx",
          text: 'import bend from "@/assets/graph-journey/bend.1672.avif";',
        },
        { path: "src/components/other.tsx", text: 'import { x } from "@/lib/graph";' },
        {
          path: "index.html",
          text: '<link rel="preload" href="/src/assets/graph-journey/bend.1672.avif" as="image">',
        },
        {
          path: "src/components/banner.tsx",
          text: 'return <img alt="" src="/src/assets/graph-journey/bend.1024.webp" />;',
        },
      ]),
    ).toEqual([
      "index.html",
      "src/app.css",
      "src/components/banner.tsx",
      "src/lib/lazy.ts",
      "src/main.tsx",
    ]);
  });

  it("resolves image-set strings, srcset lists and paths relative to a stylesheet under src/assets/", () => {
    expect(
      assetImportLeaks([
        {
          path: "src/styles/river.css",
          text: '.x { background-image: image-set("../assets/graph-journey/bend.1672.avif" type("image/avif") 1x); }',
        },
        {
          path: "src/assets/theme.css",
          text: ".y { background: url(./graph-journey/bend.1024.webp); }",
        },
        {
          path: "src/assets/quoted.css",
          text: '.z { background: url("graph-journey/falls.1024.avif"); }',
        },
        {
          path: "src/components/hero.tsx",
          text: 'return <img alt="" srcSet="/src/assets/other.png 1x, /src/assets/graph-journey/bend.1672.webp 2x" />;',
        },
      ]),
    ).toEqual([
      "src/assets/quoted.css",
      "src/assets/theme.css",
      "src/components/hero.tsx",
      "src/styles/river.css",
    ]);
  });

  it("passes references that only mention graph-journey without resolving into the art folder", () => {
    expect(
      assetImportLeaks([
        { path: "src/components/label.tsx", text: 'const id = "graph-journey";' },
        {
          path: "src/components/x.tsx",
          text: 'import a from "./assets/graph-journey/a.png";',
        },
        { path: "src/lib/pkg.ts", text: 'import x from "graph-journey-lib";' },
        {
          path: "src/components/graph-journey/view.css",
          text: ".v { background: url(../../assets/graph-journey/bend.1672.avif); }",
        },
      ]),
    ).toEqual([]);
  });

  it("resolves @/, root-absolute and relative references", () => {
    expect(resolveReference("src/main.tsx", "@/assets/graph-journey/a.avif?url")).toBe(
      "src/assets/graph-journey/a.avif",
    );
    expect(resolveReference("index.html", "/src/assets/graph-journey/a.avif")).toBe(
      "src/assets/graph-journey/a.avif",
    );
    expect(resolveReference("src/assets/theme.css", "./graph-journey/a.avif#x")).toBe(
      "src/assets/graph-journey/a.avif",
    );
  });
});

describe("check:journey-chunks' built-output check", () => {
  const art = new Set(["bend.1672.avif"]);
  const avif: AssetFacts = {
    fileName: "assets/bend.1672-Ab12.avif",
    names: ["bend.1672.avif"],
    originalFileNames: ["src/assets/graph-journey/bend.1672.avif"],
    text: "",
  };
  const css = (text: string): AssetFacts => ({
    fileName: "assets/index-x.css",
    names: ["index.css"],
    originalFileNames: [],
    text,
  });
  const html = (text: string): AssetFacts => ({
    fileName: "index.html",
    names: ["index.html"],
    originalFileNames: ["index.html"],
    text,
  });
  const entries = ["main", "capture", "voice"];
  const build = () =>
    clean().map((item) =>
      item.name === "main"
        ? { ...item, facadeModuleId: "/repo/index.html", importedCss: ["assets/index-x.css"] }
        : item,
    );

  it("passes when no initial entry's output references journey art", () => {
    expect(builtLeaks(build(), [avif, css(".a{}"), html("<div></div>")], entries, art)).toEqual([]);
  });

  it("names the CSS a main chunk loads when it references a journey art file", () => {
    expect(
      builtLeaks(
        build(),
        [avif, css(".a{background:url(/assets/bend.1672-Ab12.avif)}"), html("")],
        entries,
        art,
      ),
    ).toEqual(["main › assets/index-x.css › assets/bend.1672-Ab12.avif"]);
  });

  it("names main's HTML when it preloads journey art, and a chunk whose importedAssets lists it", () => {
    const chunks = build().map((item) =>
      item.name === "capture" ? { ...item, importedAssets: [avif.fileName] } : item,
    );
    expect(
      builtLeaks(
        chunks,
        [avif, css(""), html('<link rel="preload" href="/assets/bend.1672-Ab12.avif">')],
        entries,
        art,
      ),
    ).toEqual([
      "capture › assets/capture-x.js › assets/bend.1672-Ab12.avif",
      "main › index.html › assets/bend.1672-Ab12.avif",
    ]);
  });
});

describe("check:journey-chunks' art budgets (OKR-6, E02-REQ-08)", () => {
  const manifest = JSON.parse(readFileSync(join(ASSET_DIR, MANIFEST), "utf8")) as Manifest;

  it("the committed first scene is at or below 1.2 MB AVIF and 2.5 MB WebP, the set below 6 MB", () => {
    const report = sceneBudgets(manifest);
    expect(report.ok).toBe(true);
    expect(report.avif).toBeLessThanOrEqual(BUDGETS.sceneAvif.good);
    expect(report.webp).toBeLessThanOrEqual(BUDGETS.sceneWebp.passable);
    expect(report.derived).toBeLessThanOrEqual(BUDGETS.derived.passable);
    expect(report.lines[0]).toMatch(/^first scene AVIF \(bend 1672 \+ 16 cut-outs\): .* \(Good\)$/);
  });

  it("fails over a Passable line", () => {
    const heavy: Manifest = {
      ...manifest,
      files: manifest.files.map((row) =>
        row.file === "bend.1672.webp" ? { ...row, bytes: 3 * 1024 * 1024 } : row,
      ),
    };
    const report = sceneBudgets(heavy);
    expect(report.ok).toBe(false);
    expect(report.lines[1]).toMatch(/\(OVER\)$/);
  });

  it("fails when the first scene's AVIF is over the 2.5 MB Passable line", () => {
    const heavy: Manifest = {
      ...manifest,
      files: manifest.files.map((row) =>
        row.file === "bend.1672.avif" ? { ...row, bytes: BUDGETS.sceneAvif.passable + 1024 } : row,
      ),
    };
    const report = sceneBudgets(heavy);
    expect(report.ok).toBe(false);
    expect(report.lines[0]).toMatch(/\(OVER\)$/);
  });

  it("fails when the derived set without PNG fallbacks is over 6 MB", () => {
    const heavy: Manifest = {
      ...manifest,
      files: manifest.files.map((row) =>
        row.file === "falls.1024.webp" ? { ...row, bytes: BUDGETS.derived.passable } : row,
      ),
    };
    const report = sceneBudgets(heavy);
    expect(report.ok).toBe(false);
    expect(report.lines[2]).toMatch(/\(OVER\)$/);
  });
});
