/**
 * The quick-capture windows' authority, checked on every machine (Story 45.15,
 * FR-191).
 *
 * **Why a TypeScript test for a Rust config file.** Tauri capability files are
 * window-scoped: a window whose label the `windows` list does not cover renders
 * perfectly and can invoke no plugin permission at all. It cannot hide, it
 * cannot close, it cannot be dragged and it cannot follow a link — and nothing
 * says so anywhere. The capability file's own description calls that "looks
 * like a frontend bug and is not".
 *
 * Story 45.15 turned one statically declared capture window into as many as the
 * user opens, each with a label derived at runtime, so this is precisely the
 * failure the story could most easily have shipped. `notes_window.rs` asserts
 * the same thing — but the `keeper` shell crate does not compile on Linux,
 * where most of this epic was written, so that assertion is prose on the
 * machine that needs it. This half runs everywhere.
 *
 * It follows `no-user-agent-gating.test.ts`, which is this repo's existing
 * idiom for an invariant that is about a file rather than about a function.
 */
import { readFileSync } from "node:fs";
import { resolve } from "node:path";
import { describe, expect, it } from "vitest";

const CAPABILITY = resolve(
  import.meta.dirname,
  "../../src-tauri/crates/keeper/capabilities/quick-capture.json",
);

const TAURI_CONF = resolve(import.meta.dirname, "../../src-tauri/crates/keeper/tauri.conf.json");

const capability = JSON.parse(readFileSync(CAPABILITY, "utf8")) as {
  description: string;
  windows: string[];
  permissions: (string | { identifier: string; allow?: unknown[] })[];
};

const conf = JSON.parse(readFileSync(TAURI_CONF, "utf8")) as {
  app: {
    windows: {
      label: string;
      url?: string;
      width?: number;
      height?: number;
      minWidth?: number;
      minHeight?: number;
      resizable?: boolean;
      alwaysOnTop?: boolean;
    }[];
  };
};

const CAPTURE_RS = readFileSync(
  resolve(import.meta.dirname, "../../src-tauri/crates/keeper-core/src/capture.rs"),
  "utf8",
);

/**
 * A `pub const NAME: (u32, u32) = (w, h);` out of `capture.rs`.
 *
 * `_` separators are stripped with a global regex rather than `replaceAll`,
 * which this project's `lib` target does not carry — raising `lib` is a
 * repo-wide decision and does not belong in a story about window sizes.
 */
function coreSize(name: string): [number, number] {
  const found = new RegExp(
    `pub const ${name}: \\(u32, u32\\) = \\((\\d[\\d_]*), (\\d[\\d_]*)\\);`,
  ).exec(CAPTURE_RS);
  expect(found, `${name} is no longer declared in capture.rs`).not.toBeNull();
  return [Number(found?.[1].replace(/_/g, "")), Number(found?.[2].replace(/_/g, ""))];
}

const CLIENT_TS = readFileSync(resolve(import.meta.dirname, "../lib/ipc/client.ts"), "utf8");

const NOTES_WINDOW_RS = readFileSync(
  resolve(import.meta.dirname, "../../src-tauri/crates/keeper/src/notes_window.rs"),
  "utf8",
);

const LIB_RS = readFileSync(
  resolve(import.meta.dirname, "../../src-tauri/crates/keeper/src/lib.rs"),
  "utf8",
);

const NOTES_COMMANDS_RS = readFileSync(
  resolve(import.meta.dirname, "../../src-tauri/crates/keeper/src/commands/notes.rs"),
  "utf8",
);

/**
 * One Rust function's body out of a shell-crate source, so an assertion about
 * WHERE a call sits cannot be satisfied by the same call somewhere else.
 *
 * Crude on purpose: from the signature to the first closing brace in column
 * zero, which is what `rustfmt` guarantees for a free function. A signature
 * that no longer exists fails loudly rather than returning the whole file and
 * quietly passing every `toContain` below.
 */
function rustBody(source: string, signature: string): string {
  const start = source.indexOf(signature);
  expect(start, `${signature} is no longer declared`).toBeGreaterThan(-1);
  const end = source.indexOf("\n}\n", start);
  expect(end, `${signature} has no closing brace in column zero`).toBeGreaterThan(start);
  return source.slice(start, end);
}

