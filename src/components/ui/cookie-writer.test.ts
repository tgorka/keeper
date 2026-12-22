/** What keeper remembers of its own look, with a cookie jar and without one. */
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { readCookies, writeCookie } from "./cookie-writer";

const YEAR = "; path=/; max-age=31536000; samesite=lax";
/** `localStorage` as a browser has it; Node's own is not there without a file. */
function memory(): Storage {
  const kept = new Map<string, string>();
  return {
    get length() {
      return kept.size;
    },
    key: (at) => [...kept.keys()][at] ?? null,
    getItem: (key) => kept.get(key) ?? null,
    setItem: (key, value) => void kept.set(key, value),
    removeItem: (key) => void kept.delete(key),
    clear: () => kept.clear(),
  };
}

const read = (name: string) =>
  readCookies()
    .split("; ")
    .find((pair) => pair.startsWith(`${name}=`));

beforeEach(() => {
  vi.stubGlobal("localStorage", memory());
});

afterEach(() => {
  vi.restoreAllMocks();
  for (const name of ["keeper_a", "keeper_b"]) writeCookie(`${name}=; path=/; max-age=0`);
  vi.unstubAllGlobals();
});

describe("a page with a jar", () => {
  it("keeps a choice there, and nothing beside it", () => {
    writeCookie(`keeper_a=light%3Adusk${YEAR}`);
    expect(document.cookie).toContain("keeper_a=light%3Adusk");
    expect(read("keeper_a")).toBe("keeper_a=light%3Adusk");
    expect(localStorage.length).toBe(0);
  });
});

/** As WebKitGTK has it for `tauri://localhost`: an assignment does nothing, and the jar reads empty. */
describe("a page without one", () => {
  beforeEach(() => {
    Object.defineProperty(document, "cookie", { configurable: true, get: () => "", set() {} });
  });
  // Its own again, from the prototype.
  afterEach(() => {
    Reflect.deleteProperty(document, "cookie");
  });

  it("still remembers each choice, the last one of a name", () => {
    writeCookie(`keeper_a=1${YEAR}`);
    writeCookie(`keeper_b=2${YEAR}`);
    writeCookie(`keeper_a=3${YEAR}`);
    expect(readCookies().split("; ").sort()).toEqual(["keeper_a=3", "keeper_b=2"]);
  });

  it("forgets one that is written away", () => {
    writeCookie(`keeper_a=1${YEAR}`);
    writeCookie("keeper_a=; path=/; max-age=0");
    expect(readCookies()).toBe("");
  });

  it("reads nothing from a store that is damaged, and starts it again", () => {
    localStorage.setItem("keeper.cookies", '{"keeper_a":7,"keeper_b":"other=1"}');
    expect(readCookies()).toBe("");
    localStorage.setItem("keeper.cookies", "[");
    expect(readCookies()).toBe("");
    writeCookie(`keeper_a=1${YEAR}`);
    expect(readCookies()).toBe("keeper_a=1");
  });

  it("takes the choice though it cannot be remembered", () => {
    vi.spyOn(localStorage, "setItem").mockImplementation(() => {
      throw new DOMException("full", "QuotaExceededError");
    });
    expect(() => writeCookie(`keeper_a=1${YEAR}`)).not.toThrow();
  });
});

it("prefers the jar once there is one, and drops what stood beside it", () => {
  localStorage.setItem("keeper.cookies", '{"keeper_a":"keeper_a=old"}');
  writeCookie(`keeper_a=new${YEAR}`);
  expect(read("keeper_a")).toBe("keeper_a=new");
  expect(JSON.parse(localStorage.getItem("keeper.cookies") ?? "")).toEqual({});
});
