/** The path keeps both its ends where it is longer than its room (E02-REQ-10, INV-14). */
import { act, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { GraphRiverNodeVm } from "@/lib/core/gen/operations";
import { Breadcrumb } from "./breadcrumb";

const node = (title: string): GraphRiverNodeVm => ({
  id: title,
  kind: "Collection",
  title,
  link: `keeper://d/tgdrive/node/${title}`,
  priority: "normal",
});
const PATH = ["tgdrive", "Notes", "Journal", "2026"].map(node);

/** What the nav shows of its content, which is 100 px a crumb. */
let room = 1000;
let resized: () => void = () => {};

beforeEach(() => {
  room = 1000;
  vi.spyOn(HTMLElement.prototype, "clientWidth", "get").mockImplementation(() => room);
  vi.spyOn(HTMLElement.prototype, "scrollWidth", "get").mockImplementation(function (
    this: HTMLElement,
  ) {
    return this.querySelectorAll("li").length * 100;
  });
  vi.stubGlobal(
    "ResizeObserver",
    class {
      constructor(callback: () => void) {
        resized = callback;
      }
      observe() {}
      disconnect() {}
    },
  );
});
afterEach(() => {
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
});

const crumbs = () => screen.getAllByRole("listitem").map((li) => li.textContent);
const show = (path = PATH, row: GraphRiverNodeVm | null = node("Harbor walk")) => (
  <Breadcrumb path={path} row={row} domain="tgdrive" onJump={onJump} />
);
const onJump = vi.fn();

describe("a path longer than its room", () => {
  it("is whole while it fits", () => {
    render(show());
    expect(crumbs()).toEqual(["tgdrive", "Notes", "Journal", "2026", "Harbor walk"]);
  });

  it("keeps the drive, the folder and the selected row, and says what it folded", () => {
    room = 420;
    render(show());
    expect(crumbs()).toEqual(["tgdrive", "…", "2026", "Harbor walk"]);
    expect(
      screen.getByRole("button", { name: "Show the whole path: Notes, Journal" }),
    ).toHaveAttribute("title", "Notes › Journal");
    // The ends still lead where they say, with the depth they have in the whole path.
    fireEvent.click(screen.getByRole("button", { name: "2026" }));
    expect(onJump).toHaveBeenLastCalledWith(PATH[3], 4);
  });

  it("says that a file is its last, whose name is cut before its folder's", () => {
    room = 420;
    const { rerender } = render(show());
    const nav = screen.getByRole("navigation", { name: "Breadcrumb" });
    expect(nav).toHaveAttribute("data-tight");
    expect(nav).toHaveAttribute("data-file");
    rerender(show(PATH, null));
    expect(nav).not.toHaveAttribute("data-file");
  });

  it("unfolds on a press with the focus on the first name it stood for, until the path changes", async () => {
    room = 420;
    const { rerender } = render(show());
    fireEvent.click(screen.getByRole("button", { name: /Show the whole path/ }));
    expect(crumbs()).toEqual(["tgdrive", "Notes", "Journal", "2026", "Harbor walk"]);
    await waitFor(() => expect(screen.getByRole("button", { name: "Notes" })).toHaveFocus());
    rerender(show(PATH, node("Winter light")));
    expect(crumbs()).toEqual(["tgdrive", "…", "2026", "Winter light"]);
  });

  it("is whole again once it has the room", () => {
    room = 420;
    render(show());
    // A browser's observer says how wide all is as it begins (`breadcrumb-rest.test.tsx`).
    act(() => resized());
    expect(crumbs()).toHaveLength(4);
    room = 1000;
    act(() => resized());
    expect(crumbs()).toHaveLength(5);
  });

  it("folds nothing where there is nothing between the ends", () => {
    room = 120;
    render(show(PATH.slice(0, 2)));
    expect(crumbs()).toEqual(["tgdrive", "Notes", "Harbor walk"]);
  });
});
