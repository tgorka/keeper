/** `Created` and `Modified` of a node (map-ways E01-REQ-14, D-110): the words of an age, of a writer
 *  and of what is not known. */
import { act, render, screen } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { GraphNodeTimesVm, GraphWriter } from "@/lib/core/gen/operations";
import { ageInWords, NodeTimes } from "./node-times";

const at = (local: string) => new Date(local);
const NOW = at("2026-12-21T14:05:30").getTime();

describe("ageInWords", () => {
  it.each([
    ["2026-12-21T14:05:00", "just now"],
    ["2026-12-21T14:04:30", "1 minute ago"],
    ["2026-12-21T14:00:00", "5 minutes ago"],
    ["2026-12-21T13:05:30", "1 hour ago"],
    ["2026-12-21T11:00:00", "3 hours ago"],
    ["2026-12-21T00:01:00", "14 hours ago"],
    ["2026-12-20T23:00:00", "yesterday"],
    ["2026-12-20T00:01:00", "yesterday"],
    ["2026-12-19T23:00:00", "2 days ago"],
    ["2026-12-15T08:00:00", "6 days ago"],
    ["2026-12-14T08:00:00", "1 week ago"],
    ["2026-11-30T08:00:00", "3 weeks ago"],
    ["2026-11-22T08:00:00", "4 weeks ago"],
    ["2026-11-21T08:00:00", "1 month ago"],
    ["2026-03-20T08:00:00", "9 months ago"],
    ["2025-12-22T08:00:00", "11 months ago"],
    ["2025-12-21T08:00:00", "1 year ago"],
    ["2024-06-01T08:00:00", "2 years ago"],
    ["1954-05-04T08:00:00", "72 years ago"],
  ])("says of %s: %s", (then, said) => {
    expect(ageInWords(at(then), NOW)).toBe(said);
  });

  it("keeps the evening hours ago at one at night, and a clock that runs ahead just now", () => {
    const night = at("2026-12-22T01:00:00").getTime();
    expect(ageInWords(at("2026-12-21T22:00:00"), night)).toBe("3 hours ago");
    expect(ageInWords(at("2026-12-23T01:00:00"), night)).toBe("just now");
  });
});

describe("NodeTimes", () => {
  beforeEach(() => {
    vi.useFakeTimers();
    vi.setSystemTime(NOW);
  });
  afterEach(() => {
    vi.useRealTimers();
  });

  it("uses a single labelled local day in a preview and keeps older document dates", () => {
    const preview = { date: "2026-12-08" };
    const created_ms = at("2026-12-10T23:45:00").getTime();
    const { container, rerender } = render(
      <NodeTimes preview={preview} times={{ created_ms, changed_ms: NOW }} />,
    );
    expect(container.textContent).toBe("· Modified 21 Dec");
    rerender(<NodeTimes preview={preview} times={{ created_ms }} />);
    expect(container.textContent).toBe("· Created 10 Dec");
    rerender(<NodeTimes preview={preview} times={undefined} />);
    expect(container.textContent).toBe("· 8 Dec");
    rerender(<NodeTimes preview={{ date: null }} times={undefined} />);
    expect(container).toBeEmptyDOMElement();
  });

  const drawn = (times: GraphNodeTimesVm | undefined, properties: boolean) => {
    const { container, unmount } = render(
      properties ? (
        <dl>
          <NodeTimes times={times} properties />
        </dl>
      ) : (
        <NodeTimes times={times} />
      ),
    );
    const one = properties ? ".journey-water-prop" : ".journey-water-fact";
    const said = [...container.querySelectorAll(one)].map((row) => row.textContent);
    unmount();
    return said;
  };

  it("keeps both local days and ages folded, adding hours and writers in All properties", () => {
    const times: GraphNodeTimesVm = {
      created_ms: at("2026-12-18T09:03:00").getTime(),
      created_by: "agent",
      changed_ms: at("2026-12-21T12:00:00").getTime(),
      changed_by: "me",
    };
    expect(drawn(times, false)).toEqual([
      "Created18 Dec 20263 days ago",
      "Modified21 Dec 20262 hours ago",
    ]);
    expect(drawn(times, true)).toEqual([
      "Created18 Dec 2026, 09:033 days ago · by an agent",
      "Modified21 Dec 2026, 12:002 hours ago · by you",
    ]);
  });

  it("names every writer, and nobody where the history or this keeper has no word", () => {
    const by = (changed_by: GraphWriter | undefined) =>
      drawn({ changed_ms: at("2026-12-20T09:00:00").getTime(), changed_by }, true)[1];
    const day = "Modified20 Dec 2026, 09:00yesterday";
    expect(by("me")).toBe(`${day} · by you`);
    expect(by("person")).toBe(`${day} · by another person`);
    expect(by("agent")).toBe(`${day} · by an agent`);
    expect(by("tool")).toBe(`${day} · by a program`);
    expect(by(undefined)).toBe(day);
    expect(by("robot" as GraphWriter)).toBe(day);
  });

  it.each([false, true])("says what is not known here (%s)", (properties) => {
    const unknown = ["CreatedNot known here", "ModifiedNot known here"];
    expect(drawn(undefined, properties)).toEqual(unknown);
    expect(drawn({}, properties)).toEqual(unknown);
    expect(drawn({ created_ms: Number.NaN, changed_ms: 9e15 }, properties)).toEqual(unknown);
    // One of the two, never in the other's place; and no writer without a date.
    const changed_ms = at("2026-12-20T09:00:00").getTime();
    expect(drawn({ created_by: "me", changed_ms }, properties)).toEqual([
      unknown[0],
      properties ? "Modified20 Dec 2026, 09:00yesterday" : "Modified20 Dec 2026yesterday",
    ]);
  });

  it("gives the moment to a machine too, and the age grows while it is read", () => {
    const changed_ms = NOW - 30_000;
    render(<NodeTimes times={{ changed_ms }} />);
    const time = document.querySelector("time");
    expect(time).toHaveAttribute("datetime", new Date(changed_ms).toISOString());
    expect(screen.getByText("just now")).toBeInTheDocument();
    act(() => void vi.advanceTimersByTime(3 * 60_000));
    expect(screen.getByText("3 minutes ago")).toBeInTheDocument();
  });
});
