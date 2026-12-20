#!/usr/bin/env bun
/**
 * Writes `syncular/a2ui-catalog-v1.json`, the one catalog file of `keeper:a2ui/v1` (A2UI/AD-7):
 * Rust's `keeper-a2ui-api` and `keeper-a2ui` read it with `include_str!`, keeper-hq's server reads
 * it from its pinned `contract/syncular/`, and the renderer implements the APIs it is built from
 * (`src/components/a2ui/catalog-api.ts`).
 *
 * The document holds the component and function names, `inputBindings`, the renderer capabilities
 * `@a2ui/web_core` emits for v1.0 (verbatim) and the catalog's self-contained validation schema,
 * which needs no second file. The schema is closed: every component composes the envelope
 * `$defs/ComponentCommon` (no `@accessibility.label`, no legacy bare `accessibility`) under
 * `unevaluatedProperties: false` (`closeSchema`).
 *
 * `--check` (`bun run check:a2ui-catalog`) writes nothing. It fails when the committed file differs
 * from this build by a byte; when the file names a component or a function outside the allowlist
 * pinned below, `Image`, `Video`, `AudioPlayer` and `openUrl` above all (INV-1), or leaves one of
 * the allowlist out; when its input bindings are not the pinned ones; and when a component schema
 * is not closed. The allowlists are pinned here, apart from `catalog-api.ts`, so that changing an
 * entry there and regenerating does not pass on its own: it is two edits a reviewer sees.
 *
 * The file carries the catalog's `digest` (E03-REQ-28): the SHA-256, lowercase hex, of the canonical
 * JSON (sorted keys, no whitespace) of its `catalogId`, `protocolVersion`, `components`,
 * `functions`, `inputBindings` and `validationSchema`. `about` and `capabilities` stay out, so a
 * prose or `@a2ui/web_core` formatting change mints no new catalog. `digests` is the history,
 * oldest first, pinned below in `CATALOG_DIGESTS`: both commands fail while the catalog's digest is
 * not its last entry, naming the digest to pin (E03-REQ-29). A definition records the digest of the
 * catalog that validated it; a keeper draws only the digests of its history (A2UI/AD-7).
 *
 * The same generator writes `syncular/a2ui-catalog-graph-v1.json`, `keeper:graph/v1` (RJ/AD-6): v1's
 * twelve primitives plus the three reference components of `graph-catalog-api.ts`, with its own
 * allowlist and its own digest history, `GRAPH_CATALOG_DIGESTS`. Every step runs per catalog spec
 * ({@link CATALOG_SPECS}); the v1 file's bytes are what they were before the graph catalog. The
 * graph file is also checked for trusted actions (E03-REQ-09): its references declare no `action`,
 * and no component or function name says open, window, save or reveal.
 *
 * Run: bun run gen:a2ui-catalog
 */

import { createHash } from "node:crypto";
import { readFileSync, writeFileSync } from "node:fs";
import {
  Catalog,
  type ComponentApi,
  type FunctionImplementation,
  MessageProcessor,
} from "@a2ui/web_core/v1_0";
import {
  KEEPER_A2UI_CATALOG_ID,
  KEEPER_A2UI_COMPONENT_APIS,
  KEEPER_A2UI_FUNCTIONS,
  KEEPER_A2UI_INPUT_BINDINGS,
  KEEPER_A2UI_PROTOCOL_VERSION,
} from "../src/components/a2ui/catalog-api";
import {
  KEEPER_GRAPH_CATALOG_ID,
  KEEPER_GRAPH_COMPONENT_APIS,
  KEEPER_GRAPH_FUNCTIONS,
  KEEPER_GRAPH_INPUT_BINDINGS,
  KEEPER_GRAPH_PROTOCOL_VERSION,
} from "../src/components/a2ui/graph-catalog-api";

/** Where the catalog file lives, from the repository root. */
export const CATALOG_PATH = "syncular/a2ui-catalog-v1.json";

/**
 * Every digest `keeper:a2ui/v1` has had, oldest first; the last is the catalog's. The first is the
 * baseline: a definition validated at it records no `catalog_digest` key (E03-REQ-31). Within v1
 * the catalog only grows (A2UI/AD-7), so every entry validates under the current catalog. A catalog
 * change appends its digest here: two edits a reviewer sees, the catalog and this line.
 */
