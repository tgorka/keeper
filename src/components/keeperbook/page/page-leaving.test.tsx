import {
  act,
  createEvent,
  fireEvent,
  render,
  screen,
  waitFor,
  within,
} from "@testing-library/react";
import { createRef } from "react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { countNow, editCounts } from "@/lib/close-edits";
import { chatDraftRevision } from "@/lib/draft-writes";
import { finishAll } from "@/lib/keeperbook/in-hand";
import { KeeperbookPage, type PageHandle } from "./index";
import * as pictures from "./pictures";
import { type FakeSession, fakeSession, strokeOn, textOn } from "./test/fake-session";
import { callsOf, surface } from "./test/fake-surface";
import { freshDevice, key, open, press, texts, type } from "./test/open-page";
import { LEAVE_WAIT_MS } from "./use-leaving";

const outside = vi.hoisted(() => ({ openKeeperLink: vi.fn(async (_link: string) => true) }));
vi.mock("@/lib/links/link-opener", () => ({ pressLink: outside.openKeeperLink }));
vi.mock("./pictures", { spy: true });
vi.mock("../canvas/page-surface", async () => await import("./test/fake-surface"));
vi.mock("@/lib/crash-report", () => ({ reportFrontendError: vi.fn() }));

beforeEach(() => {
  freshDevice();
  vi.clearAllMocks();
  URL.revokeObjectURL = vi.fn();
});
afterEach(() => {
  vi.useRealTimers();
  vi.restoreAllMocks();
});

const FAILED = "Couldn’t save on this device. Keep this page open.";
const fail = (session: FakeSession) =>
  act(() => session.tell({ save: "failed", notice: "device_failed" }));
const lamp = () => document.querySelector('[data-slot="lamp"]')?.getAttribute("data-state");
const settle = () => act(async () => void (await new Promise((done) => setTimeout(done, 20))));

/** A promise a test ends when it wants to. */
function later<T>() {
  let end: (value: T) => void = () => undefined;
  const promise = new Promise<T>((resolve) => {
    end = resolve;
  });
  return { promise, end };
}

describe("whether keeper may be closed now", () => {
  const [none, one] = [0, 1].map((files) => ({ files, drafts: 0 }));

  it("counts a stroke under the pen, and no looking around", () => {
    open();
    for (const [gesture, held] of [
      ["pan", none],
      ["stroke", one],
      [null, none],
    ] as const) {
      act(() => surface.props?.onGesture?.(gesture));
      expect(countNow()).toEqual(held);
    }
  });

  it("counts a word that the keyboard still composes", () => {
    open();
    act(() => surface.props?.onPlaceText?.({ x: 100, y: 100 }));
    const box = screen.getByRole("textbox");
    expect(countNow()).toEqual(none);
    fireEvent.compositionStart(box);
    expect(countNow()).toEqual(one);
    fireEvent.compositionEnd(box);
    expect(countNow()).toEqual(none);
  });
});

