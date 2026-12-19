#!/usr/bin/env bun
/**
 * The A2UI chunk guard (A2UI/AD-13, OKR-3, NFR-27; E03-REQ-10, E03-REQ-25).
 *
 * keeper's initial chunks — `main`, `capture`, `voice` — carry no byte of the A2UI renderer: no
 * module of `@a2ui/*`, `lit`, `lit-html`, `lit-element`, `@lit/*` or `zod` may sit in the static import
 * graph of their entry chunks. The renderer loads with the first surface a person opens, through
 * `src/components/a2ui/lazy-surface.tsx`'s `React.lazy` of `surface-view.tsx`.
 *
 * It runs a production build in memory (`write: false`). The `a2ui` panel kind's binding
 * (`src/components/a2ui/a2ui-panel.tsx`, story 3.1b) puts the lazy wrapper in `main`'s static graph,
 * so `main`'s check covers the wrapper's own static imports. It then:
 *
 * - fails when a named entry's static graph holds an A2UI module (`entry › chunk › module`), when a
 *   named entry is missing, when the module graph holds no facade of one (a blind pass), when
 *   `main`'s static module graph does not reach the wrapper (the renderer would be unreachable, or
 *   reached some other way, and the wrapper's graph unchecked), or when the lazy set holds no A2UI
 *   module at all (a vacuous pass);
 * - reports the lazy set's gzip size against the 120 KB budget. Over budget prints `OVER` and
 *   still exits 0: the spine says the guard *reports* the size. Above the 110 KB margin it prints
 *   a `MARGIN` warning with the size, and still exits 0, so headroom shrinking is seen before the
 *   budget is spent (E03-REQ-39). The production build's A2UI trim (`scripts/vite-a2ui-trim.ts`)
 *   is what keeps the chunk under the margin (E03-REQ-38).
 *
 * An entry's static graph is read twice: the chunks it loads statically (what ships), and the module
 * graph from its facade over static imports (what it asks for). The second catches what the first
 * cannot: a bare `import "@a2ui/react"` that tree-shaking drops from every chunk because the package
 * declares no side effects still names the renderer in `main`'s graph, and the next binding used
 * through it would ship.
 *
 * The lazy set is the static closure of the chunk(s) whose facade is `surface-view.tsx`, minus every
 * chunk an entry already loads statically.
 *
 * Run: bun run check:a2ui-chunks
 */
import { gzipSync } from "node:zlib";

/** What the guard reads of one Rollup output chunk. */
export interface ChunkFacts {
  fileName: string;
  name: string;
  isEntry: boolean;
  isDynamicEntry: boolean;
  facadeModuleId: string | null;
  imports: readonly string[];
  dynamicImports: readonly string[];
  moduleIds: readonly string[];
  code: string;
}

export interface A2uiChunkOptions {
  /** The entry chunks that must stay free of the renderer. */
  entries: readonly string[];
  /** The module whose dynamic chunk is the renderer. */
  lazyFacade: RegExp;
  /** The lazy set's gzip budget, in KB. */
  budgetKb: number;
  /** The headroom line below the budget, in KB: above it the guard warns `MARGIN`. */
  marginKb: number;
}

export interface A2uiChunkReport {
  ok: boolean;
  violations: string[];
  /** Named entries the build did not produce. */
  missing: string[];
  /** Per named entry, how many A2UI modules its static graph holds. */
  perEntry: Record<string, number>;
  lazyChunks: string[];
  lazyA2uiModules: number;
  lazyGzipBytes: number;
  overBudget: boolean;
  /** The lazy set is above {@link A2uiChunkOptions.marginKb}. */
  overMargin: boolean;
  /** The `MARGIN` warning, when the lazy set is above the margin; `null` otherwise. */
  marginWarning: string | null;
  summary: string;
}

export const DEFAULT_OPTIONS: A2uiChunkOptions = {
  entries: ["main", "capture", "voice"],
  lazyFacade: /src\/components\/a2ui\/surface-view\.tsx$/,
  budgetKb: 120,
  marginKb: 110,
};

/** A module of the renderer's packages. */
export const A2UI_MODULE = /node_modules\/(@a2ui\/|lit\/|lit-html\/|lit-element\/|@lit\/|zod\/)/;

/** The chunks a chunk loads statically, itself included. */
function staticClosure(start: ChunkFacts, byFile: ReadonlyMap<string, ChunkFacts>): ChunkFacts[] {
  const seen = new Map<string, ChunkFacts>();
  const stack = [start];
  while (stack.length > 0) {
    const chunk = stack.pop();
    if (chunk === undefined || seen.has(chunk.fileName)) {
      continue;
    }
    seen.set(chunk.fileName, chunk);
    for (const imported of chunk.imports) {
      const next = byFile.get(imported);
      if (next !== undefined) {
        stack.push(next);
      }
    }
  }
  return [...seen.values()];
}

