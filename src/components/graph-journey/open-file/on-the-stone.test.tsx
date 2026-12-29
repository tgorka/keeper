/**
 * An open file on the real map (D-115): its two rooms with one viewer, whose the keys are, what is asked
 * before it goes, its place in the walk, and the conversation beside it.
 */
import { EditorView } from "@codemirror/view";
import { clearMocks, mockIPC } from "@tauri-apps/api/mocks";
import { act, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { useEffect, useRef, useState, useSyncExternalStore } from "react";
import { createPortal } from "react-dom";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { RiverTalkProps } from "@/components/workspace/river-talk";
import { resetCoreClientForTest } from "@/lib/core";
import { filesReadonlyGet, filesReadonlyText } from "@/lib/ipc/client";
import { giveFocusBack } from "@/lib/places/question-focus";
import { requestedPlaceStore, requestRiverPlace } from "@/lib/places/requested-place";
import { resetLeafDraftsForTest } from "@/lib/stores/leaf-drafts";
import { platformStore } from "@/lib/stores/platform";
import type { FileFrame, FileSaid } from "@/lib/viewers/file-frame";
import { refuseInertFocus } from "@/test/inert-focus";
import { itsTurn } from "@/test/letter-turn";
import { back, crumbs, forward, gate, rig, settle, shellWith } from "@/test/river-map-rig";
import { RIVER_DOMAIN, RIVER_IDS, riverLeafText } from "../../../../dev/river-fixture";
import { docFixture, placesFixture, placesPort } from "../../../../dev/river-places-fixture";
import { resetAskAboutForTest } from "../ask-gate";
import { resetAskHandoffForTest } from "../ask-handoff";
import * as driveSave from "../drive-save";
import { LeafViewer, type LeafViewerProps } from "../leaf-viewer";
import type { PlaceVm } from "../places/contract";
import { ASK_HANDOFF, FEATURE_STONE } from "../pressed";
import RiverView from "../river-view";
import type { AboutSectionProps, JourneyShell } from "../shell-port";
import * as frameStoreMod from "./frame-store";
import { OpenFile } from "./open-file";
import { type FileDoor, type OpenLeaf, useOpenFile } from "./use-open-file";

vi.mock("@/lib/ipc/client", async (importOriginal) => ({
  ...(await importOriginal<typeof import("@/lib/ipc/client")>()),
  connectionOrigin: vi.fn(async () => null),
  filesReadonlyGet: vi.fn(),
  filesReadonlyText: vi.fn(),
  settingsPublication: vi.fn(async () => null),
}));

/** Holds the focus the map gives back, as a machine does that is slow to draw it, while `held` is a list. */
const givesBack = vi.hoisted(() => ({ held: null as (() => void)[] | null }));
vi.mock("@/lib/places/question-focus", async (importOriginal) => {
  const real = await importOriginal<typeof import("@/lib/places/question-focus")>();
  return {
    ...real,
    giveFocusBack: (give: () => void) => {
      if (givesBack.held === null) real.giveFocusBack(give);
      else givesBack.held.push(() => real.giveFocusBack(give));
    },
  };
});

const COMPANION: PlaceVm = {
  id: "companion",
  title: "Companion",
  icon: "agent",
  cloth: "jade",
  folders: [],
  reading: { tone: "quiet", text: "All settled" },
  face: { acts: [], rows: [], links: [], empty: "Nothing." },
  ties: [],
};

/** The map's own size, which a test may change: under 940 px it has no writing stone. */
let wide = 1260;
const linux = platformStore.getState().desktop;
beforeEach(() => {
  wide = 1260;
  platformStore.setState({ desktop: { ...linux, chord: "linux" } as typeof linux });
  vi.stubGlobal("localStorage", undefined);
  vi.spyOn(Element.prototype, "clientWidth", "get").mockImplementation(function (this: Element) {
    return this.classList.contains("journey-plane") ? wide : 0;
  });
  vi.spyOn(Element.prototype, "clientHeight", "get").mockImplementation(function (this: Element) {
    return this.classList.contains("journey-plane") ? 910 : 0;
  });
  vi.mocked(filesReadonlyGet).mockReset().mockResolvedValue(undefined);
  vi.mocked(filesReadonlyText)
    .mockReset()
    .mockImplementation(async (_domain, entry) => ({
      text: riverLeafText(entry) ?? "Sample text",
      truncated: false,
    }));
});
afterEach(() => {
  givesBack.held = null;
  platformStore.setState({ desktop: linux });
  resetAskAboutForTest();
  resetAskHandoffForTest();
  resetLeafDraftsForTest();
  resetCoreClientForTest();
  vi.unstubAllGlobals();
  vi.restoreAllMocks();
});

const box = () => document.querySelector<HTMLElement>(".journey-file-box");
const room = () => box()?.dataset.room ?? null;
const viewer = () => document.querySelector<HTMLElement>('[data-testid="journey-viewer"]');
const list = () => document.querySelector<HTMLElement>('[data-place="river"]');
const river = () => list()?.dataset.stone;
const body = () => document.querySelector(".journey-body");
const row = (id: string) =>
  document.querySelector<HTMLElement>(`.journey-face [data-row="${id}"]`) as HTMLElement;
const question = () => screen.queryByRole("alertdialog", { name: "Unsaved changes" });
const WALK = RIVER_IDS.harborWalk;
const LIGHT = RIVER_IDS.winterLight;

async function atYear(more: Partial<JourneyShell> = {}, linkedFiles = false) {
  rig({ linkedFiles });
  const port = placesPort([...placesFixture(0), COMPANION], docFixture(0));
  render(<RiverView shell={{ ...shellWith(port), LeafViewer, ...more }} />);
  await screen.findByRole("list", { name: "All drives entries" });
  for (const id of [RIVER_IDS.notes, RIVER_IDS.journal, RIVER_IDS.y2026]) {
    const stone = await waitFor(() => {
      const el = document.querySelector<HTMLElement>(
        `[data-stone="${id}"] [data-stone-button], .journey-face [data-row="${id}"]`,
      );
      if (el === null) throw new Error(`no way to ${id}`);
      return el;
    });
    if (stone.dataset.row === undefined) fireEvent.click(stone);
    else fireEvent.doubleClick(stone);
    if (river() !== id) fireEvent.keyDown(stone, { key: "Enter" });
    await waitFor(() => expect(river()).toBe(id));
  }
  await screen.findByRole("list", { name: "2026 entries" });
}

async function open(id = WALK) {
  await waitFor(() => expect(row(id)).not.toBeNull());
  row(id).focus();
  fireEvent.click(row(id));
  fireEvent.doubleClick(row(id));
  await waitFor(() => expect(room()).toBe("stone"));
  await waitFor(() => expect(box()?.querySelector(".cm-content")).not.toBeNull());
}

function write(text: string) {
  const view = EditorView.findFromDOM(box()?.querySelector(".cm-editor") as HTMLElement);
  act(() => view?.dispatch({ changes: { from: view.state.doc.length, insert: text } }));
}
const pressEscape = (at: Element | null = viewer()) =>
  fireEvent.keyDown(at as Element, { key: "Escape" });
const inBar = (name: string | RegExp) => within(box() as HTMLElement).getByRole("button", { name });

describe("a file on the writing stone", () => {
  it("lies on the face with the map alive around it, and the list under it out of reach", async () => {
    await atYear();
    await open();
    const { left, top, width } = (box() as HTMLElement).style;
    expect([left, top, width].every((side) => Number.parseFloat(side) > 0)).toBe(true);
    expect(body()).not.toHaveAttribute("inert");
    expect(screen.getByRole("navigation", { name: /River map/ })).toBeInTheDocument();
    expect(list()).toHaveAttribute("inert");
    expect(screen.getByRole("group", { name: "Pinned places" })).toBeInTheDocument();
    expect(document.querySelector('[data-place="parent"]')).not.toBeNull();
    // Its preview is not beside it, and the path ends with it.
    expect(document.querySelector("[data-preview]")).toBeNull();
    expect(crumbs().pop()).toContain("Harbor walk");
    // The head, the path and the foot of a file in the full room are the bar's now.
    expect(inBar("Back to list")).toBeInTheDocument();
    expect(box()).toHaveTextContent("Saved");
    expect(screen.queryByRole("button", { name: "Back to river" })).toBeNull();
  });

  it("goes to the full room and back with the same viewer, its text and its cursor", async () => {
    await atYear();
    await open();
    write("Mine.");
    const was = viewer();
    const text = box()?.querySelector(".cm-content");
    fireEvent.click(inBar("Full screen"));
    await waitFor(() => expect(room()).toBe("full"));
    expect(body()).toHaveAttribute("inert");
    expect(viewer()).toBe(was);
    expect(box()?.querySelector(".cm-content")).toBe(text);
    expect(screen.getByRole("button", { name: "Back to river" })).toBeInTheDocument();
    // Escape leads to the stone it came from, and asks nothing: the file is not left.
    pressEscape();
    await waitFor(() => expect(room()).toBe("stone"));
    expect(question()).toBeNull();
    expect(viewer()).toBe(was);
    expect(box()?.querySelector(".cm-content")).toBe(text);
    expect(text).toHaveTextContent("Mine.");
    expect(box()).toHaveTextContent("Unsaved");
  });

  it("takes the full room when the map becomes too small, and the stone when it is wide again", async () => {
    const watching = new Set<() => void>();
    vi.stubGlobal(
      "ResizeObserver",
      class {
        constructor(private readonly heard: () => void) {}
        observe() {
          watching.add(this.heard);
        }
        unobserve() {}
        disconnect() {
          watching.delete(this.heard);
        }
      },
    );
    const resize = (width: number) =>
      act(() => {
        wide = width;
        for (const heard of [...watching]) {
          // Only the map's own observer reads no entry.
          if (heard.length === 0) heard();
        }
      });
    await atYear();
    await open();
    write("Mine.");
    const was = viewer();
    resize(900);
    await waitFor(() => expect(room()).toBe("full"));
    expect(screen.queryByRole("button", { name: "Back to the stone" })).toBeNull();
    resize(1260);
    await waitFor(() => expect(room()).toBe("stone"));
    expect(viewer()).toBe(was);
    expect(box()).toHaveTextContent("Mine.");
  });

  it("is a step of the walk: closing leads to its row, Forward opens it, Back closes it", async () => {
    await atYear();
    await open();
    pressEscape();
    await waitFor(() => expect(box()).toBeNull());
    expect(list()).not.toHaveAttribute("inert");
    await waitFor(() => expect(document.activeElement).toBe(row(WALK)));
    expect(river()).toBe(RIVER_IDS.y2026);
    fireEvent.click(forward());
    await waitFor(() => expect(room()).toBe("stone"));
    expect(crumbs().pop()).toContain("Harbor walk");
    fireEvent.click(back());
    await waitFor(() => expect(box()).toBeNull());
    expect(river()).toBe(RIVER_IDS.y2026);
  });

  it("goes back to the row of the file, though another was picked when its arrow was pressed", async () => {
    await atYear();
    await waitFor(() => expect(row(LIGHT)).not.toBeNull());
    fireEvent.click(row(LIGHT));
    act(() => row(LIGHT).focus());
    // The arrow takes no focus in a webview: it stays on the row picked before.
    const arrow = row(WALK).closest("[data-index]")?.querySelector(".journey-face-detach");
    fireEvent.click(arrow as Element);
    await waitFor(() => expect(room()).toBe("stone"));
    expect(crumbs().pop()).toContain("Harbor walk");
    pressEscape(box());
    await waitFor(() => expect(box()).toBeNull());
    await waitFor(() => expect(document.activeElement).toBe(row(WALK)));
    expect(row(WALK)).toHaveAttribute("aria-current", "true");
    expect(row(LIGHT)).not.toHaveAttribute("aria-current", "true");
  });

  it("opens a file from Connections and returns to that group and member, with no lines over the file", async () => {
    await atYear({}, true);
    const count = await within(list() as HTMLElement).findByRole("button", {
      name: /links for Harbor walk. Show connections/i,
    });
    fireEvent.click(count);
    const sources = await screen.findByRole("button", { name: "Outgoing Sources. 2" });
    fireEvent.click(sources);
    fireEvent.keyDown(sources, { key: "ArrowDown" });
    fireEvent.keyDown(document.activeElement as HTMLElement, { key: "ArrowDown" });
    expect(document.activeElement).toHaveTextContent("Jetty repairs");
    fireEvent.click(screen.getByRole("button", { name: "Open file" }));
    await waitFor(() => expect(room()).toBe("stone"));
    await waitFor(() =>
      expect(box()?.querySelector(".cm-content")).toHaveTextContent("Harbor walk"),
    );
    expect(document.querySelector(".connections-line, .connections-stone")).toBeNull();
    expect(inBar("Back to connections")).toBeInTheDocument();
    fireEvent.click(back());
    await waitFor(() => expect(document.activeElement).toHaveTextContent("Jetty repairs"));
    expect(document.querySelectorAll(".connections-line")).toHaveLength(2);
    fireEvent.click(forward());
    await waitFor(() => expect(room()).toBe("stone"));
    fireEvent.click(inBar("Back to connections"));
    await waitFor(() => expect(document.activeElement).toHaveTextContent("Jetty repairs"));
    fireEvent.click(back());
    await waitFor(() => expect(row(WALK)).toHaveFocus());
  });

  it("comes back with Back from where the person went", async () => {
    await atYear();
    await open();
    fireEvent.click(
      within(screen.getByRole("group", { name: "Pinned places" })).getAllByRole("button", {
        name: /^Go to /,
      })[1],
    );
    await waitFor(() => expect(box()).toBeNull());
    await settle();
    fireEvent.click(back());
    await waitFor(() => expect(room()).toBe("stone"));
    expect(crumbs().pop()).toContain("Harbor walk");
    expect(river()).toBe(RIVER_IDS.y2026);
  });
});

describe("the way off an open file", () => {
  it("asks nobody who has nothing unsaved", async () => {
    await atYear();
    await open();
    fireEvent.click(document.querySelector('[data-place="parent"] [data-stone-button]') as Element);
    await waitFor(() => expect(river()).toBe(RIVER_IDS.journal));
    expect(question()).toBeNull();
    expect(box()).toBeNull();
  });

  it("asks over unsaved text at a stone, a crumb, a flag and Back, and stays when told to", async () => {
    await atYear();
    await open();
    write("Mine.");
    const ways: [string, () => void][] = [
      [
        "the parent stone",
        () =>
          fireEvent.click(
            document.querySelector('[data-place="parent"] [data-stone-button]') as Element,
          ),
      ],
      [
        "a crumb",
        () =>
          fireEvent.click(
            within(screen.getByRole("navigation", { name: "Breadcrumb" })).getByRole("button", {
              name: "Journal",
            }),
          ),
      ],
      ["Back", () => fireEvent.click(back())],
      [
        "a flag",
        () =>
          fireEvent.click(
            within(screen.getByRole("group", { name: "Pinned places" })).getAllByRole("button", {
              name: /^Go to /,
            })[1],
          ),
      ],
      ["Escape", () => void pressEscape()],
    ];
    for (const [what, go] of ways) {
      go();
      await waitFor(() => expect(question(), what).not.toBeNull());
      fireEvent.click(screen.getByRole("button", { name: "Keep editing" }));
      await settle(20);
      expect(question(), what).toBeNull();
      expect(room(), what).toBe("stone");
      expect(river(), what).toBe(RIVER_IDS.y2026);
      expect(box(), what).toHaveTextContent("Mine.");
    }
  });

  it("says to who asked for a place that the person stayed with the text", async () => {
    await atYear();
    await open();
    write("Mine.");
    act(() => requestRiverPlace("notifications"));
    const { seq } = requestedPlaceStore.getState();
    await waitFor(() => expect(question()).not.toBeNull());
    expect(requestedPlaceStore.getState()).toEqual({ placeId: null, seq });
    fireEvent.click(screen.getByRole("button", { name: "Keep editing" }));
    await waitFor(() => expect(requestedPlaceStore.getState().seq).toBe(seq + 1));
    expect(room()).toBe("stone");
    // Another way pressed while it is asked takes the place of the first, which nobody goes any more.
    act(() => requestRiverPlace("notifications"));
    await waitFor(() => expect(question()).not.toBeNull());
    fireEvent.click(back());
    await waitFor(() => expect(requestedPlaceStore.getState().seq).toBe(seq + 3));
  });

  it("takes the way that was pressed last, once the text is let go", async () => {
    await atYear();
    await open();
    write("Mine.");
    fireEvent.click(back());
    await waitFor(() => expect(question()).not.toBeNull());
    fireEvent.click(document.querySelector('[data-place="parent"] [data-stone-button]') as Element);
    fireEvent.click(screen.getByRole("button", { name: "Discard" }));
    await waitFor(() => expect(river()).toBe(RIVER_IDS.journal));
    expect(box()).toBeNull();
    // Let go is let go: opened again it is the file's own text.
    fireEvent.click(back());
    await waitFor(() => expect(room()).toBe("stone"));
    await waitFor(() => expect(box()?.querySelector(".cm-content")).not.toBeNull());
    expect(box()).not.toHaveTextContent("Mine.");
  });
});

describe("whose the keys are", () => {
  const light = () => document.querySelector(".journey-view")?.getAttribute("data-light");

  it("leaves the map silent while the focus is in the file, and heard from the map", async () => {
    await atYear();
    await open();
    const was = light();
    const inside = viewer() as HTMLElement;
    inside.focus();
    for (const key of ["l", "[", "Home", "i"]) fireEvent.keyDown(inside, { key });
    fireEvent.keyDown(inside, { key: "ArrowLeft", altKey: true });
    await settle();
    expect(light()).toBe(was);
    expect(room()).toBe("stone");
    // The press on the file opened it (D-111), and `i` was the file's.
    expect(document.querySelector(".journey-water-inspector")).not.toBeNull();
    const parent = document.querySelector('[data-place="parent"] [data-stone-button]');
    act(() => (parent as HTMLElement).focus());
    fireEvent.keyDown(parent as Element, { key: "l" });
    await itsTurn();
    expect(light()).not.toBe(was);
  });

  it("is the file's with the pointer in it and the focus nowhere, until somebody goes on by key", async () => {
    await atYear();
    await open();
    act(() => (document.activeElement as HTMLElement).blur());
    fireEvent.pointerMove(viewer() as Element);
    fireEvent.keyDown(document.body, { key: "Home" });
    await settle();
    expect(room()).toBe("stone");
    const parent = document.querySelector('[data-place="parent"] [data-stone-button]');
    act(() => (parent as HTMLElement).focus());
    fireEvent.keyDown(parent as Element, { key: "[" });
    await waitFor(() => expect(box()).toBeNull());
  });

  it("does not take a paste on the file for one on the map", async () => {
    await atYear();
    await open();
    const paste = new Event("paste", { bubbles: true, cancelable: true });
    Object.assign(paste, {
      clipboardData: { files: [], getData: () => "https://harbor.example/berths" },
    });
    act(() => void inBar("More").dispatchEvent(paste));
    await settle();
    expect(paste.defaultPrevented).toBe(false);
    expect(screen.queryByRole("dialog")).toBeNull();
  });
});

describe("an answer over an open file", () => {
  it("stands before it without leaving it, though it is unsaved", async () => {
    await atYear();
    await open();
    write("Mine.");
    const was = viewer();
    const bar = screen.getByRole("searchbox");
    fireEvent.focus(bar);
    fireEvent.change(bar, { target: { value: "Winter" } });
    await waitFor(() => expect(document.querySelector("[data-search-answer]")).not.toBeNull());
    expect(box()).toHaveAttribute("data-hidden");
    expect(box()).toHaveAttribute("inert");
    expect(question()).toBeNull();
    fireEvent.keyDown(bar, { key: "Escape" });
    fireEvent.keyDown(bar, { key: "Escape" });
    fireEvent.click(back());
    await waitFor(() => expect(box()).not.toHaveAttribute("data-hidden"));
    expect(viewer()).toBe(was);
    expect(box()).toHaveTextContent("Mine.");
    expect(question()).toBeNull();
  });

  it("leaves the map to be pressed: a found row, and the cross that brings the file back as it was", async () => {
    await atYear();
    await open();
    const was = viewer();
    /** Pressed as a person does: nothing around it is out of reach. */
    const press = (one: Element | null | undefined) => {
      expect(one).toBeInstanceOf(HTMLElement);
      expect(one?.closest("[inert], [aria-hidden='true']")).toBeNull();
      fireEvent.click(one as HTMLElement);
    };
    const bar = screen.getByRole("searchbox");
    fireEvent.focus(bar);
    fireEvent.change(bar, { target: { value: "Winter" } });
    const answer = () => document.querySelector("[data-search-answer]");
    await waitFor(() => expect(answer()?.querySelector("[data-row]")).toBeTruthy());
    expect(box()).toHaveAttribute("inert");
    const found = answer()?.querySelector<HTMLElement>("[data-row]");
    press(found);
    await waitFor(() =>
      expect(
        answer()?.querySelector(`[data-row="${CSS.escape(found?.dataset.row ?? "")}"]`),
      ).toHaveAttribute("aria-current", "true"),
    );
    press(document.querySelector('[aria-label="Clear search"]'));
    await waitFor(() => expect(answer()).toBeNull());
    // Whoever leaves the bar has the file in its place.
    fireEvent.keyDown(document.activeElement ?? bar, { key: "Escape" });
    await waitFor(() => expect(box()).not.toHaveAttribute("inert"));
    expect(room()).toBe("stone");
    expect(viewer()).toBe(was);
    // The full room covers the map again, as before.
    fireEvent.click(screen.getByRole("button", { name: "Full screen" }));
    await waitFor(() => expect(room()).toBe("full"));
    expect(document.querySelector(".journey-body")).toHaveAttribute("inert");
  });
});

describe("the focus, once the answer over an open file goes", () => {
  const ask = async () => {
    const bar = screen.getByRole("searchbox");
    act(() => bar.focus());
    fireEvent.change(bar, { target: { value: "Winter" } });
    const row = () => document.querySelector<HTMLElement>("[data-search-answer] [data-row]");
    await waitFor(() => expect(row()).toBeTruthy());
    return { bar, row: row() as HTMLElement };
  };
  const pressEscape = () =>
    act(() => void fireEvent.keyDown(document.activeElement as Element, { key: "Escape" }));
  const isBack = () => waitFor(() => expect(box()).not.toHaveAttribute("inert"));

  it("is where it was in the file, out of the answer by Escape", async () => {
    await atYear();
    await open();
    const text = box()?.querySelector<HTMLElement>(".cm-content") as HTMLElement;
    act(() => text.focus());
    const { row } = await ask();
    act(() => row.focus());
    for (let n = 0; n < 3 && box()?.hasAttribute("inert"); n++) pressEscape();
    await isBack();
    await waitFor(() => expect(document.activeElement).toBe(text));
  });

  it("is where it was in the file, out of the emptied bar by Escape", async () => {
    await atYear();
    await open();
    const text = box()?.querySelector<HTMLElement>(".cm-content") as HTMLElement;
    act(() => text.focus());
    await ask();
    fireEvent.click(document.querySelector('[aria-label="Clear search"]') as Element);
    pressEscape();
    await isBack();
    await waitFor(() => expect(document.activeElement).toBe(text));
  });

  it("stays with what took it meanwhile", async () => {
    await atYear();
    await open();
    const { row } = await ask();
    act(() => row.focus());
    const options = screen.getByRole("button", { name: /options/i });
    for (let n = 0; n < 3 && box()?.hasAttribute("inert"); n++) pressEscape();
    act(() => options.focus());
    await isBack();
    await settle();
    expect(document.activeElement).toBe(options);
  });
});

describe("the conversation beside an open file", () => {
  /** Stands for the panel the shell brings: what is put into it lands at once. */
  function Panel({ subject, draft }: RiverTalkProps) {
    const [landed, land] = useState("");
    useEffect(() => {
      if (draft == null) return;
      land(draft.text);
      draft.done(null);
    }, [draft]);
    return (
      <aside aria-label="Conversation">
        about {subject?.title ?? "nothing"} <p>{landed}</p>
      </aside>
    );
  }
  const talk: JourneyShell["talk"] = { panel: async () => Panel, dictates: () => false };
  const fold = () => fireEvent.keyDown(window, { key: "\\", code: "Backslash", altKey: true });

  it("is about the file, and is the only one there", async () => {
    await atYear({ talk });
    await open();
    fold();
    const panel = await screen.findByRole("complementary", { name: "Conversation" });
    expect(panel).toHaveTextContent("about Harbor walk");
    expect(screen.queryByTestId("file-workspace-unfold")).toBeNull();
    expect(document.querySelector('[data-slot="file-workspace-aside"]')).toBeNull();
  });

  it("takes the file's comments while it is open, and leaves them to the companion's window else", async () => {
    let put: LeafViewerProps["onPutCommentsInChat"];
    const Viewer = (props: LeafViewerProps) => {
      put = props.onPutCommentsInChat;
      return <div className="journey-viewer" data-testid="journey-viewer" />;
    };
    await atYear({ talk, LeafViewer: Viewer });
    fireEvent.click(row(WALK));
    fireEvent.doubleClick(row(WALK));
    await waitFor(() => expect(viewer()).not.toBeNull());
    expect(put).toBeUndefined();
    fold();
    const panel = await screen.findByRole("complementary", { name: "Conversation" });
    await waitFor(() => expect(put).toBeDefined());
    let placed: boolean | undefined;
    await act(async () => {
      void put?.("Line 3: which pier?").then((there) => (placed = there));
    });
    await waitFor(() => expect(placed).toBe(true));
    expect(panel).toHaveTextContent("Line 3: which pier?");
    fold();
    await waitFor(() => expect(put).toBeUndefined());
  });
});

describe("what a viewer may ask of its frame", () => {
  /** Stands for a viewer with its own surface, as a handwritten page. */
  function rigged() {
    const held: { frame: FileFrame | null; mounts: number } = { frame: null, mounts: 0 };
    function Stand({ frame, node }: LeafViewerProps) {
      const of = frame as NonNullable<typeof frame>;
      const stand = useSyncExternalStore(of.viewer.subscribe, of.viewer.stand);
      useEffect(() => {
        held.frame = of.viewer;
        held.mounts += 1;
      }, [of]);
      return (
        <div data-testid="journey-viewer" className="journey-viewer" tabIndex={-1}>
          page of {node.title}
          {stand.tools !== null && createPortal(<button type="button">Pen</button>, stand.tools)}
        </div>
      );
    }
    const say = (said: FileSaid | null) => act(() => held.frame?.say(said));
    return { held, say, shell: { LeafViewer: Stand } satisfies Partial<JourneyShell> };
  }
  async function stood(shell: Partial<JourneyShell>, id = WALK) {
    await atYear(shell);
    await waitFor(() => expect(row(id)).not.toBeNull());
    fireEvent.click(row(id));
    fireEvent.doubleClick(row(id));
    await waitFor(() => expect(room()).toBe("stone"));
    await waitFor(() => expect(viewer()).not.toBeNull());
  }

  it("draws what it says in the bar, its tools on the rock, and no bar for a board", async () => {
    const { say, shell } = rigged();
    await stood(shell);
    const undo = vi.fn();
    const hung = vi.fn();
    say({
      title: { text: "North ridge" },
      state: { words: "Saved here", lamp: "live" },
      people: [
        { id: "a", name: "Ada Stone", ink: { light: "red", dark: "pink" } },
        { id: "b", name: "Ben", ink: { light: "red", dark: "pink" } },
      ],
      controls: [
        { id: "undo", label: "Undo", icon: "u", run: undo },
        { id: "paper", label: "Paper", at: "more", opens: "dialog", run: hung },
        {
          id: "pen",
          label: "Pen only",
          at: "more",
          pressed: false,
          hint: "Fingers do nothing.",
          run() {},
        },
      ],
      tools: { edge: "left", label: "Writing tools" },
    });
    expect(screen.getByRole("heading", { name: "North ridge" })).toBeInTheDocument();
    expect(box()).toHaveTextContent("Saved here");
    expect(box()).toHaveTextContent("In this file: Ada Stone, Ben");
    fireEvent.click(inBar("Undo"));
    expect(undo).toHaveBeenCalledOnce();
    const tools = screen.getByRole("group", { name: "Writing tools" });
    expect(within(tools).getByRole("button", { name: "Pen" })).toBeInTheDocument();
    fireEvent.click(inBar("More"));
    // A switch turns and the menu stays; what opens something closes it and hangs from More.
    const pen = screen.getByRole("menuitemcheckbox", { name: "Pen only" });
    expect(pen).toHaveAccessibleDescription("Fingers do nothing.");
    fireEvent.click(pen);
    expect(screen.getByRole("menuitemcheckbox", { name: "Pen only" })).toHaveAttribute(
      "aria-checked",
      "true",
    );
    fireEvent.click(screen.getByRole("menuitem", { name: "Paper" }));
    expect(screen.queryByRole("menu")).toBeNull();
    expect(hung).toHaveBeenCalledWith(inBar("More"));
    // The full room has its bar too, unless it is shown to a room of people.
    fireEvent.click(inBar("Full screen"));
    await waitFor(() => expect(room()).toBe("full"));
    expect(screen.getByRole("heading", { name: "North ridge" })).toBeInTheDocument();
    expect(screen.queryByRole("group", { name: "Writing tools" })).toBeNull();
    say({ bare: true });
    expect(screen.queryByRole("button", { name: "More" })).toBeNull();
  });

  it("changes no room under a pen, and does once it is lifted", async () => {
    const { held, shell } = rigged();
    await stood(shell);
    fireEvent.pointerDown(viewer() as Element);
    act(() => held.frame?.requestRoom("full"));
    expect(room()).toBe("stone");
    fireEvent.pointerUp(window);
    await waitFor(() => expect(room()).toBe("full"));
    expect(held.mounts).toBe(1);
  });

  it("changes none while the viewer is busy either", async () => {
    const { held, say, shell } = rigged();
    await stood(shell);
    say({ busy: true });
    act(() => held.frame?.requestRoom("full"));
    expect(room()).toBe("stone");
    say({ busy: false });
    await waitFor(() => expect(room()).toBe("full"));
  });

  it("waits for its answer at a way out, however long, and stays on a no and on a failure", async () => {
    const { say, shell } = rigged();
    await stood(shell);
    let answer: (may: boolean) => void = () => {};
    const canLeave = vi.fn(() => new Promise<boolean>((done) => (answer = done)));
    say({ canLeave });
    fireEvent.click(back());
    fireEvent.click(back());
    await settle(120);
    expect(canLeave).toHaveBeenCalledOnce();
    expect(room()).toBe("stone");
    await act(async () => answer(false));
    expect(room()).toBe("stone");
    say({ canLeave: () => Promise.reject(new Error("no disk")) });
    pressEscape();
    expect(await screen.findByRole("alert")).toHaveTextContent("could not be left");
    expect(room()).toBe("stone");
    say({ canLeave: async () => true });
    pressEscape();
    await waitFor(() => expect(box()).toBeNull());
  });

  it("leaves Escape to the viewer first", async () => {
    const { shell } = rigged();
    await stood(shell);
    const own = (event: Event) => event.preventDefault();
    viewer()?.addEventListener("keydown", own);
    pressEscape();
    await settle();
    expect(room()).toBe("stone");
    viewer()?.removeEventListener("keydown", own);
    pressEscape();
    await waitFor(() => expect(box()).toBeNull());
  });

  it("puts another file in its place without asking, and Back leads to the first", async () => {
    const { held, say, shell } = rigged();
    const nodeOfEntry = vi.fn(async () => LIGHT);
    await stood({ ...shell, nodeOfEntry });
    const canLeave = vi.fn(async () => false);
    say({ canLeave });
    act(() =>
      held.frame?.openFile({
        server: "s",
        domain: "tgdrive",
        drive: "main",
        entryId: "e-new",
        name: "Winter light",
      }),
    );
    await waitFor(() => expect(viewer()).toHaveTextContent("page of Winter light"));
    expect(nodeOfEntry).toHaveBeenCalledWith("tgdrive", "e-new");
    expect(canLeave).not.toHaveBeenCalled();
    fireEvent.click(back());
    await waitFor(() => expect(viewer()).toHaveTextContent("page of Harbor walk"));
  });
});

describe("a page of Keeperbook", () => {
  it("opens on the stone in its own viewer, never as text", async () => {
    vi.mocked(filesReadonlyGet).mockResolvedValue({
      name: "north-ridge.page.html",
      media_type: "text/html",
      size_bytes: 10,
      fetched: false,
      drive_id: null,
    });
    await atYear();
    await waitFor(() => expect(row(LIGHT)).not.toBeNull());
    fireEvent.click(row(LIGHT));
    fireEvent.doubleClick(row(LIGHT));
    await waitFor(() => expect(room()).toBe("stone"));
    await settle();
    expect(room()).toBe("stone");
    expect(filesReadonlyText).not.toHaveBeenCalled();
    expect(box()?.querySelector(".cm-content")).toBeNull();
    pressEscape();
    await waitFor(() => expect(box()).toBeNull());
  });
});

describe("Alt+1..5 flags across sidebar, open files, dialogs, and covered shells (B2)", () => {
  const pressFlag = (target: Element | Document | Window, digit: "1" | "2" | "3" = "2") =>
    fireEvent.keyDown(target, { key: digit, code: `Digit${digit}`, altKey: true });

  it("fires Alt+1..5 strictly once from a sidebar/banner button while blocking non-flag place keys", async () => {
    const pressSpy = vi.fn();
    rig({});
    const places = placesFixture(0).map((place) =>
      place.id === "messages"
        ? { ...place, reading: { ...place.reading, press: pressSpy } }
        : place,
    );
    const port = placesPort(places, docFixture(0));
    render(
      <>
        <aside>
          <button type="button">Sidebar Chats</button>
        </aside>
        <RiverView shell={{ ...shellWith(port), LeafViewer }} />
      </>,
    );
    await screen.findByRole("list", { name: "All drives entries" });

    // Navigate into a folder first so Home / [ / Alt+Left would visibly move if unblocked.
    const notesStone = await waitFor(() => {
      const el = document.querySelector<HTMLElement>(
        `[data-stone="${RIVER_IDS.notes}"] [data-stone-button]`,
      );
      if (el === null) throw new Error("expected notes stone");
      return el;
    });
    fireEvent.click(notesStone);
    await waitFor(() => expect(river()).toBe(RIVER_IDS.notes));

    const sidebarButton = screen.getByRole("button", { name: "Sidebar Chats" });
    sidebarButton.focus();

    // Non-flag place keys must stay blocked while focus is on sidebar chrome.
    for (const key of ["Home", "[", "]", "p"]) {
      fireEvent.keyDown(sidebarButton, { key });
    }
    fireEvent.keyDown(sidebarButton, { key: "ArrowLeft", altKey: true });
    fireEvent.keyDown(sidebarButton, { key: "ArrowRight", altKey: true });
    await settle();
    expect(river()).toBe(RIVER_IDS.notes);

    // Alt+2 from sidebar fires the flag strictly once (capture stopPropagation prevents double fire).
    pressFlag(sidebarButton, "2");
    expect(pressSpy).toHaveBeenCalledTimes(1);
  });

  it("fires Alt+1..5 from a non-editing open file on the stone and in full screen through file.leave", async () => {
    await atYear();
    await open();
    expect(room()).toBe("stone");

    // Clean file on the stone, focus on non-editing bar button -> Alt+2 leaves file and opens Messages.
    const fullBtn = inBar("Full screen");
    fullBtn.focus();
    pressFlag(fullBtn, "2");
    await waitFor(() => expect(box()).toBeNull());
    await screen.findByRole("heading", { name: "Messages" });

    // Reopen Harbor walk, switch to full screen (file.covers === true), edit to make it dirty:
    // Alt+2 routes through file.leave and prompts for unsaved changes instead of dropping edits.
    fireEvent.click(back());
    await waitFor(() => expect(room()).toBe("stone"));
    fireEvent.click(inBar("Full screen"));
    await waitFor(() => expect(room()).toBe("full"));
    write("Unsaved edit.");
    // Blur editor onto a non-typing header button in full screen.
    const backBtn = screen.getByRole("button", { name: "Back to the stone" });
    backBtn.focus();
    pressFlag(backBtn, "2");
    await waitFor(() => expect(question()).not.toBeNull());
    // While the alertdialog is open, another Alt+2 is blocked by the modal guard.
    pressFlag(backBtn, "2");
    expect(question()).not.toBeNull();
  });

  it("blocks Alt+1..5 while typing, under DOM dialogs, and when shell.useCovered is true", async () => {
    let isCovered = false;
    const listeners = new Set<() => void>();
    const setCovered = (next: boolean) => {
      isCovered = next;
      for (const fn of listeners) fn();
    };
    const useCovered = () =>
      useSyncExternalStore(
        (fn) => {
          listeners.add(fn);
          return () => listeners.delete(fn);
        },
        () => isCovered,
      );

    const pressSpy = vi.fn();
    rig({});
    const places = placesFixture(0).map((place) =>
      place.id === "messages"
        ? { ...place, reading: { ...place.reading, press: pressSpy } }
        : place,
    );
    const port = placesPort(places, docFixture(0));
    render(
      <>
        <input aria-label="External input" />
        <button type="button">External button</button>
        <RiverView shell={{ ...shellWith(port), LeafViewer, useCovered }} />
      </>,
    );
    await screen.findByRole("list", { name: "All drives entries" });

    // 1. Typing in an input blocks Alt+2.
    const input = screen.getByLabelText("External input");
    input.focus();
    pressFlag(input, "2");
    expect(pressSpy).not.toHaveBeenCalled();

    // 2. A DOM dialog blocks Alt+2 even when focus is on a non-typing button.
    const dialog = document.createElement("div");
    dialog.setAttribute("role", "dialog");
    document.body.append(dialog);
    const externalBtn = screen.getByRole("button", { name: "External button" });
    externalBtn.focus();
    pressFlag(externalBtn, "2");
    expect(pressSpy).not.toHaveBeenCalled();
    dialog.remove();

    // 3. shell.useCovered === true blocks Alt+2.
    act(() => setCovered(true));
    pressFlag(externalBtn, "2");
    expect(pressSpy).not.toHaveBeenCalled();

    // Once uncovered with no dialog and non-typing focus, Alt+2 fires cleanly.
    act(() => setCovered(false));
    pressFlag(externalBtn, "2");
    expect(pressSpy).toHaveBeenCalledTimes(1);
  });
});

describe("Ask about an open file & dirty-file leave guard (story 3.4)", () => {
  it("runs dirty-file leave guard BEFORE native IPC, consumes approval once on conversation stone, and lets Alt+A work on non-editing open files", async () => {
    await ASK_HANDOFF.load();
    vi.spyOn(document, "hasFocus").mockReturnValue(true);
    const ask = vi.fn(async (_subject, opts?: { actionId?: number }) => {
      requestRiverPlace("conversation", { actionId: opts?.actionId });
      return true;
    });
    const conversationPlace: PlaceVm = {
      id: "conversation",
      title: "Conversation",
      icon: "agent",
      cloth: "jade",
      folders: [],
      reading: { tone: "quiet", text: "Ready" },
      face: { acts: [], rows: [], links: [], empty: "Conversation stone" },
      ties: [],
    };
    rig({});
    const port = placesPort([...placesFixture(0), COMPANION, conversationPlace], docFixture(0));
    render(
      <RiverView
        shell={{
          ...shellWith(port),
          LeafViewer,
          conversation: {
            localEnvironment: () => "env-local",
            canChat: () => true,
            linuxShortcuts: () => true,
            openInT3: vi.fn(async () => true),
            ask,
          },
        }}
      />,
    );
    await screen.findByRole("list", { name: "All drives entries" });
    for (const id of [RIVER_IDS.notes, RIVER_IDS.journal, RIVER_IDS.y2026]) {
      const stone = await waitFor(() => {
        const el = document.querySelector<HTMLElement>(
          `[data-stone="${id}"] [data-stone-button], .journey-face [data-row="${id}"]`,
        );
        if (el === null) throw new Error(`no way to ${id}`);
        return el;
      });
      if (stone.dataset.row === undefined) fireEvent.click(stone);
      else fireEvent.doubleClick(stone);
      if (river() !== id) fireEvent.keyDown(stone, { key: "Enter" });
      await waitFor(() => expect(river()).toBe(id));
    }
    await screen.findByRole("list", { name: "2026 entries" });
    await open();

    // 1. Make file dirty -> click "Ask about this file" in FileBar -> Unsaved changes dialog opens BEFORE native IPC!
    write("Unsaved draft text.");
    const askFileBtn = inBar("Ask about this file");
    expect(askFileBtn).toHaveAttribute("aria-keyshortcuts", "Alt+A");
    fireEvent.click(askFileBtn);
    await waitFor(() => expect(question()).not.toBeNull());
    expect(ask).not.toHaveBeenCalled();

    // Refusing (Escape / Stay) keeps viewer & draft untouched with zero IPC.
    fireEvent.keyDown(question() as Element, { key: "Escape" });
    await waitFor(() => expect(question()).toBeNull());
    expect(ask).not.toHaveBeenCalled();
    expect(box()?.querySelector(".cm-content")).toHaveTextContent("Unsaved draft text.");

    // 2. Non-editing Alt+A on the FileBar button triggers Ask -> Discard approves -> IPC runs once ->
    // goPlace("conversation") consumes that single-use approval with NO second dialog!
    askFileBtn.focus();
    const altA = new KeyboardEvent("keydown", {
      key: "a",
      code: "KeyA",
      altKey: true,
      bubbles: true,
      cancelable: true,
    });
    askFileBtn.dispatchEvent(altA);
    expect(altA.defaultPrevented).toBe(true);
    await waitFor(() => expect(question()).not.toBeNull());
    expect(ask).not.toHaveBeenCalled();

    fireEvent.click(
      within(question() as HTMLElement).getByRole("button", { name: /Discard|Don't save|Leave/i }),
    );
    await waitFor(() =>
      expect(ask).toHaveBeenCalledWith(
        {
          title: "Harbor walk",
          link: `keeper://d/tgdrive/node/${WALK}`,
        },
        expect.objectContaining({ actionId: expect.any(Number), isCurrent: expect.any(Function) }),
      ),
    );
    await waitFor(() => expect(box()).toBeNull());
    // No second Unsaved changes dialog!
    expect(question()).toBeNull();
  });

  it("begins the conversation after Save & continue too, and not once the person has gone on", async () => {
    await ASK_HANDOFF.load();
    vi.spyOn(document, "hasFocus").mockReturnValue(true);
    let land!: () => void;
    vi.spyOn(driveSave, "saveFileText").mockImplementation(
      async (_client, _domain, entryId) =>
        new Promise((resolve) => {
          land = () => resolve({ outcome: "accepted", sentence: "Saved.", entryId });
        }),
    );
    let current: (() => boolean) | undefined;
    let answer!: (opened: boolean) => void;
    const ask = vi.fn(
      (_subject: unknown, options?: { isCurrent?: () => boolean }) =>
        new Promise<boolean>((resolve) => {
          current = options?.isCurrent;
          answer = resolve;
        }),
    );
    await atYear({
      conversation: {
        localEnvironment: () => "env-local",
        canChat: () => true,
        linuxShortcuts: () => true,
        openInT3: vi.fn(async () => true),
        ask,
      },
    });
    await open();
    const saveAndAsk = async (text: string) => {
      write(text);
      fireEvent.click(inBar("Ask about this file"), { detail: 1 });
      await waitFor(() => expect(question()).not.toBeNull());
      fireEvent.click(
        within(question() as HTMLElement).getByRole("button", { name: "Save & continue" }),
      );
      // Outside `act`, as in a window: the page is drawn only after whoever waits has been told.
      await waitFor(() => expect(land).toBeDefined());
      land();
    };

    await saveAndAsk("Kept.");
    await waitFor(() => expect(ask).toHaveBeenCalledTimes(1));
    expect(question()).toBeNull();
    expect(current?.()).toBe(true);
    // The map gives the focus to its stone; then the person takes it elsewhere.
    fireEvent.click(screen.getByRole("button", { name: /Change light at the house/ }));
    await waitFor(() => expect(document.activeElement).toHaveAttribute("data-stone-button"));
    expect(current?.()).toBe(true);
    act(() =>
      within(box() as HTMLElement)
        .getByRole("button", { name: /Back to/ })
        .focus(),
    );
    expect(current?.()).toBe(false);
    answer(false);
    expect(box()).not.toBeNull();
  });

  it("cancels held-Enter keyboard Ask on focus change from direct FileBar button", async () => {
    await ASK_HANDOFF.load();
    vi.spyOn(document, "hasFocus").mockReturnValue(true);
    let releaseQueued: (() => void) | null = null;
    const afterKeysReleased = vi.fn((run: () => void) => {
      releaseQueued = run;
      return () => {
        if (releaseQueued === run) releaseQueued = null;
      };
    });
    const ask = vi.fn(async () => true);
    rig({});
    const port = placesPort([...placesFixture(0), COMPANION], docFixture(0));
    const renderView = () =>
      render(
        <RiverView
          shell={{
            ...shellWith(port),
            LeafViewer,
            conversation: {
              localEnvironment: () => "env-local",
              canChat: () => true,
              linuxShortcuts: () => true,
              afterKeysReleased,
              openInT3: vi.fn(async () => true),
              ask,
            },
          }}
        />,
      );

    // 1. Direct FileBar button: held Enter + focus shift to Back button cancels before release.
    const view1 = renderView();
    await screen.findByRole("list", { name: "All drives entries" });
    for (const id of [RIVER_IDS.notes, RIVER_IDS.journal, RIVER_IDS.y2026]) {
      const stone = await waitFor(() => {
        const el = document.querySelector<HTMLElement>(
          `[data-stone="${id}"] [data-stone-button], .journey-face [data-row="${id}"]`,
        );
        if (el === null) throw new Error(`no way to ${id}`);
        return el;
      });
      if (stone.dataset.row === undefined) fireEvent.click(stone);
      else fireEvent.doubleClick(stone);
      if (river() !== id) fireEvent.keyDown(stone, { key: "Enter" });
      await waitFor(() => expect(river()).toBe(id));
    }
    await screen.findByRole("list", { name: "2026 entries" });
    await open();

    const askFileBtn = inBar("Ask about this file");
    const backBtn = within(box() as HTMLElement).getByRole("button", { name: /Back to/ });
    askFileBtn.focus();
    fireEvent.click(askFileBtn, { detail: 0 });
    expect(afterKeysReleased).toHaveBeenCalledTimes(1);
    expect(ask).not.toHaveBeenCalled();
    // Focus changes while Enter is still held -> cancels queued release!
    act(() => backBtn.focus());
    act(() => releaseQueued?.());
    await Promise.resolve();
    expect(ask).not.toHaveBeenCalled();

    // Without focus change, releasing Enter dispatches cleanly.
    askFileBtn.focus();
    fireEvent.click(askFileBtn, { detail: 0 });
    act(() => releaseQueued?.());
    await waitFor(() => expect(ask).toHaveBeenCalledTimes(1));
    view1.unmount();
  });

  it("cancels held-Enter keyboard Ask on focus change from More overflow", async () => {
    await ASK_HANDOFF.load();
    vi.spyOn(document, "hasFocus").mockReturnValue(true);
    let releaseQueued: (() => void) | null = null;
    const afterKeysReleased = vi.fn((run: () => void) => {
      releaseQueued = run;
      return () => {
        if (releaseQueued === run) releaseQueued = null;
      };
    });
    const ask = vi.fn(async () => true);
    rig({});
    const port = placesPort([...placesFixture(0), COMPANION], docFixture(0));

    // Narrow stone moves Ask into More overflow: held Enter + focus change ALSO cancels!
    wide = 960;
    const scrollSpy = vi
      .spyOn(Element.prototype, "scrollWidth", "get")
      .mockImplementation(function (this: Element) {
        return this.classList.contains("journey-file-title") ? 900 : 0;
      });
    const clientSpy = vi
      .spyOn(Element.prototype, "clientWidth", "get")
      .mockImplementation(function (this: Element) {
        if (this.classList.contains("journey-plane")) return wide;
        if (this.classList.contains("journey-file-title")) return 100;
        return 0;
      });
    const view2 = render(
      <RiverView
        shell={{
          ...shellWith(port),
          LeafViewer,
          conversation: {
            localEnvironment: () => "env-local",
            canChat: () => true,
            linuxShortcuts: () => true,
            afterKeysReleased,
            openInT3: vi.fn(async () => true),
            ask,
          },
        }}
      />,
    );
    try {
      await screen.findByRole("list", { name: "All drives entries" });
      for (const id of [RIVER_IDS.notes, RIVER_IDS.journal, RIVER_IDS.y2026]) {
        const stone = await waitFor(() => {
          const el = document.querySelector<HTMLElement>(
            `[data-stone="${id}"] [data-stone-button], .journey-face [data-row="${id}"]`,
          );
          if (el === null) throw new Error(`no way to ${id}`);
          return el;
        });
        if (stone.dataset.row === undefined) fireEvent.click(stone);
        else fireEvent.doubleClick(stone);
        if (river() !== id) fireEvent.keyDown(stone, { key: "Enter" });
        await waitFor(() => expect(river()).toBe(id));
      }
      await screen.findByRole("list", { name: "2026 entries" });
      await open();

      const moreBtn = inBar("More");
      fireEvent.click(moreBtn);
      const overflowAsk = await screen.findByRole("menuitem", { name: /Ask about this file/ });
      overflowAsk.focus();
      fireEvent.click(overflowAsk, { detail: 0 });
      expect(afterKeysReleased).toHaveBeenCalledTimes(1);
      // Focus changes to Back while Enter is still held -> cancels queued release!
      const backBtn2 = within(box() as HTMLElement).getByRole("button", { name: /Back to/ });
      act(() => backBtn2.focus());
      act(() => releaseQueued?.());
      await Promise.resolve();
      expect(ask).not.toHaveBeenCalled();

      // Without focus change, releasing Enter dispatches cleanly from More overflow!
      fireEvent.click(moreBtn);
      const overflowAsk2 = await screen.findByRole("menuitem", { name: /Ask about this file/ });
      overflowAsk2.focus();
      fireEvent.click(overflowAsk2, { detail: 0 });
      act(() => releaseQueued?.());
      await waitFor(() => expect(ask).toHaveBeenCalledTimes(1));
    } finally {
      scrollSpy.mockRestore();
      clientSpy.mockRestore();
      view2.unmount();
    }
  });

  it("handles edit-after-approval, interleaved ordinary Companion visit, delayed stone load + rerender with single leave dialog, and refusal followed by manual navigation", async () => {
    await ASK_HANDOFF.load();
    vi.spyOn(document, "hasFocus").mockReturnValue(true);
    const conversationPlace: PlaceVm = {
      id: "conversation",
      title: "Conversation",
      icon: "agent",
      cloth: "jade",
      folders: [],
      reading: { tone: "quiet", text: "Ready" },
      face: { acts: [], rows: [], links: [], empty: "Conversation stone" },
      ties: [],
    };
    let askImpl: NonNullable<NonNullable<JourneyShell["conversation"]>["ask"]> = async () => true;
    const ask = vi.fn((subject, opts) => askImpl(subject, opts));
    rig({});
    const port = placesPort([...placesFixture(0), COMPANION, conversationPlace], docFixture(0));
    render(
      <RiverView
        shell={{
          ...shellWith(port),
          LeafViewer,
          conversation: {
            localEnvironment: () => "env-local",
            canChat: () => true,
            linuxShortcuts: () => true,
            openInT3: vi.fn(async () => true),
            ask,
          },
        }}
      />,
    );
    await screen.findByRole("list", { name: "All drives entries" });
    for (const id of [RIVER_IDS.notes, RIVER_IDS.journal, RIVER_IDS.y2026]) {
      const stone = await waitFor(() => {
        const el = document.querySelector<HTMLElement>(
          `[data-stone="${id}"] [data-stone-button], .journey-face [data-row="${id}"]`,
        );
        if (el === null) throw new Error(`no way to ${id}`);
        return el;
      });
      if (stone.dataset.row === undefined) fireEvent.click(stone);
      else fireEvent.doubleClick(stone);
      if (river() !== id) fireEvent.keyDown(stone, { key: "Enter" });
      await waitFor(() => expect(river()).toBe(id));
    }
    await screen.findByRole("list", { name: "2026 entries" });
    await open();

    // 1. Edit after approval invalidates `isCurrent()` before IPC and preserves dirty edits.
    write("Draft v1.");
    let releaseAsk!: (ok: boolean) => void;
    let capturedIsCurrent: (() => boolean) | undefined;
    askImpl = (_subj, opts) => {
      capturedIsCurrent = opts?.isCurrent;
      return new Promise<boolean>((resolve) => {
        releaseAsk = resolve;
      });
    };
    fireEvent.click(inBar("Ask about this file"), { detail: 1 });
    await waitFor(() => expect(question()).not.toBeNull());
    fireEvent.click(
      within(question() as HTMLElement).getByRole("button", { name: /Discard|Don't save|Leave/i }),
    );
    await waitFor(() => expect(capturedIsCurrent).toBeDefined());
    expect(capturedIsCurrent?.()).toBe(true);
    // User edits the file AFTER leave approval!
    write(" Extra unsaved edit.");
    expect(capturedIsCurrent?.()).toBe(false);
    releaseAsk(false);
    await Promise.resolve();
    expect(box()?.querySelector(".cm-content")).toHaveTextContent("Extra unsaved edit.");

    // 1b. Interleaving an ordinary Companion visit (no actionId) after Ask file-leave approval
    // while Ask is paused MUST request its OWN independent leave dialog and NEVER consume the Ask grant!
    let resolvePausedAsk!: (ok: boolean) => void;
    let pausedAskIsCurrent: (() => boolean) | undefined;
    askImpl = (_subj, opts) => {
      pausedAskIsCurrent = opts?.isCurrent;
      return new Promise<boolean>((resolve) => {
        resolvePausedAsk = resolve;
      });
    };
    fireEvent.click(inBar("Ask about this file"), { detail: 1 });
    await waitFor(() => expect(question()).not.toBeNull());
    fireEvent.click(
      within(question() as HTMLElement).getByRole("button", { name: /Discard|Don't save|Leave/i }),
    );
    await waitFor(() => expect(pausedAskIsCurrent).toBeDefined());
    // The question is gone, and the next time the map is drawn it gives the focus to its stone: the
    // person moved nowhere.
    fireEvent.click(screen.getByRole("button", { name: /Change light at the house/ }));
    await waitFor(() => expect(document.activeElement).toHaveAttribute("data-stone-button"));
    expect(pausedAskIsCurrent?.()).toBe(true);
    // Re-dirty before ordinary visit so an independent leave check MUST prompt!
    write(" Unsaved before ordinary visit.");
    act(() => requestRiverPlace("conversation"));
    await waitFor(() => expect(question()).not.toBeNull());
    expect(pausedAskIsCurrent?.()).toBe(false);
    // Cancel ordinary visit -> source file remains open with edits intact.
    fireEvent.keyDown(question() as Element, { key: "Escape" });
    await waitFor(() => expect(question()).toBeNull());
    expect(box()).not.toBeNull();
    resolvePausedAsk(false);
    await Promise.resolve();

    // 2. Refusal on Ask clears approval so subsequent manual navigation STILL prompts `file.leave`.
    askImpl = async () => false;
    fireEvent.click(inBar("Ask about this file"), { detail: 1 });
    await waitFor(() => expect(question()).not.toBeNull());
    fireEvent.click(
      within(question() as HTMLElement).getByRole("button", { name: /Discard|Don't save|Leave/i }),
    );
    await waitFor(() => expect(question()).toBeNull());
    // Now manually request the conversation stone -> must STILL open leave confirmation!
    act(() => requestRiverPlace("conversation"));
    await waitFor(() => expect(question()).not.toBeNull());
    const held: (() => void)[] = [];
    givesBack.held = held;
    fireEvent.keyDown(question() as Element, { key: "Escape" });
    await waitFor(() => expect(question()).toBeNull());
    await waitFor(() => expect(held).not.toHaveLength(0));
    expect(box()).not.toBeNull();

    // 3. Delayed FEATURE_STONE load + rerender during transition keeps approval alive across its
    // own walk.press() ticket and produces ONLY ONE leave dialog, while an intervening edit
    // during stone load invalidates approval so dirty edits are never silently lost!
    let resolveStoneLoad!: () => void;
    const realFeature = FEATURE_STONE.get();
    const getSpy = vi.spyOn(FEATURE_STONE, "get").mockReturnValue(null);
    const loadSpy = vi.spyOn(FEATURE_STONE, "load").mockImplementation(
      () =>
        new Promise<void>((resolve) => {
          resolveStoneLoad = () => {
            getSpy.mockReturnValue(realFeature);
            resolve();
          };
        }),
    );
    try {
      askImpl = async (_subj, opts) => {
        requestRiverPlace("conversation", { actionId: opts?.actionId });
        return true;
      };
      // 3a. Intervening edit while FEATURE_STONE is loading invalidates approval and re-prompts!
      fireEvent.click(inBar("Ask about this file"), { detail: 1 });
      // Only now the focus comes back that the question closed before this press had: nobody moved, and the
      // Ask goes on.
      givesBack.held = null;
      expect(document.activeElement).toBe(document.body);
      act(() => held[0]());
      expect(document.activeElement).not.toBe(document.body);
      await waitFor(() => expect(question()).not.toBeNull());
      fireEvent.click(
        within(question() as HTMLElement).getByRole("button", {
          name: /Discard|Don't save|Leave/i,
        }),
      );
      await waitFor(() => expect(loadSpy).toHaveBeenCalledTimes(1));
      write(" Edited mid-stone-load!");
      await act(async () => {
        resolveStoneLoad();
        await Promise.resolve();
      });
      await waitFor(() => expect(question()).not.toBeNull());
      fireEvent.keyDown(question() as Element, { key: "Escape" });
      await waitFor(() => expect(question()).toBeNull());
      expect(box()?.querySelector(".cm-content")).toHaveTextContent("Edited mid-stone-load!");

      // 3b. Delayed FEATURE_STONE load + rerender WITHOUT intervening edit -> single leave dialog!
      getSpy.mockReturnValue(null);
      fireEvent.click(inBar("Ask about this file"), { detail: 1 });
      await waitFor(() => expect(question()).not.toBeNull());
      fireEvent.click(
        within(question() as HTMLElement).getByRole("button", {
          name: /Discard|Don't save|Leave/i,
        }),
      );
      await waitFor(() => expect(loadSpy).toHaveBeenCalledTimes(2));
      // Trigger a rerender while FEATURE_STONE is still loading (e.g. light toggle).
      fireEvent.click(screen.getByRole("button", { name: /Change light at the house/ }));
      await act(async () => {
        resolveStoneLoad();
        await Promise.resolve();
      });
      await waitFor(() => expect(box()).toBeNull());
      // ZERO second Unsaved changes dialog!
      expect(question()).toBeNull();
    } finally {
      getSpy.mockRestore();
      loadSpy.mockRestore();
    }
  });

  it("goes on with an Ask pressed before the map gave back the focus of a question just closed, and not once the person has gone on", async () => {
    await ASK_HANDOFF.load();
    vi.spyOn(document, "hasFocus").mockReturnValue(true);
    // The stones are live here, as the file lies under an answer: a browser gives them the focus.
    const allowInertFocus = refuseInertFocus();
    try {
      let releaseKeys: (() => void) | null = null;
      let current: (() => boolean) | undefined;
      const ask = vi.fn(
        (_subject: unknown, options?: { isCurrent?: () => boolean }) =>
          new Promise<boolean>(() => {
            current = options?.isCurrent;
          }),
      );
      await atYear({
        conversation: {
          localEnvironment: () => "env-local",
          canChat: () => true,
          linuxShortcuts: () => true,
          afterKeysReleased: (run) => {
            releaseKeys = run;
            return () => {
              if (releaseKeys === run) releaseKeys = null;
            };
          },
          openInT3: vi.fn(async () => true),
          ask,
        },
      });
      await open();
      write("Mine.");
      const bar = screen.getByRole("searchbox");
      act(() => bar.focus());
      fireEvent.change(bar, { target: { value: "Winter" } });
      const hits = () => [
        ...document.querySelectorAll<HTMLElement>("[data-search-answer] [data-row]"),
      ];
      await waitFor(() => expect(hits().length).toBeGreaterThan(1));
      fireEvent.keyDown(bar, { key: "ArrowDown" });
      const picked = hits()[1].dataset.row as string;
      act(() => hits()[1].focus());
      fireEvent.click(hits()[1]);
      await waitFor(() => expect(hits()[1]).toHaveAttribute("aria-current", "true"));

      // A way off the unsaved text asks first, and the person stays.
      const flag = within(screen.getByRole("group", { name: "Pinned places" })).getAllByRole(
        "button",
        { name: /^Go to / },
      )[1];
      act(() => flag.focus());
      fireEvent.click(flag);
      await waitFor(() => expect(question()).not.toBeNull());
      const held: (() => void)[] = [];
      givesBack.held = held;
      fireEvent.click(
        within(question() as HTMLElement).getByRole("button", { name: "Keep editing" }),
      );
      await waitFor(() => expect(question()).toBeNull());
      await waitFor(() => expect(held).not.toHaveLength(0));
      expect(document.activeElement).toBe(document.body);

      // Pressed with the focus nowhere yet: the Ask is about the row picked, and waits for the keys.
      const altA = new KeyboardEvent("keydown", {
        key: "a",
        code: "KeyA",
        altKey: true,
        bubbles: true,
        cancelable: true,
      });
      document.body.dispatchEvent(altA);
      expect(altA.defaultPrevented).toBe(true);
      expect(releaseKeys).not.toBeNull();
      act(() => held[0]());
      expect([flag, hits()[0]]).toContain(document.activeElement);
      act(() => releaseKeys?.());
      await waitFor(() => expect(ask).toHaveBeenCalledTimes(1));
      expect(ask.mock.calls[0][0]).toMatchObject({ link: `keeper://d/tgdrive/node/${picked}` });
      expect(current?.()).toBe(true);

      // A step of the person's own still takes it back.
      act(() => hits()[1].focus());
      expect(current?.()).toBe(false);
    } finally {
      allowInertFocus();
    }
  });

  it("cancels immediately-approved clean-file Ask when user Tabs away before dispatch, and allows a fresh subsequent Ask", async () => {
    await ASK_HANDOFF.load();
    vi.spyOn(document, "hasFocus").mockReturnValue(true);
    let resolveDeferredAsk!: (ok: boolean) => void;
    let seenIsCurrent: (() => boolean) | undefined;
    let ipcCalls = 0;
    const ask = vi.fn(
      (_subject, opts?: { actionId?: number; isCurrent?: () => boolean }) =>
        new Promise<boolean>((resolve) => {
          seenIsCurrent = opts?.isCurrent;
          resolveDeferredAsk = (ok) => {
            if (opts?.isCurrent?.() === false) {
              resolve(false);
              return;
            }
            ipcCalls += 1;
            resolve(ok);
          };
        }),
    );
    rig({});
    const port = placesPort([...placesFixture(0), COMPANION], docFixture(0));
    render(
      <RiverView
        shell={{
          ...shellWith(port),
          LeafViewer,
          conversation: {
            localEnvironment: () => "env-local",
            canChat: () => true,
            linuxShortcuts: () => true,
            openInT3: vi.fn(async () => true),
            ask,
          },
        }}
      />,
    );
    await screen.findByRole("list", { name: "All drives entries" });
    for (const id of [RIVER_IDS.notes, RIVER_IDS.journal, RIVER_IDS.y2026]) {
      const stone = await waitFor(() => {
        const el = document.querySelector<HTMLElement>(
          `[data-stone="${id}"] [data-stone-button], .journey-face [data-row="${id}"]`,
        );
        if (el === null) throw new Error(`no way to ${id}`);
        return el;
      });
      if (stone.dataset.row === undefined) fireEvent.click(stone);
      else fireEvent.doubleClick(stone);
      if (river() !== id) fireEvent.keyDown(stone, { key: "Enter" });
      await waitFor(() => expect(river()).toBe(id));
    }
    await screen.findByRole("list", { name: "2026 entries" });
    await open();

    // Clean file approves immediately with NO leave modal; Tabbing away to Back MUST invalidate!
    const askFileBtn = inBar("Ask about this file");
    const backBtn = within(box() as HTMLElement).getByRole("button", { name: /Back to/ });
    askFileBtn.focus();
    fireEvent.click(askFileBtn, { detail: 0 });
    await waitFor(() => expect(seenIsCurrent).toBeDefined());
    expect(question()).toBeNull();
    expect(seenIsCurrent?.()).toBe(true);
    act(() => backBtn.focus());
    expect(seenIsCurrent?.()).toBe(false);
    resolveDeferredAsk(true);
    await Promise.resolve();
    expect(ipcCalls).toBe(0);

    // A fresh subsequent Ask succeeds cleanly.
    askFileBtn.focus();
    fireEvent.click(askFileBtn, { detail: 0 });
    await waitFor(() => expect(ask).toHaveBeenCalledTimes(2));
    resolveDeferredAsk(true);
    await waitFor(() => expect(ipcCalls).toBe(1));
  });

  it("keeps source file open on rejected/blurred/invalidated saved-copy navigation through the real OpenFile door and blocks concurrent activations", async () => {
    await ASK_HANDOFF.load();
    vi.spyOn(document, "hasFocus").mockReturnValue(true);
    const beginRef: { current: AboutSectionProps["onBeginActivation"] } = { current: undefined };
    const openSavedRef: { current: AboutSectionProps["onOpenSavedNode"] | null } = {
      current: null,
    };
    const beforeOpenRef: { current: AboutSectionProps["onBeforeOpen"] } = { current: undefined };
    const aboutSection = vi.fn(async () => {
      return function RealDoorSection({
        onBeginActivation,
        onOpenSavedNode,
        onBeforeOpen,
      }: AboutSectionProps) {
        beginRef.current = onBeginActivation;
        openSavedRef.current = onOpenSavedNode;
        beforeOpenRef.current = onBeforeOpen;
        return (
          <section data-testid="real-door-about">
            <button type="button" data-testid="about-saved-trigger">
              Saved copy
            </button>
          </section>
        );
      };
    });
    const linkGate = gate((op) => op === "link.resolve");
    linkGate.rig({ linkedFiles: true });
    let releaseLiveKeys: (() => void) | null = null;
    const port = placesPort([...placesFixture(0), COMPANION], docFixture(0));
    render(
      <RiverView
        shell={{
          ...shellWith(port),
          LeafViewer,
          conversation: {
            localEnvironment: () => "env-local",
            canChat: () => true,
            linuxShortcuts: () => true,
            afterKeysReleased: (run) => {
              releaseLiveKeys = run;
              return () => {
                if (releaseLiveKeys === run) releaseLiveKeys = null;
              };
            },
            openInT3: vi.fn(async () => true),
            aboutSection,
          },
        }}
      />,
    );
    await screen.findByRole("list", { name: "All drives entries" });
    for (const id of [RIVER_IDS.notes, RIVER_IDS.journal, RIVER_IDS.y2026]) {
      const stone = await waitFor(() => {
        const el = document.querySelector<HTMLElement>(
          `[data-stone="${id}"] [data-stone-button], .journey-face [data-row="${id}"]`,
        );
        if (el === null) throw new Error(`no way to ${id}`);
        return el;
      });
      if (stone.dataset.row === undefined) fireEvent.click(stone);
      else fireEvent.doubleClick(stone);
      if (river() !== id) fireEvent.keyDown(stone, { key: "Enter" });
      await waitFor(() => expect(river()).toBe(id));
    }
    await screen.findByRole("list", { name: "2026 entries" });

    // Select Harbor walk to open Inspector + About section, then open Harbor walk on the stone and dirty it.
    fireEvent.click(row(WALK));
    const inspector = await screen.findByRole("complementary", { name: "Inspector" });
    fireEvent.click(within(inspector).getByTestId("inspector-conversations-fact"));
    await screen.findByTestId("real-door-about");
    await open();
    expect(box()?.querySelector(".journey-file-title")).toHaveTextContent("Harbor walk");
    write("Keep me open.");

    const savedTarget = {
      server: RIVER_DOMAIN.server,
      domain: RIVER_DOMAIN.domain,
      nodeId: LIGHT,
    };

    // 1. Invalidate action while dirty-file Unsaved Changes dialog is open, then click Discard:
    // source file MUST REMAIN OPEN, no target opens, second activation cannot enter while pending,
    // and onOpenSavedNode resolves false!
    let valid1 = true;
    const act1 = beginRef.current?.();
    expect(act1).not.toBeNull();
    const pending1 = Promise.resolve(
      openSavedRef.current?.(savedTarget, {
        actionId: act1?.actionId,
        activation: act1 ?? undefined,
        keyboard: true,
        isCurrent: () => valid1,
      }),
    );
    await waitFor(() => expect(question()).not.toBeNull());
    // While modal is pending, a second activation cannot enter!
    const actConcurrent = beginRef.current?.();
    const concurrentResult = await openSavedRef.current?.(savedTarget, {
      actionId: actConcurrent?.actionId,
      activation: actConcurrent ?? undefined,
      keyboard: false,
      isCurrent: () => true,
    });
    expect(concurrentResult).toBe(false);
    // Invalidate action #1 BEFORE user clicks Discard.
    valid1 = false;
    fireEvent.click(
      within(question() as HTMLElement).getByRole("button", { name: /Discard|Don't save|Leave/i }),
    );
    expect(await pending1).toBe(false);
    await waitFor(() => expect(question()).toBeNull());
    // Source file Harbor walk MUST STILL BE OPEN — never closed by a rejected saved-copy open!
    expect(box()).not.toBeNull();
    expect(box()?.querySelector(".journey-file-title")).toHaveTextContent("Harbor walk");

    // 2. Blur window while dirty-file dialog is open -> Discard resolves false and source stays open!
    write("Dirty again.");
    const act2 = beginRef.current?.();
    const pending2 = Promise.resolve(
      openSavedRef.current?.(savedTarget, {
        actionId: act2?.actionId,
        activation: act2 ?? undefined,
        keyboard: false,
        isCurrent: () => true,
      }),
    );
    await waitFor(() => expect(question()).not.toBeNull());
    window.dispatchEvent(new Event("blur"));
    fireEvent.click(
      within(question() as HTMLElement).getByRole("button", { name: /Discard|Don't save|Leave/i }),
    );
    expect(await pending2).toBe(false);
    expect(box()?.querySelector(".journey-file-title")).toHaveTextContent("Harbor walk");

    // 3. Refusing the leave dialog (Escape / Cancel) resolves false and preserves dirty draft!
    write("Keep edits.");
    const act3 = beginRef.current?.();
    const pending3 = Promise.resolve(
      openSavedRef.current?.(savedTarget, {
        actionId: act3?.actionId,
        activation: act3 ?? undefined,
        keyboard: true,
        isCurrent: () => true,
      }),
    );
    await waitFor(() => expect(question()).not.toBeNull());
    fireEvent.keyDown(question() as Element, { key: "Escape" });
    expect(await pending3).toBe(false);
    expect(box()?.querySelector(".cm-content")).toHaveTextContent("Keep edits.");

    // 4. Tabbing away during delayed saved link read AND during live-row key-release wait cancels cleanly!
    const triggerBtn = screen.getByTestId("about-saved-trigger");
    const closeInspBtn = within(inspector).getByRole("button", { name: "Close inspector" });
    linkGate.shut();
    triggerBtn.focus();
    const act4 = beginRef.current?.();
    const pendingTabSaved = Promise.resolve(
      openSavedRef.current?.(savedTarget, {
        actionId: act4?.actionId,
        activation: act4 ?? undefined,
        keyboard: true,
        isCurrent: () => true,
      }),
    );
    await waitFor(() => expect(linkGate.held()).toBe(1));
    act(() => closeInspBtn.focus());
    await linkGate.open();
    expect(await pendingTabSaved).toBe(false);
    expect(box()?.querySelector(".journey-file-title")).toHaveTextContent("Harbor walk");

    triggerBtn.focus();
    const act5 = beginRef.current?.();
    const pendingTabLive = Promise.resolve(
      beforeOpenRef.current?.({
        actionId: act5?.actionId,
        activation: act5 ?? undefined,
        keyboard: true,
        isCurrent: () => true,
      }),
    );
    await waitFor(() => expect(releaseLiveKeys).not.toBeNull());
    act(() => closeInspBtn.focus());
    act(() => releaseLiveKeys?.());
    expect(await pendingTabLive).toBe(false);
    expect(question()).toBeNull();

    // 4b. The map giving the focus back is no step of the person's: the open goes on to its question.
    linkGate.shut();
    triggerBtn.focus();
    const actGiven = beginRef.current?.();
    const pendingGiven = Promise.resolve(
      openSavedRef.current?.(savedTarget, {
        actionId: actGiven?.actionId,
        activation: actGiven ?? undefined,
        keyboard: false,
        isCurrent: () => true,
      }),
    );
    await waitFor(() => expect(linkGate.held()).toBe(1));
    const home = document.querySelector<HTMLElement>('[data-place="river"] [data-stone-button]');
    act(() => giveFocusBack(() => home?.focus()));
    expect(document.activeElement).toBe(home);
    await linkGate.open();
    await waitFor(() => expect(question()).not.toBeNull());
    fireEvent.keyDown(question() as Element, { key: "Escape" });
    expect(await pendingGiven).toBe(false);
    await waitFor(() => expect(question()).toBeNull());
    expect(box()?.querySelector(".journey-file-title")).toHaveTextContent("Harbor walk");

    // 5. Approved happy path: resolves true ONLY after transition commits, with ZERO second leave dialog!
    triggerBtn.focus();
    const act6 = beginRef.current?.();
    const pendingOk = Promise.resolve(
      openSavedRef.current?.(savedTarget, {
        actionId: act6?.actionId,
        activation: act6 ?? undefined,
        keyboard: false,
        isCurrent: () => true,
      }),
    );
    await waitFor(() => expect(question()).not.toBeNull());
    fireEvent.click(
      within(question() as HTMLElement).getByRole("button", { name: /Discard|Don't save|Leave/i }),
    );
    expect(await pendingOk).toBe(true);
    await waitFor(() =>
      expect(box()?.querySelector(".journey-file-title")).toHaveTextContent("Winter light"),
    );
    expect(question()).toBeNull();
  });

  it("logs code-only errors with zero path/URI/stack canaries when real open-file leave check rejects during Ask (including after expiry)", async () => {
    await ASK_HANDOFF.load();
    vi.spyOn(document, "hasFocus").mockReturnValue(true);
    const reported: unknown[] = [];
    const errorSpy = vi.spyOn(console, "error").mockImplementation(() => {});
    const warnSpy = vi.spyOn(console, "warn").mockImplementation(() => {});
    mockIPC((command, payload) => {
      if (command === "frontend_error_report") {
        reported.push(payload);
        return Promise.resolve(null);
      }
      return Promise.resolve(null);
    });

    let rejectLeave!: (err: Error) => void;
    let leaveMode: "immediate-reject" | "deferred-reject" = "immediate-reject";
    function FailingLeaveViewer({ frame }: LeafViewerProps) {
      useEffect(() => {
        frame?.say({
          title: { text: "Harbor walk" },
          canLeave: () => {
            if (leaveMode === "immediate-reject") {
              const err = new Error(
                "CANARY_LEAVE_PATH /home/private/vault/secret.md keeper://d/secret/node/9",
              );
              err.stack = "Error: CANARY_LEAVE_STACK at /home/private/leave.ts:77";
              return Promise.reject(err);
            }
            return new Promise<boolean>((_resolve, reject) => {
              rejectLeave = reject;
            });
          },
        });
      }, [frame]);
      return <div data-testid="failing-leave-viewer">Viewer</div>;
    }

    const ask = vi.fn(async () => true);
    rig({});
    const port = placesPort([...placesFixture(0), COMPANION], docFixture(0));
    render(
      <RiverView
        shell={{
          ...shellWith(port),
          LeafViewer: FailingLeaveViewer,
          conversation: {
            localEnvironment: () => "env-local",
            canChat: () => true,
            linuxShortcuts: () => true,
            openInT3: vi.fn(async () => true),
            ask,
          },
        }}
      />,
    );
    try {
      await screen.findByRole("list", { name: "All drives entries" });
      for (const id of [RIVER_IDS.notes, RIVER_IDS.journal, RIVER_IDS.y2026]) {
        const stone = await waitFor(() => {
          const el = document.querySelector<HTMLElement>(
            `[data-stone="${id}"] [data-stone-button], .journey-face [data-row="${id}"]`,
          );
          if (el === null) throw new Error(`no way to ${id}`);
          return el;
        });
        if (stone.dataset.row === undefined) fireEvent.click(stone);
        else fireEvent.doubleClick(stone);
        if (river() !== id) fireEvent.keyDown(stone, { key: "Enter" });
        await waitFor(() => expect(river()).toBe(id));
      }
      await screen.findByRole("list", { name: "2026 entries" });
      fireEvent.doubleClick(row(WALK));
      await screen.findByTestId("failing-leave-viewer");

      // 1. Active Ask leave rejection logs code-only error, ZERO canaries!
      fireEvent.click(inBar("Ask about this file"), { detail: 1 });
      await waitFor(() =>
        expect(
          screen.getByText("This file could not be left just now. Try again."),
        ).toBeInTheDocument(),
      );
      expect(ask).not.toHaveBeenCalled();

      // 2. Deferred Ask leave rejection AFTER window blur/expiry ALSO logs code-only error, ZERO canaries!
      leaveMode = "deferred-reject";
      fireEvent.click(inBar("Ask about this file"), { detail: 1 });
      await waitFor(() => expect(rejectLeave).toBeDefined());
      window.dispatchEvent(new Event("blur"));
      const lateErr = new Error("CANARY_EXPIRED_LEAVE http://127.0.0.1:8888/private/path.md");
      lateErr.stack = "Error: CANARY_EXPIRED_STACK at /Users/private/late.ts:12";
      await act(async () => {
        rejectLeave(lateErr);
        await Promise.resolve();
        await Promise.resolve();
      });

      const serialized = JSON.stringify({
        ui: document.body.textContent,
        reported,
        consoleErr: errorSpy.mock.calls,
        consoleWarn: warnSpy.mock.calls,
      });
      expect(serialized).toContain("file_leave_failed");
      expect(serialized).not.toContain("CANARY_");
      expect(serialized).not.toContain("/home/private");
      expect(serialized).not.toContain("/Users/private");
      expect(serialized).not.toContain("127.0.0.1:8888");
      expect(serialized).not.toContain("keeper://d/secret");
    } finally {
      errorSpy.mockRestore();
      warnSpy.mockRestore();
      clearMocks();
    }
  });

  it("installs modal focus observers only when required and cleans them up across pending-leave replacements", async () => {
    await ASK_HANDOFF.load();
    vi.spyOn(document, "hasFocus").mockReturnValue(true);
    let resolveLeave: ((may: boolean) => void) | null = null;
    let canLeaveCalls = 0;
    function PendingLeaveViewer({ frame }: LeafViewerProps) {
      useEffect(() => {
        frame?.say({
          title: { text: "Harbor walk" },
          canLeave: () => {
            canLeaveCalls += 1;
            return new Promise<boolean>((resolve) => {
              resolveLeave = resolve;
            });
          },
        });
      }, [frame]);
      return <div data-testid="pending-leave-viewer">Viewer</div>;
    }

    const ask = vi.fn(async () => true);
    rig({});
    const port = placesPort([...placesFixture(0), COMPANION], docFixture(0));

    const liveCaptureFocus = new Set<EventListenerOrEventListenerObject>();
    const liveStoreSubs = new Set<() => void>();
    const origCreateFrameStore = frameStoreMod.createFrameStore;
    const createStoreSpy = vi.spyOn(frameStoreMod, "createFrameStore").mockImplementation((on) => {
      const store = origCreateFrameStore(on);
      const origSub = store.subscribe;
      return {
        ...store,
        subscribe(changed) {
          liveStoreSubs.add(changed);
          const off = origSub(changed);
          return () => {
            liveStoreSubs.delete(changed);
            off();
          };
        },
      };
    });
    const origAdd = document.addEventListener.bind(document);
    const origRem = document.removeEventListener.bind(document);
    const addSpy = vi.spyOn(document, "addEventListener").mockImplementation(((
      type: string,
      fn: EventListenerOrEventListenerObject,
      opts?: boolean | AddEventListenerOptions,
    ) => {
      const cap = typeof opts === "boolean" ? opts : opts?.capture === true;
      if (type === "focusin" && cap) liveCaptureFocus.add(fn);
      return origAdd(type, fn, opts);
    }) as typeof document.addEventListener);
    const remSpy = vi.spyOn(document, "removeEventListener").mockImplementation(((
      type: string,
      fn: EventListenerOrEventListenerObject,
      opts?: boolean | EventListenerOptions,
    ) => {
      const cap = typeof opts === "boolean" ? opts : opts?.capture === true;
      if (type === "focusin" && cap) liveCaptureFocus.delete(fn);
      return origRem(type, fn, opts);
    }) as typeof document.removeEventListener);
    try {
      // Part 1: Keep ordinary Back assertion on real RiverView (0 capture focusin listeners & 0 extra store subs).
      const riverView = render(
        <RiverView
          shell={{
            ...shellWith(port),
            LeafViewer: PendingLeaveViewer,
            conversation: {
              localEnvironment: () => "env-local",
              canChat: () => true,
              linuxShortcuts: () => true,
              openInT3: vi.fn(async () => true),
              ask,
            },
          }}
        />,
      );
      await screen.findByRole("list", { name: "All drives entries" });
      for (const id of [RIVER_IDS.notes, RIVER_IDS.journal, RIVER_IDS.y2026]) {
        const stone = await waitFor(() => {
          const el = document.querySelector<HTMLElement>(
            `[data-stone="${id}"] [data-stone-button], .journey-face [data-row="${id}"]`,
          );
          if (el === null) throw new Error(`no way to ${id}`);
          return el;
        });
        if (stone.dataset.row === undefined) fireEvent.click(stone);
        else fireEvent.doubleClick(stone);
        if (river() !== id) fireEvent.keyDown(stone, { key: "Enter" });
        await waitFor(() => expect(river()).toBe(id));
      }
      await screen.findByRole("list", { name: "2026 entries" });
      fireEvent.doubleClick(row(WALK));
      await screen.findByTestId("pending-leave-viewer");

      const riverBaseFocus = new Set(liveCaptureFocus);
      const riverBaseSubs = new Set(liveStoreSubs);
      fireEvent.click(inBar("Back to list"));
      await waitFor(() => expect(resolveLeave).not.toBeNull());
      expect(liveCaptureFocus.size).toBe(riverBaseFocus.size);
      expect(liveStoreSubs.size).toBe(riverBaseSubs.size);
      await act(async () => {
        resolveLeave?.(false);
        resolveLeave = null;
        await Promise.resolve();
        await Promise.resolve();
      });
      riverView.unmount();

      // Part 2: Drive the real OpenFile door directly through:
      // ordinary leave -> ask(with onModalFocus) on the same unresolved approval -> real modal focusin ->
      // second ordinary leave replacing the pending approval BEFORE approval settles!
      canLeaveCalls = 0;
      resolveLeave = null;
      let doorRef: FileDoor | null = null;
      const directLeaf: OpenLeaf = {
        node: {
          id: WALK,
          link: `keeper://d/${RIVER_DOMAIN.domain}/node/${WALK}`,
          kind: "Resource",
          title: "Harbor walk",
          priority: "normal",
          priority_number: null,
          importance: null,
          module: null,
          tag: null,
          date: null,
        },
        place: { drive: RIVER_DOMAIN, id: WALK },
        path: [],
        row: WALK,
        returnTo: null,
        over: null,
        step: false,
      };
      function DirectDoorHarness() {
        const file = useOpenFile(false);
        const mapRef = useRef<HTMLElement | null>(null);
        useEffect(() => {
          file.open(directLeaf);
        }, [file.open]);
        useEffect(() => {
          doorRef = file.door.current;
        });
        if (file.leaf === null) return null;
        return (
          <div
            ref={(el) => {
              mapRef.current = el;
            }}
          >
            <OpenFile
              file={file}
              leaf={file.leaf}
              shown
              shell={{ ...shellWith(port), LeafViewer: PendingLeaveViewer }}
              map={mapRef}
              talk={null}
              detached={false}
              windows={false}
              offFile={() => false}
              onJump={() => {}}
              onGo={() => {}}
              onLink={async () => "gone"}
              onOpen={() => {}}
              onMutated={() => {}}
              refuse={() => {}}
            />
            <div role="alertdialog" aria-label="Unsaved changes">
              <button type="button" data-testid="direct-modal-btn">
                Discard
              </button>
            </div>
          </div>
        );
      }

      const direct = render(<DirectDoorHarness />);
      await screen.findByTestId("pending-leave-viewer");
      await waitFor(() => expect(doorRef).not.toBeNull());
      const door = doorRef as unknown as FileDoor;
      const baseFocus = new Set(liveCaptureFocus);
      const baseSubs = new Set(liveStoreSubs);

      // 1. Ordinary leave -> installs ZERO capture focusin listeners and ZERO extra frame-store subscriptions.
      const go1 = vi.fn();
      const not1 = vi.fn();
      act(() => door.leave(go1, not1));
      await waitFor(() => expect(resolveLeave).not.toBeNull());
      expect(canLeaveCalls).toBe(1);
      expect(liveCaptureFocus.size).toBe(baseFocus.size);
      expect(liveStoreSubs.size).toBe(baseSubs.size);

      // 2. Replace with ask({ onModalFocus }) on the SAME unresolved approval -> installs EXACTLY ONE
      //    capture focusin listener AND EXACTLY ONE extra frame-store subscription, and real modal focus
      //    fires onModalFocus(true)!
      const go2 = vi.fn();
      const not2 = vi.fn();
      const modalEvents: boolean[] = [];
      act(() =>
        door.ask(go2, not2, {
          onModalFocus: (open) => modalEvents.push(open),
        }),
      );
      expect(not1).toHaveBeenCalledTimes(1);
      expect(canLeaveCalls).toBe(1);
      const addedFocus = [...liveCaptureFocus].filter((fn) => !baseFocus.has(fn));
      const addedSubs = [...liveStoreSubs].filter((fn) => !baseSubs.has(fn));
      expect(addedFocus).toHaveLength(1);
      expect(addedSubs).toHaveLength(1);

      const modalBtn = screen.getByTestId("direct-modal-btn");
      act(() => {
        fireEvent.focusIn(modalBtn);
      });
      expect(modalEvents).toEqual([true]);

      // 3. Replace with a second ordinary leave BEFORE approval settles -> BOTH the exact capture
      //    focusin listener AND the exact frame-store subscription are removed IMMEDIATELY before
      //    resolveLeave settles, and onModalFocus(false) fires!
      const go3 = vi.fn();
      const not3 = vi.fn();
      act(() => door.leave(go3, not3));
      expect(not2).toHaveBeenCalledTimes(1);
      expect(canLeaveCalls).toBe(1);
      expect(liveCaptureFocus.has(addedFocus[0])).toBe(false);
      expect(liveStoreSubs.has(addedSubs[0])).toBe(false);
      expect(liveCaptureFocus.size).toBe(baseFocus.size);
      expect(liveStoreSubs.size).toBe(baseSubs.size);
      expect(modalEvents).toEqual([true, false]);

      // 4. Settle the single unresolved approval cleanly.
      await act(async () => {
        resolveLeave?.(false);
        resolveLeave = null;
        await Promise.resolve();
        await Promise.resolve();
      });
      expect(not3).toHaveBeenCalledTimes(1);
      expect(go1).not.toHaveBeenCalled();
      expect(go2).not.toHaveBeenCalled();
      expect(go3).not.toHaveBeenCalled();
      expect(liveCaptureFocus.size).toBe(baseFocus.size);
      expect(liveStoreSubs.size).toBe(baseSubs.size);
      direct.unmount();
    } finally {
      createStoreSpy.mockRestore();
      addSpy.mockRestore();
      remSpy.mockRestore();
    }
  });
});
