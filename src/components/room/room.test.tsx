/** The room by itself: one view through both sizes, the ways out of it, whose a key is, and what a view may ask of it. */
import { readFileSync } from "node:fs";
import { resolve } from "node:path";
import { act, fireEvent, render, screen } from "@testing-library/react";
import { createRef, useEffect } from "react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { isQuiet } from "@/lib/quiet";
import { type Rect, type Room, useRoom } from "@/lib/room/room";
import { ROOM_SIZE_COOKIE, readRoomSizesForTest, roomSizeStore } from "@/lib/room/rooms";
import { leafDraftsStore } from "@/lib/stores/leaf-drafts";
import { notesVaultsStore } from "@/lib/stores/notes-vaults";
import { platformStore } from "@/lib/stores/platform";
import RoomOverRiver, { type RoomHandle, type RoomProps, STONE_COMES_MS } from "./room";

const FACE: Rect = { left: 260, top: 160, width: 720, height: 540 };
const linux = platformStore.getState().desktop;

let room: Room;
let mounts: number;
function View() {
  room = useRoom();
  useEffect(() => {
    mounts += 1;
  }, []);
  return (
    <section aria-label="Queue">
      <input aria-label="Filter" />
      <button type="button">Sync now</button>
    </section>
  );
}

const handle = createRef<RoomHandle>();
const drawn = (props: Partial<RoomProps> = {}) => {
  const on = { onLeave: vi.fn(), onSize: vi.fn(), onNeed: vi.fn() };
  const element = (more: Partial<RoomProps> = {}) => (
    <RoomOverRiver
      view="sync"
      title="Sync"
      face={FACE}
      makesWay={false}
      handle={handle}
      {...on}
      {...props}
      {...more}
    >
      <View />
    </RoomOverRiver>
  );
  const view = render(element());
  return { ...on, again: (more: Partial<RoomProps>) => view.rerender(element(more)), view };
};
const box = () => screen.getByRole("region", { name: "Sync" });
const size = () => box().dataset.size;
const button = (name: string) => screen.getByRole("button", { name });
const title = () => screen.getByRole("heading", { name: "Sync" });
const sizeKey = (from: Element = document.body) =>
  fireEvent.keyDown(from, { key: "Enter", altKey: true, shiftKey: true });

beforeEach(() => {
  mounts = 0;
  platformStore.setState({ desktop: { ...linux, chord: "linux" } as typeof linux });
});
afterEach(() => {
  vi.useRealTimers();
  platformStore.setState({ desktop: linux });
  // biome-ignore lint/suspicious/noDocumentCookie: clearing cookie state is this test's subject
  document.cookie = `${ROOM_SIZE_COOKIE}=; path=/; max-age=0`;
  readRoomSizesForTest();
});

describe("two sizes, one mount", () => {
  it("lies on the face, goes to full screen and back, and mounts its view once", () => {
    const { onSize } = drawn();
    expect(size()).toBe("stone");
    expect(box()).toHaveStyle({ left: "260px", top: "160px", width: "720px", height: "540px" });
    fireEvent.click(button("Full screen"));
    expect(size()).toBe("full");
    expect(box().style.left).toBe("");
    expect(onSize).toHaveBeenLastCalledWith("full");
    expect(room.size).toBe("full");
    fireEvent.click(button("Back to the stone"));
    expect(size()).toBe("stone");
    expect(mounts).toBe(1);
  });

  it("keeps the choice of the button and of the key, and nothing a small map forces", () => {
    const { again } = drawn();
    const chosen = () => roomSizeStore.getState().full.sync;
    again({ face: null });
    expect(size()).toBe("full");
    expect(screen.queryByRole("button", { name: "Back to the stone" })).toBeNull();
    expect(button("Back to river")).toBeInTheDocument();
    sizeKey();
    expect(chosen()).toBe(false);
    again({ face: FACE });
    expect(size()).toBe("stone");
    sizeKey();
    expect([size(), chosen()]).toEqual(["full", true]);
    sizeKey();
    expect([size(), chosen()]).toEqual(["stone", false]);
    expect(mounts).toBe(1);
  });

  it("opens in the size that was chosen for the view", () => {
    roomSizeStore.setState({ full: { ...roomSizeStore.getState().full, sync: true } });
    drawn();
    expect(size()).toBe("full");
  });

  it("stands still while the view holds it", () => {
    const { again } = drawn();
    let letGo = () => {};
    act(() => {
      letGo = room.hold();
    });
    again({ face: null });
    expect(size()).toBe("stone");
    fireEvent.click(button("Full screen"));
    expect(size()).toBe("stone");
    act(() => letGo());
    expect(size()).toBe("full");
  });

  it("waits a moment for a map that is still coming, then has all of it", () => {
    vi.useFakeTimers();
    const { again } = drawn({ face: undefined });
    expect(screen.queryByRole("region")).toBeNull();
    act(() => void vi.advanceTimersByTime(STONE_COMES_MS));
    expect(size()).toBe("full");
    again({ face: FACE });
    expect(size()).toBe("stone");
    expect(mounts).toBe(1);
  });

  it("is not taken to the stone by a late map once somebody has begun", () => {
    vi.useFakeTimers();
    const { again } = drawn({ face: undefined });
    act(() => void vi.advanceTimersByTime(STONE_COMES_MS));
    fireEvent.pointerDown(button("Sync now"));
    again({ face: FACE });
    expect(size()).toBe("full");
    expect(roomSizeStore.getState().full.sync).toBe(false);
  });
});

