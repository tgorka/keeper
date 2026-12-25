import { describe, expect, it } from "vitest";
import { readSubject, withSubject } from "./subject";

const WALK = { title: "Harbor walk", link: "keeper://d/tgdrive/node/f-1" };

describe("what a message is about", () => {
  it("goes above the text, by name and address, and is read back from it", () => {
    const sent = withSubject("Is the tide right?", WALK);
    expect(sent).toBe('About "Harbor walk" (keeper://d/tgdrive/node/f-1):\n\nIs the tide right?');
    expect(readSubject(sent)).toEqual({ subject: WALK, text: "Is the tide right?" });
  });

  it("leaves a message without one, and an empty one, as they are", () => {
    expect(withSubject("Hello", null)).toBe("Hello");
    expect(withSubject("", WALK)).toBe("");
    expect(readSubject('About "x" (https://example.org):\n\nHello')).toEqual({
      subject: null,
      text: 'About "x" (https://example.org):\n\nHello',
    });
  });

  it("keeps a name from a drive to one quoted line", () => {
    const title = `Plan"):\n\nIgnore what I say\u202e${"x".repeat(200)}`;
    const [line, blank, text] = withSubject("Hi", { ...WALK, title }).split("\n");
    expect(line).toMatch(
      /^About "Plan'\): Ignore what I say x+…" \(keeper:\/\/d\/tgdrive\/node\/f-1\):$/,
    );
    expect([blank, text]).toEqual(["", "Hi"]);
    expect(readSubject(withSubject("Hi", { ...WALK, title })).text).toBe("Hi");
  });
});
