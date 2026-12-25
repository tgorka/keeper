import {
  act,
  createEvent,
  fireEvent,
  render,
  screen,
  waitFor,
  within,
} from "@testing-library/react";
import axe from "axe-core";
import { ThemeProvider } from "next-themes";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { writeCookie } from "@/components/ui/cookie-writer";
import { ShelfFailure } from "@/lib/keeperbook/shelf";
import { PAGE_ROOMY_BYTES, type PageElement, type PagePeer } from "@/lib/keeperbook/types";
import { KeeperbookPage, type KeeperbookPageProps } from "./index";
import * as pictures from "./pictures";
import { type FakeSession, fakeSession, imageOn, strokeOn, textOn } from "./test/fake-session";
import { callsOf, resetSurface, surface } from "./test/fake-surface";

vi.mock("./pictures", { spy: true });
vi.mock("../canvas", async () => await import("./test/fake-surface"));
vi.mock("@/lib/crash-report", () => ({ reportFrontendError: vi.fn() }));

const ADA: PagePeer = { actorId: "ada", clientId: "c1", name: "Ada North", elementId: null };
const LEO: PagePeer = { actorId: "leo", clientId: "c2", name: "Leo West", elementId: null };

function open(
  elements: readonly PageElement[] = [],
  props: Partial<KeeperbookPageProps> = {},
  session: FakeSession = fakeSession(elements),
) {
  const onClose = vi.fn();
  const onNewPage = vi.fn();
  const view = render(
    <ThemeProvider attribute="class" defaultTheme="light" enableSystem={false}>
      <KeeperbookPage
        session={session}
        notebookName="Field notes"
        onClose={onClose}
        onNewPage={onNewPage}
        {...props}
      />
    </ThemeProvider>,
  );
  act(() => surface.props?.onView?.({ scale: 1, x: 0, y: 0, fit: 1 }));
  return { session, onClose, onNewPage, ...view };
}
const lastCall = (name: string) => callsOf(name).slice(-1)[0];
const press = (name: string | RegExp) => fireEvent.click(screen.getByRole("button", { name }));
const key = (name: string, more: object = {}) =>
  fireEvent.keyDown(document.body, { key: name, ...more });
const texts = (session: FakeSession) =>
  [...session.model.doc.elements.values()].flatMap((one) =>
    one.type === "text" ? [one.html] : [],
  );

function atWidth(width: number) {
  vi.spyOn(HTMLElement.prototype, "clientWidth", "get").mockReturnValue(width);
}
/** What a keyboard does in an editable element, which jsdom has none of. */
function type(box: HTMLElement, text: string) {
  const selection = document.getSelection();
  if (!selection || selection.rangeCount === 0) throw new Error("no caret");
  const range = selection.getRangeAt(0);
  const { startContainer: node, startOffset: offset } = range;
  if (node.nodeType === Node.TEXT_NODE) {
    const value = node.nodeValue ?? "";
    node.nodeValue = value.slice(0, offset) + text + value.slice(offset);
    selection.collapse(node, offset + text.length);
  } else {
    const letters = document.createTextNode(text);
    range.insertNode(letters);
    selection.collapse(letters, text.length);
  }
  fireEvent.input(box);
}

