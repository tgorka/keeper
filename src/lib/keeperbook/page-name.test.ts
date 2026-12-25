import { describe, expect, it } from "vitest";
import { isConflictCopy, isPageName, pageTitle, safeName } from "./page-name";

describe("the name of a page", () => {
  it("knows a page and a conflict copy of one, and nothing else", () => {
    const copy = "Tuesday.page.sync-conflict-20261225-101112-tablet.html";
    expect(isPageName("Tuesday.page.html")).toBe(true);
    expect(isPageName("TUESDAY.PAGE.HTML")).toBe(true);
    expect(isPageName(copy)).toBe(true);
    expect(isConflictCopy(copy)).toBe(true);
    expect(isConflictCopy("Tuesday.page.html")).toBe(false);
    for (const other of [".page.html", "page.html", "a.html", "a.page.htm", "a.page.html.md"]) {
      expect(isPageName(other), other).toBe(false);
    }
    expect(pageTitle("Tuesday.page.html")).toBe("Tuesday");
    expect(pageTitle(copy)).toBe("Tuesday");
  });

  it("makes a name a file can have, and says where nothing is left", () => {
    expect(safeName("  Plan A/B \\ C  ")).toBe("Plan A-B - C");
    expect(safeName("..hidden")).toBe("hidden");
    expect(safeName("a\nb\u0000c")).toBe("a-b-c");
    for (const none of ["", "   ", "/", "..", "\u0000"]) expect(safeName(none), none).toBeNull();
    const long = safeName("ż".repeat(300));
    expect(new TextEncoder().encode(long ?? "").length).toBeLessThanOrEqual(160);
  });
});
