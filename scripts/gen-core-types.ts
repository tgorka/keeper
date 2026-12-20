#!/usr/bin/env bun
/**
 * Writes `src/lib/core/gen/operations.ts`, the operation types `CoreClient` is typed with (KD/AD-2):
 * a pure function of `catalogue/snapshot.json`, the catalogue's committed snapshot.
 *
 * - `CoreOperations` maps each operation id to `{ kind, effect, input, output }`.
 * - A root schema whose `title` names a ts-rs file in `src/lib/ipc/gen` imports that type instead,
 *   when the file's keys are the schema's properties (it requires every one the schema requires)
 *   plus only optional ones of its own (`A2uiBatchVm`, `GraphRiverFrameVm`, `GraphViewNodeVm`;
 *   accounts' `DomainsVm` is another type): the views read the same type the rest of the app does.
 *   Any other root schema becomes a named type, JSON Schema → TS.
 * - `$defs` become named types too, one per distinct content. A name two different contents claim
 *   takes its module's prefix (`FilesListInput`), then its operation's.
 * - Integers are `number`; a construct this does not read is `unknown`.
 * - `CATALOGUE_DIGEST` is the snapshot's SHA-256, as `app.version`'s `snapshot_digest` says it.
 *
 * `--check` (`bun run check:core-types`) writes nothing and exits 1 when the file differs from this
 * build by a byte: a hand edit, or a snapshot changed without regenerating.
 *
 * Run: bun run gen:core-types
 */

import { createHash } from "node:crypto";
import { existsSync, mkdirSync, readFileSync, writeFileSync } from "node:fs";
import { dirname, resolve } from "node:path";

/** The snapshot read, from the repository root. */
export const SNAPSHOT_PATH = "catalogue/snapshot.json";
/** The ts-rs bindings a root schema may name. */
export const TWINS_DIR = "src/lib/ipc/gen";
/** The file written, from the repository root. */
export const OUTPUT_PATH = "src/lib/core/gen/operations.ts";

/** A JSON Schema (2020-12) as the snapshot carries it: an object, or `true` / `false`. */
type Schema = boolean | { [key: string]: unknown };

interface SnapshotOperation {
  id: string;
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
      .map((key) => `${JSON.stringify(key)}:${canonical(value[key])}`)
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
    const key = /^("[^"]*"|[A-Za-z_$][A-Za-z0-9_$]*)(\?)?\s*:/.exec(trimmed);
    if (key === null) {
      return null;
    }
    const keyName = key[1]?.startsWith('"') ? JSON.parse(key[1]) : key[1];
    (key[2] === "?" ? keys.optional : keys.required).push(String(keyName));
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

/** A named type to write: its name, its schema and the `$defs` its `$ref`s read. */
interface Named {
  name: string;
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
    for (const [key, value] of Object.entries(node)) {
      if (key !== "$defs") {
        walk(value);
      }
    }
  };
  walk(schema);
  return [...seen].sort();
}

