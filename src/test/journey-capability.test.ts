/**
 * The detached journey window's wiring, checked on every machine (journey E02 S4, RJ/AD-8).
 *
 * `journey_window.rs` names three things other files must spell the same way — the pattern of
 * `voice-capability.test.ts`:
 *
 * - the **label prefix**, which `capabilities/journey.json` scopes its plugin grants to (a window
 *   whose label matches no capability renders and can invoke nothing of Tauri's):
 *   `opener:allow-open-url` scoped to http, https and mailto URLs, and nothing of the core
 *   (`capabilities.test.ts` says why). That file does not scope keeper's own commands (there is no app manifest):
 *   `window_gate.rs` does, by label, and its Rust tests enumerate them;
 * - the **document**, which Vite must build as an entry and Rust must load;
 * - the **commands**, registered in `lib.rs` and invoked by `client.ts`.
 *
 * And the window is created by Rust on demand, never declared statically.
 */
import { readdirSync, readFileSync } from "node:fs";
import { resolve } from "node:path";
import { describe, expect, it } from "vitest";

const ROOT = resolve(import.meta.dirname, "../..");

function file(relative: string): string {
  return readFileSync(resolve(ROOT, relative), "utf8");
}

const JOURNEY_WINDOW_RS = file("src-tauri/crates/keeper/src/journey_window.rs");
const CORE_IPC_RS = file("src-tauri/crates/keeper/src/core_ipc.rs");
const LINK_IPC_RS = file("src-tauri/crates/keeper/src/link_ipc.rs");
const LIB_RS = file("src-tauri/crates/keeper/src/lib.rs");
const COMMANDS_RS = readdirSync(resolve(ROOT, "src-tauri/crates/keeper/src/commands"))
  .filter((name) => name.endsWith(".rs") && name !== "mod.rs")
  .sort()
  .map((name) => file(`src-tauri/crates/keeper/src/commands/${name}`))
  .join("\n");
const FILES_READONLY_RS = file("src-tauri/crates/keeper/src/files_readonly_ipc.rs");
const CLIENT_TS = file("src/lib/ipc/client.ts");
const VITE_CONFIG = file("vite.config.ts");
const JOURNEY_HTML = file("journey.html");

const capability = JSON.parse(file("src-tauri/crates/keeper/capabilities/journey.json")) as {
  windows: string[];
  platforms: string[];
  permissions: unknown[];
};
const conf = JSON.parse(file("src-tauri/crates/keeper/tauri.conf.json")) as {
  app: { windows: { label: string }[] };
};

const prefix = /pub\(crate\) const JOURNEY_LABEL_PREFIX: &str = "([^"]+)";/.exec(
  JOURNEY_WINDOW_RS,
)?.[1];
const document = /pub\(crate\) const JOURNEY_DOCUMENT: &str = "([^"]+)";/.exec(
  JOURNEY_WINDOW_RS,
)?.[1];

describe("the detached journey window", () => {
  it("is scoped by its label prefix to the opener's web links alone", () => {
    expect(prefix).toBe("journey-");
    expect(capability.windows).toEqual([`${prefix}*`]);
    expect(capability.permissions).toEqual([
      {
        identifier: "opener:allow-open-url",
        allow: [{ url: "http://*" }, { url: "https://*" }, { url: "mailto:*" }],
      },
    ]);
    expect(capability.platforms).toEqual(["macOS", "windows", "linux"]);
  });

  it("is created by Rust on demand, never declared statically", () => {
    expect(conf.app.windows.map((window) => window.label.startsWith("journey"))).not.toContain(
      true,
    );
    expect(JOURNEY_WINDOW_RS).toContain("WebviewWindowBuilder::new");
  });

  it("loads a document Vite builds as its own entry, mounting the thin journey entry", () => {
    expect(document).toBe("journey.html");
    expect(VITE_CONFIG).toContain(`journey: path.resolve(__dirname, "${document}")`);
    expect(JOURNEY_HTML).toContain('src="/src/journey-main.tsx"');
  });

  it("reaches the Core API by its label predicate, but never listens for links", () => {
    expect(CORE_IPC_RS).toMatch(
      /fn is_core_window\(label: &str\) -> bool \{\s*is_main_window\(label\) \|\| crate::journey_window::is_journey_label\(label\)\s*\}/,
    );
    expect(LINK_IPC_RS).toContain("crate::core_ipc::admit_main(label)?;");
  });

  it("admits the calling window before any work in each command acting as the person", () => {
    // The first statement of each body is the window check: nothing resolves or reads first.
    expect(JOURNEY_WINDOW_RS).toMatch(
      /pub async fn journey_open_window\([^)]*\) -> Result<[^{]*\{\s*crate::core_ipc::admit_call\(webview\.label\(\)\)\?;/,
    );
    expect(FILES_READONLY_RS).toMatch(
      /pub async fn files_readonly_text\([^)]*\) -> Result<[^{]*\{\s*crate::core_ipc::admit\(webview\.label\(\)\)\?;/,
    );
    expect(FILES_READONLY_RS).toMatch(
      /pub async fn files_readonly_get\([^)]*\) -> Result<[^{]*\{\s*if !crate::core_ipc::is_core_window\(webview\.label\(\)\)/,
    );
    // Every Core API dispatch from a window other than `main` passes the per-operation check.
    expect(CORE_IPC_RS.match(/crate::window_gate::admit_effect\(/g)).toHaveLength(2);
  });

  it("passes every invoke through the window gate before its command runs", () => {
    expect(LIB_RS.match(/\.invoke_handler\(/g)).toHaveLength(1);
    expect(LIB_RS).toContain(".invoke_handler(window_gate::gated(commands::dispatch))");
  });

  it("has its commands registered and invoked under one spelling", () => {
    for (const command of [
      "journey_open_window",
      "journey_hold_close",
      "journey_close",
      "journey_places_watch",
      "journey_history_watch",
      "files_readonly_text",
    ]) {
      expect(COMMANDS_RS).toMatch(new RegExp(`::${command},`));
      expect(CLIENT_TS).toContain(`"${command}"`);
    }
  });
});
