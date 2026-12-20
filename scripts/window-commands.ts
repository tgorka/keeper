/**
 * Which of keeper's own commands a window's page can invoke (journey E02 S4 security re-check M2,
 * round 3): every module its entry reaches — real `import`/`export … from` declarations (type-only
 * ones left out) and dynamic `import("…")`, resolved for `@/` and relative paths, read with the
 * TypeScript compiler API so nothing in a comment or a string counts.
 *
 * A command is the string-literal first argument of a call to a *dispatcher*: Tauri's `invoke`
 * (however it is imported or aliased) and every function that passes its own first parameter on to
 * a dispatcher as the first argument — found by a fixpoint, so `client.ts`' `invoke`, `subscribe`
 * and `subscribeWithStringId` are found as what they are, not listed by hand. A module that calls
 * a function `client.ts` exports gets that function's commands, transitively. A dispatcher call
 * whose command is not a string literal (or a conditional of two) is UNRESOLVED and reported, and
 * the test fails on it: a command this walk cannot name is a command no allowlist can be checked
 * against.
 *
 * `window_gate.rs` grants each non-main window an explicit list that must be a subset of what this
 * finds for its entry; `src/test/window-commands.test.ts` holds them.
 */
import { existsSync, readFileSync } from "node:fs";
import { dirname, join, relative, resolve } from "node:path";
import ts from "typescript";

const ROOT = resolve(import.meta.dirname, "..");
const SRC = join(ROOT, "src");
const TAURI_CORE = "@tauri-apps/api/core";
const CLIENT = join(SRC, "lib/ipc/client.ts");

export interface WindowCommands {
  /** The app commands the page can invoke. */
  commands: Set<string>;
  /** Dispatcher calls whose command could not be named: `file:line`. */
  unresolved: string[];
}

interface Module {
  file: string;
  source: ts.SourceFile;
  /** Local name → (resolved module or package, exported name). */
  imports: Map<string, { from: string; name: string }>;
  /** Local names bound to a whole module (`import * as ns`). */
  namespaces: Map<string, string>;
  /** Modules this one loads, statically or dynamically. */
  edges: string[];
  /** Top-level functions by name. */
  functions: Map<string, ts.FunctionLikeDeclaration>;
  /** Exported name → local name. */
  exports: Map<string, string>;
  /** Modules re-exported whole (`export * from`). */
  stars: string[];
  /** Functions bound from a dynamic import (`const { f } = await import(…)`). */
  bound: { from: string; name: string }[];
  /** Local modules imported dynamically as a whole (`const m = await import(…)`). */
  wholeDynamic: string[];
  /** Ways this module reaches the client or Tauri's core that the walk cannot follow. */
  blind: string[];
}

const cache = new Map<string, Module>();

function resolveSpecifier(from: string, spec: string): string {
  let base: string;
  if (spec.startsWith("@/")) base = join(SRC, spec.slice(2));
  else if (spec.startsWith(".")) base = resolve(dirname(from), spec);
  else return spec;
  for (const candidate of [
    base,
    `${base}.ts`,
    `${base}.tsx`,
    join(base, "index.ts"),
    join(base, "index.tsx"),
  ]) {
    if (existsSync(candidate) && /\.(ts|tsx)$/.test(candidate)) return candidate;
  }
  return spec;
}

const isLocal = (spec: string) => spec.startsWith("/") && /\.(ts|tsx)$/.test(spec);

