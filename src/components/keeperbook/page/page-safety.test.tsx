import { act, createEvent, fireEvent, screen, waitFor, within } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { type fakeSession, strokeOn } from "./test/fake-session";
import { callsOf, surface } from "./test/fake-surface";
import { ADA, atWidth, freshDevice, LEO, open, press } from "./test/open-page";

vi.mock("../canvas/page-surface", async () => await import("./test/fake-surface"));
vi.mock("@/lib/crash-report", () => ({ reportFrontendError: vi.fn() }));

beforeEach(freshDevice);
afterEach(() => {
  vi.useRealTimers();
  vi.restoreAllMocks();
});

describe("what is safe to leave", () => {
  it("says in the header where the words are, by the design's words and a shape", () => {
    const { session } = open();
    const lamp = () => document.querySelector('[data-slot="lamp"]')?.getAttribute("data-state");
    const told: [Parameters<typeof session.tell>[0], string, string][] = [
      [{ save: "saved" }, "Saved", "live"],
      [{ save: "saving" }, "Saving…", "working"],
      [{ save: "offline" }, "Offline · Saved on this device", "idle"],
      [{ save: "saving", notice: "syncing" }, "Syncing…", "working"],
      [{ save: "saved", notice: null, live: false }, "Only you are editing", "idle"],
    ];
    for (const [change, words, shape] of told) {
      act(() => session.tell(change));
      expect(screen.getAllByText(words)[0]).toBeVisible();
      expect(lamp()).toBe(shape);
    }
  });

  it("offers a new page once when the page is nearly full, and again after it was not", () => {
    const { session, onNewPage } = open();
    const words = "This page is nearly full for live writing.";
    act(() => session.tell({ notice: "nearly_full" }));
    expect(screen.getByText(words)).toBeVisible();
    press("Keep writing");
    act(() => session.tell({ bytes: 360_000 }));
    expect(screen.queryByText(words)).toBeNull();
    act(() => session.tell({ notice: null }));
    act(() => session.tell({ notice: "nearly_full" }));
    press("New page");
    expect(onNewPage).toHaveBeenCalledWith({ template: "dots", title: "North ridge · 2" });
  });

  it("names who writes on a full page", () => {
    const { session } = open();
    act(() => session.tell({ save: "full", notice: "busy", peers: [ADA] }));
    expect(
      screen.getByText("Ada North is writing here. Your changes are on this device."),
    ).toBeVisible();
    act(() => session.tell({ peers: [] }));
    expect(screen.getByText(/^Someone else is writing here\./)).toBeVisible();
  });

  it("claims no copy when this device could not keep one, and tries again", async () => {
    const { session } = open();
    act(() => session.tell({ save: "failed", notice: "device_failed" }));
    expect(screen.getByRole("alert")).toHaveTextContent(
      "Couldn’t save on this device. Keep this page open.",
    );
    expect(screen.queryByText(/on this device\.$/)).toBeNull();
    press("Try again");
    await waitFor(() => expect(session.retried).toBe(1));
  });

  it("offers a copy after the right to write was lost, only where a copy can be kept", async () => {
    const onSaveCopy = vi.fn(async () => undefined);
    const { session, unmount } = open([], { onSaveCopy });
    act(() => session.tell({ writable: false, save: "read_only", notice: "role_lost" }));
    expect(
      screen.getByText("You can no longer edit this page. Your changes are on this device."),
    ).toBeVisible();
    press("Save a copy");
    await waitFor(() => expect(onSaveCopy).toHaveBeenCalledTimes(1));
    unmount();
    open([], {}, session);
    expect(screen.queryByRole("button", { name: "Save a copy" })).toBeNull();
  });

  it("says so when a button could not do what it promised, and keeps the page open", async () => {
    const onNewPage = vi.fn(async () => {
      throw new Error("no drive");
    });
    const { session, onClose } = open([], { onNewPage });
    act(() => session.tell({ save: "full", notice: "full" }));
    press("Continue on a new page");
    expect(
      await screen.findByText("That did not work. Your page is still open here."),
    ).toBeVisible();
    expect(onClose).not.toHaveBeenCalled();
  });

  it("waits with a notice until the pen is up", () => {
    const { session } = open();
    act(() => surface.props?.onWriting?.(true));
    act(() => session.tell({ save: "failed", notice: "failed" }));
    expect(screen.queryByRole("alert")).toBeNull();
    act(() => surface.props?.onWriting?.(false));
    expect(screen.getByRole("alert")).toBeVisible();
  });

  it.each(["the page", "the board"])("keeps a fault in sight while one writes on %s", (where) => {
    const { session } = open();
    if (where === "the board") {
      press("More");
      press("Show as board");
    }
    act(() => session.tell({ save: "failed", notice: "device_failed" }));
    const alert = screen.getByRole("alert");
    act(() => surface.props?.onWriting?.(true));
    expect(screen.getByRole("alert")).toBe(alert);
    act(() => surface.props?.onWriting?.(false));
    expect(screen.getByRole("alert")).toBe(alert);
  });

  it("moves a notice to the other edge when the pen comes near, and not before", () => {
    atWidth(1280);
    vi.spyOn(HTMLElement.prototype, "clientHeight", "get").mockReturnValue(768);
    const { session } = open();
    act(() => session.tell({ save: "failed", notice: "failed" }));
    const edge = () => (screen.getByRole("alert").className.includes("top-[") ? "top" : "bottom");
    const down = (clientY: number) => {
      const event = createEvent.pointerDown(screen.getByTestId("surface"));
      Object.defineProperty(event, "clientY", { value: clientY });
      fireEvent(screen.getByTestId("surface"), event);
    };
    down(300);
    expect(edge()).toBe("bottom");
    down(700);
    expect(edge()).toBe("top");
    down(400);
    expect(edge()).toBe("top");
    down(90);
    expect(edge()).toBe("bottom");
  });

  it("puts a warning away while one writes and brings it back", () => {
    const { session } = open();
    act(() => session.tell({ notice: "nearly_full" }));
    act(() => surface.props?.onWriting?.(true));
    expect(screen.queryByText("This page is nearly full for live writing.")).toBeNull();
    act(() => surface.props?.onWriting?.(false));
    expect(screen.getByText("This page is nearly full for live writing.")).toBeVisible();
  });
});

