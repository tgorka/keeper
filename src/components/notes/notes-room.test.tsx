import { act, fireEvent, render, screen } from "@testing-library/react";
import { useState } from "react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { FOLD_STRIP } from "@/components/layout/fold-strip";
import { PANEL_BOX_MIN_WIDTH_CLASS } from "@/components/layout/panel-strip";
import { DOCK_FOLDS_RAIL_BELOW_PX } from "@/components/notes/notes-agent-dock";
import {
  NOTE_FLOOR_PX,
  NOTES_SPLIT_NEED_PX,
  NotesRoom,
  notesAway,
  notesFloor,
} from "@/components/notes/notes-room";
import RoomOverRiver, { type RoomHandle } from "@/components/room/room";
import { leaveKeepingDrafts, useKeptDraft } from "@/lib/kept-drafts";
import { PaneWidthContext } from "@/lib/room/pane-width";
import { type Rect, type Room, RoomContext } from "@/lib/room/room";
import {
  COLUMN_FOLD_COOKIE,
  columnFoldStore,
  columnsAtFirstRun,
  columnsUnfolded,
  readColumnFold,
  resetColumnFoldForTest,
} from "@/lib/stores/column-fold";
import { panelsStore, resetPanelsStoreForTest } from "@/lib/stores/panels";

const windowWidth = window.innerWidth;

function resizeWindow(width: number) {
  Object.defineProperty(window, "innerWidth", { value: width, configurable: true, writable: true });
  window.dispatchEvent(new Event("resize"));
}

beforeEach(() => {
  resetColumnFoldForTest();
  resetPanelsStoreForTest();
  columnFoldStore.setState({ columns: columnsAtFirstRun() });
  resizeWindow(1440);
});
afterEach(() => {
  // biome-ignore lint/suspicious/noDocumentCookie: clearing cookie state between tests
  document.cookie = `${COLUMN_FOLD_COOKIE}=; path=/; max-age=0`;
  resetColumnFoldForTest();
  resetPanelsStoreForTest();
  resizeWindow(windowWidth);
});

const boxed = (width: number | null) => (
  <PaneWidthContext value={width}>
    <NotesRoom />
  </PaneWidthContext>
);
const folded = () => {
  const { columns } = columnFoldStore.getState();
  return (["notes-rail", "notes-list", "notes-agent"] as const).filter((id) => columns[id]);
};
const toggle = (id: "notes-rail" | "notes-list" | "notes-agent") =>
  act(() => columnFoldStore.getState().toggleColumn(id));

describe("the floors", () => {
  it("holds a note to the panel's own floor in a box", () => {
    expect(PANEL_BOX_MIN_WIDTH_CLASS).toContain(`min-w-[${NOTE_FLOOR_PX}px]`);
  });

  it("fits the narrowest box with the assistant open and the two columns on their strips", () => {
    const fold = { ...columnsUnfolded(), "notes-rail": true, "notes-list": true };
    expect(notesFloor(fold)).toBe(2 * FOLD_STRIP.widthPx + NOTE_FLOOR_PX + 280);
    expect(notesFloor(fold)).toBeLessThanOrEqual(648);
  });

  it.each([
    [960, ["notes-rail"]],
    [900, ["notes-rail"]],
    [768, ["notes-rail", "notes-list"]],
    [648, ["notes-rail", "notes-list"]],
  ])("with the assistant opened at %i px puts away %j", (width, away) => {
    expect(notesAway(columnsUnfolded(), width, "notes-agent")).toEqual(away);
  });
});