function load(file: string): Module {
  const cached = cache.get(file);
  if (cached !== undefined) return cached;
  const text = readFileSync(file, "utf8");
  const source = ts.createSourceFile(
    file,
    text,
    ts.ScriptTarget.Latest,
    true,
    file.endsWith(".tsx") ? ts.ScriptKind.TSX : ts.ScriptKind.TS,
  );
  const module: Module = {
    file,
    source,
    imports: new Map(),
    namespaces: new Map(),
    edges: [],
    functions: new Map(),
    exports: new Map(),
    stars: [],
    bound: [],
    wholeDynamic: [],
    blind: [],
  };
  /** Whether `from` is the IPC client or Tauri's core: a module the walk reads call by call. */
  const opaque = (from: string) => from === CLIENT || from === TAURI_CORE;
  const where = (node: ts.Node) =>
    `${relative(ROOT, file)}:${source.getLineAndCharacterOfPosition(node.getStart()).line + 1}`;
  for (const statement of source.statements) {
    if (ts.isImportDeclaration(statement) && ts.isStringLiteral(statement.moduleSpecifier)) {
      const clause = statement.importClause;
      const from = resolveSpecifier(file, statement.moduleSpecifier.text);
      if (clause?.isTypeOnly) continue;
      let value = clause === undefined; // a side-effect import loads the module
      if (clause?.name !== undefined) {
        value = true;
        module.imports.set(clause.name.text, { from, name: "default" });
      }
      const bindings = clause?.namedBindings;
      if (bindings !== undefined && ts.isNamespaceImport(bindings)) {
        value = true;
        module.namespaces.set(bindings.name.text, from);
      } else if (bindings !== undefined) {
        for (const element of bindings.elements) {
          if (element.isTypeOnly) continue;
          value = true;
          module.imports.set(element.name.text, {
            from,
            name: (element.propertyName ?? element.name).text,
          });
        }
      }
      if (value && isLocal(from)) module.edges.push(from);
    } else if (ts.isExportDeclaration(statement)) {
      if (statement.isTypeOnly) continue;
      const spec = statement.moduleSpecifier;
      if (spec !== undefined && ts.isStringLiteral(spec)) {
        const from = resolveSpecifier(file, spec.text);
        if (isLocal(from)) module.edges.push(from);
        const clause = statement.exportClause;
        if (clause === undefined) {
          // `export * from`: a name asked of this module may be one of `from`'s.
          module.stars.push(from);
        } else if (ts.isNamespaceExport(clause)) {
          // `export * as ns from`: followed as a whole module when local; the client or Tauri's
          // core behind a namespace the walk does not track is a blind spot.
          if (opaque(from)) module.blind.push(where(statement));
          else if (isLocal(from)) module.wholeDynamic.push(from);
        } else if (ts.isNamedExports(clause)) {
          for (const element of clause.elements) {
            if (element.isTypeOnly) continue;
            const local = `__reexport_${element.name.text}`;
            module.imports.set(local, { from, name: (element.propertyName ?? element.name).text });
            module.exports.set(element.name.text, local);
          }
        }
      } else if (
        statement.exportClause !== undefined &&
        ts.isNamedExports(statement.exportClause)
      ) {
        for (const element of statement.exportClause.elements) {
          module.exports.set(element.name.text, (element.propertyName ?? element.name).text);
        }
      }
    } else if (ts.isFunctionDeclaration(statement) && statement.name !== undefined) {
      module.functions.set(statement.name.text, statement);
      if (statement.modifiers?.some((m) => m.kind === ts.SyntaxKind.ExportKeyword)) {
        module.exports.set(statement.name.text, statement.name.text);
      }
    } else if (ts.isVariableStatement(statement)) {
      const exported = statement.modifiers?.some((m) => m.kind === ts.SyntaxKind.ExportKeyword);
      for (const declaration of statement.declarationList.declarations) {
        const init = declaration.initializer;
        if (!ts.isIdentifier(declaration.name) || init === undefined) continue;
        if (ts.isArrowFunction(init) || ts.isFunctionExpression(init)) {
          module.functions.set(declaration.name.text, init);
        }
        if (exported) module.exports.set(declaration.name.text, declaration.name.text);
      }
    }
  }
  const dynamic = (node: ts.Node): void => {
    if (ts.isCallExpression(node) && node.expression.kind === ts.SyntaxKind.ImportKeyword) {
      const first = node.arguments[0];
      if (first === undefined || !ts.isStringLiteralLike(first)) {
        // A computed import: the walk cannot say what it loads.
        module.blind.push(where(node));
      } else {
        const from = resolveSpecifier(file, first.text);
        if (isLocal(from) && from !== CLIENT) module.edges.push(from);
        if (opaque(from) || isLocal(from)) bindDynamic(node, from);
      }
    }
    ts.forEachChild(node, dynamic);
  };
  /**
   * A dynamic import, bound: `const { a, b } = await import(…)` of a local module (the client
   * included) binds its names, followed as called; Tauri's core so bound, or the client or core
   * imported any other way, is a blind spot, reported; any other local module imported whole is
   * read for every function it exports, re-exports included.
   */
  const bindDynamic = (call: ts.CallExpression, from: string): void => {
    const awaited = call.parent;
    const declaration =
      awaited !== undefined && ts.isAwaitExpression(awaited) ? awaited.parent : null;
    if (
      from !== TAURI_CORE &&
      declaration !== null &&
      ts.isVariableDeclaration(declaration) &&
      ts.isObjectBindingPattern(declaration.name)
    ) {
      for (const element of declaration.name.elements) {
        const name = element.propertyName ?? element.name;
        if (!ts.isIdentifier(name) || element.dotDotDotToken !== undefined) {
          module.blind.push(where(element));
          continue;
        }
        module.bound.push({ from, name: name.text });
      }
      return;
    }
    if (opaque(from)) module.blind.push(where(call));
    else module.wholeDynamic.push(from);
  };
  dynamic(source);
  cache.set(file, module);
  return module;
}