export const CATALOG_DIGESTS: readonly string[] = [
  "45ef99fa5e5726eac4d3fcb94e8da27092cce0ca6803c837022c3806b1a6dd99",
];

/** A catalog digest: SHA-256, 64 lowercase hex characters. */
export const DIGEST_PATTERN = /^[0-9a-f]{64}$/;

/** The twelve primitives of `keeper:a2ui/v1` (A2UI/AD-7). */
export const ALLOWED_COMPONENTS: readonly string[] = [
  "Alert",
  "Badge",
  "Button",
  "Card",
  "CheckBox",
  "ChoicePicker",
  "Column",
  "Divider",
  "List",
  "Row",
  "Text",
  "TextField",
];

/** The functions a surface may call (I6). */
export const ALLOWED_FUNCTIONS: readonly string[] = [
  "@index",
  "and",
  "email",
  "formatDate",
  "formatNumber",
  "formatString",
  "length",
  "not",
  "numeric",
  "or",
  "pluralize",
  "regex",
  "required",
];

/**
 * The functions the schema declares apart from `/validationSchema/functions`: `@index` is a system
 * function, in `$defs/IndexSystemFunction`.
 */
export const SYSTEM_FUNCTIONS: Readonly<Record<string, string>> = {
  "@index": "IndexSystemFunction",
};

/**
 * Which property of each input component binds the person's value (A2UI/AD-5). Pinned here, apart
 * from `catalog-api.ts`, like the allowlists: dropping, retargeting or adding a binding is two edits.
 */
export const REQUIRED_INPUT_BINDINGS: Readonly<Record<string, string>> = {
  CheckBox: "value",
  ChoicePicker: "value",
  TextField: "value",
};

/** Never in the catalog, whatever the allowlist says. */
export const BANNED: readonly string[] = ["AudioPlayer", "Image", "Video", "openUrl"];

/**
 * The envelope keys `@a2ui/web_core` reads off a v1.0 component besides `id` and `component`. Its
 * `splitComponentEnvelope` promotes a legacy bare key (`accessibility`, …) to its `@` form, so a
 * bare key would reach the renderer past a check that names only `@accessibility.label` (C2). No
 * component may declare one, and the closed schema refuses every one.
 */
export const BARE_MIXIN_KEYS: readonly string[] = [
  "accessibility",
  "catalogId",
  "checks",
  "metadata",
];

/**
 * What a reference component's schema refuses besides the envelope's rules: any `@accessibility`, so
 * an agent's description never reaches the accessible tree of a node keeper names (INV-12).
 */
export const NO_ACCESSIBILITY = { required: ["@accessibility"] } as const;

/** The keys of the closed component envelope, `$defs/ComponentCommon`. */
export const ENVELOPE_KEYS: readonly string[] = ["id", "component", "@catalogId", "@accessibility"];

/** The accessibility attributes a component may set: never `label` (C2). */
export const ACCESSIBILITY_KEYS: readonly string[] = ["description", "live", "hidden"];

/** The envelope every component of `catalogId` composes (A2UI/AD-6, C2). */
function componentCommon(catalogId: string) {
  return {
    type: "object",
    description:
      `The ${catalogId} component envelope: \`id\`, \`component\`, \`@catalogId\` naming this catalog ` +
      "and `@accessibility` without `label` (review C2). Every component composes it under " +
      "`unevaluatedProperties: false`, so a key neither declares is refused: an unknown property, " +
      "`@metadata`, and a legacy bare `accessibility`, `metadata`, `catalogId` or `checks`, which " +
      "@a2ui/web_core would otherwise promote to its `@` form.",
    properties: {
      id: { $ref: "#/$defs/ComponentId" },
      component: { type: "string" },
      "@catalogId": { const: catalogId },
      "@accessibility": { $ref: "#/$defs/AccessibilityAttributes" },
    },
    required: ["id", "component"],
  };
}

