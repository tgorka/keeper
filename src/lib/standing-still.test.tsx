/** What decides hears a press only on a card that has stood still in sight for its moment, and was read whole (all-in-river story 4.5). */
import { act, cleanup, render } from "@testing-library/react";
import { type RefObject, useRef } from "react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { RIPE_MS } from "@/lib/presses";
import { type Still, useStandsStill } from "@/lib/standing-still";

/** The card, as it lies in a scroller that begins at the top of the window and shows `view` pixels of it. */
let place = { left: 0, top: 0, width: 400, height: 200 };
let view = 700;
/** The buttons stand at the end of what is to be read. */
const BUTTONS = 36;
let still: Still;
let visibility: DocumentVisibilityState = "visible";

function Card({
  says,
  clock,
  overCard = false,
}: {
  says: string;
  clock?: number;
  overCard?: boolean;
}) {
  const card = useRef<HTMLElement>(null);
  const buttons = useRef<HTMLDivElement>(null);
  still = useStandsStill(card, buttons, says);
  return (
    <div ref={scrolls} data-view="" style={{ overflowY: "auto" }}>
      <article ref={card}>
        {says} {clock}
        <div ref={buttons} data-buttons="">
          <button type="button">Approve</button>
        </div>
        {overCard && <p data-over-card="">Read the rest first.</p>}
      </article>
    </div>
  );
}
/** As a browser has it: no further than to the end. */
function scrolls(box: HTMLElement | null) {
  let top = 0;
  if (box === null) return;
  Object.defineProperty(box, "scrollTop", {
    configurable: true,
    get: () => top,
    set: (to: number) => {
      top = Math.max(0, Math.min(to, place.height - view));
    },
  });
}
const scroller = () => document.querySelector("[data-view]") as HTMLElement;
const rectOf = (element: Element) => {
  if (element.matches("[data-over-card]"))
    return { left: 0, top: view - 30, width: 400, height: 30 };
  if (element.matches("[data-view]")) return { left: 0, top: 0, width: 420, height: view };
  const card = { ...place, top: place.top - (scroller()?.scrollTop ?? 0) };
  if (element.closest("[data-buttons]") === null) return card;
  return { ...card, top: card.top + card.height - BUTTONS, height: BUTTONS };
};

/** Longer than between two looks at a card at rest. */
const LOOK_AGAIN = 300;
const pass = (ms: number) => act(() => vi.advanceTimersByTimeAsync(ms));
/** A click of a pointer, made so long ago. */
const made = (detail: number, agoMs = 0) => ({ detail, timeStamp: performance.now() - agoMs });
const click = (agoMs = 0) => still.hears(made(1, agoMs), false) === "counts";
/** A click no pointer made: a key's, or a screen reader's. */
const pressed = (agoMs = 0) => still.hears(made(0, agoMs), false) === "counts";
/** A click on what asks for a person who has read it all. */
const approves = (detail = 1) => still.hears(made(detail), true);
const key = (type: "keydown" | "keyup", over: KeyboardEventInit = {}) =>
  document.dispatchEvent(new KeyboardEvent(type, { key: "Enter", ...over }));

beforeEach(() => {
  vi.useFakeTimers({
    toFake: [
      "Date",
      "performance",
      "setTimeout",
      "clearTimeout",
      "requestAnimationFrame",
      "cancelAnimationFrame",
    ],
    now: 1_000_000,
  });
  // A click that does not say when it was made is of now: the page is older than any of these.
  vi.advanceTimersByTime(10_000);
  place = { left: 0, top: 0, width: 400, height: 200 };
  visibility = "visible";
  vi.spyOn(document, "visibilityState", "get").mockImplementation(() => visibility);
  view = 700;
  vi.mocked(Element.prototype.scrollIntoView).mockReset();
  vi.spyOn(Element.prototype, "getBoundingClientRect").mockImplementation(function (this: Element) {
    const { left, top, width, height } = rectOf(this);
    return new DOMRect(left, top, width, height);
  });
});
afterEach(() => {
  cleanup();
  vi.restoreAllMocks();
  vi.useRealTimers();
});

