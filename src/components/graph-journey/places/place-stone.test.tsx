/**
 * A feature's stone, its strip and its neighbours (E06-REQ-10, E06-REQ-12, OKR-7), over what the
 * fixture's features publish: what is said, what a pointer and the keys do, acts that refuse,
 * reject or never settle, and what assistive technology hears.
 */
import { readFileSync } from "node:fs";
import { resolve } from "node:path";
import { act, cleanup, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import axe from "axe-core";
import { createPortal } from "react-dom";
import { toast } from "sonner";
import { afterEach, describe, expect, it, vi } from "vitest";
import type { DomainVm } from "@/lib/core/gen/operations";
import { RIVER_DRIVES } from "../../../../dev/river-fixture";
import { placesFixture } from "../../../../dev/river-places-fixture";
import type { Rect } from "../layout";
import { MAX_MOUNTED } from "../virtual-list";
import type {
  PlaceAct,
  PlaceFace,
  PlaceLink,
  PlaceRow,
  PlaceSetting,
  PlaceTarget,
  PlaceVm,
} from "./contract";
import {
  bankEdges,
  clockFace,
  PlaceBank,
  PlaceStone,
  type PlaceStoneProps,
  PlaceStrip,
} from "./place-stone";

vi.mock("@/lib/crash-report", () => ({ reportFrontendError: vi.fn() }));

const BOUNDS: Rect = { left: 400, top: 160, width: 615, height: 540 };
const driveOf = (at: { domain: string }): DomainVm | undefined =>
  RIVER_DRIVES.find((drive) => drive.domain === at.domain);
const place = (id: string, face: Partial<PlaceFace> = {}): PlaceVm => {
  const found = placesFixture().find((one) => one.id === id);
  if (found === undefined) throw new Error(`no place ${id}`);
  return { ...found, face: { ...found.face, ...face } };
};
const run = (does: PlaceAct["run"] = () => null) => vi.fn(does);

function stone(shown: PlaceVm, props: Partial<PlaceStoneProps> = {}) {
  const heard = {
    onTarget: vi.fn<(target: PlaceTarget) => void>(),
    onRow: vi.fn<(id: string | null) => void>(),
    onOnlyFresh: vi.fn<(only: boolean) => void>(),
    onKeyDown: vi.fn(),
  };
  const draw = (next: PlaceVm, more: Partial<PlaceStoneProps> = {}) => (
    <ul aria-label="Stones" onKeyDown={heard.onKeyDown}>
      <PlaceStone
        place={next}
        bounds={BOUNDS}
        cutout="outcrop-water"
        onlyFresh={false}
        onOnlyFresh={heard.onOnlyFresh}
        pin={<button type="button">Pinned</button>}
        returnedTo={null}
        onRow={heard.onRow}
        onTarget={heard.onTarget}
        driveOf={driveOf}
        {...props}
        {...more}
      />
    </ul>
  );
  const { rerender, unmount } = render(draw(shown));
  return {
    ...heard,
    unmount,
    redraw: (next: PlaceVm, more?: Partial<PlaceStoneProps>) => rerender(draw(next, more)),
  };
}

const row = (id: string) =>
  document.querySelector<HTMLElement>(`[data-place-row="${id}"]`) as HTMLElement;
const violations = async (el: Element) =>
  (await axe.run(el, { resultTypes: ["violations"] })).violations.map((v) => [
    v.id,
    v.nodes[0]?.html,
  ]);

afterEach(() => vi.useRealTimers());

describe("what a feature's stone says", () => {
  it.each(placesFixture().map((one) => one.id))("draws %s whole, with no violation", async (id) => {
    const shown = place(id);
    stone(shown);
    expect(screen.getByRole("heading", { name: shown.title })).toBeInTheDocument();
    const face = screen.getByRole("group", { name: shown.title });
    for (const { title } of shown.face.rows) {
      expect(within(face).getAllByText(title).length).toBeGreaterThan(0);
    }
    for (const { label } of shown.face.acts) {
      expect(within(face).getByRole("button", { name: label })).toBeInTheDocument();
    }
    for (const said of [shown.face.lead, shown.face.note]) {
      if (said) expect(within(face).getByText(said)).toBeInTheDocument();
    }
    expect(within(face).getByRole("button", { name: "Pinned" })).toBeInTheDocument();
    expect(await violations(screen.getByRole("list", { name: "Stones" }))).toEqual([]);
  });

  it("says the place's own sentence when it holds nothing", () => {
    stone(place("messages", { rows: [] }));
    expect(screen.getByText("No messages yet.")).toHaveAttribute("role", "status");
    expect(screen.queryByRole("list", { name: "Messages entries" })).toBeNull();
    expect(screen.queryByRole("radiogroup")).toBeNull();
  });

  it("reads out a note that comes as an answer, and none that only grows old", () => {
    const { redraw } = stone(place("sync"));
    const region = screen.getByRole("status");
    expect(region).toBeEmptyDOMElement();
    redraw(place("sync", { note: "Nothing was waiting." }));
    // The very element that stood there, or a screen reader has nothing to hear.
    expect(region).toHaveTextContent("Nothing was waiting.");
    redraw(place("activity"));
    expect(screen.getByText("Read 4 seconds ago.")).not.toHaveAttribute("role");
  });

  it("reads out what changes in the lead, on the stone and on the folder's strip", () => {
    const face = (heard: string | null) => place("sync", { lead: "Sending.", heard });
    const hears = (redraw: (next: PlaceVm) => void) => {
      const regions = screen.getAllByRole("status");
      redraw(face("The stop did not arrive."));
      expect(regions.map((region) => region.textContent)).toContain("The stop did not arrive.");
    };
    const { redraw, unmount } = stone(face(null));
    hears(redraw);
    unmount();
    const strip = (next: PlaceVm) => (
      <PlaceStrip place={next} pin={null} onTarget={() => {}} driveOf={driveOf} />
    );
    const { rerender } = render(strip(face(null)));
    hears((next) => rerender(strip(next)));
  });

  it("marks what a row is in, and when, with the whole time", () => {
    vi.setSystemTime(new Date("2026-12-22T13:00:00"));
    stone(place("notifications", { rows: placesFixture()[3].face.rows }));
    const conflict = row("sync:conflict");
    expect(conflict).toHaveAccessibleName(
      /^Two versions of Harbor project brief,\s*new,\s*Changed here and on another device\.$/,
    );
    expect(conflict).toHaveAccessibleDescription(/^in neuradrive,\s*5 min$/);
    expect(screen.getByText("5 min")).toHaveAttribute("title", expect.stringContaining("2026"));
  });

  it("holds a hundred rows and mounts what is in sight", () => {
    const rows = Array.from(
      { length: 100 },
      (_, i): PlaceRow => ({ id: `n${i}`, title: `N ${i}` }),
    );
    stone(place("notifications", { rows }));
    const drawn = within(screen.getByRole("list", { name: "Notifications entries" })).getAllByRole(
      "listitem",
    );
    expect(drawn.length).toBeLessThanOrEqual(MAX_MOUNTED);
    expect(drawn[0]).toHaveAttribute("aria-setsize", "100");
  });

  it("ticks while it records and stands still while it is paused", () => {
    vi.useFakeTimers();
    vi.setSystemTime(1_000_000);
    const at = (sinceMs: number | null): PlaceVm => ({
      ...place("recordings"),
      reading: { tone: "live", text: "Recording", clock: { baseMs: 760_000, sinceMs } },
    });
    const { redraw } = stone(at(999_000));
    expect(screen.getByText("12:41")).toBeInTheDocument();
    act(() => vi.advanceTimersByTime(2000));
    expect(screen.getByText("12:43")).toBeInTheDocument();
    redraw(at(null));
    act(() => vi.advanceTimersByTime(5000));
    expect(screen.getByText("Paused")).toBeInTheDocument();
    expect(screen.getByText("12:40")).toBeInTheDocument();
  });

  it("writes hours only when there are some", () => {
    expect([0, 59_999, 761_000, 3_729_000, -4].map(clockFace)).toEqual([
      "0:00",
      "0:59",
      "12:41",
      "1:02:09",
      "0:00",
    ]);
  });
});

describe("a choice that narrows the rows", () => {
  it("stands with them, and not on the folder's strip, where they are not", () => {
    const kinds = {
      id: "kind",
      label: "Kinds",
      value: "all",
      options: [
        { id: "all", label: "All" },
        { id: "talk", label: "Conversations" },
      ],
      choose: vi.fn(),
    };
    const face = (narrows: boolean) => ({
      ...place("messages"),
      face: { ...place("messages").face, choices: [{ ...kinds, narrows }] },
    });
    const strip = (narrows: boolean) => {
      const { unmount } = render(
        <PlaceStrip place={face(narrows)} pin={null} onTarget={() => {}} driveOf={driveOf} />,
      );
      const found = screen.queryByRole("radiogroup", { name: "Kinds" });
      unmount();
      return found;
    };
    expect(strip(false)).not.toBeNull();
    expect(strip(true)).toBeNull();
    stone(face(true));
    fireEvent.click(screen.getByRole("radio", { name: "Conversations" }));
    expect(kinds.choose).toHaveBeenCalledWith("talk");
  });
});

describe("New and All", () => {
  it("shows what is new alone when asked, and asks the map to change it", () => {
    const { onOnlyFresh, redraw } = stone(place("messages"), { onlyFresh: true });
    expect(screen.queryByText("Ferry office")).toBeNull();
    const [fresh, all] = within(screen.getByRole("radiogroup", { name: "Show" })).getAllByRole(
      "radio",
    );
    expect(fresh).toHaveTextContent("New 3");
    expect(fresh).toBeChecked();
    fireEvent.click(all);
    expect(onOnlyFresh).toHaveBeenCalledWith(false);
    redraw(place("messages"), { onlyFresh: false });
    expect(screen.getByText("Ferry office")).toBeInTheDocument();
  });

  it("calls the newest of many what they are, and only all of them all", () => {
    const shown = () =>
      within(screen.getByRole("radiogroup", { name: "Show" }))
        .getAllByRole("radio")
        .map((one) => one.textContent);
    const { rows } = place("messages").face;
    const { redraw } = stone(place("messages", { total: 147 }));
    expect(shown()).toEqual(["New 3", `Newest ${rows.length}`]);
    redraw(place("messages", { total: rows.length }));
    expect(shown()).toEqual(["New 3", `All ${rows.length}`]);
    redraw(place("messages"));
    expect(shown()).toEqual(["New 3", `All ${rows.length}`]);
  });

  it("shows everything once nothing is new, though new alone was asked", () => {
    const rows = place("messages").face.rows.map((one) => ({ ...one, fresh: false }));
    stone(place("messages", { rows }), { onlyFresh: true });
    expect(screen.queryByRole("radiogroup")).toBeNull();
    expect(screen.getByText("Nixi")).toBeInTheDocument();
  });
});

describe("a row", () => {
  it("keeps a short detail whole beside its title, which gives way", () => {
    // No layout here: the rule itself, which the measured rig holds to.
    const css = readFileSync(resolve(__dirname, "places.css"), "utf8");
    const rule = /\.place-rows\[data-lines="1"\] \.place-row-detail \{([^}]*)\}/.exec(css)?.[1];
    expect(rule).toContain("flex: none;");
    const line = /\.journey-face-line \{([^}]*)\}/.exec(
      readFileSync(resolve(__dirname, "../river.css"), "utf8"),
    )?.[1];
    expect(line).toContain("min-width: 0;");
  });

  it("is chosen by a click and opened by Enter, a double click and its arrow", () => {
    const { onRow, onTarget } = stone(place("notifications"));
    fireEvent.click(row("sync:conflict"));
    expect(onRow).toHaveBeenLastCalledWith("sync:conflict");
    expect(row("sync:conflict")).toHaveAttribute("aria-current", "true");
    expect(onTarget).not.toHaveBeenCalled();

    fireEvent.keyDown(row("recording:saved"), { key: "Enter" });
    expect(onTarget).toHaveBeenLastCalledWith({ to: "place", id: "recordings" });
    // The one the person left through is the one Back marks.
    expect(onRow).toHaveBeenLastCalledWith("recording:saved");

    fireEvent.doubleClick(row("sync:conflict"));
    fireEvent.click(screen.getByRole("button", { name: /^Open Two versions/ }));
    expect(onTarget).toHaveBeenCalledTimes(3);
    expect(onTarget).toHaveBeenLastCalledWith({ to: "place", id: "sync" });
  });

  it("that leads nowhere has no arrow, and Enter chooses it", () => {
    const { onRow, onTarget } = stone(place("activity"));
    expect(screen.queryByRole("button", { name: "Open Processor" })).toBeNull();
    fireEvent.keyDown(row("cpu"), { key: "Enter" });
    expect(onRow).toHaveBeenCalledWith("cpu");
    expect(onTarget).not.toHaveBeenCalled();
  });

  it("moves by the arrow keys, Home and End, and the map does not hear them", async () => {
    const { onKeyDown } = stone(place("messages"));
    row("m1").focus();
    for (const [key, to] of [
      ["ArrowDown", "m2"],
      ["End", "m4"],
      ["ArrowUp", "m3"],
      ["Home", "m1"],
    ]) {
      fireEvent.keyDown(document.activeElement as Element, { key });
      await waitFor(() => expect(row(to)).toHaveFocus());
    }
    expect(onKeyDown).not.toHaveBeenCalled();
  });

  it("is let go by Escape before the map hears one", () => {
    const { onKeyDown, onRow } = stone(place("messages"));
    fireEvent.click(row("m2"));
    fireEvent.keyDown(row("m2"), { key: "Escape" });
    expect(row("m2")).not.toHaveAttribute("aria-current");
    expect(onRow).toHaveBeenLastCalledWith(null);
    expect(onKeyDown).not.toHaveBeenCalled();
    fireEvent.keyDown(row("m2"), { key: "Escape" });
    expect(onKeyDown).toHaveBeenCalledTimes(1);
  });

  it("is let go by a press on the bare stone, and by none on what does something", () => {
    const { onRow } = stone(place("notifications"));
    const title = screen.getByRole("heading", { name: "Notifications" });
    fireEvent.click(title);
    expect(onRow).not.toHaveBeenCalled();
    fireEvent.click(row("update"));
    fireEvent.click(screen.getByRole("button", { name: "Pinned" }));
    fireEvent.click(screen.getAllByRole("radio")[0]);
    expect(row("update")).toHaveAttribute("aria-current", "true");
    fireEvent.click(title);
    expect(row("update")).not.toHaveAttribute("aria-current");
    expect(onRow.mock.calls).toEqual([["update"], [null]]);
  });

  it("the person came back to is marked until another is chosen", () => {
    stone(place("messages"), { returnedTo: "m3" });
    expect(row("m3")).toHaveAccessibleName(/you were here/);
    fireEvent.click(row("m1"));
    expect(row("m3")).not.toHaveAccessibleName(/you were here/);
    fireEvent.keyDown(row("m1"), { key: "Escape" });
    expect(row("m3")).not.toHaveAccessibleName(/you were here/);
  });

  it("the person came back to is brought into sight in a long list", () => {
    vi.spyOn(HTMLElement.prototype, "clientHeight", "get").mockReturnValue(300);
    const rows = Array.from(
      { length: 100 },
      (_, i): PlaceRow => ({ id: `n${i}`, title: `N ${i}` }),
    );
    stone(place("notifications", { rows }), { returnedTo: "n61" });
    const scroller = screen.getByRole("list", { name: "Notifications entries" })
      .parentElement as HTMLElement;
    // jsdom moves nothing by itself: it says the scroll a browser would.
    fireEvent.scroll(scroller);
    expect(row("n61")).toHaveAccessibleName(/you were here/);
    expect(row("n0")).toBeNull();
    vi.restoreAllMocks();
  });

  it("runs its own act without being chosen or opened", () => {
    const see = run();
    const rows = place("notifications").face.rows.map((one) => ({
      ...one,
      acts: [{ id: "see", label: "Mark seen", run: see }],
    }));
    const { onRow, onTarget } = stone(place("notifications", { rows }));
    const button = screen.getAllByRole("button", { name: "Mark seen" })[0];
    fireEvent.click(button);
    fireEvent.doubleClick(button);
    expect(see).toHaveBeenCalledTimes(1);
    expect(onRow).not.toHaveBeenCalled();
    expect(onTarget).not.toHaveBeenCalled();
  });
});