/** `@accessibility`, closed and without `label`: a surface cannot make a control read as another. */
function accessibilityAttributes(catalogId: string) {
  return {
    type: "object",
    description:
      `Accessibility attributes of a ${catalogId} component. No \`label\`: a control reads as what ` +
      "it shows (review C2).",
    properties: {
      description: { $ref: "#/$defs/DynamicString" },
      live: { type: "string", enum: ["off", "polite", "assertive"] },
      hidden: { $ref: "#/$defs/DynamicBoolean" },
    },
    additionalProperties: false,
  };
}

type Json = null | boolean | number | string | Json[] | { [key: string]: Json };

/** The catalog document, as the generator writes it. */
export interface CatalogDocument {
  about: string;
  catalogId: string;
  protocolVersion: string;
  /** The catalog's SHA-256 ({@link catalogDigest}). */
  digest: string;
  /** Every digest of the catalog, oldest first; the last is `digest`. */
  digests: string[];
  components: string[];
  functions: string[];
  inputBindings: Record<string, string>;
  capabilities: Json;
  validationSchema: Json;
}

const ABOUT =
  "The keeper:a2ui/v1 catalog (A2UI/AD-7). Generated by scripts/gen-a2ui-catalog.ts from " +
  "src/components/a2ui/catalog-api.ts; never edited by hand. Regenerate with " +
  "`bun run gen:a2ui-catalog`; `bun run check:a2ui-catalog` fails on drift and on any entry " +
  "outside the allowlist. `capabilities` is what @a2ui/web_core's getRendererCapabilities emits " +
  "for v1.0; `validationSchema` is the catalog's self-contained, closed JSON Schema (each " +
  "component composes $defs/ComponentCommon under unevaluatedProperties false); `inputBindings` " +
  "names the property of each input component that binds the person's value (under /draft, " +
  "never /state). Within v1 the catalog changes only by addition. `digest` is the SHA-256 of the " +
  "canonical JSON (sorted keys, no whitespace) of catalogId, protocolVersion, components, " +
  "functions, inputBindings and validationSchema; `digests` is its history, oldest first, the " +
  "last being `digest`. A definition validated at a digest after the first records it.";

/**
 * Every digest `keeper:graph/v1` has had, oldest first; the last is the catalog's. A graph
 * definition always records its digest (keeper-hq validates it "at known digests"). Within v1 the
 * graph catalog only grows; a change appends its digest here.
 */
export const GRAPH_CATALOG_DIGESTS: readonly string[] = [
  "7d91c1c2a5129bd40cc7f9c329ce2e60397d5fd2dcaed635780f6308ab880102",
];

/** Where the graph catalog file lives, from the repository root. */
export const GRAPH_CATALOG_PATH = "syncular/a2ui-catalog-graph-v1.json";

/** The three reference components of `keeper:graph/v1`: node links only, no `action`. */
export const GRAPH_REFERENCES: readonly string[] = ["NodeList", "NodeRef", "PathTrail"];

/** The fifteen components of `keeper:graph/v1`: v1's twelve and the references. */
export const GRAPH_ALLOWED_COMPONENTS: readonly string[] = [
  ...ALLOWED_COMPONENTS,
  ...GRAPH_REFERENCES,
].sort();

/**
 * Words no component or function of the graph catalog may name (E03-REQ-09): nothing there opens a
 * window, saves a property or reveals hidden items. Matched case-insensitively within a name.
 */
export const TRUSTED_ACTION_WORDS: readonly string[] = ["open", "window", "save", "reveal"];

const GRAPH_ABOUT =
  "The keeper:graph/v1 catalog (RJ/AD-6). Generated by scripts/gen-a2ui-catalog.ts from " +
  "src/components/a2ui/graph-catalog-api.ts; never edited by hand. It holds every keeper:a2ui/v1 " +
  "component unchanged plus NodeRef, NodeList and PathTrail, which carry only node links " +
  "(keeper://d/<domain>/node/<id>): keeper renders their titles, kinds and paths from its replica, " +
  "so none takes a label, a title or an action. Regenerate with `bun run gen:a2ui-catalog`; " +
  "`bun run check:a2ui-catalog` fails on drift, on any entry outside the allowlist and on a " +
  "trusted action. `digest` is computed as keeper:a2ui/v1's; `digests` is its own history, " +
  "oldest first, the last being `digest`. A definition drawn from it always records its digest.";

