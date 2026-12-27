/**
 * What each of keeper's windows but the app window may ask of Tauri itself: all of it is named here,
 * with its reason, and nothing else is granted (D-53).
 *
 * Tauri's core commands take the label of any window and ask nothing about whose it is. `destroy`
 * closes the app window past its own question; `listen` takes a target, so a page hears what is sent to
 * another window, and one that listens for the app window's close request keeps it from closing;
 * `emit` speaks to every page as keeper does. No scope narrows them to the window that asks. So a page
 * that shows what other people wrote has none: it closes itself, and hears keeper on a channel it
 * gave, by keeper's own commands (`messages_window.rs`, `journey_window.rs`), which `window_gate.rs`
 * grants by label.
 *
 * A grant that is not in {@link GRANTED} fails here. Add one only when keeper's own command cannot do it.
 */
import { readdirSync, readFileSync } from "node:fs";
import { resolve } from "node:path";
import { describe, expect, it } from "vitest";

const SHELL = resolve(import.meta.dirname, "../../src-tauri/crates/keeper");
const read = (path: string) => JSON.parse(readFileSync(resolve(SHELL, path), "utf8"));

type Permission = string | { identifier: string; allow?: unknown[]; deny?: unknown[] };
interface Capability {
  identifier: string;
  windows?: string[];
  webviews?: string[];
  remote?: unknown;
  permissions: Permission[];
}

/** The one window that may ask Tauri for what it wants: keeper's app window. */
const APP = "main";

const WEB_LINKS =
  "a web or mail link opens in the browser once the person confirmed its address; it names no window";

/** What each other capability grants, and why. */
const GRANTED: Record<string, { windows: string[]; permissions: Record<string, string> }> = {
  messages: { windows: ["messages"], permissions: { "opener:allow-open-url": WEB_LINKS } },
  journey: { windows: ["journey-*"], permissions: { "opener:allow-open-url": WEB_LINKS } },
  "quick-capture": {
    windows: ["quick-capture", "quick-capture-*"],
    permissions: {
      "opener:allow-open-url": WEB_LINKS,
      "core:event:allow-listen":
        "it hears that it was shown, and that the set of capture windows changed; it could hear another window's too",
      "core:event:allow-unlisten": "the end of the same",
      "core:window:allow-start-dragging":
        "Tauri's own drag script asks for it: the window has no title bar. On another window it moves nothing the person does not drag",
      "core:window:allow-internal-toggle-maximize":
        "the same script, for a double click on what drags the window",
    },
  },
  voice: {
    windows: ["voice"],
    permissions: {
      "core:default":
        "it hears the voice's state; its page draws only that, takes no click and shows nothing anybody wrote",
    },
  },
  print: {
    windows: ["print-*"],
    permissions: {
      "core:default":
        "it says that the page is laid out; it is off screen, on macOS alone, for the time of one export",
    },
  },
  unlock: {
    windows: ["unlock"],
    permissions: {},
  },
};

const files = readdirSync(resolve(SHELL, "capabilities"));
const capabilities = files.map((file) => read(`capabilities/${file}`) as Capability);
const nameOf = (permission: Permission) =>
  typeof permission === "string" ? permission : permission.identifier;

describe("what keeper's windows may ask of Tauri", () => {
  it("is all in these files", () => {
    // Tauri reads other formats too, and takes capabilities from its config and from code.
    expect(files.filter((file) => !file.endsWith(".json"))).toEqual([]);
    for (const file of readdirSync(SHELL).filter((name) => /^tauri.*\.conf\.json$/.test(name))) {
      expect(read(file).app?.security?.capabilities, file).toBeUndefined();
    }
    const sources = readdirSync(resolve(SHELL, "src"), { recursive: true, encoding: "utf8" });
    const inCode = sources.filter(
      (file) =>
        file.endsWith(".rs") &&
        readFileSync(resolve(SHELL, "src", file), "utf8").includes(".add_capability("),
    );
    expect(inCode).toEqual([]);
  });

  it("is, for every window but the app's, what is named here and why", () => {
    const others = capabilities.filter(({ windows }) => windows?.join() !== APP);
    const granted = Object.fromEntries(
      others.map(({ identifier, windows, permissions }) => [
        identifier,
        { windows, permissions: permissions.map(nameOf).sort() },
      ]),
    );
    const named = Object.fromEntries(
      Object.entries(GRANTED).map(([identifier, { windows, permissions }]) => [
        identifier,
        { windows, permissions: Object.keys(permissions).sort() },
      ]),
    );
    expect(granted).toEqual(named);
  });

  it("goes to windows by their labels alone, and to no page from elsewhere", () => {
    for (const { identifier, windows, webviews, remote } of capabilities) {
      expect({ webviews, remote }, identifier).toEqual({ webviews: undefined, remote: undefined });
      expect(windows?.length, identifier).toBeGreaterThan(0);
    }
  });

  it("opens web and mail links only, wherever a page opens any", () => {
    for (const { identifier, windows, permissions } of capabilities) {
      if (windows?.join() === APP) continue;
      for (const permission of permissions) {
        if (!nameOf(permission).startsWith("opener:")) continue;
        expect(permission, identifier).toEqual({
          identifier: "opener:allow-open-url",
          allow: [{ url: "http://*" }, { url: "https://*" }, { url: "mailto:*" }],
        });
      }
    }
  });
});