const kb = (bytes: number) => (bytes / 1024).toFixed(1);

/** Module id → the ids it imports statically, as Rollup's module graph has it. */
export type ModuleGraph = ReadonlyMap<string, readonly string[]>;

/**
 * The named entries whose facade the module graph does not hold: the graph half would see nothing
 * of them, so a tree-shaken bare import there would pass. The guard refuses to run blind.
 */
export function blindEntries(
  chunks: readonly ChunkFacts[],
  entries: readonly string[],
  graph: ModuleGraph,
): string[] {
  return entries.filter((entry) => {
    const chunk = chunks.find((candidate) => candidate.isEntry && candidate.name === entry);
    return (
      chunk !== undefined && (chunk.facadeModuleId === null || !graph.has(chunk.facadeModuleId))
    );
  });
}

/** The entry that must reach the lazy wrapper statically, and the wrapper. */
export interface WrapperOptions {
  entry: string;
  wrapper: RegExp;
}

export const DEFAULT_WRAPPER: WrapperOptions = {
  entry: "main",
  wrapper: /src\/components\/a2ui\/lazy-surface\.tsx$/,
};

/** The modules a module imports statically, transitively, itself included. */
function moduleClosure(start: string, graph: ModuleGraph): string[] {
  const seen = new Set<string>();
  const stack = [start];
  while (stack.length > 0) {
    const id = stack.pop();
    if (id === undefined || seen.has(id)) {
      continue;
    }
    seen.add(id);
    stack.push(...(graph.get(id) ?? []));
  }
  return [...seen];
}

/**
 * Whether the entry's static module graph reaches the lazy wrapper (E03-REQ-09): the `a2ui` panel
 * binding is bound into the strip, so `main` imports the wrapper statically and the renderer only
 * through its `React.lazy`.
 */
export function wrapperReached(
  chunks: readonly ChunkFacts[],
  graph: ModuleGraph,
  options: WrapperOptions = DEFAULT_WRAPPER,
): boolean {
  const chunk = chunks.find((candidate) => candidate.isEntry && candidate.name === options.entry);
  if (chunk === undefined || chunk.facadeModuleId === null) {
    return false;
  }
  return moduleClosure(chunk.facadeModuleId, graph).some((id) => options.wrapper.test(id));
}

export function analyseA2uiChunks(
  chunks: readonly ChunkFacts[],
  options: A2uiChunkOptions = DEFAULT_OPTIONS,
  graph: ModuleGraph = new Map(),
): A2uiChunkReport {
  const byFile = new Map(chunks.map((chunk) => [chunk.fileName, chunk]));
  const violations: string[] = [];
  const missing: string[] = [];
  const perEntry: Record<string, number> = {};

  for (const entry of options.entries) {
    const chunk = chunks.find((candidate) => candidate.isEntry && candidate.name === entry);
    if (chunk === undefined) {
      missing.push(entry);
      continue;
    }
    const found = new Map<string, string>();
    for (const member of staticClosure(chunk, byFile)) {
      for (const id of member.moduleIds) {
        if (A2UI_MODULE.test(id)) {
          found.set(id, member.fileName);
        }
      }
    }
    if (chunk.facadeModuleId !== null) {
      for (const id of moduleClosure(chunk.facadeModuleId, graph)) {
        if (A2UI_MODULE.test(id) && !found.has(id)) {
          found.set(id, chunk.fileName);
        }
      }
    }
    for (const [id, fileName] of found) {
      violations.push(`${entry} › ${fileName} › ${id}`);
    }
    perEntry[entry] = found.size;
  }

  const eager = new Set(
    chunks
      .filter((chunk) => chunk.isEntry)
      .flatMap((chunk) => staticClosure(chunk, byFile).map((member) => member.fileName)),
  );
  const lazy = new Map<string, ChunkFacts>();
  for (const chunk of chunks) {
    if (chunk.facadeModuleId !== null && options.lazyFacade.test(chunk.facadeModuleId)) {
      for (const member of staticClosure(chunk, byFile)) {
        if (!eager.has(member.fileName)) {
          lazy.set(member.fileName, member);
        }
      }
    }
  }
  const lazyChunks = [...lazy.keys()].sort();
  const lazyA2uiModules = [...lazy.values()].reduce(
    (sum, chunk) => sum + chunk.moduleIds.filter((id) => A2UI_MODULE.test(id)).length,
    0,
  );
  const lazyGzipBytes = [...lazy.values()].reduce(
    (sum, chunk) => sum + gzipSync(chunk.code).length,
    0,
  );
  const overBudget = lazyGzipBytes > options.budgetKb * 1024;
  const overMargin = lazyGzipBytes > options.marginKb * 1024;
  const vacuous = lazyA2uiModules === 0;
  const ok = violations.length === 0 && missing.length === 0 && !vacuous;

  const named = options.entries.join(", ");
  const total = Object.values(perEntry).reduce((sum, count) => sum + count, 0);
  const verdict = vacuous
    ? "NO A2UI MODULE (vacuous)"
    : overBudget
      ? `${kb(lazyGzipBytes)} KB gzip / ${options.budgetKb} KB (OVER)`
      : `${kb(lazyGzipBytes)} KB gzip / ${options.budgetKb} KB (OK)`;
  const summary =
    `check:a2ui-chunks — ${named}: ${total} A2UI module${total === 1 ? "" : "s"}` +
    `${missing.length > 0 ? ` (missing: ${missing.join(", ")})` : ""}; A2UI lazy chunk ${verdict}`;

  const marginWarning =
    overMargin && !vacuous
      ? `MARGIN: the A2UI lazy chunk is ${kb(lazyGzipBytes)} KB gzip, above the ${options.marginKb} KB margin of the ${options.budgetKb} KB budget`
      : null;

  return {
    ok,
    violations,
    missing,
    perEntry,
    lazyChunks,
    lazyA2uiModules,
    lazyGzipBytes,
    overBudget,
    overMargin,
    marginWarning,
    summary,
  };
}

