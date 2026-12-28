import { describe, expect, it } from "vitest";
import {
  fileName,
  folderName,
  isFolderOf,
  isSavedPanel,
  nameSafe,
  proposedName,
  readFileName,
} from "@/lib/stores/a2ui/saved-names";

const AT = new Date(2026, 11, 26, 4, 15);

describe("the name of a saved state (D-125)", () => {
  it("is the time and what the person typed, with nothing a link or a drive stops at", () => {
    expect(fileName(AT, "Before the review")).toBe("2026-12-26-0415-Before-the-review.panel.json");
    expect(fileName(AT, " a/b\\c [d] (e)\n#f ")).toBe("2026-12-26-0415-a-b-c-d-e-f.panel.json");
    expect(fileName(AT, "Łąka o świcie")).toBe("2026-12-26-0415-Łąka-o-świcie.panel.json");
    expect(fileName(AT, "../..")).toBe("2026-12-26-0415.panel.json");
  });

  it("holds no character that hides or turns text", () => {
    expect(nameSafe("a\u202Eb\u200Bc\u0000d")).toBe("a-b-c-d");
  });

  it("is 80 characters at most, the number with it, and cuts no character in half", () => {
    const long = "🐦".repeat(100);
    for (const again of [1, 2, 12]) {
      const stem = fileName(AT, long, again).replace(/\.panel\.json$/, "");
      expect([...stem].length).toBeLessThanOrEqual(80);
      // Half of a pair cannot be encoded.
      expect(() => encodeURIComponent(stem)).not.toThrow();
      expect(stem.endsWith(again === 1 ? "🐦" : `-${again}`)).toBe(true);
    }
  });

  it("is read back as the person typed it, dashes as spaces", () => {
    expect(readFileName(fileName(AT, "Before the review"))).toEqual({
      name: "Before the review",
      at: AT,
    });
    expect(readFileName("2026-12-26-0415.panel.json")).toEqual({ name: "Saved state", at: AT });
    expect(readFileName("2026-13-41-0415-x.panel.json").at).toBeNull();
    expect(readFileName("birds.panel.json")).toEqual({ name: "birds", at: null });
  });

  it("proposes the clock and nothing of the panel's", () => {
    expect(proposedName(AT)).toBe("Saved at 04:15");
  });
});

describe("which file is a saved state", () => {
  it.each([
    ["2026-12-26-0415-a.panel.json", true],
    ["A.PANEL.JSON", true],
    ["a.panel (2).json", true],
    ["a.panel-2026-12-26.json", true],
    ["a.panels.json", false],
    ["a.panel.md", false],
    ["panel.json", false],
  ])("%s: %s", (name, is) => {
    expect(isSavedPanel(name)).toBe(is);
  });
});

describe("the folder of a panel", () => {
  it("is its title made safe, and counts where another has it", () => {
    expect(folderName("Dawn bird count")).toBe("Dawn-bird-count");
    expect(folderName("Dawn bird count", 2)).toBe("Dawn-bird-count-2");
    expect(folderName(" / ")).toBe("Panel");
  });

  it("is told for one of its title by the name, whatever its number and case", () => {
    expect(isFolderOf("dawn-bird-count-3", "Dawn bird count")).toBe(true);
    expect(isFolderOf("Dawn-bird-counts", "Dawn bird count")).toBe(false);
    expect(isFolderOf("Dawn-bird-count-two", "Dawn bird count")).toBe(false);
  });
});
