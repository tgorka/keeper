/** What a walk writes to the history, and the live document as a place (MW/AD-5). */
import { act, renderHook } from "@testing-library/react";
import { afterEach, beforeAll, describe, expect, it, vi } from "vitest";
import { FEATURE_STONE } from "../pressed";
import { NO_QUESTION } from "../search-question";
import type { HistoryChange, HistoryDoc, PlacesPort } from "./contract";
import { type Stood, useHistoryPlace, visitWriter } from "./use-history";
import type { Came } from "./use-walk";

beforeAll(() => FEATURE_STONE.load());
afterEach(() => {
  vi.useRealTimers();
});

const folder = (focus: string, root = false): Stood => ({
  at: "folder",
  focus,
  link: `keeper://d/a.example/node/${focus}`,
  title: focus,
  root,
});
const place = (id: string): Stood => ({ at: "place", id, title: id });
const asked = (text: string): Stood => ({
  at: "answer",
  question: { ...NO_QUESTION, text },
  title: text,
});

function writing(doc: HistoryDoc | null = { off: false, visits: [] }) {
  const sent: HistoryChange[] = [];
  const history = {
    doc: { get: () => doc, subscribe: () => () => {} },
    change: async (change: HistoryChange) => {
      sent.push(change);
    },
  };
  const came = { current: null as Came | null };
  const writer = visitWriter(history, came);
  const visits = () => sent.flatMap((change) => (change.kind === "visit" ? [change.visit] : []));
  return {
    stand(stands: Stood | null, how: Came | null = null, unfolded = false) {
      came.current = how ?? came.current;
      writer.stands(stands, unfolded);
    },
    file: (name: string) => writer.opened(`keeper://d/a.example/node/${name}`, name),
    titles: () => visits().map(({ title }) => title),
    visits,
  };
}

describe("visitWriter", () => {
  it("writes what the person came to by going, once", () => {
    const { stand, titles } = writing();
    stand(folder("root", true));
    stand(folder("Notes"), "going");
    stand(folder("Notes"));
    stand(place("messages"), "going");
    stand(place("history"), "going");
    stand(folder("root", true), "going");
    expect(titles()).toEqual(["Notes", "messages"]);
  });

  it("writes no step, no restored map and no drive that comes to a stone", () => {
    const { stand, titles } = writing();
    stand(folder("Notes"));
    stand(folder("Work"), "step");
    // A stone that gained a drive is the same one.
    stand(folder("Work+Other"));
    stand(folder("Under"));
    expect(titles()).toEqual([]);
  });

  it("holds a question while the bar is open, and writes the last of them", () => {
    const { stand, titles } = writing();
    stand(folder("Notes"));
    stand(asked("harb"), "going", true);
    stand(null, null, true);
    stand(asked("harbor"), null, true);
    expect(titles()).toEqual([]);
    stand(asked("harbor"));
    expect(titles()).toEqual(["harbor"]);
    stand(asked("ferry"));
    expect(titles()).toEqual(["harbor", "ferry"]);
  });

  it("writes a held question before what the person goes on to", () => {
    const { stand, titles } = writing();
    stand(folder("Notes"));
    stand(asked("harbor"), "going", true);
    stand(folder("Work"), "going");
    expect(titles()).toEqual(["harbor", "Work"]);
  });

  it("forgets a held question that is stepped from, or ended", () => {
    const { stand, titles } = writing();
    stand(folder("Notes"));
    stand(asked("harbor"), "going", true);
    stand(folder("Notes"), "step");
    stand(asked("ferry"), "going", true);
    stand(folder("Notes"));
    expect(titles()).toEqual([]);
  });

  it("writes a held question before the file opened there, each at a moment of its own", () => {
    const { stand, file, titles, visits } = writing();
    stand(folder("Notes"));
    stand(asked("harbor"), "going", true);
    file("plan");
    expect(titles()).toEqual(["harbor", "plan"]);
    expect(visits()[1].what).toMatchObject({ kind: "node", folder: false });
    expect(visits()[1].atMs).toBeGreaterThan(visits()[0].atMs);
  });

  it("sends nothing while the history is off", () => {
    const { stand, file, titles } = writing({ off: true, visits: [] });
    stand(folder("Notes"), "going");
    file("plan");
    expect(titles()).toEqual([]);
  });
});

describe("useHistoryPlace", () => {
  const none: never[] = [];
  const port = (doc: HistoryDoc): PlacesPort => ({
    doc: { get: () => null, subscribe: () => () => {} },
    change: async () => {},
    feeds: { get: () => none, subscribe: () => () => {} },
    history: { doc: { get: () => doc, subscribe: () => () => {} }, change: async () => {} },
  });

  it("is none where nothing is kept", () => {
    const { result } = renderHook(() => useHistoryPlace(undefined, none, { current: () => {} }));
    expect(result.current).toBeNull();
  });

  it("calls yesterday so in the morning, on a map left open overnight", () => {
    vi.useFakeTimers({ now: new Date(2026, 11, 24, 23, 50) });
    const kept = port({
      off: false,
      visits: [{ what: { kind: "place", id: "sync" }, title: "Sync", atMs: Date.now() - 60_000 }],
    });
    const go = { current: () => {} };
    const { result, rerender } = renderHook(() => useHistoryPlace(kept, none, go));
    const first = result.current?.face.rows;
    expect(first?.[0].title).toBe("Today");
    rerender();
    // Nothing changed: the rows are the same ones.
    expect(result.current?.face.rows).toBe(first);
    act(() => {
      vi.advanceTimersByTime(11 * 60_000);
    });
    expect(result.current?.face.rows[0].title).toBe("Yesterday");
  });
});
