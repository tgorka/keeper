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
import { readFileSync } from "node:fs";
import { resolve } from "node:path";
import {
  act,
  fireEvent,
  render,
  renderHook,
  screen,
  waitFor,
  within,
} from "@testing-library/react";
import axe from "axe-core";
import { afterEach, beforeAll, beforeEach, describe, expect, it, vi } from "vitest";
import { writeCookie } from "@/components/ui/cookie-writer";
import { createCoreClient, resetCoreClientForTest } from "@/lib/core";
import { keepQuiet } from "@/lib/quiet";
import { itsTurn } from "@/test/letter-turn";
import { RIVER_IDS } from "../../../dev/river-fixture";
import { type RiverTransport, riverTransport } from "../../../dev/river-transport";
import { AMBIENCE_COOKIE, insideWater, MAX_LEAVES, SCENES } from "./ambience.ts";
import { RIVER_MENU } from "./pressed";
import RiverView from "./river-view";
import { SPIKE } from "./spike-later";
import { useAmbience } from "./use-ambience";
import { MOVING_WATER } from "./water-later";

// They come later (`spike-later.test.tsx`, `pressed.test.tsx`): here they are there with the map.
beforeAll(() => Promise.all([SPIKE.load(), MOVING_WATER.load(), RIVER_MENU.load()]));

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
/** The Light and Motion entries of Options, which each press of one closes. */
const inOptions = (name: RegExp) => {
  if (screen.queryByRole("menu") === null) {
    fireEvent.click(screen.getByRole("button", { name: "Options" }));
  }
  return within(screen.getByRole("menu")).getByText(name).closest("button") as HTMLElement;
};
const lightButton = () => inOptions(/^Light:/);
const motionButton = () => inOptions(/^Motion$/);
const spike = () => {
  const el = document.querySelector<HTMLElement>(".journey-spike");
  if (el === null) throw new Error("no spike");
  return el;
};
const spikeLayer = () => {
  const el = document.querySelector<HTMLElement>(".journey-spike-layer");
  if (el === null) throw new Error("no spike layer");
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
/** A letter has its turn a moment after its press. */
async function letter(target: HTMLElement, k: string) {
  key(target, k);
  await itsTurn();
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

/**
 * Between two listeners of one press of a key a browser lets React draw. Whatever is drawn before
 * React has heard of the letter gives the field its old value back, and the letter is gone.
 */
it("draws nothing for a letter until the field has it", async () => {
  await opened();
  const field = screen.getByRole("searchbox") as HTMLInputElement;
  let drawn = 0;
  const watch = new MutationObserver(() => {
    drawn += 1;
  });
  watch.observe(view(), { attributes: true, attributeFilter: ["data-ambient"] });
  const was = view().getAttribute("data-ambient");
  expect(was).not.toBe("held");
  // The page's own listeners alone, as they are called before React's on the root.
  const quiet = (event: Event) => event.stopImmediatePropagation();
  window.document.body.addEventListener("input", quiet, true);
  field.dispatchEvent(new Event("input", { bubbles: true }));
  await Promise.resolve();
  await Promise.resolve();
  expect(view()).toHaveAttribute("data-ambient", was);
  expect(drawn).toBe(0);
  window.document.body.removeEventListener("input", quiet, true);
  // Then the ambience stands.
  await waitFor(() => expect(view()).toHaveAttribute("data-ambient", "held"));
  watch.disconnect();
});

describe("light (E02-REQ-36)", () => {
  it("starts in Soft shade, cycles with L, names it in Options and is kept for the next mount", async () => {
    const { unmount } = await opened();
    expect(view()).toHaveAttribute("data-light", "soft-shade");
    expect(lightButton()).toHaveTextContent("Light: Soft shade");
    const seen: (string | null)[] = [];
    for (let i = 0; i < 3; i += 1) {
      await letter(button(RIVER_IDS.root), "l");
      seen.push(view().getAttribute("data-light"));
    }
    expect(seen).toEqual(["original", "dusk", "soft-shade"]);
    fireEvent.click(lightButton());
    expect(lightButton()).toHaveTextContent("Light: Original");
    key(window.document.body, "Escape");
    await letter(button(RIVER_IDS.root), "L");
    expect(lightButton()).toHaveTextContent("Light: Dusk");
    unmount();
    resetCoreClientForTest();
    await opened();
    expect(view()).toHaveAttribute("data-light", "dusk");
  });

  it("is chosen by name too, and kept beside Motion as L keeps it", () => {
    const { result, unmount } = renderHook(() => useAmbience("bend", null));
    act(() => result.current.toggleMotion());
    act(() => result.current.setLight("dusk"));
    expect(result.current.light).toBe("dusk");
    unmount();
    const { result: next } = renderHook(() => useAmbience("bend", null));
    expect(next.current).toMatchObject({ light: "dusk", motion: false });
    act(() => next.current.cycleLight());
    expect(next.current.light).toBe("soft-shade");
  });

  it("is kept with Motion where the page has no cookies, as keeper's own on Linux", async () => {
    const kept = new Map<string, string>();
    vi.stubGlobal("localStorage", {
      getItem: (key: string) => kept.get(key) ?? null,
      setItem: (key: string, value: string) => void kept.set(key, value),
    });
    Object.defineProperty(document, "cookie", { configurable: true, get: () => "", set() {} });
    const { unmount } = await opened();
    await letter(button(RIVER_IDS.root), "l");
    await letter(button(RIVER_IDS.root), "m");
    unmount();
    resetCoreClientForTest();
    await opened();
    expect(view()).toHaveAttribute("data-light", "original");
    expect(view()).toHaveAttribute("data-motion", "reduce");
    // The document's own again, from the prototype.
    Reflect.deleteProperty(document, "cookie");
    vi.unstubAllGlobals();
  });

  it("falls back to Soft shade on a bad cookie", async () => {
    writeCookie(`${AMBIENCE_COOKIE}=light%3Anoon; path=/`);
    await opened();
    expect(view()).toHaveAttribute("data-light", "soft-shade");
  });

  const backdrop = () => document.querySelector(".journey-backdrop") as HTMLElement;
  /** Each light drawn over the landscape, and whether it rises or sinks. */
  const tints = () =>
    Object.fromEntries(
      ["soft", "dusk"].flatMap((name) => {
        const rect = backdrop().querySelector(`.journey-light-${name}`);
        return rect === null ? [] : [[name, rect.hasAttribute("data-lit") ? "lit" : "sinking"]];
      }),
    );

  it("rests with only the light shown, and no overlay in Original", async () => {
    await opened();
    expect(tints()).toEqual({ soft: "lit" });
    await letter(view(), "l");
    expect(view()).toHaveAttribute("data-light", "original");
    await waitFor(() => expect(backdrop().querySelector(".journey-light")).toBeNull());
    await letter(view(), "l");
    expect(view()).toHaveAttribute("data-light", "dusk");
    expect(tints()).toEqual({ dusk: "lit" });
  });

  it("draws Soft shade once, without the water and the lit windows, and no mask that every repaint works out", async () => {
    const cut: string[] = [];
    const ink = {
      fillStyle: "",
      fillRect: vi.fn(),
      fill: () => cut.push(ink.fillStyle),
      beginPath() {},
      lineTo() {},
      arc() {},
      translate() {},
    };
    const drawn: string[] = [];
    vi.spyOn(HTMLCanvasElement.prototype, "getContext").mockImplementation(function (
      this: HTMLCanvasElement,
    ) {
      if (!this.matches(".journey-light-soft")) return null;
      drawn.push(this.className);
      return ink as never;
    });
    await opened();
    expect(ink.fillRect).toHaveBeenCalledTimes(1);
    // Each is left out whole.
    expect(cut).toEqual(Array(1 + SCENES.bend.lanterns.length).fill("black"));
    expect(backdrop().querySelector("mask, filter")).toBeNull();
    // What goes on over the landscape does not draw it again.
    key(button(RIVER_IDS.root), "i");
    await waitFor(() =>
      expect(screen.getByRole("complementary", { name: "Inspector" })).toBeInTheDocument(),
    );
    expect(drawn).toHaveLength(1);
    vi.restoreAllMocks();
  });

  it("dissolves each light into the next, Original too: the old one sinks while the new one rises", async () => {
    await opened();
    fireEvent.click(lightButton());
    expect(tints()).toEqual({ soft: "sinking" });
    fireEvent.click(lightButton());
    // Pressed again before the first was gone: all of them are on their way.
    expect(tints()).toEqual({ soft: "sinking", dusk: "lit" });
    fireEvent.click(lightButton());
    expect(tints()).toEqual({ soft: "lit", dusk: "sinking" });
    await waitFor(() => expect(tints()).toEqual({ soft: "lit" }));
  });

  it("changes the light at once while Motion is off", async () => {
    await opened();
    fireEvent.click(motionButton());
    fireEvent.click(lightButton());
    expect(tints()).toEqual({});
    fireEvent.click(lightButton());
    expect(tints()).toEqual({ dusk: "lit" });
    fireEvent.click(lightButton());
    expect(tints()).toEqual({ soft: "lit" });
  });

  it("lays the light over the landscape", async () => {
    await opened();
    expect(document.querySelector(".journey-backdrop .journey-light")).not.toBeNull();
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

describe("the current stone's glow", () => {
  it("is its button's to light: the rock comes after it", async () => {
    const { container } = await opened();
    const css = readFileSync(resolve(__dirname, "river.css"), "utf8");
    const lit = /\.journey-expanded-hit:is\(:hover, :focus-visible\)( ~ [^{]+?) \{/.exec(css)?.[1];
    expect(container.querySelector(`.journey-expanded-hit${lit}`)).not.toBeNull();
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
});

describe("Spike easter egg (0.14.4)", () => {
  it("renders Spike hidden from assistive technology and lets the user pet him without rippling water", async () => {
    await opened();
    const layer = spikeLayer();
    const cat = spike();
    expect(layer).toHaveAttribute("aria-hidden", "true");
    expect(cat.hasAttribute("tabindex")).toBe(false);
    expect(cat.tabIndex).toBe(-1);
    expect(layer.querySelectorAll("button, a, [tabindex]")).toHaveLength(0);
    fireEvent.pointerDown(cat, { button: 0, pointerId: 1 });
    fireEvent.pointerUp(cat, { button: 0, pointerId: 1 });
    // Petting Spike never starts a tap ripple on the water behind him.
    expect(all(".journey-tap-ripple")).toHaveLength(0);
  });

  it("keeps Spike visible on dry land even when the inspector is open", async () => {
    await opened();
    expect(all(".journey-spike")).toHaveLength(1);
    key(button(RIVER_IDS.root), "i");
    await waitFor(() =>
      expect(screen.getByRole("complementary", { name: "Inspector" })).toBeInTheDocument(),
    );
    expect(all(".journey-spike")).toHaveLength(1);
    key(button(RIVER_IDS.root), "i");
    await waitFor(() =>
      expect(screen.queryByRole("complementary", { name: "Inspector" })).toBeNull(),
    );
    expect(all(".journey-spike")).toHaveLength(1);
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
      expect(motionButton()).toHaveAttribute("aria-checked", "false");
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

describe("held where it would be in the way", () => {
  it("stands under a menu and the open search, and goes on when they are gone", async () => {
    await opened();
    const menu = inOptions(/^Motion$/).closest('[role="menu"]') as HTMLElement;
    expect(view()).toHaveAttribute("data-ambient", "held");
    key(menu, "Escape");
    await waitFor(() => expect(view()).toHaveAttribute("data-ambient", "running"));
    fireEvent.click(document.querySelector(".journey-search-field") as Element);
    await waitFor(() => expect(view()).toHaveAttribute("data-ambient", "held"));
  });

  it("stands while it is quiet, at once and without a drawing of the map, and goes on after", async () => {
    await opened();
    const letGo = keepQuiet();
    // Outside of `act`: nothing of React's has to come first.
    expect(view()).toHaveAttribute("data-ambient", "held");
    // The window loses the focus and has it again under the pen: React writes its own word anew.
    act(() => void window.dispatchEvent(new Event("blur")));
    expect(view()).toHaveAttribute("data-ambient", "paused");
    act(() => void window.dispatchEvent(new Event("focus")));
    expect(view()).toHaveAttribute("data-ambient", "held");
    act(() => letGo());
    expect(view()).toHaveAttribute("data-ambient", "running");
  });

  it("stands while the person types, and a moment longer", async () => {
    render(<input aria-label="A note beside the map" />);
    await opened();
    vi.useFakeTimers();
    try {
      const field = screen.getByLabelText("A note beside the map");
      fireEvent.input(field, { target: { value: "h" } });
      act(() => vi.advanceTimersByTime(0));
      expect(view()).toHaveAttribute("data-ambient", "held");
      act(() => vi.advanceTimersByTime(1_000));
      fireEvent.input(field, { target: { value: "ha" } });
      act(() => vi.advanceTimersByTime(1_000));
      expect(view()).toHaveAttribute("data-ambient", "held");
      act(() => vi.advanceTimersByTime(600));
      expect(view()).toHaveAttribute("data-ambient", "running");
    } finally {
      vi.useRealTimers();
    }
  });

  /** A page whose every frame takes `ms` of style, layout and paint after its callbacks. */
  const framesTake = (ms: number) =>
    vi.spyOn(window, "requestAnimationFrame").mockImplementation((callback) =>
      window.setTimeout(() => {
        const began = performance.now();
        callback(began);
        while (performance.now() - began < ms);
      }, 1),
    );

  it("stands where the page has to draw each frame itself, until Motion is switched on again", async () => {
    framesTake(12);
    const { result } = renderHook(() => useAmbience("bend", "a"));
    expect(result.current.ambient).toBe("running");
    await waitFor(() => expect(result.current.ambient).toBe("held"), { timeout: 4_000 });
    act(() => result.current.toggleMotion());
    expect(result.current.ambient).toBe("off");
    act(() => result.current.toggleMotion());
    expect(result.current.ambient).toBe("running");
  });

  it("times no frame while it is quiet, as somebody else's work would be in it, and does after", async () => {
    const frames = framesTake(12);
    const { result } = renderHook(() => useAmbience("bend", "a"));
    const letGo = keepQuiet();
    await act(() => new Promise((resolve) => setTimeout(resolve, 1_600)));
    expect(frames).not.toHaveBeenCalled();
    expect(result.current.ambient).toBe("running");
    letGo();
    await waitFor(() => expect(result.current.ambient).toBe("held"), { timeout: 4_000 });
  });

  it("runs on where a frame costs the page next to nothing", async () => {
    const frames = framesTake(0);
    const { result } = renderHook(() => useAmbience("bend", "a"));
    // Six frames are timed, and then no more are asked for.
    await waitFor(() => expect(frames).toHaveBeenCalledTimes(6), { timeout: 4_000 });
    await act(() => new Promise((resolve) => setTimeout(resolve, 30)));
    expect(frames).toHaveBeenCalledTimes(6);
    expect(result.current.ambient).toBe("running");
  });

  it("answers a press on the water all the same", () => {
    const css = readFileSync(resolve(__dirname, "river.css"), "utf8");
    const paused = [...css.matchAll(/([^{}]+)\{\s*animation-play-state: paused;/g)].map(
      ([, s]) => s,
    );
    const own = paused.filter((selector) => /tap-ripple|spike-heart/.test(selector));
    expect(own).toHaveLength(1);
    expect(own[0]).toContain('[data-ambient="held"]');
  });
});

describe("the Motion toggle (E02-REQ-43)", () => {
  it("M stops ambience and transitions, and the next mount keeps it off", async () => {
    const { unmount } = await opened();
    expect(view()).toHaveAttribute("data-motion", "full");
    await letter(button(RIVER_IDS.root), "m");
    expect(view()).toHaveAttribute("data-motion", "reduce");
    expect(view()).toHaveAttribute("data-ambient", "off");
    expect(all(".journey-water")).toHaveLength(0);
    expect(all(".journey-river-ripples")).toHaveLength(0);
    expect(motionButton()).toHaveAttribute("aria-checked", "false");
    unmount();
    resetCoreClientForTest();
    await opened();
    expect(view()).toHaveAttribute("data-motion", "reduce");
    expect(motionButton()).toHaveAttribute("aria-checked", "false");
    await letter(button(RIVER_IDS.root), "M");
    expect(view()).toHaveAttribute("data-motion", "full");
    expect(all(".journey-water")).toHaveLength(1);
  });

  it("ignores L and M typed in the search field", async () => {
    await opened();
    const field = screen.getByRole("searchbox");
    await letter(field, "m");
    await letter(field, "l");
    expect(view()).toHaveAttribute("data-motion", "full");
    expect(view()).toHaveAttribute("data-light", "soft-shade");
  });
});

describe("layering (INV-5)", () => {
  it("keeps every ambient element and Spike inside the map, none in a panel", async () => {
    await opened();
    expect(spike().closest(".journey-map")).not.toBeNull();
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
