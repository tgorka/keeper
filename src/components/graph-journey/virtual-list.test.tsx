/**
 * The windowed list (journey E02-REQ-29; RJ/AD-11): the whole length for assistive technology, at
 * most `MAX_MOUNTED` rows in the DOM, later rows on scroll, `onNearEnd` only while more exist, and
 * `↑`/`↓`, Home, End and the page keys between rows, of one height or each of its own.
 */
import { act, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { isUnseen, SEEN_MS } from "./came";
import { heldTop, MAX_MOUNTED, rowsOf, VirtualList } from "./virtual-list";

const ROWS = Array.from({ length: 97 }, (_, i) => ({ id: `r${i}`, title: `Row ${i + 1}` }));

function List(props: {
  items?: typeof ROWS;
  total?: number;
  rowHeight?: number | readonly number[];
  reveal?: number;
  onNearEnd?: () => void;
  onLeaveTop?: () => void;
  onRevealed?: () => void;
}) {
  const items = props.items ?? ROWS;
  return (
    <VirtualList
      items={items}
      total={props.total ?? items.length}
      rowHeight={props.rowHeight ?? 40}
      reveal={props.reveal}
      onRevealed={props.onRevealed}
      onLeaveTop={props.onLeaveTop}
      label="Rows"
      keyOf={(row) => row.id}
      onNearEnd={props.onNearEnd}
      renderRow={(row) => (
        <button type="button" data-vrow>
          {row.title}
        </button>
      )}
    />
  );
}

describe("VirtualList", () => {
  it("mounts at most MAX_MOUNTED rows with the list's size and each row's place", () => {
    render(<List />);
    const items = within(screen.getByRole("list", { name: "Rows" })).getAllByRole("listitem");
    expect(items.length).toBeGreaterThan(0);
    expect(items.length).toBeLessThanOrEqual(MAX_MOUNTED);
    expect(items[0]).toHaveAttribute("aria-setsize", "97");
    expect(items[0]).toHaveAttribute("aria-posinset", "1");
    expect(items[1]).toHaveAttribute("aria-posinset", "2");
  });

  it("mounts later rows as it scrolls", async () => {
    render(<List />);
    const list = screen.getByRole("list", { name: "Rows" });
    const scroller = list.parentElement as HTMLElement;
    scroller.scrollTop = 40 * 85;
    fireEvent.scroll(scroller);
    await waitFor(() => expect(within(list).getByText("Row 97")).toBeInTheDocument());
    expect(within(list).queryByText("Row 1")).toBeNull();
    expect(within(list).getByText("Row 97").closest("li")).toHaveAttribute("aria-posinset", "97");
    expect(within(list).getAllByRole("listitem").length).toBeLessThanOrEqual(MAX_MOUNTED);
  });

  it("asks for more only near the end of what is loaded, and only while more exist", async () => {
    const more = vi.fn();
    const { rerender } = render(<List items={ROWS.slice(0, 60)} total={97} onNearEnd={more} />);
    expect(more).not.toHaveBeenCalled();
    const scroller = screen.getByRole("list", { name: "Rows" }).parentElement as HTMLElement;
    scroller.scrollTop = 40 * 50;
    fireEvent.scroll(scroller);
    await waitFor(() => expect(more).toHaveBeenCalled());
    more.mockClear();
    rerender(<List items={ROWS} total={97} onNearEnd={more} />);
    scroller.scrollTop = 40 * 90;
    fireEvent.scroll(scroller);
    await waitFor(() => expect(screen.getByText("Row 97")).toBeInTheDocument());
    expect(more).not.toHaveBeenCalled();
  });

  it("moves focus between rows with ↑ and ↓", async () => {
    render(<List />);
    const first = screen.getByRole("button", { name: "Row 1" });
    first.focus();
    fireEvent.keyDown(first, { key: "ArrowDown" });
    await waitFor(() =>
      expect(document.activeElement).toBe(screen.getByRole("button", { name: "Row 2" })),
    );
    fireEvent.keyDown(document.activeElement as Element, { key: "ArrowUp" });
    await waitFor(() => expect(document.activeElement).toBe(first));
  });

  it("shows the rows of a shorter list after a longer one was scrolled (review finding 7)", async () => {
    const { rerender } = render(<List items={ROWS.slice(0, 80)} />);
    const list = screen.getByRole("list", { name: "Rows" });
    const scroller = list.parentElement as HTMLElement;
    scroller.scrollTop = 40 * 70;
    fireEvent.scroll(scroller);
    await waitFor(() => expect(within(list).getByText("Row 80")).toBeInTheDocument());
    rerender(<List items={ROWS.slice(0, 8)} />);
    expect(within(list).getAllByRole("listitem")).toHaveLength(8);
    expect(within(list).getByText("Row 1")).toBeInTheDocument();
  });

  it("leaves by the top, and moves to the ends and by a page", async () => {
    const above = vi.fn();
    render(<List onLeaveTop={above} />);
    const press = (key: string) => fireEvent.keyDown(document.activeElement as Element, { key });
    const at = (name: string) =>
      waitFor(() => expect(screen.getByRole("button", { name })).toHaveFocus());
    screen.getByRole("button", { name: "Row 1" }).focus();
    press("PageDown");
    // 480 px in view without a layout: twelve rows of 40.
    await at("Row 13");
    press("PageUp");
    await at("Row 2");
    press("End");
    await at("Row 97");
    press("Home");
    await at("Row 1");
    expect(above).not.toHaveBeenCalled();
    press("ArrowUp");
    expect(above).toHaveBeenCalledTimes(1);
  });

  it("stands rows of their own height one under the other, and finds the one at a height", async () => {
    const heights = ROWS.map((_, i) => (i % 2 === 0 ? 60 : 100));
    render(<List rowHeight={heights} />);
    const list = screen.getByRole("list", { name: "Rows" });
    expect(list.style.height).toBe(`${49 * 60 + 48 * 100}px`);
    const third = within(list).getByText("Row 3").closest("li") as HTMLElement;
    expect(third.style.transform).toBe("translateY(160px)");
    expect(third.style.height).toBe("");
    const scroller = list.parentElement as HTMLElement;
    scroller.scrollTop = 160 * 40;
    fireEvent.scroll(scroller);
    await waitFor(() => expect(within(list).getByText("Row 81")).toBeInTheDocument());
    expect(within(list).queryByText("Row 3")).toBeNull();

    const rows = rowsOf([60, 100, 60], 3);
    expect([0, 1, 2, 3].map(rows.top)).toEqual([0, 60, 160, 220]);
    expect([-5, 0, 59, 60, 159, 160, 900].map(rows.at)).toEqual([0, 0, 0, 1, 1, 2, 2]);
  });

  it("brings a wanted row into view and focuses it, once", async () => {
    const revealed = vi.fn();
    render(<List reveal={70} onRevealed={revealed} />);
    await waitFor(() => expect(screen.getByRole("button", { name: "Row 71" })).toHaveFocus());
    expect(revealed).toHaveBeenCalledTimes(1);
    const scroller = screen.getByRole("list", { name: "Rows" }).parentElement as HTMLElement;
    expect(scroller.scrollTop).toBe(70 * 40 + 20 - 240);
  });
});

describe("a list that grows lower, and its rows with it", () => {
  const original = globalThis.ResizeObserver;
  let resized: (() => void)[] = [];
  let tall = 0;
  beforeEach(() => {
    resized = [];
    globalThis.ResizeObserver = class {
      constructor(heard: () => void) {
        resized.push(heard);
      }
      observe() {}
      unobserve() {}
      disconnect() {}
    } as unknown as typeof ResizeObserver;
    vi.spyOn(HTMLElement.prototype, "clientHeight", "get").mockImplementation(() => tall);
  });
  afterEach(() => {
    globalThis.ResizeObserver = original;
    vi.restoreAllMocks();
  });

  /** Twelve rows of 40 are seen from the tenth on; then `after` high, of `pitch`. */
  async function shrunk(row: string, after: number, pitch: number) {
    tall = 480;
    const { rerender } = render(<List rowHeight={40} />);
    const scroller = screen.getByRole("list", { name: "Rows" }).parentElement as HTMLElement;
    scroller.scrollTop = 400;
    fireEvent.scroll(scroller);
    (await screen.findByRole("button", { name: row })).focus();
    tall = after;
    act(() => {
      for (const heard of resized) heard();
      rerender(<List rowHeight={pitch} />);
    });
    return scroller;
  }

  it("keeps the row under the cursor whole in view, by where it stood before", async () => {
    // The last one in view: with rows of 60 it is far under what is seen.
    const scroller = await shrunk("Row 22", 180, 60);
    expect(scroller.scrollTop).toBe(22 * 60 - 180);
    expect(screen.getByRole("button", { name: "Row 22" })).toHaveFocus();
  });

  it("does not bring back a row the person had scrolled away from", async () => {
    // Row 8 ended at 320, over what was seen; with rows of 60 it ends in it.
    const scroller = await shrunk("Row 8", 180, 60);
    expect(scroller.scrollTop).toBe(400);
  });

  it("does so where the rows alone change", async () => {
    const scroller = await shrunk("Row 22", 480, 60);
    expect(scroller.scrollTop).toBe(22 * 60 - 480);
  });
});

describe("a list read again while somebody reads it", () => {
  const ROW = 80;
  const names = (count: number, from = 0) =>
    Array.from({ length: count }, (_, i) => `r${from + i}`);
  /** Rows of their own heights, `tall` ones by name; one height for all with `pitch`. */
  const list = (items: string[], tall: Record<string, number> = {}, pitch?: number) => (
    <VirtualList
      items={items}
      total={items.length}
      rowHeight={pitch ?? items.map((one) => tall[one] ?? ROW)}
      label="Rows"
      keyOf={(one) => one}
      renderRow={(one) => (
        <button type="button" data-vrow>
          {one}
        </button>
      )}
    />
  );
  const scroller = () => screen.getByRole("list", { name: "Rows" }).parentElement as HTMLElement;
  const scrollTo = async (top: number) => {
    scroller().scrollTop = top;
    fireEvent.scroll(scroller());
    await waitFor(() => expect(screen.getByText(`r${Math.ceil(top / ROW)}`)).toBeInTheDocument());
  };
  afterEach(() => vi.useRealTimers());

  it("keeps the rows in view where they are when others are laid above them", async () => {
    const rows = names(60);
    const { rerender } = render(list(rows));
    await scrollTo(800);
    rerender(list(["new 1", "new 2", ...rows]));
    await waitFor(() => expect(scroller().scrollTop).toBe(960));
    rerender(list(rows));
    expect(scroller().scrollTop).toBe(800);
  });

  it("holds them where every row is of one height too, and leaves another height to its owner", async () => {
    const rows = names(60);
    const { rerender } = render(list(rows, {}, ROW));
    await scrollTo(800);
    const more = ["new 1", ...rows];
    rerender(list(more, {}, ROW));
    expect(scroller().scrollTop).toBe(880);
    rerender(list(more, {}, 60));
    expect(scroller().scrollTop).toBe(880);
  });

  it("shows what is better at the very top", () => {
    const rows = names(60);
    const { rerender } = render(list(rows));
    rerender(list(["new 1", ...rows]));
    expect(scroller().scrollTop).toBe(0);
    expect(screen.getByText("new 1")).toBeInTheDocument();
  });

  it("holds the next one when the first in view is gone", async () => {
    const rows = names(60);
    const { rerender } = render(list(rows));
    await scrollTo(800);
    // r11 stood one row under the top, and does still.
    rerender(list(["new 1", "new 2", ...rows.filter((one) => one !== "r10")]));
    expect(scroller().scrollTop).toBe(800 + 2 * ROW - ROW);
  });

  it("leaves a row in view the very element it was, under a press", async () => {
    const rows = names(60);
    const { rerender } = render(list(rows));
    await scrollTo(800);
    const pressed = screen.getByText("r12");
    rerender(list([...names(40, 100), ...rows]));
    expect(screen.getByText("r12")).toBe(pressed);
  });

  it("holds them when a row above turns out taller, but never against a person's own scroll", async () => {
    vi.useFakeTimers({ toFake: ["performance"] });
    const rows = names(60);
    const { rerender } = render(list(rows));
    await scrollTo(800);
    rerender(list(rows, { r8: 104 }));
    expect(scroller().scrollTop).toBe(800);
    vi.advanceTimersByTime(500);
    rerender(list(rows, { r8: 104, r7: 104 }));
    expect(scroller().scrollTop).toBe(824);
  });

  it("does not take focus from a row the person has scrolled a little away from", async () => {
    const rows = names(60);
    const { rerender } = render(list(rows));
    const first = screen.getByText("r0");
    first.focus();
    await scrollTo(240);
    rerender(list(["r0", ...names(9, 100), ...rows.slice(1)]));
    expect(first).toHaveFocus();
    expect(scroller().scrollTop).toBe(240 + 9 * ROW);
    // Their own scroll lets it go, as it always did.
    await scrollTo(2400);
    expect(first).not.toBeInTheDocument();
  });

  it("keeps the row with focus in view when others come between", async () => {
    const rows = names(60);
    const { rerender } = render(list(rows));
    await scrollTo(800);
    screen.getByText("r14").focus();
    rerender(list([...rows.slice(0, 12), "new 1", "new 2", "new 3", ...rows.slice(12)]));
    expect(screen.getByText("r14")).toHaveFocus();
    // It is the eighteenth now: its foot is at the foot of the view jsdom is taken to have.
    expect(scroller().scrollTop).toBe(18 * ROW - 480);
  });
});

describe("heldTop", () => {
  const of = (items: string[], heights: number[]) => ({
    items,
    rows: rowsOf(heights, items.length),
  });
  const top = (was: ReturnType<typeof of>, now: ReturnType<typeof of>, from: number) =>
    heldTop(was, now, from, (one) => one);

  it("counts from the first row seen whole, not from one that is cut", () => {
    const was = of(["a", "b", "c", "d"], [50, 50, 50, 50]);
    // `b` is cut at 60, `c` is whole: what comes between them is above what is read.
    expect(top(was, of(["a", "b", "x", "c", "d"], [50, 50, 30, 50, 50]), 60)).toBe(90);
    expect(top(was, of(["a", "x", "b", "c", "d"], [50, 30, 50, 50, 50]), 50)).toBe(80);
  });

  it("stays where it was when nothing of the list is left, or nothing was there", () => {
    const was = of(["a", "b"], [50, 50]);
    expect(top(was, of(["x", "y"], [50, 50]), 40)).toBe(40);
    expect(top(of([], []), of(["x"], [50]), 40)).toBe(40);
  });

  it("holds the last row when it alone fills the view", () => {
    expect(top(of(["a", "b"], [50, 900]), of(["x", "a", "b"], [70, 50, 900]), 300)).toBe(370);
  });
});

describe("click guard on list changes", () => {
  afterEach(() => {
    vi.useRealTimers();
    vi.restoreAllMocks();
  });

  it("marks rows unseen when items arrive into an empty list", () => {
    vi.useFakeTimers();
    vi.advanceTimersByTime(1_000);
    const { rerender } = render(<List items={[]} />);
    vi.advanceTimersByTime(SEEN_MS + 100);
    rerender(<List items={ROWS.slice(0, 2)} />);
    const first = screen.getByRole("button", { name: "Row 1" });
    expect(isUnseen(first, performance.now())).toBe(true);
    vi.advanceTimersByTime(SEEN_MS + 60);
    expect(isUnseen(first, performance.now())).toBe(false);
  });

  it("guards a row appended into visible empty space without blocking stationary rows above it", () => {
    vi.useFakeTimers();
    vi.advanceTimersByTime(1_000);
    const { rerender } = render(<List items={ROWS.slice(0, 2)} />);
    vi.advanceTimersByTime(SEEN_MS + 100);
    rerender(<List items={ROWS.slice(0, 3)} />);
    expect(isUnseen(screen.getByRole("button", { name: "Row 1" }), performance.now())).toBe(false);
    expect(isUnseen(screen.getByRole("button", { name: "Row 3" }), performance.now())).toBe(true);
  });

  it("does not crash when a row appends into visible space while scrollTop sits within 1 px ahead", () => {
    vi.useFakeTimers();
    vi.advanceTimersByTime(1_000);
    const { rerender } = render(<List items={ROWS.slice(0, 2)} />);
    vi.advanceTimersByTime(SEEN_MS + 100);
    const scroller = screen.getByRole("list", { name: "Rows" }).parentElement as HTMLElement;
    scroller.scrollTop = 1;
    rerender(<List items={ROWS.slice(0, 3)} />);
    expect(isUnseen(screen.getByRole("button", { name: "Row 1" }), performance.now())).toBe(false);
    expect(isUnseen(screen.getByRole("button", { name: "Row 3" }), performance.now())).toBe(true);
  });

  it("marks the list unseen when its top shifts without resizing", () => {
    vi.useFakeTimers();
    vi.advanceTimersByTime(1_000);
    let boxTop = 100;
    vi.spyOn(HTMLElement.prototype, "getBoundingClientRect").mockImplementation(
      () =>
        ({
          top: boxTop,
          bottom: boxTop + 120,
          left: 0,
          right: 300,
          width: 300,
          height: 120,
          x: 0,
          y: boxTop,
          toJSON: () => ({}),
        }) as DOMRect,
    );
    const items = ROWS.slice(0, 3);
    const { rerender } = render(<List items={items} />);
    vi.advanceTimersByTime(SEEN_MS + 100);
    expect(isUnseen(screen.getByRole("button", { name: "Row 1" }), performance.now())).toBe(false);
    boxTop = 148;
    rerender(<List items={items} />);
    expect(isUnseen(screen.getByRole("button", { name: "Row 1" }), performance.now())).toBe(true);
  });

  it("skips re-renders and forced layout reads on intra-window scroll pixels", () => {
    const rectSpy = vi.spyOn(HTMLElement.prototype, "getBoundingClientRect");
    let renders = 0;
    const onPosition = vi.fn();
    function Tracked() {
      const scroller = { current: null as HTMLDivElement | null };
      return (
        <VirtualList
          items={ROWS}
          total={ROWS.length}
          rowHeight={40}
          label="Rows"
          keyOf={(row) => row.id}
          face={{ scroller, initialScrollTop: 0, onPosition }}
          renderRow={(row, index) => {
            if (index === 0) renders += 1;
            return (
              <button type="button" data-vrow>
                {row.title}
              </button>
            );
          }}
        />
      );
    }
    render(<Tracked />);
    const scroller = screen.getByRole("list", { name: "Rows" }).parentElement as HTMLElement;
    const baseRenders = renders;
    rectSpy.mockClear();
    onPosition.mockClear();

    // Small scrolls inside the same row window must not re-render rows or read layout rects.
    for (const px of [5, 12, 24, 35]) {
      scroller.scrollTop = px;
      fireEvent.scroll(scroller);
    }
    expect(renders).toBe(baseRenders);
    expect(rectSpy).not.toHaveBeenCalled();
    expect(onPosition).toHaveBeenCalledTimes(4);
    expect(onPosition).toHaveBeenLastCalledWith(false);

    // Crossing well past the overscan window mounts new rows synchronously without calling markTop.
    scroller.scrollTop = 40 * 30;
    fireEvent.scroll(scroller);
    expect(screen.getByText("Row 31")).toBeInTheDocument();
    expect(rectSpy).not.toHaveBeenCalled();
  });

  it("remounts row 0 when returning to scrollTop 0 after an intra-window scroll and rowHeight change", () => {
    vi.spyOn(Element.prototype, "clientHeight", "get").mockReturnValue(500);
    const items = ROWS.slice(0, 40);
    const face = {
      scroller: { current: null as HTMLDivElement | null },
      initialScrollTop: 0,
      onPosition: () => {},
    };
    const draw = (rowHeight: number) => (
      <VirtualList
        items={items}
        total={items.length}
        rowHeight={rowHeight}
        label="Rows"
        keyOf={(row) => row.id}
        face={face}
        renderRow={(row) => (
          <button type="button" data-vrow>
            {row.title}
          </button>
        )}
      />
    );
    const { rerender } = render(draw(40));
    const scroller = screen.getByRole("list", { name: "Rows" }).parentElement as HTMLElement;
    expect(screen.getByText("Row 1")).toBeInTheDocument();

    // Scroll 0 -> 160 inside the same [0, 21) window (viewport 480, rowHeight 40).
    scroller.scrollTop = 160;
    fireEvent.scroll(scroller);
    expect(screen.getByText("Row 1")).toBeInTheDocument();

    // Shrinking rowHeight to 32 without resizing viewport advances first to index 1.
    rerender(draw(32));
    expect(screen.queryByText("Row 1")).not.toBeInTheDocument();

    // Returning to scrollTop 0 must invalidate and remount Row 1 even though scroll started at 0.
    scroller.scrollTop = 0;
    fireEvent.scroll(scroller);
    expect(screen.getByText("Row 1")).toBeInTheDocument();
  });
});
