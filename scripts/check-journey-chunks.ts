#!/usr/bin/env bun
/**
 * The journey chunk guard (RJ/AD-13, INV-15, OKR-6; journey E02-REQ-07, E02-REQ-08).
 *
 * keeper's initial chunks — `main`, `capture`, `voice`, the detached journey window's own entry
 * `journey` (journey E02 S4: it loads the same lazy chunk) and the messages window's, `messages`
 * (D-53) — carry no journey module and no art byte: nothing under `src/components/graph-journey/` or
 * `src/assets/graph-journey/` may sit in their static graph, read as `check:a2ui-chunks` reads it (the chunks an entry loads statically, then
 * the module graph from its facade, so a tree-shaken import is still seen). And only
 * `src/components/graph-journey/` may import `src/assets/graph-journey/`: a source anywhere else
 * with a string or CSS `url()` resolving into the folder fails, naming the file — this also covers
 * CSS and HTML, which the module graph does not show. The built output is read the same way: an
 * emitted journey art file that an initial entry's JS, CSS or HTML references fails.
 *
 * It reports, against the spine's OKR-6 lines, and fails only above a Passable line:
 *
 * - the JS that opening the river loads, gzip, against 120 KB Passable and 90 KB Good — the static
 *   closure of the two chunks keeper asks for then: `river-view.tsx`, and `src/lib/places/feeds.tsx`,
 *   which says on the map what keeper's features do. Minus every chunk an entry loads statically, and
 *   what both bring counted once. Until `src/components/graph-journey/` exists (journey E02 S2) it
 *   prints "no journey chunk yet"; once it exists, either chunk missing fails;
 * - what only a press loads (the Cypher panel, the inspector, a menu, the stone of an answer, a file's
 *   viewer, and from `PRESSED_PLACES` the settings of a feature and what a module opens itself): every
 *   other dynamic chunk of that folder, each by name with what it brings beside the river, against
 *   30 KB. A person who never writes a query does not wait for the panel, and it cannot grow unseen;
 * - what comes by itself once the map has drawn (`AFTER_MAP`: a place's feed behind `laterFeed`, what
 *   finds the modules' nodes, what the arrows unfold into, and Spike), each by name with what it brings beside the river, against
 *   30 KB: it does not hold the map up, and it cannot grow unseen either;
 * - what such a chunk loads by an `import()` of its own from elsewhere, a library or another part of
 *   keeper: each by name and size, and only what `ELSEWHERE` below allows, with its reason. Anything
 *   else fails, so no weight leaves the count by moving out of the folder;
 * - the first scene (`FIRST_SCENE` in `scripts/lib/journey-art.ts`), from `assets.json`: AVIF
 *   against 1.2 MB Good, WebP against 2.5 MB, either failing above 2.5 MB;
 * - the derived set without PNG fallbacks against 6 MB.
 *
 * What it cannot see: when an `import()` runs. It reads which chunk asks for which, so one the river
 * made by itself as it opens would be taken for a press's. There is none but those `AFTER_MAP` names,
 * whose tests (`later.test.tsx` and `module-nodes.test.tsx` in `src/lib/places`, `spike-later.test.tsx`
 * and `places/ways-back.test.tsx` beside the river) hold them to come after the map: whatever else the river loads without a press
 * belongs in its own chunk, where it is counted. A press's parts are loaded through `pressed.ts`, whose
 * tests hold it to that.
 *
 * Run: bun run check:journey-chunks
 */
import { existsSync, readdirSync, readFileSync, statSync } from "node:fs";
import { join, posix, relative } from "node:path";
import { gzipSync } from "node:zlib";
import {
  ASSET_DIR,
  derivedBytes,
  FIRST_SCENE,
  firstSceneBytes,
  MANIFEST,
  type Manifest,
} from "./lib/journey-art";
import {
  type AssetFacts,
  blindEntries,
  buildChunks,
  type ChunkFacts,
  eagerChunks,
  entryChunk,
  type ModuleGraph,
  staticClosure,
  staticMatches,
} from "./lib/vite-chunks";

