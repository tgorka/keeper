/** The page in the frame of an opened file: what it says, where its bars stand, and that it stays one page (story 3.4). */
import { act, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { ThemeProvider } from "next-themes";
import { StrictMode } from "react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { FileRoom } from "@/lib/viewers/file-frame";
import { KeeperbookPage, type KeeperbookPageProps } from "./index";
import { type FakeSession, fakeSession, strokeOn, textOn } from "./test/fake-session";
import { callsOf, surface } from "./test/fake-surface";
import { ADA, freshDevice, key, press } from "./test/open-page";
import { StandIn, StandInFrame } from "./test/stand-in-frame";

vi.mock("../canvas/page-surface", async () => await import("./test/fake-surface"));
vi.mock("@/lib/crash-report", () => ({ reportFrontendError: vi.fn() }));

let high = 392;
beforeEach(() => {
  freshDevice();
  high = 392;
  vi.spyOn(HTMLElement.prototype, "clientWidth", "get").mockReturnValue(532);
  vi.spyOn(HTMLElement.prototype, "clientHeight", "get").mockImplementation(() => high);
});
afterEach(() => {
  vi.useRealTimers();
  vi.restoreAllMocks();
});

function guest(
  frame = new StandIn(),
  session: FakeSession = fakeSession([strokeOn(2, 100)]),
  props: Partial<KeeperbookPageProps> = {},
) {
  const onNewPage = vi.fn();
  const view = render(
    <StrictMode>
      <ThemeProvider attribute="class" defaultTheme="light" enableSystem={false}>
        <StandInFrame frame={frame}>
          <KeeperbookPage
            session={session}
            notebookName="Field notes"
            onNewPage={onNewPage}
            fileFrame={frame}
            {...props}
          />
        </StandInFrame>
      </ThemeProvider>
    </StrictMode>,
  );
  act(() => surface.props?.onView?.({ scale: 0.443, x: 0, y: 0, fit: 0.443 }));
  return { frame, session, onNewPage, ...view };
}
const rail = () => screen.getByRole("toolbar", { name: "Writing tools" });
const go = (frame: StandIn, room: FileRoom) => act(() => frame.requestRoom(room));
const labels = (frame: StandIn, at: "bar" | "more") =>
  frame.said?.controls
    ?.filter((one) => (one.at === "more") === (at === "more"))
    .map((o) => o.label);

describe("what the page says", () => {
  it("has no header of its own, and gives heading, lamp, people and controls to the frame", () => {
    const session = fakeSession([strokeOn(2, 100)]);
    session.tell({ peers: [ADA] });
    const { frame } = guest(new StandIn(), session);
    expect(screen.queryByRole("toolbar", { name: "Page" })).toBeNull();
    expect(screen.queryByRole("toolbar", { name: "Zoom" })).toBeNull();
    expect(frame.said).toMatchObject({
      title: { text: "North ridge" },
      state: { words: "Saved", lamp: "live" },
      people: [{ id: "ada", name: "Ada", ink: { light: expect.any(String) } }],
      tools: { edge: "left" },
      busy: false,
    });
    expect(labels(frame, "bar")).toEqual([
      "Undo",
      "Redo",
      "Zoom out",
      "Fit width, 100%",
      "Zoom in",
      "Paper, Dots",
    ]);
    expect(labels(frame, "more")).toEqual([
      "Show as board",
      "Draw with finger",
      "Left-handed",
      "Hide tools while writing",
      "Disable automatic scrolling",
      "Dark paper",
      "Page contents",
      "New page",
    ]);
  });

  it("speaks only when something changed, and takes it back when it goes", () => {
    const { frame, session, unmount } = guest();
    const { times } = frame;
    act(() => surface.props?.onView?.({ scale: 0.443, x: 0, y: 40, fit: 0.443 }));
    act(() => session.tell({ bytes: 2000 }));
    expect(frame.times).toBe(times);
    act(() => surface.props?.onView?.({ scale: 0.886, x: 0, y: 40, fit: 0.443 }));
    expect(frame.control("zoom-fit")?.text).toBe("200%");
    act(() => session.tell({ save: "failed", notice: "failed" }));
    expect(frame.said?.state).toMatchObject({ lamp: "fault" });
    // The fault itself stays on the page, with what can be done about it.
    expect(screen.getByRole("alert")).toHaveTextContent("Couldn’t save this page.");
    expect(screen.getByRole("button", { name: "Try again" })).toBeVisible();
    unmount();
    expect(frame.said).toBeNull();
  });

  it("does what the frame's buttons ask, always with the newest page", () => {
    const { frame, session } = guest();
    act(() =>
      surface.props?.model.apply({ kind: "add", elements: [strokeOn(3, 50, "mine000001")] }),
    );
    const undo = frame.control("undo");
    expect(undo?.disabled).toBe(false);
    act(() => undo?.run(document.body));
    expect(session.model.doc.elements.has("mine000001")).toBe(false);
    expect(frame.control("redo")?.disabled).toBe(false);
    press("Zoom in");
    expect(callsOf("zoomTo")[0][0]).toBeCloseTo(0.443 * 1.25);
    press("Fit width, 100%");
    expect(callsOf("fitWidth")).toHaveLength(1);
  });

  it("hangs its menus from the frame's buttons: name, people, paper, contents", async () => {
    const session = fakeSession([strokeOn(2, 100)]);
    session.tell({ peers: [ADA] });
    const onRename = vi.fn(async () => null);
    guest(new StandIn(), session, { onRename });
    press("North ridge");
    const field = screen.getByRole("textbox", { name: "Name" });
    fireEvent.change(field, { target: { value: "South ridge" } });
    fireEvent.submit(field);
    await waitFor(() => expect(onRename).toHaveBeenCalledWith("South ridge", "North ridge"));
    await waitFor(() => expect(screen.queryByRole("dialog")).toBeNull());
    press("People");
    expect(
      within(screen.getByRole("dialog", { name: "People" })).getByText("Ada North"),
    ).toBeVisible();
    key("Escape");
    press("Paper, Dots");
    fireEvent.click(within(screen.getByRole("dialog")).getByRole("button", { name: "Ruled" }));
    expect(session.model.doc.meta.template).toBe("ruled");
    press("More");
    press("Page contents");
    expect(screen.getByRole("dialog", { name: "Page contents" })).toBeVisible();
  });

  it("gives nothing to change to one who may only read", () => {
    const session = fakeSession([strokeOn(2, 100)]);
    session.tell({ writable: false, save: "read_only" });
    const { frame } = guest(new StandIn(), session);
    expect(frame.said?.title).toEqual({ text: "North ridge", rename: undefined });
    expect(frame.control("paper")?.disabled).toBe(true);
    expect(frame.control("finger")).toBeUndefined();
  });

  it("says that the pen is down, for as long as it is", () => {
    const { frame } = guest();
    act(() => surface.props?.onWriting?.(true));
    expect(frame.said?.busy).toBe(true);
    expect(rail()).toHaveClass("opacity-0");
    act(() => surface.props?.onWriting?.(false));
    expect(frame.said?.busy).toBe(false);
  });
});

describe("the writing bar", () => {
  it("stands on the rock, dark, at the side of the hand", () => {
    const { frame, container } = guest();
    const rim = container.querySelector<HTMLElement>("[data-rim]");
    expect(rim).toContainElement(rail());
    expect(rail()).toHaveClass("dark");
    press("More");
    press("Left-handed");
    expect(frame.said?.tools).toMatchObject({ edge: "right" });
    expect(rim).toContainElement(rail());
  });

  it("keeps its keys and menus there: the bar belongs to the page", () => {
    guest();
    const eraser = screen.getByRole("button", { name: "Eraser" });
    fireEvent.click(eraser);
    eraser.focus();
    fireEvent.keyDown(eraser, { key: "l" });
    expect(surface.props?.tools.tool).toBe("lasso");
    fireEvent.click(eraser);
    fireEvent.click(eraser);
    expect(screen.getByRole("dialog", { name: "Eraser" })).toBeVisible();
  });

  it("lies at the sheet's foot where the rock has no room, and the paper ends above it", () => {
    guest(new StandIn("stone", false));
    expect(rail()).toHaveAttribute("aria-orientation", "horizontal");
    expect(screen.getByTestId("surface").parentElement).toHaveClass("bottom-[60px]");
    // Its buttons keep their size there and the bar scrolls; only a phone's give way.
    expect(rail()).not.toHaveClass("[&>button]:min-w-8");
  });

  it("stands at the sheet's side where that is high enough, and the paper begins beside it", () => {
    high = 600;
    guest(new StandIn("stone", false));
    expect(rail()).toHaveAttribute("aria-orientation", "vertical");
    expect(screen.getByTestId("surface").parentElement).toHaveClass("left-[76px]");
  });
});

describe("a page that is opened to be read", () => {
  it("has no pens, no paper to choose, no name to give and no New page", () => {
    const session = fakeSession([strokeOn(2, 100)]);
    session.tell({ writable: false, save: "read_only" });
    const { frame } = guest(new StandIn(), session, { reading: true });
    expect(screen.queryByRole("toolbar", { name: "Writing tools" })).toBeNull();
    expect(frame.said?.tools).toBeNull();
    expect(frame.said?.title?.rename).toBeUndefined();
    expect(labels(frame, "bar")).toEqual(["Zoom out", "Fit width, 100%", "Zoom in"]);
    expect(labels(frame, "more")).toEqual(["Show as board", "Dark paper", "Page contents"]);
    // The paper has the whole sheet: there is no bar to begin beside.
    expect(screen.getByTestId("surface").parentElement?.className).not.toMatch(
      /left-|right-|bottom-/,
    );
  });

  it("is shown as a board with the way off it", () => {
    const session = fakeSession([]);
    session.tell({ writable: false, save: "read_only" });
    const { frame } = guest(new StandIn("full"), session, { reading: true });
    act(() => frame.control("board")?.run(document.body));
    press("Leave board");
    expect(screen.queryByRole("toolbar", { name: "Writing tools" })).toBeNull();
  });

  it("offers New page nowhere once the right to write has gone, and keeps the rest", () => {
    const { frame, session } = guest();
    expect(labels(frame, "more")).toContain("New page");
    act(() => session.tell({ writable: false, save: "read_only", notice: "role_lost" }));
    expect(labels(frame, "more")).not.toContain("New page");
    expect(rail()).toBeInTheDocument();
  });
});

describe("the paper beside the bar in the whole window", () => {
  const wide = (width: number) =>
    vi.spyOn(HTMLElement.prototype, "clientWidth", "get").mockReturnValue(width);
  const surfaceBox = () => screen.getByTestId("surface").parentElement;

  it("begins beside it on a tablet held upright, whose page has a margin too narrow for it", () => {
    wide(752);
    guest(new StandIn("full", false));
    expect(rail()).toHaveAttribute("aria-orientation", "vertical");
    expect(surfaceBox()).toHaveClass("left-[76px]");
  });

  it.each([390, 960, 1280])("has the whole width in a window of %d", (width) => {
    wide(width);
    guest(new StandIn("full", false));
    expect(surfaceBox()?.className).not.toMatch(/left-|right-|bottom-/);
  });
});

describe("from the stone to the whole window", () => {
  it("is the same page: tool, undo, selection and the text being written stay", () => {
    const { frame, session } = guest(new StandIn(), fakeSession([textOn(4, "Words")]));
    const paper = screen.getByTestId("surface");
    press("Pen 2, Blue, 3.2");
    // The focus is nowhere: what is pressed is the page's while the pointer is in it.
    fireEvent.pointerMove(paper);
    act(() =>
      surface.props?.model.apply({ kind: "add", elements: [strokeOn(3, 50, "mine000001")] }),
    );
    key("t");
    act(() => surface.props?.onPlaceText?.({ x: 100, y: 100 }));
    const box = screen.getByRole("textbox");
    go(frame, "full");
    expect(screen.getByTestId("surface")).toBe(paper);
    expect(screen.getByRole("textbox")).toBe(box);
    expect(surface.props?.tools).toMatchObject({ tool: "text", pen: { ink: "blue" } });
    // As in a window of its own, but for the header: zoom is at the corner again, and the bar in keeper's own light.
    expect(screen.getByRole("toolbar", { name: "Zoom" })).toBeVisible();
    expect(frame.control("zoom-in")).toBeUndefined();
    expect(rail()).not.toHaveClass("dark");
    expect(screen.queryByRole("toolbar", { name: "Page" })).toBeNull();
    go(frame, "stone");
    expect(screen.getByRole("textbox")).toBe(box);
    key("Escape");
    act(() => frame.control("undo")?.run(document.body));
    expect(session.model.doc.elements.has("mine000001")).toBe(false);
  });

  it("nothing moves under the pen: the room comes with the lift, and the bar folds and returns", () => {
    const { frame } = guest();
    act(() => surface.props?.onWriting?.(true));
    go(frame, "full");
    expect(frame.stand().room).toBe("stone");
    act(() => surface.props?.onWriting?.(false));
    expect(frame.stand().room).toBe("full");
  });

  it("is at its top again if it was there, and else keeps its middle", () => {
    const { frame } = guest();
    const bigger = (y: number) => act(() => surface.props?.onView?.({ scale: 1, x: 0, y, fit: 1 }));
    go(frame, "full");
    expect(callsOf("scrollBy")).toHaveLength(0);
    bigger(14);
    expect(callsOf("scrollBy")).toHaveLength(1);
    bigger(300);
    go(frame, "stone");
    act(() => surface.props?.onView?.({ scale: 0.443, x: 0, y: 280, fit: 0.443 }));
    expect(callsOf("scrollBy")).toHaveLength(1);
  });

  it("a menu of the writing bar hangs from the same tool there", () => {
    const { frame } = guest();
    press("Pen");
    expect(screen.getByRole("dialog", { name: "Pen settings" })).toBeVisible();
    go(frame, "full");
    expect(screen.getByRole("dialog", { name: "Pen settings" })).toBeVisible();
  });

  it("asks for the window to be shown as a board, where there is one to be had", () => {
    const { frame } = guest();
    press("More");
    press("Show as board");
    expect(frame.stand().room).toBe("full");
    expect(screen.getByRole("button", { name: "Leave board" })).toBeVisible();
  });
});

describe("leaving", () => {
  it("may go as soon as everything is kept", async () => {
    const { frame } = guest();
    await expect(frame.said?.canLeave?.()).resolves.toBe(true);
    expect(screen.queryByRole("alertdialog")).toBeNull();
  });

  it("asks the person where something is not kept, and their answer is the frame's", async () => {
    const { frame, session } = guest();
    act(() => session.tell({ save: "failed", notice: "device_failed" }));
    for (const [name, answer] of [
      ["Stay", false],
      ["Leave anyway", true],
    ] as const) {
      const asked = frame.said?.canLeave?.();
      // Pressed twice: one question, one answer.
      expect(frame.said?.canLeave?.()).toBe(asked);
      fireEvent.click(await screen.findByRole("button", { name }));
      await expect(asked).resolves.toBe(answer);
      await waitFor(() => expect(screen.queryByRole("alertdialog")).toBeNull());
    }
  });

  it("an answer is owed also when the page goes under the question", async () => {
    const { frame, session, unmount } = guest();
    act(() => session.tell({ save: "failed", notice: "device_failed" }));
    const asked = frame.said?.canLeave?.();
    await screen.findByRole("alertdialog");
    unmount();
    await expect(asked).resolves.toBe(false);
  });

  it("Escape takes back what is open first, and is the frame's when nothing is", () => {
    guest();
    press("Paper, Dots");
    const escapes = () => {
      const event = new KeyboardEvent("keydown", {
        key: "Escape",
        bubbles: true,
        cancelable: true,
      });
      act(() => void document.body.dispatchEvent(event));
      return event.defaultPrevented;
    };
    expect(escapes()).toBe(true);
    expect(screen.queryByRole("dialog")).toBeNull();
    expect(escapes()).toBe(false);
  });
});
