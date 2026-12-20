import { describe, expect, it } from "vitest";
import { isCallId, newCallId } from "./ulid";

describe("newCallId", () => {
  it("is a canonical ULID the wire takes as a call id", () => {
    for (let i = 0; i < 200; i += 1) {
      const id = newCallId();
      expect(id).toHaveLength(26);
      expect(isCallId(id), id).toBe(true);
    }
  });

  it("spells the time in its first ten characters", () => {
    const zeros = () => {};
    expect(newCallId(0, zeros)).toBe("00000000000000000000000000");
    // The ULID spec's own example time, 1469918176385 ms.
    expect(newCallId(1469918176385, zeros).slice(0, 10)).toBe("01ARYZ6S41");
    expect(newCallId(2 ** 48 - 1, zeros).slice(0, 10)).toBe("7ZZZZZZZZZ");
  });

  it("spells 80 random bits in its last sixteen", () => {
    const ones = (bytes: Uint8Array) => bytes.fill(0xff);
    expect(newCallId(0, ones).slice(10)).toBe("ZZZZZZZZZZZZZZZZ");
    const first = (bytes: Uint8Array) => {
      bytes.fill(0);
      bytes[0] = 0b1000_0100;
    };
    // 10000 10000 0…: two groups of 16.
    expect(newCallId(0, first).slice(10)).toBe("GG00000000000000");
  });

  it("refuses a time a ULID cannot hold", () => {
    expect(() => newCallId(2 ** 48)).toThrow(RangeError);
    expect(() => newCallId(-1)).toThrow(RangeError);
  });

  it("reads call ids as the wire does", () => {
    expect(isCallId("01ARYZ6S41TSV4RRFFQ69G5FAV")).toBe(true);
    expect(isCallId("81ARYZ6S41TSV4RRFFQ69G5FAV")).toBe(false);
    expect(isCallId("01aryz6s41tsv4rrffq69g5fav")).toBe(false);
    expect(isCallId("01ARYZ6S41TSV4RRFFQ69G5FAI")).toBe(false);
    expect(isCallId("01ARYZ6S41TSV4RRFFQ69G5FA")).toBe(false);
  });
});
