/**
 * `graph.find`'s input rules as the search panel checks them (`find.rs` `parse`): tags folded as
 * `tag::normalise` folds them, property keys as `value::property_key` admits them.
 */
import { describe, expect, it } from "vitest";
import { filterKey, normaliseTag, parsePropertyFilter } from "./find-rules";
import { characters } from "./find-words";

describe("normaliseTag", () => {
  it("folds as the protocol's normalise does", () => {
    expect(normaliseTag("  Client/Acme ")).toBe("client/acme");
    expect(normaliseTag("##project")).toBe("project");
    expect(normaliseTag("my tag")).toBe("my-tag");
    expect(normaliseTag("a / b")).toBe("a/b");
    expect(normaliseTag("/a//b/")).toBe("a/b");
    expect(normaliseTag("Ząb")).toBe("ząb");
  });

  it("refuses what is not a tag", () => {
    expect(normaliseTag("#---")).toBeNull();
    expect(normaliseTag("   ")).toBeNull();
    expect(normaliseTag("#")).toBeNull();
  });
});

describe("property filters", () => {
  it("admits a custom key and refuses reserved, structural, quoted or empty ones", () => {
    expect(filterKey("okf:weather")).toBe(true);
    expect(filterKey("constructor")).toBe(true);
    expect(filterKey("")).toBe(false);
    expect(filterKey("$locator")).toBe(false);
    expect(filterKey("title")).toBe(false);
    expect(filterKey('a"b')).toBe(false);
    expect(filterKey("a\\b")).toBe(false);
    expect(filterKey("a\u0001b")).toBe(false);
    expect(filterKey("k".repeat(257))).toBe(false);
  });

  it("splits at the first = and says why a filter is refused", () => {
    expect(parsePropertyFilter("okf:note=a=b")).toEqual({
      ok: true,
      key: "okf:note",
      value: "a=b",
    });
    expect(parsePropertyFilter("=val")).toMatchObject({ ok: false });
    expect(parsePropertyFilter("novalue")).toMatchObject({ ok: false });
  });

  it("counts characters as Rust does, not UTF-16 units", () => {
    expect(characters("🌊")).toBe(1);
  });
});
