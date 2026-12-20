/**
 * The A2UI trim (OKR-3; E03-REQ-38, E03-REQ-41): a Vite plugin that replaces the parts of
 * `@a2ui/web_core` keeper's renderer never calls with stubs that throw when called, so the lazy
 * A2UI chunk drops them.
 *
 * `@a2ui/web_core` turns zod schemas into JSON Schema for two things: a catalog's
 * `validationSchema` / `catalogSchema` / `document` (`catalog/schema_generator.js`,
 * `catalog/schema_serializer.js`) and `MessageProcessor.getRendererCapabilities`. keeper's
 * renderer draws surfaces and validates them with the zod schemas themselves; only the catalog
 * generator (`scripts/gen-a2ui-catalog.ts`, run by Bun outside Vite) asks for JSON Schema. Three
 * modules are stubbed:
 *
 * - `zod-to-json-schema`'s ESM index, whole: `zodToJsonSchema`, `ignoreOverride`, `parseDef`;
 * - `catalog/schema_generator.js`: `cleanSchemaNode`, `generateValidationSchema`,
 *   `generateCatalogSchema`;
 * - `catalog/schema_serializer.js`: `serializeCatalogDocument` and `catalogDocumentModel` stubbed,
 *   every other export taken from the real file (the loader and the catalog use them).
 *
 * Only imports made from inside `node_modules/@a2ui/` are redirected, so another dependency of the
 * webview that imports `zod-to-json-schema` keeps the real module.
 *
 * A stub called at run time throws `a2ui trimmed: <name>`; inside a surface it lands in the
 * surface's error boundary (INV-6). `bun run check:a2ui-trim` runs the renderer's suites with the
 * same stubs, so nothing they exercise is trimmed, and a probe proves the stubs are the ones
 * resolved.
 *
 * The production build only (`apply: "build"` in `vite.config.ts`): the dev server pre-bundles
 * dependencies past every plugin, and the default Vitest run keeps the real modules. In a build,
 * a stub that was never resolved fails it: a moved file in a new `@a2ui/web_core` would otherwise
 * drop the trim silently.
 */
import type { Plugin } from "vite";

/** One module the trim replaces. */
export interface TrimStub {
  /** The module's path inside `node_modules`. */
  readonly file: string;
  /** The exports replaced by a function that throws. */
  readonly stubbed: readonly string[];
  /** The exports re-exported from the real file. */
  readonly kept: readonly string[];
}

export const A2UI_TRIM_STUBS: readonly TrimStub[] = [
  {
    file: "zod-to-json-schema/dist/esm/index.js",
    stubbed: ["zodToJsonSchema", "ignoreOverride", "parseDef"],
    kept: [],
  },
  {
    file: "@a2ui/web_core/src/catalog/schema_generator.js",
    stubbed: ["cleanSchemaNode", "generateValidationSchema", "generateCatalogSchema"],
    kept: [],
  },
  {
    file: "@a2ui/web_core/src/catalog/schema_serializer.js",
    stubbed: ["serializeCatalogDocument", "catalogDocumentModel"],
    kept: [
      "UNION_DEF_NAMES",
      "THEME_DOCUMENT_KEYS",
      "deepCopyJson",
      "deepFreeze",
      "frozenJson",
      "entryDefinition",
      "isFunctionListItem",
      "retainedDefs",
      "buildComponentUnion",
      "buildFunctionUnion",
    ],
  },
];

/** What a stub throws: `a2ui trimmed: <name>`. */
export const A2UI_TRIMMED = "a2ui trimmed";

/** Where an importer the trim applies to lives: `@a2ui/*` itself. */
export const A2UI_IMPORTER = "/node_modules/@a2ui/";

/** The id prefix of a stub module; `\0` keeps other plugins off it. */
const PREFIX = "\0a2ui-trim:";

/** A resolved id, without its query, with forward slashes. */
function normalized(id: string): string {
  return id.split("?")[0].replaceAll("\\", "/");
}

/** The stub whose file `id` resolves to, if any. */
export function stubOf(id: string, stubs: readonly TrimStub[] = A2UI_TRIM_STUBS): TrimStub | null {
  const file = normalized(id);
  return stubs.find((stub) => file.endsWith(`/node_modules/${stub.file}`)) ?? null;
}

/** The stub module's code: each stubbed export throws, each kept one comes from `real`. */
export function stubCode(stub: TrimStub, real: string): string {
  const lines = stub.stubbed.map(
    (name) =>
      `export function ${name}() { throw new Error(${JSON.stringify(`${A2UI_TRIMMED}: ${name}`)}); }`,
  );
  if (stub.kept.length > 0) {
    lines.push(`export { ${stub.kept.join(", ")} } from ${JSON.stringify(real)};`);
  }
  return `${lines.join("\n")}\n`;
}

export interface A2uiTrimOptions {
  /** `"build"` limits the plugin to `vite build`; unset, it runs wherever it is listed. */
  apply?: "build";
  /** The modules to stub; {@link A2UI_TRIM_STUBS} by default. */
  stubs?: readonly TrimStub[];
}

export function a2uiTrim(options: A2uiTrimOptions = {}): Plugin {
  const stubs = options.stubs ?? A2UI_TRIM_STUBS;
  /** Stub id → the real file it stands for. */
  const real = new Map<string, string>();
  const resolved = new Set<string>();
  let building = false;
  return {
    name: "keeper-a2ui-trim",
    enforce: "pre",
    ...(options.apply === undefined ? {} : { apply: options.apply }),
    configResolved(config) {
      building = config.command === "build";
    },
    buildStart() {
      resolved.clear();
    },
    async resolveId(source, importer, resolveOptions) {
      // A stub's own import of its real file resolves as usual.
      if (importer === undefined || importer.startsWith(PREFIX)) {
        return null;
      }
      // Only `@a2ui/*`'s own imports are trimmed: another dependency that imports
      // `zod-to-json-schema` keeps the real module.
      if (!normalized(importer).includes(A2UI_IMPORTER)) {
        return null;
      }
      const target = await this.resolve(source, importer, { ...resolveOptions, skipSelf: true });
      if (target === null || target.external) {
        return null;
      }
      const stub = stubOf(target.id, stubs);
      if (stub === null) {
        return null;
      }
      const id = `${PREFIX}${stub.file}`;
      real.set(id, normalized(target.id));
      resolved.add(stub.file);
      return id;
    },
    load(id) {
      if (!id.startsWith(PREFIX)) {
        return null;
      }
      const stub = stubs.find((candidate) => `${PREFIX}${candidate.file}` === id);
      const file = real.get(id);
      if (stub === undefined || file === undefined) {
        this.error(`a2ui trim: no stub for ${id.slice(PREFIX.length)}`);
      }
      return stubCode(stub, file);
    },
    buildEnd(error) {
      if (error !== undefined || !building) {
        return;
      }
      const missing = stubs.filter((stub) => !resolved.has(stub.file)).map((stub) => stub.file);
      if (missing.length > 0) {
        this.error(
          `a2ui trim: never resolved ${missing.join(", ")}; @a2ui/web_core moved what the trim stubs (scripts/vite-a2ui-trim.ts)`,
        );
      }
    },
  };
}
