/**
 * A file the map has no node for, opened as the entry it is in its drive (all-in-river Epic 3, Story 3.1 step 2:
 * E03-REQ-01): where it opens, what is offered, that it is saved, and what becomes of it when its node comes.
 */
import { EditorSelection } from "@codemirror/state";
import { EditorView } from "@codemirror/view";
import {
  act,
  cleanup,
  fireEvent,
  render,
  renderHook,
  screen,
  waitFor,
  within,
} from "@testing-library/react";
import { afterEach, beforeAll, beforeEach, expect, it, vi } from "vitest";
import { resetCoreClientForTest } from "@/lib/core";
import { filesReadonlyGet, filesReadonlyText } from "@/lib/ipc/client";
import { mountedRiver } from "@/lib/links/agent-show-river";
import { nodeLink } from "@/lib/links/keeper-link";
import { landOnRiverNodeNow, resetRequestedPlaceForTest } from "@/lib/places/requested-place";
import { leafDraftsStore, resetLeafDraftsForTest } from "@/lib/stores/leaf-drafts";
import { primaryViewStore, RIVER_VIEW } from "@/lib/stores/primary-view";
import { back, crumbs, forward, goTo, rig, settle, shellWith } from "@/test/river-map-rig";
import { leafEntryId, RIVER_IDS } from "../../../../dev/river-fixture";
import { docFixture, placesFixture, placesPort } from "../../../../dev/river-places-fixture";
import type { RiverTransport } from "../../../../dev/river-transport";
import { LeafViewer } from "../leaf-viewer";
import { FEATURE_STONE, OPEN_FILE } from "../pressed";
import RiverView from "../river-view";
import type { JourneyShell } from "../shell-port";
import { useOpenFile } from "./use-open-file";

vi.mock("@/lib/ipc/client", async (importOriginal) => ({
  ...(await importOriginal<typeof import("@/lib/ipc/client")>()),
  connectionOrigin: vi.fn(async () => null),
  filesReadonlyGet: vi.fn(),
  filesReadonlyText: vi.fn(),
  settingsPublication: vi.fn(async () => null),
}));

/** The file, and the node the map gets for it later. */
const PLAN = { domain: "tgdrive", entryId: "e-plan", path: "wiki/notes/Week plan.md" };
const NODE = "f-notes-0";
const NOTES = nodeLink("tgdrive", RIVER_IDS.notes);

let transport: RiverTransport;
/** Whether the drive's import has made the file's node. */
let hasNode = false;
/** What the drive says to a save. */
let saved: { outcome: string; entry_id?: string };

beforeAll(() => Promise.all([FEATURE_STONE, OPEN_FILE].map((part) => part.load())));
beforeEach(() => {
  hasNode = false;
  saved = { outcome: "accepted" };
  resetRequestedPlaceForTest();
  primaryViewStore.setState({ view: RIVER_VIEW });
  for (const [side, size] of [
    ["clientWidth", 1260],
    ["clientHeight", 910],
  ] as const) {
    vi.spyOn(Element.prototype, side, "get").mockImplementation(function (this: Element) {
      return this.classList.contains("journey-plane") ? size : 0;
    });
  }
  vi.mocked(filesReadonlyGet)
    .mockReset()
    .mockImplementation(async (_domain, id) => ({
      name: id === PLAN.entryId ? "Week plan.md" : `${id}.md`,
      media_type: "text/markdown",
      size_bytes: 12,
      fetched: false,
      drive_id: null,
    }));
  vi.mocked(filesReadonlyText)
    .mockReset()
    .mockImplementation(async (_domain, id) => ({ text: `Text of ${id}.\n`, truncated: false }));
});
afterEach(() => {
  resetRequestedPlaceForTest();
  resetLeafDraftsForTest();
  resetCoreClientForTest();
  vi.restoreAllMocks();
});

const box = () => document.querySelector<HTMLElement>(".journey-file-box");
const viewer = () => screen.queryByTestId("journey-viewer");
const river = () => document.querySelector<HTMLElement>('[data-place="river"]')?.dataset.stone;
const question = () => screen.queryByRole("alertdialog", { name: "Unsaved changes" });
const inBar = (name: string | RegExp) => within(box() as HTMLElement).getByRole("button", { name });
const editor = () =>
  EditorView.findFromDOM(box()?.querySelector(".cm-editor") as HTMLElement) as EditorView;
const write = (text: string) =>
  act(() => editor().dispatch({ changes: { from: editor().state.doc.length, insert: text } }));