/** One catalog the generator writes: where, from which APIs, against which pins. */
export interface CatalogSpec {
  /** The file, from the repository root. */
  path: string;
  catalogId: string;
  protocolVersion: string;
  components: readonly ComponentApi[];
  functions: readonly FunctionImplementation[];
  inputBindings: Readonly<Record<string, string>>;
  /** The pinned component allowlist. */
  allowedComponents: readonly string[];
  /** The pinned digest history, and the name it is pinned under here. */
  digests: readonly string[];
  digestsName: string;
  about: string;
  /** The reference components: no `action`, and the trusted-action check runs. */
  references: readonly string[];
}

/** `keeper:a2ui/v1`. */
export const V1_SPEC: CatalogSpec = {
  path: CATALOG_PATH,
  catalogId: KEEPER_A2UI_CATALOG_ID,
  protocolVersion: KEEPER_A2UI_PROTOCOL_VERSION,
  components: KEEPER_A2UI_COMPONENT_APIS,
  functions: KEEPER_A2UI_FUNCTIONS,
  inputBindings: KEEPER_A2UI_INPUT_BINDINGS,
  allowedComponents: ALLOWED_COMPONENTS,
  digests: CATALOG_DIGESTS,
  digestsName: "CATALOG_DIGESTS",
  about: ABOUT,
  references: [],
};

/** `keeper:graph/v1` (RJ/AD-6). */
export const GRAPH_SPEC: CatalogSpec = {
  path: GRAPH_CATALOG_PATH,
  catalogId: KEEPER_GRAPH_CATALOG_ID,
  protocolVersion: KEEPER_GRAPH_PROTOCOL_VERSION,
  components: KEEPER_GRAPH_COMPONENT_APIS,
  functions: KEEPER_GRAPH_FUNCTIONS,
  inputBindings: KEEPER_GRAPH_INPUT_BINDINGS,
  allowedComponents: GRAPH_ALLOWED_COMPONENTS,
  digests: GRAPH_CATALOG_DIGESTS,
  digestsName: "GRAPH_CATALOG_DIGESTS",
  about: GRAPH_ABOUT,
  references: GRAPH_REFERENCES,
};

/** Every catalog the generator writes and checks. */
export const CATALOG_SPECS: readonly CatalogSpec[] = [V1_SPEC, GRAPH_SPEC];

/** Builds the document of `spec` (v1 by default) from its APIs. */
export function buildDocument(spec: CatalogSpec = V1_SPEC): CatalogDocument {
  const catalog = new Catalog<ComponentApi>(
    spec.catalogId,
    spec.protocolVersion,
    [...spec.components],
    [...spec.functions],
  );
  const capabilities = new MessageProcessor([catalog]).getRendererCapabilities({
    versions: ["v1.0"],
    includeInlineCatalogs: true,
  });
  const parts = {
    catalogId: spec.catalogId,
    protocolVersion: spec.protocolVersion,
    components: [...catalog.components.keys()].sort(),
    functions: [...catalog.functions.keys()].sort(),
    inputBindings: Object.fromEntries(
      Object.entries(spec.inputBindings).sort(([a], [b]) => (a < b ? -1 : 1)),
    ),
    validationSchema: closeSchema(
      toJson(catalog.validationSchema),
      spec.catalogId,
      spec.references,
    ),
  };
  return {
    about: spec.about,
    catalogId: parts.catalogId,
    protocolVersion: parts.protocolVersion,
    digest: catalogDigest(parts),
    digests: [...spec.digests],
    components: parts.components,
    functions: parts.functions,
    inputBindings: parts.inputBindings,
    capabilities: toJson(capabilities["v1.0"]),
    validationSchema: parts.validationSchema,
  };
}

/** What the digest covers: every field but `about`, `capabilities` and the digests themselves. */
export const DIGESTED_KEYS = [
  "catalogId",
  "protocolVersion",
  "components",
  "functions",
  "inputBindings",
  "validationSchema",
] as const;

