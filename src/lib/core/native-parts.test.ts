import { describe, expect, it } from "vitest";
import { createReassembler, type NativeMessage, type NativePart } from "@/lib/core/native-parts";

/** keeper-web-host's limit for one message, and the room a part's fields take. */
const PART_LIMIT = 1024 * 1024;
const PART_FIELDS = 512;

/** Split `line` as the host does: on character boundaries, at most half the room per slice. */
function split(line: string, id: number): NativePart[] {
  const room = PART_LIMIT - PART_FIELDS;
  const encoder = new TextEncoder();
  const slices: string[] = [];
  let current = "";
  let bytes = 0;
  for (const char of line) {
    const size = encoder.encode(char).length;
    if (bytes + size > room / 2) {
      slices.push(current);
      current = "";
      bytes = 0;
    }
    current += char;
    bytes += size;
  }
  if (current !== "") {
    slices.push(current);
  }
  return slices.map((data, index) => ({ type: "part", id, index, count: slices.length, data }));
}

function threeMegabyteLine(): string {
  const text = 'keeper "web" ż\\😀'.repeat((3 * 1024 * 1024) / 16);
  return JSON.stringify({ type: "reply", call_id: "01J", output: { text } });
}

describe("createReassembler", () => {
  it("joins a 3 MB line split as the host splits it", () => {
    const line = threeMegabyteLine();
    const parts = split(line, 7);
    expect(parts.length).toBeGreaterThanOrEqual(3);
    for (const part of parts) {
      expect(new TextEncoder().encode(JSON.stringify(part)).length).toBeLessThanOrEqual(PART_LIMIT);
    }
    const reassemble = createReassembler();
    const answers = parts.map((part) => reassemble(part));
    expect(answers.slice(0, -1).every((answer) => answer === null)).toBe(true);
    const last = answers[answers.length - 1];
    expect(last).toBe(line);
    expect(JSON.parse(last ?? "null").call_id).toBe("01J");
  });

  it("passes a whole frame through, before and after a long line", () => {
    const reassemble = createReassembler();
    const hello: NativeMessage = { type: "hello", wire: "keeper.wire.v1" };
    expect(reassemble(hello)).toBe(JSON.stringify(hello));
    const line = threeMegabyteLine();
    let last: string | null = null;
    for (const part of split(line, 1)) {
      last = reassemble(part);
    }
    expect(last).toBe(line);
    const reply: NativeMessage = { type: "reply", call_id: "X", output: {} };
    expect(reassemble(reply)).toBe(JSON.stringify(reply));
  });

  it("refuses a part out of order", () => {
    const parts = split(threeMegabyteLine(), 1);
    const reassemble = createReassembler();
    reassemble(parts[0] as NativePart);
    expect(() => reassemble(parts[2] as NativePart)).toThrow();
  });

  it("refuses a line that does not begin at its first part", () => {
    const parts = split(threeMegabyteLine(), 1);
    expect(() => createReassembler()(parts[1] as NativePart)).toThrow();
  });

  it("refuses a repeated part", () => {
    const parts = split(threeMegabyteLine(), 1);
    const reassemble = createReassembler();
    reassemble(parts[0] as NativePart);
    reassemble(parts[1] as NativePart);
    expect(() => reassemble(parts[1] as NativePart)).toThrow();
  });

  it("refuses a missing part: a whole frame or another line before the last part", () => {
    const parts = split(threeMegabyteLine(), 1);
    const frame = createReassembler();
    frame(parts[0] as NativePart);
    expect(() => frame({ type: "reply", call_id: "X" })).toThrow();
    const other = createReassembler();
    other(parts[0] as NativePart);
    expect(() => other({ ...(parts[1] as NativePart), id: 2 })).toThrow();
  });

  it("refuses a part that is not well formed", () => {
    const reassemble = createReassembler();
    expect(() => reassemble({ type: "part", id: 1, index: 1, count: 1, data: "x" })).toThrow();
    expect(() => reassemble({ type: "part", id: 1, index: 0, count: 0, data: "x" })).toThrow();
    expect(() => reassemble({ type: "part", id: 1, index: -1, count: 2, data: "x" })).toThrow();
  });
});
