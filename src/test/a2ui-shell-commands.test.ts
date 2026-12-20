/**
 * The shell has no A2UI command of its own any more (E01-REQ-08, KD/AD-2): agent surfaces reach
 * the store through the Core API's four generic commands, `core_call`, `core_watch`, `core_cancel`
 * and `core_describe`, registered on every target, and those decide nothing.
 *
 * The shell crate builds only where WebKitGTK or Xcode is installed, so this half reads the source:
 * `lib.rs` registers no `a2ui_*` command anywhere and the four `core_*` in the shared list,
 * `client.ts` invokes no `a2ui_*` command, and `core_ipc.rs` holds no branch on an operation's name
 * (`command-registration.test.ts` proves every invoked command is registered).
 */
import { readFileSync } from "node:fs";
import { resolve } from "node:path";
import { describe, expect, it } from "vitest";

const ROOT = resolve(import.meta.dirname, "../..");
const SHELL_LIB = readFileSync(resolve(ROOT, "src-tauri/crates/keeper/src/lib.rs"), "utf8");
const CORE_IPC = readFileSync(resolve(ROOT, "src-tauri/crates/keeper/src/core_ipc.rs"), "utf8");
const CLIENT = readFileSync(resolve(ROOT, "src/lib/ipc/client.ts"), "utf8");

/** The four generic commands, in the order `lib.rs` lists them. */
const CORE_COMMANDS = ["core_call", "core_watch", "core_cancel", "core_describe"];

/** A `keeper_with_commands!` call site's splice, as `command-registration.test.ts` reads it. */
function splice(cfg: "#[cfg(desktop)]" | "#[cfg(not(desktop))]"): string {
  const at = SHELL_LIB.indexOf(`${cfg}\n    let builder = keeper_with_commands!(`);
  if (at < 0) {
    throw new Error(`no ${cfg} keeper_with_commands! call site — the shell's shape changed`);
  }
  const open = SHELL_LIB.indexOf("(", SHELL_LIB.indexOf("keeper_with_commands!", at));
  return SHELL_LIB.slice(open, SHELL_LIB.indexOf("\n    );", open));
}

/** The macro body's shared list: what every target registers. */
function shared(): string {
  const body = SHELL_LIB.indexOf("tauri::generate_handler![");
  return SHELL_LIB.slice(body, SHELL_LIB.indexOf("\n            ]", body));
}

/** Every `<path>::<prefix><name>` registered in `text`. */
function registered(text: string, prefix: string): string[] {
  // A list's last entry has no comma: end at a comma or a line end, as `command-registration.test.ts`.
  return [...text.matchAll(new RegExp(`[a-z0-9_]+::(${prefix}[a-z0-9_]+)\\s*(?:,|\\n)`, "g"))].map(
    ([, name]) => name ?? "",
  );
}

/** `core_ipc.rs` without its tests: the code the shell runs. */
function production(): string {
  const tests = CORE_IPC.indexOf("#[cfg(test)]");
  return tests < 0 ? CORE_IPC : CORE_IPC.slice(0, tests);
}

describe("the shell's commands for agent surfaces", () => {
  it("register no a2ui_* command on any target", () => {
    expect(registered(SHELL_LIB, "a2ui_")).toEqual([]);
    expect(SHELL_LIB).not.toContain("mod a2ui_ipc");
  });

  it("counts a registration that ends a list with no comma (review (Neon) minor 6)", () => {
    expect(
      registered("        core_ipc::core_call,\n        core_ipc::core_extra\n    ]", "core_"),
    ).toEqual(["core_call", "core_extra"]);
  });

  it("are the core_* commands client.ts invokes, and no a2ui_* one", () => {
    const invoked = (prefix: string) =>
      [...CLIENT.matchAll(new RegExp(`invoke(?:<[^>]*>)?\\(\\s*"(${prefix}[a-z0-9_]+)"`, "g"))]
        .map(([, name]) => name)
        .sort();
    expect(invoked("a2ui_")).toEqual([]);
    expect(invoked("core_")).toEqual([...CORE_COMMANDS].sort());
  });

  it("register the four core_* commands on every target, in the shared list only", () => {
    expect(registered(shared(), "core_")).toEqual(CORE_COMMANDS);
    expect(registered(splice("#[cfg(desktop)]"), "core_")).toEqual([]);
    expect(registered(splice("#[cfg(not(desktop))]"), "core_")).toEqual([]);
  });

  it("decide nothing: no authority by an operation's name; names only the binding-free app reads", () => {
    const code = production();
    // A guard on the guard: a vacuous read would pass everything below.
    expect(code.length).toBeGreaterThan(4000);
    expect(code).toContain("#[tauri::command]");
    // `core_describe` reads the version through `app.version`; the three `app` reads no binding
    // changes skip the first binding's wait (`binding_free`: readiness, never authority); nothing
    // else names an operation (`core.call` and `core.watch` name the span and the log records).
    const literals = [
      ...new Set([...code.matchAll(/"([a-z0-9]+\.[a-z0-9_]+)"/g)].map(([, id]) => id)),
    ].sort();
    expect(literals).toEqual([
      "app.capabilities",
      "app.health",
      "app.version",
      "core.call",
      "core.watch",
    ]);
    const branches = code
      .split("\n")
      .filter((line) => /\b(if|match)\b/.test(line) && /\boperation\b/.test(line))
      .map((line) => line.trim());
    // Whether the live catalogue lists the id is the only test of it; whether to wait for the
    // first binding is the one other (`binding_free`); the transport the operation travels (in
    // process or over keeper's window's pair) is chosen by the process, never by its name.
    expect(branches).toEqual([
      "if !binding_free(operation) {",
      "match ready(operation).await? {",
      "let answer = match spec(local, operation) {",
      "let opened = match spec(local, operation) {",
    ]);
    expect(code).not.toMatch(/match\s+operation\b/);
    expect(code).not.toMatch(/operation\s*==/);
  });
});