/** The journey's own folders: its code and its art. */
export const JOURNEY_DIR = "src/components/graph-journey";
export const JOURNEY_MODULE = /\/src\/(components|assets)\/graph-journey\//;
export const JOURNEY_FACADE = /\/src\/components\/graph-journey\//;
/** What opening the river asks for: the map, and what keeper's features say on it. */
export const RIVER_FACADE = /\/src\/components\/graph-journey\/river-view\.tsx$/;
export const FEEDS_FACADE = /\/src\/lib\/places\/feeds\.tsx$/;

/**
 * What a journey chunk may load from elsewhere, and why it is not held to the journey's own lines.
 * One an entry has loaded already costs the journey nothing and is not named, as Tauri's is today.
 */
export const ELSEWHERE: readonly { name: string; module: RegExp; reason: string }[] = [
  {
    name: "CodeMirror",
    module: /\/node_modules\/@codemirror\//,
    reason: "the Cypher editor's, shared with the notes' and the files' editors",
  },
  {
    name: "keeper's file viewers",
    module: /\/src\/(lib|components)\/viewers\//,
    reason: "a file opened from the map is shown by the viewer the Files view has",
  },
  {
    name: "Tauri's window calls",
    module: /\/node_modules\/@tauri-apps\/api\/window\.js$/,
    reason: "a file's own window closes itself; the page of the web has none",
  },
  {
    name: "companion chat",
    module: /\/src\/components\/companion-chat\//,
    reason:
      "docked conversation view over AG-UI, loaded only when a file's chat opens (CV/AD-3, CV/AD-8)",
  },
  {
    name: "Keeperbook's session",
    module: /\/src\/lib\/keeperbook\/(session\/made|page-model)\.ts$/,
    reason:
      "what Keeperbook's own view keeps, reads and sends pages with; the map's parts share it",
  },
  {
    name: "Settings stone body",
    module: /\/src\/components\/settings\/settings-stone-body\.tsx$/,
    reason:
      "shared Settings section components rendered on the Settings stone, loaded only when a category opens (all-in-river E02-REQ-02)",
  },
  {
    name: "Folder proposed texts",
    module: /\/src\/components\/settings\/folder-texts-stone\.tsx$/,
    reason:
      "proposed texts review rendered inline on a folder stone, loaded only when opened from a folder with waiting texts (all-in-river E02-REQ-06)",
  },
  {
    name: "Drafts stone body",
    module: /\/src\/components\/approval\/drafts-stone-body\.tsx$/,
    reason:
      "Approvals' own card of one draft on the Drafts stone, loaded only when one is opened (all-in-river E03-REQ-04)",
  },
  {
    name: "Agent surfaces' face",
    module: /\/src\/components\/a2ui\/stone-body\.tsx$/,
    reason:
      "the panel strip's own drawing of an agent's surface on the Agent surfaces stone, loaded only by standing there (D-125)",
  },
  {
    name: "Changes stone body",
    module: /\/src\/components\/settings\/changes-stone-body\.tsx$/,
    reason:
      "one proposed change in plain words with its whole record, loaded only when one is opened (all-in-river story 4.5)",
  },
  {
    name: "Sync stone body",
    module: /\/src\/components\/sync\/sync-stone-body\.tsx$/,
    reason:
      "the Sync view's own account of a drive, loaded only when one opens on the Sync stone (all-in-river E03-REQ-05)",
  },
  {
    name: "Recordings stone body",
    module: /\/src\/components\/recordings\/recordings-stone-body\.tsx$/,
    reason:
      "the Recordings view's own list with its search, loaded only by Find on the Recordings stone (all-in-river E03-REQ-06)",
  },
];

