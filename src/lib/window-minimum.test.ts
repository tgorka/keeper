import { readFileSync } from "node:fs";
import { resolve } from "node:path";
import { describe, expect, it } from "vitest";
import { FOLD_STRIP } from "@/components/layout/fold-strip";
import { PANEL_MIN_WIDTH_CLASS } from "@/components/layout/panel-strip";
import { SIDEBAR_WIDTH_CLASS } from "@/components/layout/sidebar-pane";
import { DOCK_FOLDS_RAIL_BELOW_PX } from "@/components/notes/notes-agent-dock";
import { SIDEBAR_COLLAPSE_BREAKPOINT } from "@/hooks/use-shell-layout";
import { columnMinWidth } from "@/lib/column-widths";

/**
 * The main window may not be resizable to a width a surface cannot fit.
 * jsdom performs no layout: these are arithmetic contracts, not measured widths.
 *
 * These are two numbers in two languages — a Tauri config and a pile of CSS —
 * and nothing but this test connects them. `minWidth` was 940 from the first
 * shell story, chosen before any of these floors existed; the floors have moved
 * several times since and the window minimum never followed, which is how a
 * 20px band at the bottom of the range ended up clipping the open note.
 *
 * If you lower a floor, this test goes green on its own. If you raise one, it
 * fails and tells you the window minimum has to move with it.
 */
const px = (cls: string): number => {
  const match = /\[(\d+)px\]/.exec(cls);
  if (!match) throw new Error(`no pixel width in ${cls}`);
  return Number(match[1]);
};

const windowMinWidth = (): number => {
  const config = JSON.parse(
    readFileSync(resolve(__dirname, "../../src-tauri/crates/keeper/tauri.conf.json"), "utf8"),
  );
  const main = config.app.windows.find(
    (w: { label?: string; minWidth?: number }) =>
      typeof w.minWidth === "number" && w.minWidth > 500,
  );
  return main.minWidth;
};

describe("the window cannot be narrower than the layout's floor", () => {
  it("keeps tauri's minWidth at or above sidebar + rail + list + one panel + the folded dock", () => {
    // The assistant dock starts on its rail, so the floor counts its strip and
    // not its open width: a person who opens it in a narrow window trades the
    // other columns' width for it, down to their floors.
    const floor =
      px(SIDEBAR_WIDTH_CLASS.expanded) +
      columnMinWidth("notes-rail") +
      columnMinWidth("notes-list") +
      px(PANEL_MIN_WIDTH_CLASS) +
      FOLD_STRIP.widthPx;

    expect(windowMinWidth()).toBeGreaterThanOrEqual(floor);
  });

  /**
   * D5: open, the dock needs its own floor. With every column at its floor and the
   * 156 px drawer that is DOCK_FOLDS_RAIL_BELOW_PX, wider than the window may be
   * narrow — so below it opening the dock folds the notes rail to its strip, and
   * with the rail folded the open dock fits at the window minimum (rail sidebar)
   * and at the breakpoint (drawer back).
   */
  it("fits the open dock by folding the notes rail below the open floor", () => {
    const open = (sidebar: number, rail: number) =>
      sidebar +
      rail +
      columnMinWidth("notes-list") +
      px(PANEL_MIN_WIDTH_CLASS) +
      columnMinWidth("notes-agent");
    expect(DOCK_FOLDS_RAIL_BELOW_PX).toBe(
      open(px(SIDEBAR_WIDTH_CLASS.expanded), columnMinWidth("notes-rail")),
    );
    expect(windowMinWidth()).toBeGreaterThanOrEqual(open(FOLD_STRIP.widthPx, FOLD_STRIP.widthPx));
    expect(SIDEBAR_COLLAPSE_BREAKPOINT).toBeGreaterThanOrEqual(
      open(px(SIDEBAR_WIDTH_CLASS.expanded), FOLD_STRIP.widthPx),
    );
  });
});