describe("the capture window's document", () => {
  it("is spelled the same by the static declaration and by the code that creates one", () => {
    // W3Recording's shape: *does this thing name something, and does anything
    // check the thing it names exists?* `capture.html` is named twice — by
    // `tauri.conf.json` for the prewarmed window and by `notes_window.rs`'s
    // `CAPTURE_DOCUMENT` for every window it creates — and nothing made the two
    // agree. Rename the file and the prewarmed window follows while every
    // window opened on a note loads nothing: the works-at-the-root,
    // breaks-everywhere-else shape, and a blank window says nothing about why.
    const declared = conf.app.windows.find((window) => window.url?.startsWith("capture."));
    expect(declared?.url, "tauri.conf.json no longer declares a capture document").toBeDefined();
    expect(NOTES_WINDOW_RS).toContain(`const CAPTURE_DOCUMENT: &str = "${declared?.url}";`);
  });
});

describe("the capture window's size", () => {
  const declared = () => {
    const window = conf.app.windows.find((entry) => entry.url?.startsWith("capture."));
    expect(window, "tauri.conf.json no longer declares a capture window").toBeDefined();
    return window;
  };

  /**
   * Story 46.15 made a capture window resizable, which made its size a value
   * with **three** namers: `tauri.conf.json` for the prewarmed window,
   * `CAPTURE_DEFAULT_SIZE` for every window `notes_window::open` builds, and
   * `Placement::window_size`, which answers it for a locked window that
   * remembers no size of its own (since Story 75.1 that is the only window it
   * answers it for — a lock no longer normalises a size the person chose). If
   * they drift, such a window is silently re-sized to a number nobody chose on
   * its first open — the window is *fine*, which is what makes it survive
   * review. `keeper-core` is the namer; the other two follow it.
   */
  it("is the same number in tauri.conf.json and in keeper-core", () => {
    const [width, height] = coreSize("CAPTURE_DEFAULT_SIZE");
    expect(declared()?.width).toBe(width);
    expect(declared()?.height).toBe(height);
  });

  /**
   * The floor is enforced twice on purpose — by the clamp, and by the window's
   * own `minWidth`/`minHeight` so the compositor refuses the drag before the
   * user gets there. A floor declared on only one of them is a floor the user
   * can drag straight through and then have keeper argue with on the next open.
   */
  it("declares the same floor the clamp enforces", () => {
    const [width, height] = coreSize("CAPTURE_MIN_SIZE");
    expect(declared()?.minWidth).toBe(width);
    expect(declared()?.minHeight).toBe(height);
    expect(NOTES_WINDOW_RS).toContain(".min_inner_size(CAPTURE_MIN_SIZE.0.into()");
  });

  /**
   * The prewarmed window boots LOCKED, whatever it was last set to, because
   * nothing has read a setting when `tauri.conf.json` is applied. Flipping this
   * to `true` would hand a resizable window to someone who never unlocked it,
   * and would make the lock's second verb a lie in the other direction.
   * `lib.rs`'s setup applies the remembered placement immediately afterwards.
   */
  it("boots the prewarmed window non-resizable, and the lock flips it", () => {
    expect(declared()?.resizable).toBe(false);
    expect(NOTES_WINDOW_RS).toContain("window.set_resizable(!placement.locked)");
  });
});

describe("the capture window's events", () => {
  /**
   * Every event name is written twice — once in `notes_window.rs` where it is
   * emitted, once in `client.ts` where it is listened for — and a `listen` on a
   * name nothing emits is the quietest failure in the codebase: no throw, no
   * rejection, no log, just a listener that never fires. Story 45.15 doubled the
   * exposure by adding a second event, and W2Media's framing is the reason this
   * is here at all: **before this wave there was one namer and nothing to
   * disagree with; adding the second namer created the hazard.**
   */
  it.each([
    ["CAPTURE_SHOWN_EVENT", "NOTES_CAPTURE_SHOWN_EVENT"],
    ["CAPTURE_WINDOWS_EVENT", "NOTES_CAPTURE_WINDOWS_EVENT"],
  ])("is emitted and listened for under one name (%s)", (rustName, tsName) => {
    const emitted = new RegExp(`pub const ${rustName}: &str = "([^"]+)";`).exec(NOTES_WINDOW_RS);
    expect(emitted, `${rustName} is no longer declared in notes_window.rs`).not.toBeNull();
    const listened = new RegExp(`export const ${tsName} = "([^"]+)";`).exec(CLIENT_TS);
    expect(listened, `${tsName} is no longer declared in client.ts`).not.toBeNull();
    expect(listened?.[1]).toBe(emitted?.[1]);
  });

  it("keeps the shown event per-window, which several windows made load-bearing", () => {
    // `emit` tells EVERY window; `emit_to` tells one. With a single capture
    // window the two are indistinguishable, which is exactly why the app-wide
    // version survived until this story — and with several, it makes raising one
    // window yank focus through all of them.
    expect(NOTES_WINDOW_RS).toContain("emit_to(window.label(), CAPTURE_SHOWN_EVENT");
  });
});

