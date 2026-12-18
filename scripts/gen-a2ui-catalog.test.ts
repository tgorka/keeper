import { readFileSync } from "node:fs";
import { describe, expect, it } from "vitest";
import {
  ALLOWED_COMPONENTS,
  ALLOWED_FUNCTIONS,
  buildDocument,
  CATALOG_PATH,
  type CatalogDocument,
  check,
  closeSchema,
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

type SchemaObject = Record<string, unknown> & {
  properties: Record<string, unknown>;
  required?: string[];
};

function schemaDefs(document: CatalogDocument): Record<string, SchemaObject> {
  return (document.validationSchema as { $defs: Record<string, SchemaObject> }).$defs;
}

function component(document: CatalogDocument, name: string): SchemaObject {
  return schemaComponents(document)[name] as SchemaObject;
}

function inlineCatalog(document: CatalogDocument): {
  components: Record<string, unknown>;
  functions: Record<string, unknown>;
} {
  return (
    document.capabilities as {
      inlineCatalogs: { components: Record<string, unknown>; functions: Record<string, unknown> }[];
    }
  ).inlineCatalogs[0];
}

function problemsOf(mutate: (document: CatalogDocument) => void): string {
  return check(fixture(mutate), expected).join("\n");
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
    expect(problems).toContain("entry List is missing from /components");
  });

  describe("closes every component over the envelope (A2UI/AD-6, C2)", () => {
    it("composes $defs/ComponentCommon under unevaluatedProperties false", () => {
      const document = JSON.parse(committed) as CatalogDocument;
      for (const name of ALLOWED_COMPONENTS) {
        const schema = component(document, name);
        expect(schema.allOf, name).toEqual([{ $ref: "#/$defs/ComponentCommon" }]);
        expect(schema.unevaluatedProperties, name).toBe(false);
        for (const key of ["accessibility", "catalogId", "checks", "metadata"]) {
          expect(Object.keys(schema.properties), name).not.toContain(key);
        }
      }
      const defs = schemaDefs(document);
      expect(Object.keys(defs.ComponentCommon.properties).sort()).toEqual([
        "@accessibility",
        "@catalogId",
        "component",
        "id",
      ]);
      expect(defs.ComponentCommon.properties["@catalogId"]).toEqual({ const: "keeper:a2ui/v1" });
      expect(defs.AccessibilityAttributes.additionalProperties).toBe(false);
      expect(Object.keys(defs.AccessibilityAttributes.properties).sort()).toEqual([
        "description",
        "hidden",
        "live",
      ]);
    });

    it("fails on a component left open", () => {
      expect(
        problemsOf((document) => {
          delete component(document, "Button").unevaluatedProperties;
        }),
      ).toContain("/validationSchema/components/Button is not closed");
      expect(
        problemsOf((document) => {
          delete component(document, "Text").allOf;
        }),
      ).toContain("/validationSchema/components/Text is not closed");
    });

    it("fails on an accessibility label let back in", () => {
      expect(
        problemsOf((document) => {
          schemaDefs(document).AccessibilityAttributes.properties.label = {
            $ref: "#/$defs/DynamicString",
          };
        }),
      ).toContain("$defs/AccessibilityAttributes is not closed");
      expect(
        problemsOf((document) => {
          delete schemaDefs(document).AccessibilityAttributes.additionalProperties;
        }),
      ).toContain("$defs/AccessibilityAttributes is not closed");
    });

    it("fails on a component declaring a legacy bare accessibility", () => {
      expect(
        problemsOf((document) => {
          component(document, "Button").properties.accessibility = { type: "object" };
        }),
      ).toContain("/validationSchema/components/Button declares the envelope key accessibility");
    });

    it("fails on an envelope that grows a key", () => {
      expect(
        problemsOf((document) => {
          schemaDefs(document).ComponentCommon.properties["@metadata"] = { type: "object" };
        }),
      ).toContain("$defs/ComponentCommon declares");
    });

    it("refuses to close a schema whose component declares an envelope key", () => {
      const open = JSON.parse(JSON.stringify(buildDocument().validationSchema)) as {
        components: Record<string, SchemaObject>;
        $defs: Record<string, unknown>;
      };
      delete open.$defs.ComponentCommon;
      delete open.$defs.AccessibilityAttributes;
      open.components.Button.properties.accessibility = { type: "object" };
      expect(() => closeSchema(open as never)).toThrow(
        "component Button declares the envelope key accessibility",
      );
    });
  });

  describe("pins the input bindings (A2UI/AD-5)", () => {
    for (const name of ["TextField", "CheckBox", "ChoicePicker"]) {
      it(`fails when ${name}'s binding is dropped`, () => {
        expect(
          problemsOf((document) => {
            delete document.inputBindings[name];
          }),
        ).toContain("/inputBindings is not exactly");
      });
    }

    it("fails on a binding added beyond the pinned ones", () => {
      expect(
        problemsOf((document) => {
          document.inputBindings.Button = "label";
        }),
      ).toContain("/inputBindings is not exactly");
    });

    it("fails when a bound property is no longer required", () => {
      expect(
        problemsOf((document) => {
          const schema = component(document, "TextField");
          schema.required = (schema.required ?? []).filter((key) => key !== "value");
        }),
      ).toContain("input binding TextField.value is not required by TextField");
    });
  });

  describe("lists exactly the allowlists: a deletion fails", () => {
    it("in /functions", () => {
      expect(
        problemsOf((document) => {
          document.functions = document.functions.filter((name) => name !== "required");
        }),
      ).toContain("entry required is missing from /functions");
    });

    it("in /validationSchema/functions", () => {
      expect(
        problemsOf((document) => {
          delete schemaFunctions(document).regex;
        }),
      ).toContain("entry regex is missing from /validationSchema/functions");
    });

    it("in /validationSchema/components", () => {
      expect(
        problemsOf((document) => {
          delete schemaComponents(document).Alert;
        }),
      ).toContain("entry Alert is missing from /validationSchema/components");
    });

    it("in the inline catalog the capabilities carry", () => {
      const problems = problemsOf((document) => {
        delete inlineCatalog(document).components.Card;
        delete inlineCatalog(document).functions.email;
      });
      expect(problems).toContain(
        "entry Card is missing from /capabilities/inlineCatalogs/0/components",
      );
      expect(problems).toContain(
        "entry email is missing from /capabilities/inlineCatalogs/0/functions",
      );
    });

    it("of the system function @index", () => {
      expect(
        problemsOf((document) => {
          delete schemaDefs(document).IndexSystemFunction;
        }),
      ).toContain("system function @index has no $defs/IndexSystemFunction");
    });
  });

  describe("finds a banned name inside a $ref or a path", () => {
    it("in a $ref", () => {
      expect(
        problemsOf((document) => {
          const anyComponent = schemaDefs(document).anyComponent as { oneOf: { $ref: string }[] };
          anyComponent.oneOf.push({ $ref: "#/components/Image" });
        }),
      ).toContain(
        "banned entry Image in #/components/Image at /validationSchema/$defs/anyComponent",
      );
    });

    it("in a path", () => {
      const problems = scan({ ...JSON.parse(expected), extra: { path: "/catalog/openUrl/args" } });
      expect(problems).toContain("banned entry openUrl in /catalog/openUrl/args at /extra/path");
    });
  });
});
