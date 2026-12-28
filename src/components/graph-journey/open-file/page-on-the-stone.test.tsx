/**
 * Keeperbook on the real map (story 3.4): a real page over the fake drive on the writing stone, whose the keys are, what
 * is shown to a room, and what else on the map leaves alone or is left alone.
 */
import { act, cleanup, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { describe, expect, it, vi } from "vitest";
import type { DomainVm, GraphRiverNodeVm } from "@/lib/core/gen/operations";
import { filesReadonlyGet, journeyHoldClose } from "@/lib/ipc/client";
import { createPageModel } from "@/lib/keeperbook/page-model";
import {
  landOnRiverNodeNow,
  requestRiverPlace,
  resetRequestedPlaceForTest,
} from "@/lib/places/requested-place";
import { keeperbookStore } from "@/lib/stores/keeperbook";
import { leafDraftsStore } from "@/lib/stores/leaf-drafts";
import { primaryViewStore, RIVER_VIEW } from "@/lib/stores/primary-view";
import { refuseInertFocus } from "@/test/inert-focus";
import { back, forward, settle } from "@/test/river-map-rig";
import { LeafViewer } from "../leaf-viewer";
import {
  atBook,
  bar,
  book,
  box,
  disk,
  draw,
  drive,
  file,
  find,
  hide,
  idOf,
  inBar,
  lose,
  more,
  nowhere,
  openPage,
  paper,
  pasted,
  pen,
  river,
  room,
  row,
  strokes,
  zoom,
} from "./test/page-rig";

vi.mock("@/lib/crash-report", () => ({ reportFrontendError: vi.fn() }));
vi.mock("@/lib/go-to-view", async (real) => ({
  ...(await real<object>()),
  goToView: vi.fn(() => true),
}));
vi.mock("@/lib/ipc/client", async (real) => (await import("./test/page-mocks")).ipc(await real()));
vi.mock("@/lib/keeperbook/session/journal-store", async (real) =>
  (await import("./test/page-mocks")).journals(await real()),
);
// Pictures need a canvas; their own tests have one.
vi.mock("@/lib/keeperbook/thumbnail", async (real) => ({
  ...(await real<object>()),
  pageThumbnail: async () => null,
}));

describe("a page on the writing stone", () => {
  it("has the frame's heading, state and controls, its own tools on the rock, and no header", async () => {
    await atBook();
    await openPage();
    expect(bar()).toHaveTextContent("North ridge");
    expect(bar()?.querySelector(".journey-file-badge")).toHaveTextContent("PAGE");
    await waitFor(() => expect(bar()).toHaveTextContent(/Saved|Only you are editing/));
    expect(inBar("Paper, Ruled")).toBeInTheDocument();
    const tools = box()?.querySelector<HTMLElement>(".journey-file-tools") as HTMLElement;
    expect(within(tools).getByRole("toolbar", { name: "Writing tools" })).toBeInTheDocument();
    expect(screen.queryByRole("toolbar", { name: "Page" })).toBeNull();
    fireEvent.click(inBar("Full screen"));
    await waitFor(() => expect(room()).toBe("full"));
    expect(box()?.querySelector(".journey-file-tools")).toBeNull();
    expect(screen.getByRole("toolbar", { name: "Writing tools" })).toBeInTheDocument();
  });

  it("is a page like any other when a rename took the ending of its file's name", async () => {
    await atBook();
    Object.assign(file() ?? {}, { path: `wiki/notebooks/${book()}/North ridge.html` });
    await openPage();
    expect(room()).toBe("stone");
    expect(bar()?.querySelector(".journey-file-badge, [data-badge]") ?? bar()).toHaveTextContent(
      /page/i,
    );
    expect(bar()).not.toHaveTextContent(/html/i);
    expect(within(bar() as HTMLElement).getByRole("button", { name: "Undo" })).toBeInTheDocument();
  });

  it("each key once: the page's with the focus in it, and the bar's heard for it from the bar", async () => {
    await atBook();
    await openPage();
    const light = () => document.querySelector(".journey-view")?.getAttribute("data-light");
    const [was, stone] = [light(), river()];
    const places: [string, () => HTMLElement][] = [
      ["the page", paper],
      ["the bar", () => inBar("More")],
      ["the tools", () => screen.getByRole("button", { name: "Eraser" })],
    ];
    for (const [where, target] of places) {
      for (const [key, shiftKey, percent] of [
        ["-", false, 80],
        ["=", false, 100],
        ["+", true, 125],
        ["0", false, 100],
      ] as const) {
        act(() => target().focus());
        fireEvent.keyDown(target(), { key, shiftKey });
        await waitFor(() => expect(zoom(), `${where} ${key}`).toBe(`Fit width, ${percent}%`));
        await settle(30);
        expect(zoom(), `${where} ${key}, once`).toBe(`Fit width, ${percent}%`);
      }
    }
    draw(1);
    draw(2);
    draw(3);
    const own = () => box()?.querySelectorAll('[aria-label="Writing area"]').length;
    expect(own()).toBe(1);
    const model = () =>
      createPageModel(drive.live.get(idOf("north"))?.text ?? "").doc.elements.size;
    await waitFor(() => expect(model()).toBe(4));
    for (const [left, target] of [
      [3, () => inBar("More")],
      [2, paper],
    ] as const) {
      act(() => target().focus());
      fireEvent.keyDown(target(), { key: "z", ctrlKey: true });
      await waitFor(() => expect(model()).toBe(left));
      await settle(200);
      expect(model()).toBe(left);
    }
    // Nothing of it was the map's.
    act(() => paper().focus());
    fireEvent.keyDown(paper(), { key: "l" });
    fireEvent.keyDown(paper(), { key: "ArrowLeft" });
    expect([light(), river(), room()]).toEqual([was, stone, "stone"]);
  });

  it("shown to a room it stands alone, and Escape brings the bar and the stone back", async () => {
    await atBook();
    await openPage();
    const was = paper();
    fireEvent.click(inBar("More"));
    fireEvent.click(await screen.findByRole("menuitem", { name: "Show as board" }));
    await waitFor(() => expect(room()).toBe("full"));
    await waitFor(() => expect(bar()).toBeNull());
    expect(paper()).toBe(was);
    // The bar went with the button that was pressed, and the page has the focus: the next key is its own.
    expect(paper()).toHaveFocus();
    fireEvent.keyDown(paper(), { key: "Escape" });
    await waitFor(() => expect(room()).toBe("stone"));
    expect(bar()).not.toBeNull();
    expect(paper()).toBe(was);
  });

  it("is left with ink the drive has not got, and has it when it is opened again", async () => {
    await atBook();
    await openPage();
    drive.offline = true;
    draw(1);
    await waitFor(() => expect(disk().elements).toHaveLength(1));
    fireEvent.click(inBar("Back to list"));
    await waitFor(() => expect(box()).toBeNull());
    expect(screen.queryByRole("alertdialog")).toBeNull();
    expect(strokes()).toHaveLength(0);
    await openPage();
    await waitFor(() => expect(inBar("Back to list")).toBeInTheDocument());
    drive.back();
    await waitFor(() => expect(strokes()).toHaveLength(1), { timeout: 8000 });
  });

  it("asks before it goes with ink that nobody has, and stays when told to", async () => {
    await atBook();
    await openPage();
    drive.offline = true;
    disk().broken = true;
    draw(1);
    await settle(100);
    fireEvent.click(inBar("Back to list"));
    fireEvent.click(await screen.findByRole("button", { name: "Stay" }));
    await settle(100);
    expect(room()).toBe("stone");
    fireEvent.click(inBar("Back to list"));
    fireEvent.click(await screen.findByRole("button", { name: "Leave anyway" }));
    await waitFor(() => expect(box()).toBeNull());
    // Even so it goes as soon as somebody takes it.
    disk().broken = false;
    drive.back();
    await waitFor(() => expect(strokes()).toHaveLength(1), { timeout: 12_000 });
  }, 25_000);
});

describe("the question of a page", () => {
  it.each([
    "on the stone",
    "in full screen",
    "under an answer",
  ])("has the keyboard, and whoever stays is where they were: %s", async (where) => {
    const allowInertFocus = refuseInertFocus();
    try {
      await atBook();
      await openPage();
      lose();
      draw(1);
      await settle(100);
      const found = () =>
        document.querySelector<HTMLElement>("[data-search-answer] [data-row]") as HTMLElement;
      let on = () => inBar("More");
      if (where === "in full screen") {
        fireEvent.click(inBar("Full screen"));
        await waitFor(() => expect(room()).toBe("full"));
      } else if (where === "under an answer") {
        await hide();
        await waitFor(() => expect(found()).not.toBeNull());
        on = found;
      }
      act(() => on().focus());
      expect(on()).toHaveFocus();
      act(() => requestRiverPlace("recordings"));
      const asked = await screen.findByRole("alertdialog", {}, { timeout: 5_000 });
      await waitFor(() =>
        expect(within(asked).getByRole("button", { name: "Stay" })).toHaveFocus(),
      );
      expect(asked.closest("[inert]")).toBeNull();
      fireEvent.keyDown(document.activeElement as Element, { key: "Escape" });
      await waitFor(() => expect(screen.queryByRole("alertdialog")).toBeNull());
      await waitFor(() => expect(on()).toHaveFocus());
      await settle(120);
      expect(on()).toHaveFocus();
    } finally {
      allowInertFocus();
      find();
    }
  }, 30_000);
});

describe("a page beside what else there is", () => {
  it.each([
    "under an answer",
    "beside the map",
  ])("answers no key and takes no paste from nowhere: %s", async (how) => {
    await atBook();
    await openPage();
    draw(1);
    await waitFor(() => expect(strokes()).toHaveLength(1));
    if (how === "under an answer") await hide();
    const picker = vi.spyOn(HTMLInputElement.prototype, "click").mockImplementation(() => {});
    // An answer hides it wherever the pointer is.
    if (how === "under an answer") fireEvent.pointerMove(box() as HTMLElement);
    nowhere(how === "under an answer" ? "file" : "map");
    for (const key of ["i", "0", "Backspace"]) fireEvent.keyDown(document.body, { key });
    fireEvent.keyDown(document.body, { key: "z", ctrlKey: true });
    expect(picker).not.toHaveBeenCalled();
    expect(pasted()).toBe(true);
    await settle(400);
    expect(strokes()).toHaveLength(1);
  }, 20_000);

  it("answers them while the pointer is in the file, on its bar too", async () => {
    await atBook();
    await openPage();
    draw(1);
    await waitFor(() => expect(strokes()).toHaveLength(1));
    nowhere("file");
    expect(pasted()).toBe(false);
    // As in WebKit, where a button that was clicked has no focus.
    fireEvent.pointerMove(bar() as HTMLElement);
    fireEvent.keyDown(document.body, { key: "z", ctrlKey: true });
    await waitFor(() => expect(strokes()).toHaveLength(0));
  }, 20_000);

  it("answers them with the focus on what the frame puts around it, wherever the pointer is", async () => {
    await atBook();
    await openPage();
    draw(1);
    await waitFor(() => expect(strokes()).toHaveLength(1));
    nowhere("map");
    // The frame gives it the focus there when an answer over it went and nothing in it had it before.
    const around = box()?.querySelector<HTMLElement>(".journey-viewer") as HTMLElement;
    act(() => around.focus());
    expect(around).toHaveFocus();
    fireEvent.keyDown(around, { key: "z", ctrlKey: true });
    await waitFor(() => expect(strokes()).toHaveLength(0));
  }, 20_000);

  it("answers them after a finger pressed a button and was lifted, until somebody touches the map", async () => {
    await atBook();
    await openPage();
    draw(1);
    await waitFor(() => expect(strokes()).toHaveLength(1));
    nowhere("map");
    const finger = (name: string, on: Element) => {
      const event = new MouseEvent(name, { bubbles: name !== "pointerleave", cancelable: true });
      Object.defineProperty(event, "pointerType", { value: "touch" });
      act(() => void on.dispatchEvent(event));
    };
    const undo = () => fireEvent.keyDown(document.body, { key: "z", ctrlKey: true });
    finger("pointerdown", inBar("More"));
    finger("pointerup", inBar("More"));
    finger("pointerleave", box() as HTMLElement);
    // Where the button takes no focus, it is nowhere still.
    expect(document.activeElement).toBe(document.body);
    undo();
    await waitFor(() => expect(strokes()).toHaveLength(0));
    fireEvent.keyDown(document.body, { key: "z", ctrlKey: true, shiftKey: true });
    await waitFor(() => expect(strokes()).toHaveLength(1));
    finger("pointerdown", document.querySelector('[data-place="parent"]') as Element);
    undo();
    await settle(400);
    expect(strokes()).toHaveLength(1);
  }, 20_000);

  it("does not take the focus from where somebody went while it opened", async () => {
    await atBook();
    fireEvent.click(row(idOf("north")) as HTMLElement);
    fireEvent.doubleClick(row(idOf("north")) as HTMLElement);
    await waitFor(() => expect(room()).toBe("stone"));
    expect(screen.queryByRole("region", { name: "Writing area" })).toBeNull();
    const search = screen.getByRole("searchbox");
    act(() => search.focus());
    await screen.findByRole("region", { name: "Writing area" }, { timeout: 8000 });
    await settle(100);
    expect(search).toHaveFocus();
  }, 20_000);

  it.each([
    "Open in a window",
    "Reload file",
    "Open Fieldwork in river",
  ])("is asked before this way out, and has its ink afterwards, once: %s", async (name) => {
    await atBook();
    await openPage();
    lose();
    draw(1);
    await settle(100);
    const was = paper();
    if (name.startsWith("Open Field")) {
      fireEvent.contextMenu(screen.getByTestId("journey-viewer-body"));
      fireEvent.click(await screen.findByRole("menuitem", { name: /^Open Fieldwork.* in river/ }));
    } else await more(name);
    const asked = await screen.findByRole("alertdialog");
    expect(document.contains(was)).toBe(true);
    fireEvent.click(within(asked).getByRole("button", { name: "Stay" }));
    await waitFor(() => expect(screen.queryByRole("alertdialog")).toBeNull());
    expect(paper()).toBe(was);
    find();
    await waitFor(() => expect(strokes()).toHaveLength(1), { timeout: 12_000 });
    await settle(500);
    expect(strokes()).toHaveLength(1);
  }, 30_000);

  it.each([
    ["Open in a window", "Back to list"],
    ["Back to list", "Reload file"],
  ])(
    "takes the way that was pressed last, and no other: %s, then %s",
    async (first, last) => {
      const openWindow = vi.fn(async () => {});
      await atBook({ openWindow });
      await openPage();
      const press = async (name: string) =>
        name === "Back to list" ? fireEvent.click(inBar(name)) : more(name);
      lose();
      draw(1);
      await settle(100);
      vi.mocked(filesReadonlyGet).mockClear();
      await press(first);
      // Before the question stands, which covers the bar: it is asked once for both.
      expect(screen.queryByRole("alertdialog")).toBeNull();
      await press(last);
      await settle(100);
      fireEvent.click(await screen.findByRole("button", { name: "Leave anyway" }));
      if (last === "Reload file") {
        await waitFor(() => expect(filesReadonlyGet).toHaveBeenCalled());
        expect(room()).toBe("stone");
      } else {
        await waitFor(() => expect(box()).toBeNull());
        expect(openWindow).not.toHaveBeenCalled();
      }
      find();
    },
    30_000,
  );

  it("goes by those ways without a word when everything is kept", async () => {
    await atBook();
    await openPage();
    vi.mocked(filesReadonlyGet).mockClear();
    await more("Reload file");
    await waitFor(() => expect(filesReadonlyGet).toHaveBeenCalled());
    await screen.findByRole("region", { name: "Writing area" }, { timeout: 8000 });
    expect(screen.queryByRole("alertdialog")).toBeNull();
    await more("Open in a window");
    await waitFor(() => expect(box()).toBeNull());
  }, 20_000);

  it("holds the closing of its window while only that window has the ink, and asks", async () => {
    vi.stubGlobal("__TAURI_INTERNALS__", {});
    vi.mocked(journeyHoldClose).mockClear();
    const closeWindow = vi.fn(async () => {});
    await atBook({ closeWindow }, true, () => {}, true);
    await openPage();
    draw(1);
    await waitFor(() => expect(strokes()).toHaveLength(1));
    // What is kept or on its way needs nobody: the system closes the window.
    expect(journeyHoldClose).not.toHaveBeenCalled();
    lose();
    draw(2);
    await waitFor(() => expect(journeyHoldClose).toHaveBeenCalledWith(expect.any(Function)));
    const close = vi.mocked(journeyHoldClose).mock.lastCall?.[0] as () => void;
    act(() => close());
    fireEvent.click(
      within(await screen.findByRole("alertdialog")).getByRole("button", {
        name: "Stay",
      }),
    );
    // Until the answer is through, another press is one more way out of the same question.
    await settle(0);
    expect(closeWindow).not.toHaveBeenCalled();
    act(() => close());
    fireEvent.click(
      within(await screen.findByRole("alertdialog")).getByRole("button", { name: /^Leave/ }),
    );
    await waitFor(() => expect(closeWindow).toHaveBeenCalledTimes(1));
    find();
    await waitFor(() => expect(vi.mocked(journeyHoldClose).mock.lastCall).toEqual([null]), {
      timeout: 12_000,
    });
  }, 30_000);

  it("does the same in the window of a file alone", async () => {
    vi.stubGlobal("__TAURI_INTERNALS__", {});
    await atBook();
    cleanup();
    vi.mocked(journeyHoldClose).mockClear();
    const onClose = vi.fn();
    const node = { id: `kbn-${idOf("north")}`, title: "North ridge", kind: "Resource", link: "" };
    render(
      <LeafViewer
        standalone
        domain={{ domain: "neuradrive", server: "https://hq.example" } as DomainVm}
        node={node as GraphRiverNodeVm}
        path={[]}
        onClose={onClose}
        onJump={() => {}}
      />,
    );
    await screen.findByRole("region", { name: "Writing area" }, { timeout: 8000 });
    await settle(200);
    expect(journeyHoldClose).not.toHaveBeenCalled();
    lose();
    draw(1);
    await waitFor(() => expect(journeyHoldClose).toHaveBeenCalledWith(expect.any(Function)));
    const close = vi.mocked(journeyHoldClose).mock.lastCall?.[0] as () => void;
    act(() => close());
    const asked = await screen.findByRole("alertdialog");
    expect(onClose).not.toHaveBeenCalled();
    fireEvent.click(within(asked).getByRole("button", { name: "Leave anyway" }));
    await waitFor(() => expect(onClose).toHaveBeenCalledTimes(1));
    find();
  }, 20_000);

  it("gives its place to a new page only when the pen is up, and keeps that stroke", async () => {
    await atBook();
    await openPage();
    await more("New page");
    const was = paper();
    pen("pointerdown", 100, 1);
    pen("pointermove", 140, 1);
    // Long enough for the page to be made and to come to the map.
    await waitFor(() =>
      expect([...drive.files.values()].some(({ path }) => path.includes("Untitled 1"))).toBe(true),
    );
    await settle(3000);
    expect(paper()).toBe(was);
    pen("pointermove", 180, 1);
    pen("pointerup", 180, 0);
    await waitFor(() => expect(bar()).toHaveTextContent("Untitled 1"), { timeout: 8000 });
    await waitFor(() => expect(strokes()).toHaveLength(1), { timeout: 8000 });
    const made = [...drive.files.values()].find(({ path }) => path.includes("Untitled 1"));
    expect(made?.text).not.toContain("<svg ");
  }, 30_000);

  it("keeps the page and the stroke under the pen as the map learns of its file (E03-REQ-01)", async () => {
    let known = false;
    const { transport } = await atBook({
      nodeOfEntry: async (_domain, entry) => (known ? `kbn-${entry}` : null),
    });
    resetRequestedPlaceForTest();
    primaryViewStore.setState({ view: RIVER_VIEW });
    const path = `wiki/notebooks/${book()}/North ridge.page.html`;
    act(() => {
      landOnRiverNodeNow("", {
        open: true,
        bare: { domain: "neuradrive", entryId: idOf("north"), path },
      });
    });
    await waitFor(() => expect(room()).toBe("stone"));
    await screen.findByRole("region", { name: "Writing area" }, { timeout: 8000 });
    await screen.findByRole("button", { name: "Undo" });
    const was = paper();
    const found = () => leafDraftsStore.getState().openLeaf?.found;
    pen("pointerdown", 100, 1);
    pen("pointermove", 140, 1);
    known = true;
    act(() => transport.emit());
    await settle(600);
    // Nothing of the frame changes under the pen.
    expect(found()).toBeUndefined();
    expect(paper()).toBe(was);
    pen("pointermove", 180, 1);
    pen("pointerup", 180, 0);
    await waitFor(() => expect(found()?.place.id).toBe(`kbn-${idOf("north")}`));
    await waitFor(() => expect(strokes()).toHaveLength(1), { timeout: 8000 });
    await settle(200);
    expect(paper()).toBe(was);
    fireEvent.click(inBar("More"));
    expect(await screen.findByRole("menuitem", { name: /^Rename/ })).toBeInTheDocument();
    resetRequestedPlaceForTest();
  }, 30_000);

  it.each<[string, () => unknown]>([
    [
      "a stroke whose ink is on its way",
      () => {
        // The disk is slow, not broken: the page says that it is saving, and not that anything is unsaved.
        drive.offline = true;
        disk().slowMs = 5000;
        draw(1);
      },
    ],
    [
      "a picture that is pasted",
      () => {
        lose();
        nowhere("file");
        pasted();
      },
    ],
    [
      "a picture that is dropped",
      () => {
        lose();
        const files = [new File([new Uint8Array([1, 2, 3])], "map.png", { type: "image/png" })];
        fireEvent.drop(paper(), { dataTransfer: { files, types: ["Files"], getData: () => "" } });
      },
    ],
  ])(
    "is asked again before it goes for %s that came after their yes",
    async (_, change) => {
      await atBook();
      await openPage();
      resetRequestedPlaceForTest();
      primaryViewStore.setState({ view: RIVER_VIEW });
      let made = () => {};
      const making = vi.fn(async () => {
        await new Promise<void>((done) => {
          made = done;
        });
        const path = `wiki/notebooks/${book()}/Lake at noon.page.html`;
        return { file: { domain: "neuradrive", entryId: idOf("lake"), path }, folder: "" };
      });
      act(() => {
        landOnRiverNodeNow("", { open: true, bare: making });
      });
      // Everything is kept: it lets them go without a word.
      await waitFor(() => expect(making).toHaveBeenCalledOnce(), { timeout: 8000 });
      const was = paper();
      act(() => paper().focus());
      change();
      await settle(100);
      await act(async () => made());
      const asked = await screen.findByRole("alertdialog", {}, { timeout: 8000 });
      fireEvent.click(within(asked).getByRole("button", { name: "Stay" }));
      await settle(200);
      expect(paper()).toBe(was);
      disk().slowMs = 0;
      find();
      resetRequestedPlaceForTest();
    },
    40_000,
  );

  it("is a step of Back and Forward where the map has no node for it", async () => {
    await atBook({ nodeOfEntry: async () => null });
    resetRequestedPlaceForTest();
    primaryViewStore.setState({ view: RIVER_VIEW });
    const path = `wiki/notebooks/${book()}/North ridge.page.html`;
    act(() => {
      landOnRiverNodeNow("", {
        open: true,
        bare: { domain: "neuradrive", entryId: idOf("north"), path },
      });
    });
    const isThere = () => screen.findByRole("region", { name: "Writing area" }, { timeout: 8000 });
    await isThere();
    draw(1);
    await waitFor(() => expect(strokes()).toHaveLength(1), { timeout: 8000 });
    fireEvent.click(back());
    await waitFor(() => expect(box()).toBeNull(), { timeout: 8000 });
    await settle(200);
    fireEvent.click(forward());
    await isThere();
    // With what was drawn on it.
    await waitFor(() => expect(strokes()).toHaveLength(1), { timeout: 8000 });
    resetRequestedPlaceForTest();
  }, 40_000);

  it("leaves whoever left it while its new page was made, without a connection too", async () => {
    const { goToView } = await import("@/lib/go-to-view");
    await atBook();
    await openPage();
    vi.mocked(goToView).mockClear();
    drive.offline = true;
    await more("New page");
    await settle(1500);
    fireEvent.click(inBar("Back to list"));
    await waitFor(() => expect(box()).toBeNull());
    await settle(6000);
    expect(goToView).not.toHaveBeenCalled();
    expect(keeperbookStore.getState().page).toBeNull();
    drive.back();
  }, 30_000);

  it("goes from the board to the full room and from there to the stone, by Escape alone", async () => {
    await atBook();
    await openPage();
    const was = paper();
    fireEvent.click(inBar("Full screen"));
    await waitFor(() => expect(room()).toBe("full"));
    await more("Show as board");
    await waitFor(() => expect(bar()).toBeNull());
    const pressEscape = () =>
      fireEvent.keyDown(document.activeElement ?? document.body, { key: "Escape" });
    pressEscape();
    await waitFor(() => expect(bar()).not.toBeNull());
    expect(room()).toBe("full");
    pressEscape();
    await waitFor(() => expect(room()).toBe("stone"));
    expect(paper()).toBe(was);
  }, 20_000);
});
