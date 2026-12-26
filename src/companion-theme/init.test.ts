/**
 * The companion window's document-start script (E01-REQ-14), run in jsdom with
 * its placeholders replaced the way the shell replaces them
 * (`companion_process/theme.rs`): JSON values.
 */
import { readFileSync } from "node:fs";
import { resolve } from "node:path";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import theme from "./keeper-theme.json";

const SOURCE = readFileSync(resolve(import.meta.dirname, "init.js"), "utf8");
const THEMES = "t3code:themes:v1";
const PICKED = "t3code:theme";
const MODE = "t3code:theme-appearance-mode";
const HALVES = "t3code:theme-halves:v1";
/** Whether T3 Code's thread list is unfolded, as its sidebar keeps it: absent is unfolded. */
const LIST = "chat_thread_sidebar_open";

// Node 25 and later declare a `localStorage` of their own, which is
// `undefined` without `--localstorage-file` and hides jsdom's: the page's
// storage is jsdom's.
const page = (globalThis as { jsdom?: { window: Window } }).jsdom?.window;
if (typeof localStorage === "undefined" && page) {
  Object.defineProperty(globalThis, "localStorage", {
    configurable: true,
    value: page.localStorage,
  });
}

const setItem = Storage.prototype.setItem;

/** Run the script as the window would on a page of `origin`. */
function run(origin: string, stored: unknown = theme) {
  const script = SOURCE.replace("__KEEPER_ORIGIN__", JSON.stringify(origin)).replace(
    "__KEEPER_THEME__",
    JSON.stringify(stored),
  );
  new Function(script)();
}

const themes = () => JSON.parse(localStorage.getItem(THEMES) ?? "null");
const flush = () => new Promise((done) => setTimeout(done, 0));

describe("the thread list of the companion window", () => {
  beforeEach(() => localStorage.clear());
  afterEach(() => {
    Storage.prototype.setItem = setItem;
    localStorage.clear();
    vi.restoreAllMocks();
  });

  it("starts folded, once: what the person does with it stays", () => {
    run(location.origin);
    expect(localStorage.getItem(LIST)).toBe("false");
    // Unfolded, and then opened again and again, by whichever keeper.
    localStorage.setItem(LIST, "true");
    run(location.origin);
    expect(localStorage.getItem(LIST)).toBe("true");
    // Were T3 Code to keep nothing for a list that is unfolded, it is the person's word all the same.
    localStorage.removeItem(LIST);
    run(location.origin);
    expect(localStorage.getItem(LIST)).toBeNull();
  });

  it("is left as the person has it already, and as keeper cannot read it", () => {
    for (const kept of ["true", "false", '{"open":true}', "", "{not json"]) {
      Storage.prototype.setItem = setItem;
      localStorage.clear();
      localStorage.setItem(LIST, kept);
      run(location.origin);
      expect(localStorage.getItem(LIST), kept).toBe(kept);
    }
  });

  it("is folded also where the themes cannot be read, and on no other page", () => {
    localStorage.setItem(THEMES, "{not json");
    run(location.origin);
    expect(localStorage.getItem(LIST)).toBe("false");
    localStorage.clear();
    run("http://127.0.0.1:1");
    expect(localStorage.length).toBe(0);
  });

  it("is T3 Code's own where storage refuses the write, and nothing is thrown", () => {
    // The record is written and the value is not: keeper does not try for ever.
    vi.spyOn(Storage.prototype, "setItem").mockImplementation(function (this: Storage, ...given) {
      if (given[0] === LIST) throw new Error("quota");
      setItem.apply(this, given);
    });
    expect(() => run(location.origin)).not.toThrow();
    expect(localStorage.getItem(LIST)).toBeNull();
    expect(localStorage.getItem(PICKED)).toBe("keeper");
  });
});

