import { describe, expect, it } from "vitest";
import { classifyAddress, defaultTitleForAddress, firstDroppedAddress } from "./classify-address";

describe("classifyAddress (Story 4.1 seam for Story 4.2)", () => {
  it("classifies ordinary web URLs as web-page items with a readable default title", () => {
    const result = classifyAddress("  https://example.org/guides/notes  ");
    expect(result).toEqual({
      kind: "web-page",
      address: "https://example.org/guides/notes",
      defaultTitle: "example.org — notes",
    });
  });

  it("treats Google Docs, Sheets, Slides, Forms and Drive URLs as ordinary web-page items in 4.1", () => {
    const urls = [
      "https://docs.google.com/document/d/1abcDEF_234/edit",
      "https://docs.google.com/spreadsheets/d/1sheetXYZ/edit#gid=0",
      "https://docs.google.com/presentation/d/1slides999/edit",
      "https://docs.google.com/forms/d/e/1FAIpQLSe/viewform",
      "https://drive.google.com/drive/folders/1folderId",
      "https://drive.google.com/file/d/1fileId/view",
    ];
    for (const url of urls) {
      const classified = classifyAddress(url);
      expect(classified?.kind).toBe("web-page");
      expect(classified?.address).toBe(url);
      expect(classified?.defaultTitle.length).toBeGreaterThan(0);
    }
  });

  it("classifies program addresses with their scheme", () => {
    const classified = classifyAddress("obsidian://open?vault=alpha&file=Plan");
    expect(classified).toMatchObject({
      kind: "program",
      scheme: "obsidian",
      address: "obsidian://open?vault=alpha&file=Plan",
    });
  });

  it("returns null for plain text, refused schemes, or multi-token text", () => {
    expect(classifyAddress("just some note text")).toBeNull();
    expect(classifyAddress("javascript:alert(1)")).toBeNull();
    expect(classifyAddress("https://example.org and more text")).toBeNull();
    expect(classifyAddress("")).toBeNull();
  });

  it("extracts the first address from text/uri-list ignoring comment lines, else falls back to text/plain", () => {
    expect(
      firstDroppedAddress(
        "# browser bookmark\r\nhttps://example.org/page\r\nhttps://other.example/",
        "",
      ),
    ).toBe("https://example.org/page");
    expect(firstDroppedAddress("", "  https://example.org/plain  ")).toBe(
      "https://example.org/plain",
    );
    expect(firstDroppedAddress("# comment only", "not a url")).toBeNull();
  });

  it("keeps default titles concise", () => {
    const title = defaultTitleForAddress(`https://example.org/${"a".repeat(120)}`);
    expect(title.length).toBeLessThanOrEqual(80);
  });
});