describe("a button that is held down", () => {
  it.each([
    "Shelf",
    "Undo",
    "Paper, Dots",
    "Zoom in",
  ])("holds back nothing the page has to say: %s", async (name) => {
    const { session } = open();
    act(() => void session.model.apply({ kind: "room", before: null, count: 1 }));
    fireEvent.pointerDown(screen.getByRole("button", { name }));
    act(() => session.tell({ save: "saving" }));
    expect(await screen.findByText("Saving…")).toBeVisible();
    fail(session);
    expect(lamp()).toBe("fault");
    expect(screen.queryByText("Saved")).toBeNull();
    expect(screen.getByRole("alert")).toHaveTextContent(FAILED);
  });

  it("in a notice keeps its meaning while the notice says the newest", () => {
    const { session } = open();
    act(() => session.tell({ notice: "nearly_full" }));
    const keep = screen.getByRole("button", { name: "Keep writing" });
    fireEvent.pointerDown(keep);
    fail(session);
    expect(screen.getByRole("alert")).toHaveTextContent(FAILED);
    expect(editCounts().files).toBe(1);
    expect(keep).toBeInTheDocument();
    act(() => session.tell({ save: "saved", notice: null }));
    expect(editCounts().files).toBe(0);
    expect(screen.queryByText(FAILED)).toBeNull();
    expect(keep).toBeInTheDocument();
  });

  it("is followed when only its menu moves, before the finger can be lifted", async () => {
    open();
    press("More");
    const button = screen.getByRole("button", { name: "Left-handed" });
    const menu = button.closest<HTMLElement>("[data-radix-popper-content-wrapper]");
    const shift = (of: HTMLElement) =>
      Number.parseFloat((of.style.translate || "0").split(" ")[0] ?? "0");
    let moved = 0;
    vi.spyOn(button, "getBoundingClientRect").mockImplementation(
      () => new DOMRect(900 + moved + shift(button), 100, 200, 44),
    );
    // No frame comes: the machine is busy.
    vi.spyOn(window, "requestAnimationFrame").mockReturnValue(0);
    fireEvent.pointerDown(button);
    moved = -80;
    menu?.style.setProperty("transform", "translate(1px, 1px)");
    await act(async () => undefined);
    expect(button.getBoundingClientRect().x).toBe(900);
  });

  it("stays under the finger while the bar around it changes", () => {
    const { session } = open();
    const undo = screen.getByRole("button", { name: "Paper, Dots" });
    let x = 900;
    vi.spyOn(undo, "getBoundingClientRect").mockImplementation(() => {
      const [dx = "0"] = (undo.style.translate || "0").split(" ");
      return new DOMRect(x + Number.parseFloat(dx), 4, 90, 44);
    });
    fireEvent.pointerDown(undo);
    x = 760;
    act(() => session.tell({ peers: [], save: "offline" }));
    expect(undo.getBoundingClientRect().x).toBe(900);
    fireEvent.pointerUp(undo);
    fireEvent.click(undo);
    return waitFor(() => expect(undo.style.translate).toBe(""));
  });
});

