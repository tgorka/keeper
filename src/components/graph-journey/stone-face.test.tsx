/** How many rows the open stone lists: all that fit whole, and nothing of its height left over. */
import { fireEvent, render, screen } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";
import { FaceList, type Pitch } from "./stone-face";

afterEach(() => vi.restoreAllMocks());

const items = Array.from({ length: 30 }, (_, at) => `row ${at}`);

/** The list at its reading size, `height` px tall with its two 10 px insets. */
function list(height: number, reading = true, pitch: Pitch = { share: 0, least: 34, most: 34 }) {
  vi.spyOn(Element.prototype, "clientHeight", "get").mockReturnValue(height);
  render(
    <FaceList
      items={items}
      total={items.length}
      more={false}
      failed={false}
      label="entries"
      idOf={(item) => item}
      pitch={pitch}
      reading={reading}
      startAt={0}
      onTop={() => {}}
      onMore={() => {}}
      onRetry={() => {}}
      pager={{ next: "Next files", first: "Back to first file" }}
      measure={() => {}}
      renderRow={(item) => <span>{item}</span>}
    />,
  );
  const shown = Number.parseFloat(screen.getAllByRole("listitem")[0].style.height);
  return {
    pitch: shown,
    rows: Math.round((height - 20) / shown),
    left: height - 20 - shown * Math.floor((height - 20) / shown + 0.001),
  };
}

describe("the list at its reading size", () => {
  it.each([
    [355, 9],
    [379, 10],
    [391, 10],
    [433, 12],
    [488, 13],
  ])("of %i px shows %i whole rows and wastes none of it", (height, rows) => {
    const said = list(height);
    expect(said.rows).toBe(rows);
    expect(said.left).toBeLessThan(1);
    expect(said.pitch).toBeGreaterThanOrEqual(34);
  });

  it("does not pull the rows of a very low list apart", () => {
    expect(list(80).pitch).toBe(40);
  });
});

describe("rows of 48 px", () => {
  const MATCH: Pitch = { share: 0, least: 48, most: 48 };
  it("go as many as are nearest with a mouse, and never under their height with a finger", () => {
    expect(list(300, false, MATCH).rows).toBe(6);
    document.body.replaceChildren();
    const said = list(300, false, { ...MATCH, touch: true });
    expect(said.rows).toBe(5);
    expect(said.pitch).toBeGreaterThanOrEqual(48);
  });

  it("are 44 px at least under a finger, at the reading size too", () => {
    const TOUCHED: Pitch = { share: 0, least: 44, most: 44, touch: true };
    expect(list(379, true, TOUCHED).pitch).toBeGreaterThanOrEqual(44);
  });
});

describe("FaceList scroll smoothness", () => {
  it("moves the scrollbar thumb imperatively on intra-row scrolls without re-rendering rows", () => {
    vi.spyOn(Element.prototype, "clientHeight", "get").mockReturnValue(220);
    vi.spyOn(Element.prototype, "scrollHeight", "get").mockReturnValue(30 * 40 + 20);
    const onTop = vi.fn();
    let row0Renders = 0;
    const { container } = render(
      <FaceList
        items={items}
        total={items.length}
        more={false}
        failed={false}
        label="entries"
        idOf={(item) => item}
        pitch={{ share: 0, least: 40, most: 40 }}
        startAt={0}
        onTop={onTop}
        onMore={() => {}}
        onRetry={() => {}}
        pager={{ next: "Next files", first: "Back to first file" }}
        measure={() => {}}
        renderRow={(item) => {
          if (item === "row 0") row0Renders += 1;
          return <span>{item}</span>;
        }}
      />,
    );
    const scroller = container.querySelector<HTMLElement>(".journey-face-scroller") as HTMLElement;
    const thumb = container.querySelector<HTMLElement>(".journey-face-thumb") as HTMLElement;
    expect(thumb).not.toBeNull();
    // Scroll past top=1 once so `journey-fade-above` flips on, then scroll inside the same row.
    scroller.scrollTop = 2;
    fireEvent.scroll(scroller);
    const rendersAfterFade = row0Renders;
    const thumbAt2 = thumb.style.transform;

    scroller.scrollTop = 10;
    fireEvent.scroll(scroller);
    scroller.scrollTop = 16;
    fireEvent.scroll(scroller);

    expect(row0Renders).toBe(rendersAfterFade);
    expect(thumb.style.transform).not.toBe(thumbAt2);
    expect(onTop).toHaveBeenLastCalledWith(16);
  });
});