/** Builds the app in memory and answers its chunks and its module graph. */
async function buildChunks(): Promise<{ chunks: ChunkFacts[]; graph: ModuleGraph }> {
  const { build } = await import("vite");
  const graph = new Map<string, readonly string[]>();
  const output = await build({
    configFile: "vite.config.ts",
    logLevel: "warn",
    plugins: [
      {
        name: "keeper-a2ui-chunk-guard",
        generateBundle() {
          for (const id of this.getModuleIds()) {
            const info = this.getModuleInfo(id);
            if (info !== null) {
              graph.set(id, info.importedIds);
            }
          }
        },
      },
    ],
    build: {
      write: false,
    },
  });
  const outputs = Array.isArray(output) ? output : [output];
  const chunks: ChunkFacts[] = [];
  for (const result of outputs) {
    if (!("output" in result)) {
      throw new Error("check:a2ui-chunks: the build answered a watcher, not its output");
    }
    for (const item of result.output) {
      if (item.type === "chunk") {
        chunks.push({
          fileName: item.fileName,
          name: item.name,
          isEntry: item.isEntry,
          isDynamicEntry: item.isDynamicEntry,
          facadeModuleId: item.facadeModuleId,
          imports: item.imports,
          dynamicImports: item.dynamicImports,
          moduleIds: item.moduleIds,
          code: item.code,
        });
      }
    }
  }
  return { chunks, graph };
}

async function main(): Promise<number> {
  const { chunks, graph } = await buildChunks();
  const entries = DEFAULT_OPTIONS.entries;
  const blind = blindEntries(chunks, entries, graph);
  for (const entry of blind) {
    console.error(`check:a2ui-chunks: the module graph holds no facade of entry ${entry}`);
  }
  // The wrapper's static imports are checked as part of `main`'s graph, which must reach it.
  const reached = wrapperReached(chunks, graph);
  if (reached) {
    console.log(`${DEFAULT_WRAPPER.entry} reaches src/components/a2ui/lazy-surface.tsx statically`);
  } else {
    console.error(
      `check:a2ui-chunks: ${DEFAULT_WRAPPER.entry} does not reach src/components/a2ui/lazy-surface.tsx`,
    );
  }
  const report = analyseA2uiChunks(chunks, { ...DEFAULT_OPTIONS, entries }, graph);
  for (const [entry, count] of Object.entries(report.perEntry)) {
    console.log(
      `${entry}: ${count === 0 ? "free of" : `${count} module(s) of`} @a2ui/, lit, lit-html, lit-element, @lit/, zod`,
    );
  }
  for (const violation of report.violations) {
    console.error(`A2UI module in an initial chunk: ${violation.replace(`${process.cwd()}/`, "")}`);
  }
  for (const entry of report.missing) {
    console.error(`entry chunk ${entry} is missing from the build`);
  }
  console.log(`lazy chunks: ${report.lazyChunks.join(", ") || "none"}`);
  console.log(report.summary);
  if (report.marginWarning !== null) {
    console.warn(report.marginWarning);
  }
  return report.ok && blind.length === 0 && reached ? 0 : 1;
}

if (import.meta.main) {
  process.exit(await main());
}