describe("a card that has only just come", () => {
  it("is not ready, and hears a click once it has stood for its moment", async () => {
    render(<Card says="a" />);
    expect(still.ready).toBe(false);
    expect(click()).toBe(false);
    await pass(RIPE_MS - 50);
    expect([still.ready, click()]).toEqual([false, false]);
    await pass(100);
    expect([still.ready, click(), pressed()]).toEqual([true, true, true]);
  });

  it("does not hear a click that was made before its moment and comes late, on a busy page", async () => {
    render(<Card says="a" />);
    await pass(3_000);
    expect(still.ready).toBe(true);
    expect(click(2_900)).toBe(false);
    expect(click(100)).toBe(true);
  });

  it("does not hear a key that went down before it had stood, however late it is let go", async () => {
    render(<Card says="a" />);
    // It came already, and does not stand for its moment yet.
    await pass(RIPE_MS / 2);
    key("keydown");
    await pass(2_000);
    expect(pressed()).toBe(false);
    key("keydown", { repeat: true });
    expect(pressed()).toBe(false);
    key("keyup");
    await pass(2_000);
    key("keydown");
    expect(pressed()).toBe(true);
  });
});

describe("the moment begins anew", () => {
  it.each([
    ["a row above it that came", () => ({ top: 40 })],
    ["a picture or a text that came late", () => ({ height: 320 })],
    ["a resize", () => ({ width: 300 })],
    ["the stone itself, which goes elsewhere", () => ({ left: 90 })],
  ])("with %s", async (_what, moved) => {
    render(<Card says="a" />);
    await pass(2_000);
    expect(click()).toBe(true);
    place = { ...place, ...moved() };
    // Nobody told: it is seen at the press itself.
    expect(click()).toBe(false);
    await pass(RIPE_MS - 50);
    expect([still.ready, click()]).toEqual([false, false]);
    await pass(100);
    expect([still.ready, click()]).toEqual([true, true]);
  });

  it("with a scroll, by its look at once", async () => {
    render(<Card says="a" />);
    await pass(2_000);
    place = { ...place, top: -30 };
    act(() => void window.dispatchEvent(new Event("scroll")));
    expect(still.ready).toBe(false);
    await pass(RIPE_MS + 50);
    expect(still.ready).toBe(true);
  });

  it("with another text in the very same place", async () => {
    const { rerender } = render(<Card says="a" />);
    await pass(2_000);
    rerender(<Card says="b" />);
    expect([still.ready, click()]).toEqual([false, false]);
    await pass(RIPE_MS + 50);
    expect(click()).toBe(true);
  });
});

it("locks nobody out where something on the card goes on changing and moves nothing", async () => {
  const { rerender } = render(<Card says="a" clock={0} />);
  for (let clock = 1; clock <= 12; clock += 1) {
    await pass(100);
    // Less than a pixel is nothing that anybody sees.
    place = { ...place, height: 200 + clock / 100 };
    rerender(<Card says="a" clock={clock} />);
  }
  expect([still.ready, click()]).toEqual([true, true]);
});

