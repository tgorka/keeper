/**
 * Light, water, lanterns and the calico in the River view (journey E02 S5), through the real
 * `createCoreClient` over the fixture transport (`dev/river-transport.ts`): the plan's I/O matrix —
 * light (E02-REQ-36), the tap ripple (E02-REQ-37), lanterns (E02-REQ-38), ambient water
 * (E02-REQ-39), the calico (E02-REQ-40), reduced motion (E02-REQ-41), hidden or unfocused
 * (E02-REQ-42), the Motion toggle (E02-REQ-43), axe in every light (E02-REQ-44) and layering
 * (INV-5); a watch tick keeps the same leaves and the lit lantern.
 *
 * jsdom lays nothing out: the setup's shim answers every element's rect as 1024×768 at the origin,
 * so a point of the art at stage percent (x, y) is client pixel (10.24 x, 7.68 y) here.
 */
import { act, fireEvent, render, screen, waitFor } from "@testing-library/react";
import axe from "axe-core";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { writeCookie } from "@/components/ui/cookie-writer";
import { createCoreClient, resetCoreClientForTest } from "@/lib/core";
import { RIVER_IDS } from "../../../dev/river-fixture";
import { type RiverTransport, riverTransport } from "../../../dev/river-transport";
import { AMBIENCE_COOKIE, insideWater, MAX_LEAVES, SCENES } from "./ambience.ts";
import RiverView from "./river-view";

function rig(): RiverTransport {
  const transport = riverTransport();
  resetCoreClientForTest(createCoreClient(transport));
  return transport;
}

const view = () => screen.getByRole("region", { name: "River" });
const stoneOf = (id: string) => document.querySelector<HTMLElement>(`[data-stone="${id}"]`);
const button = (id: string) => {
  const el = document.querySelector<HTMLElement>(`[data-stone-button="${id}"]`);
  if (el === null) throw new Error(`no stone button ${id}`);
  return el;
};
/** The stones' plane under the stones: what the pointer is over on open art. */
const plane = () => {
  const el = document.querySelector<HTMLElement>(".journey-stones");
  if (el === null) throw new Error("no stones' plane");
  return el;
};
const all = (selector: string) => [...document.querySelectorAll<HTMLElement>(selector)];
const at = (x: number, y: number) => ({ clientX: (1024 * x) / 100, clientY: (768 * y) / 100 });
const lightButton = () => screen.getByTestId("journey-light");
const motionButton = () => screen.getByTestId("journey-motion");
const calico = () => {
  const el = document.querySelector<HTMLElement>(".journey-calico");
  if (el === null) throw new Error("no calico");
  return el;
};

async function opened() {
  const t = rig();
  const result = render(<RiverView />);
  await waitFor(() => expect(button(RIVER_IDS.root)).toBeInTheDocument());
  return { t, ...result };
}

async function travel(id: string) {
  fireEvent.click(button(id));
  await waitFor(() => expect(stoneOf(id)?.dataset.place).toBe("river"));
}

/** One animation frame, inside `act`: a pointer move is read on the next frame. */
async function nextFrame() {
  await act(async () => {
    await new Promise((resolve) => requestAnimationFrame(() => resolve(null)));
  });
}

function key(target: HTMLElement, k: string) {
  fireEvent.keyDown(target, { key: k });
}

async function axeSerious(root: Element) {
  const result = await axe.run(root, { resultTypes: ["violations"] });
  return result.violations
    .filter((v) => v.impact === "moderate" || v.impact === "serious" || v.impact === "critical")
    .map((v) => `${v.id}: ${v.nodes.map((n) => n.target.join(" ")).join(", ")}`);
}

/** The system's reduced-motion answer, replaced and put back by hand (the setup's is a mock). */
function reducedMotion(): () => void {
  const original = window.matchMedia;
  window.matchMedia = (query: string) =>
    ({
      matches: query === "(prefers-reduced-motion: reduce)",
      media: query,
      onchange: null,
      addListener: () => {},
      removeListener: () => {},
      addEventListener: () => {},
      removeEventListener: () => {},
      dispatchEvent: () => false,
    }) as MediaQueryList;
  return () => {
    window.matchMedia = original;
  };
}

