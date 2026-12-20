/**
 * The windowed list (journey E02-REQ-29; RJ/AD-11): the whole length for assistive technology, at
 * most `MAX_MOUNTED` rows in the DOM, later rows on scroll, `onNearEnd` only while more exist, and
 * `↑`/`↓` between rows.
 */
import { fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { describe, expect, it, vi } from "vitest";
import { MAX_MOUNTED, VirtualList } from "./virtual-list";

const ROWS = Array.from({ length: 97 }, (_, i) => ({ id: `r${i}`, title: `Row ${i + 1}` }));

function List(props: { items?: typeof ROWS; total?: number; onNearEnd?: () => void }) {
  const items = props.items ?? ROWS;
  return (
    <VirtualList
      items={items}
      total={props.total ?? items.length}
      rowHeight={40}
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
});
