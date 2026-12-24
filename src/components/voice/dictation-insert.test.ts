import { describe, expect, it } from "vitest";
import {
  bytesToBase64,
  createResampleState,
  encodePcm16Le,
  MIC_DENIED_SENTENCE,
  MIC_NOT_FOUND_SENTENCE,
  MIC_UNAVAILABLE_SENTENCE,
  mapMicrophoneError,
  resampleTo16k,
} from "./dictation-capture";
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

describe("dictation audio helpers", () => {
  it("resamples 48 kHz mono audio down to 16 kHz across chunk boundaries", () => {
    const state = createResampleState();
    const chunkA = new Float32Array(480).fill(0.5);
    const chunkB = new Float32Array(480).fill(-0.25);
    const outA = resampleTo16k(chunkA, 48_000, state);
    const outB = resampleTo16k(chunkB, 48_000, state);
    expect(outA.length).toBe(160);
    expect(outB.length).toBe(160);
    expect(outA[0]).toBeCloseTo(0.5, 4);
    expect(outB[10]).toBeCloseTo(-0.25, 4);
  });

  it("encodes Float32 samples to little-endian signed PCM16 and base64", () => {
    const pcm = encodePcm16Le(new Float32Array([0, 1, -1, 0.5]));
    expect(pcm.byteLength).toBe(8);
    const view = new DataView(pcm.buffer);
    expect(view.getInt16(0, true)).toBe(0);
    expect(view.getInt16(2, true)).toBe(32_767);
    expect(view.getInt16(4, true)).toBe(-32_768);
    expect(view.getInt16(6, true)).toBe(16_384);
    expect(bytesToBase64(pcm)).toBe(Buffer.from(pcm).toString("base64"));
  });

  it("maps microphone errors into distinct human sentences", () => {
    const denied = new Error("Permission denied");
    denied.name = "NotAllowedError";
    expect(mapMicrophoneError(denied)).toEqual({
      reason: "no_permission",
      message: MIC_DENIED_SENTENCE,
    });

    const missing = new Error("Requested device not found");
    missing.name = "NotFoundError";
    expect(mapMicrophoneError(missing)).toEqual({
      reason: "no_microphone",
      message: MIC_NOT_FOUND_SENTENCE,
    });

    const busy = new Error("Hardware in use");
    busy.name = "NotReadableError";
    expect(mapMicrophoneError(busy)).toEqual({
      reason: "mic_unavailable",
      message: MIC_UNAVAILABLE_SENTENCE,
    });
  });
});
