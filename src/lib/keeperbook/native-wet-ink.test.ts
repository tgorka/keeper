import { readFileSync } from "node:fs";
import { resolve } from "node:path";
import { beforeEach, describe, expect, it, vi } from "vitest";
import type { WetInkStepVm } from "@/lib/ipc/gen/WetInkStepVm";

const wetInk = vi.hoisted(() => vi.fn<(step: WetInkStepVm) => Promise<boolean>>());
vi.mock("@/lib/ipc/client", () => ({ wetInk }));
vi.mock("@/lib/failure", () => ({ logFailure: () => () => {} }));

import { nativeWetInk } from "./native-wet-ink";
import { pressureFactor, type WetInkStyle } from "./wet-ink";

const STYLE: WetInkStyle = {
  pen: { color: "#1a1f1c", width: 2.4, opacity: 1, pressed: true },
  area: { x: 0, y: 52, width: 1280, height: 748 },
  holes: [{ x: 12, y: 64, width: 52, height: 520 }],
};
const settle = () => new Promise((done) => setTimeout(done, 0));
const kinds = () => wetInk.mock.calls.map(([step]) => step.kind);

beforeEach(() => {
  wetInk.mockReset();
  wetInk.mockResolvedValue(true);
});

describe("nativeWetInk", () => {
  it("answers null where there is no layer, and where the shell fails", async () => {
    wetInk.mockResolvedValueOnce(false);
    expect(await nativeWetInk()).toBeNull();
    wetInk.mockRejectedValueOnce(new Error("no such command"));
    expect(await nativeWetInk()).toBeNull();
    // A failure does not block the next page.
    expect(await nativeWetInk()).not.toBeNull();
  });

  it("sends the look with the device's pixel ratio", async () => {
    vi.stubGlobal("devicePixelRatio", 2);
    const ink = await nativeWetInk();
    ink?.setStyle(STYLE);
    await settle();
    expect(wetInk).toHaveBeenLastCalledWith({ kind: "look", look: { ...STYLE, ratio: 2 } });
    vi.unstubAllGlobals();
  });

  it("sends one word after the other was heard", async () => {
    const ink = await nativeWetInk();
    let heard: (on: boolean) => void = () => {};
    wetInk.mockImplementationOnce(() => new Promise((done) => (heard = done)));
    ink?.setStyle(STYLE);
    ink?.dried();
    await settle();
    expect(kinds()).toEqual(["start", "look"]);
    heard(true);
    await settle();
    expect(kinds()).toEqual(["start", "look", "dried"]);
  });

  it("lets a page that closed late not take the layer from the one that opened", async () => {
    const first = await nativeWetInk();
    const second = await nativeWetInk();
    first?.release();
    first?.dried();
    second?.setStyle(STYLE);
    await settle();
    expect(kinds()).toEqual(["start", "start", "look"]);
    second?.release();
    second?.dried();
    await settle();
    expect(kinds()).toEqual(["start", "start", "look", "release"]);
  });

  it("comes back with a page that was hidden, but not over another page", async () => {
    const page = await nativeWetInk();
    page?.release();
    page?.setStyle(STYLE);
    await settle();
    expect(kinds()).toEqual(["start", "release", "start", "look"]);
    page?.release();
    const other = await nativeWetInk();
    page?.setStyle(STYLE);
    other?.dried();
    await settle();
    expect(kinds().slice(4)).toEqual(["release", "start", "dried"]);
  });

  it("is drawing only once the layer has said that it is up and has the style", async () => {
    const page = await nativeWetInk();
    expect(page?.drawing).toBe(false);
    page?.setStyle(STYLE);
    expect(page?.drawing).toBe(false);
    await settle();
    expect(page?.drawing).toBe(true);
    page?.release();
    expect(page?.drawing).toBe(false);

    // Back from hidden: the layer does not come up again, though it still takes a look.
    wetInk.mockImplementation(async (step) => step.kind !== "start");
    page?.setStyle(STYLE);
    expect(page?.drawing).toBe(false);
    await settle();
    expect(page?.drawing).toBe(false);

    // Asked again with the next style, and there it is.
    wetInk.mockResolvedValue(true);
    page?.setStyle(STYLE);
    await settle();
    expect(page?.drawing).toBe(true);
  });

  it("is not drawing for a page another one took the layer from, nor after a style it refused", async () => {
    const first = await nativeWetInk();
    first?.setStyle(STYLE);
    await settle();
    expect(first?.drawing).toBe(true);
    const second = await nativeWetInk();
    expect(first?.drawing).toBe(false);
    second?.setStyle(STYLE);
    await settle();
    expect(second?.drawing).toBe(true);
    wetInk.mockRejectedValueOnce(new Error("the ink's look is not readable"));
    second?.setStyle(STYLE);
    await settle();
    expect(second?.drawing).toBe(false);
  });

  it("gives the layer to the page that asked last", async () => {
    const pending = nativeWetInk();
    const next = nativeWetInk();
    expect(await pending).toBeNull();
    expect(await next).not.toBeNull();
  });
});

it("the native layer's width follows the page's formula", () => {
  const kotlin = readFileSync(
    resolve(
      import.meta.dirname,
      "../../../src-tauri/crates/keeper/gen/android/app/src/main/java/dev/tgorka/keeper/WetInkLayer.kt",
    ),
    "utf8",
  );
  const formula =
    /fun pressureFactor[^=]*=\s*([\d.]+)f \+ ([\d.]+)f \* pressure\.coerceIn\(0f, 1f\)/;
  const [, base, slope] = formula.exec(kotlin) ?? [];
  for (const pressure of [0, 0.3, 0.5, 1, 1.4]) {
    expect(Number(base) + Number(slope) * Math.min(1, pressure)).toBeCloseTo(
      pressureFactor(pressure),
      9,
    );
  }
});