const calls = (operation: string) =>
  transport.calls.filter((call) => call.operation === operation).map(({ input }) => input);

async function onTheMap(more: Partial<JourneyShell> = {}) {
  transport = rig({
    answer: (operation) => (operation === "files.put" ? saved : undefined),
  });
  const port = placesPort(placesFixture(0), docFixture(0));
  const shell = {
    ...shellWith(port),
    LeafViewer,
    nodeOfEntry: async (_domain: string, entry: string) =>
      hasNode && entry === PLAN.entryId ? NODE : null,
    ...more,
  };
  const view = render(<RiverView shell={shell} />);
  await screen.findByRole("list", { name: "All drives entries" });
  return view;
}
/** Asks for the plan as whoever names it by its place in the drive does. */
const ask = (folder = "", how: { may?: () => boolean; onMissing?: () => void } = {}) => {
  const onArrive = vi.fn();
  const { may, onMissing } = how;
  act(() => {
    landOnRiverNodeNow(folder, { open: may ?? true, bare: PLAN, onArrive, onMissing });
  });
  return onArrive;
};
const text = async (of: string) => {
  await waitFor(() =>
    expect(box()?.querySelector(".cm-content")).toHaveTextContent(`Text of ${of}.`),
  );
  await settle();
};
/** The import has made the node, and the graph says that it moved. */
const nodeComes = async () => {
  hasNode = true;
  act(() => transport.emit());
  await waitFor(() => expect(leafDraftsStore.getState().openLeaf?.found).toBeDefined());
  await settle();
};
const more = async () => {
  fireEvent.click(inBar("More"));
  const menu = await screen.findByRole("menu");
  const said = menu.textContent ?? "";
  fireEvent.keyDown(menu, { key: "Escape" });
  await waitFor(() => expect(screen.queryByRole("menu")).toBeNull());
  return said;
};

it("opens over the stone they stand on, by its own name, and leads back there", async () => {
  await onTheMap();
  goTo("Messages");
  await screen.findByRole("heading", { name: "Messages" });
  const arrived = ask();
  await text("e-plan");
  expect(arrived).toHaveBeenCalledOnce();
  expect(box()?.dataset.room).toBe("stone");
  expect(box()).toHaveTextContent("Week plan.md");
  // Neither the graph nor the map was asked for what they do not have.
  expect(calls("graph.view_node")).toEqual([]);
  fireEvent.click(inBar("Back to list"));
  await waitFor(() => expect(box()).toBeNull());
  expect(await screen.findByRole("heading", { name: "Messages" })).toBeInTheDocument();
});

it("opens over its folder's stone where the map has that, and Back leads through it", async () => {
  await onTheMap();
  goTo("Messages");
  await screen.findByRole("heading", { name: "Messages" });
  ask(NOTES);
  await text("e-plan");
  expect(river()).toBe(RIVER_IDS.notes);
  fireEvent.click(back());
  await waitFor(() => expect(box()).toBeNull());
  expect(river()).toBe(RIVER_IDS.notes);
  await settle();
  fireEvent.click(back());
  expect(await screen.findByRole("heading", { name: "Messages" })).toBeInTheDocument();
});

it("opens where they stand when its folder is not on the map", async () => {
  await onTheMap();
  const onMissing = vi.fn();
  ask(nodeLink("tgdrive", "nowhere"), { onMissing });
  await text("e-plan");
  expect(onMissing).not.toHaveBeenCalled();
  expect(screen.queryByRole("alert")).toBeNull();
});

it("leaves it to Files where its drive is not on the map", async () => {
  await onTheMap();
  const onMissing = vi.fn();
  act(() => {
    landOnRiverNodeNow("", { open: true, bare: { ...PLAN, domain: "elsewhere" }, onMissing });
  });
  await waitFor(() => expect(onMissing).toHaveBeenCalledOnce());
  expect(box()).toBeNull();
});

it("is saved by its entry, and nothing is said to a node it has not got", async () => {
  await onTheMap();
  ask();
  await text("e-plan");
  write("Mine.");
  expect(box()).toHaveTextContent("Unsaved");
  fireEvent.click(inBar("Save"));
  await waitFor(() => expect(box()).toHaveTextContent("Saved"));
  const [put] = calls("files.put") as { entry: string; content: string }[];
  expect(put.entry).toBe("e-plan");
  expect(atob(put.content)).toBe("Text of e-plan.\nMine.");
  expect(calls("graph.edit")).toEqual([]);
});

