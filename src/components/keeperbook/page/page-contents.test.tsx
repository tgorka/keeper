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

  const contents = () => {
    press("More");
    press("Page contents");
    return screen.getByRole("dialog", { name: "Page contents" });
  };

  it("deletes, moves and copies only what was chosen when somebody writes in the same row", () => {
    const { session } = open([strokeOn(2, 100)]);
    const menu = contents();
    fireEvent.click(within(menu).getByRole("button", { name: "1 stroke" }));
    act(() =>
      session.elsewhere((other) => {
        const added = { ...strokeOn(2, 300, "s000000002"), band: other.doc.bands[2].id };
        other.apply({ kind: "add", elements: [added] });
      }),
    );
    fireEvent.click(within(menu).getByRole("button", { name: "Larger" }));
    expect(session.model.doc.elements.get("s000000002")).toMatchObject({ width: 2.4, x: 300 });
    fireEvent.click(within(menu).getByRole("button", { name: "Duplicate" }));
    expect(lastCall("select")).toEqual([["s000000001"]]);
    fireEvent.click(within(menu).getByRole("button", { name: "Delete" }));
    expect([...session.model.doc.elements.keys()]).toEqual(["s000000002"]);
  });

  it("lets a choice go when somebody changes what was chosen, and says so", () => {
    const { session } = open([textOn(1, "Leave by 6")]);
    const menu = contents();
    fireEvent.click(within(menu).getByRole("button", { name: "Leave by 6" }));
    act(() =>
      session.elsewhere((other) =>
        other.apply({ kind: "text", id: "t000000001", html: "Leave by 7" }),
      ),
    );
    expect(within(menu).queryByRole("button", { name: "Delete" })).toBeNull();
    expect(screen.getByText("This selection changed. Select it again.")).toBeVisible();
  });

  const describeAs = (session: ReturnType<typeof open>["session"], alt: string) =>
    act(() =>
      session.elsewhere((other) => {
        const picture = other.doc.elements.get("i000000001");
        if (picture?.type === "image")
          other.apply({ kind: "replace", elements: [{ ...picture, alt }] });
      }),
    );
  const altOf = (session: ReturnType<typeof open>["session"]) =>
    session.model.doc.elements.get("i000000001");

  it("leaves somebody else's description alone when nothing was typed", () => {
    const { session } = open([imageOn(4, "assets/map.png", "before")]);
    const menu = contents();
    fireEvent.click(within(menu).getByRole("button", { name: "before" }));
    const field = within(menu).getByRole("textbox", { name: "Picture description" });
    field.focus();
    describeAs(session, "new");
    fireEvent.blur(field);
    expect(altOf(session)).toMatchObject({ alt: "new" });
  });

  describe("a description two people wrote at once", () => {
    const inConflict = () => {
      const { session, unmount } = open([imageOn(4, "assets/map.png", "before")]);
      const menu = contents();
      fireEvent.click(within(menu).getByRole("button", { name: "before" }));
      const field = within(menu).getByRole("textbox", { name: "Picture description" });
      fireEvent.change(field, { target: { value: "mine" } });
      describeAs(session, "theirs");
      fireEvent.blur(field);
      expect(altOf(session)).toMatchObject({ alt: "theirs" });
      expect(within(menu).getByText("Somebody else described it as: theirs")).toBeVisible();
      expect(field).toHaveValue("mine");
      return { session, menu, field, unmount };
    };

    it.each([
      "blur",
      "escape",
      "close",
      "unmount",
      "another tool",
    ])("stays theirs after %s", (way) => {
      const { session, menu, field, unmount } = inConflict();
      if (way === "blur") for (let i = 0; i < 3; i += 1) fireEvent.blur(field);
      if (way === "escape") fireEvent.keyDown(field, { key: "Escape" });
      if (way === "close") fireEvent.click(within(menu).getByRole("button", { name: "Close" }));
      if (way === "unmount") unmount();
      if (way === "another tool") act(() => surface.props?.onGesture?.("stroke"));
      expect(altOf(session)).toMatchObject({ alt: "theirs" });
    });

    it("is replaced by Enter or by the button, and by nothing written after what was read", () => {
      const first = inConflict();
      describeAs(first.session, "newer");
      fireEvent.keyDown(first.field, { key: "Enter" });
      expect(altOf(first.session)).toMatchObject({ alt: "newer" });
      expect(within(first.menu).getByText("Somebody else described it as: newer")).toBeVisible();
      fireEvent.keyDown(first.field, { key: "Enter" });
      expect(altOf(first.session)).toMatchObject({ alt: "mine" });
      first.unmount();

      const second = inConflict();
      fireEvent.click(within(second.menu).getByRole("button", { name: "Replace it" }));
      expect(altOf(second.session)).toMatchObject({ alt: "mine" });
    });

    it("is left to them by the other button", () => {
      const { session, menu, field } = inConflict();
      fireEvent.click(within(menu).getByRole("button", { name: "Keep theirs" }));
      expect(field).toHaveValue("theirs");
      fireEvent.blur(field);
      expect(altOf(session)).toMatchObject({ alt: "theirs" });
      expect(within(menu).queryByRole("alert")).toBeNull();
    });
  });

  it("changes only the words of a picture that somebody moved in the same moment", () => {
    const { session } = open([imageOn(4, "assets/map.png", "before")]);
    const menu = contents();
    fireEvent.click(within(menu).getByRole("button", { name: "before" }));
    const field = within(menu).getByRole("textbox", { name: "Picture description" });
    fireEvent.change(field, { target: { value: "mine" } });
    act(() => {
      session.elsewhere((other) => {
        const picture = other.doc.elements.get("i000000001");
        if (picture) other.apply({ kind: "replace", elements: [{ ...picture, x: 700 }] });
      });
      // Before anything of it is drawn here.
      fireEvent.keyDown(field, { key: "Enter" });
    });
    expect(altOf(session)).toMatchObject({ x: 700, alt: "mine" });
  });

  it("keeps a description when the menu is closed over it", () => {
    const { session } = open([imageOn(4, "assets/map.png", "before")]);
    const menu = contents();
    fireEvent.click(within(menu).getByRole("button", { name: "before" }));
    fireEvent.change(within(menu).getByRole("textbox", { name: "Picture description" }), {
      target: { value: "mine" },
    });
    fireEvent.click(within(menu).getByRole("button", { name: "Close" }));
    expect(altOf(session)).toMatchObject({ alt: "mine" });
  });
});