describe("a card nobody sees", () => {
  it("does not hear the second click of two, however long it has stood", async () => {
    render(<Card says="a" />);
    await pass(5_000);
    expect(still.hears(made(2), false)).toBeNull();
    expect(click()).toBe(true);
  });

  it.each([
    ["a list or an open file", "inert", ""],
    ["a dialog", "aria-hidden", "true"],
    ["a view of keeper's", "data-covered", ""],
    ["an unfolded search", "data-sunk", ""],
    ["the places list", "data-listing", ""],
  ])("does not stand under %s, and its moment begins when that goes", async (_what, name, value) => {
    const { container } = render(<Card says="a" />);
    await pass(2_000);
    act(() => container.setAttribute(name, value));
    await pass(5_000);
    expect([still.ready, click(), pressed()]).toEqual([false, false, false]);
    act(() => container.removeAttribute(name));
    await pass(RIPE_MS - 50);
    expect([still.ready, click()]).toEqual([false, false]);
    await pass(100);
    expect([still.ready, click()]).toEqual([true, true]);
  });

  it("does not mark a card read while sunk behind Search, nor approve on a click that closes an open menu", async () => {
    const { container, rerender } = render(<Card says="a" />);
    await pass(2_000);
    // Card updated while sunk behind Search must not count as read unseen.
    act(() => container.setAttribute("data-sunk", ""));
    rerender(<Card says="b" />);
    await pass(2_000);
    expect([still.ready, still.whole]).toEqual([false, false]);
    act(() => container.removeAttribute("data-sunk"));
    await pass(RIPE_MS + 50);
    expect([still.ready, still.whole, click()]).toEqual([true, true, true]);

    // An open Options / right-click menu (`[role="menu"]`) closes on mousedown; that click must not approve.
    const menu = document.createElement("div");
    menu.setAttribute("role", "menu");
    document.body.appendChild(menu);
    // Dismisses immediately on mousedown, as RiverContextMenu does, before pointerup/click runs (even within 10 ms).
    act(() => {
      window.dispatchEvent(new MouseEvent("pointerdown", { bubbles: true }));
      window.dispatchEvent(new MouseEvent("mousedown", { bubbles: true }));
      menu.remove();
      window.dispatchEvent(new MouseEvent("pointerup", { bubbles: true }));
      window.dispatchEvent(new MouseEvent("mouseup", { bubbles: true }));
    });
    expect(click()).toBe(false);
    await pass(RIPE_MS - 50);
    expect([still.ready, click()]).toEqual([false, false]);
    await pass(100);
    expect([still.ready, click()]).toEqual([true, true]);

    // Even a slow (>500 ms) press that began while the menu was open and closed it on mousedown must not approve on release,
    // even if `says` updates in place while the pointer is held (and `ready` stays false while held).
    const slowMenu = document.createElement("div");
    slowMenu.setAttribute("role", "menu");
    document.body.appendChild(slowMenu);
    act(() => {
      window.dispatchEvent(new MouseEvent("pointerdown", { bubbles: true }));
      window.dispatchEvent(new MouseEvent("mousedown", { bubbles: true }));
      slowMenu.remove();
    });
    rerender(<Card says="c" />);
    await pass(RIPE_MS + 100);
    expect(still.ready).toBe(false);
    act(() => {
      window.dispatchEvent(new MouseEvent("pointerup", { bubbles: true }));
      window.dispatchEvent(new MouseEvent("mouseup", { bubbles: true }));
    });
    expect(click()).toBe(false);
    await pass(RIPE_MS + 50);
    expect(click()).toBe(true);

    // An open modal overlay (`[aria-modal="true"]` / `[role="alertdialog"]`, e.g. AddAccountOverlay or InboxDropDialog)
    // blocks the card when it is a sibling, even briefly between two looks, while a modal containing the card (SettingsDialog) does not.
    const modal = document.createElement("div");
    modal.setAttribute("role", "dialog");
    modal.setAttribute("aria-modal", "true");
    document.body.appendChild(modal);
    rerender(<Card says="d" />);
    await pass(2_000);
    expect([still.ready, still.whole]).toEqual([false, false]);
    modal.remove();
    await pass(RIPE_MS - 50);
    expect([still.ready, click()]).toEqual([false, false]);
    await pass(100);
    expect([still.ready, still.whole, click()]).toEqual([true, true, true]);

    // Toggling aria-modal="true" briefly between looks also restarts the cooldown.
    const toggling = document.createElement("div");
    document.body.appendChild(toggling);
    act(() => toggling.setAttribute("aria-modal", "true"));
    await pass(20);
    act(() => toggling.removeAttribute("aria-modal"));
    await pass(RIPE_MS - 50);
    expect(click()).toBe(false);
    await pass(100);
    expect(click()).toBe(true);
    toggling.remove();

    // A modal wrapping the card itself (like SettingsDialog) does not block its own card.
    act(() => container.setAttribute("aria-modal", "true"));
    await pass(LOOK_AGAIN);
    expect([still.ready, click()]).toEqual([true, true]);
    act(() => container.removeAttribute("aria-modal"));

    // A menu inside an inert layer does not block the active card.
    const hiddenLayer = document.createElement("div");
    hiddenLayer.setAttribute("inert", "");
    const inertMenu = document.createElement("div");
    inertMenu.setAttribute("role", "menu");
    hiddenLayer.appendChild(inertMenu);
    document.body.appendChild(hiddenLayer);
    await pass(LOOK_AGAIN);
    expect(click()).toBe(true);
    hiddenLayer.remove();
  });

  it("begins anew also where something was over it only between two looks", async () => {
    const { container } = render(<Card says="a" />);
    await pass(2_000);
    act(() => container.setAttribute("inert", ""));
    await act(async () => {});
    act(() => container.removeAttribute("inert"));
    await act(async () => {});
    expect(click()).toBe(false);
    await pass(RIPE_MS + 50);
    expect(click()).toBe(true);
  });

  it("does not stand in a window that is hidden, also with another text that came there", async () => {
    const { rerender } = render(<Card says="a" />);
    await pass(2_000);
    visibility = "hidden";
    act(() => void document.dispatchEvent(new Event("visibilitychange")));
    rerender(<Card says="b" />);
    await pass(60_000);
    expect(click()).toBe(false);
    visibility = "visible";
    act(() => void document.dispatchEvent(new Event("visibilitychange")));
    await pass(RIPE_MS - 50);
    expect([still.ready, click()]).toEqual([false, false]);
    await pass(100);
    expect([still.ready, click()]).toEqual([true, true]);
  });
});

