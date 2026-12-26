import { describe, expect, it } from "vitest";
import type { FileControl } from "@/lib/viewers/file-frame";
import { fitControls, isPress, shownPress } from "./fit-controls";

const one = (id: string, more: Partial<FileControl> = {}): FileControl => ({
  id,
  label: id,
  icon: "·",
  run: () => {},
  ...more,
});
const ids = (controls: readonly FileControl[]) => controls.map(({ id }) => id).join(" ");

describe("a control's keys", () => {
  const press = (key: string, held: Partial<KeyboardEvent> = {}) =>
    ({
      key,
      code: "",
      ctrlKey: false,
      metaKey: false,
      altKey: false,
      shiftKey: false,
      ...held,
    }) as KeyboardEvent;

  it("are that press alone, with Command for Control, and by the key's place under Option", () => {
    expect(isPress(press("s", { ctrlKey: true }), "Control+S")).toBe(true);
    expect(isPress(press("s", { metaKey: true }), "Control+S")).toBe(true);
    expect(isPress(press("s"), "Control+S")).toBe(false);
    expect(isPress(press("S", { ctrlKey: true, shiftKey: true }), "Control+S")).toBe(false);
    const held = { altKey: true, shiftKey: true };
    expect(isPress(press("Ç", { ...held, code: "KeyC" }), "Alt+Shift+C")).toBe(true);
  });
});

describe("several presses for one control", () => {
  const press = (key: string, held: Partial<KeyboardEvent> = {}) =>
    ({
      key,
      code: "",
      ctrlKey: false,
      metaKey: false,
      altKey: false,
      shiftKey: false,
      ...held,
    }) as KeyboardEvent;

  it("are each of them, with Plus for the + key whether or not it takes Shift", () => {
    const zoomIn = "= Plus";
    expect(isPress(press("="), zoomIn)).toBe(true);
    expect(isPress(press("+"), zoomIn)).toBe(true);
    expect(isPress(press("+", { shiftKey: true }), zoomIn)).toBe(true);
    expect(isPress(press("+", { ctrlKey: true }), zoomIn)).toBe(false);
    expect(isPress(press("+", { ctrlKey: true, shiftKey: true }), "Control+Plus")).toBe(true);
    // Shift counts for every other key.
    expect(isPress(press("=", { shiftKey: true }), zoomIn)).toBe(false);
  });

  it("show the first in a menu", () => {
    expect(shownPress("= Plus")).toBe("=");
    expect(shownPress("Control+Plus")).toBe("Control +");
    expect(shownPress("Alt+Shift+C")).toBe("Alt Shift C");
  });
});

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

  it("lets those that may go for the title go out of their group, first under More", () => {
    const zoom = { group: "zoom" };
    const controls = [
      one("undo"),
      one("minus", { ...zoom, spare: true }),
      one("level", { ...zoom, text: "100%" }),
      one("plus", { ...zoom, spare: true }),
      one("about", { at: "more" }),
    ];
    const { bar, more } = fitControls(controls, 400, true);
    expect([ids(bar), ids(more)]).toEqual(["undo level", "minus plus about"]);
  });
});