describe("how the person had it", () => {
  const rows = Array.from({ length: 100 }, (_, i): PlaceRow => ({ id: `n${i}`, title: `N ${i}` }));
  const long = (more: Partial<PlaceFace> = {}) => place("notifications", { rows, ...more });
  const scroller = () =>
    screen.getByRole("list", { name: "Notifications entries" }).parentElement as HTMLElement;
  /** The rows of `long` are this tall on `BOUNDS`, in a list as tall as the layout says. */
  const layout = () =>
    vi.spyOn(HTMLElement.prototype, "clientHeight", "get").mockReturnValue(20 + 6 * PITCH);
  const PITCH = 42;
  afterEach(() => vi.restoreAllMocks());

  it("is put back: the row chosen, and the list where it was", () => {
    layout();
    const { onRow } = stone(long(), { kept: { row: "n31", top: 30 * PITCH } });
    fireEvent.scroll(scroller());
    expect(scroller().scrollTop).toBeCloseTo(30 * PITCH, -2);
    expect(row("n31")).toHaveAttribute("aria-current", "true");
    fireEvent.keyDown(row("n31"), { key: "Escape" });
    expect(row("n31")).not.toHaveAttribute("aria-current");
    expect(onRow).toHaveBeenLastCalledWith(null);
  });

  it("is said as either changes, and only then", () => {
    layout();
    const onKept = vi.fn();
    stone(long(), { onKept, kept: { row: null, top: 0 } });
    expect(onKept).not.toHaveBeenCalled();
    scroller().scrollTop = 420;
    fireEvent.scroll(scroller());
    fireEvent.scroll(scroller());
    fireEvent.click(row("n12"));
    fireEvent.keyDown(row("n12"), { key: "Escape" });
    expect(onKept.mock.calls.map(([kept]) => kept)).toEqual([
      { row: null, top: 420 },
      { row: "n12", top: 420 },
      { row: null, top: 420 },
    ]);
  });

  it("still marks the row they left through, and shows it when the list has moved on", () => {
    layout();
    stone(long(), { kept: { row: "n80", top: 5 * PITCH }, returnedTo: "n80" });
    fireEvent.scroll(scroller());
    expect(row("n80")).toHaveAccessibleName(/you were here/);
    expect(row("n80")).toHaveAttribute("aria-current", "true");
    expect(scroller().scrollTop).toBeGreaterThan(70 * PITCH);
  });

  it("is of the list it was: the other one opens at its top", () => {
    layout();
    const some = rows.map((one, i) => ({ ...one, fresh: i > 20 }));
    const { redraw } = stone(long({ rows: some }), { kept: { row: null, top: 30 * PITCH } });
    expect(scroller().scrollTop).toBeGreaterThan(20 * PITCH);
    redraw(long({ rows: some }), { onlyFresh: true });
    expect(scroller().scrollTop).toBe(0);
  });

  it("waits for a feature that has not said its rows yet", () => {
    layout();
    const { redraw } = stone(long({ rows: [] }), { kept: { row: "n31", top: 30 * PITCH } });
    redraw(long());
    fireEvent.scroll(scroller());
    expect(scroller().scrollTop).toBeGreaterThan(20 * PITCH);
    expect(row("n31")).toHaveAttribute("aria-current", "true");
  });

  it("lets go of nothing when the chosen row is gone", () => {
    const { onKeyDown } = stone(long({ rows: rows.slice(0, 3) }), { kept: { row: "n9", top: 0 } });
    fireEvent.keyDown(row("n0"), { key: "Escape" });
    expect(onKeyDown).toHaveBeenCalledTimes(1);
  });
});