it.each([
  ["a picture", "Harbor.png", "image/png", "img"],
  ["a film", "Harbor.mp4", "video/mp4", "video"],
  ["a PDF", "Harbor.pdf", "application/pdf", "embed"],
])("shows %s by its name and its media type", async (_, name, media_type, drawn) => {
  vi.mocked(filesReadonlyGet).mockResolvedValue({
    name,
    media_type,
    size_bytes: 12,
    fetched: false,
    drive_id: null,
  });
  await onTheMap();
  ask();
  // Of no viewer at all it would be `undefined`, which is not `null` either.
  await waitFor(() => expect(viewer()?.querySelector(drawn) ?? null).not.toBeNull());
  expect(viewer()?.querySelector(drawn)?.getAttribute("src")).toContain("e-plan");
  expect(calls("graph.view_node")).toEqual([]);
  expect(vi.mocked(filesReadonlyText)).not.toHaveBeenCalled();
});

it.each([
  ["a picture", "Harbor.png", "image/png", "img"],
  ["a PDF", "Harbor.pdf", "application/pdf", "embed"],
])("is a step of Back and Forward as %s", async (_, name, media_type, drawn) => {
  vi.mocked(filesReadonlyGet).mockImplementation(async (_domain, id) => ({
    name: id === PLAN.entryId ? name : `${id}.md`,
    media_type: id === PLAN.entryId ? media_type : "text/markdown",
    size_bytes: 12,
    fetched: false,
    drive_id: null,
  }));
  const isThere = () =>
    waitFor(() => expect(viewer()?.querySelector(drawn) ?? null).not.toBeNull());
  await onTheMap();
  act(() => {
    landOnRiverNodeNow(nodeLink("tgdrive", "f-notes-1"), { open: true });
  });
  await text(leafEntryId("f-notes-1"));
  ask();
  await isThere();
  await settle();
  fireEvent.click(back());
  await text(leafEntryId("f-notes-1"));
  fireEvent.click(forward());
  await isThere();
  expect(viewer()?.querySelector(drawn)?.getAttribute("src")).toContain("e-plan");
});

it("is opened again by Forward as the entry that a save made of it", async () => {
  await onTheMap();
  ask();
  await text("e-plan");
  write("Mine.");
  saved = { outcome: "recreated", entry_id: "e-plan-2" };
  fireEvent.click(inBar("Save"));
  await waitFor(() => expect(leafDraftsStore.getState().openLeaf?.entryId).toBe("e-plan-2"));
  await settle();
  fireEvent.click(back());
  await waitFor(() => expect(box()).toBeNull());
  await settle();
  fireEvent.click(forward());
  await text("e-plan-2");
});

it("is known by its name in the drive where the read tells nothing of it", async () => {
  vi.mocked(filesReadonlyGet).mockResolvedValue(null as never);
  await onTheMap();
  act(() => {
    landOnRiverNodeNow("", { open: true, bare: { ...PLAN, path: "wiki/Harbor.png" } });
  });
  await waitFor(() => expect(viewer()?.querySelector("img") ?? null).not.toBeNull());
});

it("offers nothing that acts on a node, and no such button that is off", async () => {
  await onTheMap();
  ask();
  await text("e-plan");
  const menu = await more();
  expect(menu).toContain("Reload file");
  expect(menu).not.toMatch(/Rename|Delete|window|Ask about/);
  fireEvent.contextMenu(screen.getByTestId("journey-viewer-body"));
  const own = await screen.findByRole("menu");
  expect(own).toHaveTextContent("Copy keeper link");
  expect(own).not.toHaveTextContent(/Rename|Delete|variant|window/);
});

