import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { CompanionInsideRect } from "@/lib/ipc/companion-inside";
import { DRAWN_BY_MS, DRAWN_FRAMES, followSlot, inTurn, type SlotFollower } from "./slot";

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
/** The frame in which the place is free, and those until that is drawn: the client comes with the last. */
const comes = async () => {
  for (let one = 0; one <= DRAWN_FRAMES; one += 1) await frame();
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
    await comes();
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
    await comes();
    follower?.stop();
    expect(last(said)).toEqual({ ...HERE, shown: false });
  });

  it("sends hidden on stop even when unmounted before the first animation frame", () => {
    follower?.wants(true);
    follower?.stop();
    expect(said).toEqual([{ x: 0, y: 0, width: 0, height: 0, shown: false }]);
  });

  it("re-sends shown after reset clears the cached placement", async () => {
    follower?.wants(true);
    await comes();
    expect(said).toEqual([{ ...HERE, shown: true }]);
    follower?.reset();
    await comes();
    expect(said).toEqual([
      { ...HERE, shown: true },
      { ...HERE, shown: true },
    ]);
  });
});

describe("a slot on the map's stone", () => {
  const least = { width: 640, height: 420 };
  let stone: HTMLElement;
  beforeEach(async () => {
    follower?.stop();
    const root = document.getElementById("root") as HTMLElement;
    root.innerHTML = '<div class="plane"><ul><li></li></ul></div>';
    stone = root.querySelector("li") as HTMLElement;
    slot = put("section", [350, 230, 685, 503], stone);
    said = [];
    follower = followSlot(slot, (place) => said.push(place), undefined, least);
    follower.wants(true);
    await comes();
    expect(last(said)?.shown).toBe(true);
  });

  it.each([639, 200])("never shows the client %i px wide, nor too low", async (width) => {
    boxes.set(slot, [350, 230, width, 503]);
    resized();
    await frame();
    expect(last(said)).toMatchObject({ width, shown: false });
    boxes.set(slot, [350, 230, 640, 419]);
    resized();
    await frame();
    expect(last(said)?.shown).toBe(false);
    boxes.set(slot, [350, 230, 640, 420]);
    resized();
    await comes();
    expect(last(said)?.shown).toBe(true);
  });

  it("hides it while the stone lies under a file, or the map is sunk under the search", async () => {
    const plane = stone.closest(".plane") as HTMLElement;
    for (const [element, name] of [
      [stone, "inert"],
      [plane, "data-sunk"],
    ] as const) {
      element.setAttribute(name, "");
      await frame();
      expect(last(said)?.shown).toBe(false);
      element.removeAttribute(name);
      await comes();
      expect(last(said)?.shown).toBe(true);
    }
  });

  it("follows a stone that is laid elsewhere, though nothing on it changed its size", async () => {
    boxes.set(slot, [320, 230, 685, 503]);
    stone.style.left = "141px";
    await frame();
    expect(last(said)).toMatchObject({ x: 320, shown: true });
  });

  it("waits until the stone has risen, and not for what goes on for ever", async () => {
    let running = [
      { playState: "running", effect: { getComputedTiming: () => ({ endTime: 320 }) } },
    ];
    stone.getAnimations = () => running as unknown as Animation[];
    resized();
    await frame();
    expect(last(said)?.shown).toBe(false);
    // It asks again by itself: the end of an animation changes nothing on the page.
    expect(frames).toHaveLength(1);
    running = [
      { playState: "running", effect: { getComputedTiming: () => ({ endTime: Infinity }) } },
    ];
    await comes();
    expect(last(said)?.shown).toBe(true);
    expect(frames).toHaveLength(0);
  });
});

describe("the way back", () => {
  let over: HTMLElement;
  beforeEach(async () => {
    vi.useFakeTimers({ toFake: ["setTimeout", "clearTimeout"] });
    follower?.wants(true);
    await comes();
    over = put("div", [0, 0, 1416, 910]);
    await frame();
    // It goes at once.
    expect(last(said)?.shown).toBe(false);
    said.length = 0;
  });
  afterEach(() => vi.useRealTimers());

  it("waits until what the place is free in is drawn, and takes no longer", async () => {
    over.remove();
    for (let one = 0; one < DRAWN_FRAMES; one += 1) {
      await frame();
      expect(said).toEqual([]);
    }
    await frame();
    expect(said).toEqual([{ ...HERE, shown: true }]);
    // The clock has nothing more to say.
    vi.advanceTimersByTime(DRAWN_BY_MS * 2);
    expect(said).toHaveLength(1);
  });

  it("ends by the clock in a window that gets no frames, at the place it has by then", async () => {
    over.remove();
    await frame();
    boxes.set(slot, [48, 40, 1368, 870]);
    vi.advanceTimersByTime(DRAWN_BY_MS - 1);
    expect(said).toEqual([]);
    vi.advanceTimersByTime(1);
    expect(said).toEqual([{ ...HERE, x: 48, width: 1368, shown: true }]);
  });

  it("is none for what is hidden again meanwhile, by a frame or by the clock", async () => {
    over.remove();
    await frame();
    put("div", [0, 0, 1416, 910]);
    await comes();
    vi.advanceTimersByTime(DRAWN_BY_MS * 2);
    await comes();
    expect(said).toEqual([]);
  });

  it("begins anew each time, and leads to the newest place", async () => {
    for (let turn = 0; turn < 5; turn += 1) {
      over.remove();
      await frame();
      over = put("div", [0, 0, 1416, 910]);
      await frame();
    }
    expect(said).toEqual([]);
    over.remove();
    await frame();
    boxes.set(slot, [48, 40, 1368, 870]);
    resized();
    await comes();
    expect(said).toEqual([{ ...HERE, x: 48, width: 1368, shown: true }]);
  });

  it("is over when the slot goes away", async () => {
    over.remove();
    await frame();
    follower?.stop();
    vi.advanceTimersByTime(DRAWN_BY_MS * 2);
    expect(said).toEqual([]);
  });
});

describe("something of keeper's over the slot", () => {
  beforeEach(async () => {
    follower?.wants(true);
    await comes();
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
    await comes();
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
    await comes();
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

it("lets the keyboard into the client only after every place is said", async () => {
  const heard: string[] = [];
  const answers: (() => void)[] = [];
  const say = inTurn((place) => {
    heard.push(place.shown ? "shown" : "hidden");
    return new Promise((done) => answers.push(done));
  });
  say.after(() => heard.push("at once"));
  say({ ...HERE, shown: false });
  say({ ...HERE, shown: true });
  say.after(() => heard.push("dropped"));
  say.after(() => heard.push("keyboard"));
  // The shell forgets a keyboard asked for while it has the client hidden.
  expect(heard).toEqual(["at once", "hidden"]);
  answers.shift()?.();
  await vi.waitFor(() => expect(heard).toEqual(["at once", "hidden", "shown"]));
  answers.shift()?.();
  await vi.waitFor(() => expect(heard).toEqual(["at once", "hidden", "shown", "keyboard"]));
});
