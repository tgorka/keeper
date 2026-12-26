/**
 * Keeperbook on the real map (story 3.4): a real page over the fake drive on the writing stone, whose the keys are, what
 * is shown to a room, and what the river draws of notebooks and pages.
 */
import { act, cleanup, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import * as riverParts from "@/components/keeperbook/river/river-parts";
import { type CoreClient, coreClient, resetCoreClientForTest } from "@/lib/core";
import type { DomainVm, GraphRiverNodeVm } from "@/lib/core/gen/operations";
import { filesReadonlyGet, journeyHoldClose } from "@/lib/ipc/client";
import { createPageModel } from "@/lib/keeperbook/page-model";
import { FakeDrive } from "@/lib/keeperbook/session/fake-drive";
import { journalStore } from "@/lib/keeperbook/session/journal-store";
import type { MemoryDisk } from "@/lib/keeperbook/session/memory-store";
import { band, page, words } from "@/lib/keeperbook/session/page-fixture";
import { openedLinkStore } from "@/lib/links/open-link";
import { keeperbookStore } from "@/lib/stores/keeperbook";
import { resetLeafDraftsForTest } from "@/lib/stores/leaf-drafts";
import { rig, settle, shellWith } from "@/test/river-map-rig";
import { entryName, mapStrings, pagesOnTheRiver } from "../../../../dev/keeperbook-river-fixture";
import { growRiver, TEAM_IDS } from "../../../../dev/river-fixture";
import { docFixture, placesFixture, placesPort } from "../../../../dev/river-places-fixture";
import { LeafViewer } from "../leaf-viewer";
import RiverView from "../river-view";
import type { JourneyShell } from "../shell-port";

const at = vi.hoisted(() => ({ drive: null as unknown, writable: true }));
vi.mock("@/lib/crash-report", () => ({ reportFrontendError: vi.fn() }));
vi.mock("@/lib/go-to-view", async (importOriginal) => ({
  ...(await importOriginal<typeof import("@/lib/go-to-view")>()),
  goToView: vi.fn(() => true),
}));
vi.mock("@/lib/ipc/client", async (importOriginal) => {
  const reads = () => (at.drive as FakeDrive).reads;
  return {
    ...(await importOriginal<typeof import("@/lib/ipc/client")>()),
    connectionOrigin: vi.fn(async () => null),
    settingsPublication: vi.fn(async () => null),
    journeyHoldClose: vi.fn(async () => {}),
    filesReadonlyGet: vi.fn(),
    filesReadonlyText: (domain: string, id: string) => reads().text(domain, id),
    filesReadonlyBytes: (domain: string, id: string) => reads().bytes(domain, id),
    filesReadonlyRoots: async () => [
      { domain: "neuradrive", drive: "main", write: { writable: at.writable, reason: null } },
    ],
    hqStatusSubscribe: vi.fn(async (told: (status: unknown) => void) => {
      told({ databases: [{ name: "neuradrive", state: "connected" }] });
      return "status";
    }),
    hqStatusUnsubscribe: vi.fn(async () => {}),
  };
});
vi.mock("@/lib/keeperbook/session/journal-store", async (importOriginal) => {
  const { MemoryDisk, MemoryLocks } = await import("@/lib/keeperbook/session/memory-store");
  const [disk, locks] = [new MemoryDisk(), new MemoryLocks()];
  return {
    ...(await importOriginal<typeof import("@/lib/keeperbook/session/journal-store")>()),
    journalStore: () => disk,
    journalLocks: () => locks,
  };
});
// Pictures need a canvas; their own tests have one.
vi.mock("@/lib/keeperbook/thumbnail", async (importOriginal) => ({
  ...(await importOriginal<typeof import("@/lib/keeperbook/thumbnail")>()),
  pageThumbnail: async () => null,
}));

let drive: FakeDrive;
const disk = () => journalStore() as MemoryDisk;
/** The window has one shelf for all tests, and it asks whoever answers now. */
let answers: CoreClient;
const client = {
  call: (...asked: Parameters<CoreClient["call"]>) => answers.call(...asked),
  watch: (...asked: Parameters<CoreClient["watch"]>) => answers.watch(...asked),
} as CoreClient;

beforeEach(() => {
  at.writable = true;
  vi.stubGlobal("localStorage", undefined);
  vi.spyOn(Element.prototype, "clientWidth", "get").mockImplementation(function (this: Element) {
    return this.classList.contains("journey-plane") ? 1260 : 532;
  });
  vi.spyOn(Element.prototype, "clientHeight", "get").mockImplementation(function (this: Element) {
    return this.classList.contains("journey-plane") ? 910 : 392;
  });
  // biome-ignore lint/suspicious/noDocumentCookie: forgets what the test before chose
  document.cookie = "keeper_keeperbook_shelves=; max-age=0; path=/";
  keeperbookStore.getState().closePage();
});
afterEach(async () => {
  cleanup();
  const kept = disk();
  kept.broken = false;
  await settle(400);
  for (const all of [kept.headsKept, kept.texts, kept.acts, kept.picturesKept]) all.clear();
  resetLeafDraftsForTest();
  vi.unstubAllGlobals();
  vi.restoreAllMocks();
});

/** A drive of its own for each test: the window's shelf and its open pages know files by their ids. */
let tests = 0;
const book = () => `Fieldwork ${tests}`;
const bookNode = () => `kbn-fieldwork-${tests}`;
const idOf = (name: string) => `${name}-${tests}`;
const file = () => drive.files.get(idOf("north"));
const strokes = () =>
  (drive.live.get(idOf("north"))?.text ?? file()?.text ?? "").match(/<svg /g) ?? [];

/** `also` lays more into the notebook before the map is opened; `own`: the map stands in a window of its own. */
async function atBook(
  more: Partial<JourneyShell> = {},
  fresh = true,
  also = () => {},
  own = false,
) {
  if (fresh) {
    tests += 1;
    drive = new FakeDrive("main");
    at.drive = drive;
    drive.graph = true;
    for (const folder of ["wiki", "wiki/notebooks", `wiki/notebooks/${book()}`])
      drive.folders.add(folder);
    for (const [id, title] of [
      ["north", "North ridge"],
      ["lake", "Lake at noon"],
    ]) {
      drive.file(
        idOf(id),
        `wiki/notebooks/${book()}/${title}.page.html`,
        page([band("b1", words("w1", `About ${title}`)), band("b2"), band("b3")], title),
      );
    }
  }
  if (fresh) also();
  const ask = drive.client.call as (operation: string, input: unknown) => Promise<unknown>;
  let pages: ReturnType<typeof pagesOnTheRiver> | null = null;
  const transport = rig({
    answer: (operation, input) => {
      const { node, target } = (input ?? {}) as { node?: string; target?: { domain?: string } };
      const mine = pages?.call(operation, input, ask);
      if (mine !== undefined) return mine;
      if (target?.domain !== "neuradrive") return undefined;
      if (operation.startsWith("files."))
        return ask(operation, input).then((answer) =>
          operation === "files.ls" ? mapStrings(answer, entryName) : answer,
        );
      // The page's node, also of one that was made here: the graph calls it as it likes.
      const ofPage = [...drive.nodes.values()].some(({ id }) => id === node);
      if (operation === "graph.view_node" && node !== undefined && ofPage)
        return pages?.view(node, viewed(node));
      return undefined;
    },
  });
  answers = coreClient();
  resetCoreClientForTest(client);
  pages = pagesOnTheRiver(drive, () => transport.emit());
  const viewed = (node: string) => ({
    ok: true,
    node: { id: node, title: "", kind: "Resource" },
    parent: { id: bookNode(), title: book(), kind: "Collection" },
    locator: { kind: "internal", management: "drive", locator: null, entry_id: null, format: null },
    properties: [],
    tags: [],
    incoming: [],
    incoming_total: 0,
  });
  vi.mocked(filesReadonlyGet).mockImplementation(async (_domain, id) => ({
    name: drive.files.get(id)?.path.split("/").pop() ?? "",
    media_type: "text/html",
    size_bytes: 10,
    fetched: false,
  }));
  const shell: JourneyShell = {
    ...shellWith(placesPort(placesFixture(0), docFixture(0))),
    LeafViewer,
    keeperbook: riverParts,
    nodeOfEntry: async (_domain, entry) => pages?.nodeOf(entry) ?? null,
    ...more,
  };
  const view = render(
    <RiverView
      shell={shell}
      detached={own}
      focus={{ domain: "neuradrive", node: bookNode(), server: "https://hq.example" }}
    />,
  );
  await screen.findByRole("list", { name: `${book()} entries` });
  await waitFor(() => expect(row(idOf("north"))).not.toBeNull());
  return { ...view, transport };
}
const box = () => document.querySelector<HTMLElement>(".journey-file-box");
const room = () => box()?.dataset.room ?? null;
const bar = () => box()?.querySelector<HTMLElement>(".journey-file-bar") ?? null;
const row = (entry: string) =>
  document.querySelector<HTMLElement>(`.journey-face [data-row="kbn-${entry}"]`);
const paper = () => screen.getByRole("region", { name: "Writing area" });
const inBar = (name: string | RegExp) => within(bar() as HTMLElement).getByRole("button", { name });
const zoom = () => inBar(/^Fit width/).getAttribute("aria-label");
const river = () => document.querySelector<HTMLElement>('[data-place="river"]')?.dataset.stone;

async function openPage(entry = idOf("north")) {
  const one = row(entry) as HTMLElement;
  fireEvent.click(one);
  fireEvent.doubleClick(row(entry) as HTMLElement);
  await waitFor(() => expect(room()).toBe("stone"));
  await screen.findByRole("region", { name: "Writing area" }, { timeout: 8000 });
  await screen.findByRole("button", { name: "Undo" });
}
/** Somebody with a pen, as far as the page's own surface is concerned. */
function pen(name: string, x: number, buttons: number, id = 9) {
  const event = new MouseEvent(name, { bubbles: true, cancelable: true });
  const facts = {
    pointerType: "pen",
    pointerId: id,
    clientX: x,
    clientY: 60,
    pressure: 0.5,
    buttons,
    button: 0,
  };
  for (const [key, value] of Object.entries(facts)) Object.defineProperty(event, key, { value });
  act(() => void paper().dispatchEvent(event));
}
function draw(id: number) {
  pen("pointerdown", 100, 1, id);
  pen("pointermove", 140, 1, id);
  pen("pointermove", 180, 1, id);
  pen("pointerup", 180, 0, id);
}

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

/** The focus is nowhere, and the pointer on the map or in the file. */
function nowhere(where: "map" | "file") {
  const file = box() as HTMLElement;
  if (where === "file") fireEvent.pointerMove(file);
  else fireEvent.pointerLeave(file);
  act(() => (document.activeElement as HTMLElement | null)?.blur());
  expect(document.activeElement).toBe(document.body);
}
/** Whether anybody but the page hears a picture that is pasted. */
function pasted(): boolean {
  const event = new Event("paste", { bubbles: true, cancelable: true });
  const files = [new File([new Uint8Array([1, 2, 3])], "map.png", { type: "image/png" })];
  Object.assign(event, { clipboardData: { files, getData: () => "" } });
  const heard = vi.fn();
  window.addEventListener("paste", heard);
  act(() => void document.body.dispatchEvent(event));
  window.removeEventListener("paste", heard);
  return heard.mock.calls.length > 0;
}
/** An answer of the search stands over the page. */
async function hide() {
  const search = screen.getByRole("searchbox");
  fireEvent.focus(search);
  fireEvent.change(search, { target: { value: "Winter" } });
  await waitFor(() => expect(box()).toHaveAttribute("inert"));
}
const more = async (name: string | RegExp) => {
  fireEvent.click(inBar("More"));
  fireEvent.click(await screen.findByRole("menuitem", { name }));
};
/** No server takes the ink, and this device refuses to keep it. */
const lose = () => {
  drive.offline = true;
  disk().broken = true;
};
const find = () => {
  disk().broken = false;
  drive.back();
};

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
    await settle(100);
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

describe("a notebook on the river", () => {
  it("is a list with its pages marked, the shelf one press away, and stays as it was left", async () => {
    const { unmount } = await atBook();
    expect(row(idOf("north"))).toHaveTextContent("PAGE");
    expect(row(idOf("north"))).toHaveTextContent("Keeperbook page");
    fireEvent.click(await screen.findByRole("button", { name: "Shelf" }));
    const shelf = await screen.findByRole("list", { name: `Pages of ${book()}` });
    expect(within(shelf).getAllByRole("link")).toHaveLength(2);
    unmount();
    await atBookAgain();
    await screen.findByRole("list", { name: `Pages of ${book()}` });
    fireEvent.click(screen.getByRole("button", { name: "List" }));
    await waitFor(() =>
      expect(screen.queryByRole("list", { name: `Pages of ${book()}` })).toBeNull(),
    );
    expect(row(idOf("north"))).not.toBeNull();
  });
  const atBookAgain = async () => {
    await atBook({}, false).catch(() => {});
  };

  it("opens a page from its tile, and leads back to the shelf", async () => {
    await atBook();
    fireEvent.click(await screen.findByRole("button", { name: "Shelf" }));
    await screen.findByRole("list", { name: `Pages of ${book()}` });
    fireEvent.click(screen.getByRole("button", { name: "Open North ridge" }));
    await waitFor(() => expect(room()).toBe("stone"));
    await screen.findByRole("region", { name: "Writing area" });
    fireEvent.click(inBar("Back to list"));
    await waitFor(() => expect(box()).toBeNull());
    expect(screen.getByRole("list", { name: `Pages of ${book()}` })).toBeInTheDocument();
  });

  it("makes a page and opens it on the stone once the map has it", async () => {
    await atBook();
    fireEvent.click(await screen.findByRole("button", { name: "New page" }));
    await waitFor(() => expect(room()).toBe("stone"), { timeout: 8000 });
    await waitFor(() => expect(bar()).toHaveTextContent("Untitled 1"));
    await screen.findByRole("region", { name: "Writing area" }, { timeout: 8000 });
    expect(keeperbookStore.getState().page).toBeNull();
  });

  it("without a connection it opens the new page in Keeperbook itself, to be written on at once", async () => {
    await atBook();
    const make = await screen.findByRole("button", { name: "New page" });
    drive.offline = true;
    fireEvent.click(make);
    await waitFor(() => expect(keeperbookStore.getState().page?.title).toBe("Untitled 1"), {
      timeout: 20_000,
    });
    const { goToView } = await import("@/lib/go-to-view");
    expect(goToView).toHaveBeenCalledWith("keeperbook");
    drive.back();
  }, 30_000);

  it("has no New page where nobody may write, and makes none anywhere else once the right has gone", async () => {
    await atBook();
    const make = await screen.findByRole("button", { name: "New page" });
    at.writable = false;
    drive.mayWrite = false;
    fireEvent.click(make);
    expect(await screen.findByRole("alert")).toHaveTextContent("You can only read this notebook.");
    expect(disk().headsKept.size).toBe(0);
    expect(room()).toBeNull();
    cleanup();
    await atBook();
    await screen.findByRole("button", { name: "Shelf" });
    expect(screen.queryByRole("button", { name: "New page" })).toBeNull();
  });

  it.each([
    "with a connection",
    "without one",
  ])("leaves whoever walked on where they are while the page is made, %s", async (how) => {
    const { goToView } = await import("@/lib/go-to-view");
    await atBook();
    const make = await screen.findByRole("button", { name: "New page" });
    const made = how === "without one" ? () => {} : drive.hold("files.put");
    drive.offline = how === "without one";
    vi.mocked(goToView).mockClear();
    fireEvent.click(make);
    await settle(300);
    fireEvent.click(document.querySelector('[data-place="parent"] [data-stone-button]') as Element);
    await waitFor(() => expect(river()).toBe("kbn"));
    made();
    await settle(5500);
    expect(room()).toBeNull();
    expect(river()).toBe("kbn");
    expect(goToView).not.toHaveBeenCalled();
    expect(keeperbookStore.getState().page).toBeNull();
    drive.back();
  }, 30_000);

  it("leaves the page they opened meanwhile, too", async () => {
    await atBook();
    const make = await screen.findByRole("button", { name: "New page" });
    const made = drive.hold("files.put");
    fireEvent.click(make);
    await settle(300);
    await openPage(idOf("lake"));
    made();
    await settle(3000);
    expect(bar()).toHaveTextContent("Lake at noon");
  }, 30_000);

  it("shows the newest pages first though the map has read only some of its rows", async () => {
    await atBook({}, true, () => {
      for (let i = 0; i < 130; i += 1) {
        const name = `Page ${String(i).padStart(3, "0")}`;
        drive.file(
          idOf(`p${i}`),
          `wiki/notebooks/${book()}/${name}.page.html`,
          page([band(`q${i}`)], name),
        );
      }
    });
    fireEvent.click(await screen.findByRole("button", { name: "Shelf" }));
    await screen.findByRole("list", { name: `Pages of ${book()}` });
    const titles = () => [...document.querySelectorAll(".kb-tile-title")].map((o) => o.textContent);
    expect(document.querySelector("[data-tile]")).toHaveAttribute("data-row");
    const before = titles().slice(0, 4);
    fireEvent.click(screen.getByRole("button", { name: "Show more files" }));
    await settle(500);
    expect(titles().slice(0, 4)).toEqual(before);
  }, 30_000);

  it("opens the second version of a page in Keeperbook itself, where it needs no node", async () => {
    const { goToView } = await import("@/lib/go-to-view");
    vi.mocked(goToView).mockClear();
    await atBook({}, true, () => {
      drive.file(
        idOf("copy"),
        `wiki/notebooks/${book()}/Lake at noon.page.sync-conflict-20261225-101112-t.html`,
        page([band("z1")], "Lake at noon"),
      );
    });
    fireEvent.click(await screen.findByRole("button", { name: "Shelf" }));
    const shelf = await screen.findByRole("list", { name: `Pages of ${book()}` });
    fireEvent.click(within(shelf).getByRole("link", { name: /Second version/ }));
    await waitFor(() => expect(keeperbookStore.getState().page?.entryId).toBe(idOf("copy")));
    expect(goToView).toHaveBeenCalledWith("keeperbook");
  });

  it.each(["List", "Shelf"])("gives the focus to the page a link leads to: %s", async (view) => {
    await atBook();
    if (view === "Shelf") {
      fireEvent.click(await screen.findByRole("button", { name: "Shelf" }));
      await screen.findByRole("list", { name: `Pages of ${book()}` });
    }
    const node = `kbn-${idOf("north")}`;
    const focus = { kind: "node", domain: "neuradrive", server: "https://hq.example", node };
    act(() =>
      openedLinkStore
        .getState()
        .keep({ kind: "view", view: "journey", focus } as Parameters<
          ReturnType<typeof openedLinkStore.getState>["keep"]
        >[0]),
    );
    await waitFor(() => expect(document.activeElement).toHaveAttribute("data-row", node));
  });

  it("other folders have no such bar, and neither has a map whose shell brings no Keeperbook", async () => {
    await atBook({ keeperbook: undefined });
    await settle(200);
    expect(screen.queryByRole("button", { name: "New page" })).toBeNull();
    // The mark is the river's own, and the page opens all the same.
    expect(row(idOf("north"))).toHaveTextContent("PAGE");
    cleanup();
    await atBook();
    await screen.findByRole("button", { name: "New page" });
    fireEvent.click(document.querySelector('[data-place="parent"] [data-stone-button]') as Element);
    await waitFor(() => expect(river()).toBe("kbn"));
    await settle(200);
    expect(screen.queryByRole("button", { name: "New page" })).toBeNull();
    fireEvent.click(document.querySelector('[data-place="parent"] [data-stone-button]') as Element);
    await waitFor(() => expect(river()).toBe(TEAM_IDS.wiki));
  });

  it("calls a page by its title in the list, also where the map still knows its file's name", async () => {
    const { transport } = await atBook();
    const id = `old-${tests}`;
    growRiver.file(bookNode(), `kbn-${id}`, "Harbour walk.page.html", "2026-09-01", {
      extension: "html",
    });
    act(() => transport.emit());
    const old = await waitFor(() => {
      expect(row(id)).not.toBeNull();
      return row(id) as HTMLElement;
    });
    expect(old.querySelector(".journey-face-name")).toHaveTextContent(/^Harbour walk$/);
    expect(old).toHaveTextContent("PAGE");
  });

  it("shows a page's top on the preview stone, and its paper in the Inspector", async () => {
    await atBook();
    fireEvent.click(row(idOf("north")) as HTMLElement);
    const preview = await waitFor(() => {
      const stone = document.querySelector<HTMLElement>("[data-preview]");
      expect(stone?.querySelector(".kb-preview")).not.toBeNull();
      return stone as HTMLElement;
    });
    expect(preview).toHaveTextContent("North ridge");
    expect(preview).toHaveTextContent(/Page/);
    fireEvent.click(within(preview).getByRole("button", { name: "Inspect" }));
    const inspector = await waitFor(() => {
      const found = document.querySelector<HTMLElement>(".journey-water-inspector");
      expect(found).toHaveTextContent("PaperRuled");
      return found as HTMLElement;
    });
    expect(inspector).toHaveTextContent("Keeperbook page");
    expect(inspector).toHaveTextContent("PicturesNone");
  });
});