describe("leaving a page", () => {
  it("asks for the state of that moment, and stays when this device has not everything", async () => {
    const { session, onClose } = open();
    const shelf = screen.getByRole("button", { name: "Shelf" });
    fireEvent.pointerDown(shelf);
    fail(session);
    fireEvent.pointerUp(shelf);
    fireEvent.click(shelf);
    const dialog = await screen.findByRole("alertdialog");
    expect(dialog).toHaveTextContent("Couldn’t save on this device.");
    expect(onClose).not.toHaveBeenCalled();
    fireEvent.click(within(dialog).getByRole("button", { name: "Stay" }));
    await waitFor(() => expect(screen.queryByRole("alertdialog")).toBeNull());
    expect(onClose).not.toHaveBeenCalled();
    press("Shelf");
    fireEvent.click(await screen.findByRole("button", { name: "Leave anyway" }));
    await waitFor(() => expect(onClose).toHaveBeenCalledTimes(1));
  });

  it("believes no state that was told before the last words were kept", async () => {
    // As the session does it: it says "saved" until it has looked, and the failure comes with the answer.
    const { session, onClose } = open([textOn(5, "ab")]);
    const kept = later<void>();
    vi.spyOn(session, "flush").mockImplementation(async () => {
      await kept.promise;
      session.tell({ save: "failed", notice: "device_failed" });
    });
    key("t");
    fireEvent.click(screen.getByText("ab"));
    type(screen.getByRole("textbox"), "!");
    press("Shelf");
    await settle();
    expect(onClose).not.toHaveBeenCalled();
    await act(async () => kept.end());
    expect(await screen.findByRole("alertdialog")).toBeVisible();
    expect(onClose).not.toHaveBeenCalled();
    expect(texts(session)).toEqual(["ab!"]);
  });

  it("goes when everything is kept, by the button, by Escape and by the system's Back, once", async () => {
    for (const way of ["button", "Escape", "Back"]) {
      const onClose = vi.fn();
      const handle = createRef<PageHandle>();
      const { unmount } = render(
        <KeeperbookPage
          ref={handle}
          session={fakeSession()}
          notebookName={null}
          onClose={onClose}
          onNewPage={vi.fn()}
        />,
      );
      for (let i = 0; i < 2; i += 1) {
        if (way === "button") press("Shelf");
        if (way === "Escape") key("Escape");
        // The page goes by itself when it may; the shell must not take it away.
        if (way === "Back") expect(handle.current?.back()).toBe(true);
      }
      await waitFor(() => expect(onClose).toHaveBeenCalledTimes(1));
      await settle();
      expect(onClose).toHaveBeenCalledTimes(1);
      unmount();
    }
  });

  it("stays, and gives up nothing, when the system's Back comes under a pen that writes", async () => {
    const onClose = vi.fn();
    const handle = createRef<PageHandle>();
    render(
      <KeeperbookPage
        ref={handle}
        session={fakeSession()}
        notebookName={null}
        onClose={onClose}
        onNewPage={vi.fn()}
      />,
    );
    press("More");
    Object.assign(surface, { pen: true, gesture: true });
    for (let i = 0; i < 2; i += 1) expect(handle.current?.back()).toBe(true);
    await settle();
    expect(surface.gesture).toBe(true);
    expect(screen.getByRole("button", { name: "Left-handed" })).toBeInTheDocument();
    expect(onClose).not.toHaveBeenCalled();
    // The pen has lifted: Back is Back again.
    Object.assign(surface, { pen: false, gesture: false });
    act(() => void handle.current?.back());
    expect(screen.queryByRole("button", { name: "Left-handed" })).toBeNull();
    act(() => void handle.current?.back());
    await waitFor(() => expect(onClose).toHaveBeenCalledTimes(1));
  });

  it("does not wait for ever: a save that does not end is told, and leaving is still possible", async () => {
    vi.useFakeTimers();
    const { session, onClose } = open();
    vi.spyOn(session, "flush").mockReturnValue(new Promise(() => undefined));
    act(() => session.tell({ save: "saving" }));
    press("Shelf");
    await act(async () => void (await vi.advanceTimersByTimeAsync(4000)));
    expect(screen.getByRole("alertdialog")).toHaveTextContent("still being saved");
    fireEvent.click(screen.getByRole("button", { name: "Leave anyway" }));
    await act(async () => void (await vi.advanceTimersByTimeAsync(0)));
    expect(onClose).toHaveBeenCalledTimes(1);
  });

  it("does not hold anybody up offline, when this device has everything", async () => {
    vi.useFakeTimers();
    const { session, onClose } = open();
    vi.spyOn(session, "flush").mockReturnValue(new Promise(() => undefined));
    act(() => session.tell({ save: "offline" }));
    press("Shelf");
    await act(async () => void (await vi.advanceTimersByTimeAsync(600)));
    expect(onClose).toHaveBeenCalledTimes(1);
  });

  it("can be left while a new page is still being made", async () => {
    const { onClose, onNewPage } = open([], {
      onNewPage: vi.fn(() => new Promise<void>(() => undefined)),
    });
    expect(onNewPage).not.toHaveBeenCalled();
    press("More");
    press("New page");
    await settle();
    press("Shelf");
    await waitFor(() => expect(onClose).toHaveBeenCalledTimes(1));
  });

  it("does nothing any more when it was left another way meanwhile", async () => {
    const { session, onClose, unmount } = open();
    const kept = later<void>();
    vi.spyOn(session, "flush").mockReturnValue(kept.promise);
    press("Shelf");
    unmount();
    await act(async () => kept.end());
    await settle();
    // The shelf may have another page open by now, and that one would be closed.
    expect(onClose).not.toHaveBeenCalled();
  });

  it("says so when what was asked for fails after all", async () => {
    const onNewPage = vi.fn(async () => {
      throw new Error("no drive");
    });
    const { session } = open([], { onNewPage });
    fail(session);
    press("More");
    press("New page");
    fireEvent.click(await screen.findByRole("button", { name: "Leave anyway" }));
    expect(
      await screen.findByText("That did not work. Your page is still open here."),
    ).toBeVisible();
  });

  it("takes a picture along that is still being stored", async () => {
    vi.mocked(pictures.openPicture).mockResolvedValue({ url: "blob:a", width: 100, height: 50 });
    const { session, onClose } = open();
    const stored = later<string>();
    const add = vi.spyOn(session, "addImage").mockReturnValue(stored.promise);
    const file = new File(["x"], "a.png", { type: "image/png" });
    fireEvent.paste(document.body, { clipboardData: { files: [file], getData: () => "" } });
    await waitFor(() => expect(add).toHaveBeenCalled());
    press("Shelf");
    await settle();
    expect(onClose).not.toHaveBeenCalled();
    await act(async () => stored.end("assets/a.png"));
    await waitFor(() => expect(onClose).toHaveBeenCalledTimes(1));
    expect(session.model.doc.elements.size).toBe(1);
  });

  it("waits for a copy that was begun while the disk was asked", async () => {
    const { session, onClose } = open();
    const [kept, comes] = [later<void>(), later<boolean>()];
    const flush = vi.spyOn(session, "flush").mockReturnValueOnce(kept.promise);
    press("Shelf");
    await settle();
    act(() => void surface.props?.onComing?.(comes.promise));
    await act(async () => kept.end());
    await settle();
    expect(onClose).not.toHaveBeenCalled();
    await act(async () => comes.end(true));
    await waitFor(() => expect(onClose).toHaveBeenCalledTimes(1));
    // What it brought is on the disk too.
    expect(flush).toHaveBeenCalledTimes(2);
  });

  it("asks before it goes when what was on its way came to nothing", async () => {
    const onHolds = vi.fn();
    const { onClose } = open([], { onHolds });
    const comes = later<boolean>();
    act(() => void surface.props?.onComing?.(comes.promise));
    expect(onHolds).toHaveBeenLastCalledWith(expect.objectContaining({ unkept: true }));
    press("Shelf");
    await act(async () => comes.end(false));
    expect(await screen.findByRole("alertdialog")).toHaveTextContent(
      "last change did not come onto this page",
    );
    expect(onClose).not.toHaveBeenCalled();
    expect(onHolds).toHaveBeenLastCalledWith(expect.objectContaining({ unkept: false }));
    fireEvent.click(screen.getByRole("button", { name: "Stay" }));
    // It is over: the next time there is nothing to ask.
    press("Shelf");
    await waitFor(() => expect(onClose).toHaveBeenCalledTimes(1));
  });

  it.each(["New page", "keeper link"])("is guarded for %s too", async (way) => {
    const { session, onNewPage } = open([textOn(5, '<a href="keeper://view/notes">notes</a>')]);
    fail(session);
    if (way === "New page") {
      press("More");
      press("New page");
    } else {
      act(() => surface.props?.onSelection?.(["t000000001"]));
      act(() => surface.props?.onSelectionBounds?.({ x: 300, y: 300, width: 100, height: 40 }));
      press("Links");
      press("keeper://view/notes");
    }
    expect(await screen.findByRole("alertdialog")).toBeVisible();
    expect(onNewPage).not.toHaveBeenCalled();
    expect(outside.openKeeperLink).not.toHaveBeenCalled();
  });

  it("goes on with the page as it is then, not as it was at the press", async () => {
    const { session, onNewPage } = open();
    act(() => session.tell({ save: "full", notice: "full" }));
    const kept = later<void>();
    vi.spyOn(session, "flush").mockReturnValue(kept.promise);
    press("Continue on a new page");
    act(() =>
      session.elsewhere((other) =>
        other.apply({ kind: "meta", meta: { title: "Lake · 4", template: "grid" } }),
      ),
    );
    await act(async () => kept.end());
    await waitFor(() =>
      expect(onNewPage).toHaveBeenCalledWith({ template: "grid", title: "Lake · 5" }),
    );
  });
});

