import { describe, expect, it, vi } from "vitest";
import { A2UI_TRIM_STUBS, A2UI_TRIMMED, a2uiTrim, stubCode, stubOf } from "./vite-a2ui-trim";

// `vite.config.ts` is read for its plugin list only: Vite and the two framework plugins are
// replaced so the test environment (jsdom) never loads esbuild.
vi.mock("vite", () => ({ defineConfig: (config: unknown) => config }));
vi.mock("@vitejs/plugin-react", () => ({ default: () => ({ name: "react" }) }));
vi.mock("@tailwindcss/vite", () => ({ default: () => ({ name: "tailwindcss" }) }));

const NM = "/repo/node_modules";
const GENERATOR = `${NM}/@a2ui/web_core/src/catalog/schema_generator.js`;
const SERIALIZER = `${NM}/@a2ui/web_core/src/catalog/schema_serializer.js`;
const ZOD_TO_JSON = `${NM}/zod-to-json-schema/dist/esm/index.js`;

type Hook = (...args: unknown[]) => unknown;

/** The plugin's hooks, called with a context that resolves `source` to `resolutions[source]`. */
function harness(command: "build" | "serve", resolutions: Record<string, string>) {
  const plugin = a2uiTrim();
  const errors: string[] = [];
  const context = {
    resolve: async (source: string) =>
      source in resolutions ? { id: resolutions[source], external: false } : null,
    error: (message: string) => {
      errors.push(message);
      throw new Error(message);
    },
  };
  const call = (name: string, ...args: unknown[]) =>
    ((plugin as unknown as Record<string, Hook>)[name] as Hook).call(context, ...args);
  call("configResolved", { command });
  call("buildStart");
  return { plugin, call, errors };
}

describe("the A2UI trim plugin (E03-REQ-38)", () => {
  it("runs first and, unless told otherwise, wherever it is listed", () => {
    expect(a2uiTrim().enforce).toBe("pre");
    expect(a2uiTrim().apply).toBeUndefined();
    expect(a2uiTrim({ apply: "build" }).apply).toBe("build");
  });

  it("knows the three stubbed files by their node_modules path, with or without a query", () => {
    expect(stubOf(GENERATOR)?.stubbed).toEqual([
      "cleanSchemaNode",
      "generateValidationSchema",
      "generateCatalogSchema",
    ]);
    expect(stubOf(`${SERIALIZER}?v=1`)?.stubbed).toEqual([
      "serializeCatalogDocument",
      "catalogDocumentModel",
    ]);
    expect(stubOf("C:\\repo\\node_modules\\zod-to-json-schema\\dist\\esm\\index.js")?.file).toBe(
      "zod-to-json-schema/dist/esm/index.js",
    );
    for (const other of [
      `${NM}/@a2ui/web_core/src/catalog/types.js`,
      `${NM}/zod-to-json-schema/dist/cjs/index.js`,
      `${NM}/@a2ui/web_core/src/catalog/schema_generator.js.map`,
      "/repo/src/catalog/schema_generator.js",
    ]) {
      expect(stubOf(other), other).toBeNull();
    }
  });

  it("writes stubs that throw a2ui trimmed: <name> and re-export what they keep", async () => {
    const serializer = A2UI_TRIM_STUBS.find((stub) => stub.file.endsWith("schema_serializer.js"));
    expect(serializer).toBeDefined();
    const code = stubCode(serializer as never, SERIALIZER);
    expect(code).toContain(
      `export function serializeCatalogDocument() { throw new Error("${A2UI_TRIMMED}: serializeCatalogDocument"); }`,
    );
    expect(code).toContain(`from "${SERIALIZER}";`);
    expect(code).toContain("deepCopyJson");
    expect(code).not.toMatch(/export \{[^}]*serializeCatalogDocument/);

    const generator = stubCode(stubOf(GENERATOR) as never, GENERATOR);
    expect(generator).not.toContain("from ");
    const url = `data:text/javascript,${encodeURIComponent(generator)}`;
    const loaded = (await import(/* @vite-ignore */ url)) as Record<string, () => unknown>;
    expect(() => loaded.generateValidationSchema()).toThrow(
      "a2ui trimmed: generateValidationSchema",
    );
  });

  it("resolves a stubbed file to its stub, loads it, and leaves the stub's own import alone", async () => {
    const { call } = harness("build", { "./schema_serializer.js": SERIALIZER, react: "/r.js" });
    const id = (await call("resolveId", "./schema_serializer.js", GENERATOR, {})) as string;
    expect(id).toMatch(/^\0a2ui-trim:/);
    expect(await call("resolveId", "react", GENERATOR, {})).toBeNull();
    expect(await call("resolveId", SERIALIZER, id, {})).toBeNull();
    expect(await call("resolveId", "./schema_serializer.js", undefined, {})).toBeNull();
    expect(call("load", id)).toBe(stubCode(stubOf(SERIALIZER) as never, SERIALIZER));
    expect(call("load", SERIALIZER)).toBeNull();
  });

  it("trims only @a2ui's own imports: another dependency keeps the real zod-to-json-schema", async () => {
    const { call } = harness("build", { "zod-to-json-schema": ZOD_TO_JSON });
    const processor = `${NM}/@a2ui/web_core/src/processing/message-processor.js`;
    expect(await call("resolveId", "zod-to-json-schema", processor, {})).toMatch(/^\0a2ui-trim:/);
    for (const importer of [`${NM}/@modelcontextprotocol/sdk/dist/esm/x.js`, "/repo/src/x.ts"]) {
      expect(await call("resolveId", "zod-to-json-schema", importer, {}), importer).toBeNull();
    }
  });

  it("fails a build that never resolved a stubbed file, naming it", async () => {
    const { call, errors } = harness("build", {
      "./schema_generator.js": GENERATOR,
      "./schema_serializer.js": SERIALIZER,
    });
    await call("resolveId", "./schema_generator.js", GENERATOR, {});
    await call("resolveId", "./schema_serializer.js", GENERATOR, {});
    expect(() => call("buildEnd")).toThrow("never resolved zod-to-json-schema/dist/esm/index.js");
    expect(errors).toHaveLength(1);
  });

  it("passes a build that resolved every stub, and never checks outside a build", async () => {
    const all = { a: GENERATOR, b: SERIALIZER, c: ZOD_TO_JSON };
    const built = harness("build", all);
    for (const source of Object.keys(all)) {
      await built.call("resolveId", source, GENERATOR, {});
    }
    expect(() => built.call("buildEnd")).not.toThrow();
    const served = harness("serve", all);
    expect(() => served.call("buildEnd")).not.toThrow();
    // A build that already failed reports its own error, not the trim's.
    const failed = harness("build", all);
    expect(() => failed.call("buildEnd", new Error("earlier"))).not.toThrow();
  });

  it("is in the production build's plugins, build only (E03-REQ-38)", async () => {
    const { default: config } = await import("../vite.config");
    const resolved = await (typeof config === "function"
      ? config({ command: "build", mode: "production" })
      : config);
    const plugins = [resolved.plugins ?? []].flat(Number.POSITIVE_INFINITY) as {
      name?: string;
      apply?: unknown;
    }[];
    const trims = plugins.filter((plugin) => plugin?.name === "keeper-a2ui-trim");
    expect(trims).toHaveLength(1);
    expect(trims[0]?.apply).toBe("build");
  });
});
