import { act, createEvent, fireEvent, screen, waitFor, within } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { fakeSession, textOn } from "./test/fake-session";
import { surface } from "./test/fake-surface";
import { freshDevice, key, open, press, texts, type } from "./test/open-page";

const outside = vi.hoisted(() => ({
  followExternalUrl: vi.fn(async (_url: string): Promise<string | null> => null),
  openKeeperLink: vi.fn(async (_link: string) => true),
}));
vi.mock("@/lib/notes/follow-link", () => ({ followExternalUrl: outside.followExternalUrl }));
vi.mock("@/lib/links/open-link", () => ({ openKeeperLink: outside.openKeeperLink }));
vi.mock("../canvas/page-surface", async () => await import("./test/fake-surface"));
vi.mock("@/lib/crash-report", () => ({ reportFrontendError: vi.fn() }));

beforeEach(() => {
  freshDevice();
  vi.clearAllMocks();
});
afterEach(() => vi.restoreAllMocks());

const WEB = "https://example.org/map?a=1&amp;b=2";
const LINKED = `see <a href="${WEB}">the map</a> and <a href="keeper://view/notes">notes</a>`;

/** Anything a browser would follow, by a press, by the keyboard or by being dragged away. */
const followed = () =>
  document.querySelectorAll("a[href], area[href], form, iframe, [draggable=true]");

describe("a link in a page", () => {
  it.each(["pen", "text", "lasso"])("leads nowhere by itself with the %s in hand", (tool) => {
    const { session } = open([textOn(5, LINKED)]);
    key({ pen: "p", text: "t", lasso: "l" }[tool] ?? "p");
    expect(screen.getByText("the map")).toBeInTheDocument();
    expect(followed()).toHaveLength(0);
    expect(texts(session)).toEqual([LINKED]);
  });

  it("leads nowhere while its box is written in, and stays a link in the page", () => {
    const { session } = open([textOn(5, LINKED)]);
    key("t");
    fireEvent.click(screen.getByText(/see/));
    const box = screen.getByRole("textbox", { name: "Text box" });
    expect(followed()).toHaveLength(0);
    type(box, "!");
    expect(texts(session)).toEqual([`${LINKED.replace("notes</a>", "notes!</a>")}`]);
  });

  it("opens by a press on its written-out address, through keeper's own opener", async () => {
    open([textOn(5, LINKED)]);
    act(() => surface.props?.onSelection?.(["t000000001"]));
    act(() => surface.props?.onSelectionBounds?.({ x: 300, y: 300, width: 100, height: 40 }));
    press("Links");
    const menu = screen.getByRole("dialog", { name: "Links" });
    expect(outside.followExternalUrl).not.toHaveBeenCalled();
    fireEvent.click(within(menu).getByRole("button", { name: "https://example.org/map?a=1&b=2" }));
    await waitFor(() =>
      expect(outside.followExternalUrl).toHaveBeenCalledWith("https://example.org/map?a=1&b=2"),
    );
    press("Links");
    fireEvent.click(screen.getByRole("button", { name: "keeper://view/notes" }));
    await waitFor(() => expect(outside.openKeeperLink).toHaveBeenCalledWith("keeper://view/notes"));
  });

  it("is reached from Page contents on a page that is only read, and says why it did not open", async () => {
    const session = fakeSession([textOn(5, LINKED)]);
    session.tell({ writable: false, save: "read_only" });
    open([], {}, session);
    outside.followExternalUrl.mockResolvedValueOnce("Nothing here opens this address.");
    press("More");
    press("Page contents");
    press("see the map and notes");
    press("Links");
    press("https://example.org/map?a=1&b=2");
    expect(await screen.findByText("Nothing here opens this address.")).toBeVisible();
  });

  it("is not offered for a box without one", () => {
    open([textOn(5, "plain")]);
    act(() => surface.props?.onSelection?.(["t000000001"]));
    act(() => surface.props?.onSelectionBounds?.({ x: 300, y: 300, width: 100, height: 40 }));
    expect(screen.queryByRole("button", { name: "Links" })).toBeNull();
  });

  it("does not follow an address that is dropped on the page", () => {
    open();
    const target = screen.getByTestId("surface");
    for (const kind of ["dragOver", "drop"] as const) {
      const event = createEvent[kind](target, {
        dataTransfer: {
          files: [],
          types: ["text/uri-list"],
          getData: () => "https://example.org/",
        },
      });
      fireEvent(target, event);
      expect(event.defaultPrevented).toBe(true);
    }
  });
});