/**
 * `value` as canonical JSON: every object's keys sorted, no whitespace, scalars as
 * `JSON.stringify` writes them. The catalog holds no float, so Rust's `canonical_json` over
 * `serde_json::Value` writes the same bytes (keeper-a2ui's cross-check test).
 */
export function canonicalJson(value: unknown): string {
  if (Array.isArray(value)) {
    // As JSON.stringify: an undefined item is null.
    return `[${value.map((item) => (item === undefined ? "null" : canonicalJson(item))).join(",")}]`;
  }
  if (isObject(value)) {
    // As JSON.stringify: an undefined member is left out.
    const keys = Object.keys(value)
      .filter((key) => value[key] !== undefined)
      .sort();
    return `{${keys.map((key) => `${JSON.stringify(key)}:${canonicalJson(value[key])}`).join(",")}}`;
  }
  return JSON.stringify(value);
}

/** The catalog's digest: SHA-256, lowercase hex, of the canonical JSON of {@link DIGESTED_KEYS}. */
export function catalogDigest(document: Record<string, unknown>): string {
  const digested = Object.fromEntries(DIGESTED_KEYS.map((key) => [key, document[key]]));
  return createHash("sha256").update(canonicalJson(digested), "utf8").digest("hex");
}

/**
 * `schema` (the catalog's schema as `@a2ui/web_core` emits it, which leaves components open) with
 * every component closed: each composes `$defs/ComponentCommon` and refuses any property neither
 * declares (`unevaluatedProperties: false`). One closed file serves `keeper-a2ui`'s `jsonschema`
 * and keeper-hq's server alike.
 *
 * @throws when a component declares an envelope key itself, or when `@a2ui/web_core` starts
 *   emitting `$defs/ComponentCommon` or `$defs/AccessibilityAttributes`: either is a change a
 *   reviewer decides, not one the generator absorbs.
 */
export function closeSchema(
  schema: Json,
  catalogId: string = KEEPER_A2UI_CATALOG_ID,
  references: readonly string[] = [],
): Json {
  if (!isObject(schema) || !isObject(schema.components) || !isObject(schema.$defs)) {
    throw new Error("the catalog's validation schema has no components or $defs");
  }
  const defs = schema.$defs as Record<string, Json>;
  for (const name of ["ComponentCommon", "AccessibilityAttributes"]) {
    if (name in defs) throw new Error(`@a2ui/web_core now emits $defs/${name}; review closeSchema`);
  }
  const components: Record<string, Json> = {};
  for (const [name, component] of Object.entries(schema.components as Record<string, Json>)) {
    if (!isObject(component) || !isObject(component.properties)) {
      throw new Error(`component ${name} has no properties`);
    }
    for (const key of Object.keys(component.properties)) {
      if (BARE_MIXIN_KEYS.includes(key) || (key.startsWith("@") && key !== "@checks")) {
        throw new Error(`component ${name} declares the envelope key ${key}`);
      }
    }
    components[name] = {
      ...component,
      allOf: [{ $ref: "#/$defs/ComponentCommon" }],
      unevaluatedProperties: false,
      // A reference shows only what keeper resolves: no agent text reaches its accessible
      // description either (Neon review).
      ...(references.includes(name) ? { not: NO_ACCESSIBILITY } : {}),
    };
  }
  return {
    ...schema,
    components,
    $defs: {
      ...defs,
      ComponentCommon: componentCommon(catalogId),
      AccessibilityAttributes: accessibilityAttributes(catalogId),
    },
  };
}

/** The file's bytes for `document`. */
export function render(document: CatalogDocument): string {
  return `${JSON.stringify(document, null, 2)}\n`;
}

function toJson(value: unknown): Json {
  return JSON.parse(JSON.stringify(value)) as Json;
}

function isObject(value: unknown): value is Record<string, unknown> {
  return typeof value === "object" && value !== null && !Array.isArray(value);
}

/** The names a catalog section lists: a map's keys, or a list's names or `name` fields. */
function names(section: unknown): string[] {
  if (Array.isArray(section)) {
    return section.map((entry) =>
      typeof entry === "string" ? entry : isObject(entry) ? String(entry.name) : String(entry),
    );
  }
  return isObject(section) ? Object.keys(section) : [];
}

