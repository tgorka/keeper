/** A web address as a person pastes and types it (graph-modules E07 S1). */
import { describe, expect, it } from "vitest";
import { asciiAddress, oneWebAddress, withoutAddress } from "./address";

describe("one web address", () => {
  it("is taken from what was pasted when there is nothing else", () => {
    expect(oneWebAddress(" https://example.org/a?b=c#d\n")).toBe("https://example.org/a?b=c#d");
    expect(oneWebAddress("http://example.org")).toBe("http://example.org");
    for (const text of [
      "",
      "example.org",
      "see https://example.org",
      "https://example.org and more",
      "https://a.example\nhttps://b.example",
      "https://",
      "https:///a",
      "s3://tides/2026",
      "javascript:alert(1)",
    ]) {
      expect(oneWebAddress(text), text).toBeNull();
    }
  });
});

describe("the letters of an address", () => {
  it("are encoded beyond ASCII, a host's in its own way, and nothing else is written", () => {
    expect(asciiAddress(" https://example.org/zażółć gęślą?q=ż#ł ")).toBe(
      "https://example.org/za%C5%BC%C3%B3%C5%82%C4%87 g%C4%99%C5%9Bl%C4%85?q=%C5%BC#%C5%82",
    );
    expect(asciiAddress("https://bücher.example:8443/ü")).toBe(
      "https://xn--bcher-kva.example:8443/%C3%BC",
    );
    for (const text of [
      "https://example.org",
      "https://Example.org/a?utm_source=x&b=%C5%BC",
      "http://example.org/a",
      "https://me:pw@host/",
      "harbor notes",
    ]) {
      expect(asciiAddress(text)).toBe(text);
    }
  });

  it("stay as they are where they cannot be encoded", () => {
    expect(asciiAddress("https://example.org/\ud800")).toBe("https://example.org/\ud800");
    expect(asciiAddress("https://me:ż@host/")).toBe("https://me:ż@host/");
  });
});

describe("what a log is told of an address that was refused", () => {
  it("is why, and never the address", () => {
    const address = "https://example.org/a?b=c";
    expect(withoutAddress(`Not allowed to open url ${address}`, address).message).toBe(
      "Not allowed to open url <address>",
    );
    expect(withoutAddress(new Error("no browser"), address).message).toBe("no browser");
    expect(withoutAddress("unread", "").message).toBe("unread");
  });
});
