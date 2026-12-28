/** The conversation on the real map: its room, its key, what it is about, and where it is not offered. */
import { act, fireEvent, render, screen, waitFor } from "@testing-library/react";
import type { ReactNode } from "react";
import { afterEach, beforeAll, beforeEach, describe, expect, it, vi } from "vitest";
import { FileWorkspace } from "@/components/workspace/file-workspace";
import type { RiverTalkProps } from "@/components/workspace/river-talk";
import { resetWorkspacePrefsForTest } from "@/components/workspace/workspace-prefs";
import { resetCoreClientForTest } from "@/lib/core";
import type { RoomDoor, RoomOnRiver } from "@/lib/room/ground";
import { platformStore } from "@/lib/stores/platform";
import { rig, settle, shellWith } from "@/test/river-map-rig";
import { docFixture, placesFixture, placesPort } from "../../../../dev/river-places-fixture";
import type { PlaceVm } from "../places/contract";
import { PHONE_BAR } from "../places/slots";
import { FEATURE_STONE } from "../pressed";
import RiverView from "../river-view";
import type { JourneyShell } from "../shell-port";
import { talkBounds } from "./talk-bounds";
import { TALK } from "./talk-later";

beforeAll(() => FEATURE_STONE.load());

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

/** Stands for the panel the shell brings: it says what it was given and folds on Escape as RiverTalk does. */
function Panel({ bounds, subject, dictate, asked, onFold, onSubjectRemoved }: RiverTalkProps) {
  return (
    <aside
      className="journey-talk"
      style={bounds}
      aria-label="Conversation"
      tabIndex={-1}
      data-asked={asked}
      onKeyDown={(event) => {
        event.stopPropagation();
        if (event.key !== "Escape" || event.defaultPrevented) return;
        event.preventDefault();
        onFold();
      }}
    >
      <p>{subject === null ? "about nothing" : `about ${subject.title}, ${subject.link}`}</p>
      <p>{`microphone ${dictate}`}</p>
      <button type="button" onClick={onFold}>
        Fold
      </button>
      <button type="button" onClick={onSubjectRemoved}>
        Take off
      </button>
    </aside>
  );
}

let planeSize = { width: 1260, height: 910 };

const linux = platformStore.getState().desktop;
beforeEach(() => {
  planeSize = { width: 1260, height: 910 };
  resetWorkspacePrefsForTest();
  platformStore.setState({ desktop: { ...linux, chord: "linux" } as typeof linux });
  vi.stubGlobal("localStorage", undefined);
  vi.spyOn(Element.prototype, "clientWidth", "get").mockImplementation(function (this: Element) {
    return this.classList.contains("journey-plane") ? planeSize.width : 0;
  });
  vi.spyOn(Element.prototype, "clientHeight", "get").mockImplementation(function (this: Element) {
    return this.classList.contains("journey-plane") ? planeSize.height : 0;
  });
});
afterEach(() => {
  platformStore.setState({ desktop: linux });
  resetWorkspacePrefsForTest();
  resetCoreClientForTest();
  vi.unstubAllGlobals();
  vi.restoreAllMocks();
});

const makeDoor = () => ({
  leave: vi.fn<RoomDoor["leave"]>(),
  back: vi.fn<RoomDoor["back"]>(),
  focus: vi.fn<RoomDoor["focus"]>(),
  owns: vi.fn<RoomDoor["owns"]>(() => false),
  place: vi.fn<RoomDoor["place"]>(),
  makeWay: vi.fn<RoomDoor["makeWay"]>(),
});

async function open(
  places: PlaceVm[],
  more: Partial<JourneyShell> = {},
  sibling: ReactNode = null,
) {
  rig();
  const port = placesPort(places, docFixture(0));
  const shell: JourneyShell = {
    ...shellWith(port),
    talk: { panel: async () => Panel, dictates: () => true },
    commands: { pinnedCompanion: () => ({ label: "Nixi", threadId: "t", environmentId: null }) },
    ...more,
  };
  const renderTree = (room: RoomOnRiver | null, beside: ReactNode = sibling) => (
    <>
      <RiverView shell={shell} room={room} />
      {beside}
    </>
  );
  const view = render(renderTree(null));
  await screen.findByRole("list", { name: "All drives entries" });
  return (room: RoomOnRiver | null, beside: ReactNode = sibling) =>
    view.rerender(renderTree(room, beside));
}