/** A function, named by its module and local name. */
type FnKey = string;
const key = (file: string, name: string): FnKey => `${file}#${name}`;

/** What a callee identifier in `module` names: a function of some module, or Tauri's `invoke`. */
function calleeOf(
  module: Module,
  expression: ts.Expression,
): { kind: "tauri" } | { kind: "fn"; key: FnKey } | null {
  if (ts.isIdentifier(expression)) {
    const name = expression.text;
    if (module.functions.has(name)) return { kind: "fn", key: key(module.file, name) };
    const imported = module.imports.get(name);
    if (imported === undefined) return null;
    if (imported.from === TAURI_CORE) return imported.name === "invoke" ? { kind: "tauri" } : null;
    if (!isLocal(imported.from)) return null;
    return exportedFn(imported.from, imported.name);
  }
  if (ts.isPropertyAccessExpression(expression) && ts.isIdentifier(expression.expression)) {
    const ns = module.namespaces.get(expression.expression.text);
    if (ns === undefined) return null;
    if (ns === TAURI_CORE) return expression.name.text === "invoke" ? { kind: "tauri" } : null;
    if (!isLocal(ns)) return null;
    return exportedFn(ns, expression.name.text);
  }
  return null;
}

/** The function module `file` exports as `name`, through re-exports. */
function exportedFn(
  file: string,
  name: string,
  seen = new Set<string>(),
): { kind: "tauri" } | { kind: "fn"; key: FnKey } | null {
  const id = `${file}#${name}`;
  if (seen.has(id)) return null;
  seen.add(id);
  const module = load(file);
  const local = module.exports.get(name) ?? (module.functions.has(name) ? name : undefined);
  if (local === undefined) {
    // `export * from`: the first star module that exports it.
    for (const star of module.stars) {
      if (star === TAURI_CORE) {
        if (name === "invoke") return { kind: "tauri" };
        continue;
      }
      if (!isLocal(star)) continue;
      const found = exportedFn(star, name, seen);
      if (found !== null) return found;
    }
    return null;
  }
  if (module.functions.has(local)) return { kind: "fn", key: key(file, local) };
  const imported = module.imports.get(local);
  if (imported === undefined) return null;
  if (imported.from === TAURI_CORE) return imported.name === "invoke" ? { kind: "tauri" } : null;
  if (!isLocal(imported.from)) return null;
  return exportedFn(imported.from, imported.name, seen);
}

