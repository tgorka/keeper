import { act, fireEvent, screen, waitFor, within } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { ShelfFailure } from "@/lib/keeperbook/shelf";
import { createPageTools } from "@/lib/keeperbook/ui/page-tools";
import { changePen, changePreferences, readPreferences } from "@/lib/keeperbook/ui/preferences";
import { isPenOnly, keepChoices, setPenOnly } from "@/lib/pen-only";
import { platformStore } from "@/lib/stores/platform";
import { KeeperbookPage } from "./index";
import { fakeSession, strokeOn, textOn } from "./test/fake-session";
import { callsOf, surface } from "./test/fake-surface";
import { ADA, atWidth, freshDevice, key, open, press, type } from "./test/open-page";

vi.mock("../canvas/page-surface", async () => await import("./test/fake-surface"));
vi.mock("@/lib/crash-report", () => ({ reportFrontendError: vi.fn() }));

beforeEach(freshDevice);
afterEach(() => {
  vi.useRealTimers();
  vi.restoreAllMocks();
});

describe("the page's bars", () => {
  it("opens with the pen in hand and says where the page is and that it is saved", () => {
    open();
    expect(screen.getByRole("button", { name: "Pen" })).toHaveAttribute("aria-pressed", "true");
    expect(screen.getByText("Field notes")).toBeVisible();
    expect(screen.getByRole("button", { name: "Rename page, North ridge" })).toBeVisible();
    expect(screen.getByText("Saved")).toBeVisible();
    expect(surface.props?.tools).toMatchObject({
      tool: "pen",
      pen: { ink: "ink", width: 2.4 },
      eraser: { mode: "stroke", width: 20 },
      fingerDraws: false,
    });
  });

  it("changes the pen in hand from its settings, and the slot and the device keep it", () => {
    const { unmount } = open();
    press("Pen");
    const menu = screen.getByRole("dialog", { name: "Pen settings" });
    fireEvent.click(within(menu).getByRole("button", { name: "Green" }));
    fireEvent.click(within(menu).getByRole("button", { name: "Width 5" }));
    expect(surface.props?.tools.pen).toEqual({ ink: "green", width: 5 });
    press("Pen 2, Blue, 3.2");
    expect(surface.props?.tools.pen).toEqual({ ink: "blue", width: 3.2 });
    expect(screen.queryByRole("dialog")).toBeNull();
    unmount();
    open();
    expect(screen.getByRole("button", { name: "Pen 1, Green, 5" })).toBeVisible();
    expect(surface.props?.tools.pen).toEqual({ ink: "blue", width: 3.2 });
  });

  it("gives every tool its key and the design's hint", () => {
    open();
    key("l");
    expect(surface.props?.tools.tool).toBe("lasso");
    expect(screen.getByText("Draw around items or tap one.")).toBeVisible();
    key("e");
    expect(surface.props?.tools.tool).toBe("eraser");
    key("e");
    fireEvent.click(screen.getByRole("button", { name: "Highlights only" }));
    expect(surface.props?.tools.eraser.mode).toBe("mark");
    key("3");
    expect(surface.props?.tools).toMatchObject({ tool: "pen", pen: { ink: "red" } });
    key("p", { ctrlKey: true });
    expect(screen.queryByRole("dialog")).toBeNull();
  });

  it("takes the Text tool's hint away when a box opens, and no other words", () => {
    open();
    key("t");
    expect(screen.getByText("Tap where you want to type.")).toBeVisible();
    act(() => surface.props?.onPlaceText?.({ x: 100, y: 100 }));
    expect(screen.getByRole("textbox")).toBeVisible();
    expect(screen.queryByText("Tap where you want to type.")).toBeNull();
    act(() => surface.props?.onSay?.("Only empty rows can be removed."));
    act(() => surface.props?.onPlaceText?.({ x: 100, y: 300 }));
    expect(screen.getByText("Only empty rows can be removed.")).toBeVisible();
  });

  it("moves along a bar with the arrows, with one tab stop", () => {
    open();
    const rail = screen.getByRole("toolbar", { name: "Writing tools" });
    const stops = () =>
      within(rail)
        .getAllByRole("button")
        .filter((one) => one.tabIndex === 0);
    expect(stops()).toEqual([screen.getByRole("button", { name: "Pen" })]);
    screen.getByRole("button", { name: "Pen" }).focus();
    fireEvent.keyDown(document.activeElement as Element, { key: "ArrowDown" });
    expect(screen.getByRole("button", { name: "Highlighter" })).toHaveFocus();
    expect(stops()).toHaveLength(1);
    fireEvent.keyDown(document.activeElement as Element, { key: "End" });
    expect(screen.getByRole("button", { name: "Pen 3, Red, 2.4" })).toHaveFocus();
  });

  it("gets out of the way while the pen writes and comes back after 650 ms", () => {
    vi.useFakeTimers();
    open();
    const rail = screen.getByRole("toolbar", { name: "Writing tools" });
    act(() => surface.props?.onWriting?.(true));
    expect(rail).toHaveClass("opacity-0", "pointer-events-none");
    act(() => surface.props?.onWriting?.(false));
    act(() => vi.advanceTimersByTime(600));
    act(() => surface.props?.onWriting?.(true));
    act(() => surface.props?.onWriting?.(false));
    act(() => vi.advanceTimersByTime(600));
    expect(rail).toHaveClass("opacity-0");
    act(() => vi.advanceTimersByTime(60));
    expect(rail).not.toHaveClass("opacity-0");
  });

  /** A finger somewhere on the window: jsdom has no pointer events of its own. */
  const finger = (pointerType = "touch", on: Element = document.body) => {
    const event = new MouseEvent("pointerdown", { bubbles: true });
    Object.defineProperty(event, "pointerType", { value: pointerType });
    fireEvent(on, event);
  };
  const penOnly = () => screen.queryByRole("button", { name: "Pen only" });

  it("offers Pen only where a pen or a finger was seen, and not to a mouse", () => {
    open();
    finger("mouse");
    expect(penOnly()).toBeNull();
    press("More");
    expect(
      within(screen.getByRole("dialog")).queryByRole("button", { name: "Pen only" }),
    ).toBeNull();
    key("Escape");
    finger();
    expect(penOnly()).toHaveAttribute("aria-pressed", "false");
  });

  describe("on a phone", () => {
    const device = (phone: boolean, tablet = false) =>
      platformStore.getState().applySnapshot({
        urlForm: "scheme",
        tablet,
        disclosure: phone
          ? {
              heading: "On this iPhone",
              lines: [],
              docsUrl: "https://example.org",
              docsLabel: "More",
            }
          : null,
      });
    afterEach(() => device(false));

    it("the finger draws from the start, and Pen only waits for a pen", () => {
      device(true);
      open();
      expect(surface.props?.tools).toMatchObject({ fingerDraws: true, penOnly: false });
      finger();
      expect(penOnly()).toBeNull();
      finger("pen");
      expect(penOnly()).toHaveAttribute("aria-pressed", "false");
      // With it the bar is wider than the phone: it stays at the end of what is seen.
      expect(penOnly()).toHaveClass("sticky", "right-0");
      act(() => surface.props?.onPenSeen?.());
      expect(surface.props?.tools.fingerDraws).toBe(false);
    });

    it("Pen only left on stays on, with the way to switch it off", () => {
      device(true);
      const { unmount } = open();
      finger("pen");
      press("Pen only");
      unmount();
      open();
      expect(surface.props?.tools).toMatchObject({ fingerDraws: false, penOnly: true });
      expect(penOnly()).toHaveAttribute("aria-pressed", "true");
      press("Pen only");
      // The finger is the pen again, and the switch did not go from under it.
      expect(surface.props?.tools).toMatchObject({ fingerDraws: true, penOnly: false });
      expect(penOnly()).toHaveAttribute("aria-pressed", "false");
    });

    it("once a pen was seen, Pen only switched off leaves the finger to move the page", () => {
      device(true);
      open();
      finger("pen");
      act(() => surface.props?.onPenSeen?.());
      press("Pen only");
      press("Pen only");
      expect(surface.props?.tools).toMatchObject({ fingerDraws: false, penOnly: false });
    });

    it("the bar lies at the foot, the paper ends above it, and zoom stays clear of both", () => {
      device(true);
      atWidth(430);
      open();
      expect(screen.getByRole("toolbar", { name: "Writing tools" })).toHaveAttribute(
        "aria-orientation",
        "horizontal",
      );
      expect(screen.getByTestId("surface").parentElement).toHaveClass(
        "bottom-[calc(60px+var(--safe-bottom))]",
      );
      expect(screen.getByRole("toolbar", { name: "Writing tools" })).toHaveClass(
        "[&>button]:min-w-8",
      );
      const zoom = () => screen.getByRole("toolbar", { name: "Zoom" });
      expect(zoom()).toHaveClass("bottom-[calc(68px+var(--safe-bottom))]");
    });

    it("held sideways zoom stands beside the bar where both fit, and else above it", () => {
      device(true);
      const zoom = () => screen.getByRole("toolbar", { name: "Zoom" });
      const bar = () => screen.getByRole("toolbar", { name: "Writing tools" });
      // The narrowest with a notch at both sides: ten tools and zoom fit, the bar at its own side.
      atWidth(812);
      const { unmount } = open();
      expect(zoom()).toHaveClass("bottom-[calc(4px+var(--safe-bottom))]");
      expect(bar()).toHaveClass("mr-auto");
      // "Pen only" and the way to move the page make it longer than is left beside zoom.
      finger("pen");
      press("Pen only");
      expect(zoom()).toHaveClass("bottom-[calc(68px+var(--safe-bottom))]");
      expect(bar()).toHaveClass("mx-auto");
      press("Pen only");
      unmount();
    });

    it("a notice and a passing word stand above zoom where that is above the bar", async () => {
      device(true);
      atWidth(390);
      const { session } = open();
      act(() => session.tell({ save: "failed", notice: "failed" }));
      expect(screen.getByRole("alert").closest('[class*="132px"]')).not.toBeNull();
      press("Lasso");
      const hint = await screen.findByText("Draw around items or tap one.");
      expect(hint.closest('[class*="132px"]')).not.toBeNull();
    });

    it("a page that is only shown has no bar, and zoom stands at the foot", () => {
      device(true);
      atWidth(390);
      open([], { reading: true });
      expect(screen.queryByRole("toolbar", { name: "Writing tools" })).toBeNull();
      expect(screen.getByRole("toolbar", { name: "Zoom" })).toHaveClass(
        "bottom-[calc(12px+var(--safe-bottom))]",
      );
    });

    it("a tablet keeps its fingers for moving the page", () => {
      device(true, true);
      open();
      expect(surface.props?.tools.fingerDraws).toBe(false);
      finger();
      expect(penOnly()).not.toBeNull();
    });
  });

  it("hears Pen only as it is set beside it, and never brings its own old setting back", () => {
    open();
    finger();
    act(() => setPenOnly(true));
    expect(penOnly()).toHaveAttribute("aria-pressed", "true");
    expect(surface.props?.tools).toMatchObject({ penOnly: true });
    // Another of its choices is remembered, and that one alone.
    press("More");
    press("Left-handed");
    expect(readPreferences("device")).toMatchObject({ penOnly: true, leftHanded: true });
    act(() => setPenOnly(false));
    expect(penOnly()).toHaveAttribute("aria-pressed", "false");
    expect(readPreferences("device")).toMatchObject({ penOnly: false, leftHanded: true });
  });

  it("has the pen's settings in one panel that stays open, in the design's order", () => {
    open();
    finger();
    press("Pen");
    const menu = screen.getByRole("dialog", { name: "Pen settings" });
    const inIt = (name: string) => within(menu).getByRole("button", { name });
    const names = within(menu)
      .getAllByRole("button")
      .map((one) => one.getAttribute("aria-label"));
    const inks = ["Ink", "Blue", "Red", "Green", "Orange", "Ochre", "Teal", "Grey"];
    expect(names).toEqual([
      "Close",
      ...["Pen 1", "Pen 2", "Pen 3"],
      ...inks,
      ...[1.2, 1.8, 2.4, 3.2, 5, 8].map((width) => `Width ${width}`),
      ...["Hold for shapes", "Left-handed", "Hide tools while writing"],
      ...["Draw with finger", "Pen only"],
    ]);
    fireEvent.click(inIt("Pen 3"));
    fireEvent.click(inIt("Teal"));
    expect(surface.props?.tools.pen).toEqual({ ink: "teal", width: 2.4 });
    fireEvent.click(inIt("Draw with finger"));
    expect(surface.props?.tools).toMatchObject({ fingerDraws: true, penOnly: false });
    fireEvent.click(inIt("Pen only"));
    expect(surface.props?.tools).toMatchObject({ fingerDraws: false, penOnly: true });
    expect(inIt("Draw with finger")).toHaveAttribute("aria-pressed", "false");
    fireEvent.click(inIt("Left-handed"));
    expect(readPreferences("device")).toMatchObject({ pen: 2, leftHanded: true, penOnly: true });
    // The active pen's own button closes it again.
    press("Pen");
    expect(screen.queryByRole("dialog")).toBeNull();
  });

  it("takes over every choice that is made elsewhere while it is open", () => {
    open();
    act(() => void changePen(0, { ink: "green", width: 8 }));
    expect(surface.props?.tools.pen).toEqual({ ink: "green", width: 8 });
    act(() => void changePreferences({ pen: 1, shapeHold: false, leftHanded: true }));
    expect(surface.props?.tools).toMatchObject({ pen: { ink: "blue" }, shapeHold: false });
    press("Pen");
    const menu = screen.getByRole("dialog", { name: "Pen settings" });
    const inIt = (name: string) => within(menu).getByRole("button", { name });
    expect(inIt("Pen 2")).toHaveAttribute("aria-pressed", "true");
    expect(inIt("Left-handed")).toHaveAttribute("aria-pressed", "true");
    // Its own next choice brings nothing old back.
    fireEvent.click(inIt("Red"));
    expect(readPreferences("device")).toMatchObject({
      pens: [
        { ink: "green", width: 8 },
        { ink: "red", width: 3.2 },
        { ink: "red", width: 2.4 },
      ],
      pen: 1,
      shapeHold: false,
      leftHanded: true,
    });
  });

  it("is another account's when the account changes and the page stays", () => {
    keepChoices("leo", { leftHanded: true, penOnly: true });
    const tools = createPageTools("mia");
    const leave = tools.getState().follow("mia");
    leave();
    const stop = tools.getState().follow("leo");
    expect(tools.getState().preferences).toMatchObject({ leftHanded: true, penOnly: true });
    tools.getState().setPenOnly(false);
    expect([isPenOnly("leo"), isPenOnly("mia")]).toEqual([false, false]);
    tools.getState().prefer({ leftHanded: false });
    expect(readPreferences("leo").leftHanded).toBe(false);
    stop();
  });

  it("Pen only is one press away, gives the pen a way to move the page, and stays on this device", () => {
    const { unmount } = open();
    finger("pen");
    expect(screen.queryByRole("button", { name: "Move page" })).toBeNull();
    press("Pen only");
    expect(screen.getByText("Pen only on")).toBeVisible();
    expect(surface.props?.tools).toMatchObject({ penOnly: true, tool: "pen" });
    press("Move page");
    expect(surface.props?.tools.tool).toBe("hand");
    press("Eraser");
    expect(surface.props?.tools.tool).toBe("eraser");
    unmount();
    // Another start: nothing was touched yet, and the way to switch it off is there.
    open();
    expect(surface.props?.tools.penOnly).toBe(true);
    press("Highlighter");
    press("Move page");
    press("Pen only");
    expect(screen.getByText("Pen only off")).toBeVisible();
    expect(penOnly()).toHaveAttribute("aria-pressed", "false");
    // Its button is gone: the tool before it is in hand again.
    expect(screen.queryByRole("button", { name: "Move page" })).toBeNull();
    expect(surface.props?.tools).toMatchObject({ penOnly: false, tool: "marker" });
  });

  it("with Pen only a palm on the paper closes no open text box; the pen does", () => {
    open();
    finger();
    press("Pen only");
    key("t");
    const paper = screen.getByTestId("surface");
    act(() => surface.props?.onPlaceText?.({ x: 100, y: 100 }));
    finger("touch", paper);
    expect(screen.getByRole("textbox")).toBeVisible();
    finger("pen", paper);
    expect(screen.queryByRole("textbox")).toBeNull();
    press("Pen only");
    act(() => surface.props?.onPlaceText?.({ x: 100, y: 100 }));
    finger("touch", paper);
    expect(screen.queryByRole("textbox")).toBeNull();
  });

  it("Pen only and Draw with finger switch each other off", () => {
    open();
    finger();
    const choose = (name: string) => {
      press("More");
      fireEvent.click(within(screen.getByRole("dialog")).getByRole("button", { name }));
    };
    choose("Draw with finger");
    expect(surface.props?.tools).toMatchObject({ fingerDraws: true, penOnly: false });
    press("More");
    const item = within(screen.getByRole("dialog")).getByRole("button", { name: "Pen only" });
    expect(item).toHaveAccessibleDescription(
      "Fingers do nothing on the page. Use the pen, or Move page.",
    );
    fireEvent.click(item);
    expect(surface.props?.tools).toMatchObject({ fingerDraws: false, penOnly: true });
    choose("Draw with finger");
    expect(surface.props?.tools).toMatchObject({ fingerDraws: true, penOnly: false });
    expect(penOnly()).toHaveAttribute("aria-pressed", "false");
  });

  it("keeps nothing of one page over another", () => {
    const { rerender } = open([textOn(5, "ab")]);
    key("t");
    act(() => surface.props?.onPlaceText?.({ x: 100, y: 100 }));
    expect(screen.getByRole("textbox")).toBeVisible();
    const next = fakeSession([], { title: "Lake survey" });
    rerender(
      <KeeperbookPage session={next} notebookName={null} onClose={vi.fn()} onNewPage={vi.fn()} />,
    );
    expect(screen.queryByRole("textbox")).toBeNull();
    expect(screen.getByRole("button", { name: "Rename page, Lake survey" })).toBeVisible();
    expect(surface.props?.model).toBe(next.model);
  });

  it("shows what the surface has to say where it shows its own hints", () => {
    open();
    act(() => surface.props?.onSay?.("Only empty rows can be removed."));
    expect(screen.getByText("Only empty rows can be removed.")).toBeVisible();
  });

  it("stays when the person wants it to stay", () => {
    open();
    press("More");
    press("Hide tools while writing");
    act(() => surface.props?.onWriting?.(true));
    expect(screen.getByRole("toolbar", { name: "Writing tools" })).not.toHaveClass("opacity-0");
  });

  it("stands on the other side for a left hand, with the zoom across from it", () => {
    open();
    press("More");
    press("Left-handed");
    expect(screen.getByRole("toolbar", { name: "Writing tools" }).className).toContain("right-[");
    expect(screen.getByRole("toolbar", { name: "Zoom" }).className).toContain("left-[");
    expect(surface.props?.railSide).toBe("right");
  });

  it("puts what a narrow window has no room for into More", () => {
    atWidth(400);
    const session = fakeSession();
    session.tell({ peers: [ADA] });
    open([], {}, session);
    expect(screen.queryByText("Field notes")).toBeNull();
    expect(screen.queryByRole("button", { name: "Redo" })).toBeNull();
    press("More");
    expect(screen.getByRole("button", { name: "Redo" })).toBeVisible();
    expect(screen.getByRole("button", { name: "Dark paper" })).toBeVisible();
    press("People");
    expect(
      within(screen.getByRole("dialog", { name: "People" })).getByText("Ada North"),
    ).toBeVisible();
  });

  it("zooms by a quarter from the fitted width and stops at the ends", () => {
    open();
    act(() => surface.props?.onView?.({ scale: 0.5, x: 0, y: 0, fit: 0.5 }));
    expect(screen.getByRole("button", { name: "Fit width, 100%" })).toBeVisible();
    press("Zoom in");
    key("-");
    expect(callsOf("zoomTo")).toEqual([[0.625], [0.4]]);
    act(() => surface.props?.onView?.({ scale: 2, x: 0, y: 0, fit: 0.5 }));
    expect(screen.getByRole("button", { name: "Zoom in" })).toBeDisabled();
  });

  it("renames in place and keeps a name that is taken in the field", async () => {
    const session = fakeSession();
    const onRename = vi.fn(async (name: string) => {
      if (name === "Taken") throw new ShelfFailure("name_taken", "taken");
      session.model.apply({ kind: "meta", meta: { title: name } });
      return null;
    });
    open([], { onRename }, session);
    press(/^Rename page/);
    const field = screen.getByRole("textbox", { name: "Name" });
    expect(field).toHaveFocus();
    fireEvent.change(field, { target: { value: " " } });
    press("Done");
    expect(await screen.findByText("Enter a name.")).toBeVisible();
    fireEvent.change(field, { target: { value: "Taken" } });
    press("Done");
    expect(await screen.findByText("This name is already in use.")).toBeVisible();
    expect(field).toHaveValue("Taken");
    fireEvent.change(field, { target: { value: "South shore" } });
    press("Done");
    await waitFor(() => expect(screen.queryByRole("dialog")).toBeNull());
    expect(session.model.doc.meta.title).toBe("South shore");
  });

  describe("a name somebody else changes while the field is open", () => {
    const rename = (session: ReturnType<typeof fakeSession>, title: string) =>
      act(() => session.elsewhere((other) => other.apply({ kind: "meta", meta: { title } })));

    it("is not written back by Done when nothing was typed", async () => {
      const onRename = vi.fn(async () => null);
      const { session } = open([], { onRename });
      press(/^Rename page/);
      rename(session, "Theirs");
      expect(screen.getByRole("textbox", { name: "Name" })).toHaveValue("Theirs");
      press("Done");
      await waitFor(() => expect(screen.queryByRole("dialog")).toBeNull());
      expect(onRename).not.toHaveBeenCalled();
      expect(session.model.doc.meta.title).toBe("Theirs");
    });

    it("is replaced only when that is asked for again, and by no way out of the menu", async () => {
      const { session } = open();
      press(/^Rename page/);
      const field = screen.getByRole("textbox", { name: "Name" });
      fireEvent.change(field, { target: { value: "Mine" } });
      rename(session, "Theirs");
      press("Done");
      expect(await screen.findByText("Somebody else named it: Theirs")).toBeVisible();
      expect(field).toHaveValue("Mine");
      expect(session.model.doc.meta.title).toBe("Theirs");
      fireEvent.keyDown(field, { key: "Escape" });
      expect(session.model.doc.meta.title).toBe("Theirs");
      press(/^Rename page/);
      fireEvent.change(screen.getByRole("textbox", { name: "Name" }), {
        target: { value: "Mine" },
      });
      rename(session, "Newer");
      press("Done");
      await screen.findByText("Somebody else named it: Newer");
      press("Replace it");
      await waitFor(() => expect(session.model.doc.meta.title).toBe("Mine"));
    });
  });

  it("counts a new name as no step of undo: a word that was typed goes in one", async () => {
    const { session } = open();
    key("t");
    act(() => surface.props?.onPlaceText?.({ x: 100, y: 100 }));
    for (const letter of "ridge") type(screen.getByRole("textbox"), letter);
    key("Escape");
    press(/^Rename page/);
    fireEvent.change(screen.getByRole("textbox", { name: "Name" }), { target: { value: "Mine" } });
    press("Done");
    await waitFor(() => expect(session.model.doc.meta.title).toBe("Mine"));
    press("Undo");
    expect(session.model.doc.elements.size).toBe(0);
    expect(session.model.doc.meta.title).toBe("Mine");
  });

  it("unwinds one thing at a time with Escape, and the page last", async () => {
    const { onClose } = open([textOn(3, "words")]);
    press("More");
    press("Show as board");
    act(() => surface.props?.onSelection?.(["t000000001"]));
    surface.gesture = true;
    key("Escape");
    expect(callsOf("select")).toEqual([]);
    key("Escape");
    expect(callsOf("select")).toEqual([[[]]]);
    expect(screen.queryByRole("button", { name: "Leave board" })).not.toBeNull();
    key("Escape");
    expect(screen.queryByRole("button", { name: "Leave board" })).toBeNull();
    expect(onClose).not.toHaveBeenCalled();
    key("Escape");
    await waitFor(() => expect(onClose).toHaveBeenCalledTimes(1));
  });

  it("offers nothing that writes on a page that may only be read", () => {
    const session = fakeSession([textOn(3, "words")]);
    session.tell({ writable: false, save: "read_only" });
    open([], {}, session);
    expect(screen.getByText("Read only")).toBeVisible();
    expect(screen.getByRole("button", { name: "Pen" })).toBeDisabled();
    expect(screen.getByRole("button", { name: /^Paper/ })).toBeDisabled();
    expect(screen.queryByRole("alert")).toBeNull();
    key("t");
    act(() => surface.props?.onPlaceText?.({ x: 100, y: 100 }));
    expect(screen.queryByRole("textbox")).toBeNull();
  });
});