/** What comes once the map has drawn, by the module `feeds.tsx`, what it holds, or the river asks for. */
export const AFTER_MAP: readonly { name: string; module: RegExp }[] = [
  { name: "Ways back", module: /\/graph-journey\/places\/ways-back\.tsx$/ },
  { name: "Companion", module: /\/src\/lib\/places\/companion\.tsx$/ },
  { name: "Pinned conversation", module: /\/src\/lib\/places\/pinned-companion\.tsx$/ },
  { name: "People", module: /\/src\/lib\/places\/people\.tsx$/ },
  { name: "Rooms", module: /\/src\/lib\/places\/rooms\.tsx$/ },
  { name: "Messages", module: /\/src\/lib\/places\/messages\.tsx$/ },
  { name: "Drafts", module: /\/src\/lib\/places\/drafts\.tsx$/ },
  { name: "Agent surfaces", module: /\/src\/lib\/places\/agent-surfaces\.tsx$/ },
  { name: "Changes", module: /\/src\/lib\/places\/changes\.tsx$/ },
  { name: "Settings", module: /\/src\/lib\/places\/settings\.tsx$/ },
  { name: "Recordings", module: /\/src\/lib\/places\/recordings\.tsx$/ },
  { name: "Notifications", module: /\/src\/lib\/places\/notifications\.tsx$/ },
  { name: "Activity", module: /\/src\/lib\/places\/activity\.tsx$/ },
  { name: "Sync", module: /\/src\/lib\/places\/sync\.tsx$/ },
  { name: "Jobs", module: /\/src\/lib\/places\/jobs\.tsx$/ },
  { name: "Workflows", module: /\/src\/lib\/places\/workflows\.tsx$/ },
  { name: "Windows", module: /\/src\/lib\/places\/windows\.tsx$/ },
  { name: "Devices", module: /\/src\/lib\/places\/devices\.tsx$/ },
  { name: "Tokens", module: /\/src\/lib\/places\/tokens\.tsx$/ },
  { name: "Logs", module: /\/src\/lib\/places\/logs\.tsx$/ },
  { name: "Calendar", module: /\/src\/lib\/places\/calendar\.tsx$/ },
  { name: "Inbox", module: /\/src\/lib\/places\/inbox\.tsx$/ },
  { name: "Old versions", module: /\/src\/lib\/places\/old-versions\.tsx$/ },
  { name: "Connections", module: /\/src\/lib\/places\/sync-connections\.ts$/ },
  { name: "Modules' nodes", module: /\/src\/lib\/places\/follow-nodes\.ts$/ },
  { name: "Spike", module: /\/src\/components\/graph-journey\/spike\.tsx$/ },
  { name: "Writing preview", module: /\/src\/components\/graph-journey\/writing-preview\.tsx$/ },
  { name: "Conversation", module: /\/src\/components\/graph-journey\/talk\/talk-host\.tsx$/ },
  { name: "The water", module: /\/src\/components\/graph-journey\/water\.tsx$/ },
  { name: "Inbox drop", module: /\/src\/components\/graph-journey\/inbox-drop-host\.tsx$/ },
  { name: "What was recorded", module: /\/src\/lib\/places\/recordings-saved\.ts$/ },
  { name: "New recording", module: /\/src\/lib\/places\/recordings-create\.ts$/ },
];

/** What only a press on a feature's stone loads, from the feature's own folder. */
export const PRESSED_PLACES: readonly RegExp[] = [
  /\/src\/lib\/places\/(recordings|sync|devices|logs|notifications|old-versions)-settings\.ts$/,
  /\/src\/lib\/places\/(recordings|logs|sync|old-versions|rooms)-open\.tsx$/,
  // The frame a module opens its own in (`node/open/v1`), which that press brings too.
  /\/src\/lib\/contributions\/node-open\.tsx$/,
  // T3 Code's client on the river's stone, under keeper's bar (D-122).
  /\/src\/components\/agents-inside\/stone-face\.tsx$/,
  // What opens a node that stands for something outside keeper, and its address in that frame.
  /\/src\/lib\/sources\/(open-source\.ts|source-open\.tsx)$/,
  // In-app file workspace with docked conversation and rooms slots (stories 1.5 & 6.7, CV/AD-8, CV/AD-10).
  /\/src\/components\/workspace\/(file-workspace|open-file-workspace|file-rooms-aside)\.tsx$/,
  // What Keeperbook draws on the map (story 3.4): a page's preview and facts, a notebook's bar and shelf.
  /\/src\/components\/keeperbook\/river\/(page-preview|page-facts|notebook-on-stone|notebook-shelf)\.tsx$/,
];

