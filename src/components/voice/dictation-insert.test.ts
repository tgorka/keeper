import { describe, expect, it } from "vitest";
import { insertDictatedText } from "./dictation-insert";

describe("insertDictatedText (story 2.7, C2-REQ-20)", () => {
  it("inserts into an empty draft and places cursor at end", () => {
    expect(insertDictatedText("", "check the build", { start: 0, end: 0 })).toEqual({
      value: "check the build",
      cursor: 15,
    });
  });

  it("adds a space after /nixi when cursor is right after the command", () => {
    expect(insertDictatedText("/nixi", "check the build", { start: 5, end: 5 })).toEqual({
      value: "/nixi check the build",
      cursor: 21,
    });
  });

  it("does not double-space when /nixi already has a trailing space", () => {
    expect(insertDictatedText("/nixi ", "check the build", { start: 6, end: 6 })).toEqual({
      value: "/nixi check the build",
      cursor: 21,
    });
  });

  it("inserts at a mid-sentence cursor while preserving surrounding typed text", () => {
    expect(insertDictatedText("Please check now", "the build", { start: 12, end: 12 })).toEqual({
      value: "Please check the build now",
      cursor: 22,
    });
  });

  it("replaces an active selection range and keeps text outside it", () => {
    expect(insertDictatedText("hello old world", "new", { start: 6, end: 9 })).toEqual({
      value: "hello new world",
      cursor: 9,
    });
  });

  it("does not add a leading space before punctuation", () => {
    expect(insertDictatedText("Done", ", thanks.", { start: 4, end: 4 })).toEqual({
      value: "Done, thanks.",
      cursor: 13,
    });
  });

  it("leaves draft unchanged when dictated text is blank", () => {
    expect(insertDictatedText("keep me", "   ", { start: 4, end: 4 })).toEqual({
      value: "keep me",
      cursor: 4,
    });
  });
});