it("does not hear a key's click that a busy page hears late, by when the hand made it", async () => {
  render(<Card says="a" />);
  await pass(3_000);
  expect(pressed(2_900)).toBe(false);
  expect(pressed(100)).toBe(true);
});

describe("buttons that nobody sees", () => {
  it("do not count the moment, and a key or a voice brings them into sight first", async () => {
    place = { ...place, height: 1_000 };
    const show = vi.mocked(Element.prototype.scrollIntoView);
    show.mockImplementation(() => {
      scroller().scrollTop = 300;
    });
    render(<Card says="a" />);
    await pass(5_000);
    expect(still.ready).toBe(false);
    // `Reject` asks for no reading, and nothing is rejected that nobody sees.
    expect(pressed()).toBe(false);
    expect(show).toHaveBeenCalledTimes(1);
    expect(pressed()).toBe(false);
    await pass(RIPE_MS - 50);
    expect([still.ready, pressed()]).toEqual([false, false]);
    await pass(350);
    expect([still.ready, pressed()]).toEqual([true, true]);
    expect(show).toHaveBeenCalledTimes(1);
  });

  it("do not count where one is cut", async () => {
    place = { ...place, height: 1_000 };
    render(<Card says="a" />);
    scroller().scrollTop = 290;
    await pass(5_000);
    expect(still.ready).toBe(false);
    scroller().scrollTop = 300;
    await pass(5_000);
    expect(still.ready).toBe(true);
  });

  it("do not count where something lies over one", async () => {
    const over = document.createElement("div");
    let hit: Element = over;
    Object.defineProperty(document, "elementFromPoint", { value: () => hit, configurable: true });
    try {
      render(<Card says="a" />);
      await pass(5_000);
      expect([still.ready, click()]).toEqual([false, false]);
      hit = document.querySelector("button") as Element;
      await pass(LOOK_AGAIN);
      expect(click()).toBe(false);
      await pass(RIPE_MS + 50);
      expect([still.ready, click()]).toEqual([true, true]);
    } finally {
      Reflect.deleteProperty(document, "elementFromPoint");
    }
  });
});