describe("rows of one name", () => {
  it("are told apart by what they say, at their arrows and their acts", () => {
    const see = { id: "see", label: "Mark seen", run: run() };
    stone(
      place("messages", {
        rows: [
          {
            id: "a",
            title: "Assistant",
            detail: "About the brief",
            target: { to: "place", id: "x" },
          },
          { id: "b", title: "Assistant", target: { to: "place", id: "y" }, acts: [see] },
        ],
      }),
    );
    expect(screen.getByRole("button", { name: "Open Assistant, About the brief" })).toBeVisible();
    expect(screen.getByRole("button", { name: "Open Assistant" })).toBeVisible();
    expect(screen.getByRole("button", { name: "Mark seen" })).toHaveAccessibleDescription(
      "Assistant",
    );
  });
});

describe("an act", () => {
  const withActs = (...acts: PlaceAct[]) => place("sync", { acts });

  it("that never settles is pressed once, says it works, and holds nothing else up", async () => {
    const slow = run(() => new Promise<null>(() => {}));
    const other = run();
    const { onTarget } = stone(
      withActs(
        { id: "now", label: "Sync now", main: true, run: slow },
        { id: "log", label: "Show the log", run: other },
      ),
    );
    const button = screen.getByRole("button", { name: "Sync now" });
    fireEvent.click(button);
    fireEvent.click(button);
    expect(slow).toHaveBeenCalledTimes(1);
    expect(button).toHaveAttribute("aria-busy", "true");
    expect(button).toHaveAccessibleName("Sync now, working");
    fireEvent.click(screen.getByRole("button", { name: "Show the log" }));
    fireEvent.keyDown(row("tgdrive"), { key: "Enter" });
    await waitFor(() => expect(other).toHaveBeenCalledTimes(1));
    expect(onTarget).toHaveBeenCalledTimes(1);
  });

  it("two rows both offer runs once for each", () => {
    const see = run(() => new Promise<null>(() => {}));
    const rows = ["a", "b"].map((id) => ({
      id,
      title: id,
      acts: [{ id: "see", label: `See ${id}`, run: see }],
    }));
    stone(place("notifications", { rows }));
    fireEvent.click(screen.getByRole("button", { name: "See a" }));
    fireEvent.click(screen.getByRole("button", { name: "See b" }));
    expect(see).toHaveBeenCalledTimes(2);
  });

  it.each([
    ["answers a sentence", () => "The microphone is busy.", "The microphone is busy."],
    [
      "rejects with keeper's words",
      () => Promise.reject({ code: "x", message: "No room is left on this disk." }),
      "No room is left on this disk.",
    ],
    ["rejects with nothing", () => Promise.reject(null), "“Start” did not work. Try again."],
    [
      "throws",
      () => {
        throw null;
      },
      "“Start” did not work. Try again.",
    ],
  ] satisfies [
    string,
    PlaceAct["run"],
    string,
  ][])("that %s says so, and can be pressed again", async (_, does, sentence) => {
    const start = run(does);
    stone(withActs({ id: "start", label: "Start", main: true, run: start }));
    const button = screen.getByRole("button", { name: "Start" });
    fireEvent.click(button);
    const said = await screen.findByRole("alert");
    expect(said).toHaveTextContent(sentence);
    expect(button).not.toHaveAttribute("aria-busy");
    // The same sentence twice is another alert, or nobody hears the second.
    fireEvent.click(button);
    await waitFor(() => expect(screen.getByRole("alert")).not.toBe(said));
    expect(start).toHaveBeenCalledTimes(2);
  });

  it("that answers once the stone was left is heard all the same", async () => {
    let come: (said: string) => void = () => {};
    const slow = new Promise<string>((done) => {
      come = done;
    });
    const told = vi.spyOn(toast, "message").mockReturnValue(1);
    const { unmount } = stone(withActs({ id: "file", label: "File", run: () => slow }));
    fireEvent.click(screen.getByRole("button", { name: "File" }));
    unmount();
    await act(async () => come("It had already gone when you cancelled."));
    expect(told).toHaveBeenCalledWith("It had already gone when you cancelled.");
    told.mockRestore();
  });

  it("that succeeds takes the last refusal away", async () => {
    let answer: string | null = "Not yet.";
    stone(withActs({ id: "now", label: "Sync now", run: () => answer }));
    fireEvent.click(screen.getByRole("button", { name: "Sync now" }));
    await screen.findByRole("alert");
    answer = null;
    fireEvent.click(screen.getByRole("button", { name: "Sync now" }));
    await waitFor(() => expect(screen.queryByRole("alert")).toBeNull());
  });

  it("that cannot be done now is reached, says why, and does not run", () => {
    const start = run();
    stone(withActs({ id: "start", label: "Start", off: "No drive keeps recordings.", run: start }));
    const button = screen.getByRole("button", { name: "Start" });
    expect(button).toHaveAttribute("aria-disabled", "true");
    expect(button).toHaveAccessibleDescription("No drive keeps recordings.");
    button.focus();
    expect(button).toHaveFocus();
    fireEvent.click(button);
    expect(start).not.toHaveBeenCalled();
    expect(screen.getByRole("alert")).toHaveTextContent("No drive keeps recordings.");
  });

  it("puts the main one last", () => {
    stone(place("recordings"));
    const [first, last] = screen.getAllByRole("button", { name: /^(Pause|Finish and save)$/ });
    expect([first.textContent, last.textContent]).toEqual(["Pause", "Finish and save"]);
  });
});