describe("in a box", () => {
  it("puts the rail away where all three do not fit, and brings it back when they do", () => {
    const { rerender } = render(boxed(721));
    expect(folded()).toEqual(["notes-rail", "notes-agent"]);
    rerender(boxed(900));
    expect(folded()).toEqual(["notes-agent"]);
  });

  it("folds columns to fit two open panels in a box without writing the fold cookie", () => {
    const { rerender } = render(boxed(900));
    expect(folded()).toEqual(["notes-agent"]);

    act(() => {
      panelsStore.getState().setActiveTarget({ kind: "note", vaultId: "v1", noteId: "n1" });
      panelsStore.getState().openPanel({ kind: "note", vaultId: "v1", noteId: "n2" });
    });
    // At 900 px with 2 panels (544 px), folding notes-rail leaves 48 + 240 + 48 + 544 = 880 px <= 900.
    expect(folded()).toEqual(["notes-rail", "notes-agent"]);
    // At 840 px, both notes-rail and notes-list fold so both 272 px panels fit (688 px <= 840).
    rerender(boxed(840));
    expect(folded()).toEqual(["notes-rail", "notes-list", "notes-agent"]);
    expect(readColumnFold(document.cookie)).toMatchObject({
      "notes-rail": false,
      "notes-list": false,
    });

    // Folding the second panel brings both columns back immediately.
    const [, second] = panelsStore.getState().panels;
    act(() => panelsStore.getState().toggleFold(second.id));
    expect(folded()).toEqual(["notes-agent"]);
  });

  it("keeps what the person opens and folds another", () => {
    render(boxed(648));
    toggle("notes-rail");
    expect(folded()).toEqual(["notes-list", "notes-agent"]);
    toggle("notes-agent");
    expect(folded()).toEqual(["notes-rail", "notes-list"]);
  });

  it("does not bring back a column the person folded", () => {
    const { rerender } = render(boxed(721));
    toggle("notes-list");
    // The rail fits again, now that the list is away.
    expect(folded()).toEqual(["notes-list", "notes-agent"]);
    rerender(boxed(960));
    expect(folded()).toEqual(["notes-list", "notes-agent"]);
  });

  it("lets one of two boxes decide, and the other when that one is gone", () => {
    const two = (first: boolean) => (
      <>
        {first && <div key="a">{boxed(960)}</div>}
        <div key="b">{boxed(648)}</div>
      </>
    );
    const { rerender } = render(two(true));
    toggle("notes-agent");
    expect(folded()).toEqual(["notes-rail"]);
    rerender(two(false));
    expect(folded()).toEqual(["notes-rail", "notes-list"]);
  });

  it("leaves the whole window's columns as they were", () => {
    const { unmount } = render(boxed(648));
    toggle("notes-agent");
    expect(folded()).toEqual(["notes-rail", "notes-list"]);
    expect(readColumnFold(document.cookie)).toMatchObject({
      "notes-rail": false,
      "notes-list": false,
      "notes-agent": false,
    });
    unmount();
    expect(folded()).toEqual([]);
  });
});

describe("in the window, as it always was", () => {
  it("folds nothing by itself, however narrow", () => {
    act(() => resizeWindow(960));
    render(boxed(null));
    expect(folded()).toEqual(["notes-agent"]);
  });

  it("folds the rail when the assistant is opened below 1136, and remembers it", () => {
    act(() => resizeWindow(1135));
    render(boxed(null));
    toggle("notes-agent");
    expect(folded()).toEqual(["notes-rail"]);
    expect(readColumnFold(document.cookie)["notes-rail"]).toBe(true);
  });

  it("does not take the assistant's return from a narrow box for the person opening it", () => {
    act(() => resizeWindow(1100));
    const { rerender } = render(boxed(600));
    toggle("notes-agent");
    toggle("notes-list");
    expect(folded()).toContain("notes-agent");
    rerender(boxed(null));
    expect(folded()).toEqual([]);
  });

  it("leaves it at 1136, until the window is made narrower", () => {
    act(() => resizeWindow(1136));
    render(boxed(null));
    toggle("notes-agent");
    expect(folded()).toEqual([]);
    act(() => resizeWindow(1100));
    expect(folded()).toEqual(["notes-rail"]);
    // Opened again on purpose, it stays until the window is resized, in height alone too.
    toggle("notes-rail");
    expect(folded()).toEqual([]);
    act(() => resizeWindow(1100));
    expect(folded()).toEqual(["notes-rail"]);
  });
});