describe("the ways out", () => {
  it("gives Escape to the text field first, then to full screen, then to the view", () => {
    const { onLeave } = drawn();
    fireEvent.click(button("Full screen"));
    const field = screen.getByRole("textbox", { name: "Filter" });
    field.focus();
    fireEvent.keyDown(field, { key: "Escape" });
    expect(size()).toBe("full");
    expect(title()).toHaveFocus();
    fireEvent.keyDown(title(), { key: "Escape" });
    expect(size()).toBe("stone");
    // Escape says nothing of what is preferred.
    expect(roomSizeStore.getState().full.sync).toBe(true);
    expect(onLeave).not.toHaveBeenCalled();
    fireEvent.keyDown(title(), { key: "Escape" });
    expect(onLeave).toHaveBeenCalledOnce();
  });

  it("takes a key that is held down for one press", () => {
    const { onLeave } = drawn();
    fireEvent.click(button("Full screen"));
    const field = screen.getByRole("textbox", { name: "Filter" });
    field.focus();
    fireEvent.keyDown(field, { key: "Escape" });
    for (let i = 0; i < 4; i += 1) {
      const at = document.activeElement ?? document.body;
      expect(fireEvent.keyDown(at, { key: "Escape", repeat: true })).toBe(false);
      fireEvent.keyDown(at, { key: "ArrowLeft", altKey: true, repeat: true });
      fireEvent.keyDown(document.body, { key: "Escape", repeat: true });
    }
    expect(size()).toBe("full");
    expect(onLeave).not.toHaveBeenCalled();
  });

  it("leaves an Escape alone that something in the view used, or that a letter is composed with", () => {
    const { onLeave } = drawn();
    const used = (event: Event) => event.preventDefault();
    button("Sync now").addEventListener("keydown", used);
    fireEvent.keyDown(button("Sync now"), { key: "Escape" });
    fireEvent.keyDown(title(), { key: "Escape", isComposing: true });
    expect(onLeave).not.toHaveBeenCalled();
  });

  it("hears Escape with the focus nowhere, and not under a dialog", () => {
    const { onLeave } = drawn();
    const dialog = document.createElement("div");
    dialog.setAttribute("role", "dialog");
    document.body.append(dialog);
    fireEvent.keyDown(document.body, { key: "Escape" });
    expect(onLeave).not.toHaveBeenCalled();
    dialog.remove();
    fireEvent.keyDown(document.body, { key: "Escape" });
    expect(onLeave).toHaveBeenCalledOnce();
  });

  it("asks the view for a step inside it first, for Escape and Back, and not for the button", () => {
    const { onLeave } = drawn();
    let steps = 2;
    act(() => {
      room.within(() => {
        steps -= 1;
        return steps >= 0;
      });
    });
    fireEvent.keyDown(title(), { key: "Escape" });
    fireEvent.keyDown(title(), { key: "ArrowLeft", altKey: true });
    expect(onLeave).not.toHaveBeenCalled();
    fireEvent.mouseUp(title(), { button: 3 });
    expect(onLeave).toHaveBeenCalledOnce();
    steps = 5;
    fireEvent.click(button("Back to river"));
    expect(onLeave).toHaveBeenCalledTimes(2);
    expect(steps).toBe(5);
  });

  it("goes back past the stone from full screen: a size is no step", () => {
    const { onLeave } = drawn();
    fireEvent.click(button("Full screen"));
    fireEvent.keyDown(title(), { key: "ArrowLeft", altKey: true });
    expect(onLeave).toHaveBeenCalledOnce();
  });

  it("routes Alt+Left/mouse 3 through within then onBack, Alt+Right/mouse 4 to onForward, keeping Escape/Back-to-river on onLeave", () => {
    const onBack = vi.fn();
    const onForward = vi.fn();
    const { onLeave } = drawn({ onBack, onForward });
    let inner = 1;
    act(() => {
      room.within(() => {
        if (inner <= 0) return false;
        inner -= 1;
        return true;
      });
    });

    // First Back runs room.within instead of history Back.
    fireEvent.keyDown(title(), { key: "ArrowLeft", altKey: true });
    expect(onBack).not.toHaveBeenCalled();
    expect(onLeave).not.toHaveBeenCalled();

    // Next Back calls onBack (NOT onLeave), both via keyboard and mouse button 3.
    fireEvent.keyDown(title(), { key: "ArrowLeft", altKey: true });
    fireEvent.mouseUp(title(), { button: 3 });
    expect(onBack).toHaveBeenCalledTimes(2);
    expect(onLeave).not.toHaveBeenCalled();

    // Forward calls onForward via Alt+Right and mouse button 4 (never while typing or on repeat).
    const field = screen.getByRole("textbox", { name: "Filter" });
    field.focus();
    fireEvent.keyDown(field, { key: "ArrowRight", altKey: true });
    expect(onForward).not.toHaveBeenCalled();
    title().focus();
    fireEvent.keyDown(title(), { key: "ArrowRight", altKey: true, repeat: true });
    expect(onForward).not.toHaveBeenCalled();
    fireEvent.keyDown(title(), { key: "ArrowRight", altKey: true });
    fireEvent.mouseUp(title(), { button: 4 });
    expect(onForward).toHaveBeenCalledTimes(2);

    // Modifier + mouse button 3/4 does not step.
    fireEvent.mouseUp(title(), { button: 3, ctrlKey: true });
    fireEvent.mouseUp(title(), { button: 4, shiftKey: true });
    expect(onBack).toHaveBeenCalledTimes(2);
    expect(onForward).toHaveBeenCalledTimes(2);

    // Back in full screen still calls onBack directly (size is no step), while Escape shrinks first and Back to river calls onLeave.
    fireEvent.click(button("Full screen"));
    fireEvent.keyDown(title(), { key: "ArrowLeft", altKey: true });
    expect(onBack).toHaveBeenCalledTimes(3);
    expect(size()).toBe("full");
    fireEvent.keyDown(title(), { key: "Escape" });
    expect(size()).toBe("stone");
    fireEvent.keyDown(title(), { key: "Escape" });
    expect(onLeave).toHaveBeenCalledTimes(1);
    fireEvent.click(button("Back to river"));
    expect(onLeave).toHaveBeenCalledTimes(2);
    expect(handle.current?.within()).toBe(false);
  });

  it("asks every guard, the last one first, until one says no", async () => {
    drawn();
    expect(handle.current?.ask("leave")).toBeNull();
    const first = vi.fn(async () => true);
    const second = vi.fn(async () => false);
    room.beforeLeave(first);
    const off = room.beforeLeave(second);
    expect(await handle.current?.ask("lock")).toBe(false);
    expect(first).not.toHaveBeenCalled();
    expect(second).toHaveBeenCalledWith("lock");
    off();
    expect(await handle.current?.ask("leave")).toBe(true);
  });
});