describe("a choice", () => {
  const choose = vi.fn();
  const asking = () =>
    place("recordings", {
      choices: [
        {
          id: "drive",
          label: "Keep it in",
          value: "tg",
          options: [
            { id: "tg", label: "tgdrive", drive: { domain: "tgdrive" } },
            { id: "ne", label: "neuradrive" },
            { id: "ma", label: "makidrive", off: "It holds only settings." },
          ],
          choose,
        },
      ],
      acts: [{ id: "start", label: "Start", main: true, run: run() }],
    });
  afterEach(() => choose.mockReset());

  it("is a radio group of one stop, chosen by a click or the arrow keys", () => {
    const { onKeyDown } = stone(asking());
    const group = screen.getByRole("radiogroup", { name: "Keep it in" });
    const [tg, ne, ma] = within(group).getAllByRole("radio");
    expect(tg).toBeChecked();
    expect([tg, ne, ma].map((radio) => radio.tabIndex)).toEqual([0, -1, -1]);
    fireEvent.click(ne);
    expect(choose).toHaveBeenLastCalledWith("ne");
    tg.focus();
    fireEvent.keyDown(tg, { key: "ArrowRight" });
    expect(ne).toHaveFocus();
    expect(choose).toHaveBeenCalledTimes(2);
    expect(onKeyDown).not.toHaveBeenCalled();
  });

  it("reaches what cannot be chosen, says why, and does not choose it", () => {
    stone(asking());
    const [tg, , ma] = screen.getAllByRole("radio");
    tg.focus();
    fireEvent.keyDown(tg, { key: "ArrowLeft" });
    expect(ma).toHaveFocus();
    expect(ma).toHaveAccessibleDescription("It holds only settings.");
    fireEvent.click(ma);
    expect(choose).not.toHaveBeenCalled();
    expect(screen.getByRole("alert")).toHaveTextContent("It holds only settings.");
  });

  it("has no violation, on the stone and on the strip", async () => {
    stone(asking());
    render(<PlaceStrip place={asking()} pin={null} onTarget={() => {}} driveOf={driveOf} />);
    expect(await violations(document.body.children[0])).toEqual([]);
    expect(await violations(document.body.children[1])).toEqual([]);
  });

  it("takes the focus when the act that asks for it goes away", () => {
    const { redraw } = stone(
      place("recordings", {
        acts: [{ id: "new", label: "New recording", main: true, run: run() }],
      }),
    );
    screen.getByRole("button", { name: "New recording" }).focus();
    redraw(asking());
    expect(screen.getByRole("radio", { name: "tgdrive" })).toHaveFocus();
  });
});

describe("what a question may be told in words", () => {
  const change = vi.fn<(value: string) => void>();
  afterEach(() => change.mockReset());
  const naming = (value: string) =>
    place("recordings", {
      fields: [{ id: "title", label: "Call it", value, placeholder: "Harbor call", change }],
      acts: [{ id: "start", label: "Start", main: true, run: run() }],
    });
  const field = () => screen.getByRole<HTMLInputElement>("textbox", { name: "Call it" });

  it("says each letter, and no letter is a key of the map", () => {
    const { onKeyDown } = stone(naming(""));
    expect(field()).toHaveAttribute("placeholder", "Harbor call");
    fireEvent.change(field(), { target: { value: "Tide" } });
    expect(change).toHaveBeenLastCalledWith("Tide");
    for (const key of ["p", "[", "Home", "ArrowLeft", "i", "Enter"]) {
      fireEvent.keyDown(field(), { key });
    }
    expect(onKeyDown).not.toHaveBeenCalled();
    // keeper's own chord goes on to who hears it.
    fireEvent.keyDown(field(), { key: "k", ctrlKey: true });
    expect(onKeyDown).toHaveBeenCalledTimes(1);
  });

  it("keeps what is typed when the feature answers a letter late", () => {
    const { redraw } = stone(naming(""));
    fireEvent.change(field(), { target: { value: "T" } });
    fireEvent.change(field(), { target: { value: "Ti" } });
    redraw(naming("T"));
    expect(field()).toHaveValue("Ti");
    fireEvent.blur(field());
    redraw(naming("Ti"));
    expect(field()).toHaveValue("Ti");
  });

  it("stands in the strip too, and is the first asked when nothing is chosen", async () => {
    const asks = place("recordings", { acts: [{ id: "new", label: "New", run: run() }] });
    const strip = (shown: PlaceVm) => (
      <PlaceStrip place={shown} pin={null} onTarget={() => {}} driveOf={driveOf} />
    );
    const { container, rerender } = render(strip(asks));
    screen.getByRole("button", { name: "New" }).focus();
    rerender(strip(naming("")));
    expect(field()).toHaveFocus();
    expect(await violations(container)).toEqual([]);
  });
});