describe("keeper quits or locks with the page open", () => {
  it("puts down the stroke and the words at once, and asks nobody anything", async () => {
    const { session, onClose } = open();
    act(() => surface.props?.onPlaceText?.({ x: 100, y: 100 }));
    const box = screen.getByRole("textbox", { name: "Text box" });
    fireEvent.compositionStart(box);
    // The keyboard has the word, and has not told of it.
    box.append("Pier");
    expect(texts(session)).toEqual([]);
    let kept: Promise<boolean> = Promise.reject(new Error("not asked"));
    kept.catch(() => undefined);
    act(() => {
      kept = finishAll();
    });
    // In the very task it is asked in: nobody knows whether there is another.
    expect(callsOf("finishGesture")).toHaveLength(1);
    expect(texts(session)).toEqual(["Pier"]);
    expect(screen.queryByRole("textbox", { name: "Text box" })).toBeNull();
    await act(async () => expect(await kept).toBe(true));
    expect(screen.queryByRole("alertdialog")).toBeNull();
    expect(onClose).not.toHaveBeenCalled();
  });

  it("waits for a picture that is being stored, and says no of one that takes too long", async () => {
    vi.mocked(pictures.openPicture).mockResolvedValue({ url: "blob:a", width: 100, height: 50 });
    const { session, unmount } = open();
    const stored = later<string>();
    const add = vi.spyOn(session, "addImage").mockReturnValue(stored.promise);
    const file = new File(["x"], "a.png", { type: "image/png" });
    fireEvent.paste(document.body, { clipboardData: { files: [file], getData: () => "" } });
    await waitFor(() => expect(add).toHaveBeenCalled());
    vi.useFakeTimers();
    const late = finishAll();
    await act(async () => void (await vi.advanceTimersByTimeAsync(LEAVE_WAIT_MS)));
    expect(await late).toBe(false);
    const kept = finishAll();
    await act(async () => stored.end("assets/a.png"));
    await act(async () => expect(await kept).toBe(true));
    expect(session.model.doc.elements.size).toBe(1);
    // A page that has gone is asked no more.
    const asked = callsOf("finishGesture").length;
    unmount();
    expect(await finishAll()).toBe(true);
    expect(callsOf("finishGesture")).toHaveLength(asked);
  });
});

