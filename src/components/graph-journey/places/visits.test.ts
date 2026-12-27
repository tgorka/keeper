/** Back and Forward, as EXPERIENCE.md › Back and Forward says it (E06-REQ-06, E06-REQ-07). */
import { describe, expect, it } from "vitest";
import { type KeptTops, NO_TOPS } from "../river-stone-face";
import { NO_QUESTION, type SearchQuestion } from "../search-question";
import { NO_FILTERS } from "../use-finder";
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
  stepTo,
  type Visit,
  type Visits,
} from "./visits";

/** The current stone's list, scrolled to `top`. */
const scrolled = (top: number): KeptTops => ({ ...NO_TOPS, entries: { key: "", top } });

function on(focus: string, how: Partial<Visit> = {}): Visit {
  return {
    stand: { at: "map" },
    request: { ...FIRST_REQUEST, focus },
    title: focus,
    filter: null,
    row: null,
    through: null,
    tops: scrolled(0),
    bankOffset: 0,
    ...how,
  };
}
const at = (title: string, stand: Stand, how: Partial<Visit> = {}) =>
  on("Work", { stand, title, ...how });
const place = (id: string, onlyFresh = false) => at(id, { at: "place", id, onlyFresh });
const room = (view: string, title: string, how: Partial<Visit> = {}) =>
  on("Work", { stand: { at: "room", view }, file: null, title, ...how });
const answer = (question: Partial<SearchQuestion>, saved: string | null = null) =>
  at("harbor", { at: "answer", question: { ...NO_QUESTION, ...question }, saved });
const row = (id: string) => ({ id, holder: "Work" });
const titles = (visits: Visits) => [
  visits.back.map((visit) => visit.title),
  visits.forward.map((visit) => visit.title),
];

