/** The second press of a double click or a double tap falls on the page the first one opened (story 3.4). */
import { describe, expect, it, vi } from "vitest";
import { MemoryModel } from "./test/memory-model";
import {
  down,
  draw,
  type Kind,
  line,
  mount,
  move,
  type Spot,
  strokes,
  surfaceTests,
  up,
  wait,
} from "./test/surface";

surfaceTests();

/** A press as a hand makes it: it lasts a moment, and its tip slips a little. */
function press(type: Kind, at: Spot, lasts = 90, slip = 0) {
  down(type, 5, at);
  wait(lasts / 2);
  if (slip > 0) {
    move(type, 5, [at[0] + slip, at[1]]);
  }
  wait(lasts / 2);
  up(type, 5, [at[0] + slip, at[1]]);
}

const HANDS: readonly Kind[] = ["mouse", "pen", "touch"];
const drawing = (type: Kind) => (type === "touch" ? { fingerDraws: true } : {});

describe("the press that opened a page, made twice", () => {
  for (const type of HANDS) {
    it(`leaves nothing: ${type}`, () => {
      const model = new MemoryModel();
      const onTouch = vi.fn();
      mount(model, drawing(type), { openFor: 150, onTouch });
      const before = model.doc;
      press(type, [300, 300]);
      wait(1000);
      expect(strokes(model)).toEqual([]);
      // Nothing to send, nothing to take back, and the page is as long as it was.
      expect(model.doc).toBe(before);
      expect(model.canUndo).toBe(false);
      expect(onTouch).not.toHaveBeenCalled();
    });

    it(`leaves nothing when the tip slips by a pixel or two: ${type}`, () => {
      const model = new MemoryModel();
      mount(model, drawing(type), { openFor: 150 });
      press(type, [300, 300], 90, 2);
      expect(strokes(model)).toEqual([]);
    });

    it(`keeps what is written at once: ${type}`, () => {
      const model = new MemoryModel();
      mount(model, drawing(type), { openFor: 20 });
      draw(type, 5, line(300, 300, 312, 306, 4));
      expect(strokes(model)).toHaveLength(1);
    });

    it(`keeps a dot made a second later: ${type}`, () => {
      const model = new MemoryModel();
      mount(model, drawing(type), { openFor: 150 });
      press(type, [300, 300]);
      wait(1000);
      press(type, [300, 300]);
      expect(strokes(model).map((s) => s.points)).toEqual([[0, 0, 0, 0]]);
    });
  }

  it("counts from where the press began, not from where it ended", () => {
    const model = new MemoryModel();
    mount(model, {}, { openFor: 590 });
    press("pen", [300, 300]);
    expect(strokes(model)).toEqual([]);
    press("pen", [300, 300]);
    expect(strokes(model)).toHaveLength(1);
  });

  it("keeps a dot that was pressed for long: nobody opens a page like that", () => {
    const model = new MemoryModel();
    mount(model, { shapeHold: false }, { openFor: 100 });
    press("pen", [300, 300], 700);
    expect(strokes(model)).toHaveLength(1);
  });

  it("takes the wet ink off the native layer, and says no other word to it", () => {
    const model = new MemoryModel();
    const native = {
      drawing: true,
      subscribe: () => () => {},
      setStyle: vi.fn(),
      dried: vi.fn(),
      hide: vi.fn(),
      release: vi.fn(),
    };
    mount(model, {}, { openFor: 150, native });
    const styles = native.setStyle.mock.calls.length;
    press("pen", [300, 300]);
    wait(100);
    expect(strokes(model)).toEqual([]);
    expect(native.dried).toHaveBeenCalledTimes(1);
    expect(native.hide).not.toHaveBeenCalled();
    expect(native.setStyle).toHaveBeenCalledTimes(styles);
  });
});
