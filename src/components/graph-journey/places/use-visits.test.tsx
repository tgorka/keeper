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

  /** The visits behind, the nearest first. */
  const behind = (visits: UseVisits) => [...visits.all().back].reverse();
  const all = (visits: UseVisits) => {
    const { back, forward } = visits.all();
    return [back, forward].map((stack) => stack.map(({ title }) => title));
  };

  it("goes straight to a listed visit, with those between ahead", () => {
    const { result, press } = been("A", "B", "C", "D");
    const screen = on("E");
    expect(press((v) => [v.goBack(screen, behind(v)[2])])).toEqual(["B"]);
    expect(all(result.current)).toEqual([["A"], ["E", "D", "C"]]);
  });

  it("does nothing for a choice that is not there any more", () => {
    const { result, press } = been("A", "B", "C");
    const screen = on("D");
    const [, chosen] = behind(result.current);
    expect(press((v) => [v.goBack(screen, chosen), v.goBack(screen, chosen)])).toEqual(["B", null]);
    expect(all(result.current)).toEqual([["A"], ["D", "C"]]);
    expect(press((v) => [v.goBack(on("B"), on("A"))])).toEqual([null]);
  });

  it("goes on from where a step was going, which is what is listed then", () => {
    const { result, press } = been("A", "B", "C", "D");
    const screen = on("E");
    press((v) => [v.goBack(screen)]);
    expect(behind(result.current).map(({ title }) => title)).toEqual(["C", "B", "A"]);
    expect(press((v) => [v.goBack(screen, behind(v)[1])])).toEqual(["B"]);
    expect(all(result.current)).toEqual([["A"], ["E", "D", "C"]]);
  });

  it("starts from the stone still on screen when the new one has not come", () => {
    const { result, leave, press } = been("A", "B");
    const screen = on("C");
    leave(screen);
    expect(behind(result.current).map(({ title }) => title)).toEqual(["C", "B", "A"]);
    expect(press((v) => [v.goBack(screen, behind(v)[2])])).toEqual(["A"]);
    expect(all(result.current)).toEqual([[], ["C", "B"]]);
  });

  it("passes over a chosen one that is gone to the next one farther", () => {
    const { result, press } = been("A", "B", "gone", "C", "D");
    const screen = on("E");
    expect(press((v) => [v.goBack(screen, behind(v)[2]), v.passOver(on("gone"))])).toEqual([
      "gone",
      "B",
    ]);
    expect(all(result.current)).toEqual([["A"], ["E", "D", "C"]]);
  });

  it("stays, with those between behind, when nothing lies farther than the gone one", () => {
    const { result, press } = been("gone", "C", "D");
    const screen = on("E");
    expect(press((v) => [v.goBack(screen, behind(v)[2]), v.passOver(on("gone"))])).toEqual([
      "gone",
      null,
    ]);
    expect(all(result.current)).toEqual([["C", "D"], []]);
  });

  it("passes over a gone one ahead in the same way", () => {
    const { result, press } = been("A", "B", "gone", "C");
    press((v) => [v.goBack(on("D"), behind(v)[3])]);
    const here = on("A");
    expect(press((v) => [v.goForward(here, v.all().forward[2]), v.passOver(on("gone"))])).toEqual([
      "gone",
      "C",
    ]);
    expect(all(result.current)).toEqual([["A", "B"], ["D"]]);
  });

  it("handles two quick room steps and passes over an unavailable room", () => {
    const room = (view: string, title: string): Visit => ({
      ...on("Notes"),
      stand: { at: "room", view },
      file: null,
      title,
    });
    const { result, leave, press } = been("Notes");
    leave(room("graph", "Graph"));
    leave(room("files", "Files"));
    // Rapid double-Back before the screen switches off Chats.
    expect(
      press((v) => [v.goBack(room("inbox", "Chats")), v.goBack(room("inbox", "Chats"))]),
    ).toEqual(["Files", "Graph"]);
    // Graph turns out unavailable: passOver lands on Notes and drops Graph.
    expect(press((v) => [v.passOver(room("graph", "Graph"))])).toEqual(["Notes"]);
    expect(all(result.current)).toEqual([[], ["Chats", "Files"]]);
  });
});
