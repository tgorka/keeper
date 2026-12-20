/**
 * Each window's allowlist in `window_gate.rs` is what its page can invoke (journey E02 S4 security
 * re-check M2): `scripts/window-commands.ts` walks the window's entry and finds the commands its
 * modules import from `@/lib/ipc/client` or invoke directly.
 *
 * - print, voice and quick capture: the list is exactly what the page can invoke, less the
 *   main-only families (`window_gate::main_only`, mirrored below), which stay keeper's app
 *   window's: a page that starts invoking a new command fails here until the command is listed,
 *   and a listed command the page no longer invokes fails too;
 * - a journey window: the list is a subset of what its page can invoke — the shared viewer code it
 *   loads can ask more (notes, recordings), and those are refused there by design.
 */
import { readFileSync } from "node:fs";
import { resolve } from "node:path";
import { describe, expect, it } from "vitest";
import { windowCommands } from "../../scripts/window-commands";

const GATE = readFileSync(
  resolve(import.meta.dirname, "../../src-tauri/crates/keeper/src/window_gate.rs"),
  "utf8",
);

/** The names in `pub(crate) const NAME: &[&str] = &[ … ];` of window_gate.rs. */
function list(name: string): string[] {
  const body = new RegExp(`pub\\(crate\\) const ${name}: &\\[&str\\] = &\\[([^\\]]*)\\];`).exec(
    GATE,
  )?.[1];
  if (body === undefined) throw new Error(`no ${name}`);
  return [...body.matchAll(/"([a-z0-9_]+)"/g)].map((m) => m[1]);
}

/** `window_gate::main_only`, as its Rust tests pin it. */
function mainOnly(command: string): boolean {
  return (
    ["wire_", "backup_", "account_", "provider_", "sync_write"].some((p) =>
      command.startsWith(p),
    ) ||
    [
      "sign_out",
      "delete_account_archive",
      "files_delete",
      "files_delete_plan",
      "send_text",
    ].includes(command) ||
    command.includes("approval") ||
    command.includes("recovery") ||
    command.endsWith("_decide") ||
    (command.endsWith("_set") && !command.startsWith("notes_capture_"))
  );
}

describe("each window's allowlist is what its page invokes", () => {
  it.each([
    ["the print window", "PRINT_COMMANDS", "src/print-main.tsx"],
    ["the voice pill", "VOICE_COMMANDS", "src/voice-main.tsx"],
    ["a quick-capture window", "CAPTURE_COMMANDS", "src/capture-main.tsx"],
  ])("%s: exactly its page's commands, less the main-only families", (_name, constant, entry) => {
    const page = [...windowCommands(entry)].sort();
    const granted = page.filter((command) => !mainOnly(command));
    expect(list(constant)).toEqual(granted);
  });

  it("a journey window: only commands its page invokes, none main-only", () => {
    const page = windowCommands("src/journey-main.tsx");
    const granted = list("JOURNEY_COMMANDS");
    expect(granted.length).toBeGreaterThan(0);
    for (const command of granted) {
      expect(page.has(command), command).toBe(true);
      expect(mainOnly(command), command).toBe(false);
    }
  });

  it("finds commands at all: the walk is not blind", () => {
    expect(windowCommands("src/print-main.tsx").has("sync_read_text")).toBe(true);
    expect(windowCommands("src/capture-main.tsx").has("notes_save")).toBe(true);
    expect(windowCommands("src/voice-main.tsx").size).toBe(0);
  });
});
