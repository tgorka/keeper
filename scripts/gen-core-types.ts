#!/usr/bin/env bun
/**
 * Writes `src/lib/core/gen/modules/<module>.ts` and the stable barrel
 * `src/lib/core/gen/operations.ts`, the operation types `CoreClient` is typed with (KD/AD-2):
 * a pure function of `catalogue/modules/*.json`, the catalogue's committed per-module snapshots.
 *
 * - Each `src/lib/core/gen/modules/<module>.ts` exports `MODULE_DIGEST` (the SHA-256 of
 *   `catalogue/modules/<module>.json`), `<Module>Operations`, and the module's owned types.
 * - `src/lib/core/gen/operations.ts` is a stable barrel exporting `CoreOperations` and
 *   `CATALOGUE_MODULE_DIGESTS` (with no global `CATALOGUE_DIGEST` hash line, so editing an
 *   operation in module X touches only `catalogue/modules/X.json` and
 *   `src/lib/core/gen/modules/X.ts`).
 * - A root schema whose `title` names a ts-rs file in `src/lib/ipc/gen` imports that type instead,
 *   when the file's keys are the schema's properties (it requires every one the schema requires)
 *   plus only optional ones of its own (`A2uiBatchVm`, `GraphRiverFrameVm`, `GraphViewNodeVm`;
 *   accounts' `DomainsVm` is another type): the views read the same type the rest of the app does.
 *   Any other root schema becomes a named type, JSON Schema → TS.
 * - `$defs` become named types too, one per distinct content. A name two different contents claim
 *   takes its module's prefix (`FilesListInput`), then its operation's.
 * - Integers are `number`; a construct this does not read is `unknown`.
 *
 * `--check` (`bun run check:core-types`) writes nothing and exits 1 when any generated file differs
 * from this build by a byte (or a stale module file remains): a hand edit, or a module snapshot
 * changed without regenerating.
 *
 * Run: bun run gen:core-types
 */