describe("a card longer than what shows of it", () => {
  beforeEach(() => {
    view = 300;
    place = { ...place, height: 1_000 };
  });
  const scroll = async (to: number) => {
    scroller().scrollTop = to;
    act(() => void window.dispatchEvent(new Event("scroll")));
    await pass(20);
  };

  it("is approved once all of it was in sight, from its top to the buttons", async () => {
    render(<Card says="a" />);
    await pass(1_000);
    expect([still.ready, still.whole]).toEqual([false, false]);
    for (const at of [200, 450]) await scroll(at);
    expect(still.whole).toBe(false);
    await scroll(700);
    expect([still.whole, approves()]).toEqual([true, null]);
    await pass(RIPE_MS + 50);
    expect([still.ready, approves()]).toEqual([true, "counts"]);
    // What was read stays read, wherever it is scrolled to and however wide it is by now.
    await scroll(0);
    place = { ...place, width: 300, height: 1_200 };
    await pass(1_000);
    expect(still.whole).toBe(true);
  });

  it("is not approved after a jump to its end, where the middle was never in sight; it can be rejected", async () => {
    render(<Card says="a" />);
    await pass(1_000);
    await scroll(700);
    await pass(1_000);
    expect([still.ready, still.whole]).toEqual([true, false]);
    expect(click()).toBe(true);
    // The first part nobody has seen comes into sight, with a little of what was read above it.
    expect(approves()).toBe("rest");
    expect(scroller().scrollTop).toBe(300 - 32);
  });

  it("keeps what Approve jumped to unread for its moment, so the person sees it and the alert", async () => {
    // Only a narrow middle strip (300..360) is skipped by a jump to the end.
    place = { ...place, height: 660 };
    render(<Card says="a" />);
    await pass(1_000);
    await scroll(360);
    await pass(1_000);
    expect([still.ready, still.whole]).toEqual([true, false]);
    expect(approves()).toBe("rest");
    // The browser fires scroll right away on the jump; the middle must not count as read in 0 ms.
    act(() => void window.dispatchEvent(new Event("scroll")));
    await pass(RIPE_MS - 50);
    expect(still.whole).toBe(false);
    await pass(100);
    expect(still.whole).toBe(true);
  });

  it("is read and approved by a key alone, part by part", async () => {
    render(<Card says="a" />);
    const tops: number[] = [];
    let presses = 0;
    for (let heard: string | null = null; heard !== "counts" && presses < 20; presses += 1) {
      await pass(1_000);
      heard = approves(0);
      tops.push(scroller().scrollTop);
    }
    // Two parts more and the end, with the buttons in sight: then it counts.
    expect(tops).toEqual([268, 536, 700, 700]);
  });

  it("begins anew with another text, and at another width while it is not read through", async () => {
    const { rerender } = render(<Card says="a" />);
    for (const at of [200, 450]) await scroll(at);
    place = { ...place, width: 300 };
    await pass(1_000);
    await scroll(700);
    expect(still.whole).toBe(false);
    for (const at of [450, 200, 0]) await scroll(at);
    expect(still.whole).toBe(true);
    await scroll(700);
    rerender(<Card says="b" />);
    await pass(1_000);
    expect([still.ready, still.whole]).toEqual([true, false]);
  });

  it("does not count what stood under a list or behind a line over its end", async () => {
    const { container } = render(<Card says="a" />);
    await pass(1_000);
    act(() => container.setAttribute("inert", ""));
    for (const at of [200, 450, 700]) await scroll(at);
    act(() => container.removeAttribute("inert"));
    await pass(1_000);
    expect(still.whole).toBe(false);
  });

  it("clips seen text above a sticky [data-over-card] alert until scrolled past it", async () => {
    // Card has 500px total (end at 464px); view is 300px, and [data-over-card] covers bottom 30px (270..300).
    place = { ...place, height: 500 };
    render(<Card says="a" overCard />);
    await pass(1_000);
    // At scrollTop=170, [170, 470] would cover 464 without [data-over-card]; with it at top=270, visible stops at 440 < 464.
    await scroll(170);
    await pass(500);
    expect(still.whole).toBe(false);
    // Scrolling to the bottom (scrollTop=200) lifts 464 above [data-over-card] (200+270=470 >= 464), marking it whole.
    await scroll(200);
    await pass(500);
    expect(still.whole).toBe(true);
  });

  it("resets whole when content above buttons expands (same width, after resize, or with a scrollbar)", async () => {
    place = { ...place, width: 600, height: 280 };
    render(<Card says="a" />);
    await pass(1_000);
    expect(still.whole).toBe(true);
    // 1) Pure narrowing reflow keeps whole true and tracks the new width/end, so a moderate expansion there resets whole
    //    even though its area stays below 1.5x of the original wide card.
    place = { ...place, width: 300, height: 340 };
    await pass(LOOK_AGAIN);
    expect(still.whole).toBe(true);
    place = { ...place, width: 300, height: 500 };
    await pass(LOOK_AGAIN);
    expect(still.whole).toBe(false);
    // 2) Expanding at the same tick as a vertical scrollbar narrows width by 15px also resets whole.
    place = { ...place, width: 400, height: 240 };
    cleanup();
    render(<Card says="b" />);
    await pass(1_000);
    expect(still.whole).toBe(true);
    place = { ...place, width: 385, height: 900 };
    await pass(LOOK_AGAIN);
    expect(still.whole).toBe(false);
  });
});

