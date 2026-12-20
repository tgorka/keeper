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
import { mkdirSync, readFileSync, rmSync, writeFileSync } from "node:fs";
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
      "notes_attach_pick",
      "frontend_error_report",
    ]) {
      expect(granted.has(command), command).toBe(true);
    }
    for (const command of [
      // A host path the page names, copied into a vault it can read back (round 4).
      "notes_attach_sources",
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

/**
 * Security round 4 (L): the shapes that would hide a command from the walk fail closed — named as
 * unresolved — or are followed; and each walk reads the tree as it is now.
 */
describe("what the walk cannot see, it says", () => {
  const DIR = "src/__window_commands_fixture";

  /** Write `files` (name → source) into a throwaway folder under `src/`, run `body`, remove it. */
  function withFixture(files: Record<string, string>, body: () => void) {
    const dir = resolve(ROOT, DIR);
    mkdirSync(dir, { recursive: true });
    try {
      for (const [name, text] of Object.entries(files)) writeFileSync(resolve(dir, name), text);
      body();
    } finally {
      rmSync(dir, { recursive: true, force: true });
    }
  }

  it("follows a destructured dynamic import of the client", () => {
    withFixture(
      {
        "entry.ts":
          'export async function go() {\n  const { notesVaults } = await import("@/lib/ipc/client");\n  return notesVaults();\n}\n',
      },
      () => {
        const found = windowCommands(`${DIR}/entry.ts`);
        expect(found.unresolved).toEqual([]);
        expect(found.commands.has("notes_vaults")).toBe(true);
      },
    );
  });

  it.each([
    [
      "the client imported dynamically as a whole module",
      'export async function go() {\n  const client = await import("@/lib/ipc/client");\n  return client.notesVaults();\n}\n',
    ],
    [
      "Tauri's invoke imported dynamically",
      'export async function go() {\n  const { invoke } = await import("@tauri-apps/api/core");\n  return invoke("notes_vaults");\n}\n',
    ],
    [
      "a computed dynamic import",
      "export async function go(name: string) {\n  return await import(name);\n}\n",
    ],
    [
      "Tauri's core handed on as a value",
      'import * as core from "@tauri-apps/api/core";\nexport const handed = core;\n',
    ],
    [
      "Tauri's invoke handed on as a value",
      'import { invoke } from "@tauri-apps/api/core";\nexport const handed = { run: invoke };\n',
    ],
    [
      "a dispatcher called with a computed command",
      'import { invoke } from "@/lib/ipc/client";\nexport const go = (name: string) => invoke("x_" + name);\nexport const run = () => go("y");\n',
    ],
  ])("names %s as unresolved", (_name, text) => {
    withFixture({ "entry.ts": text }, () => {
      expect(windowCommands(`${DIR}/entry.ts`).unresolved.length).toBeGreaterThan(0);
    });
  });

  it("follows a name re-exported by `export * from`", () => {
    withFixture(
      {
        "barrel.ts": 'export * from "@/lib/ipc/client";\n',
        "entry.ts":
          'import { notesVaults } from "./barrel";\nexport const go = () => notesVaults();\n',
      },
      () => {
        const found = windowCommands(`${DIR}/entry.ts`);
        expect(found.unresolved).toEqual([]);
        expect(found.commands.has("notes_vaults")).toBe(true);
      },
    );
  });

  it("reads the tree anew on every walk", () => {
    withFixture(
      {
        "entry.ts":
          'import { notesVaults } from "@/lib/ipc/client";\nexport const go = () => notesVaults();\n',
      },
      () => {
        expect(windowCommands(`${DIR}/entry.ts`).commands.has("notes_spaces")).toBe(false);
        writeFileSync(
          resolve(ROOT, DIR, "entry.ts"),
          'import { notesSpaces } from "@/lib/ipc/client";\nexport const go = () => notesSpaces("v");\n',
        );
        const again = windowCommands(`${DIR}/entry.ts`).commands;
        expect(again.has("notes_spaces")).toBe(true);
        expect(again.has("notes_vaults")).toBe(false);
      },
    );
  });
});
