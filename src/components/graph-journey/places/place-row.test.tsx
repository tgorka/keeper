/**
 * How old a thing is, said short, how tall the rows of a stone stand (E06-REQ-10), and whose a press
 * on a row is: its own or an act's.
 */
import { act, cleanup, fireEvent, render, screen } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { PlaceRow, PlaceTarget } from "./contract";
import { PlaceRows, rowHeight, rowLines, shortAge, useActs } from "./place-row";

const at = (iso: string) => new Date(iso).getTime();
/** Local time, as a person reads it: no zone. */
const NOW = at("2026-12-22T13:00:00");

describe("shortAge", () => {
  it.each([
    ["2026-12-22T12:59:30", "now"],
    ["2026-12-22T12:58:00", "2 min"],
    ["2026-12-22T12:00:01", "59 min"],
    ["2026-12-22T12:00:00", "1 h"],
    ["2026-12-22T00:30:00", "12 h"],
    ["2026-12-21T23:30:00", "yesterday"],
    ["2026-12-21T00:10:00", "yesterday"],
    ["2026-12-20T23:59:00", "2 days"],
    ["2026-12-16T09:00:00", "6 days"],
    ["2026-12-15T23:00:00", "15 Dec"],
    ["2025-12-23T23:00:00", "23 Dec 2025"],
  ])("says %s as %s", (then, said) => {
    expect(shortAge(at(then), NOW)).toBe(said);
  });

  it("keeps the evening in hours just after midnight", () => {
    expect(shortAge(at("2026-12-21T22:00:00"), at("2026-12-22T01:00:00"))).toBe("3 h");
  });

  it("is now for a clock that runs ahead, and silent for what is no time", () => {
    expect(shortAge(NOW + 3_600_000, NOW)).toBe("now");
    for (const none of [null, undefined, Number.NaN, 0, -5, 9e15]) {
      expect(shortAge(none, NOW)).toBeNull();
    }
  });
});

describe("the rows' height", () => {
  const row = (detail?: string): PlaceRow => ({ id: detail ?? "none", title: "A", detail });

  it("is one line while every detail is short, and two for all once one is not", () => {
    expect(rowLines([row("48 min"), row(), row("6.2 of 16 GB")], 551)).toBe(1);
    expect(rowLines([row("48 min"), row("Changed here and on another device.")], 551)).toBe(2);
    // On a narrow stone it would leave the title nothing: it stands under it.
    expect(rowLines([row("48 min"), row("Just saved · 48 min")], 551)).toBe(1);
    expect(rowLines([row("48 min"), row("Just saved · 48 min")], 305)).toBe(2);
    expect(rowLines([row("48 min"), row("57 sec"), row("1 h 12 min")], 305)).toBe(1);
    expect(rowHeight(2, 615)).toBeGreaterThan(rowHeight(1, 615));
  });

  it("stays a height a finger can press and a rock can hold", () => {
    for (const lines of [1, 2] as const) {
      expect(rowHeight(lines, 200)).toBeGreaterThanOrEqual(38);
      expect(rowHeight(lines, 200, true)).toBeGreaterThanOrEqual(44);
      expect(rowHeight(lines, 2000)).toBeLessThanOrEqual(64);
    }
  });
});

describe("rows pressed with a finger", () => {
  it("keep their height where two fill the list to the pixel", () => {
    // Two rows of 44 px and the insets.
    vi.spyOn(Element.prototype, "clientHeight", "get").mockReturnValue(108);
    const rows = [1, 2, 3, 4].map((n): PlaceRow => ({ id: `r${n}`, title: `Row ${n}` }));
    function Rows() {
      return (
        <PlaceRows
          label="Rows"
          rows={rows}
          width={360}
          touch
          returnedTo={null}
          selected={null}
          openAt={0}
          onTop={() => {}}
          acts={useActs()}
          driveOf={() => undefined}
          onSelect={() => {}}
          onTarget={() => {}}
        />
      );
    }
    render(<Rows />);
    expect(screen.getAllByRole("listitem")[0].style.height).toBe("44px");
    vi.restoreAllMocks();
  });
});