it("refreshes scroll cuts on ResizeObserver when a container changes overflow", async () => {
  let onResize: ResizeObserverCallback = () => {};
  vi.spyOn(ResizeObserver.prototype, "observe").mockImplementation(function (this: ResizeObserver) {
    // Capture callback via subclass/constructor spy below.
  });
  const OrigRO = globalThis.ResizeObserver;
  class SpyRO {
    constructor(cb: ResizeObserverCallback) {
      onResize = cb;
    }
    observe() {}
    disconnect() {}
    unobserve() {}
  }
  globalThis.ResizeObserver = SpyRO as unknown as typeof ResizeObserver;
  try {
    place = { ...place, height: 1_000 };
    render(<Card says="a" />);
    const box = scroller();
    box.style.overflowY = "visible";
    act(() => onResize([], {} as ResizeObserver));
    await pass(RIPE_MS + 50);
    // With overflowY visible (not cutting), buttons at 964 still lie outside window.innerHeight (768),
    // while inside a shorter box switching back to overflowY auto re-captures the cut at view=300.
    view = 300;
    place = { ...place, height: 500 };
    act(() => onResize([], {} as ResizeObserver));
    await pass(RIPE_MS + 50);
    expect(still.ready).toBe(true);
    box.style.overflowY = "auto";
    act(() => onResize([], {} as ResizeObserver));
    await pass(LOOK_AGAIN);
    expect(still.ready).toBe(false);
  } finally {
    globalThis.ResizeObserver = OrigRO;
  }
});

it("watches the size of a card that is drawn around whoever asks", async () => {
  const observed: Element[] = [];
  vi.spyOn(ResizeObserver.prototype, "observe").mockImplementation((one) => {
    observed.push(one);
  });
  function Inside({ card }: { card: RefObject<HTMLElement | null> }) {
    const buttons = useRef<HTMLDivElement>(null);
    useStandsStill(card, buttons, "a");
    return <div ref={buttons} />;
  }
  function Around() {
    const card = useRef<HTMLElement>(null);
    return (
      <article ref={card}>
        <Inside card={card} />
      </article>
    );
  }
  render(<Around />);
  await pass(50);
  expect(observed.map(({ tagName }) => tagName)).toEqual(["ARTICLE"]);
});

it("ignores scroll events from unrelated sibling scrollers without reading layout", async () => {
  render(
    <>
      <Card says="a" />
      <div data-sibling-scroller="" />
    </>,
  );
  await pass(2_000);
  expect(still.ready).toBe(true);
  const sibling = document.querySelector("[data-sibling-scroller]") as HTMLElement;
  const rectSpy = vi.mocked(Element.prototype.getBoundingClientRect);
  rectSpy.mockClear();

  act(() => {
    sibling.dispatchEvent(new Event("scroll"));
  });
  expect(rectSpy).not.toHaveBeenCalled();
  expect(still.ready).toBe(true);

  // Scrolling the card's own ancestor scroller still checks immediately.
  place = { ...place, top: -30 };
  act(() => {
    scroller().dispatchEvent(new Event("scroll"));
  });
  expect(rectSpy).toHaveBeenCalled();
  expect(still.ready).toBe(false);
});