describe("focus, and whose a key is", () => {
  it("has the title focused as it opens, and the counterpart of the button that changed its size", () => {
    drawn();
    expect(title()).toHaveFocus();
    button("Full screen").focus();
    fireEvent.click(button("Full screen"));
    expect(button("Back to the stone")).toHaveFocus();
    fireEvent.click(button("Back to the stone"));
    expect(button("Full screen")).toHaveFocus();
  });

  it("leaves the focus in the view when the key changes the size", () => {
    drawn();
    const field = screen.getByRole("textbox", { name: "Filter" });
    field.focus();
    sizeKey(field);
    expect(size()).toBe("full");
    expect(field).toHaveFocus();
  });

  it("owns a key while the focus or the pointer is in it", () => {
    drawn();
    const owned = (target: Element) => {
      let owns = false;
      const hear = (event: Event) => {
        owns = handle.current?.owns(event) === true;
      };
      window.addEventListener("keydown", hear, { capture: true, once: true });
      fireEvent.keyDown(target, { key: "p" });
      return owns;
    };
    expect(owned(button("Sync now"))).toBe(true);
    expect(owned(document.body)).toBe(false);
    fireEvent.pointerMove(button("Sync now"));
    expect(owned(document.body)).toBe(true);
    fireEvent.pointerLeave(box());
    expect(owned(document.body)).toBe(false);
  });

  it("makes way for the search on the stone, out of reach, marked hidden, and still mounted", () => {
    const { again } = drawn();
    expect(room.hidden).toBe(false);
    again({ makesWay: true });
    const hidden = document.querySelector<HTMLElement>(".room");
    expect(hidden).toHaveAttribute("data-hidden");
    expect(hidden).toHaveAttribute("inert");
    expect(room.hidden).toBe(true);
    again({ makesWay: false });
    expect(box()).not.toHaveAttribute("inert");
    expect(room.hidden).toBe(false);
    expect(mounts).toBe(1);
  });

  it("hears none of its keys while something of the map's stands over it", () => {
    const onBack = vi.fn();
    const { again, onLeave } = drawn({ onBack });
    fireEvent.click(button("Full screen"));
    again({ makesWay: true });
    const hidden = document.querySelector<HTMLElement>(".room");
    fireEvent.keyDown(document.body, { key: "Escape" });
    fireEvent.keyDown(document.body, { key: "ArrowLeft", altKey: true });
    sizeKey();
    expect(hidden?.dataset.size).toBe("full");
    expect(onBack).not.toHaveBeenCalled();
    expect(onLeave).not.toHaveBeenCalled();
    again({ makesWay: false });
    fireEvent.keyDown(document.body, { key: "Escape" });
    expect(size()).toBe("stone");
  });

  it("matches wrapped Notes columns with transparent background on the stone and not in full screen", () => {
    const css = readFileSync(resolve(__dirname, "./room.css"), "utf8");
    const match = css.match(/([^}]+)\{\s*background:\s*transparent;\s*\}/);
    expect(match).not.toBeNull();
    const selector = (match?.[1] ?? "").trim();

    render(
      <RoomOverRiver
        view="notes"
        title="Notes"
        face={FACE}
        makesWay={false}
        handle={handle}
        onLeave={vi.fn()}
        onSize={vi.fn()}
        onNeed={vi.fn()}
      >
        <div className="flex min-h-0 min-w-0 flex-1">
          <nav className="bg-sidebar" data-testid="notes-rail" />
          <div className="bg-background" data-testid="notes-list" />
          <section className="bg-background" data-testid="notes-strip">
            <section className="bg-background" data-testid="notes-panel" />
          </section>
          <aside className="bg-background" data-testid="notes-dock" />
        </div>
      </RoomOverRiver>,
    );

    const targets = [
      screen.getByTestId("notes-rail"),
      screen.getByTestId("notes-list"),
      screen.getByTestId("notes-strip"),
      screen.getByTestId("notes-panel"),
      screen.getByTestId("notes-dock"),
    ];
    for (const el of targets) {
      expect(el.matches(selector)).toBe(true);
    }

    fireEvent.click(screen.getByRole("button", { name: "Full screen" }));
    for (const el of targets) {
      expect(el.matches(selector)).toBe(false);
    }
  });

  it("is a region, no dialog: that would silence the companion's keys", () => {
    drawn();
    expect(document.querySelector("[role=dialog], [aria-modal]")).toBeNull();
  });
});