describe("a question taken back", () => {
  const cancel = vi.fn();
  afterEach(() => cancel.mockReset());
  const idle = () =>
    place("recordings", {
      acts: [{ id: "new", label: "New recording", main: true, run: run() }],
    });
  const asks = () =>
    place("recordings", {
      choices: [
        {
          id: "drive",
          label: "Keep it in",
          value: "tg",
          options: [{ id: "tg", label: "tgdrive" }],
          choose: () => {},
        },
      ],
      acts: [{ id: "start", label: "Start", main: true, run: run() }],
      cancel,
    });

  it("by Escape goes before the chosen row and the map, and back to the act that asked", async () => {
    const { onKeyDown, onRow, redraw } = stone(idle());
    fireEvent.click(row("r1"));
    const asker = screen.getByRole("button", { name: "New recording" });
    asker.focus();
    fireEvent.click(asker);
    await waitFor(() => expect(asker).not.toHaveAttribute("aria-busy"));
    redraw(asks());
    const chosen = screen.getByRole("radio", { name: "tgdrive" });
    expect(chosen).toHaveFocus();
    fireEvent.keyDown(chosen, { key: "Escape" });
    expect(cancel).toHaveBeenCalledTimes(1);
    expect(row("r1")).toHaveAttribute("aria-current", "true");
    redraw(idle());
    expect(screen.getByRole("button", { name: "New recording" })).toHaveFocus();
    fireEvent.keyDown(document.activeElement as Element, { key: "Escape" });
    expect(onRow).toHaveBeenLastCalledWith(null);
    expect(onKeyDown).not.toHaveBeenCalled();
  });

  it("by its button does the same, and goes to the stone when nothing here asked", () => {
    const { redraw } = stone(asks());
    const [back, start] = screen.getAllByRole("button", { name: /^(Cancel|Start)$/ });
    expect(back).toHaveTextContent("Cancel");
    expect(start).toHaveTextContent("Start");
    back.focus();
    fireEvent.click(back);
    expect(cancel).toHaveBeenCalledTimes(1);
    redraw(idle());
    expect(screen.getByRole("heading", { name: "Recordings" })).toHaveFocus();
  });

  it("is taken back on the strip as on the stone", () => {
    const heard = vi.fn();
    render(
      <ul onKeyDown={heard}>
        <li>
          <PlaceStrip place={asks()} pin={null} onTarget={() => {}} driveOf={driveOf} />
        </li>
      </ul>,
    );
    fireEvent.keyDown(screen.getByRole("radio", { name: "tgdrive" }), { key: "Escape" });
    fireEvent.click(screen.getByRole("button", { name: "Cancel" }));
    expect(cancel).toHaveBeenCalledTimes(2);
    expect(heard).not.toHaveBeenCalled();
  });
});

describe("settings where they stand (graph-modules E03 S4)", () => {
  const answers = () => vi.fn(async (_: unknown): Promise<string | null> => null);
  const settings = (does = answers(), off: string | null = null): PlaceSetting[] => [
    {
      id: "days",
      label: "Old versions",
      value: "90 days",
      control: {
        kind: "choice",
        value: "90",
        options: [
          { id: "30", label: "30 days" },
          { id: "90", label: "90 days" },
        ],
        choose: does,
      },
      layer: "keeper's own",
      off,
    },
    {
      id: "length",
      label: "Length of a part",
      value: "30 minutes",
      control: { kind: "number", value: 30, unit: "minutes", min: 1, max: 600, put: does },
      layer: "this device",
      off,
    },
    {
      id: "sound",
      label: "Computer sound",
      value: "On",
      control: { kind: "switch", on: true, turn: does },
      layer: "this device",
      off,
    },
    {
      id: "folder",
      label: "Folder in beta",
      value: "recordings",
      drive: { domain: "beta" },
      control: null,
      layer: "this device",
      off: "It is chosen elsewhere.",
    },
  ];
  const face = (rows: PlaceSetting[], cancel = vi.fn()): Partial<PlaceFace> => ({
    settings: rows,
    rows: [],
    acts: [],
    empty: "",
    cancel,
    done: true,
  });
  /** The drives here are the test's own: any it names is listed. */
  const listed = ({ domain }: { domain: string }) => ({ domain, server: "https://hq.example" });
  const input = () => screen.getByRole("textbox", { name: "Length of a part minutes" });

  it("names every control, says whose its value is, and has no violation", async () => {
    for (const off of [null, "It is set there."]) {
      stone(place("recordings", face(settings(answers(), off))), { driveOf: listed });
      const why = off === null ? "" : ` ${off}`;
      expect(screen.getByRole("radiogroup", { name: "Old versions" })).toHaveAccessibleDescription(
        `keeper's own${why}`,
      );
      // How far it may go is heard where it can be changed.
      expect(input()).toHaveAccessibleDescription(
        off === null ? "this device 1 to 600 minutes" : `this device${why}`,
      );
      expect(screen.getByRole("switch", { name: "Computer sound" })).toHaveAccessibleDescription(
        `this device${why}`,
      );
      expect(screen.getByText("Folder in beta").closest("li")).toHaveTextContent(
        "recordingsthis device It is chosen elsewhere.",
      );
      expect(await violations(screen.getByRole("list", { name: "Stones" }))).toEqual([]);
      cleanup();
    }
  });

  it("has every control in the keys' way, also one that is off", () => {
    for (const off of [null, "It is set there."]) {
      stone(place("recordings", face(settings(answers(), off))));
      const reached = [...document.querySelectorAll<HTMLElement>(".place-setting *")].filter(
        (el) => el.matches("button, input") && el.tabIndex === 0 && !el.hasAttribute("disabled"),
      );
      expect(reached.map((el) => el.closest<HTMLElement>("li")?.dataset.setting)).toEqual([
        "days",
        "length",
        "sound",
      ]);
      cleanup();
    }
  });

  it("changes each as it is chosen, turned or left, and nothing that is off", async () => {
    const does = answers();
    stone(place("recordings", face(settings(does))));
    fireEvent.click(screen.getByRole("radio", { name: "30 days" }));
    fireEvent.click(screen.getByRole("switch"));
    fireEvent.change(input(), { target: { value: "20" } });
    expect(does.mock.calls).toEqual([["30"], [false]]);
    fireEvent.keyDown(input(), { key: "Enter" });
    expect(does).toHaveBeenLastCalledWith(20);
    await act(async () => {});
    cleanup();

    const never = answers();
    stone(place("recordings", face(settings(never, "It is set there."))));
    fireEvent.click(screen.getByRole("radio", { name: "30 days" }));
    fireEvent.click(screen.getByRole("switch"));
    expect(input()).toHaveAttribute("readonly");
    expect(never).not.toHaveBeenCalled();
  });

  it("keeps a number within its bounds, and takes nothing that is none", async () => {
    const does = answers();
    const { onKeyDown } = stone(place("recordings", face(settings(does))));
    for (const [typed, put] of [
      ["9000", 600],
      ["0", 1],
      ["19.6", 20],
    ] as const) {
      fireEvent.change(input(), { target: { value: typed } });
      fireEvent.blur(input());
      expect(does).toHaveBeenLastCalledWith(put);
      await act(async () => {});
    }
    for (const typed of ["", "  ", "20 min", "30"]) {
      fireEvent.change(input(), { target: { value: typed } });
      fireEvent.blur(input());
      expect(input()).toHaveValue("30");
    }
    expect(does).toHaveBeenCalledTimes(3);
    // A digit and an arrow are the field's, not the map's.
    fireEvent.keyDown(input(), { key: "ArrowUp" });
    expect(onKeyDown).not.toHaveBeenCalled();
  });

  it("says on its row what a change was refused for, also one that broke", async () => {
    const does = vi
      .fn<(_: unknown) => Promise<string | null>>()
      .mockResolvedValueOnce("The disk is full.")
      .mockRejectedValueOnce(new Error("gone"))
      .mockResolvedValue(null);
    stone(place("recordings", face(settings(does))));
    const sound = screen.getByRole("switch");
    const its = within(sound.closest("li") as HTMLElement);
    fireEvent.click(sound);
    expect(await its.findByRole("alert")).toHaveTextContent("The disk is full.");
    fireEvent.click(sound);
    await waitFor(() => expect(its.getByRole("alert")).not.toHaveTextContent("The disk is full."));
    fireEvent.click(sound);
    await waitFor(() => expect(its.queryByRole("alert")).toBeNull());
  });

  it("takes one change of a switch and of a choice at a time", async () => {
    let answer = (_: string | null) => {};
    const does = vi.fn(
      (_: unknown) =>
        new Promise<string | null>((resolve) => {
          answer = resolve;
        }),
    );
    stone(place("recordings", face(settings(does))));
    const sound = screen.getByRole("switch");
    fireEvent.click(sound);
    expect(sound).toHaveAttribute("aria-busy", "true");
    fireEvent.click(sound);
    expect(does).toHaveBeenCalledTimes(1);
    await act(async () => answer("The disk is full."));
    expect(sound).not.toHaveAttribute("aria-busy");
    expect(screen.getByRole("alert")).toHaveTextContent("The disk is full.");
    fireEvent.click(sound);
    expect(does).toHaveBeenCalledTimes(2);

    for (let press = 0; press < 2; press += 1) {
      fireEvent.click(screen.getByRole("radio", { name: "30 days" }));
    }
    expect(does).toHaveBeenCalledTimes(3);
  });

  it("says in the strip what could not be read, also where nothing else is left", () => {
    for (const rows of [settings(), []]) {
      const shown = place("recordings", { ...face(rows), note: "Something was not read." });
      render(<PlaceStrip place={shown} pin={null} driveOf={listed} onTarget={() => {}} />);
      expect(screen.getByText("Something was not read.")).toHaveAttribute("role", "status");
      cleanup();
    }
  });

  it("stands in the strip too, with what it leads to, and is closed by Done", async () => {
    const cancel = vi.fn();
    const onTarget = vi.fn();
    const target = { to: "node", link: "keeper://d/beta/node/set" } as const;
    const links: PlaceLink[] = [
      {
        id: "set",
        verb: "Configures",
        title: "How recordings are kept",
        icon: "gear",
        drive: { domain: "beta" },
        target,
      },
    ];
    const shown = place("recordings", { ...face(settings(), cancel), links });
    render(<PlaceStrip place={shown} pin={null} driveOf={listed} onTarget={onTarget} />);
    fireEvent.click(screen.getByRole("button", { name: /^Configures: How recordings are kept/ }));
    expect(onTarget).toHaveBeenCalledWith(target);
    expect(await violations(screen.getByRole("group", { name: shown.title }))).toEqual([]);
    expect(screen.getByRole("switch", { name: "Computer sound" })).toBeInTheDocument();
    fireEvent.click(screen.getByRole("button", { name: "Done" }));
    expect(cancel).toHaveBeenCalledTimes(1);
  });
});