/**
 * An animation's end. React listens for the event name the engine supports: `animationend` where
 * `AnimationEvent` exists (WebKit, Chromium), else the prefixed name jsdom's styles answer to.
 */
function endAnimation(el: HTMLElement) {
  fireEvent.animationEnd(el);
  fireEvent(el, new Event("webkitAnimationEnd", { bubbles: true }));
}

const forget = () => writeCookie(`${AMBIENCE_COOKIE}=; path=/; max-age=0`);

/** A point of the bend's open water, clear of every stone of the root frame and every lantern. */
const WATER = { x: 40, y: 90 };
const WATER_2 = { x: 30, y: 95 };

beforeEach(() => {
  forget();
  // jsdom's `hasFocus` is false until an element takes focus; a window on screen has it.
  vi.spyOn(document, "hasFocus").mockReturnValue(true);
});

afterEach(() => {
  forget();
  resetCoreClientForTest();
  vi.restoreAllMocks();
});

describe("light (E02-REQ-36)", () => {
  it("starts in Soft shade, cycles with L, names it on the bar and is kept for the next mount", async () => {
    const { unmount } = await opened();
    expect(view()).toHaveAttribute("data-light", "soft-shade");
    expect(lightButton()).toHaveTextContent("Light: Soft shade");
    const seen: (string | null)[] = [];
    for (let i = 0; i < 3; i += 1) {
      key(button(RIVER_IDS.root), "l");
      seen.push(view().getAttribute("data-light"));
    }
    expect(seen).toEqual(["original", "dusk", "soft-shade"]);
    fireEvent.click(lightButton());
    expect(lightButton()).toHaveTextContent("Light: Original");
    // L outside the map (the bottom bar) is the view's too.
    key(lightButton(), "L");
    expect(lightButton()).toHaveTextContent("Light: Dusk");
    unmount();
    resetCoreClientForTest();
    await opened();
    expect(view()).toHaveAttribute("data-light", "dusk");
  });

  it("falls back to Soft shade on a bad cookie", async () => {
    writeCookie(`${AMBIENCE_COOKIE}=light%3Anoon; path=/`);
    await opened();
    expect(view()).toHaveAttribute("data-light", "soft-shade");
  });

  it("mounts only the light shown: the feathered mask under Soft shade, no overlay in Original", async () => {
    await opened();
    const backdrop = () => document.querySelector(".journey-backdrop") as HTMLElement;
    expect(backdrop().querySelector(".journey-light-soft")).not.toBeNull();
    expect(backdrop().querySelector("mask")).not.toBeNull();
    expect(backdrop().querySelector(".journey-light-dusk")).toBeNull();
    key(view(), "l");
    expect(view()).toHaveAttribute("data-light", "original");
    expect(backdrop().querySelector(".journey-light")).toBeNull();
    key(view(), "l");
    expect(view()).toHaveAttribute("data-light", "dusk");
    expect(backdrop().querySelector(".journey-light-dusk")).not.toBeNull();
    expect(backdrop().querySelector("mask, filter")).toBeNull();
  });

  it("lays the light over the landscape in Journey and over Chart's shaded bend", async () => {
    await opened();
    expect(document.querySelector(".journey-backdrop .journey-light")).not.toBeNull();
    fireEvent.click(screen.getByRole("button", { name: "River chart" }));
    await waitFor(() => expect(document.querySelector('[data-place="chart"]')).toBeInTheDocument());
    expect(document.querySelector('[data-layout="chart"] .journey-light')).not.toBeNull();
  });
});

