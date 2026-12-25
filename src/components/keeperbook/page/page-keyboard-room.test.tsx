import { act, createEvent, fireEvent, screen } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { surface } from "./test/fake-surface";
import { freshDevice, key, open, type } from "./test/open-page";

vi.mock("../canvas/page-surface", async () => await import("./test/fake-surface"));
vi.mock("@/lib/crash-report", () => ({ reportFrontendError: vi.fn() }));

/** The window over an on-screen keyboard: 800 high, `keyboard` of it covered. The page scrolls under it. */
let keyboard = 0;
let scrolled = 0;
const BOX_TOP = 600;
class Viewport extends EventTarget {
  offsetTop = 0;
  scale = 1;
  get height() {
    return 800 - keyboard;
  }
}
const viewport = new Viewport();
const raise = (height: number) =>
  act(() => {
    keyboard = height;
    viewport.dispatchEvent(new Event("resize"));
  });

beforeEach(() => {
  freshDevice();
  keyboard = 0;
  scrolled = 0;
  vi.stubGlobal("visualViewport", viewport);
  // Where the box stands on the screen follows how far the page was moved.
  const measure = Element.prototype.getBoundingClientRect;
  vi.spyOn(Element.prototype, "getBoundingClientRect").mockImplementation(function (this: Element) {
    if (this.getAttribute("role") === "textbox")
      return new DOMRect(100, BOX_TOP - scrolled, 480, 40);
    if (this.hasAttribute("data-keeperbook-page")) return new DOMRect(0, 0, 1280, 800);
    return measure.call(this);
  });
});
afterEach(() => {
  vi.unstubAllGlobals();
  vi.restoreAllMocks();
});

function openBox() {
  const page = open();
  screen.getByTestId("surface").addEventListener("wheel", (event) => {
    scrolled += event.deltaY;
  });
  key("t");
  act(() => surface.props?.onPlaceText?.({ x: 100, y: BOX_TOP }));
  return { ...page, box: screen.getByRole("textbox", { name: "Text box" }) };
}

describe("an on-screen keyboard", () => {
  it("does not cover a box nothing was typed in yet: its line stays 48 above the keys", () => {
    openBox();
    expect(scrolled).toBe(0);
    raise(350);
    // The line ends at 640; 450 - 48 is what is free.
    expect(scrolled).toBe(640 - 402);
  });

  it("gives the old view back when it closes", () => {
    const { box } = openBox();
    raise(350);
    type(box, "a");
    raise(0);
    expect(scrolled).toBe(0);
    raise(350);
    fireEvent.keyDown(box, { key: "Escape" });
    raise(0);
    expect(scrolled).toBe(0);
  });

  it("leaves the view to somebody who moved the page meanwhile", () => {
    openBox();
    raise(350);
    act(() => surface.props?.onGesture?.("pan"));
    act(() => surface.props?.onGesture?.(null));
    const stands = scrolled;
    raise(0);
    expect(scrolled).toBe(stands);
  });

  it("moves nothing for a wheel that is turned by nobody", () => {
    openBox();
    const event = createEvent.wheel(screen.getByTestId("surface"), { deltaY: 5 });
    expect(event.isTrusted).toBe(false);
    raise(60);
    expect(scrolled).toBe(0);
  });
});