describe("visits", () => {
  it("tells one conversation on a drawn face from another, also when what lay between them is gone", () => {
    const talk = (threadId: string) =>
      at(threadId, {
        at: "place",
        id: "conversation",
        onlyFresh: false,
        kept: { row: null, top: 0, at: { environmentId: "env", threadId } },
      });
    const visits = [on("Root"), talk("a"), on("Gone")].reduce(leave, NO_VISITS);
    const left = drop(visits, ({ title }) => title === "Gone", talk("b"));
    expect(stepBack(left, talk("b")).to?.title).toBe("a");
    expect(sameVisit(talk("a"), talk("a"))).toBe(true);
  });

  it("walks the owner's detour back as it was, forward again, and forgets it on a new turn", () => {
    const root = on("All drives");
    const file = on("Work", {
      request: { ...FIRST_REQUEST, focus: "Work", depth: 2, page: 1, minPriority: "low" },
      filter: { open: true, text: "harbor", scope: "subtree", filters: NO_FILTERS },
      row: row("brief"),
      through: "brief",
      tops: scrolled(1360),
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
    const back = stepBack(visits, on("Harbor", { tops: scrolled(80) }));
    const again = stepForward(back.visits, on("Work", { tops: scrolled(240) }));
    expect(again.to?.tops.entries.top).toBe(80);
    expect(stepBack(again.visits, on("Harbor")).to?.tops.entries.top).toBe(240);
  });

  it("counts an open file as a step of its own, on the stone it was opened on", () => {
    const file = (id: string) =>
      on("Work", { title: id, file: { node: { id }, path: [], over: null } as never });
    const opened = leave(leave(NO_VISITS, on("Notes")), on("Work"));
    const closed = stepBack(opened, file("plan.md"));
    expect([closed.to?.title, closed.to?.file ?? null]).toEqual(["Work", null]);
    expect(stepForward(closed.visits, on("Work")).to?.title).toBe("plan.md");
    // From one file to another, and back to the first.
    expect(sameVisit(file("plan.md"), file("tide.rs"))).toBe(false);
    expect(titles(leave(opened, file("plan.md")))[0]).toEqual(["Notes", "Work", "plan.md"]);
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
      on("Work", { tops: scrolled(10) }),
      on("Harbor plan", { row: row("a") }),
      on("Harbor plan"),
      on("Work", { tops: scrolled(90) }),
      on("Notes"),
    ].reduce(leave, NO_VISITS);
    const left = drop(trail, gone);
    expect(titles(left)).toEqual([["All drives", "Work", "Notes"], []]);
    expect(left.back[1].tops.entries.top).toBe(90);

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
    expect(stepBack(visits, on("Work", { tops: scrolled(5) })).to?.title).toBe("Notes");
    const none = stepForward(visits, on("Work"));
    expect(none.to).toBeNull();
    expect(titles(none.visits)).toEqual([["Notes", "Work"], []]);
  });

  it.each<[string, Visit, Visit, boolean]>([
    ["the same stone, had another way", on("Work"), on("Work", { tops: scrolled(9) }), true],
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
      "the same room over different map focus, row, file, or inner place",
      room("files", "Files", {
        stand: { at: "room", view: "files", place: { folderId: "a" } },
        request: { ...FIRST_REQUEST, focus: "Work" },
        row: row("r1"),
      }),
      room("files", "Files", {
        stand: { at: "room", view: "files", place: { folderId: "b" } },
        request: { ...FIRST_REQUEST, focus: "Notes" },
        row: { id: "r2", holder: "Notes", connections: { offset: 0 } },
        file: { node: { id: "f1" }, path: [], over: null } as never,
      }),
      true,
    ],
    ["two different rooms", room("files", "Files"), room("inbox", "Chats"), false],
    ["a room and the map under it", room("files", "Files"), on("Work"), false],
    ["a room and a place", room("files", "Files"), place("Messages"), false],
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

describe("a choice of the visits that way", () => {
  const four = ["A", "B", "C", "D"].map((title) => on(title)).reduce(leave, NO_VISITS);

  it("leads straight to one of them as single steps would", () => {
    const { visits, to } = stepTo(four, on("E"), "back", 1);
    expect(to?.title).toBe("B");
    expect(titles(visits)).toEqual([["A"], ["E", "D", "C"]]);
    const again = stepTo(visits, on("B"), "forward", 0);
    expect(again.to?.title).toBe("E");
    expect(titles(again.visits)).toEqual([["A", "B", "C", "D"], []]);
  });

  it("moves nothing where it runs out", () => {
    expect(stepTo(four, on("E"), "forward", 0)).toEqual({ visits: four, to: null });
    expect(stepTo(four, on("E"), "back", -1)).toEqual({ visits: four, to: null });
  });

  it("walks Map -> Files -> Chats -> Back -> Back -> Forward -> Forward and drops unavailable rooms", () => {
    const map = on("Notes", { row: row("brief"), tops: scrolled(120) });
    const files = room("files", "Files");
    const chats = room("inbox", "Chats");
    const visits = leave(leave(NO_VISITS, map), files);

    const b1 = stepBack(visits, chats);
    expect(b1.to).toEqual(files);
    expect(titles(b1.visits)).toEqual([["Notes"], ["Chats"]]);

    const b2 = stepBack(b1.visits, files);
    expect(b2.to).toEqual(map);
    expect(titles(b2.visits)).toEqual([[], ["Chats", "Files"]]);

    const f1 = stepForward(b2.visits, map);
    expect(f1.to).toEqual(files);
    const f2 = stepForward(f1.visits, files);
    expect(f2.to).toEqual(chats);
    expect(titles(f2.visits)).toEqual([["Notes", "Files"], []]);

    // Dropping an unavailable room collapses identical rooms on either side of it.
    const trail = [map, files, room("graph", "Graph"), files].reduce(leave, NO_VISITS);
    const cleaned = drop(trail, (v) => v.stand.at === "room" && v.stand.view === "graph", chats);
    expect(titles(cleaned)).toEqual([["Notes", "Files"], []]);
  });
});
