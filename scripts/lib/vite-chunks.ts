/**
 * What keeper's chunk guards read of a production build: its output chunks, Rollup's module graph,
 * and the static closures over both.
 *
 * Shared by `scripts/check-a2ui-chunks.ts` (A2UI/AD-13) and `scripts/check-journey-chunks.ts`
 * (RJ/AD-13, INV-15). Both ask the same question of the same in-memory build — which modules an
 * initial entry reaches statically, and what a lazy facade adds — so the plumbing lives once here
 * instead of in two copies that drift.
 */

/** What a guard reads of one Rollup output chunk. */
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
  /** Vite's `viteMetadata.importedAssets`: emitted asset files the chunk references. */
  importedAssets?: readonly string[];
  /** Vite's `viteMetadata.importedCss`: emitted CSS files the chunk loads. */
  importedCss?: readonly string[];
}

/** What a guard reads of one emitted asset (CSS, HTML, images). */
export interface AssetFacts {
  fileName: string;
  /** Rollup's `names`: the source file's base name(s). */
  names: readonly string[];
  /** Rollup's `originalFileNames`: the source path(s) relative to the root, when Vite knows them. */
  originalFileNames: readonly string[];
  /** The text of a `.css` or `.html` asset; empty for binary assets. */
  text: string;
}

/** Module id → the ids it imports statically, as Rollup's module graph has it. */
export type ModuleGraph = ReadonlyMap<string, readonly string[]>;

/** The chunks a chunk loads statically, itself included. */
export function staticClosure(
  start: ChunkFacts,
  byFile: ReadonlyMap<string, ChunkFacts>,
): ChunkFacts[] {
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

/** The modules a module imports statically, transitively, itself included. */
export function moduleClosure(start: string, graph: ModuleGraph): string[] {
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

/** The named entry's chunk, when the build produced it. */
export const entryChunk = (chunks: readonly ChunkFacts[], entry: string) =>
  chunks.find((candidate) => candidate.isEntry && candidate.name === entry);

/**
 * The named entries whose facade the module graph does not hold: the graph half would see nothing
 * of them, so a tree-shaken bare import there would pass. A guard refuses to run blind.
 */
export function blindEntries(
  chunks: readonly ChunkFacts[],
  entries: readonly string[],
  graph: ModuleGraph,
): string[] {
  return entries.filter((entry) => {
    const chunk = entryChunk(chunks, entry);
    return (
      chunk !== undefined && (chunk.facadeModuleId === null || !graph.has(chunk.facadeModuleId))
    );
  });
}

/**
 * The modules matching `pattern` in an entry's static graph, each with the chunk it was found in:
 * first the chunks the entry loads statically (what ships), then the module graph from its facade
 * over static imports (what it asks for, even when tree-shaking dropped it from every chunk).
 */
export function staticMatches(
  chunk: ChunkFacts,
  byFile: ReadonlyMap<string, ChunkFacts>,
  graph: ModuleGraph,
  pattern: RegExp,
): Map<string, string> {
  const found = new Map<string, string>();
  for (const member of staticClosure(chunk, byFile)) {
    for (const id of member.moduleIds) {
      if (pattern.test(id)) {
        found.set(id, member.fileName);
      }
    }
  }
  if (chunk.facadeModuleId !== null) {
    for (const id of moduleClosure(chunk.facadeModuleId, graph)) {
      if (pattern.test(id) && !found.has(id)) {
        found.set(id, chunk.fileName);
      }
    }
  }
  return found;
}

/** Every chunk some entry loads statically. */
export function eagerChunks(chunks: readonly ChunkFacts[]): Set<string> {
  const byFile = new Map(chunks.map((chunk) => [chunk.fileName, chunk]));
  return new Set(
    chunks
      .filter((chunk) => chunk.isEntry)
      .flatMap((chunk) => staticClosure(chunk, byFile).map((member) => member.fileName)),
  );
}

/**
 * The lazy set behind a facade: the static closure of every chunk whose facade matches, minus every
 * chunk an entry already loads statically.
 */
export function lazySet(chunks: readonly ChunkFacts[], facade: RegExp): Map<string, ChunkFacts> {
  const byFile = new Map(chunks.map((chunk) => [chunk.fileName, chunk]));
  const eager = eagerChunks(chunks);
  const lazy = new Map<string, ChunkFacts>();
  for (const chunk of chunks) {
    if (chunk.facadeModuleId !== null && facade.test(chunk.facadeModuleId)) {
      for (const member of staticClosure(chunk, byFile)) {
        if (!eager.has(member.fileName)) {
          lazy.set(member.fileName, member);
        }
      }
    }
  }
  return lazy;
}

/** Builds the app in memory (`write: false`) and answers its chunks and its module graph. */
export async function buildChunks(
  guard: string,
): Promise<{ chunks: ChunkFacts[]; graph: ModuleGraph; assets: AssetFacts[] }> {
  const { build } = await import("vite");
  const graph = new Map<string, readonly string[]>();
  const output = await build({
    configFile: "vite.config.ts",
    logLevel: "warn",
    plugins: [
      {
        name: `keeper-${guard.replace(/^check:/, "")}-guard`,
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
  const assets: AssetFacts[] = [];
  for (const result of outputs) {
    if (!("output" in result)) {
      throw new Error(`${guard}: the build answered a watcher, not its output`);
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
          importedAssets: [...(item.viteMetadata?.importedAssets ?? [])],
          importedCss: [...(item.viteMetadata?.importedCss ?? [])],
        });
      } else {
        const textual = /\.(css|html)$/.test(item.fileName);
        assets.push({
          fileName: item.fileName,
          names: item.names,
          originalFileNames: item.originalFileNames,
          text: textual
            ? typeof item.source === "string"
              ? item.source
              : new TextDecoder().decode(item.source)
            : "",
        });
      }
    }
  }
  return { chunks, graph, assets };
}
