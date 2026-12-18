import { readFileSync } from "node:fs";
import { describe, expect, it } from "vitest";
import {
  ALLOWED_COMPONENTS,
  ALLOWED_FUNCTIONS,
  buildDocument,
  CATALOG_PATH,
  type CatalogDocument,
  check,
  render,
  scan,
} from "./gen-a2ui-catalog";

const expected = render(buildDocument());
const committed = readFileSync(CATALOG_PATH, "utf8");

function fixture(mutate: (document: CatalogDocument) => void): string {
  const document = JSON.parse(expected) as CatalogDocument;
  mutate(document);
  return render(document);
}

function schemaComponents(document: CatalogDocument): Record<string, unknown> {
  return (document.validationSchema as { components: Record<string, unknown> }).components;
}

function schemaFunctions(document: CatalogDocument): Record<string, unknown> {
  return (document.validationSchema as { functions: Record<string, unknown> }).functions;
}

describe("the keeper:a2ui/v1 catalog file", () => {
  it("is the generator's output, byte for byte (E01-REQ-10)", () => {
    expect(check(committed, expected)).toEqual([]);
  });

  it("holds the twelve primitives, the function allowlist and the input bindings (E01-REQ-09)", () => {
    const document = JSON.parse(committed) as CatalogDocument;
    expect(document.catalogId).toBe("keeper:a2ui/v1");
    expect(document.components).toEqual([...ALLOWED_COMPONENTS]);
    expect(document.components).toHaveLength(12);
    expect(document.functions).toEqual([...ALLOWED_FUNCTIONS]);
    expect(document.inputBindings).toEqual({
      CheckBox: "value",
      ChoicePicker: "value",
      TextField: "value",
    });
    expect(Object.keys(schemaComponents(document)).sort()).toEqual([...ALLOWED_COMPONENTS]);
    // `@index` is a system function: the schema declares it in `$defs/IndexSystemFunction`.
    expect(Object.keys(schemaFunctions(document)).sort()).toEqual(
      ALLOWED_FUNCTIONS.filter((name) => name !== "@index"),
    );
  });

  it("carries a validation schema that needs no second file", () => {
    const document = JSON.parse(committed) as CatalogDocument;
    const text = JSON.stringify(document.validationSchema);
    const refs = [...text.matchAll(/"\$ref":"([^"]*)"/g)].map((match) => match[1]);
    expect(refs.length).toBeGreaterThan(0);
    for (const ref of refs) {
      expect(ref.startsWith("#/"), ref).toBe(true);
      let node: unknown = document.validationSchema;
      for (const token of ref.slice(2).split("/")) {
        node = (node as Record<string, unknown> | undefined)?.[token];
      }
      expect(node, ref).toBeDefined();
    }
  });

  it("fails on one changed byte", () => {
    const edited = committed.replace('"keeper:a2ui/v1"', '"keeper:a2ui/v2"');
    expect(edited).not.toBe(committed);
    expect(check(edited, expected)).toEqual([
      `${CATALOG_PATH} differs from the generator's output; run bun run gen:a2ui-catalog`,
    ]);
  });

  it("fails naming Image (E01-REQ-11, INV-1)", () => {
    const edited = fixture((document) => {
      document.components.push("Image");
      schemaComponents(document).Image = { type: "object" };
    });
    const problems = check(edited, expected);
    expect(problems.join("\n")).toContain("banned entry Image");
    expect(problems.join("\n")).toContain("entry Image at /components is outside the allowlist");
  });

  it("fails naming openUrl (E01-REQ-11, INV-1)", () => {
    const edited = fixture((document) => {
      schemaFunctions(document).openUrl = { type: "object" };
    });
    expect(check(edited, expected).join("\n")).toContain(
      "banned entry openUrl at /validationSchema/functions/openUrl",
    );
  });

  it("fails naming Video and AudioPlayer as values anywhere", () => {
    const problems = scan({ ...JSON.parse(expected), extra: ["Video", { a: "AudioPlayer" }] });
    expect(problems).toContain("banned entry Video at /extra/0");
    expect(problems).toContain("banned entry AudioPlayer at /extra/1/a");
  });

  it("fails naming an entry outside the allowlist, such as Tabs", () => {
    const edited = fixture((document) => {
      const inline = (document.capabilities as { inlineCatalogs: { components: object }[] })
        .inlineCatalogs[0];
      (inline.components as Record<string, unknown>).Tabs = { type: "object" };
    });
    expect(check(edited, expected).join("\n")).toContain(
      "entry Tabs at /capabilities/inlineCatalogs/0/components is outside the allowlist",
    );
  });

  it("fails naming an input binding to a property its component lacks", () => {
    const edited = fixture((document) => {
      document.inputBindings.CheckBox = "checked";
    });
    expect(check(edited, expected).join("\n")).toContain(
      "input binding CheckBox.checked names no property of CheckBox in /validationSchema/components",
    );
  });

  it("fails when a primitive is missing", () => {
    const problems = scan(
      JSON.parse(
        fixture((document) => {
          document.components = document.components.filter((name) => name !== "List");
        }),
      ),
    );
    expect(problems).toContain("component List is missing from /components");
  });
});