/**
 * Every function module `file` exports, its `export * from` re-exports included: what a page
 * holding the module whole (a namespace passed on, a whole dynamic import) can call.
 */
function allExported(
  file: string,
  seen = new Set<string>(),
): ({ kind: "tauri" } | { kind: "fn"; key: FnKey })[] {
  if (seen.has(file)) return [];
  seen.add(file);
  const module = load(file);
  const out: ({ kind: "tauri" } | { kind: "fn"; key: FnKey })[] = [];
  for (const name of module.exports.keys()) {
    const fn = exportedFn(file, name);
    if (fn !== null) out.push(fn);
  }
  for (const star of module.stars) {
    if (star === TAURI_CORE) out.push({ kind: "tauri" });
    else if (isLocal(star)) out.push(...allExported(star, seen));
  }
  return out;
}

/** The string literals an expression names: a literal, or a conditional of two. */
function literals(expression: ts.Expression): string[] | null {
  let node = expression;
  while (ts.isParenthesizedExpression(node) || ts.isAsExpression(node)) node = node.expression;
  if (ts.isStringLiteralLike(node)) return [node.text];
  if (ts.isConditionalExpression(node)) {
    const a = literals(node.whenTrue);
    const b = literals(node.whenFalse);
    return a === null || b === null ? null : [...a, ...b];
  }
  return null;
}

interface FnFacts {
  /** Commands its body dispatches by literal, and through the functions it calls. */
  commands: Set<string>;
  /** Functions it calls. */
  calls: Set<FnKey>;
  /** Calls whose command it cannot name: `file:line`. */
  unresolved: string[];
  /** Whether it passes its own first parameter on as a command: a dispatcher. */
  forwards: boolean;
}

const dispatchers = new Set<string>(); // FnKeys
const facts = new Map<FnKey, FnFacts>();

function fnNode(fn: FnKey): { module: Module; node: ts.FunctionLikeDeclaration } {
  const [file, name] = fn.split("#");
  const module = load(file);
  const node = module.functions.get(name);
  if (node === undefined) throw new Error(`no function ${fn}`);
  return { module, node };
}

/** Read `scope` (a function body, or a module's top level) of `module`. */
function scan(module: Module, scope: ts.Node, firstParam: string | null): FnFacts {
  const out: FnFacts = { commands: new Set(), calls: new Set(), unresolved: [], forwards: false };
  const visit = (node: ts.Node): void => {
    // A nested function is its own scope only when it is a top-level one; inner closures count.
    if (ts.isCallExpression(node)) {
      const callee = calleeOf(module, node.expression);
      if (callee !== null) {
        const isDispatcher = callee.kind === "tauri" || dispatchers.has(callee.key);
        if (callee.kind === "fn") out.calls.add(callee.key);
        if (isDispatcher) {
          const first = node.arguments[0];
          const named = first === undefined ? null : literals(first);
          if (named !== null) for (const command of named) out.commands.add(command);
          else if (first !== undefined && ts.isIdentifier(first) && first.text === firstParam) {
            out.forwards = true;
          } else {
            const line = module.source.getLineAndCharacterOfPosition(node.getStart()).line + 1;
            out.unresolved.push(`${relative(ROOT, module.file)}:${line}`);
          }
        }
      }
    } else if (
      ts.isPropertyAccessExpression(node) &&
      !(ts.isCallExpression(node.parent) && node.parent.expression === node) &&
      ts.isIdentifier(node.expression) &&
      module.namespaces.has(node.expression.text)
    ) {
      const callee = calleeOf(module, node);
      if (callee?.kind === "fn" && !dispatchers.has(callee.key)) out.calls.add(callee.key);
      else if (callee !== null) {
        const line = module.source.getLineAndCharacterOfPosition(node.getStart()).line + 1;
        out.unresolved.push(`${relative(ROOT, module.file)}:${line}`);
      }
    } else if (ts.isIdentifier(node) && isValueReference(node)) {
      // A function passed on as a value (`openWindow: journeyOpenWindow`) may be called by whoever
      // holds it: it counts as called here. A dispatcher passed on as a value cannot be followed to
      // a command, and is unresolved; a namespace used whole counts as every function it exports.
      const callee = calleeOf(module, node);
      if (callee !== null) {
        if (callee.kind === "fn" && !dispatchers.has(callee.key)) out.calls.add(callee.key);
        else {
          const line = module.source.getLineAndCharacterOfPosition(node.getStart()).line + 1;
          out.unresolved.push(`${relative(ROOT, module.file)}:${line}`);
        }
      } else {
        const ns = module.namespaces.get(node.text);
        if (ns === TAURI_CORE) {
          // Tauri's core handed on whole: its `invoke` may be called anywhere.
          const line = module.source.getLineAndCharacterOfPosition(node.getStart()).line + 1;
          out.unresolved.push(`${relative(ROOT, module.file)}:${line}`);
        } else if (ns !== undefined && isLocal(ns)) {
          // A module handed on whole: every function it exports may be called; a dispatcher among
          // them (Tauri's `invoke`, the client's `invoke`) cannot be followed to a command.
          for (const fn of allExported(ns)) {
            if (fn.kind === "fn" && !dispatchers.has(fn.key)) out.calls.add(fn.key);
            else {
              const line = module.source.getLineAndCharacterOfPosition(node.getStart()).line + 1;
              out.unresolved.push(`${relative(ROOT, module.file)}:${line}`);
            }
          }
        }
      }
    }
    ts.forEachChild(node, visit);
  };
  visit(scope);
  return out;
}

