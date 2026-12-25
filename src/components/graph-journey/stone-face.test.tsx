/** How many rows the open stone lists: all that fit whole, and nothing of its height left over. */
import { render, screen } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";
import { FaceList } from "./stone-face";

afterEach(() => vi.restoreAllMocks());

const items = Array.from({ length: 30 }, (_, at) => `row ${at}`);

/** The list at its reading size, `height` px tall with its two 10 px insets. */
function list(height: number, reading = true) {
  vi.spyOn(Element.prototype, "clientHeight", "get").mockReturnValue(height);
  render(
    <FaceList
      width={700}
      items={items}
      total={items.length}
      more={false}
      failed={false}
      label="entries"
      idOf={(item) => item}
      pitch={{ share: 0, least: 34, most: 34 }}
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
  const pitch = Number.parseFloat(screen.getAllByRole("listitem")[0].style.height);
  return {
    pitch,
    rows: Math.round((height - 20) / pitch),
    left: height - 20 - pitch * Math.floor((height - 20) / pitch + 0.001),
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