describe("a row whose acts stay and that names its drive", () => {
  it("has them in sight beside the drive's name, and the first press is the act's", async () => {
    const [sync, chosen] = [vi.fn(() => null), vi.fn()];
    const row: PlaceRow = {
      id: "connection:beta/code",
      title: "code",
      detail: "Next run tomorrow",
      drive: { domain: "beta" },
      namesDrive: true,
      actsStay: true,
      acts: [{ id: "now", label: "Sync now", icon: "sync", run: sync }],
    };
    function Rows() {
      return (
        <PlaceRows
          label="Rows"
          rows={[row]}
          width={600}
          returnedTo={null}
          selected={null}
          openAt={0}
          onTop={() => {}}
          acts={useActs()}
          driveOf={() => undefined}
          onSelect={chosen}
          onTarget={() => {}}
        />
      );
    }
    render(<Rows />);
    // The map has no mark for this drive: its name stands there all the same.
    expect(screen.getByText("beta")).toBeInTheDocument();
    const button = screen.getByRole("button", { name: "Sync now" });
    expect(button.closest(".place-row-acts")).toHaveAttribute("data-stay");
    expect(button).toHaveAccessibleDescription("code , in beta");
    // No wait and no way to it, unlike acts that come over the words.
    const at = { pointerType: "mouse", clientX: 200, clientY: 20, detail: 1 };
    fireEvent.pointerEnter(button, at);
    fireEvent.pointerDown(button, at);
    fireEvent.click(button, at);
    await act(async () => {});
    expect(sync).toHaveBeenCalledTimes(1);
    expect(chosen).not.toHaveBeenCalled();
  });
});