describe("how loud it is", () => {
  const at = (level: number | null | undefined, sinceMs: number | null = Date.now()): PlaceVm => ({
    ...place("recordings", { level }),
    reading: { tone: "live", text: "Recording", clock: { baseMs: 0, sinceMs } },
  });
  const meter = () => document.querySelector<HTMLElement>(".place-stone-meter");
  const heights = () =>
    [...(meter()?.children ?? [])].map((bar) =>
      Number((bar as HTMLElement).style.getPropertyValue("--loud")),
    );

  it("moves the bars with the level, within the meter, and says nothing aloud", () => {
    const { redraw } = stone(at(0.2));
    const quiet = heights();
    expect(quiet.length).toBeGreaterThanOrEqual(5);
    expect(quiet.length).toBeLessThanOrEqual(7);
    expect(meter()).toHaveAttribute("aria-hidden", "true");
    redraw(at(0.9));
    const loud = heights();
    expect(loud.every((height, i) => height > quiet[i])).toBe(true);
    redraw(at(7));
    expect(Math.max(...heights())).toBe(1);
  });

  it("stands still while paused, and is not drawn when nobody can say", () => {
    const { redraw } = stone(at(0.5, null));
    expect(meter()).toHaveAttribute("data-still");
    for (const none of [null, undefined, Number.NaN]) {
      redraw(at(none));
      expect(meter()).toBeNull();
    }
  });
});

describe("the focus, when what had it goes away", () => {
  const seen = (...ids: string[]) =>
    place("notifications", {
      rows: place("notifications").face.rows.map((one) =>
        ids.includes(one.id) ? { ...one, fresh: false, acts: [] } : one,
      ),
    });

  it("goes to the row that takes the place, then to the stone's name", () => {
    const { redraw } = stone(place("notifications"), { onlyFresh: true });
    screen.getAllByRole("button", { name: "Mark seen" })[0].focus();
    redraw(seen("sync:conflict"));
    expect(row("recording:saved")).toHaveFocus();
    // The last one seen: the list holds everything again, and the row is still there.
    redraw(seen("sync:conflict", "recording:saved"));
    expect(row("recording:saved")).toHaveFocus();
    redraw(place("notifications", { rows: [] }));
    expect(screen.getByRole("heading", { name: "Notifications" })).toHaveFocus();
  });

  it("stays at the pin control while its question comes and goes", () => {
    const { redraw } = stone(place("messages"));
    screen.getByRole("button", { name: "Pinned" }).focus();
    redraw(place("messages"), {
      pin: (
        <button type="button" key="ask">
          Replace Settings
        </button>
      ),
    });
    expect(screen.getByRole("button", { name: "Replace Settings" })).toHaveFocus();
  });

  it("is not taken from elsewhere", () => {
    const { redraw } = stone(place("notifications"));
    row("sync:conflict").focus();
    row("sync:conflict").blur();
    redraw(place("notifications", { rows: [] }));
    expect(document.body).toHaveFocus();
  });
});

describe("a feature on its folder's stone", () => {
  it("says its state and does what its stone does, in a strip of its own", async () => {
    const pause = run(() => "It could not be paused.");
    const shown = place("recordings", {
      acts: [
        { id: "finish", label: "Finish and save", main: true, run: run() },
        { id: "pause", label: "Pause", run: pause },
      ],
    });
    const { container } = render(
      <PlaceStrip place={shown} pin={null} onTarget={() => {}} driveOf={driveOf} />,
    );
    const strip = screen.getByRole("group", { name: "Recordings" });
    expect(strip).toHaveTextContent("Harbor call, into tgdrive");
    expect(strip).toHaveTextContent(/Recording12:4\d/);
    // The folder's own list says the rest.
    expect(within(strip).queryByText("Tuesday call")).toBeNull();
    fireEvent.click(within(strip).getByRole("button", { name: "Pause" }));
    expect(await within(strip).findByRole("alert")).toHaveTextContent("It could not be paused.");
    expect(pause).toHaveBeenCalledTimes(1);
    expect(await violations(container)).toEqual([]);
  });

  it("leads to all the feature has, where the map can open it", async () => {
    const onAll = vi.fn();
    const strip = (all?: () => void) => (
      <PlaceStrip
        place={place("settings")}
        pin={null}
        onTarget={() => {}}
        driveOf={driveOf}
        onAll={all}
      />
    );
    const { container, rerender } = render(strip());
    expect(screen.queryByRole("button")).toBeNull();
    rerender(strip(onAll));
    fireEvent.click(screen.getByRole("button", { name: "All of Settings" }));
    expect(onAll).toHaveBeenCalledTimes(1);
    expect(await violations(container)).toEqual([]);
  });

  it("says its reading when nothing runs and there is no sentence", () => {
    render(
      <PlaceStrip place={place("messages")} pin={null} onTarget={() => {}} driveOf={driveOf} />,
    );
    expect(screen.getByRole("group", { name: "Messages" })).toHaveTextContent("3 unread");
  });
});

