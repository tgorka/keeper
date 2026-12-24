/**
 * `config_layers` is registered on **every** platform, not spliced in as a
 * desktop extra (Story 46.7, AD-98).
 *
 * **Why a source-text test.** `keeper_with_commands!` is one macro invoked
 * twice: the shared literal in its body registers on every target, and each
 * call site splices its own `$extra` list in front — `#[cfg(desktop)]` at
 * lib.rs:819 and `#[cfg(not(desktop))]` at :940. An entry in the wrong half
 * still compiles, still passes `command-registration.test.ts` (whose scan is
 * deliberately not scoped to the literal, so that ninety correctly-registered
 * desktop commands are not reported as missing), and still works on every
 * machine any of this is developed on. It fails on an iOS build only, at
 * runtime, as `Command config_layers not found` — and the Settings surface that
 * calls it renders no section and no override markers, which is exactly the
 * silence AD-98 exists to remove.
 *
 * The `keeper` shell does not build on Linux (AD-55/AD-56), and this fact
 * cannot be asserted in Rust anyway: both halves type-check. So it is asserted
 * here, in the half that runs everywhere, as `capture-capability.test.ts` and
 * `file-scheme-registration.test.ts` do for their own cross-platform facts.
 */
import { readdirSync, readFileSync } from "node:fs";
import { resolve } from "node:path";
import { describe, expect, it } from "vitest";

const COMMANDS_DIR = resolve(import.meta.dirname, "../../src-tauri/crates/keeper/src/commands");

/**
 * The `shared: [...]` sections across `src-tauri/crates/keeper/src/commands/*.rs`
 * — the half that reaches every target.
 */
const sharedLiteral = readdirSync(COMMANDS_DIR)
  .filter((name) => name.endsWith(".rs") && name !== "mod.rs" && !name.endsWith("_tests.rs"))
  .sort()
  .flatMap((name) => {
    const code = readFileSync(resolve(COMMANDS_DIR, name), "utf8").replace(/\/\/[^\n]*/g, "");
    return [...code.matchAll(/\bshared\s*:\s*\[([^\]]*)\]/g)].map((m) => m[1] ?? "");
  })
  .join("\n");

describe("the shared command literal", () => {
  it("was found, so the assertions below are about something", () => {
    // The guard on the guard: a failed slice is an empty string, and an empty
    // string contains nothing, which would make the real assertion below pass
    // by reporting that a command is not in a list that does not exist.
    expect(sharedLiteral.length).toBeGreaterThan(1000);
    // A command that is unambiguously platform-neutral, to prove the slice
    // caught the body and not some later fragment.
    expect(sharedLiteral).toContain("ipc::app_ping");
    // ...and one that is unambiguously a desktop extra, to prove the slice
    // STOPPED before the call sites. Not a sync command: since epic 66 the
    // folder is on the phone too, and `sync_ipc::*` is shared. The quick
    // capture panel needs a window, which only the Mac's extras have.
    expect(sharedLiteral).not.toContain("notes_ipc::notes_capture_show");
  });

  it("registers config_layers, so a phone gets an empty stack rather than a rejection", () => {
    expect(sharedLiteral).toContain("ipc::config_layers");
  });
});