describe("a press on a row", () => {
  const [archive, open, onSelect] = [vi.fn(() => null), vi.fn(), vi.fn()];
  const row: PlaceRow = {
    id: "thread:mcp:launch:1",
    title: "Berths",
    target: { to: "elsewhere", run: open },
    acts: [
      { id: "settle", label: "Settle", run: () => null },
      { id: "archive", label: "Archive", run: archive },
    ],
  };
  function Rows({ chosen = false }) {
    const acts = useActs();
    return (
      <>
        {acts.refusal && <p role="alert">{acts.refusal.text}</p>}
        <PlaceRows
          label="Rows"
          rows={[row]}
          width={600}
          returnedTo={null}
          selected={chosen ? row.id : null}
          openAt={0}
          onTop={() => {}}
          acts={acts}
          driveOf={() => undefined}
          onSelect={onSelect}
          onTarget={(target) => target.to === "elsewhere" && target.run()}
        />
      </>
    );
  }
  const name = () => screen.getByRole("link", { name: "Berths" });
  const button = (label = "Archive") => screen.getByRole("button", { name: label });
  const wait = (ms: number) => act(() => vi.advanceTimersByTimeAsync(ms));
  /** The pointer comes onto the row at `x`, over `on`. */
  const comes = (on: Element, x: number, pointerType = "mouse") => {
    fireEvent.pointerEnter(name(), { pointerType, clientX: x, clientY: 20 });
    moves(on, x, pointerType);
  };
  const moves = (on: Element, x: number, pointerType = "mouse") =>
    fireEvent.pointerMove(on, { pointerType, clientX: x, clientY: 20 });
  const press = async (on: Element, { x = 200, pointerType = "mouse", detail = 1 } = {}) => {
    const at = { pointerType, clientX: x, clientY: 20, detail };
    fireEvent.pointerDown(on, at);
    // The press gives a control the focus, unless somebody takes that away.
    if (fireEvent.mouseDown(on, at)) (on as HTMLElement).focus();
    fireEvent.pointerUp(on, at);
    fireEvent.mouseUp(on, at);
    fireEvent.click(on, at);
    if (detail === 2) fireEvent.doubleClick(on, at);
    await act(async () => {});
  };

  /** How long ago the hand made what the page hears now. */
  let late = 0;
  beforeEach(() => {
    vi.useFakeTimers();
    // React takes an event of the time 0 for one without a time.
    vi.advanceTimersByTime(1_000);
    late = 0;
    vi.spyOn(Event.prototype, "timeStamp", "get").mockImplementation(
      () => performance.now() - late,
    );
    for (const one of [archive, open, onSelect]) one.mockClear();
    render(<Rows />);
  });
  afterEach(() => {
    cleanup();
    vi.useRealTimers();
    vi.restoreAllMocks();
  });

  it("is the row's when a busy map hears it long after the hand made it", async () => {
    comes(name(), 20);
    await wait(50);
    moves(button(), 200);
    await wait(500);
    late = 500;
    await press(button());
    expect(archive).not.toHaveBeenCalled();
    expect(onSelect).toHaveBeenCalledOnce();
    // The second of a double click 200 ms on, heard later still.
    await wait(700);
    late = 1_000;
    await press(button(), { detail: 2 });
    expect(archive).not.toHaveBeenCalled();
    expect(open).toHaveBeenCalledOnce();
  });

  it.each([
    0, 150, 2_000,
  ])("is the row's where an act came to lie under it, %d ms on", async (ms) => {
    comes(button(), 200);
    await wait(ms);
    // A hand at rest is not quite still.
    moves(button(), 202);
    await wait(ms);
    await press(button(), { x: 202 });
    expect(archive).not.toHaveBeenCalled();
    expect(onSelect).toHaveBeenLastCalledWith(row.id);
    // The next key is the row's too: Enter opens it, and archives nothing.
    expect(name()).toHaveFocus();
    await press(button(), { x: 202, detail: 2 });
    expect(open).toHaveBeenCalledTimes(1);
    expect(archive).not.toHaveBeenCalled();
  });

  it.each([
    false,
    true,
  ])("is an act's the first time, once they were in sight a moment (chosen: %s)", async (chosen) => {
    cleanup();
    render(<Rows chosen={chosen} />);
    comes(name(), 20);
    await wait(400);
    moves(button(), 200);
    await wait(50);
    await press(button());
    expect(archive).toHaveBeenCalledOnce();
    expect(onSelect).not.toHaveBeenCalled();
    await wait(1_000);
    expect(screen.queryByRole("alert")).toBeNull();
  });

  it.each([
    ["behind", 4_294_967_296],
    ["ahead", -4_294_967_296],
  ])("is an act's the first time by a clock far %s of the page's, too", async (_, by) => {
    late = by;
    comes(name(), 20);
    await wait(400);
    moves(button(), 200);
    await wait(50);
    await press(button());
    expect(archive).toHaveBeenCalledOnce();
    // And one that came too soon is the row's still.
    comes(name(), 20);
    await wait(50);
    moves(button(), 200);
    await press(button());
    expect(archive).toHaveBeenCalledOnce();
    expect(onSelect).toHaveBeenCalledOnce();
  });

  it("is an act's as soon as the pointer comes from another act", async () => {
    comes(name(), 20);
    await wait(1_000);
    moves(button("Settle"), 120);
    await wait(400);
    moves(button(), 200);
    await wait(150);
    await press(button());
    expect(archive).toHaveBeenCalledOnce();
    expect(onSelect).not.toHaveBeenCalled();
  });

  it("is the row's while they have only come, though the pointer went to one", async () => {
    comes(name(), 20);
    moves(button(), 200);
    await wait(290);
    await press(button());
    expect(archive).not.toHaveBeenCalled();
    expect(onSelect).toHaveBeenCalledOnce();
    // The second of a double click comes when they were in sight long enough, and is the row's all the same.
    await wait(200);
    await press(button(), { detail: 2 });
    expect(archive).not.toHaveBeenCalled();
    expect(open).toHaveBeenCalledOnce();
  });

  it("is the row's when a double click began on its words and ends on an act", async () => {
    comes(name(), 20);
    await wait(1_000);
    moves(name(), 160);
    await press(name(), { x: 160 });
    moves(button(), 163);
    await wait(150);
    await press(button(), { x: 163, detail: 2 });
    expect(archive).not.toHaveBeenCalled();
    expect(open).toHaveBeenCalledOnce();
    // Further off it is another press.
    moves(button(), 200);
    await press(button());
    expect(archive).toHaveBeenCalledOnce();
  });

  it("cancels the aim reminder when the pointer leaves before it fires", async () => {
    cleanup();
    render(<Rows chosen />);
    comes(button(), 200);
    await press(button(), { x: 200 });
    expect(archive).not.toHaveBeenCalled();
    // Leave at 450 ms before the 500 ms reminder fires, then re-enter and press stationary at 510 ms.
    await wait(450);
    fireEvent.pointerLeave(button(), { pointerType: "mouse", clientX: 200, clientY: 20 });
    comes(button(), 200);
    await wait(60);
    await press(button(), { x: 200 });
    expect(archive).not.toHaveBeenCalled();
    expect(screen.queryByRole("alert")).toBeNull();
  });

  it("is the row's when the row came under a pointer that rests, as by scrolling", async () => {
    comes(name(), 20);
    await wait(1_000);
    moves(button(), 200);
    comes(button(), 200);
    await wait(400);
    await press(button());
    expect(archive).not.toHaveBeenCalled();
    expect(onSelect).toHaveBeenCalledOnce();
  });

  it("is an act's the next time, when it only came too soon", async () => {
    comes(name(), 20);
    await wait(50);
    moves(button(), 200);
    await wait(50);
    await press(button());
    expect(archive).not.toHaveBeenCalled();
    expect(onSelect).toHaveBeenCalledOnce();
    // The hand rests where it is: no move tells of it.
    await wait(1_000);
    await press(button());
    expect(archive).toHaveBeenCalledOnce();
  });

  it("is an act's when the pointer went away and back to where it was pressed", async () => {
    comes(name(), 20);
    moves(button(), 200);
    await press(button());
    fireEvent.pointerOut(button(), { relatedTarget: name(), pointerType: "mouse" });
    moves(name(), 60);
    await wait(1_000);
    moves(button(), 200);
    await wait(400);
    await press(button());
    expect(archive).toHaveBeenCalledOnce();
  });

  it("says so when it changes nothing, and is the act's from then on", async () => {
    cleanup();
    render(<Rows chosen />);
    comes(button(), 200);
    await wait(2_000);
    await press(button());
    // It may be the first of a double click, which opens the row.
    expect(screen.queryByRole("alert")).toBeNull();
    await wait(200);
    await press(button(), { detail: 2 });
    expect(open).toHaveBeenCalledOnce();
    await wait(2_000);
    expect(screen.queryByRole("alert")).toBeNull();

    await press(button());
    await wait(600);
    expect(screen.getByRole("alert")).toHaveTextContent(
      "“Archive” was not pressed yet. Press it once more.",
    );
    expect(archive).not.toHaveBeenCalled();
    await wait(400);
    await press(button());
    expect(archive).toHaveBeenCalledOnce();
  });

  it("is an act's that was drawn before the pointer came, for the focus in the row", async () => {
    comes(button(), 200);
    await press(button());
    expect(name()).toHaveFocus();
    // It leaves, and comes back to an act that is there to be seen.
    comes(button(), 200);
    await wait(150);
    await press(button());
    expect(archive).not.toHaveBeenCalled();
    comes(button(), 200);
    await wait(350);
    await press(button());
    expect(archive).toHaveBeenCalledTimes(1);
  });

  it("is guarded for a pen that hovers as for a mouse, and at once for one that does not", async () => {
    const pen = { pointerType: "pen" };
    comes(name(), 200, "pen");
    await press(button(), pen);
    expect(archive).not.toHaveBeenCalled();
    moves(button(), 215, "pen");
    await wait(350);
    await press(button(), { ...pen, x: 215 });
    expect(archive).toHaveBeenCalledTimes(1);
    // One that draws nothing before it touches comes with its press.
    fireEvent.pointerEnter(name(), { ...pen, clientX: 200, clientY: 20 });
    await press(button(), pen);
    expect(archive).toHaveBeenCalledTimes(2);
  });

  it("is an act's at once by a finger and by the keyboard", async () => {
    await press(button(), { pointerType: "touch" });
    expect(archive).toHaveBeenCalledTimes(1);
    comes(button(), 200);
    await press(button());
    expect(archive).toHaveBeenCalledTimes(1);
    button().focus();
    fireEvent.click(button(), { detail: 0 });
    await act(async () => {});
    expect(archive).toHaveBeenCalledTimes(2);
  });
});

