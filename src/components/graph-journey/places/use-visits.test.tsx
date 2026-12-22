/** The hook over `visits.ts`: presses that come before the map has moved (E06-REQ-06). */
import { act, renderHook } from "@testing-library/react";
import { describe, expect, it } from "vitest";
import { type KeptTops, NO_TOPS } from "../river-stone-face";
import { FIRST_REQUEST } from "../use-river";
import { type UseVisits, useVisits } from "./use-visits";
import type { Visit } from "./visits";

/** The current stone's list, scrolled to `top`. */
const at = (top: number): KeptTops => ({ ...NO_TOPS, entries: { key: "", top } });

const on = (focus: string, row: string | null = null): Visit => ({
  stand: { at: "map" },
  request: { ...FIRST_REQUEST, focus },
  title: focus,
  filter: null,
  row: row === null ? null : { id: row, holder: focus },
  through: null,
  tops: at(0),
  bankOffset: 0,
});

/** A window that went through `stones`, and stands on the stone after them. */
function been(...stones: string[]) {
  const { result } = renderHook(() => useVisits());
  // Several presses in one tick: no render between them.
  const leave = (...froms: Visit[]) =>
    act(() => {
      for (const from of froms) result.current.leave(from);
    });
  const press = (presses: (visits: UseVisits) => (Visit | null)[]) => {
    let answers: (Visit | null)[] = [];
    act(() => {
      answers = presses(result.current);
    });
    return answers.map((visit) => visit?.title ?? null);
  };
  const shown = () => [result.current.back?.title ?? null, result.current.forward?.title ?? null];
  for (const stone of stones) leave(on(stone));
  return { result, leave, press, shown };
}

describe("useVisits", () => {
  it("offers what Back and Forward return to, with actions that stay the same", () => {
    const { result, press, shown } = been("Work", "Messages");
    const { leave, goBack, goForward, passOver, drop } = result.current;
    expect(shown()).toEqual(["Messages", null]);
    expect(press((v) => [v.goBack(on("Sync"))])).toEqual(["Messages"]);
    expect(shown()).toEqual(["Work", "Sync"]);
    expect(result.current).toMatchObject({ leave, goBack, goForward, passOver, drop });
  });

  it("takes two quick steps as two, though the old stone is still on screen", () => {
    const { press, shown } = been("A", "B", "C");
    const screen = on("D");
    expect(press((v) => [v.goBack(screen), v.goBack(screen)])).toEqual(["C", "B"]);
    expect(shown()).toEqual(["A", "C"]);
    // Landed on B: the way forward holds every stone of the way back.
    expect(press((v) => [v.goForward(on("B")), v.goForward(on("B"))])).toEqual(["C", "D"]);
    expect(shown()).toEqual(["C", null]);
  });

  it("takes two quick steps as two when the caller says where the first was going", () => {
    const { press, shown } = been("A", "B", "C");
    expect(press((v) => [v.goBack(on("D")), v.goBack(on("C"))])).toEqual(["C", "B"]);
    expect(shown()).toEqual(["A", "C"]);
  });

  it("steps back and forward again before the map moved", () => {
    const { press, shown } = been("A", "B");
    const screen = on("C");
    expect(press((v) => [v.goBack(screen), v.goForward(screen)])).toEqual(["B", "C"]);
    expect(shown()).toEqual(["B", null]);
  });

  it("goes on from the file it landed on, also once another row is selected there", () => {
    const { leave, press, shown } = been("A");
    // From one file to another of the same folder, back, then the second picked on the stone.
    leave(on("Work", "one"));
    expect(press((v) => [v.goBack(on("Work", "two"))])).toEqual(["Work"]);
    leave(on("Work", "two"));
    expect(shown()).toEqual(["Work", null]);
    expect(press((v) => [v.goBack(on("Notes")), v.goBack(on("Work", "two"))])).toEqual([
      "Work",
      "A",
    ]);
  });

  it("returns to the stone still on screen when Back comes before the new one", () => {
    const { leave, press, shown } = been("A", "B");
    expect(press((v) => [v.goBack(on("C"))])).toEqual(["B"]);
    // From B to somewhere new, and back at once: B, with its way forward, not A.
    leave(on("B"));
    expect(press((v) => [v.goBack(on("B"))])).toEqual(["B"]);
    expect(shown()).toEqual(["A", "C"]);
    expect(press((v) => [v.goBack(on("B"))])).toEqual(["A"]);
  });

  it("remembers a stone once when it is pressed twice", () => {
    const { leave, press, shown } = been("A");
    leave(on("B"), on("B"));
    expect(press((v) => [v.goBack(on("C")), v.goBack(on("B"))])).toEqual(["B", "A"]);
    expect(shown()).toEqual([null, "B"]);
  });

  it("forgets a step that never landed when the person goes on from the stone they saw", () => {
    const { press, shown } = been("A", "B");
    press((v) => {
      v.goBack(on("C"));
      v.leave(on("C"));
      return [];
    });
    expect(shown()).toEqual(["C", null]);
    expect(press((v) => [v.goBack(on("D")), v.goBack(on("C")), v.goBack(on("B"))])).toEqual([
      "C",
      "B",
      "A",
    ]);
  });

  it("passes over a stone that is gone, and stays when nothing is left", () => {
    const { press, shown } = been("A", "gone", "B", "gone");
    const screen = on("C");
    expect(press((v) => [v.goBack(screen), v.passOver(on("gone"))])).toEqual(["gone", "B"]);
    expect(shown()).toEqual(["A", "C"]);
    expect(press((v) => [v.goBack(on("B")), v.goBack(on("A"))])).toEqual(["A", null]);
    expect(shown()).toEqual([null, "B"]);

    const only = been("gone");
    expect(only.press((v) => [v.goBack(screen), v.passOver(on("gone"))])).toEqual(["gone", null]);
    expect(only.shown()).toEqual([null, null]);
  });

  it("passes over a gone stone the same way when it steps forward", () => {
    const { press, shown } = been("A", "gone", "B");
    press((v) => [v.goBack(on("C")), v.goBack(on("B")), v.goBack(on("gone"))]);
    expect(press((v) => [v.goForward(on("A")), v.passOver(on("gone"))])).toEqual(["gone", "B"]);
    expect(shown()).toEqual(["A", "C"]);
  });

  it("lands on the first of two quick steps when the second leads to a gone stone", () => {
    const { press, shown } = been("gone", "B");
    const screen = on("C");
    expect(press((v) => [v.goBack(screen), v.goBack(screen), v.passOver(on("gone"))])).toEqual([
      "B",
      "gone",
      "B",
    ]);
    expect(shown()).toEqual([null, "C"]);
  });

  it("hears nothing about a stone a later step has left behind", () => {
    const { press, shown } = been("A", "B");
    const screen = on("C");
    expect(press((v) => [v.goBack(screen), v.goBack(screen), v.passOver(on("B"))])).toEqual([
      "B",
      "A",
      null,
    ]);
    expect(shown()).toEqual([null, "B"]);
  });

  it("drops what was deleted, and offers no step to where the person was taken", () => {
    const { press, shown } = been("A", "Work");
    press((v) => {
      v.drop((visit) => visit.request.focus === "Harbor plan", on("Work"));
      return [];
    });
    expect(shown()).toEqual(["A", null]);
  });
});