describe("what a view may ask", () => {
  it("passes on how wide the view has to be and forwards id-only room.place(ids) with view id", () => {
    const onPlace = vi.fn();
    const { onNeed } = drawn({ onPlace });
    act(() => room.need(900));
    expect(onNeed).toHaveBeenCalledWith(900);
    act(() => room.place({ section: "sync", scrollTop: 120 }));
    expect(onPlace).toHaveBeenCalledWith("sync", { section: "sync", scrollTop: 120 });
  });

  it("leads to a file that is open below, by node or entryId, and to no other", () => {
    const { onLeave } = drawn();
    const drive = { server: "https://hq.example.org", domain: "harbor", drive: "main" };
    const open = { node: { id: "n" }, place: { drive, id: "n" }, path: [], entryId: "entry-42" };
    act(() => leafDraftsStore.setState({ openLeaf: open as never }));
    expect(room.leadToOpen({ domain: "harbor", node: "other" })).toBe(false);
    expect(room.leadToOpen({ domain: "highlands", node: "n" })).toBe(false);
    expect(room.leadToOpen({ domain: "harbor", entryId: "entry-other" })).toBe(false);
    expect(room.leadToOpen({ domain: "highlands", entryId: "entry-42" })).toBe(false);
    expect(onLeave).not.toHaveBeenCalled();
    expect(room.leadToOpen({ domain: "harbor", node: "n" })).toBe(true);
    expect(onLeave).toHaveBeenCalledWith("elsewhere");
    expect(room.leadToOpen({ domain: "harbor", entryId: "entry-42" })).toBe(true);
    expect(onLeave).toHaveBeenCalledTimes(2);
    expect(onLeave).toHaveBeenLastCalledWith("elsewhere");
  });

  it("leads to one the map had no node for by the node it got since, and before by where it lies", () => {
    const { onLeave } = drawn();
    const drive = { server: "https://hq.example.org", domain: "harbor" };
    // The folder is written in other letters in Settings than on the drive.
    const vault = { id: "v1", profileId: "p1", subfolder: "notes" };
    notesVaultsStore.getState().setVaults([vault as never]);
    const note = { vaultId: "v1", noteId: "n1", path: "Week plan.md" };
    const found = { node: { id: "k" }, place: { drive, id: "k" }, path: [] };
    const id = "note v1 n1";
    const link = "keeper://d/harbor/path/notes/Week%20plan.md";
    const open = { node: { id, link }, place: { drive, id }, path: [], bare: true, note };
    const inFiles = { domain: "harbor", entryId: "e-1", path: "Notes/Week plan.md" };
    // A note whose vault is in no drive here is no file of this one, though its path is the same.
    const inNoDrive = { ...open, node: { id, link: "" } };
    act(() => leafDraftsStore.setState({ openLeaf: inNoDrive as never }));
    expect(room.leadToOpen(inFiles)).toBe(false);
    act(() => leafDraftsStore.setState({ openLeaf: open as never }));
    expect(room.leadToOpen({ ...inFiles, path: "Notes/Other.md" })).toBe(false);
    expect(room.leadToOpen({ ...inFiles, path: "Week plan.md" })).toBe(false);
    expect(room.leadToOpen({ ...inFiles, domain: "highlands" })).toBe(false);
    expect(room.leadToOpen({ domain: "harbor", node: "k" })).toBe(false);
    expect(onLeave).not.toHaveBeenCalled();
    expect(room.leadToOpen(inFiles)).toBe(true);
    act(() => leafDraftsStore.setState({ openLeaf: { ...open, found } as never }));
    expect(room.leadToOpen({ domain: "harbor", node: "k" })).toBe(true);
    expect(onLeave).toHaveBeenCalledTimes(2);
  });

  it("asks for quiet while somebody types in it, and gives it back", () => {
    vi.useFakeTimers();
    const { view } = drawn();
    const field = screen.getByRole("textbox", { name: "Filter" });
    fireEvent.input(field, { target: { value: "a" } });
    expect(isQuiet()).toBe(true);
    act(() => void vi.advanceTimersByTime(1_500));
    expect(isQuiet()).toBe(false);
    fireEvent.input(field, { target: { value: "ab" } });
    view.unmount();
    expect(isQuiet()).toBe(false);
  });

  it("answers with the window where there is no room", () => {
    render(<View />);
    expect([room.width, room.height, room.size, room.hidden]).toEqual([
      innerWidth,
      innerHeight,
      "full",
      false,
    ]);
    expect(room.leadToOpen({ domain: "harbor", node: "n" })).toBe(false);
    expect(() => {
      room.need(900);
      room.hold()();
      room.within(() => true)();
      room.beforeLeave(async () => true)();
    }).not.toThrow();
  });
});

