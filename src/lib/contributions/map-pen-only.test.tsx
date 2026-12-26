/** "Pen only" on a tablet's map: what a finger, a pen, a key and the hand beside the pen may do, in every layout. */
import { act, fireEvent, render, screen, within } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { forgetPenOnlyForTest, isPenOnly, setPenOnly } from "@/lib/pen-only";
import { capabilitiesStore, DEFAULT_CAPABILITIES } from "@/lib/stores/capabilities";
import { setMapBarSlot } from "@/lib/stores/map-bar";
import MapCorner from "./map-corner";
import { PEN_ONLY_HINT } from "./map-pen-only";

const seen = vi.hoisted(() => ({ wide: true }));
vi.mock("@/lib/crash-report", () => ({ reportFrontendError: vi.fn() }));
vi.mock("./offline-word", () => ({ useOfflineWord: () => null }));
vi.mock("@/hooks/use-wide-map", () => ({ useWideMap: () => seen.wide }));
vi.mock("@/components/keeperbook/shelf-host", () => ({
  keeperbookShelf: () => ({ drives: async () => [], subscribe: () => () => {} }),
}));

const pressed = vi.fn();
const held = vi.fn();
const scrolled = vi.fn();
const heard = () => pressed.mock.calls.map(([name]) => name);
/** A map as the river draws it, with the real corner on it. */
function draw() {
  const button = (name: string) => (
    <button type="button" onClick={() => pressed(name)} onContextMenu={() => held(name)}>
      {name}
    </button>
  );
  render(
    <section className="journey-view" onPointerDown={() => held("map")}>
      <div className="journey-topline">{button("Options")}</div>
      <MapCorner drives={[]} at={[]} onRefuse={() => {}} />
      <div className="journey-stage">
        {button("Row")}
        <div className="place-flags">{button("Flag")}</div>
        <button type="button" className="writing-light" onClick={() => pressed("Light")}>
          Light
        </button>
        <div className="writing-actions">{button("Open")}</div>
        <div className="journey-bank-pager">{button("Next")}</div>
      </div>
      <div className="journey-water-inspector">{button("Close inspector")}</div>
    </section>,
  );
}

const say = (target: Element, type: string, more: object) => {
  const event = new MouseEvent(type, { bubbles: true, cancelable: true, ...more });
  for (const [key, value] of Object.entries(more)) {
    if (!(key in event)) Object.defineProperty(event, key, { value });
  }
  let goesOn = true;
  act(() => {
    goesOn = target.dispatchEvent(event);
  });
  return goesOn;
};
/** What a browser says of one press of `by`, and whether it may scroll from it. */
function press(name: string, by: "touch" | "pen", { to = 0, wait = 0, told = true } = {}) {
  const target = screen.getByRole("button", { name });
  const at = { pointerId: 7, pointerType: by, clientX: 5, clientY: 5 };
  say(target, "pointerdown", at);
  const scrolls = say(target, "touchstart", {});
  if (scrolls) scrolled(name);
  if (to > 0) say(target, "pointermove", { ...at, clientY: 5 + to });
  if (wait > 0) act(() => vi.advanceTimersByTime(wait));
  say(target, "pointerup", { ...at, clientY: 5 + to });
  say(target, "click", { ...(told ? at : {}), detail: 1 });
}
const penIsNear = () =>
  say(document.body, "pointermove", { pointerId: 9, pointerType: "pen", buttons: 0, pressure: 0 });
const lock = () => screen.getByRole("button", { name: "Pen only" });

let bar: HTMLElement;
beforeEach(() => {
  vi.useFakeTimers();
  seen.wide = true;
  bar = document.createElement("header");
  document.body.append(bar);
  capabilitiesStore.setState({ capabilities: { ...DEFAULT_CAPABILITIES, notes: true } });
});
afterEach(() => {
  act(() => {
    setPenOnly(false);
    setMapBarSlot(null);
    // The pen's last word is long ago.
    vi.advanceTimersByTime(5_000);
  });
  forgetPenOnlyForTest();
  vi.useRealTimers();
  vi.clearAllMocks();
  bar.remove();
  capabilitiesStore.setState({ capabilities: DEFAULT_CAPABILITIES });
});

describe("the switch", () => {
  it.each([
    ["in the wide map's corner", true],
    ["in the bar of a map held upright", false],
  ])("answers a finger %s, on and off, also with a pen near", (_, wide) => {
    seen.wide = wide;
    if (!wide) setMapBarSlot(bar);
    draw();
    if (!wide) expect(within(bar).getByRole("button", { name: "Pen only" })).toBe(lock());
    expect(lock()).toHaveAttribute("aria-pressed", "false");
    press("Pen only", "touch");
    expect(lock()).toHaveAttribute("aria-pressed", "true");
    expect(isPenOnly()).toBe(true);
    expect(screen.getByText("Pen only on")).toHaveAttribute("role", "status");
    penIsNear();
    press("Pen only", "touch");
    expect(lock()).toHaveAttribute("aria-pressed", "false");
    expect(screen.getByText("Pen only off")).toHaveAttribute("role", "status");
  });

  it("follows what a page of Keeperbook sets", () => {
    draw();
    act(() => setPenOnly(true));
    expect(lock()).toHaveAttribute("aria-pressed", "true");
  });

  it("guards the map as well once the bar comes after it, and lets go with the corner", () => {
    seen.wide = false;
    setPenOnly(true);
    draw();
    act(() => setMapBarSlot(bar));
    press("Row", "touch");
    expect(heard()).toEqual([]);
  });
});

