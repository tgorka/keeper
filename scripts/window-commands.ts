/**
 * Which of keeper's own commands a window's page can invoke (journey E02 S4 security re-check M2):
 * every module its entry reaches — static and dynamic imports, `@/` and relative — read for the
 * `@/lib/ipc/client` functions it imports (each mapped to the command it invokes) and for any
 * direct `invoke("…")`. `window_gate.rs` allows each non-main window exactly what this finds for
 * its entry; `src/test/window-commands.test.ts` holds the two lists equal.
 *
 * Plugin commands (`plugin:…`) are not app commands and are not counted. Type-only imports are
 * skipped. A module outside `src/` (a package) is not followed: no package invokes an app command.
 */
import { existsSync, readFileSync } from "node:fs";
import { dirname, join, resolve } from "node:path";

const ROOT = resolve(import.meta.dirname, "..");
const SRC = join(ROOT, "src");
const CLIENT = join(SRC, "lib/ipc/client.ts");

/** `export async function name(…)` in client.ts → the commands its body invokes. */
function clientCommands(): Map<string, string[]> {
  const text = readFileSync(CLIENT, "utf8");
  const out = new Map<string, string[]>();
  const starts = [...text.matchAll(/^export (?:async )?function ([A-Za-z0-9_]+)/gm)];
  starts.forEach((match, index) => {
    const from = match.index ?? 0;
    const to = starts[index + 1]?.index ?? text.length;
    const body = text.slice(from, to);
    const commands = [...body.matchAll(/invoke(?:<[^>]*>)?\(\s*"([a-z0-9_]+)"/g)].map((m) => m[1]);
    out.set(match[1], commands);
  });
  return out;
}

function resolveImport(from: string, spec: string): string | null {
  let base: string;
  if (spec.startsWith("@/")) base = join(SRC, spec.slice(2));
  else if (spec.startsWith(".")) base = resolve(dirname(from), spec);
  else return null;
  for (const candidate of [
    base,
    `${base}.ts`,
    `${base}.tsx`,
    join(base, "index.ts"),
    join(base, "index.tsx"),
  ]) {
    if (existsSync(candidate) && /\.(ts|tsx)$/.test(candidate)) return candidate;
  }
  return null;
}

/** The value names a module imports from `@/lib/ipc/client` (type-only imports left out). */
function clientImports(text: string): string[] {
  const names: string[] = [];
  for (const match of text.matchAll(
    /import\s+(type\s+)?\{([^}]*)\}\s+from\s+["']@\/lib\/ipc\/client["']/g,
  )) {
    if (match[1] !== undefined) continue;
    for (const part of match[2].split(",")) {
      const item = part.trim();
      if (item === "" || item.startsWith("type ")) continue;
      names.push(item.split(/\s+as\s+/)[0].trim());
    }
  }
  return names;
}

/** Every module specifier `text` imports or re-exports, statically or dynamically (not types). */
function specifiers(text: string): string[] {
  const out: string[] = [];
  for (const m of text.matchAll(/^\s*import\s+(?!type\s)[^;]*?from\s+["']([^"']+)["']/gm)) {
    out.push(m[1]);
  }
  for (const m of text.matchAll(/^\s*import\s+["']([^"']+)["']/gm)) out.push(m[1]);
  for (const m of text.matchAll(/^\s*export\s+(?!type\s)[^;]*?from\s+["']([^"']+)["']/gm)) {
    out.push(m[1]);
  }
  for (const m of text.matchAll(/import\(\s*["']([^"']+)["']\s*\)/g)) out.push(m[1]);
  return out;
}

/** The app commands the page whose entry is `entry` (relative to the repository) can invoke. */
export function windowCommands(entry: string): Set<string> {
  const commands = clientCommands();
  const seen = new Set<string>();
  const found = new Set<string>();
  const queue = [resolve(ROOT, entry)];
  while (queue.length > 0) {
    const file = queue.pop() as string;
    if (seen.has(file)) continue;
    seen.add(file);
    if (file === CLIENT) continue;
    const text = readFileSync(file, "utf8");
    for (const name of clientImports(text)) {
      for (const command of commands.get(name) ?? []) found.add(command);
    }
    for (const m of text.matchAll(/\binvoke(?:<[^>]*>)?\(\s*"([a-z0-9_]+)"/g)) found.add(m[1]);
    for (const spec of specifiers(text)) {
      const next = resolveImport(file, spec);
      if (next !== null && !next.includes(".test.")) queue.push(next);
    }
  }
  return found;
}

if (import.meta.main) {
  for (const entry of process.argv.slice(2)) {
    const found = [...windowCommands(entry)].sort();
    console.log(`${entry}: ${found.length}`);
    console.log(found.join(" "));
  }
}