/** Whether `node` is an identifier read as a value: not a name being declared, imported, a
 *  property's key, a member after a dot, or a direct callee (calls are handled as calls). */
function isValueReference(node: ts.Identifier): boolean {
  const parent = node.parent;
  if (parent === undefined) return false;
  if (ts.isCallExpression(parent) && parent.expression === node) return false;
  if (ts.isPropertyAccessExpression(parent)) {
    if (parent.name === node) return false;
    // `ns.fn` is resolved through the member when it is called or passed; the bare namespace is not.
    if (parent.expression === node) return false;
  }
  if (
    ts.isImportSpecifier(parent) ||
    ts.isImportClause(parent) ||
    ts.isNamespaceImport(parent) ||
    ts.isExportSpecifier(parent) ||
    ts.isImportEqualsDeclaration(parent)
  ) {
    return false;
  }
  if (
    (ts.isPropertyAssignment(parent) ||
      ts.isPropertyDeclaration(parent) ||
      ts.isPropertySignature(parent) ||
      ts.isMethodDeclaration(parent) ||
      ts.isMethodSignature(parent) ||
      ts.isEnumMember(parent) ||
      ts.isJsxAttribute(parent)) &&
    parent.name === node
  ) {
    return false;
  }
  if (
    (ts.isVariableDeclaration(parent) ||
      ts.isFunctionDeclaration(parent) ||
      ts.isFunctionExpression(parent) ||
      ts.isClassDeclaration(parent) ||
      ts.isParameter(parent) ||
      ts.isBindingElement(parent) ||
      ts.isTypeAliasDeclaration(parent) ||
      ts.isInterfaceDeclaration(parent)) &&
    parent.name === node
  ) {
    return false;
  }
  if (ts.isTypeReferenceNode(parent) || ts.isQualifiedName(parent) || ts.isTypeQueryNode(parent)) {
    return false;
  }
  if (ts.isLabeledStatement(parent) || ts.isBreakOrContinueStatement(parent)) return false;
  return true;
}

function firstParamOf(node: ts.FunctionLikeDeclaration): string | null {
  const param = node.parameters[0];
  return param !== undefined && ts.isIdentifier(param.name) ? param.name.text : null;
}

