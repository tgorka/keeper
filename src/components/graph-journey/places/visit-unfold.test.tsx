/** The narrow part beside an arrow, and every way its list is opened (MW/AD-5). */
import { fireEvent, render, screen } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";
import { NO_TOPS } from "../river-stone-face";
import { FIRST_REQUEST } from "../use-river";
import { VisitControls } from "./visit-controls";
import { LISTED, listed, Unfold } from "./visit-unfold";
import { leave, NO_VISITS, type Visit } from "./visits";

const on = (focus: string): Visit => ({
  stand: { at: "map" },
  request: { ...FIRST_REQUEST, focus },
  title: focus,
  filter: null,
  row: null,
  through: null,
  tops: NO_TOPS,
  bankOffset: 0,
});
const titles = (visits: readonly Visit[]) => visits.map(({ title }) => title);

describe("what is listed", () => {
  it("is what lies that way, the nearest first, and no more than it shows", () => {
    const four = ["A", "B", "C", "D"].map(on).reduce(leave, NO_VISITS);
    expect(titles(listed(four, "back", on("E")))).toEqual(["D", "C", "B", "A"]);
    expect(listed(four, "forward", null)).toEqual([]);
    const many = Array.from({ length: 20 }, (_, n) => on(`${n}`)).reduce(leave, NO_VISITS);
    const shown = listed(many, "back", on("here"));
    expect(shown).toHaveLength(LISTED);
    expect(shown[0].title).toBe("19");
    // Where they stand already is nowhere to go.
    expect(titles(listed(four, "back", on("D")))).toEqual(["C", "B", "A"]);
    expect(four.back).toHaveLength(4);
  });
});

describe("the narrow part", () => {
  afterEach(() => vi.useRealTimers());

  function unfolding(lists = { back: true, forward: false }) {
    const onBack = vi.fn();
    const onList = vi.fn();
    const outside = vi.fn();
    render(
      // biome-ignore lint/a11y/noStaticElementInteractions: the map around it, which has a menu of its own.
      <div onContextMenu={outside}>
        <VisitControls
          back="Work"
          forward={null}
          onBack={onBack}
          onForward={() => {}}
          unfold={(way) => (
            <Unfold
              way={way}
              open={false}
              onList={lists[way] ? (button) => onList(way, button) : undefined}
            />
          )}
        />
      </div>,
    );
    const back = screen.getByRole("button", { name: "Back to Work" });
    const behind = screen.getByRole("button", { name: "Places behind" });
    return { onBack, onList, outside, back, behind };
  }

  it("opens its list by a press, and has the focus then", () => {
    const { onList, onBack, behind } = unfolding();
    expect(behind).toHaveAttribute("aria-haspopup", "menu");
    fireEvent.click(behind);
    expect(onList).toHaveBeenCalledExactlyOnceWith("back", behind);
    expect(behind).toHaveFocus();
    expect(onBack).not.toHaveBeenCalled();
    expect(screen.getByRole("button", { name: "Places ahead" })).toBeDisabled();
  });

  it("opens it by the arrow key down on either, and by a right press", () => {
    const { onList, outside, back, behind } = unfolding();
    fireEvent.keyDown(back, { key: "ArrowDown" });
    fireEvent.keyDown(behind, { key: "ArrowDown" });
    fireEvent.contextMenu(back);
    expect(onList).toHaveBeenCalledTimes(3);
    expect(behind).toHaveFocus();
    expect(outside).not.toHaveBeenCalled();
    fireEvent.keyDown(back, { key: "ArrowDown", altKey: true });
    expect(onList).toHaveBeenCalledTimes(3);
  });

  it("opens it by a long press, which is no step and no second menu", () => {
    vi.useFakeTimers();
    const { onList, onBack, back } = unfolding();
    fireEvent.pointerDown(back, { button: 0 });
    vi.advanceTimersByTime(400);
    expect(onList).not.toHaveBeenCalled();
    vi.advanceTimersByTime(100);
    expect(onList).toHaveBeenCalledOnce();
    fireEvent.contextMenu(back);
    fireEvent.pointerUp(back);
    // The browser makes no press of the mouse of it, which would close the list.
    expect(fireEvent.touchEnd(back)).toBe(false);
    fireEvent.click(back, { detail: 1 });
    expect(onList).toHaveBeenCalledOnce();
    expect(onBack).not.toHaveBeenCalled();
    // The next press is a step again.
    fireEvent.pointerDown(back, { button: 0 });
    fireEvent.pointerUp(back);
    fireEvent.click(back, { detail: 1 });
    vi.advanceTimersByTime(1000);
    expect(onBack).toHaveBeenCalledOnce();
    expect(onList).toHaveBeenCalledOnce();
  });

  it("takes a long press back that moves, leaves or is let go", () => {
    vi.useFakeTimers();
    const { onList, back } = unfolding();
    const ends = [
      () => fireEvent.pointerMove(back, { clientX: 30 }),
      () => fireEvent.pointerCancel(back),
      () => fireEvent.pointerUp(back),
    ];
    for (const end of ends) {
      fireEvent.pointerDown(back, { button: 0, clientX: 5 });
      end();
      vi.advanceTimersByTime(1000);
    }
    expect(onList).not.toHaveBeenCalled();
  });

  it("lists what an arrow that is disabled has, by a long or a right press beside it", () => {
    vi.useFakeTimers();
    const { onList } = unfolding({ back: false, forward: true });
    const ahead = screen.getByRole("button", { name: "Places ahead" });
    const way = ahead.parentElement as HTMLElement;
    fireEvent.contextMenu(way);
    fireEvent.pointerDown(way, { button: 0 });
    vi.advanceTimersByTime(500);
    expect(onList).toHaveBeenCalledTimes(2);
    expect(onList).toHaveBeenLastCalledWith("forward", ahead);
  });

  it("leaves a right press to the map where there is nothing to list", () => {
    const { onList, outside, back, behind } = unfolding({ back: false, forward: false });
    expect(behind).toBeDisabled();
    fireEvent.contextMenu(back);
    fireEvent.keyDown(back, { key: "ArrowDown" });
    expect(onList).not.toHaveBeenCalled();
    expect(outside).toHaveBeenCalledOnce();
  });
});