it("takes its node when that comes: the edit, the cursor and the scroll stay, and the acts are there", async () => {
  await onTheMap();
  ask();
  await text("e-plan");
  write("Mine.");
  const was = { viewer: viewer(), editor: editor(), content: box()?.querySelector(".cm-content") };
  act(() => editor().dispatch({ selection: EditorSelection.range(2, 7) }));
  editor().scrollDOM.scrollTop = 40;
  const reads = vi.mocked(filesReadonlyText).mock.calls.length;
  await nodeComes();
  expect(viewer()).toBe(was.viewer);
  expect(editor()).toBe(was.editor);
  expect(box()?.querySelector(".cm-content")).toBe(was.content);
  expect(editor().state.selection.main).toMatchObject({ from: 2, to: 7 });
  expect(editor().scrollDOM.scrollTop).toBe(40);
  expect(box()).toHaveTextContent("Mine.");
  expect(box()).toHaveTextContent("Unsaved");
  expect(question()).toBeNull();
  // Looked at again as at any change of the graph, and not opened anew.
  expect(vi.mocked(filesReadonlyText).mock.calls.length - reads).toBeLessThanOrEqual(1);
  expect(await more()).toMatch(/Rename….*Delete…/);
  // A save tells the node what the text says from here on.
  fireEvent.click(inBar("Save"));
  await waitFor(() =>
    expect(calls("graph.edit")).toMatchObject([
      { edit: { kind: "sync_document", node_id: NODE, before: "Text of e-plan.\n" } },
    ]),
  );
});

it("is one file with its node: neither a link nor the walk opens a second one", async () => {
  await onTheMap();
  ask(NOTES);
  await text("e-plan");
  await nodeComes();
  write("Mine.");
  const was = editor();
  const onArrive = vi.fn();
  act(() => {
    landOnRiverNodeNow(nodeLink("tgdrive", NODE), { open: true, onArrive });
  });
  await waitFor(() => expect(onArrive).toHaveBeenCalledOnce());
  await settle();
  expect(question()).toBeNull();
  expect(editor()).toBe(was);
  expect(box()).toHaveTextContent("Mine.");
});

it("stays as it is when it is asked for again, also from under an answer", async () => {
  await onTheMap();
  ask();
  await text("e-plan");
  write("Mine.");
  const was = editor();
  const again = ask();
  await waitFor(() => expect(again).toHaveBeenCalledOnce());
  expect(editor()).toBe(was);

  const search = screen.getByRole("searchbox");
  fireEvent.focus(search);
  fireEvent.change(search, { target: { value: "Harbor" } });
  await waitFor(() => expect(document.querySelector("[data-search-answer]")).not.toBeNull());
  fireEvent.blur(search);
  await waitFor(() => expect(box()).toHaveAttribute("inert"));
  await settle();
  const over = ask();
  await waitFor(() => expect(over).toHaveBeenCalledOnce());
  await waitFor(() => expect(box()).not.toHaveAttribute("inert"));
  expect(document.querySelector("[data-search-answer]")).not.toBeNull();
  expect(question()).toBeNull();
  expect(editor()).toBe(was);
  expect(box()).toHaveTextContent("Mine.");
});

it.each<[string, (search: HTMLElement) => unknown]>([
  ["the bar holds the words back until they pause", () => {}],
  [
    "the bar has handed them on as the focus left it",
    (search) => {
      const elsewhere = screen.getByRole("button", { name: "Options" });
      fireEvent.blur(search, { relatedTarget: elsewhere });
    },
  ],
  ["the answer is on its way", () => waitFor(() => expect(calls("graph.search")).not.toEqual([]))],
])("lies under no answer that comes later: %s", async (_, until) => {
  await onTheMap();
  const call = transport.call.bind(transport);
  let answers = () => {};
  const held = new Promise<void>((done) => {
    answers = done;
  });
  vi.spyOn(transport, "call").mockImplementation(async (operation, ...rest) => {
    const answer = await call(operation, ...rest);
    if (operation === "graph.search") await held;
    return answer;
  });
  const search = screen.getByRole("searchbox");
  fireEvent.focus(search);
  fireEvent.change(search, { target: { value: "Winter" } });
  await until(search);
  ask();
  await text("e-plan");
  answers();
  // Longer than the bar and the search wait for a pause together.
  await settle(1000);
  expect(box()).not.toHaveAttribute("inert");
  expect(document.querySelector("[data-search-answer]")).toBeNull();
});

it("keeps its conversation by an id, not by where it lies, and by its node once it has one", async () => {
  const seen: { openAs?: string; keptAs?: string }[] = [];
  const FileWorkspace: JourneyShell["FileWorkspace"] = ({ children, openAs, keptAs }) => {
    seen.push({ openAs, keptAs });
    return children({});
  };
  await onTheMap({ FileWorkspace });
  ask();
  await text("e-plan");
  const openAs = "entry tgdrive e-plan";
  expect(seen.pop()).toEqual({ openAs, keptAs: openAs });
  await nodeComes();
  expect(seen.pop()).toEqual({ openAs, keptAs: nodeLink("tgdrive", NODE) });
});

