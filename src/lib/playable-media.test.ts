/** On Linux a sound of ours is read and played from memory; anywhere else, and for any other address, nothing is done to it. */
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import type { DesktopVm } from "@/lib/ipc/client";
import { platformStore } from "@/lib/stores/platform";
import { giveMedia, MOST_IN_MEMORY, MOST_UNASKED, whyNotPlayed } from "./playable-media";

const OURS = "keeper-recording://s1/audio.mp3";
const SLICE = 8 * 1024 * 1024;
let size = 5;
const asked: string[] = [];
const on = (chord: "linux" | "apple") =>
  platformStore.setState({ desktop: { chord } as unknown as DesktopVm });
beforeEach(() => {
  on("linux");
  size = 5;
  asked.length = 0;
  vi.spyOn(HTMLMediaElement.prototype, "play").mockResolvedValue();
  // As the handlers answer: from where it is asked, at most a slice.
  vi.stubGlobal(
    "fetch",
    vi.fn(async (_: string, { headers }: { headers: { Range: string } }) => {
      asked.push(headers.Range);
      const from = Number(/^bytes=(\d+)-$/.exec(headers.Range)?.[1]);
      const last = Math.min(from + SLICE, size) - 1;
      return {
        ok: true,
        status: 206,
        headers: new Headers({
          "Content-Type": "audio/mpeg",
          "Content-Range": `bytes ${from}-${last}/${size}`,
        }),
        blob: async () => ({ size: last - from + 1, type: "audio/mpeg" }) as Blob,
      };
    }),
  );
  vi.stubGlobal("Blob", class {});
  let made = 0;
  URL.createObjectURL = vi.fn(() => `blob:keeper/${++made}`);
  URL.revokeObjectURL = vi.fn();
});
afterEach(() => {
  platformStore.setState({ desktop: null });
  vi.unstubAllGlobals();
  vi.restoreAllMocks();
});

/** An element, and what whoever draws it hears of a failure. */
function element() {
  const audio = document.createElement("audio");
  const heard = vi.fn();
  audio.addEventListener("error", heard);
  return { audio, heard };
}
const fromMemory = (audio: HTMLMediaElement) =>
  vi.waitFor(() => expect(audio.getAttribute("src")).toMatch(/^blob:/));
const soon = () => new Promise((done) => setTimeout(done, 20));

it("gives the address itself on a Mac and on a phone, and a failure there changes nothing for the next", async () => {
  for (const system of [() => on("apple"), () => platformStore.setState({ desktop: null })]) {
    system();
    const { audio, heard } = element();
    giveMedia(audio, OURS)();
    expect(audio.getAttribute("src")).toBe(OURS);
    audio.dispatchEvent(new Event("error"));
    expect(heard).toHaveBeenCalledTimes(1);
    expect(whyNotPlayed(audio)).toBeNull();
    const next = element();
    giveMedia(next.audio, OURS);
    expect(next.audio.getAttribute("src")).toBe(OURS);
  }
  await soon();
  expect(fetch).not.toHaveBeenCalled();
});

it("gives an address that is not ours as it is on Linux too", () => {
  const { audio } = element();
  giveMedia(audio, "https://harbor.example/a.mp3");
  expect(audio.getAttribute("src")).toBe("https://harbor.example/a.mp3");
  expect(fetch).not.toHaveBeenCalled();
});

it("reads it slice by slice on Linux, plays nothing by itself, and lets go of it", async () => {
  size = SLICE + 3;
  const { audio, heard } = element();
  const letGo = giveMedia(audio, OURS);
  expect(audio.hasAttribute("src")).toBe(false);
  await fromMemory(audio);
  expect(asked).toEqual(["bytes=0-", `bytes=${SLICE}-`]);
  expect(heard).not.toHaveBeenCalled();
  expect(audio.play).not.toHaveBeenCalled();
  letGo();
  expect(URL.revokeObjectURL).toHaveBeenCalledWith("blob:keeper/1");
});

it("keeps a press of Play made while it is read, unless it was taken back", async () => {
  for (const [events, plays] of [
    [["play"], 1],
    [["play", "pause"], 0],
  ] as const) {
    vi.mocked(HTMLMediaElement.prototype.play).mockClear();
    const { audio } = element();
    giveMedia(audio, OURS);
    for (const event of events) audio.dispatchEvent(new Event(event));
    await fromMemory(audio);
    expect(audio.play).toHaveBeenCalledTimes(plays);
  }
});

it("says why there are no bytes: too large to be read whole, or not to be read", async () => {
  size = MOST_IN_MEMORY + 1;
  const large = element();
  giveMedia(large.audio, OURS);
  await vi.waitFor(() => expect(large.heard).toHaveBeenCalledTimes(1));
  expect(whyNotPlayed(large.audio)).toBe("too-large");
  expect(asked).toHaveLength(1);
  vi.mocked(fetch).mockResolvedValueOnce({ ok: false, status: 404 } as Response);
  const gone = element();
  giveMedia(gone.audio, OURS);
  await vi.waitFor(() => expect(gone.heard).toHaveBeenCalledTimes(1));
  expect(whyNotPlayed(gone.audio)).toBe("unread");
  // What fails in memory has no reason but the engine's own.
  size = 5;
  const noise = element();
  giveMedia(noise.audio, OURS);
  await fromMemory(noise.audio);
  expect(whyNotPlayed(noise.audio)).toBeNull();
});

it("reads a large one for a press of Play alone, where Play is a button of ours", async () => {
  size = MOST_UNASKED + 1;
  const { audio } = element();
  giveMedia(audio, OURS, { pressed: true });
  await soon();
  expect(asked).toHaveLength(1);
  audio.dispatchEvent(new Event("play"));
  await fromMemory(audio);
  expect(asked).toHaveLength(Math.ceil(size / SLICE));
  expect(audio.play).toHaveBeenCalledTimes(1);
  asked.length = 0;
  const controls = element();
  giveMedia(controls.audio, OURS);
  await fromMemory(controls.audio);
  expect(asked).toHaveLength(Math.ceil(size / SLICE));
});

it("does nothing more once it was let go", async () => {
  const { audio, heard } = element();
  giveMedia(audio, OURS)();
  await soon();
  expect(audio.hasAttribute("src")).toBe(false);
  expect(heard).not.toHaveBeenCalled();
  expect(URL.createObjectURL).not.toHaveBeenCalled();
});
