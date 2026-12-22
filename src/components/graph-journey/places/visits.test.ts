/** Back and Forward, as EXPERIENCE.md › Back and Forward says it (E06-REQ-06, E06-REQ-07). */
import { describe, expect, it } from "vitest";
import { NO_QUESTION, type SearchQuestion } from "../search-question";
import { FIRST_REQUEST } from "../use-river";
import {
  drop,
  leave,
  MOST_VISITS,
  NO_VISITS,
  type Stand,
  sameVisit,
  step,
  stepBack,
  stepForward,
  type Visit,
  type Visits,
} from "./visits";

function on(focus: string, how: Partial<Visit> = {}): Visit {
  return {
    stand: { at: "map" },
    request: { ...FIRST_REQUEST, focus },
    title: focus,
    filter: null,
    row: null,
    through: null,
    scrollTop: 0,
    bankOffset: 0,
    ...how,
  };
}
const at = (title: string, stand: Stand, how: Partial<Visit> = {}) =>
  on("Work", { stand, title, ...how });
const place = (id: string, onlyFresh = false) => at(id, { at: "place", id, onlyFresh });
const answer = (question: Partial<SearchQuestion>, saved: string | null = null) =>
  at("harbor", { at: "answer", question: { ...NO_QUESTION, ...question }, saved });
const row = (id: string) => ({ id, holder: "Work" });
const titles = (visits: Visits) => [
  visits.back.map((visit) => visit.title),
  visits.forward.map((visit) => visit.title),
];

describe("visits", () => {
  it("walks the owner's detour back as it was, forward again, and forgets it on a new turn", () => {
    const root = on("All drives");
    const file = on("Work", {
      request: { ...FIRST_REQUEST, focus: "Work", depth: 2, page: 1, minPriority: "low" },
      filter: { open: true, text: "harbor", scope: "subtree" },
      row: row("brief"),
      through: "brief",
      scrollTop: 1360,
      bankOffset: 4,
    });
    const messages = { ...place("Messages", true), through: "m2" };
    const linked = on("Harbor plan", { row: { id: "plan.pdf", holder: "Harbor plan" } });
    const found = answer({ text: "harbor", tags: ["port"] });

    let visits = [root, file, messages, linked].reduce(leave, NO_VISITS);
    let here = found;
    for (const expected of [linked, messages, file, root]) {
      const back = stepBack(visits, here);
      expect(back.to).toEqual(expected);
      visits = back.visits;
      here = expected;
    }
    expect(stepBack(visits, here).to).toBeNull();

    // Forward in the order they came, each with what it was left with.
    const forward = stepForward(visits, here);
    expect(forward.to).toEqual(file);
    expect(stepForward(forward.visits, file).to).toEqual(messages);

    visits = leave(forward.visits, file);
    expect(titles(visits)).toEqual([["All drives", "Work"], []]);
    expect(stepForward(visits, place("Settings")).to).toBeNull();
  });

  it("brings back what the person changed on a visit they had stepped back to", () => {
    const visits = leave(NO_VISITS, on("Work"));
    const back = stepBack(visits, on("Harbor", { scrollTop: 80 }));
    const again = stepForward(back.visits, on("Work", { scrollTop: 240 }));
    expect(again.to?.scrollTop).toBe(80);
    expect(stepBack(again.visits, on("Harbor")).to?.scrollTop).toBe(240);
  });

  it("keeps the last hundred: the oldest goes", () => {
    let visits = NO_VISITS;
    for (let i = 0; i <= MOST_VISITS; i += 1) visits = leave(visits, on(`stone ${i}`));
    expect(visits.back).toHaveLength(MOST_VISITS);
    expect(visits.back[0].title).toBe("stone 1");

    let here = on("the end");
    for (let i = 0; i < MOST_VISITS; i += 1) {
      const back = stepBack(visits, here);
      visits = back.visits;
      here = back.to ?? here;
    }
    expect(here.title).toBe("stone 1");
    expect(visits.back).toHaveLength(0);
    expect(visits.forward).toHaveLength(MOST_VISITS);
  });

  it("passes over a gone stone in the middle, and keeps one of what stood on both its sides", () => {
    const gone = (visit: Visit) => visit.request.focus === "Harbor plan";
    const trail = [
      on("All drives"),
      on("Work", { scrollTop: 10 }),
      on("Harbor plan", { row: row("a") }),
      on("Harbor plan"),
      on("Work", { scrollTop: 90 }),
      on("Notes"),
    ].reduce(leave, NO_VISITS);
    const left = drop(trail, gone);
    expect(titles(left)).toEqual([["All drives", "Work", "Notes"], []]);
    expect(left.back[1].scrollTop).toBe(90);

    const { visits } = step(step(trail, on("Sync"), "back").visits, on("Notes"), "back");
    expect(titles(drop(visits, gone))).toEqual([
      ["All drives", "Work"],
      ["Sync", "Notes"],
    ]);
    // Standing on Work after what came next was deleted, Back never offers Work.
    expect(titles(drop(visits, gone, on("Work")))[0]).toEqual(["All drives"]);
  });

  it("never answers the stone the person stands on already", () => {
    const visits: Visits = { back: [on("Notes"), on("Work")], forward: [on("Work")] };
    expect(stepBack(visits, on("Work", { scrollTop: 5 })).to?.title).toBe("Notes");
    const none = stepForward(visits, on("Work"));
    expect(none.to).toBeNull();
    expect(titles(none.visits)).toEqual([["Notes", "Work"], []]);
  });

  it.each<[string, Visit, Visit, boolean]>([
    ["the same stone, had another way", on("Work"), on("Work", { scrollTop: 9 }), true],
    ["another stone", on("Work"), on("Notes"), false],
    [
      "a second file of the same folder",
      on("Work", { row: row("a") }),
      on("Work", { row: row("b") }),
      false,
    ],
    ["the file, then only its folder", on("Work", { row: row("a") }), on("Work"), false],
    ["a place, all or only what is new", place("Messages"), place("Messages", true), true],
    ["two places", place("Messages"), place("Sync"), false],
    ["a place, and the map under it", place("Messages"), on("Work"), false],
    ["the map, and a place over it", on("Work"), place("Messages"), false],
    [
      "one question, whatever it is called or the order it was put together in",
      answer({ text: "harbor", drives: ["a", "b"], tags: ["x", "y"], sentence: "Harbor" }),
      answer({ text: "harbor", drives: ["b", "a"], tags: ["y", "x"] }, "s1"),
      true,
    ],
    [
      "one text, asked in other drives",
      answer({ text: "harbor", drives: ["a"] }),
      answer({ text: "harbor" }),
      false,
    ],
    [
      "one text, under another stone",
      answer({ text: "harbor", under: { id: "Work", title: "Work" } }),
      answer({ text: "harbor", under: { id: "Notes", title: "Notes" } }),
      false,
    ],
    [
      "one text, asked by meaning",
      answer({ text: "a" }),
      answer({ text: "a", how: "words" }),
      false,
    ],
  ])("%s", (_, a, b, same) => {
    expect(sameVisit(a, b)).toBe(same);
    expect(sameVisit(b, a)).toBe(same);
  });
});