describe("tap ripple (E02-REQ-37)", () => {
  it("starts one ripple on open water; a second tap replaces it; it ends with its animation", async () => {
    await opened();
    expect(insideWater(WATER, SCENES.bend.water)).toBe(true);
    expect(insideWater(WATER_2, SCENES.bend.water)).toBe(true);
    fireEvent.click(plane(), at(WATER.x, WATER.y));
    expect(all(".journey-tap-ripple")).toHaveLength(1);
    expect(all(".journey-tap-ripple")[0].style.left).toBe(`${WATER.x}%`);
    fireEvent.click(plane(), at(WATER_2.x, WATER_2.y));
    expect(all(".journey-tap-ripple")).toHaveLength(1);
    expect(all(".journey-tap-ripple")[0].style.left).toBe(`${WATER_2.x}%`);
    endAnimation(all(".journey-tap-ripple")[0]);
    expect(all(".journey-tap-ripple")).toHaveLength(0);
  });

  it("forgets a ripple when Motion goes off, so none replays when it comes back", async () => {
    await opened();
    fireEvent.click(plane(), at(WATER.x, WATER.y));
    expect(all(".journey-tap-ripple")).toHaveLength(1);
    fireEvent.click(motionButton());
    expect(all(".journey-tap-ripple")).toHaveLength(0);
    fireEvent.click(motionButton());
    expect(all(".journey-water")).toHaveLength(1);
    expect(all(".journey-tap-ripple")).toHaveLength(0);
  });

  it("hit-tests against where the backdrop is at the click, not where it was measured", async () => {
    await opened();
    // A panel opened in a height-bound map: the backdrop moved 300 px without resizing, which no
    // ResizeObserver reports (and jsdom's observes nothing): the click itself measures again.
    const backdrop = document.querySelector<HTMLElement>(".journey-backdrop") as HTMLElement;
    vi.spyOn(backdrop, "getBoundingClientRect").mockReturnValue(new DOMRect(300, 0, 1024, 768));
    const { clientX, clientY } = at(WATER.x, WATER.y);
    fireEvent.click(plane(), { clientX: clientX + 300, clientY });
    expect(all(".journey-tap-ripple")).toHaveLength(1);
    expect(Number.parseFloat(all(".journey-tap-ripple")[0].style.left)).toBeCloseTo(WATER.x, 6);
  });

  it("starts none on land, on a stone, or with Motion off", async () => {
    await opened();
    fireEvent.click(plane(), at(4, 8));
    expect(all(".journey-tap-ripple")).toHaveLength(0);
    fireEvent.click(stoneOf(RIVER_IDS.root) as HTMLElement, at(WATER.x, WATER.y));
    expect(all(".journey-tap-ripple")).toHaveLength(0);
    fireEvent.click(motionButton());
    fireEvent.click(plane(), at(WATER.x, WATER.y));
    expect(all(".journey-tap-ripple")).toHaveLength(0);
  });
});