describe("a page keeper cannot read in full", () => {
  const spoil = (session: ReturnType<typeof fakeSession>) =>
    act(() => {
      const first = session.model.doc.bands[0].id;
      const text = session.model.text.replace(
        `<section id="${first}">\n`,
        `<section id="${first}">\n<video id="v000000001"></video>\n`,
      );
      session.model.acceptRemote(text);
    });

  it("says so, keeps the line, and is quiet after it was read", () => {
    const { session } = open([strokeOn(3, 100)]);
    expect(screen.queryByText("Some parts of this page can’t be shown.")).toBeNull();
    spoil(session);
    expect(screen.getByText("Some parts of this page can’t be shown.")).toBeVisible();
    fireEvent.click(
      within(
        screen.getByText("Some parts of this page can’t be shown.").parentElement as HTMLElement,
      ).getByRole("button", { name: "Close" }),
    );
    expect(screen.queryByText("Some parts of this page can’t be shown.")).toBeNull();
    expect(session.model.text).toContain('<video id="v000000001">');
  });

  it("tells what is not saved first", () => {
    const { session } = open();
    spoil(session);
    act(() => session.tell({ save: "failed", notice: "device_failed" }));
    expect(screen.getByRole("alert")).toHaveTextContent("Couldn’t save on this device.");
    expect(screen.queryByText("Some parts of this page can’t be shown.")).toBeNull();
    act(() => session.tell({ save: "saved", notice: null }));
    expect(screen.getByText("Some parts of this page can’t be shown.")).toBeVisible();
  });
});

describe("people and the board", () => {
  it("names the others, tells who came and went, and goes to where they are", () => {
    const { session } = open([strokeOn(9, 100)]);
    act(() => session.tell({ peers: [LEO, { ...ADA, elementId: "s000000001" }] }));
    expect(screen.getByText("Ada North joined. Leo West joined.")).toBeInTheDocument();
    press("People, Ada, Leo");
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
    act(() => session.tell({ save: "failed", notice: "failed" }));
    expect(screen.getByRole("alert")).toBeVisible();
  });

  it("cuts a long name in the header and keeps it whole for whoever hears it", () => {
    const { session } = open();
    const name = "Wolfeschlegelsteinhausenbergerdorff".repeat(3);
    act(() => session.tell({ peers: [{ ...ADA, name }] }));
    const button = screen.getByRole("button", { name: /^People, / });
    expect(button.textContent?.trim().length).toBeLessThanOrEqual(16);
    expect(button).toHaveAccessibleDescription(name);
    expect(button.getAttribute("aria-label")).toContain(button.textContent?.trim());
  });

  it("shows everybody's last place while People is open, by name", () => {
    const { session } = open([strokeOn(9, 100)]);
    act(() => session.tell({ peers: [LEO, { ...ADA, elementId: "s000000001" }] }));
    const page = within(screen.getByTestId("surface"));
    expect(page.queryByText("Ada North")).toBeNull();
    press("People, Ada, Leo");
    expect(page.getByText("Ada North")).toBeVisible();
    expect(page.queryByText("Leo West")).toBeNull();
    press("Close");
    expect(page.queryByText("Ada North")).toBeNull();
  });
});
