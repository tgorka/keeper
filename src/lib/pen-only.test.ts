import { act, renderHook } from "@testing-library/react";
import { beforeEach, describe, expect, it, vi } from "vitest";
import { readCookies, writeCookie } from "@/components/ui/cookie-writer";
import {
  changePreferences,
  forgetPreferencesForTest,
  readPreferences,
} from "./keeperbook/ui/preferences";
import { forgetPenOnlyForTest, isPenOnly, onPenOnly, setPenOnly, usePenOnly } from "./pen-only";

beforeEach(() => {
  for (const pair of readCookies().split(";")) {
    writeCookie(`${pair.split("=")[0].trim()}=; path=/; max-age=0`);
  }
  forgetPenOnlyForTest();
  forgetPreferencesForTest();
});

describe("Pen only", () => {
  it("is off at first, and stays as it was set over a start of keeper", () => {
    expect(isPenOnly()).toBe(false);
    setPenOnly(true);
    forgetPenOnlyForTest();
    expect(isPenOnly()).toBe(true);
  });

  it("is still the one a build before this kept with the page's preferences", () => {
    const kept = encodeURIComponent(JSON.stringify({ penOnly: true, leftHanded: true, pen: 1 }));
    writeCookie(`keeper_keeperbook_.40mia.3aexample.2eorg=${kept}; path=/`);
    expect(isPenOnly("@mia:example.org")).toBe(true);
    expect(readPreferences("@mia:example.org")).toMatchObject({ penOnly: true, leftHanded: true });
    setPenOnly(false, "@mia:example.org");
    forgetPenOnlyForTest();
    // Nothing else of theirs went with it.
    expect(readPreferences("@mia:example.org")).toMatchObject({
      penOnly: false,
      leftHanded: true,
      pen: 1,
    });
  });

  it("is each account's own", () => {
    setPenOnly(true, "mia");
    expect([isPenOnly("mia"), isPenOnly("leo"), isPenOnly()]).toEqual([true, false, false]);
  });

  it("is not brought back by preferences that were read before it changed", () => {
    readPreferences("mia");
    setPenOnly(true, "mia");
    changePreferences({ leftHanded: true }, "mia");
    forgetPenOnlyForTest();
    expect(readPreferences("mia")).toMatchObject({ penOnly: true, leftHanded: true });
  });

  it("tells whoever follows it, once for each change", () => {
    const heard = vi.fn();
    const stop = onPenOnly(heard);
    const { result } = renderHook(() => usePenOnly("mia"));
    act(() => setPenOnly(true, "mia"));
    act(() => setPenOnly(true, "mia"));
    expect(result.current).toBe(true);
    expect(heard).toHaveBeenCalledTimes(1);
    stop();
    act(() => setPenOnly(false, "mia"));
    expect(result.current).toBe(false);
    expect(heard).toHaveBeenCalledTimes(1);
  });

  it("is taken over from another window with the next focus, and before anything is kept", async () => {
    const heard = vi.fn();
    const stop = onPenOnly(heard);
    expect(isPenOnly("mia")).toBe(false);
    vi.resetModules();
    const other = await import("./pen-only");
    other.setPenOnly(true, "mia");
    window.dispatchEvent(new Event("focus"));
    expect([isPenOnly("mia"), heard.mock.calls.length]).toEqual([true, 1]);
    // Without the focus in between: a page that is opened, and this window's own press.
    other.setPenOnly(false, "mia");
    expect(readPreferences("mia").penOnly).toBe(false);
    other.setPenOnly(true, "mia");
    setPenOnly(false, "mia");
    forgetPenOnlyForTest();
    expect(isPenOnly("mia")).toBe(false);
    stop();
  });

  it("is another window's word also where nobody here followed it when that was said", async () => {
    const before = renderHook(() => usePenOnly("mia"));
    expect(before.result.current).toBe(false);
    before.unmount();
    vi.resetModules();
    const other = await import("./pen-only");
    other.setPenOnly(true, "mia");
    window.dispatchEvent(new Event("focus"));
    expect(renderHook(() => usePenOnly("mia")).result.current).toBe(true);
  });

  it("holds for as long as keeper runs where nothing can be remembered", () => {
    vi.spyOn(Document.prototype, "cookie", "set").mockImplementation(() => {});
    vi.stubGlobal("localStorage", undefined);
    setPenOnly(true);
    window.dispatchEvent(new Event("focus"));
    expect([isPenOnly(), readPreferences("device").penOnly]).toEqual([true, true]);
    vi.unstubAllGlobals();
    vi.restoreAllMocks();
  });
});