const KB = 1024;
const MB = 1024 * 1024;

/** OKR-6's lines (spine RJ/AD-9, RJ/AD-13), and the most one press or one later feed may load. */
export const BUDGETS = {
  lazyJs: { passable: 120 * KB, good: 90 * KB },
  pressedJs: { passable: 30 * KB },
  laterJs: { passable: 30 * KB },
  sceneAvif: { passable: 2.5 * MB, good: 1.2 * MB },
  sceneWebp: { passable: 2.5 * MB },
  derived: { passable: 6 * MB },
} as const;

export interface JourneyChunkOptions {
  /** The entry chunks that must stay free of the journey. */
  entries: readonly string[];
  /** Whether `src/components/graph-journey/` exists: then a lazy chunk must too. */
  journeyFolder: boolean;
}

export const DEFAULT_OPTIONS: JourneyChunkOptions = {
  entries: ["main", "capture", "voice", "journey", "messages"],
  journeyFolder: false,
};

export interface JourneyChunkReport {
  ok: boolean;
  /** `entry › chunk › module` per journey module in an initial chunk's static graph. */
  violations: string[];
  missing: string[];
  perEntry: Record<string, number>;
  lazyChunks: string[];
  lazyGzipBytes: number;
  /** One line on the river's JS: its size against the budget, or why there is none. */
  lazyLine: string;
  /** What only a press loads, by facade: a line each. */
  pressed: { name: string; gzipBytes: number; line: string }[];
  /** What comes once the map has drawn, by {@link AFTER_MAP}'s names: a line each. */
  later: { name: string; gzipBytes: number; line: string }[];
  /** What those chunks load from outside the journey's folder: a line each, and whether it may. */
  elsewhere: { name: string; gzipBytes: number; line: string; allowed: boolean }[];
  lazyOk: boolean;
}

const kb = (bytes: number) => `${(bytes / KB).toFixed(1)} KB`;
const mb = (bytes: number) => `${(bytes / MB).toFixed(2)} MB`;
const gzipped = (chunks: Iterable<ChunkFacts>): number =>
  [...chunks].reduce((sum, { code }) => sum + gzipSync(code).length, 0);