describe("lanterns (E02-REQ-38)", () => {
  const lantern = SCENES.bend.lanterns[0];
  const lanterns = () => all(".journey-lantern");

  it("brightens under the pointer, never through a stone", async () => {
    await opened();
    expect(lanterns()).toHaveLength(SCENES.bend.lanterns.length);
    fireEvent.pointerMove(plane(), { ...at(lantern.x, lantern.y), pointerType: "mouse" });
    await waitFor(() => expect(lanterns()[0]).toHaveAttribute("data-hot"));
    expect(lanterns().filter((el) => el.hasAttribute("data-hot"))).toHaveLength(1);
    fireEvent.pointerMove(stoneOf(RIVER_IDS.root) as HTMLElement, {
      ...at(lantern.x, lantern.y),
      pointerType: "mouse",
    });
    await waitFor(() => expect(lanterns()[0]).not.toHaveAttribute("data-hot"));
  });

  it("re-measures for hover when the map resizes (a panel toggled), not only on a click", async () => {
    // A recording ResizeObserver: what each observer watches and its callback, to fire by hand.
    const observers: { callback: () => void; targets: Element[] }[] = [];
    vi.stubGlobal(
      "ResizeObserver",
      class {
        private entry: { callback: () => void; targets: Element[] };
        constructor(callback: () => void) {
          this.entry = { callback, targets: [] };
          observers.push(this.entry);
        }
        observe(target: Element) {
          this.entry.targets.push(target);
        }
        unobserve() {}
        disconnect() {
          this.entry.targets = [];
        }
      },
    );
    try {
      await opened();
      const backdrop = document.querySelector<HTMLElement>(".journey-backdrop") as HTMLElement;
      const map = document.querySelector<HTMLElement>(".journey-map") as HTMLElement;
      const watcher = observers.find(
        (o) => o.targets.includes(backdrop) && o.targets.includes(map),
      );
      expect(watcher).toBeDefined();
      // A panel opened in a height-bound map: the backdrop moved 300 px without resizing.
      vi.spyOn(backdrop, "getBoundingClientRect").mockReturnValue(new DOMRect(300, 0, 1024, 768));
      const { clientX, clientY } = at(lantern.x, lantern.y);
      const shifted = { clientX: clientX + 300, clientY, pointerType: "mouse" };
      // Before the map's resize is reported the cached rect is the old one: no lantern there.
      fireEvent.pointerMove(plane(), shifted);
      await nextFrame();
      expect(lanterns()[0]).not.toHaveAttribute("data-hot");
      // The map's resize re-measures; the same pointer now finds the lantern where it moved.
      act(() => watcher?.callback());
      fireEvent.pointerMove(plane(), shifted);
      await waitFor(() => expect(lanterns()[0]).toHaveAttribute("data-hot"));
    } finally {
      vi.unstubAllGlobals();
    }
  });

  it("stays lit once clicked through a watch tick, unlights on a second click, clears on travel", async () => {
    const { t } = await opened();
    fireEvent.click(plane(), at(lantern.x, lantern.y));
    expect(lanterns()[0]).toHaveAttribute("data-lit");
    // A click on a lantern lights it; it starts no ripple.
    expect(all(".journey-tap-ripple")).toHaveLength(0);
    await waitFor(() => expect(t.watching()).toBe(1));
    const reads = t.calls.filter((c) => c.operation === "graph.river").length;
    act(() => t.emit([RIVER_IDS.notes]));
    await waitFor(() =>
      expect(t.calls.filter((c) => c.operation === "graph.river").length).toBeGreaterThan(reads),
    );
    await act(async () => {});
    expect(lanterns()[0]).toHaveAttribute("data-lit");
    fireEvent.click(plane(), at(lantern.x, lantern.y));
    expect(lanterns()[0]).not.toHaveAttribute("data-lit");
    fireEvent.click(plane(), at(lantern.x, lantern.y));
    await travel(RIVER_IDS.notes);
    expect(lanterns().some((el) => el.hasAttribute("data-lit"))).toBe(false);
  });
});

describe("ambient water (E02-REQ-39)", () => {
  it("drifts at most twelve leaves, rings the pools and the river stone, streaks the falls", async () => {
    await opened();
    const leaves = all(".journey-leaf");
    expect(leaves.length).toBeGreaterThan(0);
    expect(leaves.length).toBeLessThanOrEqual(MAX_LEAVES);
    expect(all(".journey-pool-ring").length).toBeGreaterThan(0);
    expect(all(".journey-river-ring").length).toBeGreaterThan(0);
    expect(all(".journey-streak")).toHaveLength(0);
    await travel(RIVER_IDS.notes);
    await travel(RIVER_IDS.journal);
    expect(document.querySelector(".journey-backdrop")).toHaveAttribute("data-landscape", "bridge");
    expect(all(".journey-glint").length).toBeGreaterThan(0);
    await travel(RIVER_IDS.y2026);
    expect(all(".journey-streak").length).toBeGreaterThan(0);
    expect(all(".journey-leaf").length).toBeLessThanOrEqual(MAX_LEAVES);
  });

  it("keeps the same leaves through a watch tick", async () => {
    const { t } = await opened();
    const before = all(".journey-leaf");
    await waitFor(() => expect(t.watching()).toBe(1));
    const reads = t.calls.filter((c) => c.operation === "graph.river").length;
    act(() => t.emit([RIVER_IDS.notes]));
    await waitFor(() =>
      expect(t.calls.filter((c) => c.operation === "graph.river").length).toBeGreaterThan(reads),
    );
    await act(async () => {});
    const after = all(".journey-leaf");
    expect(after).toHaveLength(before.length);
    after.forEach((leaf, index) => {
      expect(leaf).toBe(before[index]);
    });
  });

  it("draws no leaves and no calico in Chart", async () => {
    await opened();
    fireEvent.click(screen.getByRole("button", { name: "River chart" }));
    await waitFor(() => expect(document.querySelector('[data-place="chart"]')).toBeInTheDocument());
    expect(all(".journey-leaf")).toHaveLength(0);
    expect(all(".journey-calico")).toHaveLength(0);
    expect(all(".journey-water")).toHaveLength(0);
  });
});