describe("the companion window's look", () => {
  beforeEach(() => localStorage.clear());
  afterEach(() => {
    Storage.prototype.setItem = setItem;
    localStorage.clear();
    vi.restoreAllMocks();
  });

  it("stores keeper's theme with both appearances and picks it, following the system", () => {
    localStorage.setItem(MODE, "dark");
    localStorage.setItem(HALVES, JSON.stringify({ light: "x", dark: "y" }));
    run(location.origin);
    expect(themes()).toEqual([theme]);
    expect(themes()[0].colors).toBeTruthy();
    expect(themes()[0].variants.light).toBeTruthy();
    expect(localStorage.getItem(PICKED)).toBe("keeper");
    expect(localStorage.getItem(MODE)).toBe("system");
    expect(localStorage.getItem(HALVES)).toBeNull();
  });

  it("keeps the person's own themes and replaces only what keeper wrote", () => {
    const mine = { id: "mine", label: "Mine", appearance: "light", colors: {} };
    const later = { id: "later", label: "Later", appearance: "dark", colors: {} };
    const old = { ...theme, colors: { ...theme.colors, canvas: theme.colors.text } };
    localStorage.setItem(THEMES, JSON.stringify([mine]));
    run(location.origin, old);
    localStorage.setItem(THEMES, JSON.stringify([...themes(), later]));
    expect(themes()).toEqual([mine, old, later]);
    run(location.origin);
    expect(themes(), "keeper's older colours are replaced").toEqual([mine, theme, later]);
    run(location.origin);
    expect(themes()).toEqual([mine, theme, later]);
  });

  it("is picked once: what the person chooses in T3 Code stays until keeper's changes", async () => {
    run(location.origin);
    localStorage.setItem(PICKED, "mine");
    localStorage.setItem(MODE, "light");
    for (let load = 0; load < 3; load += 1) {
      Storage.prototype.setItem = setItem;
      run(location.origin);
      expect([localStorage.getItem(PICKED), localStorage.getItem(MODE)]).toEqual(["mine", "light"]);
    }
    // The server's default may take the place of theirs: that is T3 Code's to say.
    localStorage.setItem(PICKED, "server-default");
    localStorage.setItem("t3code:default-theme-applied:v2:env-1", "server-default");
    await flush();
    expect(localStorage.getItem(PICKED)).toBe("server-default");
    // Another keeper comes with another theme.
    Storage.prototype.setItem = setItem;
    run(location.origin, { ...theme, label: "keeper 2" });
    expect(localStorage.getItem(PICKED)).toBe("keeper");
  });

  it("is theirs from the moment they choose, also before the next load", async () => {
    run(location.origin);
    localStorage.setItem(PICKED, "mine");
    await flush();
    localStorage.setItem(PICKED, "server-default");
    localStorage.setItem("t3code:default-theme-applied:v2:env-1", "server-default");
    await flush();
    expect(localStorage.getItem(PICKED)).toBe("server-default");
  });

  it("leaves a keeper theme the person edited, and picks it", () => {
    run(location.origin);
    // T3 Code writes the edited theme back whole, its keys in an order of its own.
    const { colors, ...rest } = theme;
    const edited = { colors: { ...colors, accent: colors.text }, ...rest };
    localStorage.setItem(THEMES, JSON.stringify([edited]));
    run(location.origin);
    expect(themes()).toEqual([edited]);
    expect(localStorage.getItem(PICKED)).toBe("keeper");
    // Put back as keeper wrote it, keys in another order, it is keeper's again.
    localStorage.setItem(THEMES, JSON.stringify([{ colors, ...rest }]));
    const next = { ...theme, label: "keeper 2" };
    run(location.origin, next);
    expect(themes()).toEqual([next]);
  });

  it("leaves a theme of keeper's id that keeper did not write", () => {
    const theirs = { id: "keeper", label: "Mine", appearance: "light", colors: {} };
    localStorage.setItem(THEMES, JSON.stringify([theirs]));
    run(location.origin);
    expect(themes()).toEqual([theirs]);
  });

  it("keeps what it cannot read, and picks nothing then", () => {
    for (const stored of ["{not json", JSON.stringify({ id: "keeper" }), "null", "42"]) {
      Storage.prototype.setItem = setItem;
      localStorage.clear();
      localStorage.setItem(THEMES, stored);
      localStorage.setItem(PICKED, "theirs");
      run(location.origin);
      expect(localStorage.getItem(THEMES), stored).toBe(stored);
      expect(localStorage.getItem(PICKED), stored).toBe("theirs");
    }
  });

  it("leaves another origin's storage untouched", () => {
    localStorage.setItem(PICKED, "theirs");
    localStorage.setItem(MODE, "light");
    localStorage.setItem(HALVES, "kept");
    run("http://127.0.0.1:1");
    expect(localStorage.getItem(THEMES)).toBeNull();
    expect(localStorage.getItem(PICKED)).toBe("theirs");
    expect(localStorage.getItem(MODE)).toBe("light");
    expect(localStorage.getItem(HALVES)).toBe("kept");
    expect(Storage.prototype.setItem).toBe(setItem);
  });

  it("picks keeper's theme again after the server's default is adopted, and says so", async () => {
    run(location.origin);
    const told = vi.fn();
    window.addEventListener("storage", told);
    // T3 Code adopts the server's default theme and records it.
    localStorage.setItem(PICKED, "server-default");
    localStorage.setItem(MODE, "dark");
    localStorage.setItem("t3code:default-theme-applied:v2:env-1", "server-default");
    expect(localStorage.getItem("t3code:default-theme-applied:v2:env-1")).toBe("server-default");
    await flush();
    window.removeEventListener("storage", told);
    expect(localStorage.getItem(PICKED)).toBe("keeper");
    expect(localStorage.getItem(MODE)).toBe("system");
    expect(told).toHaveBeenCalledTimes(1);
    expect((told.mock.calls[0][0] as StorageEvent).key).toBe(PICKED);
  });

  it("does not re-pick on any other write", async () => {
    run(location.origin);
    localStorage.setItem(PICKED, "chosen-by-the-person");
    sessionStorage.setItem("t3code:default-theme-applied:v2:env-1", "x");
    await flush();
    sessionStorage.clear();
    expect(localStorage.getItem(PICKED)).toBe("chosen-by-the-person");
  });

  it("changes nothing for the page when storage refuses a write", () => {
    const refused = new Error("quota");
    vi.spyOn(Storage.prototype, "setItem").mockImplementation(() => {
      throw refused;
    });
    expect(() => run(location.origin)).not.toThrow();
    // The page's own write is refused as it was, with the error it was.
    expect(() => localStorage.setItem("theirs", "1")).toThrow(refused);
    expect(localStorage.length).toBe(0);
  });

  it("changes nothing for the page when storage itself is refused", () => {
    const denied = vi.spyOn(window, "localStorage", "get").mockImplementation(() => {
      throw new DOMException("denied", "SecurityError");
    });
    expect(() => run(location.origin)).not.toThrow();
    denied.mockRestore();
    expect(Storage.prototype.setItem).toBe(setItem);
  });

  it("adds no listener and no link of keeper's to the page", () => {
    const listen = vi.spyOn(document, "addEventListener");
    run(location.origin);
    expect(listen).not.toHaveBeenCalled();
    expect(SOURCE).not.toContain("keeper://");
  });
});
