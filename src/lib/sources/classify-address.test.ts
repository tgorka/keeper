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

  it("recognises Google Docs, Sheets, Slides, Forms (editable) and Drive URLs as google items (Story 4.2)", () => {
    const cases: readonly { url: string; include: string; service: string }[] = [
      {
        url: "https://docs.google.com/document/d/1abcDEF_234/edit",
        include: "file:1abcDEF_234",
        service: "docs",
      },
      {
        url: "https://docs.google.com/spreadsheets/d/1sheetXYZ/edit#gid=0",
        include: "file:1sheetXYZ",
        service: "sheets",
      },
      {
        url: "https://docs.google.com/presentation/d/1slides999/edit",
        include: "file:1slides999",
        service: "slides",
      },
      {
        url: "https://docs.google.com/forms/d/1formId/edit",
        include: "file:1formId",
        service: "forms",
      },
      {
        url: "https://drive.google.com/drive/folders/1folderId",
        include: "folder:1folderId",
        service: "drive",
      },
      {
        url: "https://drive.google.com/file/d/1fileId/view",
        include: "file:1fileId",
        service: "drive",
      },
    ];
    for (const { url, include, service } of cases) {
      const classified = classifyAddress(url);
      expect(classified?.kind).toBe("google");
      expect(classified?.address).toBe(url);
      expect(classified?.defaultTitle.length).toBeGreaterThan(0);
      if (classified?.kind === "google") {
        expect(classified.google.include).toBe(include);
        expect(classified.google.service).toBe(service);
      }
    }
  });

  it("keeps published Google links without a usable Drive ID as ordinary web-page items", () => {
    const urls = [
      "https://docs.google.com/forms/d/e/1FAIpQLSe/viewform",
      "https://docs.google.com/document/d/e/2PACX-1vSomeToken/pub",
      "http://docs.google.com/document/d/1abcDEF/edit",
      "https://docs.google.com.example.org/document/d/1abcDEF/edit",
    ];
    for (const url of urls) {
      expect(classifyAddress(url)?.kind).toBe("web-page");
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
