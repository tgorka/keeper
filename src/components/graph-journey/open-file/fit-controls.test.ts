import { describe, expect, it } from "vitest";
import type { FileControl } from "@/lib/viewers/file-frame";
import { fitControls } from "./fit-controls";

const one = (id: string, more: Partial<FileControl> = {}): FileControl => ({
  id,
  label: id,
  icon: "·",
  run: () => {},
  ...more,
});
const ids = (controls: readonly FileControl[]) => controls.map(({ id }) => id).join(" ");

describe("what fits in the bar", () => {
  it("shows from the first on, and has the rest under More before what asks to be there", () => {
    const controls = [one("undo"), one("redo"), one("about", { at: "more" }), one("paper")];
    const wide = fitControls(controls, 400);
    expect([ids(wide.bar), ids(wide.more)]).toEqual(["undo redo paper", "about"]);
    const narrow = fitControls(controls, 70);
    expect([ids(narrow.bar), ids(narrow.more)]).toEqual(["undo redo", "paper about"]);
  });

  it("keeps a group together, and lets nothing later stand before it", () => {
    const zoom = { group: "zoom" };
    const controls = [
      one("undo"),
      one("minus", zoom),
      one("level", { ...zoom, text: "100%" }),
      one("plus", zoom),
      one("paper"),
    ];
    const { bar, more } = fitControls(controls, 100);
    expect([ids(bar), ids(more)]).toEqual(["undo", "minus level plus paper"]);
    expect(ids(fitControls(controls, 400).bar)).toBe("undo minus level plus paper");
  });
});
