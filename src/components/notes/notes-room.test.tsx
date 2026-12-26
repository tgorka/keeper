import { act, render } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it } from "vitest";
import { FOLD_STRIP } from "@/components/layout/fold-strip";
import { PANEL_BOX_MIN_WIDTH_CLASS } from "@/components/layout/panel-strip";
import { NOTE_FLOOR_PX, NotesRoom, notesAway, notesFloor } from "@/components/notes/notes-room";
import { PaneWidthContext } from "@/lib/room/pane-width";
import {
  COLUMN_FOLD_COOKIE,
  columnFoldStore,
  columnsAtFirstRun,
  columnsUnfolded,
  readColumnFold,
  resetColumnFoldForTest,
} from "@/lib/stores/column-fold";

const windowWidth = window.innerWidth;

function resizeWindow(width: number) {
  Object.defineProperty(window, "innerWidth", { value: width, configurable: true, writable: true });
  window.dispatchEvent(new Event("resize"));
}

beforeEach(() => {
  resetColumnFoldForTest();
  columnFoldStore.setState({ columns: columnsAtFirstRun() });
  resizeWindow(1440);
});
afterEach(() => {
  // biome-ignore lint/suspicious/noDocumentCookie: clearing cookie state between tests
  document.cookie = `${COLUMN_FOLD_COOKIE}=; path=/; max-age=0`;
  resetColumnFoldForTest();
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