const others = () => placesFixture(0).filter(({ id }) => id !== "companion");
const line = () => screen.queryByRole("button", { name: /^Ask / });
const mic = () => screen.queryByRole("button", { name: /^Dictate to / });
const panel = () => screen.queryByRole("complementary", { name: "Conversation" });
const key = (target: Window | Document | Node | Element = window) =>
  fireEvent.keyDown(target, { key: "\\", code: "Backslash", altKey: true });

describe("the conversation on the map", () => {
  it("is asked from its line by name, stands in the preview's place and folds back to it", async () => {
    await open([...others(), COMPANION]);
    await waitFor(() => expect(line()).toHaveAccessibleName("Ask Nixi"));
    // The preview comes after the map, in a part of its own.
    await waitFor(() =>
      expect(document.querySelectorAll('[data-place="right"]')).not.toHaveLength(0),
    );
    fireEvent.click(line() as HTMLElement);
    await waitFor(() => expect(panel()).toBeInTheDocument());
    expect(line()).toBeNull();
    expect(document.querySelectorAll('[data-place="right"]')).toHaveLength(0);
    // The top of the drives is about nothing; a folder is about itself.
    expect(panel()).toHaveTextContent("about nothing");
    const fold = screen.getByRole("button", { name: "Fold" });
    act(() => fold.focus());
    fireEvent.click(fold);
    await waitFor(() => expect(line()).toHaveFocus());
    await waitFor(() =>
      expect(document.querySelectorAll('[data-place="right"]')).not.toHaveLength(0),
    );
  });

  it("has nothing of the map drawn over it where it lies on the right bank (950 px window)", async () => {
    planeSize = { width: 795, height: 972 };
    await open([...others(), COMPANION]);
    const flagged = () =>
      [...document.querySelectorAll<HTMLElement>(".place-flag")].map(({ style }) => ({
        left: Number.parseFloat(style.left),
        right: Number.parseFloat(style.left) + Number.parseFloat(style.width),
      }));
    const pager = () => document.querySelector(".journey-bank-pager");
    await waitFor(() => expect(pager()).toBeInTheDocument());
    const before = flagged();
    const { left } = talkBounds(null, planeSize, 0);
    expect(before.some(({ right }) => right > left)).toBe(true);
    // So small a map has no line for it: the key is heard once its part has come.
    await act(() => TALK.load());
    key();
    await waitFor(() => expect(panel()).toBeInTheDocument());
    expect(pager()).toBeNull();
    // Nor what would be seen through it: the neighbours, as on a map where it has their place.
    expect(document.querySelectorAll('[data-place="right"]')).toHaveLength(0);
    // Those beside it stay, and all are there again once it is folded.
    expect(flagged().length).toBeGreaterThan(0);
    for (const { right } of flagged()) expect(right).toBeLessThanOrEqual(left);
    key();
    await waitFor(() => expect(panel()).toBeNull());
    expect(flagged()).toEqual(before);
    expect(pager()).toBeInTheDocument();
    expect(document.querySelectorAll('[data-place="right"]')).not.toHaveLength(0);
  });

  it("leaves the bar at the foot of the narrowest map to itself", () => {
    const foot = (width: number) => {
      const { top, height } = talkBounds(null, { width, height: 872 }, 0);
      return 872 - top - height;
    };
    expect(foot(631)).toBe(12);
    expect(foot(630)).toBe(PHONE_BAR);
  });

  it.each([
    ["wide", 1260, 910],
    ["narrow (950 px window)", 795, 972],
    ["narrower (620 px window)", 572, 872],
  ])("is open again where it was left open, on a %s map", async (_, width, height) => {
    planeSize = { width, height };
    const held = new Map([["keeper:river-talk-open", "1"]]);
    vi.stubGlobal("localStorage", {
      getItem: (key: string) => held.get(key) ?? null,
      setItem: (key: string, value: string) => void held.set(key, value),
      removeItem: (key: string) => void held.delete(key),
    });
    await open([...others(), COMPANION]);
    await act(() => TALK.load());
    await waitFor(() => expect(panel()).toBeInTheDocument());
    expect(panel()).toHaveTextContent("microphone 0");
    expect(held.get("keeper:river-talk-open")).toBe("1");
  });

  it("goes along where the person walks, and is about what is before them", async () => {
    await open([...others(), COMPANION]);
    key();
    await waitFor(() => expect(panel()).toBeInTheDocument());
    // The preview gave its place away: the row leads there.
    fireEvent.click(screen.getByRole("button", { name: "Enter Notes" }));
    await screen.findByRole("list", { name: "Notes entries" });
    await waitFor(() => expect(panel()).toHaveTextContent("about Notes, keeper://d/"));
    fireEvent.click(screen.getByRole("button", { name: "Take off" }));
    expect(panel()).toHaveTextContent("about nothing");
    key();
    await waitFor(() => expect(panel()).toBeNull());
  });

  it("stays beside Sync at 1416x910, unfolds without leaving, clears its face, has about=null, and folds only itself on Escape", async () => {
    planeSize = { width: 1416, height: 910 };
    const under = await open([...others(), COMPANION]);
    await waitFor(() => expect(line()).toHaveAccessibleName("Ask Nixi"));
    // Walk into Notes on the map first so a hidden folder sits underneath the room.
    fireEvent.click(screen.getByRole("button", { name: "Enter Notes" }));
    await screen.findByRole("list", { name: "Notes entries" });

    const door = makeDoor();
    under({ view: "sync", title: "Sync", width: 640, covered: false, door });

    await waitFor(() =>
      expect(document.querySelector("[data-roomed][data-room-ask]")).not.toBeNull(),
    );
    expect(line()).toHaveAccessibleName("Ask Nixi");
    expect(mic()).toHaveAccessibleName("Dictate to Nixi");

    const face = door.place.mock.lastCall?.[0];
    expect(face).not.toBeNull();
    const faceRight = (face?.left ?? 0) + (face?.width ?? 0);
    const askBox = document.querySelector(".journey-ask") as HTMLElement;
    expect(Number.parseFloat(askBox.style.left)).toBeGreaterThan(faceRight);

    // Clicking Ask unfolds Conversation beside Sync without leaving Sync.
    fireEvent.click(line() as HTMLElement);
    await waitFor(() => expect(panel()).toBeInTheDocument());
    expect(door.leave).not.toHaveBeenCalled();
    expect(door.back).not.toHaveBeenCalled();
    expect(panel()).toHaveTextContent("about nothing");
    expect(Number.parseFloat((panel() as HTMLElement).style.left)).toBeGreaterThanOrEqual(
      faceRight + 6,
    );

    // Pressing Escape inside .journey-talk folds ONLY Conversation and returns focus to [data-talk-ask].
    const foldBtn = screen.getByRole("button", { name: "Fold" });
    act(() => foldBtn.focus());
    fireEvent.keyDown(foldBtn, { key: "Escape" });
    await waitFor(() => expect(panel()).toBeNull());
    await waitFor(() => expect(line()).toHaveFocus());
    expect(door.leave).not.toHaveBeenCalled();
    expect(door.back).not.toHaveBeenCalled();

    // Clicking Mic unfolds Conversation beside Sync with dictation without leaving Sync.
    fireEvent.click(mic() as HTMLElement);
    await waitFor(() => expect(panel()).toHaveTextContent("microphone 1"));
    expect(door.leave).not.toHaveBeenCalled();

    // Pressing Alt+\ folds and unfolds beside Sync without leaving Sync.
    key();
    await waitFor(() => expect(panel()).toBeNull());
    key();
    await waitFor(() => expect(panel()).toBeInTheDocument());
    expect(door.leave).not.toHaveBeenCalled();

    // Options toggles beside Sync without leaving Sync.
    fireEvent.click(screen.getByRole("button", { name: "Options" }));
    fireEvent.click(await screen.findByRole("menuitem", { name: /^Fold the conversation/ }));
    await waitFor(() => expect(panel()).toBeNull());
    fireEvent.click(screen.getByRole("button", { name: "Options" }));
    fireEvent.click(await screen.findByRole("menuitem", { name: /^Ask Nixi/ }));
    await waitFor(() => expect(panel()).toBeInTheDocument());
    expect(door.leave).not.toHaveBeenCalled();
  });

  it.each([
    {
      label: "1200x780 Sync",
      size: { width: 1200, height: 780 },
      room: { view: "sync" as const, title: "Sync", width: 640 },
    },
    {
      label: "1416x910 Chats",
      size: { width: 1416, height: 910 },
      room: { view: "inbox" as const, title: "Chats", width: 768, height: 420, prefer: 900 },
    },
  ])("hides Ask where free water is below 210 px ($label) and leaves through Options -> Ask", async ({
    size,
    room,
  }) => {
    planeSize = size;
    const under = await open([...others(), COMPANION]);
    await waitFor(() => expect(line()).toHaveAccessibleName("Ask Nixi"));
    const door = makeDoor();
    under({ ...room, covered: false, door });

    await waitFor(() => expect(line()).toBeNull());
    expect(document.querySelector("[data-roomed]")).not.toBeNull();
    expect(document.querySelector("[data-room-ask]")).toBeNull();

    // Alt+\ does not unfold an unseen panel.
    key();
    await settle();
    expect(panel()).toBeNull();

    // Options offers Ask Nixi (with no shortcut while Alt+\ is silenced) and runs through door.leave.
    fireEvent.click(screen.getByRole("button", { name: "Options" }));
    const firstItem = await screen.findByRole("menuitem", { name: "Ask Nixi" });
    expect(firstItem.querySelector(".journey-context-shortcut")).toBeNull();
    fireEvent.click(firstItem);
    expect(door.leave).toHaveBeenCalledOnce();
    await settle();
    expect(panel()).toBeNull();

    // Leaving without invoking the cancelled callback returns to the map with Conversation still folded.
    under(null);
    await waitFor(() => expect(line()).toBeInTheDocument());
    expect(panel()).toBeNull();

    // Even when Conversation was ALREADY open before entering the room, Options still shows Ask Nixi
    // (with no shortcut) and leaving through it lands on the open, focused conversation.
    fireEvent.click(line() as HTMLElement);
    await waitFor(() => expect(panel()).toBeInTheDocument());
    const door2 = makeDoor();
    under({ ...room, covered: false, door: door2 });
    await waitFor(() => expect(panel()).toBeNull());
    expect(line()).toBeNull();

    fireEvent.click(screen.getByRole("button", { name: "Options" }));
    const item = await screen.findByRole("menuitem", { name: "Ask Nixi" });
    expect(item.querySelector(".journey-context-shortcut")).toBeNull();
    expect(screen.queryByRole("menuitem", { name: /^Fold the conversation/ })).toBeNull();
    fireEvent.click(item);
    expect(door2.leave).toHaveBeenCalledOnce();
    const afterLeave = door2.leave.mock.lastCall?.[0];
    under(null);
    act(() => afterLeave?.());
    await waitFor(() => expect(panel()).toBeInTheDocument());
    expect(Number(panel()?.getAttribute("data-asked"))).toBeGreaterThan(0);
  });

  it("hides Ask and silences Alt+\\ while a full-screen room covers the map", async () => {
    planeSize = { width: 1416, height: 910 };
    const under = await open([...others(), COMPANION]);
    await waitFor(() => expect(line()).toHaveAccessibleName("Ask Nixi"));
    const door = makeDoor();
    under({ view: "sync", title: "Sync", width: 640, covered: false, door });
    await waitFor(() => expect(line()).toBeInTheDocument());

    under({ view: "sync", title: "Sync", width: 640, covered: true, door });
    await waitFor(() => expect(line()).toBeNull());
    expect(document.querySelector("[data-room-ask]")).toBeNull();
    expect(panel()).toBeNull();

    key();
    await settle();
    expect(panel()).toBeNull();
  });

  it("restores an already-open conversation quietly (dictate = 0) after leaving a wide room without clearing storage", async () => {
    planeSize = { width: 1416, height: 910 };
    const store = new Map<string, string>();
    vi.stubGlobal("localStorage", {
      getItem: (k: string) => store.get(k) ?? null,
      setItem: (k: string, v: string) => void store.set(k, v),
      removeItem: (k: string) => void store.delete(k),
    });

    const under = await open([...others(), COMPANION]);
    fireEvent.click(await screen.findByRole("button", { name: /^Dictate to / }));
    await waitFor(() => expect(panel()).toHaveTextContent("microphone 1"));
    expect(store.get("keeper:river-talk-open")).toBe("1");

    const door = makeDoor();
    under({
      view: "inbox",
      title: "Chats",
      width: 768,
      height: 420,
      prefer: 900,
      covered: false,
      door,
    });
    await waitFor(() => expect(panel()).toBeNull());
    expect(line()).toBeNull();
    expect(store.get("keeper:river-talk-open")).toBe("1");

    under(null);
    await waitFor(() => expect(panel()).toBeInTheDocument());
    expect(panel()).toHaveTextContent("microphone 0");
    expect(store.get("keeper:river-talk-open")).toBe("1");
  });

  it("yields Alt+\\ to a FileWorkspace with an aside when focused inside it, and still toggles beside the stone outside it", async () => {
    planeSize = { width: 1416, height: 910 };
    const under = await open([...others(), COMPANION]);
    await waitFor(() => expect(line()).toHaveAccessibleName("Ask Nixi"));

    const door = makeDoor();
    const workspace = (
      <FileWorkspace label="Notes file" aside={<div>Docked file chat</div>}>
        <button type="button">Editor focus</button>
      </FileWorkspace>
    );
    under({ view: "files", title: "Files", width: 648, covered: false, door }, workspace);
    await waitFor(() => expect(document.querySelector("[data-room-ask]")).not.toBeNull());

    const wsEl = screen.getByTestId("file-workspace");
    expect(wsEl).toHaveAttribute("data-has-aside", "");
    expect(wsEl).toHaveAttribute("data-aside-folded", "false");

    // Focus inside [data-has-aside]: Alt+\ folds FileWorkspace's aside, NOT TalkHost.
    const editorBtn = screen.getByRole("button", { name: "Editor focus" });
    act(() => editorBtn.focus());
    key(editorBtn);
    await settle();
    expect(wsEl).toHaveAttribute("data-aside-folded", "true");
    expect(panel()).toBeNull();
    expect(line()).toBeInTheDocument();

    // Focus outside [data-has-aside] (on Ask bar): Alt+\ unfolds TalkHost, leaving FileWorkspace folded.
    const askBtn = line() as HTMLElement;
    act(() => askBtn.focus());
    key(askBtn);
    await waitFor(() => expect(panel()).toBeInTheDocument());
    expect(wsEl).toHaveAttribute("data-aside-folded", "true");

    // Focus inside .journey-talk: Alt+\ folds TalkHost, still leaving FileWorkspace folded.
    const foldBtn = screen.getByRole("button", { name: "Fold" });
    act(() => foldBtn.focus());
    key(foldBtn);
    await waitFor(() => expect(panel()).toBeNull());
    expect(wsEl).toHaveAttribute("data-aside-folded", "true");

    // While a dialog is open, Alt+\ triggers neither TalkHost nor FileWorkspace.
    under(
      { view: "files", title: "Files", width: 648, covered: false, door },
      <>
        {workspace}
        <div role="dialog" aria-label="Confirm" />
      </>,
    );
    key(document.body);
    await settle();
    expect(panel()).toBeNull();
    expect(wsEl).toHaveAttribute("data-aside-folded", "true");
  });

  it("handles Alt+\\ cleanly even when FileWorkspace mounts before TalkHost", async () => {
    planeSize = { width: 1416, height: 910 };
    rig();
    const port = placesPort([...others(), COMPANION], docFixture(0));
    const shell: JourneyShell = {
      ...shellWith(port),
      talk: { panel: async () => Panel, dictates: () => true },
      commands: { pinnedCompanion: () => ({ label: "Nixi", threadId: "t", environmentId: null }) },
    };
    const door = makeDoor();
    const filesRoom: RoomOnRiver = {
      view: "files",
      title: "Files",
      width: 648,
      covered: false,
      door,
    };
    const workspace = (
      <FileWorkspace label="Notes file" aside={<div>Docked file chat</div>}>
        <button type="button">Editor focus</button>
      </FileWorkspace>
    );
    // Mount FileWorkspace FIRST (so its capture listener registers before TalkHost mounts).
    const view = render(workspace);
    const wsEl = screen.getByTestId("file-workspace");
    expect(wsEl).toHaveAttribute("data-aside-folded", "false");

    // Now mount RiverView with the Files room beside it.
    view.rerender(
      <>
        {workspace}
        <RiverView shell={shell} room={filesRoom} />
      </>,
    );
    await screen.findByRole("list", { name: "All drives entries" });
    await waitFor(() => expect(line()).toHaveAccessibleName("Ask Nixi"));

    // Focus inside FileWorkspace: folds FileWorkspace, leaves TalkHost alone.
    const editorBtn = screen.getByRole("button", { name: "Editor focus" });
    act(() => editorBtn.focus());
    key(editorBtn);
    await settle();
    expect(wsEl).toHaveAttribute("data-aside-folded", "true");
    expect(panel()).toBeNull();

    // Focus on Ask bar: unfolds TalkHost, leaves FileWorkspace folded.
    const askBtn = line() as HTMLElement;
    act(() => askBtn.focus());
    key(askBtn);
    await waitFor(() => expect(panel()).toBeInTheDocument());
    expect(wsEl).toHaveAttribute("data-aside-folded", "true");

    // Focus inside .journey-talk: folds TalkHost, still leaves FileWorkspace folded.
    const foldBtn = screen.getByRole("button", { name: "Fold" });
    act(() => foldBtn.focus());
    key(foldBtn);
    await waitFor(() => expect(panel()).toBeNull());
    expect(wsEl).toHaveAttribute("data-aside-folded", "true");
  });

  it("hands focus to the room door when Ask or Conversation hides under a wide or full-screen room", async () => {
    planeSize = { width: 1416, height: 910 };
    const under = await open([...others(), COMPANION]);
    await waitFor(() => expect(line()).toHaveAccessibleName("Ask Nixi"));

    // (a) Sync -> Chats while focused on .journey-ask calls Chats's door.focus().
    const syncDoor = makeDoor();
    under({ view: "sync", title: "Sync", width: 640, covered: false, door: syncDoor });
    await waitFor(() => expect(line()).toBeInTheDocument());
    act(() => (line() as HTMLElement).focus());
    expect(line()).toHaveFocus();

    const chatsDoor = makeDoor();
    under({
      view: "inbox",
      title: "Chats",
      width: 768,
      height: 420,
      prefer: 900,
      covered: false,
      door: chatsDoor,
    });
    await waitFor(() => expect(line()).toBeNull());
    expect(chatsDoor.focus).toHaveBeenCalledOnce();

    // (a2) Sync -> Chats while focused inside unfolded .journey-talk also calls door.focus().
    under({ view: "sync", title: "Sync", width: 640, covered: false, door: syncDoor });
    await waitFor(() => expect(line()).toBeInTheDocument());
    fireEvent.click(line() as HTMLElement);
    await waitFor(() => expect(panel()).toBeInTheDocument());
    const foldBtn = screen.getByRole("button", { name: "Fold" });
    act(() => foldBtn.focus());
    expect(foldBtn).toHaveFocus();

    const chatsDoor2 = makeDoor();
    under({
      view: "inbox",
      title: "Chats",
      width: 768,
      height: 420,
      prefer: 900,
      covered: false,
      door: chatsDoor2,
    });
    await waitFor(() => expect(panel()).toBeNull());
    expect(chatsDoor2.focus).toHaveBeenCalledOnce();

    // (b) Sync covered: false -> true while focused inside .journey-talk calls door.focus().
    const fullDoor = makeDoor();
    under({ view: "sync", title: "Sync", width: 640, covered: false, door: fullDoor });
    await waitFor(() => expect(panel()).toBeInTheDocument());
    const foldBtn2 = screen.getByRole("button", { name: "Fold" });
    act(() => foldBtn2.focus());
    under({ view: "sync", title: "Sync", width: 640, covered: true, door: fullDoor });
    await waitFor(() => expect(panel()).toBeNull());
    expect(fullDoor.focus).toHaveBeenCalledOnce();

    // (b2) Sync covered: false -> true while focused on folded .journey-ask also calls door.focus().
    const fullAskDoor = makeDoor();
    under({ view: "sync", title: "Sync", width: 640, covered: false, door: fullAskDoor });
    await waitFor(() => expect(panel()).toBeInTheDocument());
    fireEvent.click(screen.getByRole("button", { name: "Fold" }));
    await waitFor(() => expect(line()).toBeInTheDocument());
    act(() => (line() as HTMLElement).focus());
    under({ view: "sync", title: "Sync", width: 640, covered: true, door: fullAskDoor });
    await waitFor(() => expect(line()).toBeNull());
    expect(fullAskDoor.focus).toHaveBeenCalledOnce();

    // Not called spuriously when focus was outside .journey-ask / .journey-talk.
    const quietDoor = makeDoor();
    under({ view: "sync", title: "Sync", width: 640, covered: false, door: quietDoor });
    await waitFor(() => expect(line()).toBeInTheDocument());
    act(() => (document.activeElement as HTMLElement | null)?.blur());
    under({ view: "sync", title: "Sync", width: 640, covered: true, door: quietDoor });
    await waitFor(() => expect(line()).toBeNull());
    expect(quietDoor.focus).not.toHaveBeenCalled();
  });

  it("calls room.door.back on Escape from folded Ask even when a stone filter was left open underneath", async () => {
    planeSize = { width: 1416, height: 910 };
    const under = await open([...others(), COMPANION]);
    await waitFor(() => expect(line()).toHaveAccessibleName("Ask Nixi"));
    fireEvent.click(screen.getByRole("button", { name: "Options" }));
    fireEvent.click(await screen.findByRole("menuitem", { name: "Filter in All drives" }));
    await waitFor(() => expect(document.querySelector("[data-filter-field]")).not.toBeNull());

    const door = makeDoor();
    under({ view: "sync", title: "Sync", width: 640, covered: false, door });
    await waitFor(() => expect(document.querySelector("[data-room-ask]")).not.toBeNull());

    const askBtn = line() as HTMLElement;
    act(() => askBtn.focus());
    fireEvent.keyDown(askBtn, { key: "Escape" });
    expect(door.back).toHaveBeenCalledOnce();
    expect(document.querySelector("[data-filter-field]")).not.toBeNull();
  });

  it("starts the microphone from the line", async () => {
    await open([...others(), COMPANION]);
    fireEvent.click(await screen.findByRole("button", { name: /^Dictate to / }));
    await waitFor(() => expect(panel()).toHaveTextContent("microphone 1"));
  });

  it.each([
    ["the companion is off", others(), {}],
    ["the shell brings none, as on the web", [...others(), COMPANION], { talk: undefined }],
  ] as const)("is not offered where %s", async (_, places, more) => {
    await open([...places], more);
    await settle();
    expect(line()).toBeNull();
    key();
    await settle();
    expect(panel()).toBeNull();
  });

  it("says so when it could not come, and folds", async () => {
    await open([...others(), COMPANION], {
      talk: { panel: () => Promise.reject(new Error("no chunk")), dictates: () => false },
    });
    fireEvent.click(await waitFor(() => line() as HTMLElement));
    expect(await screen.findByRole("alert")).toHaveTextContent("could not open the conversation");
    expect(line()).toBeInTheDocument();
  });
});