describe("the quick-capture capability", () => {
  it("covers the prewarmed window by its exact label", () => {
    // Read out of tauri.conf.json rather than written as a literal here: the
    // two files must agree, and a literal in the middle would agree with
    // neither if the declaration were renamed.
    const declared = conf.app.windows.find((window) => window.url?.startsWith("capture."));
    expect(declared, "tauri.conf.json no longer declares a capture window").toBeDefined();
    expect(capability.windows).toContain(declared?.label);
  });

  it("covers every window a second capture can be given, by glob", () => {
    // `keeper_core::capture::capture_label` builds `quick-capture-<16 hex>`.
    // Without this entry the second capture window matches nothing and is
    // inert; with an exact label instead of a glob it would match nothing too,
    // because the hash is not known until the note is.
    expect(capability.windows).toContain("quick-capture-*");
    const matcher = new RegExp(
      `^${"quick-capture-*".replace(/[.+?^${}()|[\]\\]/g, "\\$&").replace(/\*/g, ".*")}$`,
    );
    expect(matcher.test("quick-capture-cc4b3bd3e1a2a1ca")).toBe(true);
    // And it must not be so wide that it covers the main window, which has a
    // capability of its own and a very different one.
    expect(matcher.test("main")).toBe(false);
  });

  it("grants exactly the window permissions this story's chrome needs", () => {
    // Each of these is a control the user can see. A missing grant is a button
    // that renders and does nothing, which is the whole hazard. Nothing here calls
    // them by name: Tauri's drag script does, for `data-tauri-drag-region`.
    for (const permission of [
      // The unlocked window's drag (FR-192). An undecorated window has no title
      // bar, so this IS the lock icon's mechanism.
      "core:window:allow-start-dragging",
      // A double click on the same place.
      "core:window:allow-internal-toggle-maximize",
    ]) {
      expect(capability.permissions).toContain(permission);
    }
    // Escape and the close button are Rust's commands, which act on capture windows
    // alone; the window plugin's take the label of any window.
    for (const command of ["notes_capture_hide", "notes_capture_close"]) {
      expect(CLIENT_TS).toContain(`"${command}"`);
      expect(NOTES_COMMANDS_RS).toContain(`::${command},`);
    }
  });

  it("grants what mounting the real note editor drags in with it", () => {
    // Story 45.14 mounts NoteEditor here, and two of its controls are plugin
    // calls rather than our own commands: Attach a File opens a dialog, and a
    // link opens through the opener plugin. Either one missing is a control
    // that works in the main window and silently rejects in this one — the same
    // affordance with a different outcome, which is worse than not having it.
    // Attach a File's dialog is Rust's (`notes_attach_pick`), which attaches only what the person
    // chose: this page names no host path, so it needs no dialog permission of its own.
    expect(capability.permissions).not.toContain("dialog:allow-open");
    // The opener only for web and mail links: no `tel:`, no path, no reveal (journey E02 S4
    // security review).
    expect(capability.permissions).toContainEqual({
      identifier: "opener:allow-open-url",
      allow: [{ url: "http://*" }, { url: "https://*" }, { url: "mailto:*" }],
    });
    expect(capability.permissions).not.toContain("opener:default");
  });

  it("still refuses everything a capture window has no business doing", () => {
    // Least privilege is the file's whole premise, so the negative half is
    // asserted rather than assumed. `set-position` in particular: Rust places
    // these windows, and a webview that could place itself could place itself
    // off screen.
    //
    // `set-always-on-top` joins them for Story 48.4, and its absence is load
    // bearing rather than incidental: the pin button goes through the Rust
    // command `notes_capture_set_always_on_top` precisely BECAUSE the webview
    // cannot make this call. Granting it here would offer a second, quieter
    // path that skips the persistence — the flag would survive until the
    // window closed and no longer.
    for (const permission of [
      "core:window:allow-set-position",
      "core:window:allow-set-size",
      "core:window:allow-set-always-on-top",
      "core:window:allow-hide",
      "core:window:allow-close",
      "core:window:allow-set-focus",
      "deep-link:default",
      "global-shortcut:default",
    ]) {
      expect(capability.permissions).not.toContain(permission);
    }
  });

  it("describes what it grants, so the next reader is not told a lie", () => {
    // This file used to say "No opener, no dialog, no deep-link". Two of those
    // three are now false. A description that contradicts the permissions below
    // it is the shape that has already cost this epic an afternoon: a contract
    // stated in a comment and enforced nowhere.
    for (const [permission, word] of [
      ["opener:allow-open-url", "opener"],
      ["core:window:allow-start-dragging", "drag"],
    ] as const) {
      const granted = capability.permissions.some((p) =>
        typeof p === "string" ? p === permission : p.identifier === permission,
      );
      if (granted) {
        expect(capability.description.toLowerCase()).toContain(word);
        expect(capability.description).not.toMatch(new RegExp(`no ${word}`, "i"));
      }
    }
  });
});