export function analyseJourneyChunks(
  chunks: readonly ChunkFacts[],
  graph: ModuleGraph,
  options: JourneyChunkOptions = DEFAULT_OPTIONS,
): JourneyChunkReport {
  const byFile = new Map(chunks.map((chunk) => [chunk.fileName, chunk]));
  const violations: string[] = [];
  const missing: string[] = [];
  const perEntry: Record<string, number> = {};
  for (const entry of options.entries) {
    const chunk = entryChunk(chunks, entry);
    if (chunk === undefined) {
      missing.push(entry);
      continue;
    }
    const found = staticMatches(chunk, byFile, graph, JOURNEY_MODULE);
    for (const [id, fileName] of found) {
      violations.push(`${entry} › ${fileName} › ${id}`);
    }
    perEntry[entry] = found.size;
  }

  const eager = eagerChunks(chunks);
  // A dynamic chunk that lost its facade (something else uses an export of it, or one was dropped) is
  // told by the modules it holds.
  const holds = ({ facadeModuleId, isDynamicEntry, moduleIds }: ChunkFacts, module: RegExp) =>
    facadeModuleId === null
      ? isDynamicEntry && moduleIds.some((id) => module.test(id))
      : module.test(facadeModuleId);
  /** What loading `starts` brings, over what an entry has loaded already and `beside`. */
  const brought = (starts: readonly ChunkFacts[], beside: ReadonlyMap<string, ChunkFacts>) =>
    new Map(
      starts
        .flatMap((start) => staticClosure(start, byFile))
        .filter(({ fileName }) => !eager.has(fileName) && !beside.has(fileName))
        .map((chunk) => [chunk.fileName, chunk]),
    );

  const nothing = new Map<string, ChunkFacts>();
  const river = chunks.filter((chunk) => holds(chunk, RIVER_FACADE));
  const feeds = chunks.filter((chunk) => holds(chunk, FEEDS_FACADE));
  const lazy = brought([...river, ...feeds], nothing);
  const lazyChunks = [...lazy.keys()].sort();
  const lazyGzipBytes = gzipped(lazy.values());
  let lazyLine: string;
  let lazyOk = true;
  if (river.length === 0) {
    lazyOk = !options.journeyFolder;
    lazyLine = options.journeyFolder
      ? `journey lazy JS: NO JOURNEY CHUNK although ${JOURNEY_DIR}/ exists`
      : `journey lazy JS: no journey chunk yet (${JOURNEY_DIR}/ does not exist)`;
  } else if (feeds.length === 0 && options.journeyFolder) {
    lazyOk = false;
    lazyLine =
      "journey lazy JS: NO JOURNEY FEEDS chunk, so what opening the river loads is unknown";
  } else {
    const { passable, good } = BUDGETS.lazyJs;
    lazyOk = lazyGzipBytes <= passable;
    const verdict = !lazyOk ? "OVER" : lazyGzipBytes <= good ? "Good" : "Passable";
    lazyLine = `journey lazy JS: ${kb(lazyGzipBytes)} gzip / ${kb(passable)} Passable, ${kb(good)} Good (${verdict})`;
  }

  // What the river imports statically is in its own count, whatever its name.
  const isLater = (chunk: ChunkFacts) => AFTER_MAP.some(({ module }) => holds(chunk, module));
  const parts = chunks.filter(
    (chunk) =>
      !lazy.has(chunk.fileName) &&
      [JOURNEY_FACADE, ...PRESSED_PLACES].some((module) => holds(chunk, module)) &&
      !isLater(chunk),
  );
  const pressed = parts
    .map((chunk) => {
      const gzipBytes = gzipped(brought([chunk], lazy).values());
      const { passable } = BUDGETS.pressedJs;
      const verdict = gzipBytes <= passable ? "OK" : "OVER";
      return {
        name: chunk.name,
        gzipBytes,
        line: `loaded by a press, ${chunk.name}: ${kb(gzipBytes)} gzip / ${kb(passable)} (${verdict})`,
      };
    })
    .sort((a, b) => b.gzipBytes - a.gzipBytes);
  lazyOk &&= pressed.every(({ gzipBytes }) => gzipBytes <= BUDGETS.pressedJs.passable);

  const laterChunks = AFTER_MAP.flatMap(({ name, module }) =>
    chunks
      .filter((chunk) => !lazy.has(chunk.fileName) && holds(chunk, module))
      .map((chunk) => ({ name, chunk })),
  );
  const later = laterChunks.map(({ name, chunk }) => {
    const gzipBytes = gzipped(brought([chunk], lazy).values());
    const { passable } = BUDGETS.laterJs;
    const verdict = gzipBytes <= passable ? "OK" : "OVER";
    return {
      name,
      gzipBytes,
      line: `loaded after the map, ${name}: ${kb(gzipBytes)} gzip / ${kb(passable)} (${verdict})`,
    };
  });
  lazyOk &&= later.every(({ gzipBytes }) => gzipBytes <= BUDGETS.laterJs.passable);

  // Everything the river, the feeds and those parts ask for by an `import()` that is none of them. What
  // such a chunk loads later is its own part of keeper's.
  const own = new Map([
    ...lazy,
    ...brought([...parts, ...laterChunks.map(({ chunk }) => chunk)], lazy),
  ]);
  const asked = new Map<string, ChunkFacts[]>();
  for (const fileName of new Set([...own.values()].flatMap((chunk) => chunk.dynamicImports))) {
    const chunk = byFile.get(fileName);
    if (chunk === undefined || eager.has(fileName) || own.has(fileName)) continue;
    const known = ELSEWHERE.find(({ module }) => holds({ ...chunk, isDynamicEntry: true }, module));
    const name = known?.name ?? chunk.facadeModuleId ?? chunk.name;
    asked.set(name, [...(asked.get(name) ?? []), chunk]);
  }
  const elsewhere = [...asked]
    .map(([name, starts]) => {
      const reason = ELSEWHERE.find((one) => one.name === name)?.reason;
      const gzipBytes = gzipped(brought(starts, own).values());
      const why = reason === undefined ? "NOT ALLOWED: it is not on ELSEWHERE" : reason;
      return {
        name,
        gzipBytes,
        allowed: reason !== undefined,
        line: `loaded from elsewhere, ${name}: ${kb(gzipBytes)} gzip (${why})`,
      };
    })
    .sort((a, b) => b.gzipBytes - a.gzipBytes);
  lazyOk &&= elsewhere.every(({ allowed }) => allowed);

  const ok = violations.length === 0 && missing.length === 0 && lazyOk;
  return {
    ok,
    violations,
    missing,
    perEntry,
    lazyChunks,
    lazyGzipBytes,
    lazyLine,
    pressed,
    later,
    elsewhere,
    lazyOk,
  };
}