describe("what keeper is told of work that comes late", () => {
  it.each([
    ["stored nowhere", async () => Promise.reject(new Error("no room"))],
    ["not taken by the page", async () => "assets/a.png"],
  ])("says no of a picture that was %s, and yes when it is asked again", async (_why, store) => {
    vi.mocked(pictures.openPicture).mockResolvedValue({ url: "blob:a", width: 100, height: 50 });
    const { session } = open();
    const go = later<void>();
    const add = vi.spyOn(session, "addImage").mockImplementation(async () => {
      await go.promise;
      return store();
    });
    const file = new File(["x"], "a.png", { type: "image/png" });
    fireEvent.paste(document.body, { clipboardData: { files: [file], getData: () => "" } });
    await waitFor(() => expect(add).toHaveBeenCalled());
    const kept = finishAll();
    if (_why === "not taken by the page") act(() => session.tell({ writable: false }));
    await act(async () => go.end());
    await act(async () => expect(await kept).toBe(false));
    expect(session.model.doc.elements.size).toBe(0);
    // It is told on the page, and nothing is in hand any more.
    expect(await screen.findByText("Couldn’t add this picture.")).toBeVisible();
    await act(async () => expect(await finishAll()).toBe(true));
  });

  it("waits for a copy whose pictures are on their way, and says whether all of it came", async () => {
    open();
    for (const came of [true, false]) {
      const comes = later<boolean>();
      act(() => void surface.props?.onComing?.(comes.promise));
      let kept: boolean | null = null;
      const answer = finishAll().then((all) => {
        kept = all;
      });
      await settle();
      expect(kept).toBeNull();
      await act(async () => comes.end(came));
      await answer;
      expect(kept).toBe(came);
    }
  });

  it("says no where a second one failed while it waited for the first", async () => {
    open();
    const [first, second] = [later<boolean>(), later<boolean>()];
    act(() => void surface.props?.onComing?.(first.promise));
    const kept = finishAll();
    act(() => void surface.props?.onComing?.(second.promise));
    await act(async () => second.end(false));
    await act(async () => first.end(true));
    expect(await kept).toBe(false);
    expect(await finishAll()).toBe(true);
  });

  it("is told of a word as the keyboard begins it", () => {
    open();
    act(() => surface.props?.onPlaceText?.({ x: 100, y: 100 }));
    const before = chatDraftRevision();
    fireEvent.compositionStart(screen.getByRole("textbox", { name: "Text box" }));
    expect(chatDraftRevision()).toBeGreaterThan(before);
  });

  it("is told of a stroke and of a picture as they begin, so that it asks again", async () => {
    open();
    let before = chatDraftRevision();
    act(() => surface.props?.onGesture?.("stroke"));
    expect(chatDraftRevision()).toBeGreaterThan(before);
    before = chatDraftRevision();
    for (const looks of [null, "pan", null, "zoom", null] as const) {
      act(() => surface.props?.onGesture?.(looks));
    }
    expect(chatDraftRevision()).toBe(before);
    act(() => void surface.props?.onComing?.(Promise.resolve(true)));
    expect(chatDraftRevision()).toBeGreaterThan(before);
  });
});

