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
 * - the messages window (D-52): each command in the list is one its code invokes or, until the part
 *   that will is built, one that part's fixture in `dev/messenger/` names;
 * - no list holds a main-only family (`window_gate::main_only`, mirrored below), but for the messages
 *   window's one named exception, sending text.
 */
import { existsSync, mkdirSync, readdirSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { resolve } from "node:path";
import { describe, expect, it } from "vitest";
import type { Unbuilt } from "../../dev/messenger/shape";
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
    // A throwaway entry that holds every wrapper the client exports, as a page that called each
    // would. Not the client whole: that hands on its `invoke` and `subscribe`, whose commands no
    // walk can name (and which the walk reports, below).
    const wrappers = [...CLIENT.matchAll(/^export (?:async )?function ([A-Za-z0-9_]+)/gm)]
      .map((m) => m[1])
      .filter((name) => name !== "invoke" && name !== "subscribe");
    expect(wrappers.length).toBeGreaterThan(400);
    const probe = resolve(ROOT, "src/__window_commands_probe.ts");
    writeFileSync(
      probe,
      `import { ${wrappers.join(", ")} } from "@/lib/ipc/client";\nexport const all = [${wrappers.join(", ")}];\n`,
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

  /**
   * What the messages window's code can invoke: its page's, once `src/messages-main.tsx` is there, and
   * until then that of the two panes the page shows, an open chat and its details.
   */
  function messagesWindow() {
    const page = "src/messages-main.tsx";
    if (existsSync(resolve(ROOT, page))) return windowCommands(page);
    const probe = resolve(ROOT, "src/__messages_window_probe.ts");
    writeFileSync(
      probe,
      [
        'import "@/components/layout/conversation-pane";',
        'import "@/components/layout/detail-panel";\n',
      ].join("\n"),
    );
    try {
      return windowCommands("src/__messages_window_probe.ts");
    } finally {
      rmSync(probe, { force: true });
    }
  }

  /** What each part that is not built yet will have the messages window invoke, by its fixture's name. */
  const awaited = Object.entries(
    import.meta.glob<{ unbuilt?: readonly Unbuilt[] }>("../../dev/messenger/*.ts", { eager: true }),
  ).flatMap(([file, { unbuilt }]) =>
    (unbuilt ?? []).flatMap(({ window }) => (window ?? []).map((command) => ({ file, command }))),
  );

  it("the messages window: every command is one its code invokes, or a part not built yet will", () => {
    const code = messagesWindow();
    expect(code.unresolved).toEqual([]);
    const granted = list("MESSAGES_COMMANDS");
    expect(granted).toEqual([...new Set(granted)].sort());
    // Minimal: a name that nothing uses does not stay, and none waits for a part that is built.
    const named = new Set(awaited.map(({ command }) => command));
    expect(granted.filter((command) => !code.commands.has(command) && !named.has(command))).toEqual(
      [],
    );
    // Whole: a part finds what it needs granted, so its story does not edit the gate.
    expect(awaited.filter(({ command }) => !granted.includes(command))).toEqual([]);
    // What an open chat is made of is there, so the walk saw it.
    for (const command of ["timeline_subscribe", "send_text", "attachment_pick", "set_draft"]) {
      expect(code.commands.has(command), command).toBe(true);
      expect(granted, command).toContain(command);
    }
  });

  it("the messages window: of the main-only families sending text alone, and no other part's", () => {
    const except = /pub\(crate\) const MESSAGES_SENDS: &str = "([a-z_]+)";/.exec(GATE)?.[1];
    expect(except).toBe("send_text");
    const granted = list("MESSAGES_COMMANDS");
    for (const command of granted) {
      expect(mainOnly(command), command).toBe(command === except);
    }
    // Each of the main window's alone is wrapped, and not granted: every account's drafts too.
    const messenger = readdirSync(resolve(ROOT, "src/lib/ipc/messenger")).map((name) =>
      readFileSync(resolve(ROOT, "src/lib/ipc/messenger", name), "utf8"),
    );
    const wrapped = [CLIENT, ...messenger].join("\n");
    for (const command of [
      "messages_open",
      "room_create",
      "people_rooms",
      "session_links_edit",
      "draft_mirror_subscribe",
      "draft_mirror_unsubscribe",
    ]) {
      expect(wrapped, command).toContain(`"${command}"`);
      expect(granted, command).not.toContain(command);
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
    [
      "the client's invoke bound from a dynamic import",
      'export async function go() {\n  const { invoke } = await import("@/lib/ipc/client");\n  return invoke("notes_vaults");\n}\n',
    ],
    [
      "the client handed on whole",
      'import * as client from "@/lib/ipc/client";\nexport const all = Object.values(client);\n',
    ],
    [
      "`export * as` of the client, called through its namespace",
      {
        "barrel.ts": 'export * as client from "@/lib/ipc/client";\n',
        "entry.ts":
          'import { client } from "./barrel";\nexport const go = () => client.notesVaults();\n',
      },
    ],
    [
      "a local namespace handed on whole that re-exports the client by `export * from`",
      {
        "barrel.ts": 'export * from "@/lib/ipc/client";\n',
        "entry.ts": 'import * as barrel from "./barrel";\nexport const all = barrel;\n',
      },
    ],
    [
      "a local barrel of the client imported dynamically as a whole module",
      {
        "barrel.ts": 'export * from "@/lib/ipc/client";\n',
        "entry.ts":
          'export async function go() {\n  const barrel = await import("./barrel");\n  return barrel.notesVaults();\n}\n',
      },
    ],
    [
      "a local `export * as` over a barrel that re-exports the client",
      {
        "sub.ts": 'export * from "@/lib/ipc/client";\n',
        "barrel.ts": 'export * as sub from "./sub";\n',
        "entry.ts":
          'import { sub } from "./barrel";\nexport const go = () => sub.invoke("delete_account_archive");\n',
      },
    ],
  ])("names %s as unresolved", (_name, fixture) => {
    withFixture(typeof fixture === "string" ? { "entry.ts": fixture } : fixture, () => {
      expect(windowCommands(`${DIR}/entry.ts`).unresolved.length).toBeGreaterThan(0);
    });
  });

  it("follows the wrappers of a local namespace handed on whole, `export * from` included", () => {
    withFixture(
      {
        "barrel.ts": 'export { notesVaults } from "@/lib/ipc/client";\nexport * from "./more";\n',
        "more.ts": 'export { notesSpaces } from "@/lib/ipc/client";\n',
        "entry.ts": 'import * as barrel from "./barrel";\nexport const all = barrel;\n',
      },
      () => {
        const found = windowCommands(`${DIR}/entry.ts`);
        expect(found.unresolved).toEqual([]);
        expect(found.commands.has("notes_vaults")).toBe(true);
        expect(found.commands.has("notes_spaces")).toBe(true);
      },
    );
  });

  it("follows a destructured dynamic import of a local barrel that re-exports the client", () => {
    withFixture(
      {
        "barrel.ts": 'export * from "@/lib/ipc/client";\n',
        "entry.ts":
          'export async function go() {\n  const { notesVaults } = await import("./barrel");\n  return notesVaults();\n}\n',
      },
      () => {
        const found = windowCommands(`${DIR}/entry.ts`);
        expect(found.unresolved).toEqual([]);
        expect(found.commands.has("notes_vaults")).toBe(true);
      },
    );
  });

  it("follows a local module of wrappers imported dynamically as a whole", () => {
    withFixture(
      {
        "wrappers.ts": 'export { notesVaults } from "@/lib/ipc/client";\n',
        "entry.ts":
          'export async function go() {\n  const wrappers = await import("./wrappers");\n  return wrappers.notesVaults();\n}\n',
      },
      () => {
        const found = windowCommands(`${DIR}/entry.ts`);
        expect(found.unresolved).toEqual([]);
        expect(found.commands.has("notes_vaults")).toBe(true);
      },
    );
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
