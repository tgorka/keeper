/**
 * The window's hold of where the person was: what a change shows until Rust has answered, and what it
 * does not trust. The bounds are Rust's (`keeper_settings::journey_history`); when a document is read and
 * sent is `keep.ts`'s, held by `kept.test.ts`.
 */
import { beforeEach, describe, expect, it, vi } from "vitest";
import type { HistoryDoc, HistoryVisit } from "@/components/graph-journey/places/contract";
import { NO_QUESTION } from "@/components/graph-journey/search-question";

vi.mock("@/lib/ipc/client", () => ({
  journeyHistoryGet: vi.fn(),
  journeyHistoryChange: vi.fn(),
  journeyHistoryWatch: vi.fn(async () => {}),
  frontendErrorReport: vi.fn(async () => {}),
}));

import { journeyHistoryChange, journeyHistoryGet, journeyHistoryWatch } from "@/lib/ipc/client";
import { keepHistory, walked } from "./history";

const place = (id: string, atMs: number): HistoryVisit => ({
  what: { kind: "place", id },
  title: id,
  atMs,
});
const EMPTY: HistoryDoc = { off: false, visits: [] };
const settle = () => new Promise((done) => setTimeout(done, 0));

beforeEach(() => {
  vi.mocked(journeyHistoryWatch).mockResolvedValue(undefined);
});

describe("a change of the history", () => {
  it("puts the newest first and the same twice in a row once", () => {
    const visits = [place("a", 1), place("b", 2), place("b", 3)];
    const doc = visits.reduce((was, visit) => walked(was, { kind: "visit", visit }), EMPTY);
    expect(doc.visits).toEqual([place("b", 3), place("a", 1)]);
  });

  it("takes one out, empties it, and writes nothing while it is off", () => {
    const doc = { off: false, visits: [place("b", 2), place("a", 1)] };
    expect(walked(doc, { kind: "remove", atMs: 2 }).visits).toEqual([place("a", 1)]);
    expect(walked(doc, { kind: "empty" })).toEqual(EMPTY);
    const off = walked(doc, { kind: "turn", off: true });
    expect(off).toEqual({ off: true, visits: [] });
    expect(walked(off, { kind: "visit", visit: place("c", 3) })).toBe(off);
  });
});

describe("this window's hold of it", () => {
  it("leaves out a visit to a question that cannot be asked, and shows a change at once", async () => {
    const asked = { kind: "search" as const, question: { ...NO_QUESTION, text: "harbor" } };
    vi.mocked(journeyHistoryGet).mockResolvedValue({
      off: false,
      visits: [
        { what: asked, title: "harbor", atMs: 2 },
        { what: { kind: "search", question: { text: 7 } }, title: "?", atMs: 1 },
      ],
    });
    const { doc, change } = keepHistory();
    doc.subscribe(() => {});
    await settle();
    expect(doc.get()?.visits).toEqual([{ what: asked, title: "harbor", atMs: 2 }]);

    const kept = { off: false, visits: [place("a", 3)] };
    vi.mocked(journeyHistoryChange).mockResolvedValue(kept);
    const sent = change({ kind: "visit", visit: place("a", 3) });
    expect(doc.get()?.visits.map(({ title }) => title)).toEqual(["a", "harbor"]);
    await sent;
    expect(doc.get()).toEqual(kept);
  });
});