/** Every module the entry reaches. */
function closure(entry: string): Module[] {
  const seen = new Set<string>();
  const out: Module[] = [];
  const queue = [resolve(ROOT, entry)];
  while (queue.length > 0) {
    const file = queue.pop() as string;
    if (seen.has(file) || file.includes(".test.")) continue;
    seen.add(file);
    const module = load(file);
    out.push(module);
    queue.push(...module.edges);
  }
  return out;
}

/** Find the dispatchers among `modules`' functions: a fixpoint over "forwards its first param". */
function findDispatchers(modules: Module[]): void {
  let changed = true;
  while (changed) {
    changed = false;
    for (const module of modules) {
      for (const [name, node] of module.functions) {
        const fn = key(module.file, name);
        if (dispatchers.has(fn) || node.body === undefined) continue;
        if (scan(module, node.body, firstParamOf(node)).forwards) {
          dispatchers.add(fn);
          changed = true;
        }
      }
    }
  }
}

function factsOf(fn: FnKey): FnFacts {
  const known = facts.get(fn);
  if (known !== undefined) return known;
  const { module, node } = fnNode(fn);
  const scanned =
    node.body === undefined
      ? { commands: new Set<string>(), calls: new Set<FnKey>(), unresolved: [], forwards: false }
      : scan(module, node.body, dispatchers.has(fn) ? firstParamOf(node) : null);
  facts.set(fn, scanned);
  return scanned;
}

/** The app commands the page whose entry is `entry` (relative to the repository) can invoke. */
export function windowCommands(entry: string): WindowCommands {
  // Every call reads the tree as it is now: nothing carried over from an earlier walk.
  cache.clear();
  dispatchers.clear();
  facts.clear();
  const modules = closure(entry);
  // Every module a function can come from: the closure plus what its imports name.
  // The client's own dispatchers are found whether or not the page imports it statically.
  findDispatchers(modules.some((m) => m.file === CLIENT) ? modules : [...modules, load(CLIENT)]);
  const commands = new Set<string>();
  const unresolved = new Set<string>();
  const done = new Set<FnKey>();
  const queue: FnKey[] = [];
  for (const module of modules) {
    // The IPC client is a library of one wrapper per command: only the wrappers a module calls
    // count, never the whole file.
    if (module.file === CLIENT) continue;
    const top = scan(module, module.source, null);
    for (const command of top.commands) commands.add(command);
    for (const where of top.unresolved) unresolved.add(where);
    for (const where of module.blind) unresolved.add(where);
    queue.push(...top.calls);
    const here = relative(ROOT, module.file);
    for (const { from, name } of module.bound) {
      const fn = exportedFn(from, name);
      // A wrapper is followed; a dispatcher bound by name (`const { invoke } = await import(…)`)
      // cannot be followed to a command, and a client name that is no function is unknown.
      if (fn?.kind === "fn" && !dispatchers.has(fn.key)) queue.push(fn.key);
      else if (fn !== null || from === CLIENT) unresolved.add(`${here}: ${name}`);
    }
    for (const from of module.wholeDynamic) {
      for (const fn of allExported(from)) {
        if (fn.kind === "fn" && !dispatchers.has(fn.key)) queue.push(fn.key);
        else unresolved.add(`${here}: ${relative(ROOT, from)} imported whole`);
      }
    }
  }
  while (queue.length > 0) {
    const fn = queue.pop() as FnKey;
    if (done.has(fn)) continue;
    done.add(fn);
    const f = factsOf(fn);
    for (const command of f.commands) commands.add(command);
    for (const where of f.unresolved) unresolved.add(where);
    queue.push(...f.calls);
  }
  return { commands, unresolved: [...unresolved].sort() };
}

if (import.meta.main) {
  for (const entry of process.argv.slice(2)) {
    const found = windowCommands(entry);
    console.log(`${entry}: ${found.commands.size} commands, ${found.unresolved.length} unresolved`);
    console.log([...found.commands].sort().join(" "));
    if (found.unresolved.length > 0) console.log(`unresolved: ${found.unresolved.join(" ")}`);
  }
}