describe("paper", () => {
  it("shows the eleven papers by name and changes them without touching what is written", () => {
    const { session } = open([strokeOn(2, 100)]);
    const before = session.model.doc.elements.get("s000000001");
    press("Paper, Dots");
    const menu = screen.getByRole("dialog", { name: "Paper" });
    const names = within(menu)
      .getAllByRole("button")
      .map((one) => one.getAttribute("aria-label"));
    expect(names).toEqual([
      "Close",
      ..."Blank,Ruled,Narrow ruled,Grid,Dots,Board,Cornell,Meeting,Day,To-do list,Music staff".split(
        ",",
      ),
    ]);
    expect(within(menu).getByRole("button", { name: "Dots" })).toHaveAttribute(
      "aria-pressed",
      "true",
    );
    fireEvent.click(within(menu).getByRole("button", { name: "Cornell" }));
    expect(session.model.doc.meta).toMatchObject({ template: "cornell", width: 1200 });
    expect(session.model.doc.elements.get("s000000001")).toEqual(before);
    press("Undo");
    expect(session.model.doc.meta.template).toBe("dots");
  });

  it("keeps a board wide while something stands in its right half", () => {
    const { session } = open([strokeOn(2, 1500)]);
    press("Paper, Dots");
    press("Board");
    expect(session.model.doc.meta).toMatchObject({ template: "board", width: 2400 });
    expect(callsOf("fitWidth")).toHaveLength(1);
    press("Paper, Board");
    press("Ruled");
    expect(session.model.doc.meta).toMatchObject({ template: "ruled", width: 2400 });
    expect(screen.getByText("Kept the board wide to show all your work.")).toBeVisible();
    act(() => void session.model.apply({ kind: "remove", ids: ["s000000001"] }));
    press("Paper, Ruled");
    press("Blank");
    expect(session.model.doc.meta).toMatchObject({ template: "blank", width: 1200 });
  });

  it("switches day and night", () => {
    open();
    const page = document.querySelector<HTMLElement>("[data-keeperbook-page]");
    const day = page?.style.getPropertyValue("--kb-ink-blue");
    press("Dark paper");
    expect(screen.getByRole("button", { name: "Light paper" })).toBeVisible();
    expect(document.documentElement).toHaveClass("dark");
    expect(page?.style.getPropertyValue("--kb-ink-blue")).not.toBe(day);
  });
});
