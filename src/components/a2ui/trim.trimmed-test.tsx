/**
 * The trim's probe (E03-REQ-41): run only by `bun run check:a2ui-trim`, under the production
 * build's stubs (`scripts/vite-a2ui-trim.ts`). It proves the stubs are the modules resolved: the
 * JSON Schema paths of `@a2ui/web_core` throw `a2ui trimmed`, while building a catalog and
 * processing messages, which the renderer does, still work.
 */
import { Catalog, type ComponentApi, MessageProcessor } from "@a2ui/web_core/v1_0";
import { describe, expect, it } from "vitest";
import {
  KEEPER_A2UI_CATALOG_ID,
  KEEPER_A2UI_COMPONENT_APIS,
  KEEPER_A2UI_FUNCTIONS,
  KEEPER_A2UI_PROTOCOL_VERSION,
} from "@/components/a2ui/catalog-api";

function catalog(): Catalog<ComponentApi> {
  return new Catalog<ComponentApi>(
    KEEPER_A2UI_CATALOG_ID,
    KEEPER_A2UI_PROTOCOL_VERSION,
    [...KEEPER_A2UI_COMPONENT_APIS],
    [...KEEPER_A2UI_FUNCTIONS],
  );
}

describe("the A2UI trim's stubs", () => {
  it("throw a2ui trimmed from getRendererCapabilities, validationSchema and zodToJsonSchema", () => {
    const keeper = catalog();
    expect(() =>
      new MessageProcessor([keeper]).getRendererCapabilities({
        versions: ["v1.0"],
        includeInlineCatalogs: true,
      }),
    ).toThrow("a2ui trimmed: serializeCatalogDocument");
    expect(() => keeper.validationSchema).toThrow("a2ui trimmed: generateValidationSchema");
    // The pre-1.0 inline catalog calls `zodToJsonSchema` straight from the message processor, so
    // this proves the third stub is the module resolved.
    expect(() =>
      new MessageProcessor([keeper]).getRendererCapabilities({
        versions: ["v0.9"],
        includeInlineCatalogs: true,
      }),
    ).toThrow("a2ui trimmed: zodToJsonSchema");
  });

  it("leave what the renderer calls: a surface is created and drawn", () => {
    const processor = new MessageProcessor([catalog()]);
    processor.processMessages([
      {
        version: "1.0",
        createSurface: { surfaceId: "probe", catalogId: KEEPER_A2UI_CATALOG_ID },
      },
      {
        version: "1.0",
        updateComponents: {
          surfaceId: "probe",
          components: [{ id: "root", component: "Text", text: "hi" }],
        },
      },
    ] as never);
    expect(processor.getSurface("probe")).toBeDefined();
  });
});
