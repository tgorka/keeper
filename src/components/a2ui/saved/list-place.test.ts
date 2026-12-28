import { afterEach, describe, expect, it } from "vitest";
import { focusOn, intoSight } from "./list-place";

/** A list 300 high that is scrolled by 200, its row at `top` of what is seen of it. */
function begin(top: number, height = 50) {
  const around = document.body.appendChild(document.createElement("div"));
  const box = around.appendChild(document.createElement("div"));
  const row = box.appendChild(document.createElement("button"));
  for (const one of [around, box]) one.style.overflowY = "auto";
  Object.defineProperty(box, "scrollHeight", { value: 2000 });
  Object.defineProperty(box, "clientHeight", { value: 300 });
  box.scrollTop = 200;
  box.getBoundingClientRect = () => new DOMRect(0, 100, 400, 300);
  row.getBoundingClientRect = () => new DOMRect(0, 100 + top, 400, height);
  return { around, box, row };
}

afterEach(() => document.body.replaceChildren());

describe("a row of the list comes into sight (D-125)", () => {
  it.each([
    ["is left where it is seen", 120, 50, 200],
    ["comes out from under the heading that stays", 10, 50, 170],
    ["comes up from below, over the button that may be there", 280, 50, 278],
    ["shows its beginning where it is higher than the list", 200, 400, 360],
    ["has no place while it is hidden", -500, 0, 200],
  ])("%s", (_, top, height, scrolled) => {
    const { around, box, row } = begin(top, height);
    focusOn(row);
    expect(row).toHaveFocus();
    expect([box.scrollTop, around.scrollTop]).toEqual([scrolled, 0]);
  });

  it("or stands at its top where that is asked", () => {
    const { box, row } = begin(150);
    intoSight(row, "atTop");
    expect(box.scrollTop).toBe(350);
  });
});
