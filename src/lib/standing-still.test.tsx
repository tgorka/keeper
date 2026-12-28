/** What decides hears a press only on a card that has stood still in sight for its moment (all-in-river story 4.5). */
import { act, cleanup, render } from "@testing-library/react";
import { type RefObject, useRef } from "react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { RIPE_MS } from "@/lib/presses";
import { type Still, useStandsStill } from "@/lib/standing-still";

let place = { left: 0, top: 0, width: 400, height: 200 };
let still: Still;
let visibility: DocumentVisibilityState = "visible";

function Card({ says, clock }: { says: string; clock?: number }) {
  const card = useRef<HTMLElement>(null);
  still = useStandsStill(card, says);
  return (
    <article ref={card}>
      {says} {clock}
    </article>
  );
}

const pass = (ms: number) => act(() => vi.advanceTimersByTimeAsync(ms));
/** A click of a pointer, made so long ago. */
const click = (agoMs = 0) => still.counts({ detail: 1, timeStamp: performance.now() - agoMs });
/** A click no pointer made: a key's, or a screen reader's. */
const pressed = () => still.counts({ detail: 0, timeStamp: performance.now() });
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
  vi.spyOn(Element.prototype, "getBoundingClientRect").mockImplementation(
    () => ({ ...place, right: 0, bottom: 0, x: 0, y: 0, toJSON: () => null }) as DOMRect,
  );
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
    expect(still.counts({ detail: 2, timeStamp: performance.now() })).toBe(false);
    expect(click()).toBe(true);
  });

  it.each([
    ["a list or an open file", "inert", ""],
    ["a dialog", "aria-hidden", "true"],
    ["a view of keeper's", "data-covered", ""],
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

it("watches the size of a card that is drawn around whoever asks", async () => {
  const observed: Element[] = [];
  vi.spyOn(ResizeObserver.prototype, "observe").mockImplementation((one) => {
    observed.push(one);
  });
  function Inside({ card }: { card: RefObject<HTMLElement | null> }) {
    useStandsStill(card, "a");
    return null;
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