/** Whether `actual` holds exactly the names of `expected`, in any order. */
function sameNames(actual: readonly string[], expected: readonly string[]): boolean {
  const a = [...actual].sort();
  const b = [...expected].sort();
  return a.length === b.length && a.every((name, i) => name === b[i]);
}

/**
 * What is wrong with the file's entries: a banned name anywhere as a key, a value or a segment of a
 * `$ref` or path string; a section that lists components or functions other than exactly the
 * allowlist; input bindings other than the pinned ones; and a component schema that is not closed
 * over the envelope.
 */
export function scan(document: unknown, spec: CatalogSpec = V1_SPEC): string[] {
  const problems = new Set<string>();
  const banned = new Set(BANNED);
  const walk = (node: unknown, at: string) => {
    if (typeof node === "string") {
      if (banned.has(node)) {
        problems.add(`banned entry ${node} at ${at || "/"}`);
      } else {
        for (const segment of node.split(/[/#]/)) {
          if (banned.has(segment))
            problems.add(`banned entry ${segment} in ${node} at ${at || "/"}`);
        }
      }
    } else if (Array.isArray(node)) {
      node.forEach((child, i) => {
        walk(child, `${at}/${i}`);
      });
    } else if (isObject(node)) {
      for (const [key, child] of Object.entries(node)) {
        if (banned.has(key)) problems.add(`banned entry ${key} at ${at}/${key}`);
        walk(child, `${at}/${key}`);
      }
    }
  };
  walk(document, "");
  if (!isObject(document)) {
    problems.add("the catalog file is not a JSON object");
    return [...problems];
  }
  const schemaFunctions = ALLOWED_FUNCTIONS.filter((name) => !(name in SYSTEM_FUNCTIONS));
  // Each section lists exactly its allowlist: an entry outside it fails, and so does a deletion.
  const sections: [string, unknown, readonly string[]][] = [
    ["/components", document.components, spec.allowedComponents],
    ["/functions", document.functions, ALLOWED_FUNCTIONS],
  ];
  const schema = document.validationSchema;
  if (isObject(schema)) {
    sections.push(["/validationSchema/components", schema.components, spec.allowedComponents]);
    sections.push(["/validationSchema/functions", schema.functions, schemaFunctions]);
  } else {
    problems.add("/validationSchema is not an object");
  }
  const capabilities = document.capabilities;
  const inline = isObject(capabilities) ? capabilities.inlineCatalogs : undefined;
  if (Array.isArray(inline)) {
    inline.forEach((catalog, i) => {
      if (!isObject(catalog)) return;
      const at = `/capabilities/inlineCatalogs/${i}`;
      sections.push([`${at}/components`, catalog.components, spec.allowedComponents]);
      sections.push([`${at}/functions`, catalog.functions, schemaFunctions]);
    });
  }
  for (const [at, section, allowed] of sections) {
    const listed = names(section);
    for (const name of listed) {
      if (!allowed.includes(name)) problems.add(`entry ${name} at ${at} is outside the allowlist`);
    }
    for (const name of allowed) {
      if (!listed.includes(name)) problems.add(`entry ${name} is missing from ${at}`);
    }
  }
  const defs = isObject(schema) && isObject(schema.$defs) ? schema.$defs : {};
  for (const [name, def] of Object.entries(SYSTEM_FUNCTIONS)) {
    if (!isObject(defs[def])) problems.add(`system function ${name} has no $defs/${def}`);
  }

  const schemaComponents = isObject(schema) && isObject(schema.components) ? schema.components : {};
  const bindings = isObject(document.inputBindings) ? document.inputBindings : {};
  if (
    !sameNames(Object.keys(bindings), Object.keys(REQUIRED_INPUT_BINDINGS)) ||
    Object.entries(REQUIRED_INPUT_BINDINGS).some(([c, p]) => bindings[c] !== p)
  ) {
    problems.add(
      `/inputBindings is not exactly ${JSON.stringify(REQUIRED_INPUT_BINDINGS)}: ${JSON.stringify(bindings)}`,
    );
  }
  for (const [component, property] of Object.entries(bindings)) {
    const definition = schemaComponents[component];
    const properties = isObject(definition) ? definition.properties : undefined;
    const required = isObject(definition) ? definition.required : undefined;
    if (typeof property !== "string" || !isObject(properties) || !(property in properties)) {
      problems.add(
        `input binding ${component}.${String(property)} names no property of ${component} in /validationSchema/components`,
      );
    } else if (!Array.isArray(required) || !required.includes(property)) {
      problems.add(
        `input binding ${component}.${property} is not required by ${component} in /validationSchema/components`,
      );
    }
  }

  for (const problem of envelopeProblems(defs, schemaComponents, spec.catalogId)) {
    problems.add(problem);
  }
  if (spec.references.length > 0) {
    for (const problem of trustedActionProblems(document, schemaComponents, spec)) {
      problems.add(problem);
    }
  }
  for (const problem of digestProblems(document, spec)) problems.add(problem);
  return [...problems];
}

/**
 * What would let the graph catalog carry a trusted action (E03-REQ-09): a reference component that
 * declares an `action`, a `label` or a `title`, or admits `@accessibility` (or misses from the
 * schema: keeper renders what a reference shows, INV-12), and a component or function whose name says
 * open, window, save or reveal (`openUrl` among them).
 */
export function trustedActionProblems(
  document: Record<string, unknown>,
  schemaComponents: Record<string, unknown>,
  spec: CatalogSpec,
): string[] {
  const problems: string[] = [];
  for (const name of spec.references) {
    const definition = schemaComponents[name];
    const properties = isObject(definition) ? definition.properties : undefined;
    if (!isObject(properties)) {
      problems.push(`reference ${name} has no schema in /validationSchema/components`);
    } else {
      if ("action" in properties) problems.push(`reference ${name} declares an action`);
      if (
        !isObject(definition) ||
        JSON.stringify(definition.not) !== JSON.stringify(NO_ACCESSIBILITY)
      ) {
        problems.push(`reference ${name} does not refuse @accessibility`);
      }
      for (const key of ["label", "title"]) {
        if (key in properties) problems.push(`reference ${name} declares an agent ${key}`);
      }
    }
  }
  const named = [...names(document.components), ...names(document.functions)];
  for (const name of named) {
    const lower = name.toLowerCase();
    if (TRUSTED_ACTION_WORDS.some((word) => lower.includes(word))) {
      problems.push(`${name} names a trusted action (open, window, save or reveal)`);
    }
  }
  return problems;
}

/**
 * What is wrong with the file's `digest` and `digests` (E03-REQ-28, E03-REQ-29): a digest that is
 * not 64 lowercase hex or not the catalog's own, a history that is not a list of such digests, that
 * repeats one, or whose last entry is not the digest.
 */
export function digestProblems(
  document: Record<string, unknown>,
  spec: CatalogSpec = V1_SPEC,
): string[] {
  const problems: string[] = [];
  const actual = catalogDigest(document);
  const digest = document.digest;
  if (typeof digest !== "string" || !DIGEST_PATTERN.test(digest)) {
    problems.push(`/digest is not 64 lowercase hex characters: ${JSON.stringify(digest)}`);
  } else if (digest !== actual) {
    problems.push(`/digest ${digest} is not the catalog's SHA-256 ${actual}`);
  }
  const digests = document.digests;
  if (!Array.isArray(digests) || digests.length === 0) {
    problems.push("/digests is not a non-empty list of digests");
    return problems;
  }
  digests.forEach((entry, i) => {
    if (typeof entry !== "string" || !DIGEST_PATTERN.test(entry)) {
      problems.push(`/digests/${i} is not 64 lowercase hex characters: ${JSON.stringify(entry)}`);
    } else if (digests.indexOf(entry) !== i) {
      problems.push(`/digests/${i} repeats ${entry}`);
    }
  });
  if (digests[digests.length - 1] !== actual) {
    problems.push(
      `/digests does not end with the catalog's digest: pin ${actual} as the last entry of ${spec.digestsName} in scripts/gen-a2ui-catalog.ts`,
    );
  }
  return problems;
}

/** What keeps a component schema from being closed over the envelope (A2UI/AD-6, C2). */
function envelopeProblems(
  defs: Record<string, unknown>,
  components: Record<string, unknown>,
  catalogId: string,
): string[] {
  const problems: string[] = [];
  const common = defs.ComponentCommon;
  const commonProperties = isObject(common) && isObject(common.properties) ? common.properties : {};
  if (!sameNames(Object.keys(commonProperties), ENVELOPE_KEYS)) {
    problems.push(
      `$defs/ComponentCommon declares ${JSON.stringify(Object.keys(commonProperties))}, not exactly ${JSON.stringify(ENVELOPE_KEYS)}`,
    );
  }
  const declared = commonProperties["@catalogId"];
  if (!isObject(declared) || declared.const !== catalogId) {
    problems.push(`$defs/ComponentCommon's @catalogId is not the constant ${catalogId}`);
  }
  const accessibility = defs.AccessibilityAttributes;
  const accessibilityProperties =
    isObject(accessibility) && isObject(accessibility.properties) ? accessibility.properties : {};
  if (
    !isObject(accessibility) ||
    accessibility.additionalProperties !== false ||
    !sameNames(Object.keys(accessibilityProperties), ACCESSIBILITY_KEYS)
  ) {
    problems.push(
      `$defs/AccessibilityAttributes is not closed over exactly ${JSON.stringify(ACCESSIBILITY_KEYS)} (no label, C2)`,
    );
  }
  for (const [name, component] of Object.entries(components)) {
    const at = `/validationSchema/components/${name}`;
    if (!isObject(component)) continue;
    const allOf = component.allOf;
    const composes =
      Array.isArray(allOf) &&
      allOf.some((part) => isObject(part) && part.$ref === "#/$defs/ComponentCommon");
    if (!composes || component.unevaluatedProperties !== false) {
      problems.push(
        `${at} is not closed: it needs allOf $defs/ComponentCommon and unevaluatedProperties false`,
      );
    }
    const properties = isObject(component.properties) ? Object.keys(component.properties) : [];
    for (const key of properties) {
      if (BARE_MIXIN_KEYS.includes(key) || (key.startsWith("@") && key !== "@checks")) {
        problems.push(`${at} declares the envelope key ${key}`);
      }
    }
  }
  return problems;
}

/** Every problem of the committed `text` of `spec`'s file against the build's `expected` bytes. */
export function check(text: string, expected: string, spec: CatalogSpec = V1_SPEC): string[] {
  const problems: string[] = [];
  if (text !== expected) {
    problems.push(`${spec.path} differs from the generator's output; run bun run gen:a2ui-catalog`);
  }
  let document: unknown;
  try {
    document = JSON.parse(text);
  } catch {
    return [...problems, `${spec.path} is not JSON`];
  }
  return [...problems, ...scan(document, spec)];
}

function main(argv: readonly string[]) {
  const checking = argv.includes("--check");
  const command = checking ? "check:a2ui-catalog" : "gen:a2ui-catalog";
  let failed = false;
  for (const spec of CATALOG_SPECS) {
    const expected = render(buildDocument(spec));
    const generated = scan(JSON.parse(expected), spec);
    if (generated.length > 0) {
      console.error(
        `${command}: the APIs build a ${spec.catalogId} catalog the check refuses:\n${generated.join("\n")}`,
      );
      failed = true;
      continue;
    }
    if (!checking) {
      writeFileSync(spec.path, expected);
      console.log(`wrote ${spec.path}`);
      continue;
    }
    let text: string;
    try {
      text = readFileSync(spec.path, "utf8");
    } catch {
      console.error(`check:a2ui-catalog: ${spec.path} is missing`);
      failed = true;
      continue;
    }
    const problems = check(text, expected, spec);
    if (problems.length > 0) {
      console.error(`check:a2ui-catalog:\n${problems.join("\n")}`);
      failed = true;
      continue;
    }
    console.log(
      `check:a2ui-catalog passed for ${spec.catalogId} (${spec.allowedComponents.length} components, ${ALLOWED_FUNCTIONS.length} functions)`,
    );
  }
  if (failed) process.exit(1);
}

if (import.meta.main) {
  main(process.argv.slice(2));
}