/**
 * Epic 75's two rules live in `keeper-core` and are applied by the shell crate,
 * which does not compile on the machine most of this epic was written on. Every
 * `keeper-core` test can stay green while a call site that applies its answer is
 * deleted — so the call sites are read here, from the suite that runs
 * everywhere, exactly as this file already reads the event names and the sizes.
 *
 * A string match is a weak proof of behaviour and a strong proof of presence,
 * which is the failure mode these guard against: not a wrong rule, a rule
 * nobody applies.
 */
describe("the lock is off at every open and the pin is not", () => {
  it("is born unpinned, at the value keeper-core calls the default", () => {
    // Two namers again (Story 75.2, AD-259): `tauri.conf.json` for the
    // prewarmed window and `Placement::default()` for a row nothing was ever
    // stored under. A `true` here would float a panel over everything on a
    // fresh machine — the owner's second complaint — and would do it one frame
    // before any re-assert could correct it.
    const declared = conf.app.windows.find((entry) => entry.url?.startsWith("capture."));
    expect(declared, "tauri.conf.json no longer declares a capture window").toBeDefined();
    expect(declared?.alwaysOnTop).toBe(false);
    expect(CAPTURE_RS).toContain("always_on_top: false,");
  });

  it("routes every path that shows a capture window through opened()", () => {
    // Three call sites, one rule (AD-258). `Placement::opened` clearing the
    // lock is tested in `keeper-core`; that it is CALLED is only true here.
    expect(rustBody(LIB_RS, "pub fn run_with(mode: Mode) {")).toContain(".opened();");
    expect(rustBody(NOTES_WINDOW_RS, "pub fn open(app: &AppHandle")).toContain(
      "placement.opened()",
    );
    const reveal = rustBody(NOTES_WINDOW_RS, "fn reveal<R: Runtime>(");
    expect(reveal).toContain("placement.opened()");
    expect(reveal).toContain("Placement::default().opened()");
  });

  it("decides the hotkey's placement from whether the window answers, not from the lock", () => {
    // The defect this replaced: reading the VALUE of `is_resizable()` meant a
    // window the person locked this session was placed on the pointer's
    // monitor and then unlocked, and the next blur wrote that coordinate over
    // the position the padlock was pressed to keep.
    const reveal = rustBody(NOTES_WINDOW_RS, "fn reveal<R: Runtime>(");
    expect(reveal).toContain("window.is_resizable().is_ok()");
    expect(reveal).not.toContain("is_resizable().unwrap_or");
    // And the chrome is told, because the padlock it draws and the drag region
    // it depends on are both this function's effect.
    expect(reveal).toContain("announce(app);");
  });

  it("applies the remembered pin to the prewarmed window at boot", () => {
    // The one path the draft window actually takes. `notes_window::open`
    // re-asserts the flag too, but the draft never reaches it: the hotkey and
    // the tray read no settings by design, so without this line a pin the
    // owner set is lost at every relaunch — the only case a persisted flag
    // exists for.
    const boot = rustBody(LIB_RS, "pub fn run_with(mode: Mode) {");
    expect(boot).toContain("notes_window::set_always_on_top(");
    expect(boot).toContain("placement.always_on_top,");
  });
});