describe("in a room over the river", () => {
  function roomWith(
    width: number,
    need: (px: number) => void,
    options: { size?: "stone" | "full"; faces?: Readonly<Record<string, Rect>> | null } = {},
  ): Room {
    return {
      width,
      height: 500,
      size: options.size ?? "stone",
      faces: options.faces ?? null,
      within: () => () => {},
      beforeLeave: () => () => {},
      need,
      hold: () => () => {},
      bar: () => {},
      place: () => {},
      leadToOpen: () => false,
    };
  }

  it("asks 0 for 1 panel, 840 for 2+ panels, and 1136 when the agent dock is unfolded", () => {
    const need = vi.fn<(px: number) => void>();
    render(
      <PaneWidthContext value={648}>
        <RoomContext value={roomWith(648, need)}>
          <NotesRoom />
        </RoomContext>
      </PaneWidthContext>,
    );
    // Default first-run state: 1 panel, notes-agent folded -> 0.
    expect(need).toHaveBeenLastCalledWith(0);

    // Opening a 2nd panel asks 840 px.
    act(() => {
      panelsStore.getState().setActiveTarget({ kind: "note", vaultId: "v1", noteId: "n1" });
      panelsStore.getState().openPanel({ kind: "note", vaultId: "v1", noteId: "n2" });
    });
    expect(need).toHaveBeenLastCalledWith(NOTES_SPLIT_NEED_PX);

    // Folding the 2nd panel drops back to 0.
    const [, second] = panelsStore.getState().panels;
    act(() => panelsStore.getState().toggleFold(second.id));
    expect(need).toHaveBeenLastCalledWith(0);

    // Unfolding the agent dock asks 1136 px (even if the narrow box puts columns in `away`),
    // and never writes box folds to the cookie.
    toggle("notes-agent");
    expect(need).toHaveBeenLastCalledWith(DOCK_FOLDS_RAIL_BELOW_PX);
    expect(readColumnFold(document.cookie)["notes-rail"]).toBe(false);

    // Unfolding the 2nd panel while the dock is still open keeps asking 1136 px.
    act(() => panelsStore.getState().toggleFold(second.id));
    expect(need).toHaveBeenLastCalledWith(DOCK_FOLDS_RAIL_BELOW_PX);

    // Folding the agent dock drops back to 840 px while 2 panels remain open.
    toggle("notes-agent");
    expect(need).toHaveBeenLastCalledWith(NOTES_SPLIT_NEED_PX);
  });

  it("preserves drafts and focus across toggling full screen and closing Notes by Escape", () => {
    const kept: string[] = [];
    const onNeed = vi.fn();
    const handle = { current: null as RoomHandle | null };
    function StubNotesEditor() {
      useKeptDraft(() => {
        kept.push("note-draft");
        return null;
      });
      return (
        <>
          <NotesRoom />
          <textarea aria-label="Note body" defaultValue="half-written note" />
        </>
      );
    }
    function Host() {
      const [open, setOpen] = useState(true);
      if (!open) return null;
      return (
        <RoomOverRiver
          view="notes"
          title="Notes"
          face={{ left: 200, top: 120, width: 648, height: 500 }}
          makesWay={false}
          handle={handle}
          onLeave={() => leaveKeepingDrafts(() => setOpen(false))}
          onSize={() => {}}
          onNeed={onNeed}
        >
          <StubNotesEditor />
        </RoomOverRiver>
      );
    }

    render(<Host />);

    const field = screen.getByRole("textbox", { name: "Note body" });
    field.focus();
    fireEvent.click(screen.getByRole("button", { name: "Full screen" }));
    expect(screen.getByRole("region", { name: "Notes" })).toHaveAttribute("data-size", "full");
    expect(screen.getByRole("textbox", { name: "Note body" })).toHaveValue("half-written note");

    // First Escape shrinks full screen back to stone, second leaves the room keeping drafts.
    const heading = screen.getByRole("heading", { name: "Notes" });
    heading.focus();
    fireEvent.keyDown(heading, { key: "Escape" });
    expect(screen.getByRole("region", { name: "Notes" })).toHaveAttribute("data-size", "stone");

    fireEvent.keyDown(heading, { key: "Escape" });
    expect(screen.queryByRole("region", { name: "Notes" })).toBeNull();
    expect(kept).toEqual(["note-draft"]);
  });

  it("folds notes-rail temporarily on 2 stones without touching the cookie, keeps rail open when expanded, and never oscillates across 3 <-> 2 <-> 1 <-> full", () => {
    const threeFaces: Record<string, Rect> = {
      rail: { left: 0, top: 0, width: 197, height: 543 },
      list: { left: 249, top: 0, width: 257, height: 543 },
      editor: { left: 558, top: 0, width: 518, height: 543 },
    };
    const twoFaces: Record<string, Rect> = {
      list: { left: 0, top: 0, width: 307, height: 470 },
      editor: { left: 365, top: 0, width: 523, height: 470 },
    };
    const need = vi.fn<(px: number) => void>();
    const draw = (width: number, size: "stone" | "full", faces: Record<string, Rect> | null) => (
      <PaneWidthContext value={width}>
        <RoomContext value={roomWith(width, need, { size, faces })}>
          <NotesRoom />
        </RoomContext>
      </PaneWidthContext>
    );

    // 3 stones: rail and list both unfolded, need stays 0.
    const { rerender } = render(draw(1076, "stone", threeFaces));
    expect(folded()).toEqual(["notes-agent"]);
    expect(need).toHaveBeenLastCalledWith(0);

    // 3 stones -> 2 stones: notes-rail folds away temporarily; cookie is NEVER mutated.
    rerender(draw(888, "stone", twoFaces));
    expect(folded()).toEqual(["notes-rail", "notes-agent"]);
    expect(columnFoldStore.getState().away).toEqual(["notes-rail"]);
    expect(document.cookie).not.toContain(COLUMN_FOLD_COOKIE);
    expect(readColumnFold(document.cookie)["notes-rail"]).toBe(false);
    expect(need).toHaveBeenLastCalledWith(0);

    // User clicks "Expand notes rail" on 2 stones: notes-rail opens, notes-list gives way cleanly
    // on the list rock without oscillating and without writing notes-list:1 to the cookie.
    toggle("notes-rail");
    expect(folded()).toEqual(["notes-list", "notes-agent"]);
    expect(columnFoldStore.getState().away).toEqual(["notes-list"]);
    expect(readColumnFold(document.cookie)).toMatchObject({
      "notes-rail": false,
      "notes-list": false,
    });
    expect(need).toHaveBeenLastCalledWith(0);

    // Expanding notes-list swaps back to notes-rail away without oscillation.
    toggle("notes-list");
    expect(folded()).toEqual(["notes-rail", "notes-agent"]);
    expect(columnFoldStore.getState().away).toEqual(["notes-rail"]);

    // 2 stones -> 1 stone (648 px) -> full screen (1440 px) -> back to 3 stones: zero oscillation.
    rerender(draw(648, "stone", null));
    expect(folded()).toEqual(["notes-rail", "notes-agent"]);
    rerender(draw(1440, "full", null));
    expect(folded()).toEqual(["notes-agent"]);
    rerender(draw(1076, "stone", threeFaces));
    expect(folded()).toEqual(["notes-agent"]);

    // Opening a 2nd panel or unfolding the agent dock from multi-stone still asks 840 / 1136 cleanly.
    act(() => {
      panelsStore.getState().setActiveTarget({ kind: "note", vaultId: "v1", noteId: "n1" });
      panelsStore.getState().openPanel({ kind: "note", vaultId: "v1", noteId: "n2" });
    });
    expect(need).toHaveBeenLastCalledWith(NOTES_SPLIT_NEED_PX);
    toggle("notes-agent");
    expect(need).toHaveBeenLastCalledWith(DOCK_FOLDS_RAIL_BELOW_PX);
  });
});
