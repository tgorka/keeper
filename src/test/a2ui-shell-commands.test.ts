/**
 * The shell's A2UI commands are exactly two, and they decide nothing (E03-REQ-01, A2UI/AD-12).
 *
 * The shell crate builds only where WebKitGTK or Xcode is installed, so this half reads the source:
 * the desktop handler list in `lib.rs` registers `a2ui_call` and `a2ui_subscribe` and no other
 * `a2ui_*` command, `client.ts` invokes exactly those two, and `a2ui_ipc.rs` holds no branch on an
 * operation name beyond its one `a2ui.` prefix test (`command-registration.test.ts` proves every
 * invoked command is registered).
 */
import { readFileSync } from "node:fs";
import { resolve } from "node:path";
import { describe, expect, it } from "vitest";

const ROOT = resolve(import.meta.dirname, "../..");
const SHELL_LIB = readFileSync(resolve(ROOT, "src-tauri/crates/keeper/src/lib.rs"), "utf8");
const A2UI_IPC = readFileSync(resolve(ROOT, "src-tauri/crates/keeper/src/a2ui_ipc.rs"), "utf8");
const CLIENT = readFileSync(resolve(ROOT, "src/lib/ipc/client.ts"), "utf8");

/** The desktop splice of `keeper_with_commands!`, as `command-registration.test.ts` reads it. */
function desktopSplice(): string {
  const at = SHELL_LIB.indexOf("#[cfg(desktop)]\n    let builder = keeper_with_commands!(");
  if (at < 0) {
    throw new Error(
      "no #[cfg(desktop)] keeper_with_commands! call site — the shell's shape changed",
    );
  }
  const open = SHELL_LIB.indexOf("(", SHELL_LIB.indexOf("keeper_with_commands!", at));
  return SHELL_LIB.slice(open, SHELL_LIB.indexOf("\n    );", open));
}

/** Every `<path>::a2ui_<name>` registered anywhere in `lib.rs`, and in the desktop splice. */
function registered(text: string): string[] {
  // A list's last entry has no comma: end at a comma or a line end, as `command-registration.test.ts`.
  return [...text.matchAll(/[a-z0-9_]+::(a2ui_[a-z0-9_]+)\s*(?:,|\n)/g)]
    .map(([, name]) => name)
    .sort();
}

/** `a2ui_ipc.rs` without its `#[cfg(test)]` module: the code the shell runs. */
function production(): string {
  const tests = A2UI_IPC.indexOf("#[cfg(all(test,");
  return tests < 0 ? A2UI_IPC : A2UI_IPC.slice(0, tests);
}

describe("the shell's A2UI commands", () => {
  it("are a2ui_call and a2ui_subscribe, registered on the desktop and nowhere else", () => {
    expect(registered(desktopSplice())).toEqual(["a2ui_call", "a2ui_subscribe"]);
    expect(registered(SHELL_LIB)).toEqual(["a2ui_call", "a2ui_subscribe"]);
  });

  it("counts a registration that ends a list with no comma (review (Neon) minor 6)", () => {
    expect(registered("        a2ui_ipc::a2ui_call,\n        a2ui_ipc::a2ui_extra\n    ]")).toEqual(
      ["a2ui_call", "a2ui_extra"],
    );
  });

  it("are the only a2ui_* commands client.ts invokes", () => {
    const invoked = [...CLIENT.matchAll(/invoke(?:<[^>]*>)?\(\s*"(a2ui_[a-z0-9_]+)"/g)]
      .map(([, name]) => name)
      .sort();
    expect(invoked).toEqual(["a2ui_call", "a2ui_subscribe"]);
  });

  it("decide nothing: no branch on an operation but the a2ui. prefix test", () => {
    const code = production();
    // The one test of an operation's name; the stream followed is `keeper_a2ui::person_watch`.
    const literals = [...code.matchAll(/"(a2ui\.[a-z_]*)"/g)].map(([, literal]) => literal).sort();
    expect(literals).toEqual(["a2ui."]);
    expect(code).toContain("keeper_a2ui::person_watch");
    const branches = code
      .split("\n")
      .filter((line) => /\b(if|match)\b/.test(line) && /\boperation\b/.test(line));
    expect(branches.map((line) => line.trim())).toEqual(["if !operation.starts_with(PREFIX) {"]);
    expect(code).not.toMatch(/match\s+operation\b/);
    expect(code).not.toMatch(/operation\s*==/);
  });

  it("refuses a vacuous read (a guard on the guard)", () => {
    expect(production().length).toBeGreaterThan(1000);
    expect(A2UI_IPC).toContain("#[tauri::command]");
  });
});