describe("several stones in one room", () => {
  const THREE_FACES: Record<string, Rect> = {
    rail: { left: 0, top: 0, width: 197, height: 543 },
    list: { left: 249, top: 0, width: 257, height: 543 },
    editor: { left: 558, top: 0, width: 518, height: 543 },
  };
  const TWO_FACES: Record<string, Rect> = {
    list: { left: 0, top: 0, width: 307, height: 470 },
    editor: { left: 365, top: 0, width: 523, height: 470 },
  };
  const BOUNDS: Rect = { left: 251, top: 182, width: 1076, height: 543 };

  it("aligns the bar over faces.editor, marks data-faces, and keeps water gaps pointer-events: none", () => {
    const css = readFileSync(resolve(__dirname, "./room.css"), "utf8");
    const noneBlock = css.match(/([^}]+)\{\s*pointer-events:\s*none;\s*\}/);
    expect(noneBlock).not.toBeNull();
    const noneSelector = (noneBlock?.[1] ?? "").trim();

    const { again } = drawn({
      view: "notes",
      title: "Notes",
      face: BOUNDS,
      faces: THREE_FACES,
    });
    const region = screen.getByRole("region", { name: "Notes" });
    const bar = region.querySelector<HTMLElement>(".room-bar") as HTMLElement;
    const pane = region.querySelector<HTMLElement>(".room-pane") as HTMLElement;

    expect(region).toHaveAttribute("data-faces", "3");
    expect(room.faces).toEqual(THREE_FACES);
    expect(bar).toHaveStyle({ left: "558px", top: "0px", width: "518px" });
    expect(region.matches(noneSelector)).toBe(true);
    expect(pane.matches(noneSelector)).toBe(true);
    expect(css).toMatch(
      /\.room\[data-size="stone"\]\[data-faces\]\s*>\s*\.room-bar\s*\{[^}]*pointer-events:\s*auto;/,
    );
    expect(css).toMatch(
      /\.room\[data-size="stone"\]\[data-faces\]\s+\[data-face\]\s*\{[^}]*pointer-events:\s*auto;/,
    );

    // Staggered face top is honored on .room-bar too.
    again({
      view: "notes",
      title: "Notes",
      face: BOUNDS,
      faces: { ...THREE_FACES, editor: { ...THREE_FACES.editor, top: 18 } },
    });
    expect(bar).toHaveStyle({ left: "558px", top: "18px", width: "518px" });

    // 3 stones -> 2 stones -> 1 stone -> full screen -> 3 stones: ONE mount throughout.
    again({ view: "notes", title: "Notes", face: BOUNDS, faces: TWO_FACES });
    expect(region).toHaveAttribute("data-faces", "2");
    expect(room.faces).toEqual(TWO_FACES);
    expect(bar).toHaveStyle({ left: "365px", top: "0px", width: "523px" });

    again({ view: "notes", title: "Notes", face: FACE, faces: null });
    expect(region).not.toHaveAttribute("data-faces");
    expect(room.faces).toBeNull();
    expect(bar.style.left).toBe("");
    expect(bar.style.top).toBe("");
    expect(bar.style.width).toBe("");
    expect(region.matches(noneSelector)).toBe(false);

    again({ view: "notes", title: "Notes", face: BOUNDS, faces: THREE_FACES });
    fireEvent.click(button("Full screen"));
    expect(region).toHaveAttribute("data-size", "full");
    expect(region).not.toHaveAttribute("data-faces");
    expect(room.faces).toBeNull();
    expect(bar.style.left).toBe("");

    fireEvent.click(button("Back to the stone"));
    expect(region).toHaveAttribute("data-faces", "3");
    expect(room.faces).toEqual(THREE_FACES);
    expect(bar).toHaveStyle({ left: "558px", width: "518px" });
    expect(mounts).toBe(1);
  });

  it("holds faces steady while room.hold() is active and handles keys across stones", () => {
    const onBack = vi.fn();
    const { again, onLeave } = drawn({
      view: "notes",
      title: "Notes",
      face: BOUNDS,
      faces: THREE_FACES,
      onBack,
    });
    let release = () => {};
    act(() => {
      release = room.hold();
    });
    again({ view: "notes", title: "Notes", face: BOUNDS, faces: TWO_FACES });
    expect(room.faces).toEqual(THREE_FACES);
    act(() => release());
    expect(room.faces).toEqual(TWO_FACES);

    fireEvent.keyDown(button("Sync now"), { key: "ArrowLeft", altKey: true });
    expect(onBack).toHaveBeenCalledOnce();
    fireEvent.keyDown(button("Sync now"), { key: "Escape" });
    expect(onLeave).toHaveBeenCalledOnce();
  });
});
