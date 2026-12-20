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
import {
  blindEntries,
  buildChunks,
  type ChunkFacts,
  entryChunk,
  lazySet,
  type ModuleGraph,
  moduleClosure,
  staticMatches,
} from "./lib/vite-chunks";

export { blindEntries, type ChunkFacts, type ModuleGraph };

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

/**
 * A module of the `keeper:graph/v1` catalog (RJ/AD-6, E03-REQ-14): its APIs and its React
 * implementations, which belong to the renderer's lazy chunk like the packages they import.
 */
export const GRAPH_CATALOG_MODULE =
  /src\/components\/a2ui\/(graph-catalog|graph-catalog-api)\.tsx?$/;

/** What no initial chunk may hold statically: the renderer's packages and the graph catalog. */
export const INITIAL_FORBIDDEN = new RegExp(`${A2UI_MODULE.source}|${GRAPH_CATALOG_MODULE.source}`);

const kb = (bytes: number) => (bytes / 1024).toFixed(1);

/** The entry that must reach the lazy wrapper statically, and the wrapper. */
export interface WrapperOptions {
  entry: string;
  wrapper: RegExp;
}

export const DEFAULT_WRAPPER: WrapperOptions = {
  entry: "main",
  wrapper: /src\/components\/a2ui\/lazy-surface\.tsx$/,
};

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
  const chunk = entryChunk(chunks, options.entry);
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
    const chunk = entryChunk(chunks, entry);
    if (chunk === undefined) {
      missing.push(entry);
      continue;
    }
    const found = staticMatches(chunk, byFile, graph, INITIAL_FORBIDDEN);
    for (const [id, fileName] of found) {
      violations.push(`${entry} › ${fileName} › ${id}`);
    }
    perEntry[entry] = found.size;
  }

  const lazy = lazySet(chunks, options.lazyFacade);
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

async function main(): Promise<number> {
  const { chunks, graph } = await buildChunks("check:a2ui-chunks");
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
      `${entry}: ${count === 0 ? "free of" : `${count} module(s) of`} @a2ui/, lit, lit-html, lit-element, @lit/, zod, the graph catalog`,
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
