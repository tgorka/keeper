import { afterEach, expect, it } from "vitest";
import { besideTheBars, offTheBars } from "./safe-area";

const root = document.documentElement;
afterEach(() => root.removeAttribute("style"));

it("adds nothing where the system has no bars", () => {
  expect(offTheBars()).toEqual({ top: 0, right: 0, bottom: 0, left: 0 });
  expect(besideTheBars(8)).toEqual({ top: 8, right: 8, bottom: 8, left: 8 });
});

it("keeps a menu off a taskbar, beside the air it asked for", () => {
  root.style.setProperty("--safe-top", "24px");
  root.style.setProperty("--safe-bottom", "60px");
  expect(besideTheBars(12)).toEqual({ top: 36, right: 12, bottom: 72, left: 12 });
  expect(besideTheBars({ bottom: 5 })).toEqual({ top: 24, right: 0, bottom: 65, left: 0 });
});