it("tells by what other names a file's conversation may have been kept before it had its node", async () => {
  const noteAt = vi.fn(async () => ({ vaultId: "v1", noteId: "n1" }));
  let before: (() => Promise<readonly string[]>) | undefined;
  const FileWorkspace: JourneyShell["FileWorkspace"] = ({ children, keptBefore }) => {
    before = keptBefore;
    return children({});
  };
  const notes = { noteAt } as unknown as JourneyShell["notes"];
  await onTheMap({ FileWorkspace, notes });
  act(() => {
    landOnRiverNodeNow(nodeLink("tgdrive", "f-notes-1"), { open: true });
  });
  await text(leafEntryId("f-notes-1"));
  expect(await before?.()).toEqual([`entry tgdrive ${leafEntryId("f-notes-1")}`, "note v1 n1"]);
  expect(noteAt).toHaveBeenCalledExactlyOnceWith("tgdrive", expect.stringMatching(/\.md$/));
});

it("steps between files of both kinds by Back and Forward", async () => {
  await onTheMap();
  act(() => {
    landOnRiverNodeNow(nodeLink("tgdrive", "f-notes-1"), { open: true });
  });
  await text(leafEntryId("f-notes-1"));
  ask();
  await text("e-plan");
  fireEvent.click(back());
  await text(leafEntryId("f-notes-1"));
  fireEvent.click(forward());
  await text("e-plan");
  // Its node came while it was closed: opened by the step, it is found for it at once.
  fireEvent.click(back());
  await text(leafEntryId("f-notes-1"));
  hasNode = true;
  fireEvent.click(forward());
  await text("e-plan");
  await waitFor(() => expect(leafDraftsStore.getState().openLeaf?.found).toBeDefined());
  expect(crumbs().length).toBeGreaterThan(0);
});

it("asks before it is left with unsaved text, and a way back that is refused leaves it", async () => {
  await onTheMap();
  ask();
  await text("e-plan");
  write("Mine.");
  fireEvent.click(back());
  await waitFor(() => expect(question()).not.toBeNull());
  fireEvent.click(screen.getByRole("button", { name: "Keep editing" }));
  await settle();
  expect(box()).toHaveTextContent("Mine.");
});

it("opens again with its unsaved text once the map was taken off the screen", async () => {
  const { unmount } = await onTheMap();
  ask();
  await text("e-plan");
  write("Mine.");
  unmount();
  cleanup();
  await onTheMap();
  await waitFor(() => expect(box()).toHaveTextContent("Mine."));
  expect(box()).toHaveTextContent("Unsaved");
});

it("is open nowhere once the map was taken off the screen with nothing unsaved in it", async () => {
  const { unmount } = await onTheMap();
  ask();
  await text("e-plan");
  unmount();
  primaryViewStore.setState({ view: "files" });
  // A map that comes back under a view of keeper's opens no file by itself.
  expect(leafDraftsStore.getState().openLeaf).not.toBeNull();
  const { result } = renderHook(() => useOpenFile(false));
  expect(result.current.leaf).toBeNull();
  // Files would lead to it else.
  expect(leafDraftsStore.getState().openLeaf).toBeNull();
});

it("is what an agent's Back leads to, and is asked before that leads off it", async () => {
  await onTheMap();
  const before = mountedRiver()?.snapshot();
  ask();
  await text("e-plan");
  const itself = mountedRiver()?.snapshot();
  const go = vi.fn();
  // Known by its entry then and by its node now: the same file still.
  await nodeComes();
  await act(async () => mountedRiver()?.leave(itself, go));
  expect(go).toHaveBeenCalledOnce();
  expect(box()).not.toBeNull();
  write("Mine.");
  await act(async () => mountedRiver()?.leave(before, go));
  await waitFor(() => expect(question()).not.toBeNull());
  expect(go).toHaveBeenCalledOnce();
  fireEvent.click(screen.getByRole("button", { name: "Discard" }));
  await waitFor(() => expect(go).toHaveBeenCalledTimes(2));
  await waitFor(() => expect(box()).toBeNull());
  act(() => mountedRiver()?.restore(itself));
  await text("e-plan");
});

it("moves nobody who may not be moved by the time it would open", async () => {
  await onTheMap();
  const may = vi.fn(() => false);
  const arrived = ask("", { may });
  await waitFor(() => expect(may).toHaveBeenCalled());
  await settle();
  expect(box()).toBeNull();
  expect(arrived).not.toHaveBeenCalled();
});