/** A type's identity: its schema with every `$def` it reaches, so equal names mean equal types. */
function contentKey(schema: unknown, defs: { [key: string]: unknown }): string {
  const strip = isObject(schema)
    ? Object.fromEntries(
        Object.entries(schema).filter(([key]) => key !== "$defs" && key !== "$schema"),
      )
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

/** The operations of a snapshot's text. */
function operations(snapshot: string): SnapshotOperation[] {
  const parsed: unknown = JSON.parse(snapshot);
  if (!isObject(parsed) || !Array.isArray(parsed.operations)) {
    throw new Error(`${SNAPSHOT_PATH}: no operations list`);
  }
  return parsed.operations.map((op) => {
    if (!isObject(op) || typeof op.id !== "string") {
      throw new Error(`${SNAPSHOT_PATH}: an operation with no id`);
    }
    return {
      id: op.id,
      kind: String(op.kind),
      effect: String(op.effect),
      input: (op.input ?? true) as Schema,
      output: (op.output ?? true) as Schema,
    };
  });
}

/**
 * The generated file for `snapshot` (its text), with `twins` the ts-rs sources a root `title` may
 * name (file stem → source).
 */
export function generate(snapshot: string, twins: Map<string, string>): string {
  const ops = operations(snapshot);
  const digest = createHash("sha256").update(snapshot).digest("hex");
  const imports = new Map<string, string>();
  const claims: Claim[] = [];
  /** Per operation side: the root's key (or import), and its `$defs` keys. */
  interface Side {
    rootKey: string | null;
    rootImport: string | null;
    schema: Schema;
    defKeys: Map<string, string>;
  }
  const sides = new Map<string, Side>();

  for (const op of ops) {
    const module = op.id.split(".")[0] ?? op.id;
    for (const which of ["input", "output"] as const) {
      const schema = op[which];
      const defs = isObject(schema) && isObject(schema.$defs) ? schema.$defs : {};
      const title = isObject(schema) && typeof schema.title === "string" ? schema.title : null;
      const twin = title === null ? undefined : twins.get(title);
      const keys = title === null || twin === undefined ? null : twinKeys(twin, title);
      const side: Side = { rootKey: null, rootImport: null, schema, defKeys: new Map() };
      if (title !== null && keys !== null && twinMatches(schema, keys)) {
        imports.set(title, title);
        side.rootImport = title;
      } else {
        side.rootKey = contentKey(schema, defs);
        claims.push({
          name: title ?? `${pascal(op.id)}${pascal(which)}`,
          key: side.rootKey,
          module,
          operation: op.id,
        });
        for (const name of reachable(schema, defs)) {
          const defKey = contentKey(defs[name], defs);
          side.defKeys.set(name, defKey);
          claims.push({ name, key: defKey, module, operation: op.id });
        }
      }
      sides.set(`${op.id}\u0000${which}`, side);
    }
  }

  const names = resolveNames(claims, new Set(imports.keys()));
  const written = new Map<string, Named>();
  for (const op of ops) {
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
          schema,
          defs: refs,
          description: isObject(schema) ? (schema.description as string | undefined) : undefined,
        });
      };
      add(side.rootKey, side.schema);
      for (const [def, defKey] of side.defKeys) {
        add(defKey, defs[def] as Schema);
      }
    }
  }

  const out: string[] = [];
  out.push(
    "// Generated by scripts/gen-core-types.ts from catalogue/snapshot.json. Do not edit:",
    "// run `bun run gen:core-types`; `bun run check:core-types` fails on any difference.",
    "",
  );
  for (const name of [...imports.keys()].sort()) {
    out.push(`import type { ${name} } from "@/lib/ipc/gen/${name}";`);
  }
  if (imports.size > 0) {
    out.push("");
  }
  out.push(
    "/** The SHA-256 of `catalogue/snapshot.json` these types were generated from. */",
    `export const CATALOGUE_DIGEST = "${digest}";`,
    "",
  );
  for (const name of [...imports.keys()].sort()) {
    out.push(`export type { ${name} };`);
  }
  if (imports.size > 0) {
    out.push("");
  }
  for (const name of [...written.keys()].sort()) {
    const named = written.get(name);
    if (named === undefined) {
      continue;
    }
    const strippedSchema = isObject(named.schema)
      ? Object.fromEntries(Object.entries(named.schema).filter(([k]) => k !== "description"))
      : named.schema;
    out.push(
      `${doc(named.description, "")}export type ${name} = ${tsType(strippedSchema, named.defs)};`,
      "",
    );
  }
  const typeOf = (op: SnapshotOperation, which: "input" | "output") => {
    const side = sides.get(`${op.id}\u0000${which}`);
    if (side === undefined) {
      return "unknown";
    }
    if (side.rootImport !== null) {
      return side.rootImport;
    }
    return side.rootKey === null ? "unknown" : (names.get(side.rootKey) ?? "unknown");
  };
  out.push("/** Every operation of the catalogue, by id: its kind, effect, input and output. */");
  out.push("export interface CoreOperations {");
  for (const op of [...ops].sort((a, b) => (a.id < b.id ? -1 : a.id > b.id ? 1 : 0))) {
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
  return out.join("\n");
}

/** The ts-rs twins a snapshot's titles name, read from `dir`. */
export function readTwins(snapshot: string, dir: string): Map<string, string> {
  const twins = new Map<string, string>();
  for (const op of operations(snapshot)) {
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
  return twins;
}

/** `gen` writes the file; `--check` compares. Answers the exit code. */
export function run(args: string[], root: string): number {
  const snapshot = readFileSync(resolve(root, SNAPSHOT_PATH), "utf8");
  const generated = generate(snapshot, readTwins(snapshot, resolve(root, TWINS_DIR)));
  const path = resolve(root, OUTPUT_PATH);
  if (args.includes("--check")) {
    const committed = existsSync(path) ? readFileSync(path, "utf8") : null;
    if (committed !== generated) {
      console.error(
        `check:core-types: ${OUTPUT_PATH} differs from ${SNAPSHOT_PATH}: run \`bun run gen:core-types\``,
      );
      return 1;
    }
    return 0;
  }
  mkdirSync(dirname(path), { recursive: true });
  writeFileSync(path, generated);
  return 0;
}

if (import.meta.main) {
  process.exit(run(process.argv.slice(2), resolve(import.meta.dirname, "..")));
}
