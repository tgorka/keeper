import { describe, expect, it } from "vitest";
import { newPageText } from "./format";
import { isConflictCopy, isPageName, pageTitle, saysPage } from "./page-name";
import { renamedPage, safeName, splitEnding } from "./page-naming";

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

  it("has one ending, however many dots are in it", () => {
    const copy = "Tuesday.page.sync-conflict-20261225-101112-tablet.html";
    for (const [name, stem] of [
      ["North ridge.page.html", "North ridge"],
      ["NORTH RIDGE.PAGE.HTML", "NORTH RIDGE"],
      ["Łąka v1.2.page.html", "Łąka v1.2"],
      [copy, "Tuesday"],
      ["report.pdf", "report"],
      ["South ridge.html", "South ridge"],
      ["a.page.html.md", "a.page.html"],
      ["notes", "notes"],
      [".env", ".env"],
    ]) {
      expect(splitEnding(name)).toEqual([stem, name.slice(stem.length)]);
    }
  });

  it("stays a page's whatever is typed for it, with its ending once", () => {
    for (const typed of [
      "South ridge",
      "  South ridge ",
      "South ridge.page.html",
      "South ridge.html",
      "South ridge.PAGE.HTML",
      "South ridge.Html",
      "South ridge.page",
      "South ridge.html.page.html",
      "South ridge.page.html.page.html",
      "South ridge .page.html",
    ]) {
      expect(renamedPage(typed, "North ridge.page.html"), typed).toBe("South ridge.page.html");
    }
    // What stands behind a dot is part of the name, and no other kind of file.
    expect(renamedPage("Week 52.1", "a.page.html")).toBe("Week 52.1.page.html");
    expect(renamedPage("plan.md", "a.page.html")).toBe("plan.md.page.html");
    for (const none of ["", "  ", ".page.html", ".html"]) {
      expect(renamedPage(none, "a.page.html"), none).toBe("");
    }
    expect(renamedPage("plan", "old.md")).toBeNull();
    expect(renamedPage("plan", "old.html")).toBeNull();
  });

  it("keeps a conflict copy one, until it is given a page's own ending", () => {
    const ending = ".page.sync-conflict-20261225-101112-tablet.html";
    expect(renamedPage("South", `North${ending}`)).toBe(`South${ending}`);
    expect(renamedPage(`South${ending}`, `North${ending}`)).toBe(`South${ending}`);
    expect(renamedPage("South.page.html", `North${ending}`)).toBe("South.page.html");
  });

  it("is told by the text where the file's name does not say it", () => {
    expect(saysPage(newPageText({ title: "South ridge", template: "dots" }))).toBe(true);
    expect(
      saysPage('<!doctype html><html lang="en"><body>data-keeper-page="1"</body></html>'),
    ).toBe(false);
    expect(saysPage("")).toBe(false);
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