/**
 * The references a source makes to other files: every quoted string (imports, `src=`/`href=`,
 * `image-set("…")`, `new URL("…")`) and every unquoted CSS `url(…)`, as written.
 */
function references(text: string): string[] {
  const found: string[] = [];
  for (const match of text.matchAll(/"([^"\n]*)"|'([^'\n]*)'|`([^`$\n]*)`/g)) {
    found.push(match[1] ?? match[2] ?? match[3] ?? "");
  }
  for (const match of text.matchAll(/\burl\(\s*([^"'`)\s][^)\s]*)\s*\)/g)) {
    found.push(match[1]);
  }
  return found;
}

/**
 * Where a reference written in `from` (a path relative to the repository root) points, relative to
 * the root: `@/…` is Vite's alias for `src/`, `/…` is the root, anything else is relative to the
 * referring file. Query strings and fragments are dropped. Package specifiers resolve to a path
 * that is never under `src/`, so they never match.
 */
export function resolveReference(from: string, specifier: string): string {
  const bare = specifier.split(/[?#]/)[0];
  if (bare.startsWith("@/")) return posix.normalize(`src/${bare.slice(2)}`);
  if (bare.startsWith("/")) return posix.normalize(bare.slice(1));
  return posix.normalize(posix.join(posix.dirname(from), bare));
}

/**
 * The sources outside `src/components/graph-journey/` that reference `src/assets/graph-journey/`:
 * any quoted string or CSS `url()` that resolves into the folder — an import, `import()`,
 * `new URL()`, `url()`, `image-set("…")`, or an HTML/JSX `src=`/`href=`/`srcset=` — with `@/`,
 * root-absolute and relative paths resolved against the referring file.
 */
export function assetImportLeaks(files: readonly { path: string; text: string }[]): string[] {
  const inside = (path: string) => path === ASSET_DIR || path.startsWith(`${ASSET_DIR}/`);
  return files
    .filter(
      (file) =>
        !file.path.startsWith(`${JOURNEY_DIR}/`) &&
        !inside(file.path) &&
        references(file.text).some(
          (reference) =>
            reference.includes("graph-journey") &&
            reference
              .split(/\s*,\s*|\s+/)
              .some((part) => part !== "" && inside(resolveReference(file.path, part))),
        ),
    )
    .map((file) => file.path)
    .sort();
}

/** Whether an emitted asset is built from a file of `src/assets/graph-journey/`. */
export function isJourneyAsset(asset: AssetFacts, artFiles: ReadonlySet<string>): boolean {
  return (
    asset.originalFileNames.some((name) => name.replace(/^\/+/, "").startsWith(`${ASSET_DIR}/`)) ||
    asset.names.some((name) => artFiles.has(name))
  );
}

/**
 * What the built output says, beyond the module graph (CSS and HTML reach assets Rollup's module
 * ids do not show): `entry › file › asset` for every emitted journey art file an initial entry
 * references — through its static chunks' `importedAssets`, their code, the CSS they load, or the
 * entry's own HTML.
 */
export function builtLeaks(
  chunks: readonly ChunkFacts[],
  assets: readonly AssetFacts[],
  entries: readonly string[],
  artFiles: ReadonlySet<string>,
): string[] {
  const journey = assets.filter((asset) => isJourneyAsset(asset, artFiles));
  if (journey.length === 0) return [];
  const byFile = new Map(chunks.map((chunk) => [chunk.fileName, chunk]));
  const assetByFile = new Map(assets.map((asset) => [asset.fileName, asset]));
  const base = (fileName: string) => fileName.slice(fileName.lastIndexOf("/") + 1);
  const leaks = new Set<string>();
  for (const entry of entries) {
    const chunk = entryChunk(chunks, entry);
    if (chunk === undefined) continue;
    const texts: { file: string; text: string; imported: readonly string[] }[] = [];
    for (const member of staticClosure(chunk, byFile)) {
      texts.push({
        file: member.fileName,
        text: member.code,
        imported: member.importedAssets ?? [],
      });
      for (const css of member.importedCss ?? []) {
        texts.push({ file: css, text: assetByFile.get(css)?.text ?? "", imported: [] });
      }
    }
    const facade = chunk.facadeModuleId ?? "";
    if (facade.endsWith(".html")) {
      const html = assetByFile.get(base(facade));
      if (html !== undefined) texts.push({ file: html.fileName, text: html.text, imported: [] });
    }
    for (const { file, text, imported } of texts) {
      for (const asset of journey) {
        if (imported.includes(asset.fileName) || text.includes(base(asset.fileName))) {
          leaks.add(`${entry} › ${file} › ${asset.fileName}`);
        }
      }
    }
  }
  return [...leaks].sort();
}

export interface SceneReport {
  ok: boolean;
  lines: string[];
  avif: number;
  webp: number;
  derived: number;
}

/** The first scene and the derived set from `assets.json`, against OKR-6's lines. */
export function sceneBudgets(manifest: Manifest): SceneReport {
  const avif = firstSceneBytes(manifest, "avif");
  const webp = firstSceneBytes(manifest, "webp");
  const derived = derivedBytes(manifest);
  const avifOk = avif <= BUDGETS.sceneAvif.passable;
  const webpOk = webp <= BUDGETS.sceneWebp.passable;
  const derivedOk = derived <= BUDGETS.derived.passable;
  const scene = `${FIRST_SCENE.landscape.name} ${FIRST_SCENE.landscape.variant} + ${FIRST_SCENE.cutouts.length} cut-outs`;
  const avifVerdict = !avifOk ? "OVER" : avif <= BUDGETS.sceneAvif.good ? "Good" : "Passable";
  return {
    ok: avifOk && webpOk && derivedOk,
    avif,
    webp,
    derived,
    lines: [
      `first scene AVIF (${scene}): ${mb(avif)} / ${mb(BUDGETS.sceneAvif.good)} Good, ${mb(BUDGETS.sceneAvif.passable)} Passable (${avifVerdict})`,
      `first scene WebP (${scene}): ${mb(webp)} / ${mb(BUDGETS.sceneWebp.passable)} (${webpOk ? "OK" : "OVER"})`,
      `derived art without PNG fallbacks: ${mb(derived)} / ${mb(BUDGETS.derived.passable)} (${derivedOk ? "OK" : "OVER"})`,
    ],
  };
}

/** Every web source under `src/` and the HTML entries at the root, relative to `root`. */
function readSources(root: string): { path: string; text: string }[] {
  const out: { path: string; text: string }[] = [];
  const keep = /\.(tsx?|jsx?|mjs|css|html)$/;
  const walk = (dir: string) => {
    for (const entry of readdirSync(dir)) {
      const path = join(dir, entry);
      if (statSync(path).isDirectory()) {
        if (entry !== "node_modules" && entry !== "gen") walk(path);
      } else if (keep.test(entry)) {
        out.push({ path: relative(root, path), text: readFileSync(path, "utf8") });
      }
    }
  };
  walk(join(root, "src"));
  for (const entry of readdirSync(root)) {
    if (entry.endsWith(".html")) {
      out.push({ path: entry, text: readFileSync(join(root, entry), "utf8") });
    }
  }
  return out;
}

async function main(): Promise<number> {
  const root = process.cwd();
  let failed = false;

  const leaks = assetImportLeaks(readSources(root));
  for (const leak of leaks) {
    console.error(`${leak}: imports ${ASSET_DIR}/ from outside ${JOURNEY_DIR}/`);
  }
  if (leaks.length === 0) {
    console.log(`no source outside ${JOURNEY_DIR}/ imports ${ASSET_DIR}/`);
  }
  failed ||= leaks.length > 0;

  const { chunks, graph, assets } = await buildChunks("check:journey-chunks");
  const entries = DEFAULT_OPTIONS.entries;
  const blind = blindEntries(chunks, entries, graph);
  for (const entry of blind) {
    console.error(`check:journey-chunks: the module graph holds no facade of entry ${entry}`);
  }
  failed ||= blind.length > 0;
  const report = analyseJourneyChunks(chunks, graph, {
    entries,
    journeyFolder: existsSync(join(root, JOURNEY_DIR)),
  });
  for (const [entry, count] of Object.entries(report.perEntry)) {
    console.log(
      `${entry}: ${count === 0 ? "free of" : `${count} module(s) of`} ${JOURNEY_DIR}/, ${ASSET_DIR}/`,
    );
  }
  for (const violation of report.violations) {
    console.error(`journey module in an initial chunk: ${violation.replace(`${root}/`, "")}`);
  }
  for (const entry of report.missing) {
    console.error(`entry chunk ${entry} is missing from the build`);
  }
  const artDir = join(root, ASSET_DIR);
  const artFiles = new Set(existsSync(artDir) ? readdirSync(artDir) : []);
  const built = builtLeaks(chunks, assets, entries, artFiles);
  for (const leak of built) {
    console.error(`journey art referenced by an initial entry's output: ${leak}`);
  }
  if (built.length === 0) {
    console.log(`${entries.join(", ")}: their emitted JS, CSS and HTML reference no journey art`);
  }
  failed ||= built.length > 0;
  if (report.lazyChunks.length > 0) {
    console.log(`journey lazy chunks: ${report.lazyChunks.join(", ")}`);
  }
  for (const line of [
    report.lazyLine,
    ...[...report.pressed, ...report.later].map((one) => one.line),
  ]) {
    (line.endsWith("(OVER)") || line.includes("NO JOURNEY") ? console.error : console.log)(line);
  }
  for (const { line, allowed } of report.elsewhere) {
    (allowed ? console.log : console.error)(line.replace(`${root}/`, ""));
  }
  failed ||= !report.ok;

  const manifestPath = join(root, ASSET_DIR, MANIFEST);
  if (!existsSync(manifestPath)) {
    console.error(`${ASSET_DIR}/${MANIFEST}: missing, so the first scene cannot be measured`);
    failed = true;
  } else {
    try {
      const scene = sceneBudgets(JSON.parse(readFileSync(manifestPath, "utf8")) as Manifest);
      for (const line of scene.lines) (scene.ok ? console.log : console.error)(line);
      failed ||= !scene.ok;
    } catch (error) {
      console.error(`${ASSET_DIR}/${MANIFEST}: ${(error as Error).message}`);
      failed = true;
    }
  }

  const total = Object.values(report.perEntry).reduce((sum, count) => sum + count, 0);
  console.log(
    `check:journey-chunks — ${entries.join(", ")}: ${total} journey module${total === 1 ? "" : "s"}; ${failed ? "FAILED" : "OK"}`,
  );
  return failed ? 1 : 0;
}

if (import.meta.main) {
  process.exit(await main());
}