import { createHash } from "node:crypto";
import { existsSync, mkdirSync, readdirSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { dirname, resolve } from "node:path";

/** The directory of per-module catalogue snapshots, from the repository root. */
export const MODULES_DIR = "catalogue/modules";
/** The ts-rs bindings a root schema may name. */
export const TWINS_DIR = "src/lib/ipc/gen";
/** The stable barrel file written, from the repository root. */
export const OUTPUT_PATH = "src/lib/core/gen/operations.ts";
/** The directory of per-module generated files, from the repository root. */
export const OUTPUT_MODULES_DIR = "src/lib/core/gen/modules";

/** A JSON Schema (2020-12) as the snapshot carries it: an object, or `true` / `false`. */
type Schema = boolean | { [key: string]: unknown };

interface SnapshotOperation {
  id: string;
  module: string;
  kind: string;
  effect: string;
  input: Schema;
  output: Schema;
}

/** The keys of a ts-rs object type: those it requires, and those it may hold. */
export interface TwinKeys {
  required: string[];
  optional: string[];
}

/** The complete output of {@link generate}: per-module files and the stable barrel. */
export interface GeneratedCatalogue {
  /** Module id → generated TypeScript source (`src/lib/core/gen/modules/<module>.ts`). */
  modules: Map<string, string>;
  /** The stable barrel (`src/lib/core/gen/operations.ts`). */
  barrel: string;
}

const IDENTIFIER = /^[A-Za-z_$][A-Za-z0-9_$]*$/;

function isObject(value: unknown): value is { [key: string]: unknown } {
  return typeof value === "object" && value !== null && !Array.isArray(value);
}

/** Canonical JSON: sorted keys, no whitespace. */
function canonical(value: unknown): string {
  if (Array.isArray(value)) {
    return `[${value.map(canonical).join(",")}]`;
  }
  if (isObject(value)) {
    return `{${Object.keys(value)
      .sort()
      .map((k) => `${JSON.stringify(k)}:${canonical(value[k])}`)
      .join(",")}}`;
  }
  return JSON.stringify(value);
}

function pascal(text: string): string {
  return text
    .split(/[^A-Za-z0-9]+/)
    .filter((part) => part.length > 0)
    .map((part) => part.charAt(0).toUpperCase() + part.slice(1))
    .join("");
}

function constUpper(text: string): string {
  return text
    .split(/[^A-Za-z0-9]+/)
    .filter((part) => part.length > 0)
    .map((part) => part.toUpperCase())
    .join("_");
}

/**
 * The top-level keys of `export type <name> = { … };` in a ts-rs file, or `null` when the type is
 * not a plain object type.
 */
export function twinKeys(source: string, name: string): TwinKeys | null {
  const text = source.replace(/\/\*[\s\S]*?\*\//g, "").replace(/\/\/[^\n]*/g, "");
  const head = new RegExp(`export type ${name}\\s*=\\s*\\{`).exec(text);
  if (head === null) {
    return null;
  }
  let depth = 1;
  let at = head.index + head[0].length;
  let segment = "";
  const segments: string[] = [];
  for (; at < text.length && depth > 0; at += 1) {
    const char = text.charAt(at);
    if (char === "{" || char === "<" || char === "(" || char === "[") {
      depth += 1;
    } else if (char === "}" || char === ">" || char === ")" || char === "]") {
      depth -= 1;
      if (depth === 0) {
        break;
      }
    }
    if (depth === 1 && char === ",") {
      segments.push(segment);
      segment = "";
    } else {
      segment += char;
    }
  }
  if (depth !== 0) {
    return null;
  }
  segments.push(segment);
  const rest = text.slice(at + 1).trim();
  if (!rest.startsWith(";") && rest !== "") {
    return null;
  }
  const keys: TwinKeys = { required: [], optional: [] };
  for (const entry of segments) {
    const trimmed = entry.trim();
    if (trimmed === "") {
      continue;
    }
    const found = /^("[^"]*"|[A-Za-z_$][A-Za-z0-9_$]*)(\?)?\s*:/.exec(trimmed);
    if (found === null) {
      return null;
    }
    const keyName = found[1]?.startsWith('"') ? JSON.parse(found[1]) : found[1];
    (found[2] === "?" ? keys.optional : keys.required).push(String(keyName));
  }
  return keys;
}

/**
 * Whether a root schema's ts-rs twin may stand for it: the twin holds every property the schema
 * names, requires every property the schema requires (a property the schema leaves optional may be
 * a required `T | null` there, as serde writes `None`), and any key of its own is optional.
 *
 * The limit: it compares the property names and their optionality, never their types. A twin is
 * the same Rust type the schema was derived from (schemars and ts-rs both read its serde
 * attributes), so a type differs only when a field's own `#[ts(type)]` or `#[schemars]` override
 * says otherwise; a consumer that must hold a call's types to the catalogue asserts them at compile
 * time, as `a2ui-core-transport.ts`'s `A2UI_CALLS_AGREE` does.
 */
export function twinMatches(schema: Schema, keys: TwinKeys): boolean {
  if (!isObject(schema) || !isObject(schema.properties)) {
    return false;
  }
  const properties = new Set(Object.keys(schema.properties));
  const required = Array.isArray(schema.required) ? schema.required.map(String) : [];
  const twinRequired = new Set(keys.required);
  const twinAll = new Set([...keys.required, ...keys.optional]);
  return (
    [...properties].every((name) => twinAll.has(name)) &&
    required.every((name) => twinRequired.has(name)) &&
    keys.required.every((name) => properties.has(name))
  );
}

/** A named type to write: its name, owner module, schema and the `$defs` its `$ref`s read. */
interface Named {
  name: string;
  ownerModule: string;
  schema: Schema;
  defs: Map<string, string>;
  description: string | undefined;
}

/** The `$defs` names reachable from `schema` within `defs`, sorted. */
function reachable(schema: unknown, defs: { [key: string]: unknown }): string[] {
  const seen = new Set<string>();
  const walk = (node: unknown) => {
    if (Array.isArray(node)) {
      node.forEach(walk);
      return;
    }
    if (!isObject(node)) {
      return;
    }
    const ref = node.$ref;
    if (typeof ref === "string" && ref.startsWith("#/$defs/")) {
      const name = ref.slice("#/$defs/".length);
      if (!seen.has(name)) {
        seen.add(name);
        walk(defs[name]);
      }
    }
    for (const [k, value] of Object.entries(node)) {
      if (k !== "$defs") {
        walk(value);
      }
    }
  };
  walk(schema);
  return [...seen].sort();
}

/** The resolved type names directly referenced via `$ref` in `schema`. */
function directRefs(schema: unknown, refs: Map<string, string>): Set<string> {
  const used = new Set<string>();
  const walk = (node: unknown) => {
    if (Array.isArray(node)) {
      node.forEach(walk);
      return;
    }
    if (!isObject(node)) {
      return;
    }
    const ref = node.$ref;
    if (typeof ref === "string" && ref.startsWith("#/$defs/")) {
      const target = refs.get(ref.slice("#/$defs/".length));
      if (target !== undefined) {
        used.add(target);
      }
    }
    for (const [k, value] of Object.entries(node)) {
      if (k !== "$defs") {
        walk(value);
      }
    }
  };
  walk(schema);
  return used;
}

/** A type's identity: its schema with every `$def` it reaches, so equal names mean equal types. */
function contentKey(schema: unknown, defs: { [key: string]: unknown }): string {
  const strip = isObject(schema)
    ? Object.fromEntries(Object.entries(schema).filter(([k]) => k !== "$defs" && k !== "$schema"))
    : schema;
  return canonical([strip, reachable(schema, defs).map((name) => [name, defs[name]])]);
}

/** One wanted name: what claims it and from where. */
interface Claim {
  name: string;
  key: string;
  module: string;
  operation: string;
}

/** Final names for every claim, resolving a clash by the module's prefix, then the operation's. */
function resolveNames(claims: Claim[], reserved: Set<string>): Map<string, string> {
  const byKey = new Map<string, string>();
  const keysOf = (name: string) => new Set(claims.filter((c) => c.name === name).map((c) => c.key));
  const taken = new Set(reserved);
  // Pass 1: names one content alone claims, and no import holds.
  for (const claim of claims) {
    if (byKey.has(claim.key)) {
      continue;
    }
    if (keysOf(claim.name).size === 1 && !reserved.has(claim.name)) {
      byKey.set(claim.key, claim.name);
      taken.add(claim.name);
    }
  }
  // Pass 2: the module's prefix, then the operation's.
  for (const claim of claims) {
    if (byKey.has(claim.key)) {
      continue;
    }
    const prefixed = `${pascal(claim.module)}${claim.name}`;
    const sameModule = claims.filter(
      (c) => c.module === claim.module && c.name === claim.name && c.key !== claim.key,
    );
    let name =
      sameModule.length === 0 && !taken.has(prefixed)
        ? prefixed
        : `${pascal(claim.operation)}${claim.name}`;
    for (let n = 2; taken.has(name); n += 1) {
      name = `${pascal(claim.operation)}${claim.name}${n}`;
    }
    byKey.set(claim.key, name);
    taken.add(name);
  }
  return byKey;
}

/** A property key as TS writes it. */
function key(name: string): string {
  return IDENTIFIER.test(name) ? name : JSON.stringify(name);
}

/** A JSDoc comment of `text` at `indent`, or nothing. */
function doc(text: unknown, indent: string): string {
  if (typeof text !== "string" || text.trim() === "") {
    return "";
  }
  const lines = text.replace(/\*\//g, "*\\/").split("\n");
  return `${indent}/**\n${lines.map((line) => `${indent} *${line === "" ? "" : ` ${line}`}`).join("\n")}\n${indent} */\n`;
}

/** Parenthesise a union or intersection used where a single type is expected. */
function atom(type: string): string {
  return /^[A-Za-z0-9_$<>,. [\]"]+$/.test(type) && !type.includes(" | ") ? type : `(${type})`;
}

/** The TS type of `schema`, its `$ref`s read through `refs` (def name → type name). */
export function tsType(schema: Schema, refs: Map<string, string>, indent = ""): string {
  if (schema === true) {
    return "unknown";
  }
  if (schema === false) {
    return "never";
  }
  if (typeof schema.$ref === "string") {
    const target = schema.$ref.startsWith("#/$defs/")
      ? refs.get(schema.$ref.slice("#/$defs/".length))
      : undefined;
    return target ?? "unknown";
  }
  if ("const" in schema) {
    return JSON.stringify(schema.const);
  }
  if (Array.isArray(schema.enum)) {
    return schema.enum.map((value) => JSON.stringify(value)).join(" | ") || "never";
  }
  for (const combinator of ["anyOf", "oneOf"] as const) {
    const branches = schema[combinator];
    if (Array.isArray(branches)) {
      const types = [...new Set(branches.map((branch) => tsType(branch as Schema, refs, indent)))];
      return types.length === 0 ? "never" : types.join(" | ");
    }
  }
  if (Array.isArray(schema.allOf)) {
    return schema.allOf.map((part) => atom(tsType(part as Schema, refs, indent))).join(" & ");
  }
  if (Array.isArray(schema.type)) {
    const types = [
      ...new Set(schema.type.map((type) => tsType({ ...schema, type }, refs, indent))),
    ];
    return types.join(" | ");
  }
  switch (schema.type) {
    case "null":
      return "null";
    case "string":
      return "string";
    case "integer":
    case "number":
      return "number";
    case "boolean":
      return "boolean";
    case "array":
      return arrayType(schema, refs, indent);
    case "object":
      return objectType(schema, refs, indent);
    default:
      return isObject(schema.properties) ? objectType(schema, refs, indent) : "unknown";
  }
}

function arrayType(
  schema: { [key: string]: unknown },
  refs: Map<string, string>,
  indent: string,
): string {
  if (Array.isArray(schema.prefixItems)) {
    const items = schema.prefixItems.map((item) => tsType(item as Schema, refs, indent));
    return `[${items.join(", ")}]`;
  }
  const items = schema.items;
  if (items === undefined) {
    return "Array<unknown>";
  }
  return `Array<${tsType(items as Schema, refs, indent)}>`;
}

function objectType(
  schema: { [key: string]: unknown },
  refs: Map<string, string>,
  indent: string,
): string {
  const properties = isObject(schema.properties) ? schema.properties : {};
  const required = new Set(Array.isArray(schema.required) ? schema.required.map(String) : []);
  const names = Object.keys(properties);
  const extra = schema.additionalProperties;
  const inner = `${indent}  `;
  const rest =
    extra === undefined || extra === true
      ? "unknown"
      : extra === false
        ? null
        : tsType(extra as Schema, refs, inner);
  if (names.length === 0) {
    return rest === null ? "Record<string, never>" : `Record<string, ${rest}>`;
  }
  const lines = names.map((name) => {
    const property = properties[name] as Schema;
    const description = isObject(property) ? property.description : undefined;
    const optional = required.has(name) ? "" : "?";
    return `${doc(description, inner)}${inner}${key(name)}${optional}: ${tsType(property, refs, inner)};`;
  });
  const body = `{\n${lines.join("\n")}\n${indent}}`;
  // Open objects keep their declared keys; a schema for the others adds an index of its own.
  return rest === null || rest === "unknown" ? body : `${body} & Record<string, ${rest}>`;
}

/** The operations of one module snapshot's text. */
function moduleOperations(module: string, text: string): SnapshotOperation[] {
  const parsed: unknown = JSON.parse(text);
  if (!isObject(parsed) || !Array.isArray(parsed.operations)) {
    throw new Error(`${MODULES_DIR}/${module}.json: no operations list`);
  }
  if (typeof parsed.module !== "string" || parsed.module !== module) {
    throw new Error(
      `${MODULES_DIR}/${module}.json: module field ${JSON.stringify(parsed.module)} does not match filename`,
    );
  }
  return parsed.operations
    .map((op) => {
      if (!isObject(op) || typeof op.id !== "string") {
        throw new Error(`${MODULES_DIR}/${module}.json: an operation with no id`);
      }
      if (!op.id.includes(".")) {
        throw new Error(
          `${MODULES_DIR}/${module}.json: operation ${JSON.stringify(op.id)} has no module prefix`,
        );
      }
      const prefix = op.id.split(".")[0];
      if (prefix !== module) {
        throw new Error(
          `${MODULES_DIR}/${module}.json: operation ${JSON.stringify(op.id)} does not belong to module ${module}`,
        );
      }
      return {
        id: op.id,
        module,
        kind: String(op.kind),
        effect: String(op.effect),
        input: (op.input ?? true) as Schema,
        output: (op.output ?? true) as Schema,
      };
    })
    .sort((a, b) => (a.id < b.id ? -1 : a.id > b.id ? 1 : 0));
}

/** Reads every `<module>.json` snapshot from `dir`, sorted by module id. */
export function readModuleSnapshots(dir: string): Map<string, string> {
  if (!existsSync(dir)) {
    throw new Error(`missing catalogue modules directory: ${dir}`);
  }
  const files = readdirSync(dir)
    .filter((name) => name.endsWith(".json"))
    .sort();
  if (files.length === 0) {
    throw new Error(`no module snapshots found in ${dir}`);
  }
  const snapshots = new Map<string, string>();
  for (const name of files) {
    const mod = name.slice(0, -".json".length);
    snapshots.set(mod, readFileSync(resolve(dir, name), "utf8"));
  }
  return snapshots;
}

/**
 * Generates per-module TypeScript files and the stable barrel from `moduleSnapshots`
 * (module id → raw JSON text) and `twins` (ts-rs file stem → source).
 */
export function generate(
  moduleSnapshots: Map<string, string>,
  twins: Map<string, string>,
): GeneratedCatalogue {
  const sortedModules = [...moduleSnapshots.keys()].sort();
  if (sortedModules.length === 0) {
    throw new Error(`${MODULES_DIR}: no module snapshots`);
  }

  const opsByModule = new Map<string, SnapshotOperation[]>();
  const digestsByModule = new Map<string, string>();
  const allOps: SnapshotOperation[] = [];
  for (const mod of sortedModules) {
    const text = moduleSnapshots.get(mod) ?? "";
    digestsByModule.set(mod, createHash("sha256").update(text).digest("hex"));
    const ops = moduleOperations(mod, text);
    opsByModule.set(mod, ops);
    allOps.push(...ops);
  }

  /** Twin name → alphabetically first module that exports it. */
  const twinOwner = new Map<string, string>();
  /** Module id → set of twin names used by its operations. */
  const moduleTwins = new Map<string, Set<string>>();
  for (const mod of sortedModules) {
    moduleTwins.set(mod, new Set());
  }

  const claims: Claim[] = [];
  /** Per operation side: the root's key (or import), and its `$defs` keys. */
  interface Side {
    rootKey: string | null;
    rootImport: string | null;
    schema: Schema;
    defKeys: Map<string, string>;
  }
  const sides = new Map<string, Side>();

  for (const op of allOps) {
    for (const which of ["input", "output"] as const) {
      const schema = op[which];
      const defs = isObject(schema) && isObject(schema.$defs) ? schema.$defs : {};
      const title = isObject(schema) && typeof schema.title === "string" ? schema.title : null;
      const twin = title === null ? undefined : twins.get(title);
      const keys = title === null || twin === undefined ? null : twinKeys(twin, title);
      const side: Side = { rootKey: null, rootImport: null, schema, defKeys: new Map() };
      if (title !== null && keys !== null && twinMatches(schema, keys)) {
        if (!twinOwner.has(title)) {
          twinOwner.set(title, op.module);
        }
        moduleTwins.get(op.module)?.add(title);
        side.rootImport = title;
      } else {
        const rawKey = contentKey(schema, defs);
        // Scope untitled schemas (e.g. `output: true`) to `op.module` so unrelated
        // modules never cross-import synthetic `<OtherMod><Op>Output` aliases.
        side.rootKey = title === null ? `${op.module}\u0000${rawKey}` : rawKey;
        claims.push({
          name: title ?? `${pascal(op.id)}${pascal(which)}`,
          key: side.rootKey,
          module: op.module,
          operation: op.id,
        });
        for (const name of reachable(schema, defs)) {
          const defKey = contentKey(defs[name], defs);
          side.defKeys.set(name, defKey);
          claims.push({ name, key: defKey, module: op.module, operation: op.id });
        }
      }
      sides.set(`${op.id}\u0000${which}`, side);
    }
  }

  const names = resolveNames(claims, new Set(twinOwner.keys()));
  const written = new Map<string, Named>();
  const typeOwner = new Map<string, string>();

  for (const op of allOps) {
    for (const which of ["input", "output"] as const) {
      const side = sides.get(`${op.id}\u0000${which}`);
      if (side === undefined || side.rootKey === null) {
        continue;
      }
      const defs = isObject(side.schema) && isObject(side.schema.$defs) ? side.schema.$defs : {};
      const refs = new Map<string, string>();
      for (const [def, defKey] of side.defKeys) {
        refs.set(def, names.get(defKey) ?? "unknown");
      }
      const add = (typeKey: string, schema: Schema) => {
        const name = names.get(typeKey);
        if (name === undefined || written.has(name)) {
          return;
        }
        written.set(name, {
          name,
          ownerModule: op.module,
          schema,
          defs: refs,
          description: isObject(schema) ? (schema.description as string | undefined) : undefined,
        });
        typeOwner.set(name, op.module);
      };
      add(side.rootKey, side.schema);
      for (const [def, defKey] of side.defKeys) {
        add(defKey, defs[def] as Schema);
      }
    }
  }

  const typeOf = (op: SnapshotOperation, which: "input" | "output"): string => {
    const side = sides.get(`${op.id}\u0000${which}`);
    if (side === undefined) {
      return "unknown";
    }
    if (side.rootImport !== null) {
      return side.rootImport;
    }
    return side.rootKey === null ? "unknown" : (names.get(side.rootKey) ?? "unknown");
  };

  const modules = new Map<string, string>();

  for (const mod of sortedModules) {
    const ops = opsByModule.get(mod) ?? [];
    const digest = digestsByModule.get(mod) ?? "";
    const usedTwins = [...(moduleTwins.get(mod) ?? new Set<string>())].sort();
    const ownedTwins = usedTwins.filter((name) => twinOwner.get(name) === mod);
    const ownedTypes = [...written.values()]
      .filter((named) => named.ownerModule === mod)
      .sort((a, b) => (a.name < b.name ? -1 : a.name > b.name ? 1 : 0));

    // Cross-module type imports needed when two modules share an identical titled schema
    // (the alphabetically first module owns and exports the type so `export type *` in the
    // barrel stays unambiguous, and later modules import it here without re-exporting).
    const crossByOwner = new Map<string, Set<string>>();
    const needType = (typeName: string) => {
      const owner = typeOwner.get(typeName);
      if (owner === undefined || owner === mod) {
        return;
      }
      let bucket = crossByOwner.get(owner);
      if (bucket === undefined) {
        bucket = new Set();
        crossByOwner.set(owner, bucket);
      }
      bucket.add(typeName);
    };
    for (const op of ops) {
      for (const which of ["input", "output"] as const) {
        const name = typeOf(op, which);
        if (!twinOwner.has(name)) {
          needType(name);
        }
      }
    }
    for (const named of ownedTypes) {
      for (const refName of directRefs(named.schema, named.defs)) {
        if (!twinOwner.has(refName)) {
          needType(refName);
        }
      }
    }

    const out: string[] = [];
    out.push(
      `// Generated by scripts/gen-core-types.ts from ${MODULES_DIR}/${mod}.json. Do not edit:`,
      "// run `bun run gen:core-types`; `bun run check:core-types` fails on any difference.",
      "",
    );
    for (const name of usedTwins) {
      out.push(`import type { ${name} } from "@/lib/ipc/gen/${name}";`);
    }
    for (const owner of [...crossByOwner.keys()].sort()) {
      const imported = [...(crossByOwner.get(owner) ?? new Set<string>())].sort();
      out.push(`import type { ${imported.join(", ")} } from "./${owner}";`);
    }
    if (usedTwins.length > 0 || crossByOwner.size > 0) {
      out.push("");
    }
    out.push(
      `/** The SHA-256 of \`${MODULES_DIR}/${mod}.json\` these types were generated from. */`,
      `export const MODULE_DIGEST = "${digest}";`,
      "",
    );
    for (const name of ownedTwins) {
      out.push(`export type { ${name} };`);
    }
    if (ownedTwins.length > 0) {
      out.push("");
    }
    for (const named of ownedTypes) {
      const strippedSchema = isObject(named.schema)
        ? Object.fromEntries(Object.entries(named.schema).filter(([k]) => k !== "description"))
        : named.schema;
      out.push(
        `${doc(named.description, "")}export type ${named.name} = ${tsType(strippedSchema, named.defs)};`,
        "",
      );
    }
    out.push(
      `/** Every \`${mod}.*\` operation of the catalogue, by id: its kind, effect, input and output. */`,
    );
    out.push(`export interface ${pascal(mod)}Operations {`);
    for (const op of ops) {
      out.push(
        `  ${JSON.stringify(op.id)}: {`,
        `    kind: ${JSON.stringify(op.kind)};`,
        `    effect: ${JSON.stringify(op.effect)};`,
        `    input: ${typeOf(op, "input")};`,
        `    output: ${typeOf(op, "output")};`,
        "  };",
      );
    }
    out.push("}", "");
    modules.set(mod, out.join("\n"));
  }

  // Stable barrel: imports each module's digest + operations interface, re-exports module types,
  // and exposes CATALOGUE_MODULE_DIGESTS and CoreOperations with NO global hash literal.
  const barrel: string[] = [
    `// Generated by scripts/gen-core-types.ts from ${MODULES_DIR}/*.json. Do not edit:`,
    "// run `bun run gen:core-types`; `bun run check:core-types` fails on any difference.",
    "",
  ];
  for (const mod of sortedModules) {
    barrel.push(
      `import { type ${pascal(mod)}Operations, MODULE_DIGEST as ${constUpper(mod)}_MODULE_DIGEST } from "./modules/${mod}";`,
    );
  }
  barrel.push("");
  for (const mod of sortedModules) {
    barrel.push(`export type * from "./modules/${mod}";`);
  }
  barrel.push(
    "",
    "// Shadow per-module `MODULE_DIGEST` constants so `export type *` stays unambiguous;",
    "// read digests from `CATALOGUE_MODULE_DIGESTS` or from `./modules/<module>` directly.",
    "export type MODULE_DIGEST = never;",
    "",
    `/** Per-module SHA-256 digests of \`${MODULES_DIR}/<module>.json\`, by module id. */`,
    "export const CATALOGUE_MODULE_DIGESTS: Readonly<Record<string, string>> = {",
  );
  for (const mod of sortedModules) {
    barrel.push(`  ${key(mod)}: ${constUpper(mod)}_MODULE_DIGEST,`);
  }
  barrel.push(
    "};",
    "",
    "/** Every operation of the catalogue, by id: its kind, effect, input and output. */",
    "export interface CoreOperations",
    `  extends ${sortedModules.map((mod) => `${pascal(mod)}Operations`).join(",\n    ")} {}`,
    "",
  );

  return { modules, barrel: barrel.join("\n") };
}

/** The ts-rs twins the module snapshots' titles name, read from `dir`. */
export function readTwins(moduleSnapshots: Map<string, string>, dir: string): Map<string, string> {
  const twins = new Map<string, string>();
  for (const [mod, text] of moduleSnapshots) {
    for (const op of moduleOperations(mod, text)) {
      for (const schema of [op.input, op.output]) {
        const title = isObject(schema) && typeof schema.title === "string" ? schema.title : null;
        if (title === null || !IDENTIFIER.test(title) || twins.has(title)) {
          continue;
        }
        const path = resolve(dir, `${title}.ts`);
        if (existsSync(path)) {
          twins.set(title, readFileSync(path, "utf8"));
        }
      }
    }
  }
  return twins;
}

/** `gen` writes the files; `--check` compares. Answers the exit code. */
export function run(args: string[], root: string): number {
  const snapshots = readModuleSnapshots(resolve(root, MODULES_DIR));
  const generated = generate(snapshots, readTwins(snapshots, resolve(root, TWINS_DIR)));
  const barrelPath = resolve(root, OUTPUT_PATH);
  const modulesDir = resolve(root, OUTPUT_MODULES_DIR);

  if (args.includes("--check")) {
    let ok = true;
    const committedBarrel = existsSync(barrelPath) ? readFileSync(barrelPath, "utf8") : null;
    if (committedBarrel !== generated.barrel) {
      console.error(
        `check:core-types: ${OUTPUT_PATH} differs from ${MODULES_DIR}: run \`bun run gen:core-types\``,
      );
      ok = false;
    }
    const expectedFiles = new Set<string>();
    for (const [mod, content] of generated.modules) {
      const file = `${mod}.ts`;
      expectedFiles.add(file);
      const path = resolve(modulesDir, file);
      const committed = existsSync(path) ? readFileSync(path, "utf8") : null;
      if (committed !== content) {
        console.error(
          `check:core-types: ${OUTPUT_MODULES_DIR}/${file} differs from ${MODULES_DIR}/${mod}.json: run \`bun run gen:core-types\``,
        );
        ok = false;
      }
    }
    if (existsSync(modulesDir)) {
      for (const existing of readdirSync(modulesDir).sort()) {
        if (!expectedFiles.has(existing)) {
          console.error(
            `check:core-types: stale file ${OUTPUT_MODULES_DIR}/${existing}: run \`bun run gen:core-types\``,
          );
          ok = false;
        }
      }
    }
    return ok ? 0 : 1;
  }

  mkdirSync(dirname(barrelPath), { recursive: true });
  mkdirSync(modulesDir, { recursive: true });
  for (const [mod, content] of generated.modules) {
    const path = resolve(modulesDir, `${mod}.ts`);
    if (!existsSync(path) || readFileSync(path, "utf8") !== content) {
      writeFileSync(path, content);
    }
  }
  for (const existing of readdirSync(modulesDir)) {
    const mod = existing.endsWith(".ts") ? existing.slice(0, -".ts".length) : null;
    if (mod === null || !generated.modules.has(mod)) {
      rmSync(resolve(modulesDir, existing), { force: true, recursive: true });
    }
  }
  if (!existsSync(barrelPath) || readFileSync(barrelPath, "utf8") !== generated.barrel) {
    writeFileSync(barrelPath, generated.barrel);
  }
  return 0;
}

if (import.meta.main) {
  process.exit(run(process.argv.slice(2), resolve(import.meta.dirname, "..")));
}
