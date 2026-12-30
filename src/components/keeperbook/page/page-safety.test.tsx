import { act, createEvent, fireEvent, screen, waitFor, within } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { FakeDrive, TARGET } from "@/lib/keeperbook/session/fake-drive";
import { MemoryDisk, MemoryLocks } from "@/lib/keeperbook/session/memory-store";
import { LINGER_MS, openPageSession } from "@/lib/keeperbook/session/open-page";
import { band, page, stroke, strokeElement } from "@/lib/keeperbook/session/page-fixture";
import { TIMES } from "@/lib/keeperbook/session/page-session";
import { type fakeSession, strokeOn, textOn } from "./test/fake-session";
import { callsOf, surface } from "./test/fake-surface";
import { ADA, freshDevice, key, LEO, open, press } from "./test/open-page";
import { CALM_MS } from "./use-calm-label";

vi.mock("../canvas/page-surface", async () => await import("./test/fake-surface"));
vi.mock("@/lib/crash-report", () => ({ reportFrontendError: vi.fn() }));

beforeEach(freshDevice);
afterEach(() => {
  vi.useRealTimers();
  vi.restoreAllMocks();
});

describe("what is safe to leave", () => {
  it("says in the header where the words are, by the design's words and a shape", async () => {
    const { session } = open();
    const lamp = () => document.querySelector('[data-slot="lamp"]')?.getAttribute("data-state");
    const told: [Parameters<typeof session.tell>[0], string, string][] = [
      [{ save: "saved" }, "Saved", "live"],
      [{ save: "saving" }, "Saving…", "working"],
      [{ save: "offline" }, "Offline · Saved on this device", "idle"],
      [{ save: "offline", waits: true }, "Saved on this device", "idle"],
      [{ save: "saving", notice: "syncing" }, "Syncing…", "working"],
      [{ save: "saved", notice: null, live: false }, "Only you are editing", "idle"],
    ];
    for (const [change, words, shape] of told) {
      act(() => session.tell(change));
      expect((await screen.findAllByText(words))[0]).toBeVisible();
      expect(lamp()).toBe(shape);
    }
  });

  it("keeps the lamp's last word while a save is quick, and never what somebody who leaves is told", () => {
    vi.useFakeTimers();
    const { session } = open();
    act(() => session.tell({ save: "saved" }));
    for (let stroke = 0; stroke < 20; stroke += 1) {
      act(() => session.tell({ save: "saving" }));
      act(() => vi.advanceTimersByTime(CALM_MS - 1));
      expect(screen.getAllByText("Saved")[0]).toBeVisible();
      expect(session.state.save).toBe("saving");
      act(() => session.tell({ save: "saved" }));
      act(() => vi.advanceTimersByTime(300));
    }
    act(() => session.tell({ save: "saving" }));
    act(() => vi.advanceTimersByTime(CALM_MS + 1));
    expect(screen.getAllByText("Saving…")[0]).toBeVisible();
    // Whatever is not a save on its way is said at once.
    act(() => session.tell({ save: "saved" }));
    act(() => session.tell({ save: "offline" }));
    expect(screen.getAllByText("Offline · Saved on this device")[0]).toBeVisible();
    vi.useRealTimers();
  });

  it("offers a new page once when the page is nearly full, and again after it was not", async () => {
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
    await waitFor(() =>
      expect(onNewPage).toHaveBeenCalledWith({ template: "dots", title: "North ridge · 2" }),
    );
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

  it("tells whoever is only shown the page nothing that is for whoever writes", () => {
    const { session } = open([], { reading: true });
    for (const notice of ["nearly_full", "full", "busy", "too_large", "role_lost"] as const) {
      act(() => session.tell({ writable: false, save: "read_only", notice }));
      for (const name of ["New page", "Continue on a new page", "Keep writing", "Save a copy"]) {
        expect(screen.queryByRole("button", { name }), `${notice}: ${name}`).toBeNull();
      }
      expect(screen.queryByText(/You can no longer edit/)).toBeNull();
    }
    act(() => session.tell({ writable: false, save: "failed", notice: "failed" }));
    expect(screen.getByRole("button", { name: "Try again" })).toBeVisible();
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

  it("holds the notice still that is pressed, and puts away that one, not one that came meanwhile", async () => {
    const { session } = open();
    act(() => session.tell({ notice: "nearly_full" }));
    const keep = screen.getByRole("button", { name: "Keep writing" });
    fireEvent.pointerDown(keep);
    act(() => session.tell({ save: "failed", notice: "failed" }));
    expect(keep).toBeInTheDocument();
    fireEvent.pointerUp(keep);
    fireEvent.click(keep);
    // What came during the press is told as soon as it is over, and nobody has put it away.
    await waitFor(() => expect(screen.getByRole("alert")).toBeVisible());
    expect(screen.queryByText("This page is nearly full for live writing.")).toBeNull();
  });

  it("can be asked to try again while something else it was asked for has not ended", async () => {
    const onNewPage = vi.fn(() => new Promise<void>(() => undefined));
    const { session } = open([], { onNewPage });
    act(() => session.tell({ save: "full", notice: "busy" }));
    press("Continue on a new page");
    press("Try again");
    await waitFor(() => expect(session.retried).toBe(1));
  });

  it("puts a warning away while one writes and brings it back", () => {
    const { session } = open();
    act(() => session.tell({ notice: "nearly_full" }));
    act(() => surface.props?.onWriting?.(true));
    expect(screen.queryByText("This page is nearly full for live writing.")).toBeNull();
    act(() => surface.props?.onWriting?.(false));
    expect(screen.getByText("This page is nearly full for live writing.")).toBeVisible();
  });

  it("clears the deleted banner automatically when the row returns without reopening (K1-REQ-24)", async () => {
    vi.useFakeTimers();
    await import("@/components/viewers/live/live-file");
    const drive = new FakeDrive();
    const disk = new MemoryDisk();
    const locks = new MemoryLocks();
    const folder = "wiki/notebooks/Work";
    const path = `${folder}/One.page.html`;
    for (const at of ["wiki", "wiki/notebooks", folder]) drive.folders.add(at);
    const initial = page([band("b1", stroke("s1")), band("b2")]);
    drive.file("p1", path, initial);

    const realSession = await openPageSession({
      client: drive.client,
      target: TARGET,
      entryId: "p1",
      principal: "me",
      store: disk,
      locks,
      reads: drive.reads,
      follow: () => () => {},
    });
    const { unmount } = open([], { session: realSession, onSaveCopy: vi.fn() });
    await act(async () => {
      await vi.advanceTimersByTimeAsync(0);
    });
    expect(surface.props?.writable).toBe(true);
    expect(screen.queryByRole("alert")).toBeNull();

    // Draw a stroke offline, then the row disappears and live signals entry_deleted.
    act(() => {
      drive.offline = true;
      drive.follow("p1");
      realSession.model.apply({ kind: "add", elements: [strokeElement("mine", "b1")] });
    });
    await act(async () => {
      await vi.advanceTimersByTimeAsync(200);
      drive.offline = false;
      drive.files.delete("p1");
      drive.follow("p1", { refused_code: "files_live.entry_deleted" });
      drive.live.delete("p1");
      await vi.advanceTimersByTimeAsync(100);
    });

    expect(screen.getByRole("alert")).toHaveTextContent(
      "This page was deleted. Your changes are on this device.",
    );
    expect(surface.props?.writable).toBe(false);

    // Row returns with a newer remote edit -> banner clears automatically and editing resumes.
    const remote = initial.replace("</section>", `${stroke("theirs")}\n</section>`);
    drive.files.set("p1", {
      id: "p1",
      drive: "main",
      path,
      text: remote,
      revision: 2,
      versions: [
        { revision: 1, text: initial },
        { revision: 2, text: remote },
      ],
    });
    drive.replicate("p1");

    await act(async () => {
      await vi.advanceTimersByTimeAsync(TIMES.look + 2_000);
    });

    expect(screen.queryByRole("alert")).toBeNull();
    expect(surface.props?.writable).toBe(true);
    expect(screen.getAllByText("Saved")[0]).toBeVisible();
    expect(realSession.model.text).toContain(stroke("mine"));
    expect(realSession.model.text).toContain(stroke("theirs"));
    expect(drive.live.get("p1")?.text).toContain(stroke("mine"));
    expect(drive.live.get("p1")?.text).toContain(stroke("theirs"));

    unmount();
    void realSession.close();
    await act(async () => {
      await vi.advanceTimersByTimeAsync(LINGER_MS + 1_000);
    });
  });
});

describe("a page keeper cannot read in full", () => {
  const STRANGE = '<aside data-future="7">somebody\'s work of a new kind</aside>\n';
  const spoil = (session: ReturnType<typeof fakeSession>) => {
    const text = session.model.text.replace("</section>\n", `${STRANGE}</section>\n`);
    act(() => session.model.acceptRemote(text));
    expect(session.model.text).toContain(STRANGE);
  };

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
    expect(session.model.text).toContain(STRANGE);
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

  it("folds the board's tools after a gesture and not under it, and never for moving the page", () => {
    open();
    press("More");
    press("Show as board");
    const shown = () => screen.queryByRole("button", { name: "Leave board" }) !== null;
    for (const gesture of ["pan", "zoom"] as const) {
      act(() => surface.props?.onGesture?.(gesture));
      act(() => surface.props?.onGesture?.(null));
      expect(shown()).toBe(true);
    }
    act(() => surface.props?.onGesture?.("stroke"));
    expect(shown()).toBe(true);
    act(() => surface.props?.onGesture?.(null));
    expect(shown()).toBe(false);
  });

  it("does not cover the box one is about to type in with a notice", () => {
    vi.spyOn(HTMLElement.prototype, "clientHeight", "get").mockReturnValue(768);
    const { session } = open([textOn(5, "ab")]);
    act(() => session.tell({ save: "failed", notice: "failed" }));
    const place = () => (screen.getByRole("alert").className.includes("top-[") ? "top" : "bottom");
    key("t");
    const tap = (clientY: number) => {
      act(() => surface.props?.onNib?.({ x: 100, y: clientY }));
      act(() => surface.props?.onPlaceText?.({ x: 100, y: clientY }));
    };
    tap(300);
    expect(place()).toBe("bottom");
    tap(700);
    expect(place()).toBe("top");
    // A box that is there already is opened by the page itself.
    const words = screen.getByText("ab");
    const click = createEvent.click(words);
    Object.defineProperty(click, "clientY", { value: 90 });
    fireEvent(words, click);
    expect(place()).toBe("bottom");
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