describe("the calico (E02-REQ-40)", () => {
  it("cycles back → look → loaf → back on click, hidden from assistive technology", async () => {
    await opened();
    const cat = calico();
    expect(cat).toHaveAttribute("aria-hidden", "true");
    expect(cat.hasAttribute("tabindex")).toBe(false);
    expect(cat.tabIndex).toBe(-1);
    expect(cat.querySelectorAll("button, a, [tabindex]")).toHaveLength(0);
    expect(cat).toHaveAttribute("data-pose", "1");
    const poses: (string | null)[] = [];
    for (let i = 0; i < 3; i += 1) {
      fireEvent.click(cat);
      poses.push(calico().getAttribute("data-pose"));
    }
    expect(poses).toEqual(["2", "3", "1"]);
    // A click on the cat is never a tap on the water behind it.
    expect(all(".journey-tap-ripple")).toHaveLength(0);
  });

  it("shows every pose under a mouse resting on it: look, loaf, back, look", async () => {
    await opened();
    fireEvent.pointerMove(calico(), { pointerType: "mouse" });
    await waitFor(() => expect(calico()).toHaveAttribute("data-pose", "2"));
    const poses: (string | null)[] = [calico().getAttribute("data-pose")];
    for (let i = 0; i < 3; i += 1) {
      fireEvent.click(calico());
      // The mouse stays on the cat: a move that is no fresh enter turns no head.
      fireEvent.pointerMove(calico(), { pointerType: "mouse" });
      await nextFrame();
      poses.push(calico().getAttribute("data-pose"));
    }
    expect(poses).toEqual(["2", "3", "1", "2"]);
  });

  it("stands beside the parent only while the stones cover the art, never with a panel open", async () => {
    await opened();
    expect(all(".journey-calico")).toHaveLength(1);
    key(button(RIVER_IDS.root), "i");
    await waitFor(() =>
      expect(screen.getByRole("complementary", { name: "Inspector" })).toBeInTheDocument(),
    );
    expect(document.querySelector('.journey-stage[data-fit="contain"]')).not.toBeNull();
    expect(all(".journey-calico")).toHaveLength(0);
    key(button(RIVER_IDS.root), "i");
    await waitFor(() => expect(all(".journey-calico")).toHaveLength(1));
  });

  it("turns its head under a mouse, not under a touch", async () => {
    await opened();
    fireEvent.pointerMove(calico(), { pointerType: "touch" });
    await nextFrame();
    expect(calico()).toHaveAttribute("data-pose", "1");
    fireEvent.pointerMove(calico(), { pointerType: "mouse" });
    await waitFor(() => expect(calico()).toHaveAttribute("data-pose", "2"));
    fireEvent.pointerLeave(screen.getByRole("navigation", { name: /^River map/ }));
    await waitFor(() => expect(calico()).toHaveAttribute("data-pose", "1"));
  });
});

describe("reduced motion (E02-REQ-41)", () => {
  it("starts still with no ambient layer, Motion off; turning it on runs ambience", async () => {
    const restore = reducedMotion();
    try {
      await opened();
      expect(view()).toHaveAttribute("data-motion", "reduce");
      expect(view()).toHaveAttribute("data-ambient", "off");
      expect(all(".journey-water")).toHaveLength(0);
      expect(all(".journey-river-ripples")).toHaveLength(0);
      expect(motionButton()).toHaveTextContent("Motion off");
      expect(motionButton()).toHaveAttribute("aria-pressed", "false");
      // One name, "Motion"; the state is aria-pressed's alone.
      expect(screen.getByRole("button", { name: "Motion" })).toBe(motionButton());
      // The lanterns are drawn still.
      expect(all(".journey-lantern").length).toBeGreaterThan(0);
      fireEvent.click(motionButton());
      expect(view()).toHaveAttribute("data-motion", "full");
      expect(view()).toHaveAttribute("data-ambient", "running");
      expect(all(".journey-water")).toHaveLength(1);
    } finally {
      restore();
    }
  });

  it("never lets a stored 'on' override reduced motion at start", async () => {
    writeCookie(`${AMBIENCE_COOKIE}=motion%3Aon; path=/`);
    const restore = reducedMotion();
    try {
      await opened();
      expect(view()).toHaveAttribute("data-motion", "reduce");
      expect(all(".journey-water")).toHaveLength(0);
    } finally {
      restore();
    }
  });
});

