/**
 * Structural & isolation guard for the standalone unlock window (`unlock_mode`,
 * Story 2.5: `E02-REQ-23..26`, `INV-3`, `INV-7`, `AD-17`).
 *
 * Mirrors `voice-capability.test.ts` and `window-commands.test.ts` so every
 * cross-layer boundary — label, capability permissions, zero static window
 * declaration, WebKitGTK incognito mode, read-only unwrap, zero app-store /
 * `client.ts` reach, CSP build plugin, and raw-byte buffer zeroing — stays
 * pinned on every platform.
 */
import { readFileSync } from "node:fs";
import { resolve } from "node:path";
import { invoke as tauriInvoke } from "@tauri-apps/api/core";
import { afterEach, describe, expect, it, vi } from "vitest";
import { unlockSubmit } from "@/lib/lock/unlock-ipc";
import { withUnlockCsp } from "../../scripts/vite-unlock-csp";
import { windowCommands } from "../../scripts/window-commands";

vi.mock("@tauri-apps/api/core", () => ({
  invoke: vi.fn(),
}));

const ROOT = resolve(import.meta.dirname, "../..");

function file(relative: string): string {
  return readFileSync(resolve(ROOT, relative), "utf8");
}

function stripRustComments(text: string): string {
  return text.replace(/\/\*[\s\S]*?\*\//g, "").replace(/\/\/[^\n]*/g, "");
}

function stripTsComments(text: string): string {
  return text.replace(/\/\*[\s\S]*?\*\//g, "").replace(/\/\/[^\n]*/g, "");
}

function stripHtmlComments(text: string): string {
  return text.replace(/<!--[\s\S]*?-->/g, "");
}

const UNLOCK_MODE_RS = stripRustComments(file("src-tauri/crates/keeper/src/unlock_mode.rs"));
const UNLOCK_HTML = stripHtmlComments(file("unlock.html"));
const UNLOCK_MAIN = stripTsComments(file("src/unlock-main.tsx"));
const UNLOCK_IPC = stripTsComments(file("src/lib/lock/unlock-ipc.ts"));
const VITE_CONFIG = file("vite.config.ts");
const CSP_PLUGIN = file("scripts/vite-unlock-csp.ts");

const capability = JSON.parse(file("src-tauri/crates/keeper/capabilities/unlock.json")) as {
  windows: string[];
  permissions: string[];
};

const conf = JSON.parse(file("src-tauri/crates/keeper/tauri.conf.json")) as {
  app: { windows: { label: string }[] };
};

const iosConf = JSON.parse(file("src-tauri/crates/keeper/tauri.ios.conf.json")) as {
  app: { windows: { label: string }[] };
};

const label = /pub const UNLOCK_WINDOW_LABEL: &str = "([^"]+)";/.exec(UNLOCK_MODE_RS)?.[1];
const document = /const UNLOCK_DOCUMENT: &str = "([^"]+)";/.exec(UNLOCK_MODE_RS)?.[1];

describe("the standalone unlock window (Story 2.5)", () => {
  afterEach(() => {
    vi.clearAllMocks();
  });

  it("is created only by unlock_mode, never declared statically, with an empty capability grant", () => {
    expect(label).toBe("unlock");
    expect(document).toBe("unlock.html");
    expect(conf.app.windows.map((w) => w.label)).not.toContain(label);
    expect(iosConf.app.windows.map((w) => w.label)).toEqual(["main"]);
    expect(capability.windows).toEqual([label]);
    expect(capability.permissions).toEqual([]);
  });

  it("hardens WebView, navigation, process dumps, and read-only unwrap in unlock_mode.rs", () => {
    // Ephemeral / zero persistent WebKitGTK data directory (M1).
    expect(UNLOCK_MODE_RS).toContain(".incognito(true)");
    // Navigation allowlist + zero static windows stripped from embedded config.
    expect(UNLOCK_MODE_RS).toContain(".on_navigation(navigation_allowed)");
    expect(UNLOCK_MODE_RS).toContain("context.config_mut().app.windows.clear()");
    // Read-only unwrap: zero disk writes on wrong/misspelt keys (M2).
    expect(UNLOCK_MODE_RS).toContain(".unwrap_read_only(");
    expect(UNLOCK_MODE_RS).not.toContain("Protection::unlock(");
    // Process dump hardening (M6).
    expect(UNLOCK_MODE_RS).toContain("crate::shell_fd::harden_process()");
    // Zero plugins, zero AppState, zero custom media/file protocols.
    expect(UNLOCK_MODE_RS).not.toContain(".plugin(");
    expect(UNLOCK_MODE_RS).not.toContain("AppState");
    expect(UNLOCK_MODE_RS).not.toContain("register_asynchronous_uri_scheme_protocol");
  });

  it("builds unlock.html with zero localStorage and strict CSP injection", () => {
    expect(UNLOCK_HTML).not.toContain("localStorage");
    expect(UNLOCK_HTML).not.toContain("sessionStorage");
    expect(UNLOCK_HTML).toContain('src="/src/unlock-main.tsx"');
    expect(VITE_CONFIG).toContain('path.resolve(__dirname, "unlock.html")');
    expect(VITE_CONFIG).toContain("unlockCspPlugin()");
    expect(CSP_PLUGIN).toContain("Content-Security-Policy");
    expect(CSP_PLUGIN).toContain("default-src 'none'");
    expect(CSP_PLUGIN).toContain("connect-src 'self' ipc: http://ipc.localhost");
    expect(CSP_PLUGIN).toContain("form-action 'none'");
    const built = withUnlockCsp(file("unlock.html"));
    expect(built).toContain('http-equiv="Content-Security-Policy"');
    expect(built).toContain("sha256-");
    expect(built).not.toContain("https:");
  });

  it("isolates unlock-main.tsx from client.ts, stores, and crash reporting, and resolves exactly its 3 IPC commands", () => {
    for (const source of [UNLOCK_MAIN, UNLOCK_IPC]) {
      expect(source).not.toContain("@/lib/ipc/client");
      expect(source).not.toContain("@/lib/stores/");
      expect(source).not.toContain("crash");
      expect(source).not.toContain("localStorage");
    }
    const found = windowCommands("src/unlock-main.tsx");
    expect(found.unresolved).toEqual([]);
    expect([...found.commands].sort()).toEqual(["unlock_retry", "unlock_state", "unlock_submit"]);
  });

  it("sends secrets as raw Uint8Array bytes and zeroes the buffer in finally on both success and error", async () => {
    const mockedInvoke = vi.mocked(tauriInvoke);
    let captured: Uint8Array | undefined;

    mockedInvoke.mockImplementationOnce(async (_cmd, args) => {
      captured = args as Uint8Array;
      expect(captured).toBeInstanceOf(Uint8Array);
      expect(new TextDecoder().decode(captured)).toBe("secret-1p-key");
      return { outcome: "entry_refused", screen: "entry", message: null };
    });

    await unlockSubmit("entry", "secret-1p-key");
    expect(captured).toBeDefined();
    expect(Array.from(captured ?? [])).toEqual(new Array("secret-1p-key".length).fill(0));

    let capturedOnError: Uint8Array | undefined;
    mockedInvoke.mockImplementationOnce(async (_cmd, args) => {
      capturedOnError = args as Uint8Array;
      throw new Error("ipc failed");
    });

    await expect(unlockSubmit("recovery", "ABCD-EFGH")).rejects.toThrow("ipc failed");
    expect(capturedOnError).toBeDefined();
    expect(Array.from(capturedOnError ?? [])).toEqual(new Array("ABCD-EFGH".length).fill(0));
  });
});