const link = (id: string, more: Partial<PlaceLink> = {}): PlaceLink => ({
  id,
  verb: "Finds",
  title: `Stone ${id}`,
  icon: "file",
  target: { to: "place", id },
  ...more,
});
const box = (top: number): Rect => ({ left: 1150, top, width: 280, height: 130 });

describe("its neighbours", () => {
  it("are stones named with their verb, opened by the rock or the name, once", async () => {
    const onTarget = vi.fn();
    render(
      <ul aria-label="Stones">
        <PlaceBank
          links={[
            link("a", { detail: "2 conflicts", drive: { domain: "neuradrive" } }),
            link("b", { inward: true, verb: "Reported by" }),
            link("c"),
          ]}
          boxes={[box(200), box(420)]}
          onTarget={onTarget}
          driveOf={driveOf}
        />
      </ul>,
    );
    const stones = screen.getAllByRole("listitem");
    // One the map has no room for is not drawn over another.
    expect(stones).toHaveLength(2);
    const first = within(stones[0]).getByRole("button", { name: /^Finds:\s*Stone a$/ });
    expect(stones[0]).toHaveTextContent("2 conflicts");
    expect(
      within(stones[1]).getByRole("button", { name: /^Reported by:\s*Stone b$/ }),
    ).toBeVisible();
    fireEvent.click(first);
    fireEvent.click(stones[1]);
    expect(onTarget.mock.calls.map(([target]) => target.id)).toEqual(["a", "b"]);
    first.focus();
    fireEvent.keyDown(first, { key: "ArrowDown" });
    expect(within(stones[1]).getByRole("button")).toHaveFocus();
    expect(await violations(screen.getByRole("list", { name: "Stones" }))).toEqual([]);
  });
});

describe("bankEdges", () => {
  /** The two ends of a path `M x y C … x y`. */
  const ends = (path: string) => {
    const n = path.match(/-?[\d.]+/g)?.map(Number) ?? [];
    return { from: { x: n[0], y: n[1] }, to: { x: n[6], y: n[7] } };
  };
  const right = BOUNDS.left + BOUNDS.width;

  it("runs from the stone to each neighbour, and ends on the stone when it is inward", () => {
    const [out, inward] = bankEdges(
      [link("a"), link("b", { inward: true, verb: "Reported by" })],
      [box(200), box(480)],
      BOUNDS,
    );
    expect([out.name, inward.name]).toEqual(["Finds", "Reported by"]);
    const a = ends(out.path);
    const b = ends(inward.path);
    for (const [near, far, top] of [
      [a.from, a.to, 200],
      [b.to, b.from, 480],
    ] as const) {
      expect(near.x).toBeGreaterThan(right - 60);
      expect(near.x).toBeLessThan(right);
      expect(near.y).toBeGreaterThan(BOUNDS.top);
      expect(near.y).toBeLessThan(BOUNDS.top + BOUNDS.height);
      expect(far.x).toBeGreaterThanOrEqual(1150);
      expect(far.x).toBeLessThan(1150 + 140);
      expect(far.y).toBe(top + 65);
    }
    expect(out.middle.x).toBe((a.from.x + a.to.x) / 2);
  });

  it("fans four out in the neighbours' order", () => {
    const tops = [120, 280, 440, 600];
    const starts = bankEdges(
      tops.map(String).map((id) => link(id)),
      tops.map(box),
      BOUNDS,
    ).map(({ path }) => ends(path).from.y);
    expect(new Set(starts).size).toBe(4);
    expect([...starts].sort((a, b) => a - b)).toEqual(starts);
  });

  it("leaves the top of the stone for a neighbour that stands over it", () => {
    const [edge] = bankEdges([link("a")], [{ left: 60, top: 80, width: 100, height: 50 }], {
      left: 4,
      top: 330,
      width: 382,
      height: 455,
    });
    expect(ends(edge.path).from.y).toBe(330);
    expect(ends(edge.path).to).toEqual({ x: 110, y: 130 });
  });

  it("draws none for a neighbour without a box", () => {
    expect(bankEdges([link("a"), link("b")], [box(200)], BOUNDS)).toHaveLength(1);
    expect(bankEdges([], [], BOUNDS)).toEqual([]);
  });
});