describe("a row that one press opens", () => {
  const [archive, open, onSelect] = [vi.fn(() => null), vi.fn(), vi.fn()];
  function Rows({ target }: { target?: PlaceTarget }) {
    const acts = [{ id: "archive", label: "Archive", run: archive }];
    return (
      <PlaceRows
        label="Rows"
        rows={[{ id: "pin:a", title: "Berths", opens: true, target, acts }]}
        width={600}
        returnedTo={null}
        selected={null}
        openAt={0}
        onTop={() => {}}
        acts={useActs()}
        driveOf={() => undefined}
        onSelect={onSelect}
        onTarget={open}
      />
    );
  }
  const to: PlaceTarget = { to: "place", id: "sync" };
  const twice = (on: Element) => {
    for (const detail of [1, 2]) {
      const at = { pointerType: "mouse", clientX: 200, clientY: 20, detail };
      fireEvent.pointerDown(on, at);
      fireEvent.click(on, at);
    }
    fireEvent.doubleClick(on, { detail: 2 });
  };
  beforeEach(() => {
    for (const one of [archive, open, onSelect]) one.mockClear();
  });

  it("opens at the first click, and a double click opens it once", () => {
    render(<Rows target={to} />);
    fireEvent.click(screen.getByText("Berths"), { detail: 1 });
    expect(open).toHaveBeenCalledExactlyOnceWith(to);
    expect(onSelect).toHaveBeenCalledWith("pin:a");
    open.mockClear();
    twice(screen.getByText("Berths"));
    expect(open).toHaveBeenCalledOnce();
  });

  it("opens once by its arrow too, and the second click presses nothing that came under it", () => {
    render(<Rows target={to} />);
    const arrow = screen.getByRole("button", { name: "Open Berths" });
    twice(arrow);
    expect(open).toHaveBeenCalledExactlyOnceWith(to);
    fireEvent.click(arrow, { detail: 1 });
    fireEvent.click(screen.getByRole("button", { name: "Archive" }), { detail: 2 });
    expect(open).toHaveBeenCalledTimes(2);
    expect(archive).not.toHaveBeenCalled();
  });

  it("opens also where an act came to lie under the pointer, which does nothing", () => {
    render(<Rows target={to} />);
    const act = screen.getByRole("button", { name: "Archive" });
    fireEvent.pointerEnter(act, { pointerType: "mouse", clientX: 200, clientY: 20 });
    twice(act);
    expect(open).toHaveBeenCalledOnce();
    expect(archive).not.toHaveBeenCalled();
    expect(screen.getByRole("link", { name: "Berths" })).toHaveFocus();
  });

  it("is only selected when it leads nowhere", () => {
    render(<Rows />);
    twice(screen.getByText("Berths"));
    expect(open).not.toHaveBeenCalled();
    expect(onSelect).toHaveBeenCalledWith("pin:a");
  });

  it("does not double Open on a row whose title already begins with Open", () => {
    function OpenRow() {
      return (
        <PlaceRows
          label="Rows"
          rows={[{ id: "open:account", title: "Open Account", opens: true, target: to }]}
          width={600}
          returnedTo={null}
          selected={null}
          openAt={0}
          onTop={() => {}}
          acts={useActs()}
          driveOf={() => undefined}
          onSelect={onSelect}
          onTarget={open}
        />
      );
    }
    render(<OpenRow />);
    const detach = screen.getByRole("button", { name: "Open Account" });
    expect(detach).toHaveAttribute("title", "Open Account");
    expect(screen.queryByRole("button", { name: "Open Open Account" })).toBeNull();
  });

  it("ignores the second click of a double click on the arrow of a non-opens row", () => {
    const approve = vi.fn();
    function NonOpensRow() {
      return (
        <>
          <PlaceRows
            label="Rows"
            rows={[{ id: "wait", title: "1 change waits for you", target: to }]}
            width={600}
            returnedTo={null}
            selected={null}
            openAt={0}
            onTop={() => {}}
            acts={useActs()}
            driveOf={() => undefined}
            onSelect={onSelect}
            onTarget={open}
          />
          <button type="button" onClick={approve}>
            Approve
          </button>
        </>
      );
    }
    render(<NonOpensRow />);
    const arrow = screen.getByRole("button", { name: "Open 1 change waits for you" });
    fireEvent.click(arrow, { detail: 1 });
    // Second click lands on a newly opened sibling outside the map (e.g. Approve inside Room).
    fireEvent.click(screen.getByRole("button", { name: "Approve" }), { detail: 2 });
    expect(open).toHaveBeenCalledExactlyOnceWith(to);
    expect(approve).not.toHaveBeenCalled();
    // A deliberate first click afterwards goes through normally.
    fireEvent.click(screen.getByRole("button", { name: "Approve" }), { detail: 1 });
    expect(approve).toHaveBeenCalledOnce();
  });

  it("keeps the scroll anchor without jumping twice when pitch decreases near the bottom", () => {
    cleanup();
    vi.useFakeTimers();
    vi.advanceTimersByTime(1_000);
    const observers: ResizeObserverCallback[] = [];
    const OriginalResizeObserver = globalThis.ResizeObserver;
    globalThis.ResizeObserver = class {
      constructor(cb: ResizeObserverCallback) {
        observers.push(cb);
      }
      observe() {}
      unobserve() {}
      disconnect() {}
    };

    let currentHeight = 200;
    vi.spyOn(Element.prototype, "clientHeight", "get").mockImplementation(function (this: Element) {
      return this.classList.contains("journey-vlist") ? currentHeight : 0;
    });

    const rows = Array.from(
      { length: 20 },
      (_, i): PlaceRow => ({
        id: `r${i}`,
        title: `Row ${i}`,
      }),
    );
    const onTop = vi.fn();
    function Harness() {
      return (
        <PlaceRows
          label="Rows"
          rows={rows}
          width={600}
          returnedTo={null}
          selected={null}
          openAt={0}
          onTop={onTop}
          acts={useActs()}
          driveOf={() => undefined}
          onSelect={() => {}}
          onTarget={() => {}}
        />
      );
    }

    try {
      render(<Harness />);
      const listEl = screen.getByRole("list", { name: "Rows" });
      const scroller = listEl.parentElement as HTMLElement;
      const pitchBefore = Number.parseFloat(screen.getAllByRole("listitem")[0].style.height);

      // Emulate browser scrollTop clamping whenever the inner list shrinks during a resize.
      let rawScrollTop = 0;
      const maxScroll = () =>
        Math.max(0, (Number.parseFloat(listEl.style.height) || 0) - currentHeight);
      Object.defineProperty(scroller, "scrollTop", {
        configurable: true,
        get: () => Math.min(rawScrollTop, maxScroll()),
        set: (v: number) => {
          rawScrollTop = Math.max(0, Math.min(v, maxScroll()));
        },
      });

      // Settle past LAYING_OUT_MS, then scroll near the bottom (first row = 14).
      vi.advanceTimersByTime(1_000);
      scroller.scrollTop = 14 * pitchBefore;
      fireEvent.scroll(scroller);
      expect(scroller.scrollTop).toBe(14 * pitchBefore);

      // Grow viewport slightly (200 -> 216) so more whole rows fit and pitch decreases,
      // causing the browser to clamp scrollTop before PlaceRows's layout effect runs.
      currentHeight = 216;
      act(() => {
        for (const cb of observers) cb([], {} as ResizeObserver);
      });

      const pitchAfter = Number.parseFloat(screen.getAllByRole("listitem")[0].style.height);
      expect(pitchAfter).toBeLessThan(pitchBefore);
      expect(scroller.scrollTop).toBe(Math.min(14 * pitchAfter, maxScroll()));
    } finally {
      globalThis.ResizeObserver = OriginalResizeObserver;
    }
  });
});