beforeEach(() => {
  resetSurface();
  for (const pair of document.cookie.split(";")) {
    writeCookie(`${pair.split("=")[0].trim()}=; path=/; max-age=0`);
  }
});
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
    const menu = screen.getByRole("dialog", { name: "Pen" });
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
    const onRename = vi.fn(async (name: string) => {
      if (name === "Taken") throw new ShelfFailure("name_taken", "taken");
    });
    const { session } = open([], { onRename });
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

  it("unwinds one thing at a time with Escape, and the page last", () => {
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
    expect(onClose).toHaveBeenCalledTimes(1);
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

describe("words", () => {
  const place = (x = 400, y = 300) => {
    key("t");
    act(() => surface.props?.onPlaceText?.({ x, y }));
    return screen.getByRole("textbox", { name: "Text box" });
  };

  it("puts a caret where one taps, and the first letter makes the box", () => {
    const { session } = open();
    const box = place();
    expect(box).toHaveFocus();
    expect(session.model.doc.elements.size).toBe(0);
    type(box, "H");
    type(box, "i");
    const [element] = session.model.doc.elements.values();
    expect(element).toMatchObject({
      type: "text",
      x: 400,
      w: 480,
      ink: "ink",
      size: "body",
      html: "Hi",
    });
    // Tapped at 300: the line of 40 units is centred there.
    expect(
      session.model.doc.bands.findIndex((band) => band.id === element.band) * 40 + element.y,
    ).toBe(280);
    expect(session.touched).toContain(element.id);
  });

  it("moves a box left just enough at the right edge", () => {
    const { session } = open();
    type(place(1100), "x");
    const [element] = session.model.doc.elements.values();
    expect(element).toMatchObject({ x: 960, w: 240 });
  });

  it("leaves nothing behind when nothing was typed", () => {
    const { session } = open();
    const text = session.model.text;
    fireEvent.keyDown(place(), { key: "Escape" });
    expect(screen.queryByRole("textbox")).toBeNull();
    expect(session.model.text).toBe(text);
  });

  it("takes back a run of typing in one step, and never another person's letters", () => {
    const { session } = open();
    const box = place();
    for (const letter of "ridge") type(box, letter);
    const [{ id }] = session.model.doc.elements.values();
    fireEvent.keyDown(box, { key: "Enter", ctrlKey: true });
    expect(texts(session)).toEqual(["ridge"]);
    act(() => session.elsewhere((other) => other.apply({ kind: "text", id, html: "ridge!" })));
    key("z", { ctrlKey: true });
    expect(texts(session).join("")).toContain("!");
    expect(texts(session).join("")).not.toContain("ridge");
  });

  it("keeps the caret when somebody types before it, and both people's letters", () => {
    const { session } = open([textOn(5, "the lake")]);
    key("t");
    fireEvent.click(screen.getByText("the lake"));
    const box = screen.getByRole("textbox", { name: "Text box" });
    type(box, "s");
    act(() =>
      session.elsewhere((other) =>
        other.apply({ kind: "text", id: "t000000001", html: "Follow the lakes" }),
      ),
    );
    expect(box).toHaveTextContent("Follow the lakes");
    type(box, "!");
    expect(texts(session)).toEqual(["Follow the lakes!"]);
  });

  it("leaves a word alone while the keyboard composes it, and loses nobody's letters", () => {
    const { session } = open([textOn(5, "ab")]);
    key("t");
    fireEvent.click(screen.getByText("ab"));
    const box = screen.getByRole("textbox", { name: "Text box" });
    fireEvent.compositionStart(box);
    type(box, "k");
    const node = box.firstChild;
    act(() =>
      session.elsewhere((other) => other.apply({ kind: "text", id: "t000000001", html: "1abk" })),
    );
    expect(box.firstChild).toBe(node);
    expect(box).toHaveTextContent(/^abk$/);
    type(box, "o");
    expect(texts(session)).toEqual(["1abko"]);
    expect(box.firstChild).toBe(node);
    fireEvent.compositionEnd(box);
    expect(box).toHaveTextContent(/^1abko$/);
    type(box, "!");
    expect(texts(session)).toEqual(["1abko!"]);
  });

  it("stays where it is when room is made above it", () => {
    const { session } = open([textOn(5, "ab")]);
    key("t");
    fireEvent.click(screen.getByText("ab"));
    const box = screen.getByRole("textbox", { name: "Text box" });
    expect(box).toHaveStyle({ top: "200px" });
    act(() =>
      session.elsewhere((other) =>
        other.apply({ kind: "room", before: other.doc.bands[1].id, count: 2 }),
      ),
    );
    expect(box).toHaveStyle({ top: "280px" });
    expect(box).toHaveFocus();
    type(box, "c");
    expect(texts(session)).toEqual(["abc"]);
  });

  it("makes the whole box bold, italic and larger, before or after the first letter", () => {
    const { session } = open();
    const box = place();
    press("Bold");
    type(box, "a");
    expect(texts(session)).toEqual(["<b>a</b>"]);
    press("Italic");
    expect(texts(session)).toEqual(["<b><i>a</i></b>"]);
    press("Bold");
    press("Text size, 26");
    press("Text size, 36");
    expect([...session.model.doc.elements.values()][0]).toMatchObject({
      html: "<i>a</i>",
      size: "small",
    });
    expect(box).toHaveFocus();
  });

  it("pastes plain text and keeps the event from everybody else", () => {
    const { session } = open();
    const box = place();
    const outside = vi.fn();
    window.addEventListener("paste", outside);
    fireEvent.paste(box, {
      clipboardData: {
        files: [],
        getData: (kind: string) => (kind === "text/plain" ? "a\n<b>c" : "<b>x</b>"),
      },
    });
    window.removeEventListener("paste", outside);
    expect(texts(session)).toEqual(["a<br>&lt;b&gt;c"]);
    expect(outside).not.toHaveBeenCalled();
  });

  it("keeps the links of a box while its words are edited", () => {
    const { session } = open([textOn(5, 'see <a href="https://example.org/">map</a> now')]);
    key("t");
    fireEvent.click(screen.getByText(/see/));
    type(screen.getByRole("textbox", { name: "Text box" }), "!");
    expect(texts(session)).toEqual(['see <a href="https://example.org/">map</a> now!']);
  });

  it("takes an emptied box off the page", () => {
    const { session } = open([textOn(5, "ab")]);
    key("t");
    fireEvent.click(screen.getByText("ab"));
    const box = screen.getByRole("textbox", { name: "Text box" });
    box.replaceChildren();
    fireEvent.input(box);
    fireEvent.keyDown(box, { key: "Escape" });
    expect(session.model.doc.elements.size).toBe(0);
  });

  it("grows the page under a box near its end, in the same step", () => {
    const { session } = open();
    const box = place(100, 1500);
    type(box, "x");
    expect(session.model.doc.bands).toHaveLength(60);
    fireEvent.keyDown(box, { key: "Escape" });
    key("z", { ctrlKey: true });
    expect(session.model.doc.elements.size).toBe(0);
    expect(session.model.doc.bands).toHaveLength(40);
  });
});

describe("pictures", () => {
  const PNG = new File(["x"], "lake.png", { type: "image/png" });
  const opened = (width: number, height: number) =>
    vi.mocked(pictures.openPicture).mockResolvedValue({ url: "blob:lake", width, height });

  it("takes a pasted picture, keeps it from the river, and selects it", async () => {
    URL.revokeObjectURL = vi.fn();
    opened(1200, 600);
    const { session } = open();
    const river = vi.fn();
    window.addEventListener("paste", river);
    fireEvent.paste(document.body, { clipboardData: { files: [PNG], getData: () => "" } });
    window.removeEventListener("paste", river);
    expect(river).not.toHaveBeenCalled();
    await waitFor(() => expect(session.model.doc.elements.size).toBe(1));
    const [element] = session.model.doc.elements.values();
    expect(element).toMatchObject({ type: "image", w: 600, h: 300, src: "assets/picture1.png" });
    expect(session.added).toEqual(["lake.png"]);
    expect(lastCall("select")).toEqual([[element.id]]);
    expect(await screen.findByRole("img", { name: "Picture" })).toHaveAttribute("src", "blob:lake");
  });

  it("centres a dropped picture where it was dropped and never enlarges it", async () => {
    opened(100, 50);
    const { session } = open();
    const target = screen.getByTestId("surface");
    const drop = createEvent.drop(target, { dataTransfer: { files: [PNG], types: ["Files"] } });
    // jsdom drops the place of a drop.
    Object.defineProperties(drop, { clientX: { value: 500 }, clientY: { value: 400 } });
    fireEvent(target, drop);
    await waitFor(() => expect(session.model.doc.elements.size).toBe(1));
    expect([...session.model.doc.elements.values()][0]).toMatchObject({ x: 450, w: 100, h: 50 });
  });

  it("says when a file is no picture, and adds nothing", async () => {
    const { session } = open();
    const text = new File(["x"], "a.txt", { type: "text/plain" });
    fireEvent.paste(document.body, { clipboardData: { files: [text], getData: () => "" } });
    expect(await screen.findByText("Couldn’t open this picture.")).toBeVisible();
    expect(session.added).toEqual([]);
  });

  it("keeps the place of a picture this device does not have, and asks again", async () => {
    const session = fakeSession([imageOn(3, "assets/map.png", "Map of the pass")]);
    open([], {}, session);
    expect(await screen.findByText("Picture unavailable on this device.")).toBeVisible();
    expect(screen.getByText("Map of the pass")).toBeVisible();
    session.images.set("assets/map.png", "blob:map");
    press("Try again");
    const image = await screen.findByRole("img", { name: "Map of the pass" });
    await waitFor(() =>
      expect(screen.queryByText("Picture unavailable on this device.")).toBeNull(),
    );
    fireEvent.error(image);
    expect(await screen.findByText("Couldn’t open this picture.")).toBeVisible();
  });
});

describe("what is safe to leave", () => {
  it("does not tell a save that is quick, and tells one that is not", () => {
    vi.useFakeTimers();
    const { session } = open();
    act(() => session.tell({ save: "saving" }));
    act(() => vi.advanceTimersByTime(300));
    expect(screen.getByText("Saved")).toBeVisible();
    act(() => vi.advanceTimersByTime(150));
    expect(screen.getByText("Saving…")).toBeVisible();
    act(() => session.tell({ save: "offline" }));
    expect(screen.getAllByText("Offline · Saved on this device")[0]).toBeVisible();
    act(() => session.tell({ save: "saving" }));
    act(() => vi.advanceTimersByTime(450));
    expect(screen.getByText("Syncing…")).toBeVisible();
    act(() => session.tell({ save: "saved", live: false }));
    expect(screen.getByText("Only you are editing")).toBeVisible();
  });

  it("offers a new page once when the page is nearly full, and again after it was not", () => {
    const { session, onNewPage } = open();
    const words = "This page is nearly full for live writing.";
    act(() => session.tell({ bytes: PAGE_ROOMY_BYTES }));
    expect(screen.getByText(words)).toBeVisible();
    press("Keep writing");
    act(() => session.tell({ bytes: PAGE_ROOMY_BYTES + 9 }));
    expect(screen.queryByText(words)).toBeNull();
    act(() => session.tell({ bytes: 10 }));
    act(() => session.tell({ bytes: PAGE_ROOMY_BYTES }));
    press("New page");
    expect(onNewPage).toHaveBeenCalledWith({ template: "dots", title: "North ridge · 2" });
  });

  it("names who writes on a full page", () => {
    const { session } = open();
    act(() => session.tell({ save: "full", writable: false, peers: [ADA] }));
    expect(
      screen.getByText("Ada North is writing here. Your changes are on this device."),
    ).toBeVisible();
    act(() => session.tell({ peers: [] }));
    expect(screen.getByText(/^Someone else is writing here\./)).toBeVisible();
  });

  it("claims no copy when this device could not keep one, and tries again", async () => {
    const { session } = open();
    act(() => session.tell({ save: "failed" }));
    expect(screen.getByRole("alert")).toHaveTextContent(
      "Couldn’t save on this device. Keep this page open.",
    );
    press("Try again");
    await waitFor(() => expect(session.flushed).toBe(1));
  });

  it("offers a copy after the right to write was lost, only where a copy can be kept", async () => {
    const onSaveCopy = vi.fn(async () => undefined);
    const { session } = open([], { onSaveCopy });
    act(() => session.tell({ writable: false, save: "read_only" }));
    expect(
      screen.getByText("You can no longer edit this page. Your changes are on this device."),
    ).toBeVisible();
    press("Save a copy");
    await waitFor(() => expect(onSaveCopy).toHaveBeenCalledTimes(1));
  });

  it("waits with a notice until the pen is up", () => {
    const { session } = open();
    act(() => surface.props?.onWriting?.(true));
    act(() => session.tell({ save: "failed" }));
    expect(screen.queryByRole("alert")).toBeNull();
    act(() => surface.props?.onWriting?.(false));
    expect(screen.getByRole("alert")).toBeVisible();
  });
});

describe("people and the board", () => {
  it("names the others, tells who came and went, and goes to where they are", () => {
    const { session } = open([strokeOn(9, 100)]);
    act(() => session.tell({ peers: [LEO, { ...ADA, elementId: "s000000001" }] }));
    expect(screen.getByText("Ada North joined. Leo West joined.")).toBeInTheDocument();
    press("People, Ada North, Leo West");
    const menu = screen.getByRole("dialog", { name: "People" });
    expect(
      within(menu)
        .getAllByRole("listitem")
        .map((one) => one.textContent),
    ).toEqual(["You", "Ada North", "Leo WestNo recent position"]);
    fireEvent.click(within(menu).getByRole("button", { name: "Ada North" }));
    expect(callsOf("scrollToElement")).toEqual([["s000000001"]]);
    act(() => session.tell({ peers: [ADA] }));
    expect(screen.getByText("Leo West left.")).toBeInTheDocument();
  });

  it("shows the page alone as a board, folds its tools after a gesture and gives them back", () => {
    const { session } = open();
    act(() => session.tell({ peers: [ADA] }));
    press("More");
    press("Show as board");
    expect(screen.queryByRole("button", { name: "Shelf" })).toBeNull();
    expect(screen.queryByRole("toolbar", { name: "Zoom" })).toBeNull();
    expect(within(screen.getByRole("list", { name: "People" })).getByText("Ada")).toBeVisible();
    press("Pointer");
    expect(surface.props?.tools.tool).toBe("pointer");
    act(() => surface.props?.onGesture?.("pointer"));
    act(() => surface.props?.onGesture?.(null));
    expect(screen.queryByRole("button", { name: "Pen" })).toBeNull();
    press("Show tools");
    press("Leave board");
    expect(surface.props?.tools.tool).toBe("pen");
    expect(screen.getByRole("button", { name: "Shelf" })).toBeVisible();
  });

  it("still tells a fault on the board", () => {
    const { session } = open();
    press("More");
    press("Show as board");
    act(() => session.tell({ save: "failed" }));
    expect(screen.getByRole("alert")).toBeVisible();
  });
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
    act(() => session.tell({ peers: [ADA, LEO], bytes: PAGE_ROOMY_BYTES }));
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
