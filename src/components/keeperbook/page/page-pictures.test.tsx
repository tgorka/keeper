import { act, createEvent, fireEvent, screen, waitFor } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import * as pictures from "./pictures";
import { fakeSession, imageOn } from "./test/fake-session";
import { freshDevice, lastCall, open, press } from "./test/open-page";

vi.mock("./pictures", { spy: true });
vi.mock("../canvas/page-surface", async () => await import("./test/fake-surface"));
vi.mock("@/lib/crash-report", () => ({ reportFrontendError: vi.fn() }));

beforeEach(freshDevice);
afterEach(() => {
  vi.useRealTimers();
  vi.restoreAllMocks();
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

  it("shows no old file for a picture that was replaced by one this device does not have", async () => {
    const session = fakeSession([imageOn(3, "assets/old.png", "Map")]);
    session.images.set("assets/old.png", "blob:old");
    open([], {}, session);
    await waitFor(() => expect(screen.getByRole("img")).toHaveAttribute("src", "blob:old"));
    act(() =>
      session.elsewhere((other) => {
        const [picture] = other.doc.elements.values();
        if (picture.type === "image")
          other.apply({ kind: "replace", elements: [{ ...picture, src: "assets/new.png" }] });
      }),
    );
    expect(await screen.findByText("Picture unavailable on this device.")).toBeVisible();
    expect(screen.queryByRole("img")).toBeNull();
    expect(screen.getByRole("button", { name: "Try again" })).toBeVisible();
  });

  it("stops when the page is closed while a picture is opened, and lets the file go", async () => {
    const revoke = vi.fn();
    URL.revokeObjectURL = revoke;
    let done: (picture: { url: string; width: number; height: number }) => void = () => undefined;
    vi.mocked(pictures.openPicture).mockReturnValue(
      new Promise((resolve) => {
        done = resolve;
      }),
    );
    const { session, unmount } = open();
    fireEvent.paste(document.body, { clipboardData: { files: [PNG], getData: () => "" } });
    unmount();
    await act(async () => done({ url: "blob:late", width: 10, height: 10 }));
    expect(revoke).toHaveBeenCalledWith("blob:late");
    expect(session.added).toEqual([]);
    expect(session.model.doc.elements.size).toBe(0);
  });

  it("tells its host that something is kept nowhere for as long as the picture is being stored", async () => {
    URL.revokeObjectURL = vi.fn();
    opened(100, 50);
    const onHolds = vi.fn();
    const { session, unmount } = open([], { onHolds });
    expect(onHolds).toHaveBeenLastCalledWith(expect.objectContaining({ unkept: false }));
    let stored: (src: string) => void = () => undefined;
    vi.spyOn(session, "addImage").mockReturnValue(
      new Promise((resolve) => {
        stored = resolve;
      }),
    );
    fireEvent.paste(document.body, { clipboardData: { files: [PNG], getData: () => "" } });
    await waitFor(() =>
      expect(onHolds).toHaveBeenLastCalledWith(expect.objectContaining({ unkept: true })),
    );
    // Whoever asks waits for it, and hears yes once it is there.
    const may = vi.fn();
    void onHolds.mock.lastCall?.[0].canLeave().then(may);
    await act(async () => {});
    expect(may).not.toHaveBeenCalled();
    await act(async () => stored("assets/late.png"));
    await waitFor(() => expect(may).toHaveBeenCalledWith(true));
    expect(onHolds).toHaveBeenLastCalledWith(expect.objectContaining({ unkept: false }));
    unmount();
    expect(onHolds).toHaveBeenLastCalledWith(null);
  });

  it("tells its host so from the moment it is given, before anybody knows how large it is", async () => {
    URL.revokeObjectURL = vi.fn();
    const onHolds = vi.fn();
    open([], { onHolds });
    // It is never decoded here.
    fireEvent.paste(document.body, { clipboardData: { files: [PNG], getData: () => "" } });
    expect(onHolds).toHaveBeenLastCalledWith(expect.objectContaining({ unkept: true }));
  });

  it("adds nothing to a page that was closed while the picture was stored", async () => {
    URL.revokeObjectURL = vi.fn();
    opened(100, 50);
    const { session, unmount } = open();
    let stored: (src: string) => void = () => undefined;
    const add = vi.spyOn(session, "addImage").mockReturnValue(
      new Promise((resolve) => {
        stored = resolve;
      }),
    );
    fireEvent.paste(document.body, { clipboardData: { files: [PNG], getData: () => "" } });
    await waitFor(() => expect(add).toHaveBeenCalled());
    unmount();
    await act(async () => stored("assets/late.png"));
    expect(session.model.doc.elements.size).toBe(0);
  });
});