describe("lazy PlaceFace.body slot on the ordinary Stone (all-in-river E02-REQ-02)", () => {
  it("loads an inline body inside Stone, recovers on retry or loader change, and calls onLeave on unmount", async () => {
    let failA = true;
    const loadA = vi.fn(async () => {
      if (failA) throw new Error("network");
      return function InlineA({ bodyKey }: { bodyKey?: string }) {
        return (
          <div>
            <p>Inline body for {bodyKey}</p>
            <input aria-label="Inline text" />
            <input type="checkbox" aria-label="Inline check" />
            <input type="radio" aria-label="Inline radio" />
            {createPortal(
              <div data-testid="portaled-popup">
                <button type="button">Portaled option</button>
              </div>,
              document.body,
            )}
          </div>
        );
      };
    });
    const loadB = vi.fn(async () => {
      return function InlineB({ bodyKey }: { bodyKey?: string }) {
        return <p>Second loader for {bodyKey}</p>;
      };
    });
    const cancel = vi.fn();
    const onLeave = vi.fn();
    const { onKeyDown, redraw, unmount } = stone(
      place("settings", {
        crumb: "Account & device",
        cancel,
        cancelLabel: "All settings",
        body: loadA,
        bodyKey: "account",
        onLeave,
        rows: [],
        acts: [],
        empty: "",
      }),
    );

    expect(screen.getByText("Settings › Account & device")).toBeInTheDocument();
    expect(screen.getByRole("button", { name: "Pinned" })).toBeInTheDocument();
    expect(screen.getByRole("button", { name: "All settings" })).toHaveFocus();

    // Error state offers Retry, and switching to a distinct loader B is never blocked by A's failure.
    expect(await screen.findByText("This could not be loaded.")).toBeInTheDocument();
    redraw(
      place("settings", {
        crumb: "Notes",
        cancel,
        cancelLabel: "All settings",
        body: loadB,
        bodyKey: "notes",
        onLeave,
        rows: [],
        acts: [],
        empty: "",
      }),
    );
    expect(await screen.findByText("Second loader for notes")).toBeInTheDocument();

    // Switching back to loader A still shows retry until Retry clears its failure.
    redraw(
      place("settings", {
        crumb: "Account & device",
        cancel,
        cancelLabel: "All settings",
        body: loadA,
        bodyKey: "account",
        onLeave,
        rows: [],
        acts: [],
        empty: "",
      }),
    );
    expect(screen.getByText("This could not be loaded.")).toBeInTheDocument();
    failA = false;
    fireEvent.click(screen.getByRole("button", { name: "Try again" }));
    expect(await screen.findByText("Inline body for account")).toBeInTheDocument();

    const surface = document.querySelector(".place-stone-surface");
    expect(surface).toHaveClass("dark", "room-river");

    // Single-key shortcuts inside the inline form do not leak to the map.
    const input = screen.getByRole("textbox", { name: "Inline text" });
    input.focus();
    fireEvent.keyDown(input, { key: "ArrowLeft" });
    expect(onKeyDown).not.toHaveBeenCalled();

    // Held Escape (repeat: true) inside an input is consumed without blurring or calling cancel.
    const repeated = new KeyboardEvent("keydown", {
      key: "Escape",
      repeat: true,
      bubbles: true,
      cancelable: true,
    });
    input.dispatchEvent(repeated);
    expect(repeated.defaultPrevented).toBe(true);
    expect(input).toHaveFocus();
    expect(cancel).not.toHaveBeenCalled();

    // First non-repeat Escape inside a text input blurs the field without calling cancel; second Escape calls cancel.
    fireEvent.keyDown(input, { key: "Escape" });
    expect(input).not.toHaveFocus();
    expect(cancel).not.toHaveBeenCalled();
    fireEvent.keyDown(document.activeElement as Element, { key: "Escape" });
    expect(cancel).toHaveBeenCalledTimes(1);
    expect(onKeyDown).not.toHaveBeenCalled();

    // Checkbox and radio inputs inside the surface exit in 1 Escape press.
    const check = screen.getByRole("checkbox", { name: "Inline check" });
    check.focus();
    fireEvent.keyDown(check, { key: "Escape" });
    expect(cancel).toHaveBeenCalledTimes(2);

    const radio = screen.getByRole("radio", { name: "Inline radio" });
    radio.focus();
    fireEvent.keyDown(radio, { key: "Escape" });
    expect(cancel).toHaveBeenCalledTimes(3);

    // Portaled overlay events (target outside stone) do not trigger cancel or get swallowed by StoneBody.
    const portaledBtn = screen.getByRole("button", { name: "Portaled option" });
    fireEvent.keyDown(portaledBtn, { key: "Escape" });
    expect(cancel).toHaveBeenCalledTimes(3);
    expect(onKeyDown).toHaveBeenCalledTimes(1);

    // Open modal dialog (`underDialog()`) blocks Stone's Escape handler even for elements inside stone.
    const dialog = document.createElement("div");
    dialog.setAttribute("role", "dialog");
    document.body.append(dialog);
    fireEvent.keyDown(screen.getByRole("button", { name: "All settings" }), { key: "Escape" });
    expect(cancel).toHaveBeenCalledTimes(3);
    dialog.remove();

    // Unmounting Stone calls onLeave once (after the StrictMode-safe microtask).
    expect(onLeave).not.toHaveBeenCalled();
    unmount();
    await Promise.resolve();
    expect(onLeave).toHaveBeenCalledTimes(1);
  });

  it("keeps existing Field and NumberControl Escape contracts unchanged outside .place-stone-surface", () => {
    const cancel = vi.fn();
    const { redraw } = stone(
      place("recordings", {
        fields: [{ id: "title", label: "Title", value: "", change: () => {} }],
        cancel,
        acts: [],
      }),
    );
    const field = screen.getByRole("textbox", { name: "Title" });
    field.focus();
    fireEvent.keyDown(field, { key: "Escape" });
    expect(cancel).toHaveBeenCalledTimes(1);

    redraw(
      place("recordings", {
        fields: [],
        settings: [
          {
            id: "limit",
            label: "Limit",
            value: "5 minutes",
            layer: "this device",
            control: {
              kind: "number",
              value: 5,
              unit: "minutes",
              min: 1,
              max: 60,
              put: async () => null,
            },
          },
        ],
        cancel,
        acts: [],
      }),
    );
    const num = screen.getByRole("textbox", { name: "Limit minutes" });
    num.focus();
    // Unedited NumberControl passes Escape directly to Stone's cancel in 1 press.
    fireEvent.keyDown(num, { key: "Escape" });
    expect(cancel).toHaveBeenCalledTimes(2);
    // Edited NumberControl clears its draft on 1st Escape and calls cancel on 2nd.
    fireEvent.change(num, { target: { value: "12" } });
    fireEvent.keyDown(num, { key: "Escape" });
    expect(num).toHaveValue("5");
    expect(cancel).toHaveBeenCalledTimes(2);
    fireEvent.keyDown(num, { key: "Escape" });
    expect(cancel).toHaveBeenCalledTimes(3);
  });

  it("takes the focus from nobody when the open view is only called something else", async () => {
    const Card = () => <textarea aria-label="Draft" />;
    const body = async () => Card;
    const open = (crumb: string, bodyKey: string) =>
      place("messages", { crumb, body, bodyKey, cancel: () => {}, rows: [], acts: [], empty: "" });
    const { redraw } = stone(open("Looking for its room…", "draft:1"));
    const field = await screen.findByRole("textbox", { name: "Draft" });
    field.focus();
    redraw(open("Team", "draft:1"));
    expect(screen.getByRole("heading", { name: "Team" })).toBeInTheDocument();
    expect(field).toHaveFocus();
    // Another one under the same name is another view.
    redraw(open("Team", "draft:2"));
    expect(field).not.toHaveFocus();
  });

  it("says why something asked for from elsewhere was not done for as long as its face does", () => {
    const refused = { text: "The last recording is still being saved.", at: 1 };
    const { redraw } = stone(place("recordings", { refused }));
    expect(screen.getByRole("alert")).toHaveTextContent(refused.text);
    const alert = screen.getByRole("alert");
    // The same one, on another face of the stone too: it was said.
    redraw(place("recordings", { refused, note: "Read again." }));
    redraw(place("recordings", { refused, crumb: "Find", cancel: () => {}, acts: [], rows: [] }));
    expect(screen.getByRole("alert")).toBe(alert);
    redraw(place("recordings", { refused: null }));
    expect(screen.queryByRole("alert")).toBeNull();
    // Another one for the same reason is said anew.
    redraw(place("recordings", { refused }));
    const before = screen.getByRole("alert");
    redraw(place("recordings", { refused: { ...refused, at: 2 } }));
    expect(screen.getByRole("alert")).not.toBe(before);
  });

  it("gives the focus back to the act that opened a sub-view, as to a row", () => {
    const find: PlaceAct = { id: "find", label: "Find", run: () => null };
    const list = place("recordings", { acts: [find] });
    const { redraw } = stone(
      place("recordings", { acts: [], rows: [], crumb: "Find", cancel: () => {} }),
    );
    redraw({ ...list, face: { ...list.face, returnTo: { row: "find", top: 0, seq: 1 } } });
    expect(screen.getByRole("button", { name: "Find" })).toHaveFocus();
  });

  it("restores focus, scroller scrollTop, and body scrollTop via returnTo when leaving a crumb sub-view", () => {
    const cancel = vi.fn();
    const rows: PlaceRow[] = [
      { id: "category:account", title: "Account & device" },
      { id: "category:notifications", title: "Notifications & dock" },
      { id: "category:privacy", title: "Privacy & diagnostics" },
    ];
    const { redraw } = stone(
      place("settings", {
        crumb: "Privacy & diagnostics",
        cancel,
        cancelLabel: "All settings",
        rows: [],
        acts: [],
        empty: "",
      }),
    );
    expect(screen.getByRole("button", { name: "All settings" })).toHaveFocus();

    redraw(
      place("settings", {
        crumb: undefined,
        cancel: undefined,
        cancelLabel: undefined,
        rows,
        acts: [],
        returnTo: { row: "category:privacy", top: 96, bodyTop: 32, seq: 1 },
      }),
    );

    expect(row("category:privacy")).toHaveFocus();
    const scroller = document.querySelector<HTMLElement>(".journey-face-scroller");
    const bodyEl = document.querySelector<HTMLElement>(".place-stone-body");
    expect(scroller?.scrollTop).toBe(96);
    expect(bodyEl?.scrollTop).toBe(32);
  });
});
