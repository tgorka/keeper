import { act, fireEvent, screen, within } from "@testing-library/react";
import axe from "axe-core";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { imageOn, strokeOn, textOn } from "./test/fake-session";
import { surface } from "./test/fake-surface";
import { ADA, freshDevice, LEO, lastCall, open, press } from "./test/open-page";

vi.mock("../canvas/page-surface", async () => await import("./test/fake-surface"));
vi.mock("@/lib/crash-report", () => ({ reportFrontendError: vi.fn() }));

beforeEach(freshDevice);
afterEach(() => {
  vi.useRealTimers();
  vi.restoreAllMocks();
});

describe("the page without a pen", () => {
  it("lists what is on the page by row and moves, enlarges and describes it", () => {
    const { session } = open([
      strokeOn(2, 100),
      strokeOn(2, 200, "s000000002"),
      textOn(1, "Leave by <b>6:30</b>"),
      imageOn(4, "assets/map.png"),
    ]);
    press("More");
    press("Page contents");
    const menu = screen.getByRole("dialog", { name: "Page contents" });
    const heads = within(menu)
      .getAllByRole("heading", { level: 3 })
      .map((one) => one.textContent);
    expect(heads).toEqual(["Row 2", "Row 3", "Row 5"]);
    expect(within(menu).getByRole("button", { name: "2 strokes" })).toBeVisible();
    const words = within(menu).getByRole("button", { name: "Leave by 6:30" });
    fireEvent.click(words);
    expect(lastCall("select")).toEqual([["t000000001"]]);
    fireEvent.keyDown(words, { key: "ArrowRight" });
    fireEvent.keyDown(words, { key: "ArrowDown", shiftKey: true });
    const moved = session.model.doc.elements.get("t000000001");
    expect(moved?.x).toBe(81);
    expect(moved?.band).toBe(session.model.doc.bands[2].id);
    fireEvent.click(within(menu).getByRole("button", { name: "Picture" }));
    fireEvent.click(within(menu).getByRole("button", { name: "Larger" }));
    const field = within(menu).getByRole("textbox", { name: "Picture description" });
    fireEvent.change(field, { target: { value: "The pass" } });
    fireEvent.blur(field);
    expect(session.model.doc.elements.get("i000000001")).toMatchObject({ w: 330, alt: "The pass" });
  });

  it("offers what can be done with a selection beside it", () => {
    open([textOn(5, "ab")]);
    act(() => surface.props?.onSelection?.(["t000000001"]));
    act(() => surface.props?.onSelectionBounds?.({ x: 300, y: 300, width: 100, height: 40 }));
    const bar = screen.getByRole("toolbar", { name: "Selection" });
    expect(
      within(bar)
        .getAllByRole("button")
        .map((one) => one.textContent),
    ).toEqual(["Edit text", "Duplicate", "Delete", ""]);
    expect(screen.getByText("1 item selected.")).toBeInTheDocument();
    fireEvent.click(within(bar).getByRole("button", { name: "Edit text" }));
    expect(screen.getByRole("textbox", { name: "Text box" })).toHaveFocus();
  });

  it.each(["the page", "its menus", "the board"])("has no fault axe can find: %s", async (what) => {
    const { session } = open([textOn(5, "ab"), imageOn(7, "assets/map.png", "Map")]);
    act(() => session.tell({ peers: [ADA, LEO], notice: "nearly_full" }));
    if (what === "its menus") press("Paper, Dots");
    if (what === "the board") {
      press("More");
      press("Show as board");
    }
    await screen.findByText("Picture unavailable on this device.");
    const result = await axe.run(document.body, {
      // jsdom has no layout and no colours; the page is one region of keeper's window, not a document.
      rules: { "color-contrast": { enabled: false }, region: { enabled: false } },
    });
    expect(result.violations.map((one) => `${one.id}: ${one.nodes[0]?.html}`)).toEqual([]);
  });
});
