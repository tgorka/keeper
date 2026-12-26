import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { CompanionInsideRect } from "@/lib/ipc/companion-inside";
import { followSlot, inTurn, type SlotFollower } from "./slot";

/** jsdom lays nothing out: each element has the box it is given here. */
const boxes = new Map<Element, [number, number, number, number]>();
let frames: FrameRequestCallback[] = [];
let resized: () => void = () => {};
let follower: SlotFollower | null = null;
let said: CompanionInsideRect[] = [];
let slot: HTMLElement;

const last = <T>(all: readonly T[]): T | undefined => all[all.length - 1];

/** One frame, and what the page heard of itself before it. */
const frame = async () => {
  await Promise.resolve();
  const due = frames;
  frames = [];
  for (const run of due) run(0);
};
const put = (tag: string, box: [number, number, number, number], into: Element = document.body) => {
  const element = document.createElement(tag);
  boxes.set(element, box);
  into.append(element);
  return element;
};

beforeEach(() => {
  boxes.clear();
  frames = [];
  said = [];
  document.body.innerHTML = '<div id="root"></div>';
  vi.spyOn(Element.prototype, "getBoundingClientRect").mockImplementation(function (this: Element) {
    return new DOMRect(...(boxes.get(this) ?? [0, 0, 0, 0]));
  });
  vi.stubGlobal("requestAnimationFrame", (run: FrameRequestCallback) => frames.push(run));
  vi.stubGlobal("cancelAnimationFrame", () => {
    frames = [];
  });
  vi.stubGlobal(
    "ResizeObserver",
    class {
      constructor(run: () => void) {
        resized = run;
      }
      observe() {}
      disconnect() {}
    },
  );
  const root = document.getElementById("root") as HTMLElement;
  boxes.set(root, [0, 0, 1416, 910]);
  slot = put("section", [336, 40, 1080, 870], root);
  follower = followSlot(slot, (place) => said.push(place));
});
afterEach(() => {
  follower?.stop();
  vi.unstubAllGlobals();
  vi.restoreAllMocks();
});

const HERE = { x: 336, y: 40, width: 1080, height: 870 };

describe("the slot's place", () => {
  it("is said once a frame however often it changed, and only when it did", async () => {
    follower?.wants(true);
    resized();
    window.dispatchEvent(new Event("resize"));
    expect(frames).toHaveLength(1);
    await frame();
    expect(said).toEqual([{ ...HERE, shown: true }]);
    resized();
    await frame();
    expect(said).toHaveLength(1);
    boxes.set(slot, [48, 40, 1368.123, 870]);
    resized();
    resized();
    await frame();
    expect(said.slice(1)).toEqual([{ ...HERE, x: 48, width: 1368.12, shown: true }]);
  });

  it("shows nothing until there is something to show, nor in no room", async () => {
    await frame();
    expect(said).toEqual([{ ...HERE, shown: false }]);
    boxes.set(slot, [48, 40, 0, 0]);
    follower?.wants(true);
    await frame();
    expect(last(said)?.shown).toBe(false);
  });

  it("is given up at once when the slot goes away, not a frame later", async () => {
    follower?.wants(true);
    await frame();
    follower?.stop();
    expect(last(said)).toEqual({ ...HERE, shown: false });
  });
});

describe("something of keeper's over the slot", () => {
  beforeEach(async () => {
    follower?.wants(true);
    await frame();
    expect(last(said)?.shown).toBe(true);
  });

  it("hides the client from its first frame to its last, and gives it back", async () => {
    const dialog = put("div", [0, 0, 1416, 910]);
    await frame();
    expect(last(said)?.shown).toBe(false);
    // Closed, it fades: it is on the page still.
    dialog.dataset.state = "closed";
    await frame();
    expect(last(said)?.shown).toBe(false);
    dialog.remove();
    await frame();
    expect(last(said)).toEqual({ ...HERE, shown: true });
  });

  it("leaves the client where a menu stays in the list", async () => {
    put("div", [60, 300, 200, 240]);
    await frame();
    expect(said).toHaveLength(1);
  });

  it("follows what moves by itself: a toast that slides over it and away", async () => {
    const root = document.getElementById("root") as HTMLElement;
    const toast = document.createElement("li");
    toast.setAttribute("data-sonner-toast", "");
    boxes.set(toast, [60, 920, 264, 60]);
    root.append(toast);
    await frame();
    expect(last(said)?.shown).toBe(true);
    // For the moment until the page makes room for it, the client stays and keeps the keyboard.
    const clock = vi.spyOn(performance, "now").mockReturnValue(1_000);
    boxes.set(toast, [300, 820, 264, 60]);
    await frame();
    expect(last(said)?.shown).toBe(true);
    clock.mockReturnValue(1_300);
    await frame();
    expect(last(said)?.shown).toBe(false);
    boxes.set(toast, [60, 820, 264, 60]);
    await frame();
    expect(last(said)?.shown).toBe(true);
  });

  it("finds what a wrapper of no size holds, and passes over what nobody sees", async () => {
    put("div", [500, 500, 1, 1]);
    put("script", [500, 500, 300, 300]);
    await frame();
    expect(last(said)?.shown).toBe(true);
    const wrapper = put("div", [0, 0, 0, 0]);
    put("div", [500, 500, 300, 300], wrapper);
    await frame();
    expect(last(said)?.shown).toBe(false);
  });
});

it("tells the shell one place at a time, and the newest last", async () => {
  const heard: boolean[] = [];
  const answers: (() => void)[] = [];
  const say = inTurn((place) => {
    heard.push(place.shown);
    return new Promise((done) => answers.push(done));
  });
  say({ ...HERE, shown: true });
  say({ ...HERE, x: 1, shown: true });
  say({ ...HERE, shown: false });
  expect(heard).toEqual([true]);
  answers.shift()?.();
  await vi.waitFor(() => expect(heard).toEqual([true, false]));
});