describe("hidden or unfocused (E02-REQ-42)", () => {
  it("pauses while the window is blurred or the document hidden, and resumes", async () => {
    await opened();
    expect(view()).toHaveAttribute("data-ambient", "running");
    act(() => {
      window.dispatchEvent(new Event("blur"));
    });
    expect(view()).toHaveAttribute("data-ambient", "paused");
    act(() => {
      window.dispatchEvent(new Event("focus"));
    });
    expect(view()).toHaveAttribute("data-ambient", "running");
    const visibility = vi.spyOn(document, "visibilityState", "get").mockReturnValue("hidden");
    act(() => {
      document.dispatchEvent(new Event("visibilitychange"));
    });
    expect(view()).toHaveAttribute("data-ambient", "paused");
    visibility.mockReturnValue("visible");
    act(() => {
      document.dispatchEvent(new Event("visibilitychange"));
    });
    expect(view()).toHaveAttribute("data-ambient", "running");
  });

  it("starts paused in a window without focus", async () => {
    vi.spyOn(document, "hasFocus").mockReturnValue(false);
    await opened();
    expect(view()).toHaveAttribute("data-ambient", "paused");
  });
});

describe("the Motion toggle (E02-REQ-43)", () => {
  it("M stops ambience and transitions, and the next mount keeps it off", async () => {
    const { unmount } = await opened();
    expect(view()).toHaveAttribute("data-motion", "full");
    key(button(RIVER_IDS.root), "m");
    expect(view()).toHaveAttribute("data-motion", "reduce");
    expect(view()).toHaveAttribute("data-ambient", "off");
    expect(all(".journey-water")).toHaveLength(0);
    expect(all(".journey-river-ripples")).toHaveLength(0);
    expect(motionButton()).toHaveAttribute("aria-pressed", "false");
    unmount();
    resetCoreClientForTest();
    await opened();
    expect(view()).toHaveAttribute("data-motion", "reduce");
    expect(motionButton()).toHaveTextContent("Motion off");
    key(button(RIVER_IDS.root), "M");
    expect(view()).toHaveAttribute("data-motion", "full");
    expect(all(".journey-water")).toHaveLength(1);
  });

  it("ignores L and M typed in the search field", async () => {
    await opened();
    const field = screen.getByRole("searchbox");
    key(field, "m");
    key(field, "l");
    expect(view()).toHaveAttribute("data-motion", "full");
    expect(view()).toHaveAttribute("data-light", "soft-shade");
  });
});

describe("layering (INV-5)", () => {
  it("keeps every ambient element and the calico inside the map, none in a panel", async () => {
    await opened();
    expect(calico().closest(".journey-map")).not.toBeNull();
    key(button(RIVER_IDS.root), "i");
    await waitFor(() =>
      expect(screen.getByRole("complementary", { name: "Inspector" })).toBeInTheDocument(),
    );
    fireEvent.click(plane(), at(WATER.x, WATER.y));
    const ambient = all(
      ".journey-light, .journey-lanterns, .journey-water, .journey-leaf, .journey-tap-ripple, .journey-river-ripples",
    );
    expect(ambient.length).toBeGreaterThan(6);
    for (const el of ambient) {
      expect(el.closest(".journey-map"), el.className).not.toBeNull();
      expect(el.closest(".journey-panel, aside, header, footer"), el.className).toBeNull();
    }
  });
});

describe("axe in every light (E02-REQ-44)", () => {
  it("finds no moderate, serious or critical violation with motion on", async () => {
    await opened();
    await travel(RIVER_IDS.notes);
    for (const light of ["soft-shade", "original", "dusk"]) {
      expect(view()).toHaveAttribute("data-light", light);
      expect(all(".journey-water")).toHaveLength(1);
      expect(await axeSerious(view()), light).toEqual([]);
      fireEvent.click(lightButton());
    }
  });
});