describe("what changes between a decision and its writing", () => {
  const rename = (session: FakeSession, title: string) =>
    act(() => session.elsewhere((other) => other.apply({ kind: "meta", meta: { title } })));

  it("hands on what was confirmed, and asks again over a newer name", async () => {
    const answer = later<string | null>();
    const onRename = vi.fn((_name: string, _over: string) => answer.promise);
    const { session } = open([], { onRename });
    press(/^Rename page/);
    const field = screen.getByRole("textbox", { name: "Name" });
    fireEvent.change(field, { target: { value: "Mine" } });
    press("Done");
    const kept = finishAll();
    rename(session, "Third");
    await act(async () => answer.end("Third"));
    // The name that was given is nowhere but in this field.
    expect(await kept).toBe(false);
    expect(await screen.findByText("Somebody else named it: Third")).toBeVisible();
    // Who writes the file writes the title: the page writes nothing after it.
    expect(session.model.doc.meta.title).toBe("Third");
    onRename.mockResolvedValue(null);
    press("Replace it");
    const replaced = finishAll();
    await waitFor(() => expect(screen.queryByRole("dialog")).toBeNull());
    expect(await replaced).toBe(true);
    expect(onRename.mock.calls).toEqual([
      ["Mine", "North ridge"],
      ["Mine", "Third"],
    ]);
  });

  const PNG = new File(["x"], "a.png", { type: "image/png" });
  const pasteSlowly = async (session: FakeSession) => {
    vi.mocked(pictures.openPicture).mockResolvedValue({ url: "blob:a", width: 100, height: 50 });
    const stored = later<string>();
    const add = vi.spyOn(session, "addImage").mockReturnValue(stored.promise);
    const target = screen.getByTestId("surface");
    const drop = createEvent.drop(target, { dataTransfer: { files: [PNG], types: ["Files"] } });
    Object.defineProperties(drop, { clientX: { value: 500 }, clientY: { value: 425 } });
    fireEvent(target, drop);
    await waitFor(() => expect(add).toHaveBeenCalled());
    return async () => await act(async () => stored.end("assets/a.png"));
  };
  const picture = (session: FakeSession) =>
    [...session.model.doc.elements.values()].find((one) => one.type === "image");

  it("a picture comes where it was dropped, also when rows came above it meanwhile", async () => {
    const { session } = open();
    const end = await pasteSlowly(session);
    const band = session.model.doc.bands[10].id;
    act(() =>
      session.elsewhere((other) =>
        other.apply({ kind: "room", before: other.doc.bands[2].id, count: 3 }),
      ),
    );
    await end();
    expect(picture(session)).toMatchObject({ band, y: 0, x: 450 });
  });

  it("a picture takes no pen out of a hand that has gone on writing", async () => {
    const { session } = open([strokeOn(2, 100)]);
    const end = await pasteSlowly(session);
    act(() => surface.props?.onGesture?.("stroke"));
    act(() => surface.props?.onGesture?.(null));
    const selections = callsOf("select").length;
    await end();
    expect(picture(session)).toBeDefined();
    expect(surface.props?.tools.tool).toBe("pen");
    expect(callsOf("select")).toHaveLength(selections);
  });

  it("a picture is not claimed on a page that may no longer be written", async () => {
    const { session } = open();
    const end = await pasteSlowly(session);
    act(() => session.tell({ writable: false, save: "read_only" }));
    await end();
    expect(await screen.findByText("Couldn’t add this picture.")).toBeVisible();
    expect(picture(session)).toBeUndefined();
  });

  it("nothing is written into a page while a copy of it is made", async () => {
    const copied = later<void>();
    const { session } = open([], { onSaveCopy: () => copied.promise });
    act(() => session.tell({ save: "failed", notice: "conflict" }));
    expect(surface.props?.writable).toBe(true);
    press("Save a copy");
    await waitFor(() => expect(surface.props?.writable).toBe(false));
    await act(async () => copied.end());
    await waitFor(() => expect(surface.props?.writable).toBe(true));
  });
});

describe("a notice and more than one hand", () => {
  it("follows the place the surface tells, and no other pointer", () => {
    vi.spyOn(HTMLElement.prototype, "clientHeight", "get").mockReturnValue(768);
    const { session } = open();
    fail(session);
    const paper = screen.getByTestId("surface");
    const edge = () => (screen.getByRole("alert").className.includes("top-[") ? "top" : "bottom");
    act(() => surface.props?.onNib?.({ x: 500, y: 300 }));
    act(() => surface.props?.onGesture?.("stroke"));
    act(() => surface.props?.onNib?.({ x: 500, y: 700 }));
    expect(edge()).toBe("top");
    for (const kind of ["pointerDown", "pointerMove"] as const) {
      const palm = createEvent[kind](paper);
      Object.defineProperties(palm, { pointerId: { value: 10 }, clientY: { value: 60 } });
      fireEvent(paper, palm);
    }
    expect(edge()).toBe("top");
    act(() => surface.props?.onNib?.({ x: 500, y: 90 }));
    expect(edge()).toBe("bottom");
  });
});
