import { readFileSync } from "node:fs";
import { resolve } from "node:path";
import { beforeEach, describe, expect, it, vi } from "vitest";
import type { WetInkStateVm } from "@/lib/ipc/gen/WetInkStateVm";
import type { WetInkStepVm } from "@/lib/ipc/gen/WetInkStepVm";

const { wetInk, listenWetInk } = vi.hoisted(() => ({
  wetInk: vi.fn<(step: WetInkStepVm) => Promise<WetInkStateVm>>(),
  listenWetInk: vi.fn<(onState: (state: WetInkStateVm) => void) => Promise<() => void>>(),
}));
vi.mock("@/lib/ipc/client", () => ({ wetInk, listenWetInk }));
vi.mock("@/lib/failure", () => ({ logFailure: () => () => {} }));

import type { NativeWetInk } from "./wet-ink";
import { pressureFactor, type WetInkStyle } from "./wet-ink";

const STYLE: WetInkStyle = {
  pen: { color: "#1a1f1c", width: 2.4, opacity: 1, pressed: true },
  area: { x: 0, y: 52, width: 1280, height: 748 },
  holes: [{ x: 12, y: 64, width: 52, height: 520 }],
};
const settle = () => new Promise((done) => setTimeout(done, 0));
const kinds = () => wetInk.mock.calls.map(([step]) => step.kind);

/** The layer's state, counted as the plugin counts it. */
let seq = 0;
const state = (on: boolean): WetInkStateVm => ({ on, seq });
const next = (on: boolean): WetInkStateVm => ({ on, seq: ++seq });
/** What the layer says of itself, on its event. */
let tell: (state: WetInkStateVm) => void = () => {};
let nativeWetInk: () => Promise<NativeWetInk | null>;

beforeEach(async () => {
  seq = 1;
  wetInk.mockReset();
  wetInk.mockImplementation(async () => state(true));
  listenWetInk.mockReset();
  listenWetInk.mockImplementation(async (onState) => {
    tell = onState;
    return () => {};
  });
  vi.resetModules();
  ({ nativeWetInk } = await import("./native-wet-ink"));
});

