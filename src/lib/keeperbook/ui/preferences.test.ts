/** One truth for how a person writes: whoever follows it, in this window and in another. */
import { beforeEach, expect, it, vi } from "vitest";
import { readCookies, writeCookie } from "@/components/ui/cookie-writer";
import { forgetPenOnlyForTest, setPenOnly } from "@/lib/pen-only";
import { createPageTools } from "./page-tools";
import {
  changePen,
  changePreferences,
  DEFAULT_PREFERENCES,
  forgetPreferencesForTest,
  onPreferences,
  preferencesOf,
  readPreferences,
} from "./preferences";

beforeEach(() => {
  for (const pair of readCookies().split(";")) {
    writeCookie(`${pair.split("=")[0].trim()}=; path=/; max-age=0`);
  }
  forgetPenOnlyForTest();
  forgetPreferencesForTest();
});

/** Another window of keeper: the same cookie, and a memory of its own. */
async function otherWindow() {
  vi.resetModules();
  return { ...(await import("./preferences")), ...(await import("./page-tools")) };
}

it("tells whoever follows it of each change once, and gives the same object until then", () => {
  const heard = vi.fn();
  const stop = onPreferences(heard);
  const before = preferencesOf("mia");
  expect(preferencesOf("mia")).toBe(before);
  changePreferences({ leftHanded: true }, "mia");
  expect(heard).toHaveBeenCalledTimes(1);
  setPenOnly(true, "mia");
  expect(heard).toHaveBeenCalledTimes(2);
  expect(preferencesOf("mia")).toEqual({
    ...DEFAULT_PREFERENCES,
    leftHanded: true,
    penOnly: true,
  });
  window.dispatchEvent(new Event("focus"));
  expect(heard).toHaveBeenCalledTimes(2);
  stop();
});

it("an open page hears another window at the next focus", async () => {
  const other = await otherWindow();
  const tools = createPageTools("mia");
  const stop = tools.getState().follow("mia");
  other.changePreferences({ hideWhileWriting: false, pen: 2, eraser: "part" }, "mia");
  expect(tools.getState().preferences.hideWhileWriting).toBe(true);
  window.dispatchEvent(new Event("focus"));
  expect(tools.getState().preferences).toMatchObject({
    hideWhileWriting: false,
    pen: 2,
    eraser: "part",
  });
  stop();
});

it("two windows that never had the focus in between keep each other's choices, also in one pen", async () => {
  const other = await otherWindow();
  const here = createPageTools("mia");
  const there = other.createPageTools("mia");
  here.getState().prefer({ leftHanded: true });
  there.getState().prefer({ shapeHold: false });
  here.getState().editPen({ ink: "green" });
  there.getState().editPen({ width: 8 });
  there.getState().choosePen(1);
  // Pen 1 is the one in use here, whatever was chosen there.
  here.getState().editPen({ ink: "teal" });
  forgetPreferencesForTest();
  expect(readPreferences("mia")).toMatchObject({
    leftHanded: true,
    shapeHold: false,
    pen: 1,
    pens: [
      { ink: "teal", width: 8 },
      { ink: "blue", width: 3.2 },
      { ink: "red", width: 2.4 },
    ],
  });
});

it("is each account's own, and holds where nothing can be remembered", () => {
  vi.spyOn(Document.prototype, "cookie", "set").mockImplementation(() => {});
  vi.stubGlobal("localStorage", undefined);
  changePen(0, { ink: "red" }, "mia");
  changePreferences({ leftHanded: true }, "mia");
  window.dispatchEvent(new Event("focus"));
  expect(readPreferences("mia")).toMatchObject({
    leftHanded: true,
    pens: [{ ink: "red" }, {}, {}],
  });
  expect(readPreferences("leo")).toEqual(DEFAULT_PREFERENCES);
  vi.unstubAllGlobals();
  vi.restoreAllMocks();
});