describe("while it is on", () => {
  beforeEach(() => {
    setPenOnly(true);
    draw();
  });

  it("lets no finger press, scroll or hold a row or a flag", () => {
    press("Row", "touch");
    press("Flag", "touch");
    // An older webview does not say what made the click.
    press("Row", "touch", { told: false });
    say(screen.getByRole("button", { name: "Row" }), "contextmenu", { pointerType: "touch" });
    expect(heard()).toEqual([]);
    expect(scrolled).not.toHaveBeenCalled();
    expect(held).not.toHaveBeenCalled();
  });

  it("goes on answering a finger on the bars, the light, the pager, a preview's buttons and the Inspector", () => {
    const all = ["Options", "Light", "Open", "Next", "Close inspector"];
    for (const name of all) press(name, "touch");
    expect(heard()).toEqual(all);
    expect(scrolled).toHaveBeenCalledTimes(all.length);
  });

  it("lets the pen press, scroll and hold, and keys and a screen reader press", () => {
    press("Row", "pen");
    expect(scrolled).toHaveBeenCalledWith("Row");
    say(screen.getByRole("button", { name: "Row" }), "contextmenu", { pointerType: "pen" });
    expect(held).toHaveBeenCalledWith("Row");
    // Right after a refused finger too: such a click names no pointer and counts no press.
    press("Row", "touch");
    fireEvent.click(screen.getByRole("button", { name: "Row" }), { detail: 0 });
    expect(heard()).toEqual(["Row", "Row"]);
  });

  it("says once what to do after a short press, for two seconds, and again only after it was off", () => {
    press("Row", "touch", { to: 40 });
    press("Row", "touch", { wait: 600 });
    expect(screen.queryByText(PEN_ONLY_HINT)).toBeNull();
    press("Row", "touch");
    expect(screen.getByText(PEN_ONLY_HINT)).toBeInTheDocument();
    act(() => vi.advanceTimersByTime(2_000));
    expect(screen.queryByText(PEN_ONLY_HINT)).toBeNull();
    press("Row", "touch");
    expect(screen.queryByText(PEN_ONLY_HINT)).toBeNull();
    act(() => setPenOnly(false));
    act(() => setPenOnly(true));
    press("Row", "touch");
    expect(screen.getByText(PEN_ONLY_HINT)).toBeInTheDocument();
  });

  it("lets a pen's hold open a flag's menu right after the hand touched the map", () => {
    press("Row", "touch");
    const flag = screen.getByRole("button", { name: "Flag" });
    say(flag, "pointerdown", { pointerId: 9, pointerType: "pen" });
    // The palm comes down beside it, and the flag's own hold names no pointer.
    say(screen.getByRole("button", { name: "Row" }), "pointerdown", {
      pointerId: 7,
      pointerType: "touch",
    });
    say(flag, "contextmenu", {});
    expect(held).toHaveBeenCalledWith("Flag");
  });

  it("forgets the fingers and the pen that were on the glass when another app came", () => {
    const row = screen.getByRole("button", { name: "Row" });
    say(row, "pointerdown", { pointerId: 3, pointerType: "touch" });
    say(row, "pointerdown", { pointerId: 9, pointerType: "pen" });
    act(() => void window.dispatchEvent(new Event("blur")));
    act(() => vi.advanceTimersByTime(5_000));
    press("Row", "touch");
    // One finger alone again, and no pen near.
    expect(screen.getByText(PEN_ONLY_HINT)).toBeInTheDocument();
    say(row, "contextmenu", {});
    expect(held).not.toHaveBeenCalledWith("Row");
  });

  it("closes an open menu for a press beside it, and says nothing", () => {
    const close = vi.fn();
    window.addEventListener("mousedown", close);
    const menu = document.createElement("div");
    menu.setAttribute("role", "menu");
    document.querySelector(".journey-view")?.append(menu);
    press("Row", "touch");
    expect(close).toHaveBeenCalledTimes(1);
    expect(heard()).toEqual([]);
    expect(screen.queryByText(PEN_ONLY_HINT)).toBeNull();
    menu.remove();
    press("Row", "touch");
    expect(close).toHaveBeenCalledTimes(1);
    expect(screen.getByText(PEN_ONLY_HINT)).toBeInTheDocument();
    window.removeEventListener("mousedown", close);
  });

  it("keeps the hint for later while an unfolded search hides the corner", () => {
    const line = document.querySelector<HTMLElement>(".journey-topline");
    if (line) line.dataset.search = "open";
    press("Row", "touch");
    expect(screen.queryByText(PEN_ONLY_HINT)).toBeNull();
    if (line) delete line.dataset.search;
    press("Row", "touch");
    expect(screen.getByText(PEN_ONLY_HINT)).toBeInTheDocument();
  });

  it("says nothing near a pen: that is the hand", () => {
    penIsNear();
    press("Row", "touch");
    expect(screen.queryByText(PEN_ONLY_HINT)).toBeNull();
  });
});

describe("while it is off", () => {
  it("lets a finger do everything, but not the hand beside the pen", () => {
    draw();
    press("Row", "touch");
    expect(heard()).toEqual(["Row"]);
    penIsNear();
    press("Row", "touch");
    expect(heard()).toEqual(["Row"]);
    expect(scrolled).toHaveBeenCalledTimes(1);
    press("Options", "touch");
    expect(heard()).toEqual(["Row", "Options"]);
    act(() => vi.advanceTimersByTime(5_000));
    press("Row", "touch");
    expect(heard()).toEqual(["Row", "Options", "Row"]);
  });
});
