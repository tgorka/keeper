/** A path too long for its room folds its middle and comes to rest, and unfolds when it is given more room. */
import { act, render, screen } from "@testing-library/react";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import type { GraphRiverNodeVm } from "@/lib/core/gen/operations";
import { Breadcrumb } from "./breadcrumb";

/** Every observer, as the browser's: it speaks once as it begins, and at each change after. */
let observers: (() => void)[] = [];
let room = 100;
beforeEach(() => {
  observers = [];
  room = 100;
  vi.stubGlobal(
    "ResizeObserver",
    class {
      live = true;
      constructor(private readonly hears: () => void) {
        observers.push(() => {
          if (this.live) this.hears();
        });
      }
      observe() {}
      disconnect() {
        this.live = false;
      }
    },
  );
  vi.spyOn(Element.prototype, "clientWidth", "get").mockImplementation(() => room);
  vi.spyOn(Element.prototype, "scrollWidth", "get").mockImplementation(function (this: Element) {
    return this.querySelectorAll("li").length * 50;
  });
});
afterEach(() => {
  vi.unstubAllGlobals();
  vi.restoreAllMocks();
});

const PATH = ["All drives", "Notes", "Journal", "2026"].map(
  (title) => ({ id: title, title, kind: "Collection" }) as GraphRiverNodeVm,
);
const folded = () => screen.queryByRole("button", { name: /^Show the whole path/ }) !== null;

it("rests once it is folded, and unfolds for a change of its room alone", () => {
  render(
    <div>
      <Breadcrumb path={PATH} domain="All drives" onJump={() => {}} />
    </div>,
  );
  expect(folded()).toBe(true);
  // The browser lets each new observer speak as it begins: that may not bring another one.
  const made = observers.length;
  act(() => observers[made - 1]());
  expect(folded()).toBe(true);
  expect(observers).toHaveLength(made);

  room = 400;
  act(() => observers[made - 1]());
  expect(folded()).toBe(false);
});

it("cuts names only once nothing is left to fold, and says the last one whole", () => {
  const row = { ...PATH[3], id: "f-1", title: "Harbor walk at first light" };
  const path = (crumbs: GraphRiverNodeVm[]) => (
    <div>
      <Breadcrumb path={crumbs} row={row} domain="All drives" onJump={() => {}} />
    </div>
  );
  const nav = () => screen.getByRole("navigation", { name: "Breadcrumb" });
  room = 1000;
  const { rerender } = render(path(PATH));
  // It fits, and is measured at its full length.
  expect(nav()).not.toHaveAttribute("data-tight");
  room = 90;
  act(() => {
    for (const speaks of [...observers]) speaks();
  });
  act(() => {
    for (const speaks of [...observers]) speaks();
  });
  expect(folded()).toBe(true);
  expect(nav()).toHaveAttribute("data-tight");
  expect(screen.getByText(row.title)).toHaveAttribute("title", row.title);
  // Three names have nothing between them.
  rerender(path(PATH.slice(0, 2)));
  expect(folded()).toBe(false);
  expect(nav()).toHaveAttribute("data-tight");
});