describe("nativeWetInk", () => {
  it("answers null where there is no layer, and where the shell fails", async () => {
    wetInk.mockResolvedValueOnce(state(false));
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
    let heard: (state: WetInkStateVm) => void = () => {};
    wetInk.mockImplementationOnce(() => new Promise((done) => (heard = done)));
    ink?.setStyle(STYLE);
    ink?.dried();
    await settle();
    expect(kinds()).toEqual(["start", "look"]);
    heard(state(true));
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
    wetInk.mockImplementation(async (step) => (step.kind === "start" ? next(false) : state(false)));
    page?.setStyle(STYLE);
    expect(page?.drawing).toBe(false);
    await settle();
    expect(page?.drawing).toBe(false);

    // Asked again with the next style, and there it is.
    wetInk.mockImplementation(async (step) => (step.kind === "start" ? next(true) : state(true)));
    page?.setStyle(STYLE);
    await settle();
    expect(page?.drawing).toBe(true);
  });

  it("is not drawing while its style has no pen, however well it was taken", async () => {
    const page = await nativeWetInk();
    page?.setStyle({ ...STYLE, pen: null });
    await settle();
    expect(page?.drawing).toBe(false);
    page?.setStyle(STYLE);
    // Asked for and not yet there.
    expect(page?.drawing).toBe(false);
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

  it("tells whoever listens when it is no longer drawing, for whatever reason", async () => {
    const page = await nativeWetInk();
    const seen: (boolean | undefined)[] = [];
    const stop = page?.subscribe(() => seen.push(page.drawing));
    page?.setStyle(STYLE);
    await settle();
    expect(seen[seen.length - 1]).toBe(true);
    tell(next(false));
    expect(seen[seen.length - 1]).toBe(false);
    tell(next(true));
    expect(seen[seen.length - 1]).toBe(true);
    // Another page takes the layer.
    await nativeWetInk();
    expect(seen[seen.length - 1]).toBe(false);
    stop?.();
    const count = seen.length;
    tell(next(false));
    expect(seen).toHaveLength(count);
  });

  it("tells a page under whose pen the layer went and is back at once", async () => {
    const page = await nativeWetInk();
    page?.setStyle(STYLE);
    await settle();
    // What the surface does: a stroke the layer drops is drawn on by the page, and hidden there.
    let takenOver = 0;
    page?.subscribe(() => {
      if (!page.drawing) {
        takenOver += 1;
        page.hide();
      }
    });
    tell(next(false));
    tell(next(true));
    await settle();
    expect(takenOver).toBe(1);
    expect(kinds()).toEqual(["start", "look", "hide"]);
    // The next stroke is the layer's again.
    expect(page?.drawing).toBe(true);
  });

  it("is not drawing while the surface is away, and again when it is back", async () => {
    const page = await nativeWetInk();
    page?.setStyle(STYLE);
    await settle();
    expect(page?.drawing).toBe(true);
    tell(next(false));
    expect(page?.drawing).toBe(false);
    tell(next(true));
    expect(page?.drawing).toBe(true);
    // The layer kept its style: nothing had to be said again.
    expect(kinds()).toEqual(["start", "look"]);
  });

  it("sends the style again when it changed while the surface was away", async () => {
    const page = await nativeWetInk();
    tell(next(false));
    wetInk.mockImplementation(async () => state(false));
    page?.setStyle(STYLE);
    await settle();
    expect(page?.drawing).toBe(false);
    wetInk.mockImplementation(async () => state(true));
    tell(next(true));
    expect(page?.drawing).toBe(false);
    await settle();
    expect(page?.drawing).toBe(true);
    expect(kinds()).toEqual(["start", "look", "look"]);
  });

  it("sends the style again when the surface came back before the answer of the last one", async () => {
    const page = await nativeWetInk();
    const away = next(false);
    tell(away);
    let answer: (state: WetInkStateVm) => void = () => {};
    wetInk.mockImplementationOnce(() => new Promise((done) => (answer = done)));
    page?.setStyle(STYLE);
    await settle();
    tell(next(true));
    answer(away);
    await settle();
    expect(page?.drawing).toBe(true);
    expect(kinds()).toEqual(["start", "look", "look"]);
  });

  it("believes the newer word when an older answer comes late", async () => {
    const page = await nativeWetInk();
    page?.setStyle(STYLE);
    await settle();
    let answer: (state: WetInkStateVm) => void = () => {};
    wetInk.mockImplementationOnce(() => new Promise((done) => (answer = done)));
    page?.dried();
    await settle();
    const old = state(true);
    tell(next(false));
    answer(old);
    await settle();
    expect(page?.drawing).toBe(false);
  });

  it("does not send a style the layer refuses in a circle", async () => {
    const page = await nativeWetInk();
    wetInk.mockImplementation(async () => ({ on: false, seq: 0 }));
    page?.setStyle(STYLE);
    await settle();
    await settle();
    expect(page?.drawing).toBe(false);
    expect(kinds()).toEqual(["start", "look"]);
  });

  it("does without a layer whose going nobody would hear of", async () => {
    listenWetInk.mockRejectedValueOnce(new Error("no events"));
    expect(await nativeWetInk()).toBeNull();
    expect(wetInk).not.toHaveBeenCalled();
    expect(await nativeWetInk()).not.toBeNull();
  });

  it("takes the running stroke away only from its own page", async () => {
    const first = await nativeWetInk();
    first?.setStyle(STYLE);
    first?.hide();
    await settle();
    expect(kinds()).toEqual(["start", "look", "hide"]);
    // The layer is still there for the next stroke.
    expect(first?.drawing).toBe(true);
    await nativeWetInk();
    first?.hide();
    await settle();
    expect(kinds()).toEqual(["start", "look", "hide", "start"]);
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
