/**
 * Each window's allowlist in `window_gate.rs` against what its page can invoke (journey E02 S4
 * security re-check M2, round 3): `scripts/window-commands.ts` walks the window's entry with the
 * TypeScript compiler API and names every command a dispatcher (`invoke`, `subscribe`,
 * `subscribeWithStringId`, Tauri's `invoke`) is called with.
 *
 * - the walk names every command `client.ts` dispatches, and none it cannot resolve;
 * - print and voice: the list is exactly what the page can invoke;
 * - quick capture and a journey window: the list is an explicit subset of what the page can reach
 *   — the shared note editor and viewers reach more, and those are refused there by design;
 * - no list holds a main-only family (`window_gate::main_only`, mirrored below).
 */
import { readFileSync, rmSync, writeFileSync } from "node:fs";
import { resolve } from "node:path";
import { describe, expect, it } from "vitest";
import { windowCommands } from "../../scripts/window-commands";

const ROOT = resolve(import.meta.dirname, "../..");
const GATE = readFileSync(resolve(ROOT, "src-tauri/crates/keeper/src/window_gate.rs"), "utf8");
const CLIENT = readFileSync(resolve(ROOT, "src/lib/ipc/client.ts"), "utf8");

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

describe("the walk", () => {
  it("names every command client.ts dispatches, nested generics and subscriptions included", () => {
    // A throwaway entry that uses the whole client, as a page that called every wrapper would.
    const probe = resolve(ROOT, "src/__window_commands_probe.ts");
    writeFileSync(
      probe,
      'import * as client from "@/lib/ipc/client";\nexport const all = Object.values(client);\n',
    );
    try {
      const found = windowCommands("src/__window_commands_probe.ts");
      expect(found.unresolved).toEqual([]);
      // Every string literal a dispatcher is called with in client.ts, read independently.
      const literal = new Set(
        [
          ...CLIENT.matchAll(
            /\b(?:invoke|tauriInvoke|subscribe|subscribeWithStringId)\s*(?:<(?:[^()]|\([^)]*\))*?>)?\(\s*"([a-z0-9_]+)"/g,
          ),
        ].map((m) => m[1]),
      );
      expect(literal.size).toBeGreaterThan(500);
      expect([...literal].filter((c) => !found.commands.has(c))).toEqual([]);
      for (const command of ["list_drafts", "files_roles", "notes_open", "room_list_subscribe"]) {
        expect(found.commands.has(command), command).toBe(true);
      }
    } finally {
      rmSync(probe, { force: true });
    }
  });

  it("resolves every dispatcher call each window's page makes", () => {
    for (const entry of [
      "src/print-main.tsx",
      "src/voice-main.tsx",
      "src/capture-main.tsx",
      "src/journey-main.tsx",
    ]) {
      expect(windowCommands(entry).unresolved, entry).toEqual([]);
    }
  });

  it("reaches through a subscription and a function passed as a value", () => {
    // `notes_open` is dispatched by `subscribeWithStringId` (use-notes-body.ts);
    // `journey_open_window` is handed to the river as `shell.openWindow`.
    expect(windowCommands("src/capture-main.tsx").commands.has("notes_open")).toBe(true);
    expect(windowCommands("src/journey-main.tsx").commands.has("journey_open_window")).toBe(true);
  });
});

describe("each window's allowlist", () => {
  it.each([
    ["the print window", "PRINT_COMMANDS", "src/print-main.tsx"],
    ["the voice pill", "VOICE_COMMANDS", "src/voice-main.tsx"],
  ])("%s: exactly its page's commands", (_name, constant, entry) => {
    expect(list(constant)).toEqual([...windowCommands(entry).commands].sort());
  });

  it.each([
    ["a quick-capture window", "CAPTURE_COMMANDS", "src/capture-main.tsx"],
    ["a journey window", "JOURNEY_COMMANDS", "src/journey-main.tsx"],
  ])("%s: an explicit subset of its page's commands, none main-only", (_name, constant, entry) => {
    const page = windowCommands(entry).commands;
    const granted = list(constant);
    expect(granted.length).toBeGreaterThan(0);
    for (const command of granted) {
      expect(page.has(command), command).toBe(true);
      expect(mainOnly(command), command).toBe(false);
    }
  });

  it("keeps the capture flow and refuses the note editor's other reach in a capture window", () => {
    const granted = new Set(list("CAPTURE_COMMANDS"));
    for (const command of [
      "notes_open",
      "notes_save",
      "notes_close",
      "notes_capture_draft",
      "notes_vaults",
      "notes_attach_sources",
      "frontend_error_report",
    ]) {
      expect(granted.has(command), command).toBe(true);
    }
    for (const command of [
      "reveal_path",
      "notes_export",
      "sync_export_entry",
      "sync_open_entry",
      "recording_open_path",
      "recording_start",
      "recording_stop",
      "recording_remove",
      "transcription_models_fetch",
      "voices_person_delete",
      "voices_person_set_self",
      "sessions_file_rename",
      "notes_delete",
      "notes_vault_set_active",
      "notes_set_flag",
    ]) {
      expect(granted.has(command), command).toBe(false);
    }
  });
});
