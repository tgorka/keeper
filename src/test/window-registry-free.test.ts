/**
 * No separate window reads the shell registry (story 124.2-AC6, A-15).
 *
 * Quick capture, the voice pill, the print window and the study page are
 * their own documents: the voice pill asks Rust for nothing, quick capture
 * pays no IPC round trip before the first keystroke, and the study stays
 * outside the app. This walks every static and dynamic import from the four
 * window entries, read from the TypeScript syntax tree (the idiom of
 * `no-silent-catch.test.ts`), and fails if any reaches the registry store or
 * the component map.
 *
 * A node's own window does reach both, and the map with them. What it must not is what signs the
 * person out: it has no dialog that would ask first (all-in-river E04-REQ-03).
 */
import { existsSync, readFileSync } from "node:fs";
import { dirname, join, relative, resolve } from "node:path";
import { fileURLToPath } from "node:url";
import ts from "typescript";
import { describe, expect, it } from "vitest";

const SRC = resolve(dirname(fileURLToPath(import.meta.url)), "..");

const WINDOW_ENTRIES = [
  "capture-main.tsx",
  "voice-main.tsx",
  "print-main.tsx",
  "study-main.tsx",
  "unlock-main.tsx",
];

/** What a window must never reach, relative to `src/`. */
function forbidden(rel: string): boolean {
  return rel === "lib/stores/shell-registry.ts" || rel.startsWith("lib/contributions/");
}

/** The person's accounts, their acts and the questions before them: the app window's alone. */
const ACCOUNTS: ReadonlySet<string> = new Set([
  "components/account/account-dialogs.tsx",
  "lib/account-acts.ts",
  "lib/contributions/accounts-in-options.tsx",
  "lib/stores/account-dialogs.ts",
]);
const ofAccounts = (rel: string) => ACCOUNTS.has(rel);

/** The module specifiers a file imports, statically or with `import()`. */
function importsOf(file: string, text: string): string[] {
  const source = ts.createSourceFile(file, text, ts.ScriptTarget.Latest, true);
  const found: string[] = [];
  const visit = (node: ts.Node) => {
    if (
      (ts.isImportDeclaration(node) || ts.isExportDeclaration(node)) &&
      node.moduleSpecifier !== undefined &&
      ts.isStringLiteral(node.moduleSpecifier)
    ) {
      found.push(node.moduleSpecifier.text);
    } else if (
      ts.isCallExpression(node) &&
      node.expression.kind === ts.SyntaxKind.ImportKeyword &&
      node.arguments[0] !== undefined &&
      ts.isStringLiteral(node.arguments[0])
    ) {
      found.push(node.arguments[0].text);
    }
    ts.forEachChild(node, visit);
  };
  visit(source);
  return found;
}

/** The file a specifier names inside `src/`, or `null` for a package or an asset. */
function resolveImport(from: string, specifier: string): string | null {
  const base = specifier.startsWith("@/")
    ? join(SRC, specifier.slice(2))
    : specifier.startsWith(".")
      ? resolve(dirname(from), specifier)
      : null;
  if (base === null) {
    return null;
  }
  for (const candidate of [
    base,
    `${base}.ts`,
    `${base}.tsx`,
    join(base, "index.ts"),
    join(base, "index.tsx"),
  ]) {
    if (/\.(ts|tsx)$/.test(candidate) && existsSync(candidate)) {
      return candidate;
    }
  }
  return null;
}

/** Every path from `entry` to a forbidden module, as `a → b → …`. */
function forbiddenPaths(entry: string, isForbidden = forbidden): string[] {
  const seen = new Set<string>();
  const paths: string[] = [];
  const walk = (file: string, trail: string[]) => {
    if (seen.has(file)) {
      return;
    }
    seen.add(file);
    const rel = relative(SRC, file).split("\\").join("/");
    if (isForbidden(rel)) {
      paths.push([...trail, rel].join(" → "));
      return;
    }
    for (const specifier of importsOf(file, readFileSync(file, "utf8"))) {
      const next = resolveImport(file, specifier);
      if (next !== null) {
        walk(next, [...trail, rel]);
      }
    }
  };
  walk(join(SRC, entry), []);
  return paths;
}

describe("no separate window reaches the shell registry (124.2-AC6)", () => {
  it.each(
    WINDOW_ENTRIES,
  )("%s imports neither the registry store nor the component map", (entry) => {
    expect(forbiddenPaths(entry)).toEqual([]);
  });

  it("finds the registry from the main window, so the walk can see one", () => {
    expect(forbiddenPaths("main.tsx").length).toBeGreaterThan(0);
  });

  it.each([
    ["the panel strip", "components/layout/panel-strip.tsx", "lib/contributions/panels.tsx"],
    ["the sidebar", "components/layout/sidebar-pane.tsx", "lib/contributions/icons.ts"],
  ])("reaches %s's binding module, which no window may (124.3-AC7)", (_, host, map) => {
    expect(forbidden(map)).toBe(true);
    expect(forbiddenPaths(host).some((path) => path.endsWith(map))).toBe(true);
  });

  // The whole map hangs on this entry: a thousand files, which take their time on a loaded machine.
  it("lets a node's own window reach nothing of the person's accounts, and sees them from the app window", () => {
    for (const file of ACCOUNTS) expect(existsSync(join(SRC, file)), file).toBe(true);
    expect(forbiddenPaths("journey-main.tsx", ofAccounts)).toEqual([]);
    expect(forbiddenPaths("lib/contributions/ground.tsx", ofAccounts)).not.toEqual([]);
  }, 40_000);

  it("reads static, re-exported and dynamic imports", () => {
    const text = [
      'import { a } from "@/lib/a";',
      'import type { B } from "./b";',
      'export { c } from "../c";',
      'const d = () => import("@/lib/d");',
    ].join("\n");
    expect(importsOf("probe.ts", text)).toEqual(["@/lib/a", "./b", "../c", "@/lib/d"]);
  });
});
